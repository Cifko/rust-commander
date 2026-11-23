//! F40.7's "Copy out" job and F40.8's single-member unpack (DESIGN.md 5.20
//! "Extraction", T183): [`extract_job`] builds the [`JobRun`] T185 submits
//! through [`crate::jobs::JobQueue`] exactly like a normal Copy job (same
//! progress/conflict/cancel/error-list machinery, F3.7-F3.10 - including
//! reusing `ops::copy`'s own [`ConflictPolicy`] directly, rather than a local
//! duplicate that could drift out of sync with it, per T183's review MAJOR
//! 1), and [`unpack_member`] is the simpler, non-job single-file extraction
//! T186 needs for F40.8 (view/open one member).
//!
//! Both ultimately go through [`write_chunked`], the one place that actually
//! copies bytes out of the archive's own reader onto disk, in 1 MiB chunks,
//! checking for cancellation between chunks and removing a partial file on
//! cancel or error (mirroring `ops::copy::copy_file_chunked`'s own rules,
//! F3.7-F3.9 - this module can't reuse that function directly since it reads
//! from a real `File`, not an archive member's `&mut dyn Read`).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use crate::jobs::{JobOutcome, JobRun, Progress};
use crate::ops::copy::ConflictPolicy;
use crate::ops::{allow_write, Destination};

use super::{extract_members, ArchiveError, ArchiveIndex, ExtractItem, PlannedMember};

/// DESIGN.md 5.20 "Extraction": "write through a 1 MiB buffer".
const CHUNK_SIZE: usize = 1024 * 1024;

/// What can go wrong in [`write_chunked`], told apart so callers can react
/// differently: a genuine cancellation (never shown as an error, but may
/// still carry a cleanup failure to report - T183's review MINOR 6) versus
/// any other I/O failure (reported, via `ArchiveError::Io` or a plain OS-text
/// message depending on the caller), itself split the same way.
#[derive(Debug)]
enum WriteError {
    /// `left_partial_file` is `Some` (holding the removal failure's message)
    /// when the partially written destination file could NOT be removed
    /// afterward - mirrors `ops::copy::CopyError::Cancelled`'s own field.
    Cancelled {
        left_partial_file: Option<String>,
    },
    Io(io::Error),
    /// Same as `Io`, but the partial destination file left by the failed
    /// write could also NOT be removed afterward - mirrors
    /// `ops::copy::CopyError::IoWithCleanupFailure`.
    IoWithCleanupFailure {
        source: io::Error,
        cleanup_error: String,
    },
}

impl From<io::Error> for WriteError {
    fn from(e: io::Error) -> Self {
        WriteError::Io(e)
    }
}

/// Attempts to remove `dest` (a partially written destination file left by a
/// cancelled or failed write), returning `Err(<message>)` when the removal
/// itself fails (e.g. the file is locked) - mirrors
/// `ops::copy::remove_partial_file` (T14 review finding 1/T183 review MINOR
/// 6). Treats "already gone" (including a race where something else removed
/// it first) as success.
fn remove_partial_file(dest: &Path) -> Result<(), String> {
    match fs::remove_file(dest) {
        Ok(()) => Ok(()),
        Err(_) if !dest.exists() => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Clears `dest`'s read-only attribute if it's currently set - Q5: "the
/// Overwrite choice clears read-only first", mirroring
/// `ops::copy::copy_file_chunked`'s own inline handling of the same rule
/// (T183's review MAJOR 1). Best effort: any failure to read or set
/// permissions is ignored, exactly like that version, since the write
/// attempt right after this call will surface a real error of its own if the
/// clear didn't actually take effect.
///
/// Uses the shared `ops::allow_write` helper (T238, follow-up to T73), not a
/// direct `set_readonly(false)` - on Unix that would make `dest`
/// world-writable instead of merely clearing the read-only attribute, now
/// that this path is reachable off Windows too.
fn clear_readonly(dest: &Path) {
    if let Ok(existing) = fs::metadata(dest) {
        let mut perms = existing.permissions();
        if perms.readonly() {
            allow_write(&mut perms);
            let _ = fs::set_permissions(dest, perms);
        }
    }
}

/// Copies every byte `reader` has left to a new file at `dest`, in
/// [`CHUNK_SIZE`] chunks, calling `is_cancelled` between chunks and stopping
/// (removing the partial file, best effort) the moment it returns `true` -
/// shared by [`extract_job`] and [`unpack_member`], which each adapt their
/// own cancellation source (a [`crate::jobs::JobContext`] / a raw
/// [`AtomicBool`]) into this one closure shape. `on_progress` is called with
/// the cumulative bytes copied after every chunk (T183's review MINOR 4/5),
/// mirroring `ops::copy::copy_file_chunked`'s own `on_progress` parameter.
///
/// `dest`'s parent directory is created first (`create_dir_all`, so this
/// also brings along any missing grandparents) - harmless when it already
/// exists (every `extract_job` destination's parent is created ahead of time
/// by its own dir-planning pass; [`crate::archive::temp::TempFiles::alloc`]
/// never creates its own numbered subfolder, so this is where that happens
/// for T186's F40.8 unpacks).
///
/// `overwrite` must be `true` only when the caller already resolved an F3.8
/// conflict in the user's favor: `dest` is then opened with [`File::create`]
/// (truncating it) - but first, if `dest` already exists and is read-only,
/// that attribute is cleared (via [`clear_readonly`]) so the overwrite can
/// proceed (Q5). When `false`, `dest` is opened with `create_new` instead
/// (the same TOCTOU guard `ops::copy::copy_file_chunked` uses), so a `dest`
/// that appears between the caller's own existence check and this call is
/// never silently truncated - the normal case for [`unpack_member`], whose
/// destination is always a freshly allocated, never-before-used path.
///
/// Any I/O error here - reading `reader` (which, for `extract_job`, may
/// surface a damaged/unsupported *member* via the backend's own
/// classification, since it wraps `reader` before handing it to `visit`) or
/// writing `dest` - removes the partial file and is reported as
/// [`WriteError::Io`]/[`WriteError::IoWithCleanupFailure`], never rolled back
/// silently. A read that fails with `io::ErrorKind::Interrupted` is retried
/// rather than treated as a real failure (T183's review MINOR 7, matching
/// `std::io::copy`'s own behavior); `Write::write_all` already retries that
/// kind internally, so only the `read` call needs this here.
fn write_chunked(
    reader: &mut dyn Read,
    dest: &Path,
    overwrite: bool,
    on_progress: &mut dyn FnMut(u64),
    is_cancelled: &dyn Fn() -> bool,
) -> Result<u64, WriteError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if overwrite {
        clear_readonly(dest);
    }
    let mut file = if overwrite {
        File::create(dest)?
    } else {
        OpenOptions::new().write(true).create_new(true).open(dest)?
    };
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut copied = 0u64;
    loop {
        if is_cancelled() {
            drop(file);
            let left_partial_file = remove_partial_file(dest).err();
            return Err(WriteError::Cancelled { left_partial_file });
        }
        let read = loop {
            match reader.read(&mut buf) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(file);
                    return Err(match remove_partial_file(dest) {
                        Ok(()) => WriteError::Io(e),
                        Err(cleanup_error) => WriteError::IoWithCleanupFailure {
                            source: e,
                            cleanup_error,
                        },
                    });
                }
            }
        };
        if read == 0 {
            break;
        }
        if let Err(e) = file.write_all(&buf[..read]) {
            drop(file);
            return Err(match remove_partial_file(dest) {
                Ok(()) => WriteError::Io(e),
                Err(cleanup_error) => WriteError::IoWithCleanupFailure {
                    source: e,
                    cleanup_error,
                },
            });
        }
        copied += read as u64;
        on_progress(copied);
    }
    drop(file);
    Ok(copied)
}

/// Sets `path`'s modification time to `modified` (Q217, F40.7's "each
/// extracted file's modification time is the member's"), when known. Any
/// failure (including `modified` being `None`, when the member had no usable
/// time) is silently ignored - DESIGN.md's "Extraction" rule has no warning
/// channel for this, unlike `ops::copy`'s own `CopyOutcome::warning`, and a
/// file that otherwise extracted correctly must not be reported as failed
/// just because its mtime couldn't be set.
fn apply_mtime(path: &Path, modified: Option<SystemTime>) {
    if let Some(mtime) = modified {
        if let Ok(file) = OpenOptions::new().write(true).open(path) {
            let _ = file.set_modified(mtime);
        }
    }
}

/// Builds the "shown" (display-only) path for an error/progress message from
/// `source` (an item's own display path, F40.6) and `rel` (relative to it,
/// `""` for the item's own root): plain string concatenation, never
/// `Path::join` (T183's review MINOR 3). `rel` can itself parse with a
/// `Prefix` component when `name_ok` is `false` for the leaf it names (see
/// [`PlannedMember::rel`]'s own doc comment) - `Path::join`-ing that onto
/// `source` would silently replace `source` entirely instead of appending to
/// it, truncating the shown path down to just the unsafe leaf (e.g. `Q:x.txt`
/// instead of `<archive>\a\Q:x.txt`). Plain string formatting has no such
/// quirk: it never re-parses `rel` as its own path, so this is safe to call
/// unconditionally, even for a `rel` that must never be used to build a real
/// destination path (see [`PlannedMember::rel`]'s own doc comment for that
/// separate rule).
///
/// The separator is [`std::path::MAIN_SEPARATOR`] (`\` on Windows, `/` off
/// it, F23.12/T73), not a hardcoded `\` - this is display text only (an
/// F3/F5 progress/error message for browsing inside an archive), never used
/// to build a real destination path, but it should still read as a native
/// path on every OS (T239, the same bug class `resolve_cd_target`/
/// `normalize_lexically`/`archive_candidates`/`TempFiles::alloc`/
/// `app.rs`'s `archive_path` had before this pass).
fn shown_path(source: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        source.to_path_buf()
    } else {
        PathBuf::from(format!(
            "{}{}{}",
            source.display(),
            std::path::MAIN_SEPARATOR,
            rel.display()
        ))
    }
}

/// T186's single-member extraction (F40.8): gets `m`'s bytes from `index`'s
/// archive onto disk at the exact path `dest_file`, checking `cancel`
/// periodically and leaving no partial file on cancel or error. Not a batch
/// job - no progress reporting, no conflict prompt (`dest_file` is always a
/// freshly allocated path from [`super::temp::TempFiles::alloc`], so a
/// conflict there would mean two requests collided on the same path, which
/// `TempFiles` itself already guarantees never happens).
///
/// Per F40.12: an encrypted or `!name_ok` member is refused at once, without
/// ever being read, exactly as `extract_job` refuses one.
pub fn unpack_member(
    index: &ArchiveIndex,
    m: &PlannedMember,
    dest_file: &Path,
    cancel: &AtomicBool,
) -> Result<(), ArchiveError> {
    if !m.name_ok {
        return Err(ArchiveError::InvalidName);
    }
    if m.encrypted {
        return Err(ArchiveError::Encrypted);
    }

    let wanted: BTreeSet<usize> = std::iter::once(m.member).collect();
    // `RefCell`, not a plain `Option`, because `extract_members` takes
    // `visit` and `on_error` as two separate `&mut dyn FnMut` closures - both
    // need to be able to set the outcome, but never at the same time (the
    // backend never calls them concurrently).
    let outcome: RefCell<Option<Result<(), ArchiveError>>> = RefCell::new(None);
    let visit_result = extract_members(
        &index.file,
        index.format,
        &wanted,
        &mut |idx, reader| {
            if idx != m.member {
                return Ok(true);
            }
            match write_chunked(reader, dest_file, false, &mut |_| {}, &|| {
                cancel.load(Ordering::SeqCst)
            }) {
                Ok(_bytes) => *outcome.borrow_mut() = Some(Ok(())),
                Err(WriteError::Cancelled { .. }) => {
                    // F40.12 has no dedicated text for a cleanup failure on
                    // top of a cancellation, and `unpack_member`'s own result
                    // type has no channel to carry one (unlike `extract_job`'s
                    // error list) - a cancellation is never shown as an error
                    // either way (F40.8's own cancel-on-drop guard), so the
                    // extra detail is dropped here on purpose.
                    *outcome.borrow_mut() = Some(Err(ArchiveError::Cancelled))
                }
                Err(WriteError::Io(e)) => return Err(ArchiveError::Io(e)),
                Err(WriteError::IoWithCleanupFailure {
                    source,
                    cleanup_error,
                }) => {
                    return Err(ArchiveError::Io(io::Error::new(
                        source.kind(),
                        format!(
                            "{source}; additionally, could not remove the partial file left \
                             behind: {cleanup_error}"
                        ),
                    )))
                }
            }
            // Either way, there is nothing else to visit for a single-member
            // request.
            Ok(false)
        },
        &mut |idx, err| {
            if idx == m.member {
                *outcome.borrow_mut() = Some(Err(err));
            }
        },
    );

    match visit_result {
        // An open/central-directory-level failure (e.g. the archive file
        // changed or vanished since it was read, F40.16) takes priority:
        // nothing was visited at all.
        Err(e) => Err(e),
        Ok(()) => outcome.into_inner().unwrap_or(Err(ArchiveError::Damaged)),
    }
}

/// One output file `extract_job` still needs to write: where it lands
/// (`dest`), its shown path for progress/errors (`shown`, F40.6's format,
/// built via [`shown_path`]), which archive member it comes from, its
/// uncompressed size and its known modification time, and which `items`
/// entry it belongs to (for `completed`/per-item failure tracking).
#[derive(Debug)]
struct PlannedFile {
    item_idx: usize,
    member: usize,
    dest: PathBuf,
    shown: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

/// What planning one [`ExtractItem`] decided, entirely without touching the
/// file system or any archive backend - factored out of [`extract_job`] as
/// its own pure function specifically so the three safety guards below
/// (`item.name_ok`, `file.name_ok`, `file.encrypted`) can be unit-tested in
/// total isolation (T183's review MAJOR 2).
///
/// This separation matters beyond just convenience: both real backends
/// (`zip.rs`, `sevenz.rs`) already independently refuse to ever decode an
/// encrypted member before `extract_members` calls `visit` for it (see
/// `zip::extract_members`'s own `entry.encrypted()` check, and
/// `sevenz::extract_members`'s decode-time `SvError::PasswordRequired`
/// handling) - so a full end-to-end `extract_job` test cannot actually tell
/// apart "the `file.encrypted` guard below ran" from "the backend's own,
/// separate guard ran instead", since either one alone already produces the
/// exact same observable `JobOutcome` (same error text, same shown path,
/// `visit` never reached either way). Only a direct, backend-free test of
/// this function's own return value - whether the encrypted file even made
/// it into `files` at all - can actually distinguish the two, and therefore
/// actually catch a regression that removes this guard.
struct ItemPlan {
    /// Real destination folders to create (via a recursive
    /// `fs::create_dir_all`, see [`ExtractItem::dirs`]'s own doc comment),
    /// paired with their own shown path for an error if that creation fails.
    /// Empty unless `item.is_dir` and the item's own name passed `name_ok`.
    dirs: Vec<(PathBuf, PathBuf)>,
    /// Files ready to extract: only ones whose own name passed `name_ok` and
    /// that are not `encrypted`.
    files: Vec<PlannedFile>,
    /// Immediate per-item/per-file errors (F40.12), already carrying their
    /// own shown path.
    errors: Vec<(PathBuf, String)>,
    /// Whether this item is already known to have failed (an unsafe item
    /// name, a missing item name, or at least one unsafe/encrypted file
    /// under it).
    failed: bool,
    /// How many of `item.files` were considered at all (reached the
    /// per-file loop below) and their combined size - `0`/`0` when the item
    /// itself was refused before ever reaching that loop (an unsafe or
    /// nameless item, per `ExtractItem::name_ok`'s own doc comment, which
    /// guarantees `files` is empty for the former case anyway). Feeds
    /// `extract_job`'s progress denominators (`files_total`/`bytes_total`).
    considered_files: u64,
    considered_bytes: u64,
    /// Of `considered_files`/`considered_bytes`, how many/how much were
    /// already fully resolved (as an error) during planning itself, without
    /// ever being read - feeds `extract_job`'s progress starting point
    /// (`files_done`/`bytes_done`).
    immediate_done_files: u64,
    immediate_done_bytes: u64,
}

fn plan_item(item_idx: usize, item: &ExtractItem, dest: &Destination) -> ItemPlan {
    let mut plan = ItemPlan {
        dirs: Vec::new(),
        files: Vec::new(),
        errors: Vec::new(),
        failed: false,
        considered_files: 0,
        considered_bytes: 0,
        immediate_done_files: 0,
        immediate_done_bytes: 0,
    };

    if !item.name_ok {
        // T180 already guarantees `dirs`/`files` are both empty for an
        // item whose own name fails this check, so there is nothing else to
        // do for it - and, crucially, no real destination path is ever
        // built for it either (see this function's own doc comment).
        plan.errors
            .push((item.source.clone(), ArchiveError::InvalidName.reason()));
        plan.failed = true;
        return plan;
    }

    let dest_root = match dest {
        Destination::IntoDir(dir) => match item.source.file_name() {
            Some(name) => dir.join(name),
            None => {
                // T183's review MINOR 9: unreachable today given how
                // `ExtractItem`s are actually constructed (`source` always
                // comes from a real panel row or a typed path, both of
                // which always have a file name), but silently merging into
                // `dir` itself would be a silent-wrong-behavior trap for any
                // future caller that manages to produce one without a name
                // - made an explicit per-item error instead.
                plan.errors.push((
                    item.source.clone(),
                    "the item has no name to extract into".to_string(),
                ));
                plan.failed = true;
                return plan;
            }
        },
        Destination::As(p) => p.clone(),
    };

    if item.is_dir {
        plan.dirs.push((dest_root.clone(), item.source.clone()));
        for rel in &item.dirs {
            let target = if rel.as_os_str().is_empty() {
                dest_root.clone()
            } else {
                dest_root.join(rel)
            };
            plan.dirs.push((target, shown_path(&item.source, rel)));
        }
    }

    for file in &item.files {
        plan.considered_files += 1;
        plan.considered_bytes += file.size;

        let shown = shown_path(&item.source, &file.rel);

        if !file.name_ok {
            plan.errors
                .push((shown, ArchiveError::InvalidName.reason()));
            plan.failed = true;
            plan.immediate_done_files += 1;
            plan.immediate_done_bytes += file.size;
            continue;
        }
        if file.encrypted {
            plan.errors.push((shown, ArchiveError::Encrypted.reason()));
            plan.failed = true;
            plan.immediate_done_files += 1;
            plan.immediate_done_bytes += file.size;
            continue;
        }

        // Only reached once both checks above have passed - the real
        // destination path is never even built otherwise (T183's review
        // MAJOR 2).
        let dest_path = if file.rel.as_os_str().is_empty() {
            dest_root.clone()
        } else {
            dest_root.join(&file.rel)
        };

        plan.files.push(PlannedFile {
            item_idx,
            member: file.member,
            dest: dest_path,
            shown,
            size: file.size,
            modified: file.modified,
        });
    }

    plan
}

/// Mutable bookkeeping shared between the `visit`/`on_error` closures
/// `extract_job` hands to [`extract_members`] - both run on the same
/// (worker) thread, never concurrently, so a `RefCell` (not a `Mutex`) is
/// enough to let two separate `FnMut` closures each borrow it transiently.
struct Acc {
    errors: Vec<(PathBuf, String)>,
    item_failed: Vec<bool>,
    /// Parallel to the outer `outputs: Vec<PlannedFile>`: whether each
    /// output has been fully resolved (written, skipped, or errored) - used
    /// so `on_error` (fired for the *first* genuinely-attempted output of a
    /// failing member) never double-reports an output `visit` already
    /// resolved as a conflict-prompt Skip earlier in the same call, and so
    /// anything left `false` when the job stops early (cancelled) can be
    /// told apart from a real success when computing `completed`.
    done: Vec<bool>,
    files_done: u64,
    bytes_done: u64,
    cancelled: bool,
}

/// F40.7's "Copy out" job: builds the [`JobRun`] T185 submits to
/// [`crate::jobs::JobQueue`], reusing its progress/conflict/cancel/error-list
/// machinery exactly as a normal Copy job does.
///
/// For each item (DESIGN.md 5.20 "Extraction"), [`plan_item`] decides what
/// needs doing, entirely without touching the file system:
/// - `!item.name_ok` is refused at once with F40.12's text; nothing under it
///   is ever planned (T180 already guarantees `dirs`/`files` are empty for
///   it), so there is nothing else to do for it.
/// - Otherwise its destination root is `IntoDir(d)` mapped to `d\<item
///   name>`, or `As(p)` mapped to `p` directly, created along with every
///   entry in `item.dirs` (each with a *recursive* create, `create_dir_all`,
///   since it holds only the deepest empty folder per all-empty branch - see
///   `ExtractItem::dirs`'s own doc comment - a single-level create would
///   leave the omitted ancestor levels missing).
/// - Every `item.files` entry whose own `name_ok` is `false`, or whose
///   `encrypted` is `true`, gets its F40.12 error immediately, without ever
///   being read, and without ever building its real destination path at all
///   (T183's review MAJOR 2: the dangerous `dest_root.join(&file.rel)` call
///   is only ever reached once both checks have already passed); every
///   other one becomes a planned output.
///
/// Then one [`extract_members`] pass streams every remaining wanted member,
/// in the archive's own order (not the panel's) - the archive is opened
/// read-only exactly once for the whole job, never once per member. A
/// destination that already exists as a directory is a per-file error at
/// once, with no prompt (Q5's file-vs-directory clash, mirroring
/// `ops::copy::copy_plan_file`'s identical handling - T183's review MAJOR 1);
/// one that exists as a file goes through the job's own conflict prompt
/// (`ops::copy`'s shared [`ConflictPolicy`]/`ctx.ask_conflict`, F3.8), with
/// Overwrite-all/Skip-all remembered for the rest of the job; a cancellation
/// (either at that prompt, or detected between chunks) stops the whole pass,
/// leaving later files untouched and the one actually mid-write removed.
pub fn extract_job(index: Arc<ArchiveIndex>, items: Vec<ExtractItem>, dest: Destination) -> JobRun {
    Box::new(move |ctx| {
        let mut errors: Vec<(PathBuf, String)> = Vec::new();
        let mut item_failed = vec![false; items.len()];
        let mut outputs: Vec<PlannedFile> = Vec::new();
        let mut member_to_outputs: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut total_files = 0u64;
        let mut total_bytes = 0u64;
        let mut files_done = 0u64;
        let mut bytes_done = 0u64;

        for (item_idx, item) in items.iter().enumerate() {
            let plan = plan_item(item_idx, item, &dest);

            errors.extend(plan.errors);
            if plan.failed {
                item_failed[item_idx] = true;
            }
            total_files += plan.considered_files;
            total_bytes += plan.considered_bytes;
            files_done += plan.immediate_done_files;
            bytes_done += plan.immediate_done_bytes;

            for (target, shown) in &plan.dirs {
                if let Err(e) = fs::create_dir_all(target) {
                    errors.push((shown.clone(), e.to_string()));
                    item_failed[item_idx] = true;
                }
            }

            for file in plan.files {
                let out_idx = outputs.len();
                member_to_outputs
                    .entry(file.member)
                    .or_default()
                    .push(out_idx);
                outputs.push(file);
            }
        }

        let wanted: BTreeSet<usize> = member_to_outputs.keys().copied().collect();
        let mut job_cancelled = false;

        if !wanted.is_empty() {
            let outputs_len = outputs.len();
            let acc = RefCell::new(Acc {
                errors: Vec::new(),
                item_failed: vec![false; items.len()],
                done: vec![false; outputs_len],
                files_done,
                bytes_done,
                cancelled: false,
            });
            let mut policy = ConflictPolicy::Ask;
            let files_total = total_files;
            let bytes_total = total_bytes;

            let mut visit =
                |member_idx: usize, reader: &mut dyn Read| -> Result<bool, ArchiveError> {
                    let Some(out_idxs) = member_to_outputs.get(&member_idx).cloned() else {
                        return Ok(true);
                    };
                    let mut first_written: Option<PathBuf> = None;
                    for out_idx in out_idxs {
                        let out = &outputs[out_idx];

                        if ctx.is_cancelled() {
                            acc.borrow_mut().cancelled = true;
                            return Ok(false);
                        }

                        let mut overwrite_confirmed = false;
                        if out.dest.exists() {
                            if out.dest.is_dir() {
                                // Q5's file-vs-directory clash: a per-file
                                // error at once, never a conflict prompt -
                                // mirrors `ops::copy::copy_plan_file`'s
                                // identical handling of the same case (T183's
                                // review MAJOR 1).
                                let mut a = acc.borrow_mut();
                                a.done[out_idx] = true;
                                a.errors.push((
                                    out.shown.clone(),
                                    format!(
                                        "\"{}\" already exists and is not a file",
                                        out.dest.display()
                                    ),
                                ));
                                a.item_failed[out.item_idx] = true;
                                a.files_done += 1;
                                a.bytes_done += out.size;
                                continue;
                            }
                            match policy.resolve(ctx, &out.dest) {
                                None => {
                                    acc.borrow_mut().cancelled = true;
                                    return Ok(false);
                                }
                                Some(false) => {
                                    let mut a = acc.borrow_mut();
                                    a.done[out_idx] = true;
                                    a.files_done += 1;
                                    a.bytes_done += out.size;
                                    a.item_failed[out.item_idx] = true;
                                    continue;
                                }
                                Some(true) => overwrite_confirmed = true,
                            }
                        }

                        {
                            let a = acc.borrow();
                            ctx.progress(Progress {
                                current: out.shown.clone(),
                                files_done: a.files_done,
                                files_total,
                                bytes_done: a.bytes_done,
                                bytes_total,
                            });
                        }

                        if let Some(primary) = first_written.clone() {
                            // A duplicate output for the same member (two marked
                            // items that both resolve to it) - copy from the
                            // file this same call already wrote, rather than
                            // trying to read the archive's own reader twice.
                            if overwrite_confirmed {
                                clear_readonly(&out.dest);
                            }
                            // Unlike the normal write path (`write_chunked`,
                            // which already creates its destination's parent
                            // directory), this branch never went through that
                            // machinery on its own - and `item.dirs` only
                            // lists empty-folder *leaves*, not every
                            // intermediate level, so a nested duplicate
                            // output's own parent folder may not exist yet
                            // (T183's review MINOR A).
                            let copy_result = out
                                .dest
                                .parent()
                                .map(fs::create_dir_all)
                                .unwrap_or(Ok(()))
                                .and_then(|()| fs::copy(&primary, &out.dest).map(|_| ()));
                            match copy_result {
                                Ok(()) => {
                                    apply_mtime(&out.dest, out.modified);
                                    let mut a = acc.borrow_mut();
                                    a.done[out_idx] = true;
                                    a.files_done += 1;
                                    a.bytes_done += out.size;
                                }
                                Err(e) => {
                                    let mut a = acc.borrow_mut();
                                    a.done[out_idx] = true;
                                    a.errors.push((out.shown.clone(), e.to_string()));
                                    a.item_failed[out.item_idx] = true;
                                    a.files_done += 1;
                                    a.bytes_done += out.size;
                                }
                            }
                            if !ctx.is_cancelled() {
                                let a = acc.borrow();
                                ctx.progress(Progress {
                                    current: out.shown.clone(),
                                    files_done: a.files_done,
                                    files_total,
                                    bytes_done: a.bytes_done,
                                    bytes_total,
                                });
                            }
                            continue;
                        }

                        let base_bytes_done = acc.borrow().bytes_done;
                        let shown_for_progress = out.shown.clone();
                        let mut on_progress = |file_bytes_so_far: u64| {
                            let files_done_now = acc.borrow().files_done;
                            ctx.progress(Progress {
                                current: shown_for_progress.clone(),
                                files_done: files_done_now,
                                files_total,
                                bytes_done: base_bytes_done + file_bytes_so_far,
                                bytes_total,
                            });
                        };

                        match write_chunked(
                            reader,
                            &out.dest,
                            overwrite_confirmed,
                            &mut on_progress,
                            &|| ctx.is_cancelled(),
                        ) {
                            Ok(_bytes) => {
                                first_written = Some(out.dest.clone());
                                apply_mtime(&out.dest, out.modified);
                                let mut a = acc.borrow_mut();
                                a.done[out_idx] = true;
                                a.files_done += 1;
                                a.bytes_done += out.size;
                            }
                            Err(WriteError::Cancelled { left_partial_file }) => {
                                let mut a = acc.borrow_mut();
                                a.cancelled = true;
                                if let Some(reason) = left_partial_file {
                                    // Mirrors `ops::copy::execute_plan`'s
                                    // own wording for this case (T183's
                                    // review MINOR 6).
                                    a.errors.push((
                                        out.shown.clone(),
                                        format!(
                                            "cancelled, but could not remove the partial file \
                                             left at \"{}\": {reason}",
                                            out.dest.display()
                                        ),
                                    ));
                                    a.item_failed[out.item_idx] = true;
                                }
                                return Ok(false);
                            }
                            Err(WriteError::Io(e)) => {
                                // Let the backend tell a destination-side write
                                // failure apart from a source-side decoder
                                // failure (its own `TrackedReader`-style
                                // classification) and report it through
                                // `on_error`, exactly once, for every output of
                                // this member still unresolved.
                                return Err(ArchiveError::Io(e));
                            }
                            Err(WriteError::IoWithCleanupFailure {
                                source,
                                cleanup_error,
                            }) => {
                                return Err(ArchiveError::Io(io::Error::new(
                                    source.kind(),
                                    format!(
                                        "{source}; additionally, could not remove the partial \
                                         file left behind: {cleanup_error}"
                                    ),
                                )))
                            }
                        }

                        if !ctx.is_cancelled() {
                            let a = acc.borrow();
                            ctx.progress(Progress {
                                current: out.shown.clone(),
                                files_done: a.files_done,
                                files_total,
                                bytes_done: a.bytes_done,
                                bytes_total,
                            });
                        }
                    }
                    Ok(true)
                };

            let mut on_error = |member_idx: usize, err: ArchiveError| {
                let Some(out_idxs) = member_to_outputs.get(&member_idx) else {
                    return;
                };
                let reason = err.reason();
                let mut a = acc.borrow_mut();
                for &out_idx in out_idxs {
                    if a.done[out_idx] {
                        continue;
                    }
                    a.done[out_idx] = true;
                    let out = &outputs[out_idx];
                    a.errors.push((out.shown.clone(), reason.clone()));
                    a.item_failed[out.item_idx] = true;
                    a.files_done += 1;
                    a.bytes_done += out.size;
                }
            };

            let extract_result = extract_members(
                &index.file,
                index.format,
                &wanted,
                &mut visit,
                &mut on_error,
            );

            let acc_inner = acc.into_inner();
            errors.extend(acc_inner.errors);
            for (idx, failed) in acc_inner.item_failed.into_iter().enumerate() {
                if failed {
                    item_failed[idx] = true;
                }
            }
            job_cancelled = acc_inner.cancelled;

            // Anything never reached (the job stopped early, i.e.
            // cancelled) leaves its owning item incomplete too, even though
            // nothing failed for it specifically - an unattempted file does
            // not count as succeeded.
            for (out_idx, done) in acc_inner.done.into_iter().enumerate() {
                if !done {
                    item_failed[outputs[out_idx].item_idx] = true;
                }
            }

            if let Err(e) = extract_result {
                // The archive itself could not be opened for this pass (e.g.
                // it was replaced or deleted after being read, F40.16) -
                // nothing below was extracted at all.
                errors.push((index.file.clone(), e.reason()));
                item_failed.iter_mut().for_each(|f| *f = true);
            }
        }

        let completed: Vec<PathBuf> = items
            .iter()
            .enumerate()
            .filter(|(idx, _)| !item_failed[*idx])
            .map(|(_, item)| item.source.clone())
            .collect();

        JobOutcome {
            cancelled: job_cancelled,
            errors,
            completed,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// T183's review MINOR 5: a deterministic replacement for the
    /// timing-based "poll a growing file's size" cancel tests, driving
    /// [`write_chunked`] directly. `is_cancelled` flips to `true` starting at
    /// its 2nd call rather than depending on wall-clock timing, so there is
    /// no window where the write could race ahead and finish before
    /// cancellation is observed.
    #[test]
    fn write_chunked_cancel_is_deterministic_and_removes_partial_file() {
        const LEN: usize = CHUNK_SIZE * 3 + 777;
        let data = vec![5u8; LEN];
        let mut reader = std::io::Cursor::new(data);

        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("out.bin");

        let calls = AtomicUsize::new(0);
        let is_cancelled = || {
            // Cancelled starting from the 2nd call - well before the
            // 3-chunk-plus write could ever finish on its own.
            calls.fetch_add(1, Ordering::SeqCst) + 1 >= 2
        };

        let mut progress_calls = Vec::new();
        let result = write_chunked(
            &mut reader,
            &dest,
            false,
            &mut |n| progress_calls.push(n),
            &is_cancelled,
        );

        assert!(
            matches!(
                result,
                Err(WriteError::Cancelled {
                    left_partial_file: None
                })
            ),
            "expected a clean Cancelled with no cleanup failure, got {result:?}"
        );
        assert!(
            !dest.exists(),
            "the partial file must be removed on a deterministic cancel"
        );
    }

    /// T183's review MINOR C: a real, deterministic reproduction of the
    /// `Cancelled { left_partial_file: Some(_) } ` path - the one that
    /// produces user-visible error text (via `extract_job`'s own `errors`
    /// list, mirroring `ops::copy::execute_plan`'s identical wording) - using
    /// the exact technique already proven at `tests/move.rs`'s own
    /// `f4_5_review_finding_3_unremovable_partial_file_on_cancel_is_reported_
    /// as_an_error` test: opening the partial destination file with a share
    /// mode of `FILE_SHARE_READ | FILE_SHARE_WRITE` (deliberately omitting
    /// `FILE_SHARE_DELETE`, unlike `std::fs::File::open`'s own default on
    /// Windows) genuinely blocks the later `fs::remove_file` call inside
    /// [`remove_partial_file`] with a real sharing violation - not a flaky
    /// timing hack. The lock is taken from inside `is_cancelled` itself, on
    /// its 2nd call (right before it returns `true` for the first time), so
    /// there is no race: the file is guaranteed to still be open (by
    /// `write_chunked`'s own `file` handle) and not yet removed at that
    /// point.
    #[test]
    #[cfg(windows)]
    fn write_chunked_cancel_with_a_locked_partial_file_reports_the_cleanup_failure() {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        const LEN: usize = CHUNK_SIZE * 3 + 777;

        let data = vec![6u8; LEN];
        let mut reader = std::io::Cursor::new(data);

        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("out.bin");

        // Stays alive for the rest of the test (held open here, not dropped
        // until explicitly done below), so the lock is still in effect when
        // `write_chunked` attempts its cleanup.
        let held_lock: RefCell<Option<File>> = RefCell::new(None);
        let calls = AtomicUsize::new(0);
        let is_cancelled = || {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 2 {
                let locked = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(&dest)
                    .expect("open the partial dest file to lock it");
                *held_lock.borrow_mut() = Some(locked);
            }
            n >= 2
        };

        let result = write_chunked(&mut reader, &dest, false, &mut |_| {}, &is_cancelled);

        match &result {
            Err(WriteError::Cancelled {
                left_partial_file: Some(_),
            }) => {}
            other => panic!(
                "expected Cancelled with a cleanup failure (the lock must make removal fail), \
                 got {other:?}"
            ),
        }
        assert!(
            dest.exists(),
            "the partial file's removal genuinely failed, so it must still exist"
        );

        drop(held_lock.into_inner());
    }

    #[test]
    fn write_chunked_reports_progress_after_every_chunk() {
        const LEN: usize = CHUNK_SIZE * 2 + 123;
        let data = vec![9u8; LEN];
        let mut reader = std::io::Cursor::new(data);

        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("out.bin");

        let mut progress_calls = Vec::new();
        let result = write_chunked(
            &mut reader,
            &dest,
            false,
            &mut |n| progress_calls.push(n),
            &|| false,
        );
        assert!(matches!(result, Ok(n) if n == LEN as u64), "{result:?}");
        assert_eq!(
            progress_calls,
            vec![CHUNK_SIZE as u64, (CHUNK_SIZE * 2) as u64, LEN as u64],
            "on_progress must fire once per chunk with the cumulative byte count so far"
        );
    }

    // ---- T183's review MAJOR 2: `plan_item`'s three safety guards, each
    // individually unit-tested (and mutation-verified: commenting out any
    // one of them alone makes its own dedicated test below fail) ----------

    fn planned_member(
        member: usize,
        rel: &str,
        size: u64,
        encrypted: bool,
        name_ok: bool,
    ) -> PlannedMember {
        PlannedMember {
            member,
            rel: PathBuf::from(rel),
            size,
            modified: None,
            encrypted,
            name_ok,
        }
    }

    #[test]
    fn plan_item_refuses_an_item_whose_own_name_is_unsafe_without_building_a_destination() {
        // Mirrors `plan(["a", "Q:evil"])` (T180 already guarantees `dirs`/
        // `files` are empty whenever `name_ok` is `false` for the item
        // itself). What this test actually pins down is that `plan_item`
        // never goes on to build *any* real destination path once this
        // guard fires - disabling the `!item.name_ok` check alone (the
        // reviewer's own mutation recipe) makes this fail: `dirs` would
        // then gain a real `(<dest>\Q:evil-shaped path, ..)` entry (which
        // `extract_job` would later `create_dir_all`, landing on a `Q:`
        // drive entirely outside the destination, per `Path::join`'s own
        // drive-prefix quirk) instead of staying empty.
        let item = ExtractItem {
            source: PathBuf::from(r"C:\archive.zip\a\Q:evil"),
            is_dir: true,
            name_ok: false,
            dirs: Vec::new(),
            files: Vec::new(),
        };
        let dest = Destination::IntoDir(PathBuf::from(r"D:\out"));

        let plan = plan_item(0, &item, &dest);

        assert!(plan.failed);
        assert!(plan.dirs.is_empty(), "{:?}", plan.dirs);
        assert!(plan.files.is_empty(), "{:?}", plan.files);
        assert_eq!(
            plan.errors,
            vec![(
                item.source.clone(),
                "the name is not valid on Windows".to_string()
            )]
        );
        assert_eq!(plan.considered_files, 0);
        assert_eq!(plan.immediate_done_files, 0);
    }

    #[cfg(windows)]
    #[test]
    fn plan_item_refuses_each_unsafe_file_independently_and_keeps_the_safe_one() {
        // A safe item ("a") holding a safe file (ok.txt), an ADS-style
        // unsafe file (x.txt:evil) and a drive-prefix-shaped unsafe file
        // directly under the item's own root (Q:x.txt - see
        // `PlannedMember::rel`'s own doc comment for why that one in
        // particular is dangerous if its `rel` were ever joined with
        // `Path::join` instead of checked first). Disabling the per-file
        // `!file.name_ok` check alone makes this fail: both unsafe files
        // would end up in `plan.files` (and so get a real destination path
        // built and actually written) instead of `plan.errors`.
        let ok = planned_member(0, "ok.txt", 40, false, true);
        let ads = planned_member(1, "x.txt:evil", 8, false, false);
        let drive = planned_member(2, "Q:x.txt", 8, false, false);

        let item = ExtractItem {
            source: PathBuf::from(r"C:\archive.zip\a"),
            is_dir: true,
            name_ok: true,
            dirs: Vec::new(),
            files: vec![ok.clone(), ads, drive],
        };
        let dest = Destination::IntoDir(PathBuf::from(r"D:\out"));

        let plan = plan_item(0, &item, &dest);

        assert!(plan.failed);
        assert_eq!(plan.files.len(), 1, "{:?}", plan.files);
        assert_eq!(plan.files[0].member, ok.member);
        assert_eq!(plan.files[0].dest, PathBuf::from(r"D:\out\a\ok.txt"));

        let mut errors = plan.errors;
        errors.sort();
        let mut expected = vec![
            (
                PathBuf::from(r"C:\archive.zip\a\x.txt:evil"),
                "the name is not valid on Windows".to_string(),
            ),
            (
                PathBuf::from(r"C:\archive.zip\a\Q:x.txt"),
                "the name is not valid on Windows".to_string(),
            ),
        ];
        expected.sort();
        assert_eq!(errors, expected);

        assert_eq!(plan.considered_files, 3);
        assert_eq!(plan.considered_bytes, 56);
        assert_eq!(plan.immediate_done_files, 2);
        assert_eq!(plan.immediate_done_bytes, 16);
    }

    #[test]
    fn plan_item_refuses_an_encrypted_file_without_including_it_in_the_planned_outputs() {
        // Disabling the per-file `file.encrypted` check alone makes this
        // fail: the encrypted file would end up in `plan.files` (and so in
        // `wanted`, handed to the real archive backend to actually read)
        // instead of `plan.errors`. A full end-to-end `extract_job` test
        // cannot catch that removal on its own - see `ItemPlan`'s own doc
        // comment: both real backends already independently refuse to
        // decode an encrypted member before ever calling `visit`, so the
        // observable `JobOutcome` would be identical either way. Only this
        // direct, backend-free check of `plan_item`'s own return value
        // actually distinguishes the two.
        let secret = planned_member(0, "secret.txt", 16, true, true);
        let good = planned_member(1, "good.txt", 40, false, true);

        let item = ExtractItem {
            source: PathBuf::from(r"C:\archive.zip\a"),
            is_dir: true,
            name_ok: true,
            dirs: Vec::new(),
            files: vec![secret, good.clone()],
        };
        let dest = Destination::IntoDir(PathBuf::from(r"D:\out"));

        let plan = plan_item(0, &item, &dest);

        assert!(plan.failed);
        assert_eq!(plan.files.len(), 1, "{:?}", plan.files);
        assert_eq!(plan.files[0].member, good.member);
        assert_eq!(
            plan.errors,
            vec![(
                PathBuf::from(r"C:\archive.zip\a\secret.txt"),
                "the file is encrypted. Encrypted archives are not supported".to_string()
            )]
        );
        assert_eq!(plan.immediate_done_files, 1);
        assert_eq!(plan.immediate_done_bytes, 16);
    }
}
