//! Packing a selection into a `.zip` file (F45, egui-free): the Pack
//! dialog's pure helpers (name resolution, the level control's labels) and
//! the background job itself (F45.6-F45.10), built on the same
//! [`scan::build_plan`]/[`JobContext`] machinery `ops::copy` uses.
//!
//! # No half-written zip file (F45.8)
//! The job always writes to a fresh temporary file next to the target
//! ([`create_temp`]: `<name>.part`, `<name>.1.part`, ... - the first name that
//! doesn't already exist, created with `create_new` so it never touches an
//! existing file) and only `fs::rename`s it onto the real target once the
//! whole archive has been written and flushed successfully. On cancel or any
//! fatal error the temporary file is removed instead, so the target is
//! always either untouched or fully replaced - never partially written.
//!
//! # Per-item vs fatal errors (F45.10, Q257)
//! [`write_archive`] - generic over the writer (`W: Write + Seek`) purely so
//! a test can inject one that fails after a fixed number of bytes to
//! simulate a full disk, without needing a real one - keeps the two error
//! classes separate: a source that can't be opened or fails to read
//! part-way through is a per-item error (the entry is dropped with
//! `abort_file` and the archive carries on); any failure writing to the
//! archive itself (`start_file`/`add_directory`/a write/`finish`) is fatal
//! and stops the whole job. [`pack_job`] folds in the remaining fatal cases
//! (`create_temp`, the final rename) the same way.
//!
//! # Two paths not covered by an automated test (reviewer-acknowledged gap)
//! A source file that reads successfully once and then fails on a *later*
//! read (the `abort_file` per-item path) and a `BufWriter::into_inner`
//! flush failure (one of `pack_job`'s fatal paths) both require an actual
//! OS-level read/flush failure appearing mid-stream on a real file -
//! `write_archive`'s own source reads go through a plain `std::fs::File`
//! (not an injectable reader), and there's no reliable, portable way to
//! force a real file's *second* read or a real flush to fail without an
//! actually failing disk/device. Both are covered by code review and manual
//! testing instead; the "disk full" and "unreadable source" cases that
//! *are* practical to force deterministically (a custom `Write + Seek` for
//! the former, `share_mode(0)` for the latter) are both covered by tests.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use chrono::{Datelike, Local, LocalResult, TimeZone, Timelike, Utc};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime as ZipDateTime, ZipWriter};

use crate::fs::entry::Entry;
use crate::jobs::{JobContext, JobOutcome, JobRun, Progress};

use super::copy::{owning_source_index, ConflictPolicy};
use super::scan::{self, Plan, PlanKind};
use super::{is_same_or_within, Destination};

/// The `zip` crate's documented `Deflated` default (2.38).
pub const DEFAULT_PACK_LEVEL: u8 = 6;
/// The crate's native range is "Stored, or Deflate 1-9" (2.38's "Correction
/// of one premise"); the user's own 0-9 control is kept as-is, with 0 mapped
/// to Stored (Q252) - so this is simply the top of that control, not a
/// Deflate-specific limit.
pub const MAX_PACK_LEVEL: u8 = 9;
/// F45.2 step 4: the active panel is a remote panel.
pub const PACK_REMOTE_SOURCE_ERROR: &str =
    "Files on a remote server cannot be packed. Copy them to a local folder first (F5).";

/// 1 MiB chunks for the chunked copy into the archive (same size as
/// `ops::copy`'s `CHUNK_SIZE`, kept as its own constant since the two modules
/// don't share one).
const CHUNK_SIZE: usize = 1024 * 1024;

/// F45.2 step 7: the inactive panel is a remote panel.
pub fn pack_into_remote_message(target_shown: &str) -> String {
    format!(
        "Cannot pack into \"{target_shown}\": zip files can only be created in a local folder or a network share."
    )
}

/// F45.3's list entries: `"0 (no compression)"`, `"1 (fastest)"`, `"2"` ..
/// `"5"`, `"6 (default)"`, `"7"`, `"8"`, `"9 (smallest file)"`. A level above
/// [`MAX_PACK_LEVEL`] is clamped to it, so a stray out-of-range value never
/// panics or shows a made-up label.
pub fn level_label(level: u8) -> String {
    match level.min(MAX_PACK_LEVEL) {
        0 => "0 (no compression)".to_string(),
        1 => "1 (fastest)".to_string(),
        6 => "6 (default)".to_string(),
        9 => "9 (smallest file)".to_string(),
        n => n.to_string(),
    }
}

/// Q250: the Pack dialog's default name. `single` is the only target's
/// panel entry when there is exactly one target (`None` for several).
/// `active_shown` is the active panel's `display_path` (F23.6).
///
/// A single target's own [`Entry::display_name`] already gives exactly the
/// Q250 rule for both kinds: a file's name without its extension (F1.4's
/// split; a stemless file like `.gitignore` keeps its full name, since F1.4
/// doesn't treat a leading dot as a separator), and a directory's full name
/// unchanged (F1.4 never splits directories). For several targets, the
/// active panel's folder name is `Path::file_name()` of its shown path - it
/// is `None` at a drive root (`"C:\"`) or a share root (`"\\srv\share"`,
/// with or without a trailing separator), both of which Q250 treats as "no
/// such component", giving `"archive.zip"`.
pub fn default_archive_name(single: Option<&Entry>, active_shown: &str) -> String {
    match single {
        Some(entry) => format!("{}.zip", entry.display_name()),
        None => match Path::new(active_shown)
            .file_name()
            .and_then(|name| name.to_str())
        {
            Some(name) => format!("{name}.zip"),
            None => "archive.zip".to_string(),
        },
    }
}

/// F45.5: OK is enabled iff the trimmed text is non-empty.
pub fn pack_ok_enabled(text: &str) -> bool {
    !text.trim().is_empty()
}

/// F45.5: trimmed text, with `.zip` appended unless it already ends in
/// `.zip` (ASCII case-insensitive). `None` for an empty trimmed text.
pub fn archive_file_name(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(with_zip_extension(trimmed))
    }
}

/// `trimmed` (already non-empty) with `.zip` appended, unless it already
/// ends in `.zip` (ASCII case-insensitive - `"Backup.ZIP"` is kept exactly
/// as typed, per Q251). `to_ascii_lowercase` only ever changes ASCII bytes
/// (`A`-`Z`), which can't appear as part of a multi-byte UTF-8 sequence, so
/// this never needs to worry about `trimmed`'s own UTF-8 validity or char
/// boundaries.
fn with_zip_extension(trimmed: &str) -> String {
    if trimmed.to_ascii_lowercase().ends_with(".zip") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.zip")
    }
}

/// F45.5's four rejections, checked on OK.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackNameError {
    #[error("Type a file name only. The zip file is always created in {folder_shown}.")]
    HasSeparator { folder_shown: String },
    #[error("A file name cannot contain any of these characters: < > : \" | ? *")]
    InvalidChar,
    #[error("The folder \"{folder_shown}\" does not exist.")]
    FolderMissing { folder_shown: String },
    #[error("\"{name}\" already exists in {folder_shown} and is a folder.")]
    IsFolder { name: String, folder_shown: String },
}

/// F45.5, checks 1-4 in that order; `Ok(folder.join(final name))`. Touches
/// the file system only for checks 3 and 4 (`is_dir`), like
/// `resolve_destination`. `folder` is the inactive panel's real `path`;
/// `folder_shown` is its `display_path`, used in every error text.
pub fn resolve_pack_target(
    folder: &Path,
    folder_shown: &str,
    text: &str,
) -> Result<PathBuf, PackNameError> {
    let trimmed = text.trim();
    if trimmed.contains('\\') || trimmed.contains('/') {
        return Err(PackNameError::HasSeparator {
            folder_shown: folder_shown.to_string(),
        });
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c.is_control())
    {
        return Err(PackNameError::InvalidChar);
    }
    if !folder.is_dir() {
        return Err(PackNameError::FolderMissing {
            folder_shown: folder_shown.to_string(),
        });
    }
    let name = with_zip_extension(trimmed);
    let target = folder.join(&name);
    if target.is_dir() {
        return Err(PackNameError::IsFolder {
            name,
            folder_shown: folder_shown.to_string(),
        });
    }
    Ok(target)
}

/// F45.6, Q252: `0` writes `Stored` (the crate requires `compression_level`
/// `None` for it); `1..=9` write `Deflated` at that level unchanged (2.38's
/// "Correction of one premise": the crate's own Deflate range is 1-9, not
/// 0-9 - the user's 0-9 control is kept, with 0 remapped to Stored instead
/// of "Deflate level 0", which the crate would reject outright).
fn method_and_level(level: u8) -> (CompressionMethod, Option<i64>) {
    if level == 0 {
        (CompressionMethod::Stored, None)
    } else {
        (CompressionMethod::Deflated, Some(level as i64))
    }
}

/// F45.6: `t` as local time in the Zip DOS format (seconds rounded down to
/// even by the crate's own `DateTime::from_date_and_time`). `None`, a time
/// that can't be read, or a local date/time outside 1980-2107 all fall back
/// to the crate's own default of 1980-01-01 00:00:00.
///
/// Redoes `SystemTime` -> `chrono` conversion the same fallible way
/// `format::format_date` does (rather than the panicking `From<SystemTime>
/// for DateTime<Utc>`), even though neither the scan nor a real file
/// system's mtime should ever produce a `SystemTime` so far from now that it
/// matters - this only ever affects whether the *fallback* kicks in, and a
/// silent default is always safe here.
fn dos_time(t: Option<SystemTime>) -> ZipDateTime {
    let Some(t) = t else {
        return ZipDateTime::default();
    };
    let (secs, nsecs) = match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(dur) => (dur.as_secs() as i64, dur.subsec_nanos()),
        Err(before_epoch) => {
            let dur = before_epoch.duration();
            let (secs, nsecs) = (dur.as_secs() as i64, dur.subsec_nanos());
            if nsecs == 0 {
                (-secs, 0)
            } else {
                (-secs - 1, 1_000_000_000 - nsecs)
            }
        }
    };
    let local = match Utc.timestamp_opt(secs, nsecs) {
        LocalResult::Single(utc) => utc.with_timezone(&Local),
        _ => return ZipDateTime::default(),
    };
    let Ok(year) = u16::try_from(local.year()) else {
        return ZipDateTime::default();
    };
    ZipDateTime::from_date_and_time(
        year,
        local.month() as u8,
        local.day() as u8,
        local.hour() as u8,
        local.minute() as u8,
        local.second() as u8,
    )
    .unwrap_or_default()
}

/// F45.6: `rel`'s `Normal` components joined with `/`, with a trailing `/`
/// added for a directory. `None` if `rel` has any non-`Normal` component
/// (not expected for a real `PlanEntry::dst`, built entirely from
/// `Destination::IntoDir(PathBuf::new())`, but guarded rather than assumed)
/// or a component that isn't valid UTF-8 - `zip`'s own UTF-8 flag means a
/// Windows name that survives `fs::read_dir` but isn't valid Unicode simply
/// can't be stored (F45.10's "the name cannot be stored in a zip file").
fn entry_name(rel: &Path, is_dir: bool) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(s) => parts.push(s.to_str()?.to_string()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut name = parts.join("/");
    if is_dir {
        name.push('/');
    }
    Some(name)
}

/// However many `<target>.N.part` names [`create_temp`] will try (after the
/// plain `<target>.part`) before giving up - generous enough that any real
/// run only ever needs the first one or two, but still a real, finite bound
/// (review MINOR 2) rather than an unbounded loop with an `unreachable!()`
/// that a release build would just silently wrap past (never panicking) if
/// every single name up to `u32::MAX` happened to exist.
const MAX_TEMP_SUFFIX: u32 = 10_000;

/// F45.8: the first of `<target>.part`, `<target>.1.part`, `<target>.2.part`,
/// ... that doesn't already exist, created with `create_new` so it never
/// touches an existing file (including one left behind by a previous run
/// that was itself interrupted before it could be renamed or removed). Past
/// [`MAX_TEMP_SUFFIX`] tries, gives up with a real `io::Error` (surfaced by
/// `pack_job` as the ordinary "could not be written" fatal error) rather
/// than panicking or looping forever.
fn create_temp(target: &Path) -> io::Result<(PathBuf, File)> {
    for n in 0..MAX_TEMP_SUFFIX {
        let mut name = target.as_os_str().to_owned();
        if n == 0 {
            name.push(".part");
        } else {
            name.push(format!(".{n}.part"));
        }
        let candidate = PathBuf::from(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "every \"{}.part\"/.N.part name up to {MAX_TEMP_SUFFIX} already exists",
            target.display()
        ),
    ))
}

/// What [`write_archive`] produced: fatal is `Fatal`, otherwise whatever
/// per-item errors/incomplete sources it collected along the way, plus
/// either the finished writer (`Finished`, ready for the caller to flush/
/// close/rename) or `Cancelled`.
struct WriteResult<W> {
    errors: Vec<(PathBuf, String)>,
    incomplete: HashSet<usize>,
    status: WriteStatus<W>,
}

enum WriteStatus<W> {
    Finished(W),
    Cancelled,
    Fatal(io::Error),
}

/// F45.6-F45.10's per-entry loop: wraps `out` in a [`ZipWriter`] (with
/// `set_auto_large_file`, F45.6's "entries over 4 GiB switch to Zip64
/// automatically") and writes every entry of `plan` to it, in order.
///
/// Generic over `out: W` (`W: Write + Seek`) purely so a test can pass a
/// writer that fails after a fixed number of bytes to exercise the "disk
/// full" fatal path without needing an actually full disk - [`pack_job`]
/// always calls this with a real `BufWriter<File>` wrapping the temporary
/// file [`create_temp`] just created.
///
/// Per F45.10/Q257: a source that can't be opened, or fails to read
/// part-way through (`abort_file` removes its already-started entry so the
/// archive stays valid), is a per-item error and the loop continues; any
/// failure calling into the `ZipWriter` itself (`add_directory`,
/// `start_file`, a write, or `finish`) is fatal and stops the loop at once,
/// since a Zip file can't be "partly right" after its own writer fails.
fn write_archive<W: Write + Seek>(
    ctx: &JobContext,
    plan: &Plan,
    sources: &[PathBuf],
    target: &Path,
    level: u8,
    out: W,
) -> WriteResult<W> {
    let mut zip = ZipWriter::new(out).set_auto_large_file();
    let mut errors: Vec<(PathBuf, String)> = Vec::new();
    let mut incomplete: HashSet<usize> = HashSet::new();
    let files_total = plan.total_files;
    let bytes_total = plan.total_bytes;
    let mut files_done: u64 = 0;
    let mut bytes_done: u64 = 0;
    // Allocated once, reused for every file (review MINOR 6): a fresh 1 MiB
    // buffer per entry would otherwise be allocated and zeroed for every
    // single file in the plan.
    let mut buf = vec![0u8; CHUNK_SIZE];

    macro_rules! finish_with {
        ($status:expr) => {
            return WriteResult {
                errors,
                incomplete,
                status: $status,
            }
        };
    }

    for entry in &plan.entries {
        if ctx.is_cancelled() {
            finish_with!(WriteStatus::Cancelled);
        }
        // F45.6: "the archive never contains itself" - redundant with
        // `pack_job`'s own `plan.entries.retain` (defense in depth, the same
        // "more than one check for a safety-critical invariant" style
        // `ops::validate` already uses), so this function alone can never
        // write the very file it is about to replace, even if a future
        // caller's own filtering step were missed or changed.
        if is_same_or_within(&entry.src, target) {
            continue;
        }
        let owner = owning_source_index(sources, &entry.src);
        let is_dir = entry.kind == PlanKind::Dir;
        let meta = fs::metadata(&entry.src).ok();
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        // The entry's declared size (0 for a directory, or when the metadata
        // itself couldn't be read) - used only for the F3.6-style progress
        // accounting below (review MINOR 1), never for anything that
        // affects correctness of the archive itself.
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);

        let Some(name) = entry_name(&entry.dst, is_dir) else {
            errors.push((
                entry.src.clone(),
                "the name cannot be stored in a zip file".to_string(),
            ));
            if let Some(idx) = owner {
                incomplete.insert(idx);
            }
            if !is_dir {
                // A skipped file still counts towards files_done/bytes_done,
                // as `execute_plan` does (review MINOR 1) - otherwise the
                // progress bar never reaches 100% after this kind of error.
                files_done += 1;
                bytes_done += size;
            }
            continue;
        };

        match entry.kind {
            PlanKind::Dir => {
                let opts = SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Stored)
                    .compression_level(None)
                    .last_modified_time(dos_time(modified));
                if let Err(e) = zip.add_directory(name, opts) {
                    finish_with!(WriteStatus::Fatal(e.into()));
                }
            }
            PlanKind::File => {
                let mut src_file = match File::open(&entry.src) {
                    Ok(f) => f,
                    Err(e) => {
                        // Per review MINOR 1 (as above): still counts
                        // towards files_done/bytes_done.
                        files_done += 1;
                        bytes_done += size;
                        errors.push((entry.src.clone(), e.to_string()));
                        if let Some(idx) = owner {
                            incomplete.insert(idx);
                        }
                        ctx.progress(Progress {
                            current: entry.src.clone(),
                            files_done,
                            files_total,
                            bytes_done,
                            bytes_total,
                        });
                        continue;
                    }
                };

                let (method, compression_level) = method_and_level(level);
                let opts = SimpleFileOptions::default()
                    .compression_method(method)
                    .compression_level(compression_level)
                    .last_modified_time(dos_time(modified));
                if let Err(e) = zip.start_file(name, opts) {
                    finish_with!(WriteStatus::Fatal(e.into()));
                }

                let mut read_error: Option<io::Error> = None;
                let mut file_bytes_read: u64 = 0;
                loop {
                    if ctx.is_cancelled() {
                        finish_with!(WriteStatus::Cancelled);
                    }
                    let n = match src_file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) => {
                            read_error = Some(e);
                            break;
                        }
                    };
                    bytes_done += n as u64;
                    file_bytes_read += n as u64;
                    if let Err(e) = zip.write_all(&buf[..n]) {
                        finish_with!(WriteStatus::Fatal(e));
                    }
                    ctx.progress(Progress {
                        current: entry.src.clone(),
                        files_done,
                        files_total,
                        bytes_done,
                        bytes_total,
                    });
                }

                files_done += 1;
                if let Some(e) = read_error {
                    if let Err(abort_err) = zip.abort_file() {
                        finish_with!(WriteStatus::Fatal(abort_err.into()));
                    }
                    // Per review MINOR 1: a read error part-way through
                    // still counts the rest of this file's declared size
                    // towards bytes_done, the same "still counts" rule as
                    // the open-failure/unstorable-name cases above - the
                    // bytes actually read before the error were already
                    // added as they streamed in.
                    bytes_done += size.saturating_sub(file_bytes_read);
                    errors.push((entry.src.clone(), e.to_string()));
                    if let Some(idx) = owner {
                        incomplete.insert(idx);
                    }
                }
                ctx.progress(Progress {
                    current: entry.src.clone(),
                    files_done,
                    files_total,
                    bytes_done,
                    bytes_total,
                });
            }
        }
    }

    match zip.finish() {
        Ok(inner) => WriteResult {
            errors,
            incomplete,
            status: WriteStatus::Finished(inner),
        },
        Err(e) => WriteResult {
            errors,
            incomplete,
            status: WriteStatus::Fatal(e.into()),
        },
    }
}

/// Removes `temp_path` (F45.8, after a cancel or a fatal error), adding its
/// own failure to `errors` - with the path - rather than leaving an
/// undeletable temporary file unreported (F3.9's partial-file rule).
/// Treats "already gone" as success.
fn remove_temp_reporting(temp_path: &Path, errors: &mut Vec<(PathBuf, String)>) {
    if let Err(e) = fs::remove_file(temp_path) {
        if temp_path.exists() {
            errors.push((
                temp_path.to_path_buf(),
                format!("could not remove the temporary file: {e}"),
            ));
        }
    }
}

/// The job (F45.6-F45.10). Everything, including the scan, runs on the
/// worker thread.
pub fn pack_job(sources: Vec<PathBuf>, target: PathBuf, level: u8) -> JobRun {
    Box::new(move |ctx| {
        let mut plan = scan::build_plan(&sources, &Destination::IntoDir(PathBuf::new()));
        // F45.6: "the archive never contains itself" - when the target
        // happens to sit inside a folder being packed (the other panel
        // shows that folder), leave it out of the plan so the old archive
        // is never packed into the new one. The removed entry's own count/
        // size must come back out of the totals too (review MINOR 3) -
        // otherwise the F3.6 progress strip would be left permanently short
        // of its own `files_total`/`bytes_total` (e.g. "4 / 5 files"),
        // never quite reaching 100%.
        let mut removed_files = 0u64;
        let mut removed_bytes = 0u64;
        let mut removed_dirs = 0u64;
        plan.entries.retain(|e| {
            if !is_same_or_within(&e.src, &target) {
                return true;
            }
            match e.kind {
                PlanKind::File => {
                    removed_files += 1;
                    removed_bytes += fs::metadata(&e.src).map(|m| m.len()).unwrap_or(0);
                }
                PlanKind::Dir => removed_dirs += 1,
            }
            false
        });
        // `saturating_sub`, not `-=`: `removed_bytes` is re-read from the
        // target's *current* metadata, which could in principle have grown
        // since `build_plan`'s own scan computed `total_bytes` (a narrow
        // TOCTOU window, not a normal case) - an ordinary subtraction would
        // underflow (panicking in a debug build, wrapping to a huge total in
        // release) rather than just leaving the totals slightly off.
        plan.total_files = plan.total_files.saturating_sub(removed_files);
        plan.total_bytes = plan.total_bytes.saturating_sub(removed_bytes);
        plan.total_dirs = plan.total_dirs.saturating_sub(removed_dirs);

        let mut errors: Vec<(PathBuf, String)> = plan.skipped.clone();
        let mut incomplete: HashSet<usize> = HashSet::new();
        for (path, _) in &plan.skipped {
            if let Some(idx) = owning_source_index(&sources, path) {
                incomplete.insert(idx);
            }
        }

        if target.is_dir() {
            errors.push((
                target.clone(),
                format!(
                    "\"{}\": a folder with this name already exists",
                    target.display()
                ),
            ));
            return JobOutcome {
                cancelled: false,
                errors,
                completed: Vec::new(),
            };
        }

        if target.exists() {
            let mut policy = ConflictPolicy::Ask;
            match policy.resolve(ctx, &target) {
                Some(false) => {
                    // Skip: nothing written, the old file untouched, clean
                    // summary (F45.7, Q257).
                    return JobOutcome {
                        cancelled: false,
                        errors,
                        completed: Vec::new(),
                    };
                }
                None => {
                    return JobOutcome {
                        cancelled: true,
                        errors,
                        completed: Vec::new(),
                    };
                }
                Some(true) => {}
            }
        }

        let (temp_path, file) = match create_temp(&target) {
            Ok(v) => v,
            Err(e) => {
                errors.push((
                    target.clone(),
                    format!("The zip file could not be written: {e}"),
                ));
                return JobOutcome {
                    cancelled: false,
                    errors,
                    completed: Vec::new(),
                };
            }
        };

        let result = write_archive(ctx, &plan, &sources, &target, level, BufWriter::new(file));
        errors.extend(result.errors);
        incomplete.extend(result.incomplete);

        match result.status {
            WriteStatus::Finished(buffered) => match buffered.into_inner() {
                Ok(inner_file) => {
                    drop(inner_file);
                    if let Err(e) = fs::rename(&temp_path, &target) {
                        remove_temp_reporting(&temp_path, &mut errors);
                        errors.push((
                            target.clone(),
                            format!("The zip file could not be replaced: {e}"),
                        ));
                        return JobOutcome {
                            cancelled: false,
                            errors,
                            completed: Vec::new(),
                        };
                    }
                }
                Err(into_inner_err) => {
                    let e = into_inner_err.into_error();
                    remove_temp_reporting(&temp_path, &mut errors);
                    errors.push((
                        target.clone(),
                        format!("The zip file could not be written: {e}"),
                    ));
                    return JobOutcome {
                        cancelled: false,
                        errors,
                        completed: Vec::new(),
                    };
                }
            },
            WriteStatus::Cancelled => {
                remove_temp_reporting(&temp_path, &mut errors);
                return JobOutcome {
                    cancelled: true,
                    errors,
                    completed: Vec::new(),
                };
            }
            WriteStatus::Fatal(e) => {
                remove_temp_reporting(&temp_path, &mut errors);
                errors.push((
                    target.clone(),
                    format!("The zip file could not be written: {e}"),
                ));
                return JobOutcome {
                    cancelled: false,
                    errors,
                    completed: Vec::new(),
                };
            }
        }

        let completed = sources
            .iter()
            .enumerate()
            .filter(|(idx, _)| !incomplete.contains(idx))
            .map(|(_, s)| s.clone())
            .collect();

        JobOutcome {
            cancelled: false,
            errors,
            completed,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn mkdir_all(path: &Path) {
        fs::create_dir_all(path).expect("create_dir_all");
    }

    fn write(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            mkdir_all(parent);
        }
        fs::write(path, contents).expect("write file");
    }

    fn entry(name: &str, kind: crate::fs::entry::EntryKind) -> Entry {
        Entry {
            name: name.to_string(),
            kind,
            size: 0,
            modified: None,
            hidden: false,
        }
    }

    // ---- level_label (F45.3) -----------------------------------------

    #[test]
    fn level_label_examples() {
        let expected = [
            "0 (no compression)",
            "1 (fastest)",
            "2",
            "3",
            "4",
            "5",
            "6 (default)",
            "7",
            "8",
            "9 (smallest file)",
        ];
        for (level, label) in expected.iter().enumerate() {
            assert_eq!(level_label(level as u8), *label, "level={level}");
        }
    }

    #[test]
    fn level_label_clamps_above_nine() {
        assert_eq!(level_label(10), "9 (smallest file)");
        assert_eq!(level_label(255), "9 (smallest file)");
    }

    // ---- default_archive_name (Q250) ----------------------------------

    #[test]
    fn default_archive_name_single_file_uses_stem() {
        let e = entry("report.txt", crate::fs::entry::EntryKind::File);
        assert_eq!(default_archive_name(Some(&e), r"C:\u"), "report.zip");
    }

    #[test]
    fn default_archive_name_stemless_file_uses_full_name() {
        let e = entry(".gitignore", crate::fs::entry::EntryKind::File);
        assert_eq!(default_archive_name(Some(&e), r"C:\u"), ".gitignore.zip");
    }

    #[test]
    fn default_archive_name_single_folder_uses_full_name() {
        let e = entry("photos", crate::fs::entry::EntryKind::Dir);
        assert_eq!(default_archive_name(Some(&e), r"C:\u"), "photos.zip");
    }

    #[cfg(windows)]
    #[test]
    fn default_archive_name_several_targets_uses_active_folder_name() {
        assert_eq!(default_archive_name(None, r"C:\t"), "t.zip");
    }

    #[cfg(windows)]
    #[test]
    fn default_archive_name_drive_root_has_no_component() {
        assert_eq!(default_archive_name(None, r"C:\"), "archive.zip");
    }

    #[cfg(windows)]
    #[test]
    fn default_archive_name_share_root_has_no_component() {
        assert_eq!(default_archive_name(None, r"\\srv\share"), "archive.zip");
        assert_eq!(default_archive_name(None, r"\\srv\share\"), "archive.zip");
    }

    // ---- archive_file_name (F45.5) ------------------------------------

    #[test]
    fn archive_file_name_examples() {
        assert_eq!(archive_file_name("backup"), Some("backup.zip".to_string()));
        assert_eq!(
            archive_file_name("Backup.ZIP"),
            Some("Backup.ZIP".to_string())
        );
        assert_eq!(
            archive_file_name("notes.txt"),
            Some("notes.txt.zip".to_string())
        );
        assert_eq!(archive_file_name("  a  "), Some("a.zip".to_string()));
        assert_eq!(archive_file_name(""), None);
        assert_eq!(archive_file_name("   "), None);
    }

    // ---- pack_ok_enabled -----------------------------------------------

    #[test]
    fn pack_ok_enabled_examples() {
        assert!(pack_ok_enabled("a.zip"));
        assert!(!pack_ok_enabled(""));
        assert!(!pack_ok_enabled("   "));
    }

    // ---- resolve_pack_target (F45.5's four errors, in order) -----------

    #[test]
    fn resolve_pack_target_rejects_a_separator_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path();
        let err = resolve_pack_target(folder, r"C:\u", "sub\\backup").expect_err("must fail");
        assert_eq!(
            err,
            PackNameError::HasSeparator {
                folder_shown: r"C:\u".to_string()
            }
        );
        assert_eq!(
            err.to_string(),
            "Type a file name only. The zip file is always created in C:\\u."
        );

        let err2 = resolve_pack_target(folder, r"C:\u", "sub/backup").expect_err("must fail");
        assert!(matches!(err2, PackNameError::HasSeparator { .. }));
    }

    #[test]
    fn resolve_pack_target_rejects_invalid_characters() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path();
        let err = resolve_pack_target(folder, r"C:\u", "a?b").expect_err("must fail");
        assert_eq!(err, PackNameError::InvalidChar);
        assert_eq!(
            err.to_string(),
            "A file name cannot contain any of these characters: < > : \" | ? *"
        );
    }

    #[test]
    fn resolve_pack_target_rejects_a_missing_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("gone");
        let err = resolve_pack_target(&folder, r"C:\u", "backup").expect_err("must fail");
        assert_eq!(
            err,
            PackNameError::FolderMissing {
                folder_shown: r"C:\u".to_string()
            }
        );
        assert_eq!(err.to_string(), "The folder \"C:\\u\" does not exist.");
    }

    #[test]
    fn resolve_pack_target_rejects_a_target_that_is_a_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path();
        mkdir_all(&folder.join("backup.zip"));
        let err = resolve_pack_target(folder, r"C:\u", "backup").expect_err("must fail");
        assert_eq!(
            err,
            PackNameError::IsFolder {
                name: "backup.zip".to_string(),
                folder_shown: r"C:\u".to_string()
            }
        );
        assert_eq!(
            err.to_string(),
            "\"backup.zip\" already exists in C:\\u and is a folder."
        );
    }

    #[test]
    fn resolve_pack_target_accepts_a_valid_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path();
        let target = resolve_pack_target(folder, r"C:\u", "backup").expect("must succeed");
        assert_eq!(target, folder.join("backup.zip"));
    }

    #[test]
    fn resolve_pack_target_an_existing_file_target_is_not_an_error() {
        // F45.5: "A target that exists as a file is not an error here" -
        // F45.7 handles it when the job starts.
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path();
        write(&folder.join("backup.zip"), b"old");
        let target = resolve_pack_target(folder, r"C:\u", "backup").expect("must succeed");
        assert_eq!(target, folder.join("backup.zip"));
    }

    // ---- method_and_level (Q252) ---------------------------------------

    #[test]
    fn method_and_level_zero_is_stored_with_no_level() {
        assert_eq!(method_and_level(0), (CompressionMethod::Stored, None));
    }

    #[test]
    fn method_and_level_seven_is_deflated_at_seven() {
        assert_eq!(method_and_level(7), (CompressionMethod::Deflated, Some(7)));
    }

    // ---- dos_time --------------------------------------------------------

    #[test]
    fn dos_time_none_is_the_default() {
        assert_eq!(dos_time(None), ZipDateTime::default());
    }

    #[test]
    fn dos_time_before_1980_falls_back_to_the_default() {
        // 1979-06-15 local, comfortably away from the year boundary
        // regardless of the local timezone offset.
        let local = Local
            .with_ymd_and_hms(1979, 6, 15, 12, 0, 0)
            .single()
            .expect("valid local time");
        let t: SystemTime = local.into();
        assert_eq!(dos_time(Some(t)), ZipDateTime::default());
    }

    #[test]
    fn dos_time_after_2107_falls_back_to_the_default() {
        // 2108-06-15 local, comfortably away from a year boundary.
        let local = Local
            .with_ymd_and_hms(2108, 6, 15, 12, 0, 0)
            .single()
            .expect("valid local time");
        let t: SystemTime = local.into();
        assert_eq!(dos_time(Some(t)), ZipDateTime::default());
    }

    #[test]
    fn dos_time_rounds_an_odd_second_down_to_even() {
        let local = Local
            .with_ymd_and_hms(2024, 6, 15, 10, 30, 31)
            .single()
            .expect("valid local time");
        let t: SystemTime = local.into();
        let dt = dos_time(Some(t));
        assert_eq!(dt.year(), 2024);
        assert_eq!(dt.month(), 6);
        assert_eq!(dt.day(), 15);
        assert_eq!(dt.hour(), 10);
        assert_eq!(dt.minute(), 30);
        assert_eq!(dt.second(), 30, "an odd second must round down to even");
    }

    // ---- entry_name --------------------------------------------------------

    #[test]
    fn entry_name_nested_file() {
        assert_eq!(
            entry_name(Path::new("docs").join("sub").join("x.txt").as_path(), false),
            Some("docs/sub/x.txt".to_string())
        );
    }

    #[test]
    fn entry_name_directory_gets_a_trailing_slash() {
        assert_eq!(
            entry_name(Path::new("docs").join("img").as_path(), true),
            Some("docs/img/".to_string())
        );
    }

    // ---- create_temp (F45.8's numbered fallback) -----------------------

    /// Review MINOR 7b: `tests/pack.rs`'s own integration test only
    /// confirmed `a.zip.1.part` was gone *afterward*; this pins down the
    /// actual name `create_temp` chooses when `a.zip.part` already exists,
    /// directly (only possible here - `create_temp` is private).
    #[test]
    fn create_temp_numbers_past_a_pre_existing_dot_part_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("a.zip");
        let stray = dir.path().join("a.zip.part");
        write(&stray, b"stray leftover, not ours");

        let (temp_path, _file) = create_temp(&target).expect("create_temp");
        assert_eq!(temp_path, dir.path().join("a.zip.1.part"));
        assert_eq!(
            fs::read(&stray).expect("read stray"),
            b"stray leftover, not ours",
            "the pre-existing .part file must be untouched"
        );
    }

    // ---- write_archive (private: disk-full fatal path, F45.10) ---------

    /// A `JobContext` can only be constructed by `jobs::run_job`; this goes
    /// through a real `JobQueue` with a trivial job that hands the context
    /// back out over a channel, the same pattern `ops::copy`'s own unit
    /// tests use to isolate mechanics below the whole-job level.
    fn with_job_context<R: Send + 'static>(f: impl FnOnce(&JobContext) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        let queue = crate::jobs::JobQueue::new(Box::new(|| {}));
        queue.submit(Box::new(move |ctx| {
            let _ = tx.send(f(ctx));
            JobOutcome {
                cancelled: false,
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }));
        rx.recv_timeout(Duration::from_secs(5))
            .expect("job did not report back in time")
    }

    /// Wraps another writer, failing with a "disk full"-style error once more
    /// than `limit` bytes have been written in total - lets the "write
    /// fails" fatal path be exercised deterministically, without an actually
    /// full disk (this is exactly what `write_archive`'s own `W: Write +
    /// Seek` genericity is for).
    struct FailAfter<W> {
        inner: W,
        limit: u64,
        written: u64,
    }

    impl<W: Write> Write for FailAfter<W> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.written.saturating_add(buf.len() as u64) > self.limit {
                return Err(io::Error::other("simulated disk full"));
            }
            let n = self.inner.write(buf)?;
            self.written += n as u64;
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    impl<W: Seek> Seek for FailAfter<W> {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    /// F45.10/Q257's write-side fatal path, plus F45.8's cleanup: a writer
    /// that fails partway through gives `WriteStatus::Fatal`, and (following
    /// exactly the same cleanup `pack_job` itself performs for any fatal
    /// error) the real temporary file it was writing to can still be removed
    /// afterward, leaving nothing behind.
    ///
    /// This is a unit test here (not in `tests/pack.rs`) because
    /// `write_archive`/`create_temp` are both private, reachable only from
    /// this module's own `#[cfg(test)]` - the design's own
    /// "`write_archive`... generic so the tests can inject a writer that
    /// fails" doc comment is specifically about this kind of direct,
    /// writer-injecting test, which an external integration test has no way
    /// to perform against a private function.
    #[test]
    fn write_archive_fatal_write_error_can_still_be_cleaned_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_dir = dir.path().join("src");
        // Review MINOR 4: with a small `limit`, the injected failure landed
        // on the very first local-header write inside `start_file`, despite
        // this test's "partway through" framing. A limit comfortably above
        // any plausible header size, with file data well above that limit
        // and Stored (level 0, so the data isn't shrunk by compression),
        // makes the failure land inside the `write_all` of the file's own
        // content instead.
        const LIMIT: u64 = 4096;
        let data_len = (LIMIT as usize) * 4;
        write(&src_dir.join("big.bin"), &vec![7u8; data_len]);
        let target = dir.path().join("out.zip");

        let (temp_path, file) = create_temp(&target).expect("create_temp");
        let failing = FailAfter {
            inner: file,
            limit: LIMIT,
            written: 0,
        };

        let sources = vec![src_dir.join("big.bin")];
        let plan = scan::build_plan(&sources, &Destination::IntoDir(PathBuf::new()));

        let result = with_job_context({
            let plan = plan.clone();
            let sources = sources.clone();
            let target = target.clone();
            move |ctx| write_archive(ctx, &plan, &sources, &target, 0, failing)
        });

        assert!(
            matches!(result.status, WriteStatus::Fatal(_)),
            "a writer that fails must be reported as a fatal error"
        );

        // Mirrors `pack_job`'s own cleanup for a fatal `WriteStatus`.
        let mut cleanup_errors = Vec::new();
        remove_temp_reporting(&temp_path, &mut cleanup_errors);
        assert!(
            cleanup_errors.is_empty(),
            "the temporary file must be removable: {cleanup_errors:?}"
        );
        assert!(
            !temp_path.exists(),
            "the temporary file must be gone after cleanup"
        );
        assert!(!target.exists(), "the real target must never be created");
    }
}
