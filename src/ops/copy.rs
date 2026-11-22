//! Chunked copy executor (F3.7-F3.10): builds a [`crate::jobs::JobRun`] that
//! walks a [`Plan`] (T13's `ops::scan::build_plan`) and, for every entry,
//! either creates a directory (merging silently into one that already
//! exists) or copies a file - pausing for a conflict prompt when the
//! destination file already exists (F3.8, including the "all" choices),
//! checking [`JobContext::is_cancelled`] between 1 MiB chunks and cleaning up
//! a partial destination file on cancel (F3.9), and collecting per-file
//! errors instead of aborting the whole job (F3.10).
//!
//! # Reuse by T17 (`ops/mv.rs`)
//! The single-file mechanics - chunked copy with cancel checks, the T14
//! backstop, and mtime/read-only preservation - live in [`copy_file_chunked`],
//! which knows nothing about a whole [`Plan`], job-wide "Overwrite all"/"Skip
//! all" memory, or which top-level source a file belongs to (it does need an
//! `overwrite: bool` telling it whether a conflict was already resolved in
//! the user's favor, so it never truncates a destination on its own - see
//! its own doc comment). T17's cross-volume move fallback (copy one file,
//! then remove the source only once that copy fully succeeded) can call it
//! directly for a single `src`/`dst` pair. [`copy_plan_file`] is the thin
//! per-entry layer on top of it that adds F3.8's conflict prompt for one
//! file; job-wide plumbing (the "all" memory across a whole job/plan,
//! progress totals, per-source completion) lives only in
//! [`copy_job`]/[`execute_plan`], so T17 is free to either drive
//! `copy_plan_file`/`copy_file_chunked` itself per item, or reuse
//! `execute_plan`-style bookkeeping if that turns out to fit its own
//! conflict/cancel rules (F4.5) too. `copy_plan_file`, `ensure_dir` and
//! `execute_plan` are `pub(super)` (visible to `ops` and its submodules,
//! including `ops::mv`) specifically so T17 can reuse them without
//! duplicating this module's conflict-memory/directory-merge/progress-loop
//! logic. [`ConflictPolicy`] itself is `pub(crate)` instead (visible
//! crate-wide) so `archive::extract` (T183, F40.7's "Copy out" job) can
//! resolve its own F3.8 conflicts through this exact same policy/prompt
//! machinery too, rather than duplicating it locally - T183's review found
//! that an earlier local duplicate had already drifted out of sync with the
//! real Overwrite-clears-read-only and file-vs-directory-clash rules
//! implemented here and in [`copy_plan_file`] (that review's own MAJOR 1).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::jobs::{ConflictChoice, JobContext, JobOutcome, JobRun, Progress};

use super::scan::{self, Plan, PlanKind};
use super::Destination;

/// DESIGN.md's "Chunked copy" rule: "1 MiB buffer. Check `is_cancelled()`
/// between chunks."
const CHUNK_SIZE: usize = 1024 * 1024;

/// Errors from [`copy_file_chunked`] copying a single file.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    /// F3.9: the job was cancelled mid-copy. `left_partial_file` is `Some`
    /// (holding the removal failure's message) when the partially written
    /// destination file could NOT be removed afterward (e.g. it's locked by
    /// another process) - callers must surface that instead of silently
    /// leaving the partial file behind (T14 review finding 1). `None` means
    /// it was successfully removed (or had never been created).
    #[error("cancelled")]
    Cancelled { left_partial_file: Option<String> },
    /// The T14 backstop documented on `ops::validate`: `dest` was found to be
    /// the exact same file `src` is being read from (matching volume serial
    /// number + file index on the open handles), independent of any earlier,
    /// purely path-based check. Nothing was written or truncated.
    #[error("refusing to overwrite \"{dest}\": it is the same file as the source")]
    SameFile { dest: PathBuf },
    /// Any other I/O error (source unreadable, destination not writable,
    /// disk full, ...). Any partial destination file that had been written
    /// was successfully removed afterward.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// Same as `Io`, but the partial destination file left by the failed
    /// copy could also NOT be removed afterward - both failures are
    /// reported so a locked/undeletable partial file is never left behind
    /// silently (T14 review finding 1).
    #[error(
        "{source}; additionally, could not remove the partial file left behind: {cleanup_error}"
    )]
    IoWithCleanupFailure {
        source: io::Error,
        cleanup_error: String,
    },
}

/// What a successful [`copy_file_chunked`] call produced: the number of
/// bytes copied, and (T14 review finding 2) an optional warning when the
/// modified time or read-only attribute could not be preserved onto `dst`
/// even though the file's contents were copied fully and correctly - the
/// copy itself is never rolled back for that, only reported.
#[derive(Debug)]
pub struct CopyOutcome {
    pub bytes: u64,
    pub warning: Option<String>,
}

/// Builds the [`JobRun`] (T12) T16 submits to [`crate::jobs::JobQueue`] to
/// copy `sources` to `dest` (F3.5): scans `dest`/`sources` into a [`Plan`]
/// (T13) on the worker thread (never on the UI thread, per DESIGN's
/// "Threading" rule) and executes it.
pub fn copy_job(sources: Vec<PathBuf>, dest: Destination) -> JobRun {
    Box::new(move |ctx| {
        let plan = scan::build_plan(&sources, &dest);
        let mut policy = ConflictPolicy::Ask;
        let base = ProgressBase {
            files_done: 0,
            files_total: plan.total_files,
            bytes_done: 0,
            bytes_total: plan.total_bytes,
        };
        execute_plan(ctx, &sources, &plan, &mut policy, base)
    })
}

/// The F3.6 progress denominators/starting point [`execute_plan`] reports
/// against. [`copy_job`] always starts a fresh plan at `0`/`plan.total_*`
/// (unchanged behavior). `ops::mv` (T17 review finding 5) instead passes a
/// job-wide running total/offset, so a directory's fallback copy reports
/// progress relative to the *whole move job* (every source processed so far,
/// plus this one) rather than resetting to `0`/this-plan-only totals for
/// every top-level source - matching F3.6's "files done / files total" for a
/// job with more than one item.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ProgressBase {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// The user's answer to F3.8's conflict prompt, remembered for the rest of
/// the job once it's "all" (`OverwriteAll`/`SkipAll`), so later conflicts in
/// the same job don't ask again.
pub(crate) enum ConflictPolicy {
    Ask,
    AlwaysOverwrite,
    AlwaysSkip,
}

impl ConflictPolicy {
    /// Resolves what to do about `dest`, which already exists: `Some(true)`
    /// to overwrite, `Some(false)` to skip, `None` if the user cancelled the
    /// whole job at this prompt (F3.9: "Cancel ... at a conflict prompt").
    ///
    /// `pub(crate)` (not just module-private) so `ops::mv` (T17) can resolve
    /// F3.8 conflicts for a file it is *moving* (not copying), and
    /// `archive::extract` (T183) can resolve them for F40.7's "Copy out" job,
    /// through this exact same policy/prompt machinery - per F4.5's "same
    /// conflict handling as F3.8" and T183's review (MAJOR 1).
    pub(crate) fn resolve(&mut self, ctx: &JobContext, dest: &Path) -> Option<bool> {
        match self {
            ConflictPolicy::AlwaysOverwrite => return Some(true),
            ConflictPolicy::AlwaysSkip => return Some(false),
            ConflictPolicy::Ask => {}
        }
        match ctx.ask_conflict(dest) {
            ConflictChoice::Overwrite => Some(true),
            ConflictChoice::Skip => Some(false),
            ConflictChoice::OverwriteAll => {
                *self = ConflictPolicy::AlwaysOverwrite;
                Some(true)
            }
            ConflictChoice::SkipAll => {
                *self = ConflictPolicy::AlwaysSkip;
                Some(false)
            }
            ConflictChoice::Cancel => None,
        }
    }
}

/// The index (into the job's top-level `sources`) that `path` was produced
/// from by `ops::scan::build_plan` - i.e. the first source that `path` is
/// equal to or nested under. `build_plan` scans each source in turn and
/// appends its entries as one contiguous block, so entries never interleave
/// between two different sources; that's what lets [`execute_plan`] track
/// per-source completion with a single "current owner" instead of a full
/// path-to-owner map.
///
/// `pub(super)` (not just module-private) so `ops::pack` (T234, F45.10) can
/// compute the same per-source ownership for its own `completed`/incomplete-
/// source bookkeeping, instead of duplicating this exact rule.
pub(super) fn owning_source_index(sources: &[PathBuf], path: &Path) -> Option<usize> {
    sources.iter().position(|s| path.starts_with(s))
}

/// Runs `plan` to completion (or until cancelled), collecting a
/// [`JobOutcome`] per F3.7-F3.10.
///
/// `policy` is passed in (rather than created fresh here) so a caller that
/// runs more than one [`Plan`] as part of a single logical job - `ops::mv`
/// (T17), which builds one small [`Plan`] per top-level directory source it
/// falls back to copying - can share one job-wide "Overwrite all"/"Skip all"
/// memory across all of them, matching F3.8's "remembered for the rest of
/// the job" for [`copy_job`] too (which simply passes a fresh
/// `ConflictPolicy::Ask` since it only ever builds one `Plan` per job).
/// Likewise, `progress_base` lets that same kind of caller report F3.6
/// progress relative to the whole job instead of resetting to `0`/this-plan-
/// only totals for every `Plan` it runs (T17 review finding 5); `copy_job`
/// passes `ProgressBase { files_done: 0, bytes_done: 0, .. }` with this
/// plan's own totals, which is exactly the previous, single-plan-per-job
/// behavior.
pub(super) fn execute_plan(
    ctx: &JobContext,
    sources: &[PathBuf],
    plan: &Plan,
    policy: &mut ConflictPolicy,
    progress_base: ProgressBase,
) -> JobOutcome {
    let mut errors: Vec<(PathBuf, String)> = plan.skipped.clone();
    // Sources with a scan-time skip under them (Q12 directory
    // symlinks/junctions, or an access-denied subdirectory - see
    // `ops::scan`) can never be "fully processed"; also grows with any
    // execution-time skip/error below.
    let mut incomplete_sources: HashSet<usize> = HashSet::new();
    for (path, _) in &plan.skipped {
        if let Some(idx) = owning_source_index(sources, path) {
            incomplete_sources.insert(idx);
        }
    }

    let mut completed: Vec<PathBuf> = Vec::new();
    let mut cancelled = false;

    let files_total = progress_base.files_total;
    let bytes_total = progress_base.bytes_total;
    let mut files_done: u64 = progress_base.files_done;
    let mut bytes_done: u64 = progress_base.bytes_done;

    // T14 review finding 5: destination directory paths whose `ensure_dir`
    // failed (e.g. a file blocks that name). Every later plan entry nested
    // under one of these is skipped outright - without attempting it and
    // without its own error - so the one real cause (the ancestor's
    // `ensure_dir` failure, already in `errors`) isn't buried under a pile
    // of confusing "path not found"-style errors for everything under it.
    let mut failed_dirs: Vec<PathBuf> = Vec::new();

    let mut current_owner: Option<usize> = None;
    let finalize_owner =
        |completed: &mut Vec<PathBuf>, owner: Option<usize>, incomplete: &HashSet<usize>| {
            if let Some(idx) = owner {
                if !incomplete.contains(&idx) {
                    completed.push(sources[idx].clone());
                }
            }
        };

    for entry in &plan.entries {
        let owner = owning_source_index(sources, &entry.src);
        if owner != current_owner {
            finalize_owner(&mut completed, current_owner, &incomplete_sources);
            current_owner = owner;
        }

        if ctx.is_cancelled() {
            cancelled = true;
            break;
        }

        if failed_dirs.iter().any(|d| entry.dst.starts_with(d)) {
            if let Some(idx) = owner {
                incomplete_sources.insert(idx);
            }
            // Mirror the `FileCopyOutcome::Skipped` accounting below: a file
            // entry skipped because it sits under a failed directory is
            // still "done" as far as the F3.6 progress totals go, so
            // files_done/bytes_done reach files_total/bytes_total by the
            // time the job ends instead of stalling short of 100% (T14
            // review, optional note 1). Dir entries don't need this: they
            // aren't counted in files_total/bytes_total at all (only
            // total_dirs, which the F3.6 strip doesn't use).
            if entry.kind == PlanKind::File {
                files_done += 1;
                bytes_done += fs::metadata(&entry.src).map(|m| m.len()).unwrap_or(0);
            }
            continue;
        }

        match entry.kind {
            PlanKind::Dir => {
                if let Err(e) = ensure_dir(&entry.dst) {
                    errors.push((entry.src.clone(), e.to_string()));
                    failed_dirs.push(entry.dst.clone());
                    if let Some(idx) = owner {
                        incomplete_sources.insert(idx);
                    }
                }
            }
            PlanKind::File => {
                let src_for_progress = entry.src.clone();
                let mut on_progress = |file_bytes_so_far: u64| {
                    ctx.progress(Progress {
                        current: src_for_progress.clone(),
                        files_done,
                        files_total,
                        bytes_done: bytes_done + file_bytes_so_far,
                        bytes_total,
                    });
                };

                let result = copy_plan_file(ctx, &entry.src, &entry.dst, policy, &mut on_progress);
                match result {
                    Ok(FileCopyOutcome::Copied { bytes, warning }) => {
                        files_done += 1;
                        bytes_done += bytes;
                        if let Some(message) = warning {
                            errors.push((entry.src.clone(), message));
                            if let Some(idx) = owner {
                                incomplete_sources.insert(idx);
                            }
                        }
                    }
                    Ok(FileCopyOutcome::Skipped) => {
                        files_done += 1;
                        bytes_done += fs::metadata(&entry.src).map(|m| m.len()).unwrap_or(0);
                        if let Some(idx) = owner {
                            incomplete_sources.insert(idx);
                        }
                    }
                    Ok(FileCopyOutcome::Cancelled { left_partial_file }) => {
                        cancelled = true;
                        if let Some(reason) = left_partial_file {
                            errors.push((
                                entry.src.clone(),
                                format!(
                                    "cancelled, but could not remove the partial file left at \"{}\": {reason}",
                                    entry.dst.display()
                                ),
                            ));
                            if let Some(idx) = owner {
                                incomplete_sources.insert(idx);
                            }
                        }
                    }
                    Err(message) => {
                        files_done += 1;
                        errors.push((entry.src.clone(), message));
                        if let Some(idx) = owner {
                            incomplete_sources.insert(idx);
                        }
                    }
                }

                if !cancelled {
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

        if cancelled {
            break;
        }
    }

    if !cancelled {
        finalize_owner(&mut completed, current_owner, &incomplete_sources);
    }

    JobOutcome {
        cancelled,
        errors,
        completed,
    }
}

/// Creates `dst` as a directory (F3.7: "Empty directories are created too").
/// If it already exists as a directory, this is an idempotent no-op (F3.8:
/// "the contents are merged into it (no prompt)"). If it exists as something
/// else (a file blocking the same name), that's a per-item error (Q5's
/// "file-vs-directory clash"), not a conflict prompt.
pub(super) fn ensure_dir(dst: &Path) -> io::Result<()> {
    match fs::create_dir(dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if dst.is_dir() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "\"{}\" already exists and is not a directory",
                        dst.display()
                    ),
                ))
            }
        }
        Err(e) => Err(e),
    }
}

/// What happened when [`copy_plan_file`] tried to copy one file. `pub(super)`
/// (not just `pub(super) fn copy_plan_file` itself) so a `pub(super)`
/// function can actually return it: see the module doc comment on reuse by
/// T17.
#[derive(Debug)]
pub(super) enum FileCopyOutcome {
    /// `warning` is `Some` when the file's contents were copied byte for
    /// byte, but the modified time or read-only attribute could not be
    /// preserved (T14 review finding 2) - the copy itself is not rolled
    /// back for that, only reported.
    Copied {
        bytes: u64,
        warning: Option<String>,
    },
    Skipped,
    /// `left_partial_file` is `Some` when cancellation happened mid-copy and
    /// the partially written destination file could not be removed
    /// afterward (T14 review finding 1).
    Cancelled {
        left_partial_file: Option<String>,
    },
}

/// F3.8 for one file: if `dst` already exists, asks (or applies a remembered
/// answer from `policy`) before doing anything; otherwise copies straight
/// away via [`copy_file_chunked`].
pub(super) fn copy_plan_file(
    ctx: &JobContext,
    src: &Path,
    dst: &Path,
    policy: &mut ConflictPolicy,
    on_progress: &mut dyn FnMut(u64),
) -> Result<FileCopyOutcome, String> {
    let mut overwrite = false;
    if dst.exists() {
        if dst.is_dir() {
            return Err(format!(
                "\"{}\" already exists and is not a file",
                dst.display()
            ));
        }
        match policy.resolve(ctx, dst) {
            None => {
                return Ok(FileCopyOutcome::Cancelled {
                    left_partial_file: None,
                })
            }
            Some(false) => return Ok(FileCopyOutcome::Skipped),
            Some(true) => overwrite = true,
        }
    }

    if ctx.is_cancelled() {
        return Ok(FileCopyOutcome::Cancelled {
            left_partial_file: None,
        });
    }

    match copy_file_chunked(ctx, src, dst, overwrite, on_progress) {
        Ok(CopyOutcome { bytes, warning }) => Ok(FileCopyOutcome::Copied { bytes, warning }),
        Err(CopyError::Cancelled { left_partial_file }) => {
            Ok(FileCopyOutcome::Cancelled { left_partial_file })
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Copies `src` to `dst` in `CHUNK_SIZE` chunks (DESIGN's "Chunked copy"
/// rule), checking [`JobContext::is_cancelled`] between chunks and removing
/// `dst` if cancelled or on any I/O error (F3.9/F3.10) so a failed/cancelled
/// copy never leaves a truncated file behind - if that removal itself fails
/// (e.g. `dst` is locked by another process), that failure is reported too,
/// via [`CopyError::Cancelled`]'s `left_partial_file` or
/// [`CopyError::IoWithCleanupFailure`] (T14 review finding 1), rather than
/// silently leaving the partial file behind unreported. `on_progress` is
/// called with the cumulative bytes copied *for this file* after every
/// chunk, so a caller can report live progress during a large file's copy.
///
/// `overwrite` must be `true` only when the caller already resolved an F3.8
/// conflict for `dst` in the user's favor (the Overwrite choice) - in that
/// case `dst` is opened with [`File::create`], which truncates it. When
/// `overwrite` is `false` (the caller found no conflict, i.e. `dst` didn't
/// exist), `dst` is instead opened with
/// `OpenOptions::new().write(true).create_new(true)`, which fails instead of
/// silently truncating if `dst` has appeared since that check - closing a
/// TOCTOU race (and the dangling-symlink variant of it, where
/// `Path::exists` reports "doesn't exist" but a write would go through the
/// symlink) that would otherwise bypass the F3.8 conflict prompt entirely
/// (T14 review finding 3). That race window is treated as a per-file error
/// rather than looping back to prompt, since it's narrow and per-job
/// "Overwrite all"/"Skip all" memory lives one layer up, in
/// [`copy_plan_file`]/[`ConflictPolicy`].
///
/// Before opening `dst` for writing, this independently checks (T14
/// backstop, see `ops::validate`'s doc comment) that `dst` isn't the exact
/// same file `src` is being read from, using the open source handle's
/// volume-serial-number + file-index against `dst`'s - a check that doesn't
/// depend on path comparison at all, unlike every check `ops::validate`
/// already ran before this job was even submitted. If `overwrite` is `true`
/// and `dst` already exists and is read-only, the read-only attribute is
/// cleared first so the overwrite can proceed (Q5: "the Overwrite choice
/// clears read-only first") - the *destination's* final read-only attribute
/// is still set to match the source's once the copy succeeds.
///
/// On success, sets `dst`'s modified time to `src`'s (F3.7) and copies
/// `src`'s read-only attribute onto `dst`; if either of those two steps
/// fails, the copy itself is *not* rolled back - the failure is reported
/// through [`CopyOutcome::warning`] instead (T14 review finding 2).
pub fn copy_file_chunked(
    ctx: &JobContext,
    src: &Path,
    dst: &Path,
    overwrite: bool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<CopyOutcome, CopyError> {
    let mut src_file = File::open(src)?;
    let src_meta = src_file.metadata()?;

    if dst.exists() {
        if same_file(&src_file, dst) {
            return Err(CopyError::SameFile {
                dest: dst.to_path_buf(),
            });
        }
        if overwrite {
            if let Ok(existing) = fs::metadata(dst) {
                let mut perms = existing.permissions();
                if perms.readonly() {
                    allow_write(&mut perms);
                    let _ = fs::set_permissions(dst, perms);
                }
            }
        }
    }

    let mut dst_file = if overwrite {
        File::create(dst)?
    } else {
        // No F3.8 conflict was resolved for `dst` - it must never be
        // silently truncated. `create_new` fails instead if `dst` has
        // appeared since the caller's existence check (finding 3).
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)?
    };
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut copied: u64 = 0;

    loop {
        if ctx.is_cancelled() {
            drop(dst_file);
            let left_partial_file = remove_partial_file(dst).err();
            return Err(CopyError::Cancelled { left_partial_file });
        }

        let read = match src_file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(dst_file);
                return Err(cleanup_and_wrap_error(dst, e));
            }
        };
        if let Err(e) = dst_file.write_all(&buf[..read]) {
            drop(dst_file);
            return Err(cleanup_and_wrap_error(dst, e));
        }
        copied += read as u64;
        on_progress(copied);
    }

    let mut warnings: Vec<String> = Vec::new();
    if let Ok(mtime) = src_meta.modified() {
        if let Err(e) = dst_file.set_modified(mtime) {
            warnings.push(format!("could not preserve the modified time: {e}"));
        }
    }
    drop(dst_file);

    if let Err(e) = fs::set_permissions(dst, src_meta.permissions()) {
        warnings.push(format!("could not preserve the read-only attribute: {e}"));
    }

    Ok(CopyOutcome {
        bytes: copied,
        warning: if warnings.is_empty() {
            None
        } else {
            Some(format!("copied, but {}", warnings.join("; ")))
        },
    })
}

/// Attempts to remove `dst` (a partially written destination file left by a
/// cancelled or failed copy), returning `Err(<message>)` when the removal
/// itself fails (e.g. the file is locked) - see [`CopyError`]'s doc comment
/// (T14 review finding 1). Treats "already gone" (including a race where
/// something else removed it first) as success.
fn remove_partial_file(dst: &Path) -> Result<(), String> {
    match fs::remove_file(dst) {
        Ok(()) => Ok(()),
        Err(_) if !dst.exists() => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Builds the right [`CopyError`] for an I/O failure (`source`) that
/// happened while writing `dst`, folding in whether the resulting partial
/// file could be cleaned up afterward (T14 review finding 1).
fn cleanup_and_wrap_error(dst: &Path, source: io::Error) -> CopyError {
    match remove_partial_file(dst) {
        Ok(()) => CopyError::Io(source),
        Err(cleanup_error) => CopyError::IoWithCleanupFailure {
            source,
            cleanup_error,
        },
    }
}

/// Clears the read-only bit so an overwrite (Q5: "the Overwrite choice
/// clears read-only first") or a test's own cleanup can proceed. On Windows
/// this is exactly `Permissions::set_readonly(false)` - the read-only
/// *attribute*, with no other side effect. On Unix, `set_readonly(false)` is
/// documented to instead OR in *every* write bit (owner, group, other,
/// `0o222`), which would make the file world-writable - not what "clear
/// read-only" means here - so this only adds the owner's own write bit
/// (`0o200`) instead, leaving every other permission bit exactly as it was.
#[cfg(windows)]
fn allow_write(perms: &mut fs::Permissions) {
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
}

#[cfg(unix)]
fn allow_write(perms: &mut fs::Permissions) {
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(perms.mode() | 0o200);
}

/// True if `dst` (which must already exist) is the exact same file as the
/// one open as `src_file`, per the open handles' volume serial number + file
/// index (`GetFileInformationByHandle`) - a real-filesystem identity check
/// that doesn't depend on either path's text at all, unlike every check
/// `ops::validate` already ran before this job was even submitted.
///
/// `std::os::windows::fs::MetadataExt::file_index`/`volume_serial_number`
/// would give this same information without any `unsafe` code, but they are
/// still gated behind the unstable `windows_by_handle` feature on stable
/// Rust (rust-lang/rust#63010) - hence the direct FFI call to
/// `GetFileInformationByHandle` here instead, exactly as suggested in
/// `ops::validate`'s own doc comment ("comparing the source and destination's
/// file index/volume serial number on the open handles").
///
/// Returns `false` (never a false positive) whenever this information can't
/// be obtained for either side (`dst` doesn't exist, or the API call fails
/// for some other reason) - this is only a backstop on top of `validate`'s
/// own checks, not the only line of defense, so a failure here must not
/// block an otherwise-legitimate copy. The actual comparison is
/// [`same_identity`], a pure helper kept separate so it can be unit-tested
/// without opening any real file (Q94, 5.9 "Copy engine").
#[cfg(windows)]
fn same_file(src_file: &File, dst: &Path) -> bool {
    let Ok(dst_file) = File::open(dst) else {
        return false;
    };
    let (Some(src_info), Some(dst_info)) = (
        win::file_information(src_file),
        win::file_information(&dst_file),
    ) else {
        return false;
    };
    same_identity(&src_info, &dst_info)
}

/// The Unix twin of the Windows body above (Q94, 5.9 "Copy engine"): the
/// same real-filesystem identity check, using `stat`'s device + inode number
/// (`std::os::unix::fs::MetadataExt::dev`/`ino`) instead of a volume serial
/// number + file index - Unix's own stable, unique-per-file identity, no
/// `unsafe` or FFI needed. Same "never a false positive" rule as the Windows
/// body: any metadata failure (`dst` gone, a permissions error, ...) returns
/// `false` rather than blocking an otherwise-legitimate copy.
#[cfg(unix)]
fn same_file(src_file: &File, dst: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(src_meta) = src_file.metadata() else {
        return false;
    };
    let Ok(dst_meta) = fs::metadata(dst) else {
        return false;
    };
    src_meta.dev() == dst_meta.dev() && src_meta.ino() == dst_meta.ino()
}

#[cfg(not(any(windows, unix)))]
fn same_file(_src_file: &File, _dst: &Path) -> bool {
    false
}

/// The pure comparison behind [`same_file`] (Q94, 5.9 "Copy engine"): two
/// `BY_HANDLE_FILE_INFORMATION` records are the same file when they share a
/// volume serial number and a file index - except that a file index of
/// `0`/`0` (`nFileIndexHigh`/`nFileIndexLow` both zero) on *either* side is
/// treated as unknown, never as a match. Some SMB servers report file index
/// 0 for every file; without this, two different files on one such share
/// would look like the same file, and a copy between them would be wrongly
/// refused.
#[cfg(windows)]
fn same_identity(a: &win::ByHandleFileInformation, b: &win::ByHandleFileInformation) -> bool {
    let index_unknown =
        |info: &win::ByHandleFileInformation| info.nFileIndexHigh == 0 && info.nFileIndexLow == 0;
    if index_unknown(a) || index_unknown(b) {
        return false;
    }
    a.dwVolumeSerialNumber == b.dwVolumeSerialNumber
        && a.nFileIndexHigh == b.nFileIndexHigh
        && a.nFileIndexLow == b.nFileIndexLow
}

/// Minimal raw bindings for `GetFileInformationByHandle`, just enough to
/// read the two fields [`same_file`] needs (volume serial number + file
/// index). Kept private to this module - this is not a general-purpose
/// Windows API wrapper, just the smallest safe surface for one backstop
/// check, per DESIGN.md's CLAUDE.md guidance to avoid `unsafe` except where
/// the design calls for it (T13's own doc comment explicitly recommends this
/// exact check).
#[cfg(windows)]
mod win {
    use std::fs::File;
    use std::os::raw::c_void;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct Filetime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    #[allow(non_snake_case)] // mirrors the Win32 BY_HANDLE_FILE_INFORMATION field names.
    pub struct ByHandleFileInformation {
        // Every field is `pub` (not just the three `same_identity` reads)
        // so the outer module's tests can build one with struct-update
        // syntax (`..Default::default()`) - functional record update does
        // not bypass a field's privacy just because the rest come from
        // `Default::default()`, even for a type this module already
        // exposes as `pub`.
        pub dwFileAttributes: u32,
        pub ftCreationTime: Filetime,
        pub ftLastAccessTime: Filetime,
        pub ftLastWriteTime: Filetime,
        pub dwVolumeSerialNumber: u32,
        pub nFileSizeHigh: u32,
        pub nFileSizeLow: u32,
        pub nNumberOfLinks: u32,
        pub nFileIndexHigh: u32,
        pub nFileIndexLow: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn GetFileInformationByHandle(
            hfile: *mut c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }

    /// `None` if the API call fails (invalid handle, I/O error, ...).
    pub fn file_information(file: &File) -> Option<ByHandleFileInformation> {
        let mut info = ByHandleFileInformation::default();
        // SAFETY: `handle` comes from `AsRawHandle` on a `File` that is kept
        // alive for the whole call (borrowed as `&File`), so it's a valid,
        // open handle. `info` is a valid, properly sized, writable
        // `#[repr(C)]` struct matching Win32's `BY_HANDLE_FILE_INFORMATION`
        // layout, and only this call writes through the pointer.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            None
        } else {
            Some(info)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    // ---- Q94/5.9 "Copy engine": `same_identity`'s zero-file-index rule ----

    #[cfg(windows)]
    fn file_info(volume: u32, index_high: u32, index_low: u32) -> win::ByHandleFileInformation {
        win::ByHandleFileInformation {
            dwVolumeSerialNumber: volume,
            nFileIndexHigh: index_high,
            nFileIndexLow: index_low,
            ..Default::default()
        }
    }

    #[cfg(windows)]
    #[test]
    fn same_identity_treats_a_zero_file_index_as_unknown_even_on_the_same_volume() {
        let a = file_info(1, 0, 0);
        let b = file_info(1, 0, 0);
        assert!(
            !same_identity(&a, &b),
            "a zero file index on either side must never count as a match"
        );
    }

    #[cfg(windows)]
    #[test]
    fn same_identity_is_true_for_two_equal_nonzero_indexes_on_the_same_volume() {
        let a = file_info(1, 5, 9);
        let b = file_info(1, 5, 9);
        assert!(same_identity(&a, &b));
    }

    /// A `JobContext` can only be constructed by `jobs::run_job` (its fields
    /// are private to that module), so these unit tests - which want to call
    /// `copy_file_chunked`/`copy_plan_file` directly, without a whole
    /// `JobQueue` - go through a real `JobQueue` with a trivial job whose
    /// body hands the `&JobContext` back out over a channel. `tests/copy.rs`
    /// covers the same code paths end-to-end through `JobQueue::submit`;
    /// this only exists to isolate the backstop and chunked-copy mechanics
    /// without a whole `Plan`/conflict dance around them.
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

    #[test]
    fn same_path_source_and_destination_is_rejected_by_the_backstop() {
        // Isolated exercise of the T14 backstop, independent of
        // `ops::validate`/`resolve_destination`: call the executor's own
        // machinery directly with `src == dst`.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        fs::write(&path, b"hello").expect("write");

        let result = with_job_context({
            let path = path.clone();
            move |ctx| copy_file_chunked(ctx, &path, &path, true, &mut |_| {})
        });

        match result {
            Err(CopyError::SameFile { dest }) => assert_eq!(dest, path),
            other => panic!("expected CopyError::SameFile, got {other:?}"),
        }
        assert_eq!(
            fs::read(&path).expect("file must be untouched"),
            b"hello",
            "the backstop must refuse to touch the file, not truncate it"
        );
    }

    #[test]
    fn copy_plan_file_also_hits_the_backstop_for_a_forced_same_path_conflict() {
        // Same idea, but through `copy_plan_file` - i.e. as `execute_plan`
        // would call it for a `PlanEntry` whose `src` and `dst` happen to be
        // the same path (a scenario `resolve_destination`/`validate` are
        // designed to reject long before a job is ever submitted, per T13 -
        // this proves the executor doesn't *also* need that upstream
        // rejection to stay safe).
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        fs::write(&path, b"hello").expect("write");

        let result = with_job_context({
            let path = path.clone();
            move |ctx| {
                let mut policy = ConflictPolicy::AlwaysOverwrite;
                copy_plan_file(ctx, &path, &path, &mut policy, &mut |_| {})
            }
        });

        assert!(
            matches!(&result, Err(msg) if msg.contains("same file")),
            "expected a same-file error, got {result:?}"
        );
        assert_eq!(fs::read(&path).expect("file must be untouched"), b"hello");
    }

    #[test]
    fn chunked_copy_preserves_bytes_mtime_and_readonly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("dst.bin");
        fs::write(&src, vec![7u8; CHUNK_SIZE + 12345]).expect("write");

        let mtime = std::time::SystemTime::now() - Duration::from_secs(3600);
        fs::OpenOptions::new()
            .write(true)
            .open(&src)
            .expect("open for write")
            .set_modified(mtime)
            .expect("set_modified");
        let mut perms = fs::metadata(&src).expect("metadata").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src, perms).expect("set_permissions");

        let mut seen_progress = Vec::new();
        let result = with_job_context({
            let src = src.clone();
            let dst = dst.clone();
            move |ctx| {
                let mut progress = Vec::new();
                let outcome = copy_file_chunked(ctx, &src, &dst, false, &mut |n| progress.push(n));
                (outcome, progress)
            }
        });
        let (outcome, progress) = result;
        seen_progress.extend(progress);

        let CopyOutcome { bytes, warning } = outcome.expect("copy must succeed");
        assert_eq!(bytes, (CHUNK_SIZE + 12345) as u64);
        assert_eq!(
            warning, None,
            "mtime/read-only preservation must succeed here, no warning expected"
        );
        assert!(
            seen_progress.len() >= 2,
            "expected more than one progress callback for a file spanning 2 chunks, got {seen_progress:?}"
        );

        assert_eq!(
            fs::read(&src).expect("read src"),
            fs::read(&dst).expect("read dst")
        );
        let dst_meta = fs::metadata(&dst).expect("dst metadata");
        assert_eq!(
            dst_meta
                .modified()
                .expect("modified")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration_since")
                .as_secs(),
            mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration_since")
                .as_secs(),
        );
        assert!(dst_meta.permissions().readonly(), "read-only must be kept");

        // Cleanup: the source is read-only, which would otherwise make the
        // TempDir's own Drop cleanup fail. Same `allow_write` helper
        // production code uses, so this never makes the file world-writable
        // on Unix either.
        let mut perms = fs::metadata(&src).expect("metadata").permissions();
        allow_write(&mut perms);
        fs::set_permissions(&src, perms).expect("clear readonly for cleanup");
    }

    #[test]
    fn cancel_mid_copy_removes_partial_destination_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("dst.bin");
        fs::write(&src, vec![9u8; CHUNK_SIZE * 5]).expect("write");

        let (tx, rx) = mpsc::channel();
        // T14 review finding 6: without this, the worker thread could race
        // ahead and finish copying all remaining chunks before the test
        // thread's `queue.cancel(id)` call is even observed, letting the
        // test pass without actually proving cancellation stops the copy.
        // The worker blocks on this after signalling the first chunk, until
        // the test confirms `cancel()` has been called.
        let (cancel_confirmed_tx, cancel_confirmed_rx) = mpsc::channel::<()>();
        let queue = crate::jobs::JobQueue::new(Box::new(|| {}));
        let id = queue.submit(Box::new({
            let src = src.clone();
            let dst = dst.clone();
            move |ctx| {
                let mut first_chunk_seen = false;
                let result = copy_file_chunked(ctx, &src, &dst, false, &mut |_| {
                    if !first_chunk_seen {
                        first_chunk_seen = true;
                        let _ = tx.send(());
                        let _ = cancel_confirmed_rx.recv_timeout(Duration::from_secs(5));
                    }
                });
                JobOutcome {
                    cancelled: matches!(result, Err(CopyError::Cancelled { .. })),
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }
        }));

        rx.recv_timeout(Duration::from_secs(5))
            .expect("first chunk callback did not fire in time");
        queue.cancel(id);
        cancel_confirmed_tx
            .send(())
            .expect("worker thread must still be waiting for cancel confirmation");

        let start = std::time::Instant::now();
        loop {
            let events = queue.poll();
            if events
                .iter()
                .any(|e| matches!(e, crate::jobs::JobEvent::Finished(fid, _) if *fid == id))
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "job did not finish in time"
            );
            thread::sleep(Duration::from_millis(5));
        }

        assert!(
            !dst.exists(),
            "partial destination file must be removed on cancel"
        );
    }
}
