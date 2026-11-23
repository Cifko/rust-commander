//! Move executor (F4.3-F4.6): for each top-level source, tries an atomic
//! rename first - via a small `MoveFileExW` FFI wrapper (see the `win`
//! submodule at the bottom of this file) rather than `std::fs::rename`
//! directly, so a no-conflict rename can't silently replace something that
//! appears at the destination in the narrow window between checking
//! `dst.exists()` and actually renaming (T17 review finding 4) - and only
//! falls back to `ops::copy`'s chunked-copy machinery (then removing the
//! source) when that isn't possible: a cross-device error (F4.4), or an
//! existing destination directory that needs merging (F3.8, reused via
//! F4.5). The merge case is itself optimized per F4.3 to still use real,
//! byte-free renames file-by-file wherever it can - see
//! [`move_dir_merging_same_volume_first`].
//!
//! # Reuse of `ops::copy`
//! Every byte actually moves through [`super::copy::copy_file_chunked`] (for
//! a single fallback file) or [`super::copy::execute_plan`] (for a whole
//! fallback/merge subtree, built from [`super::scan::build_plan`]) - this
//! module never duplicates the chunked-copy loop, the F3.8 conflict-prompt
//! machinery ([`super::copy::ConflictPolicy`]), or F3.7's mtime/read-only
//! preservation. What's new here is only: deciding *whether* a rename can be
//! attempted at all, detecting a cross-device failure, removing the source
//! only once a fallback copy is completely done - never in one
//! `fs::remove_dir_all`, see [`move_dir_via_copy`]/[`remove_plan_source`] -
//! and translating every `Plan`/single-file's own locally-scoped progress
//! into one running, job-wide `files_done`/`files_total`/`bytes_done`/
//! `bytes_total` (see [`JobProgress`]), so F3.6's progress doesn't reset to
//! a tiny local total for every top-level source in a multi-item move job
//! (T17 review finding 5).
//!
//! # Test-only forced fallback
//! [`move_job_with_fallback_forced`] is identical to [`move_job`] except
//! every item is forced onto the copy+remove fallback path, even on a
//! single volume - the "test-only switch" DESIGN.md's "Move" rule calls for,
//! since a real cross-device error can't be produced in a test environment
//! without two physical (or virtual) drives. It is `pub` (not
//! `pub(crate)`/`cfg(test)`) purely so `tests/move.rs` - a separate
//! integration-test crate that only sees this crate's public API - can call
//! it; it must never be wired into the real UI (`ops::mv::move_job` is what
//! T18 submits for F6).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::jobs::{JobContext, JobOutcome, JobRun, Progress};

use super::copy::{self, ConflictPolicy, CopyError, CopyOutcome, ProgressBase};
use super::scan::{self, Plan, PlanEntry, PlanKind};
use super::Destination;

/// Builds the [`JobRun`] T18 submits to [`crate::jobs::JobQueue`] for F6
/// (move `sources` to `dest`), mirroring [`super::copy::copy_job`]'s shape.
pub fn move_job(sources: Vec<PathBuf>, dest: Destination) -> JobRun {
    Box::new(move |ctx| execute_move(ctx, &sources, &dest, false))
}

/// Test-only: see the module doc comment's "Test-only forced fallback"
/// section.
pub fn move_job_with_fallback_forced(sources: Vec<PathBuf>, dest: Destination) -> JobRun {
    Box::new(move |ctx| execute_move(ctx, &sources, &dest, true))
}

/// The Windows raw OS error for `ERROR_NOT_SAME_DEVICE`, per DESIGN.md's
/// "Move" rule ("a cross-device error (Windows `ERROR_NOT_SAME_DEVICE`, raw
/// OS error 17)"). [`win::move_file`] deliberately never passes
/// `MOVEFILE_COPY_ALLOWED`, so a cross-device rename attempt still fails
/// with this exact code, same as `std::fs::rename` did. Gated behind
/// `cfg(windows)` because `17` is a different, unrelated error on other
/// platforms (e.g. `EEXIST` on Unix) and must not be mistaken for a
/// cross-device failure there.
#[cfg(windows)]
const ERROR_NOT_SAME_DEVICE: i32 = 17;

/// The Unix raw OS error for `EXDEV` (Q94, 5.9 "Copy engine"): a rename
/// across a mount boundary - a local folder and a mounted share, or two
/// different mounted shares - fails with this code on macOS and Linux
/// (`std::fs::rename`'s own Unix `EXDEV` for a cross-device rename), the
/// same role `ERROR_NOT_SAME_DEVICE` plays on Windows above. This check is
/// compiled only under `cfg(unix)`: on Windows, raw error 18 is
/// `ERROR_NO_MORE_FILES`, a real possible value unrelated to a cross-device
/// move, so it must not be checked there.
#[cfg(unix)]
const EXDEV: i32 = 18;

fn is_cross_device_error(e: &io::Error) -> bool {
    let code = e.raw_os_error();
    #[cfg(windows)]
    let is_cross_device = code == Some(ERROR_NOT_SAME_DEVICE);
    #[cfg(unix)]
    let is_cross_device = code == Some(EXDEV);
    #[cfg(not(any(windows, unix)))]
    let is_cross_device = false;
    is_cross_device
}

#[cfg(test)]
mod cross_device_tests {
    // Q94/5.9 "Copy engine": `is_cross_device_error` must recognize both
    // Windows' `ERROR_NOT_SAME_DEVICE` (17) and, on Unix, `EXDEV` (18) - the
    // raw OS error a rename across a mount boundary fails with on each
    // platform.
    use super::*;

    fn with_raw_os_error(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    #[cfg(windows)]
    #[test]
    fn raw_error_17_is_cross_device_on_windows() {
        assert!(is_cross_device_error(&with_raw_os_error(17)));
    }

    #[test]
    fn an_unrelated_raw_error_is_not_cross_device() {
        assert!(!is_cross_device_error(&with_raw_os_error(3)));
    }

    #[cfg(unix)]
    #[test]
    fn raw_error_18_is_cross_device_under_cfg_unix() {
        assert!(is_cross_device_error(&with_raw_os_error(18)));
    }

    /// On Windows, raw error 18 is `ERROR_NO_MORE_FILES`, unrelated to a
    /// cross-device move - the `EXDEV` check above is compiled only under
    /// `cfg(unix)`, so it must never fire here.
    #[cfg(windows)]
    #[test]
    fn raw_error_18_is_not_cross_device_on_windows() {
        assert!(!is_cross_device_error(&with_raw_os_error(18)));
    }
}

/// Runs the whole move job: one [`move_one_item`] call per top-level source,
/// sharing a single job-wide [`ConflictPolicy`] so F3.8's "Overwrite
/// all"/"Skip all" (F4.5) is remembered across every source and every
/// fallback subtree in the job (T17 review finding 1: this used to be reset
/// to a fresh `ConflictPolicy::Ask` inside [`move_dir_via_copy`] for every
/// directory source, so an earlier "Overwrite all"/"Skip all" answer was
/// silently forgotten for the next one), and a single job-wide
/// [`JobProgress`] so F3.6's progress accumulates across every source too
/// (finding 5).
fn execute_move(
    ctx: &JobContext,
    sources: &[PathBuf],
    dest: &Destination,
    force_fallback: bool,
) -> JobOutcome {
    let mut errors = Vec::new();
    let mut completed = Vec::new();
    let mut cancelled = false;
    let mut policy = ConflictPolicy::Ask;
    let mut progress = JobProgress::new();

    for src in sources {
        if ctx.is_cancelled() {
            cancelled = true;
            break;
        }
        let dst = scan::dest_for_source(dest, src);
        match move_one_item(ctx, src, &dst, &mut policy, &mut progress, force_fallback) {
            ItemOutcome::Completed => completed.push(src.clone()),
            ItemOutcome::NotCompleted(item_errors) => errors.extend(item_errors),
            ItemOutcome::Cancelled(item_errors) => {
                errors.extend(item_errors);
                cancelled = true;
            }
        }
        if cancelled {
            break;
        }
    }

    JobOutcome {
        cancelled,
        errors,
        completed,
    }
}

/// What happened trying to move one top-level source.
enum ItemOutcome {
    Completed,
    /// Not fully moved (a per-item error, or F3.8's Skip); the source is
    /// left exactly as it was.
    NotCompleted(Vec<(PathBuf, String)>),
    /// The job was cancelled while processing this item (F3.9/F4.5). Usually
    /// the source is left exactly as it was; the one exception is a
    /// partially written destination file that itself could not be removed
    /// (e.g. it's locked) - reported here as a per-item error rather than
    /// silently dropped (T17 review finding 3), matching
    /// `ops::copy::execute_plan`'s own handling of the same situation.
    Cancelled(Vec<(PathBuf, String)>),
}

/// Moves a single top-level source `src` to `dst` (F4.3-F4.6), resolving an
/// F3.8 conflict first if `dst` already exists.
fn move_one_item(
    ctx: &JobContext,
    src: &Path,
    dst: &Path,
    policy: &mut ConflictPolicy,
    progress: &mut JobProgress,
    force_fallback: bool,
) -> ItemOutcome {
    let src_is_dir = src.is_dir();

    if dst.exists() {
        if dst.is_dir() {
            if src_is_dir {
                // F3.8: "When a destination directory already exists, the
                // contents are merged into it (no prompt)" - handled by
                // scanning+copying into it, same as a plain copy job would,
                // but optimized to use real renames per file where possible
                // (F4.3, T17 review finding 6).
                return move_dir_merging_same_volume_first(
                    ctx,
                    src,
                    dst,
                    policy,
                    progress,
                    force_fallback,
                );
            }
            return ItemOutcome::NotCompleted(vec![(
                src.to_path_buf(),
                format!("\"{}\" already exists and is not a file", dst.display()),
            )]);
        }
        if src_is_dir {
            return ItemOutcome::NotCompleted(vec![(
                src.to_path_buf(),
                format!(
                    "\"{}\" already exists and is not a directory",
                    dst.display()
                ),
            )]);
        }
        // A real F3.8 conflict: two files. Ask (or apply a remembered
        // job-wide answer) *before* ever touching `dst` - a plain rename
        // (whether `std::fs::rename` or our own `win::move_file` with
        // `replace_existing: true`) would otherwise silently overwrite an
        // existing destination file without ever going through F3.8's
        // prompt. Checking existence first and only renaming once a
        // conflict is resolved (or confirmed absent, in the `!dst.exists()`
        // branch below) closes that gap for the common case; [`win::move_file`]
        // additionally closes the narrow TOCTOU race between that check and
        // the actual rename (T17 review finding 4) - see its own doc
        // comment.
        return match policy.resolve(ctx, dst) {
            None => ItemOutcome::Cancelled(Vec::new()),
            Some(false) => ItemOutcome::NotCompleted(Vec::new()),
            Some(true) => file_result_to_item(
                move_single_file(ctx, src, dst, true, force_fallback, progress),
                src,
                dst,
            ),
        };
    }

    if src_is_dir {
        if !force_fallback {
            if ctx.is_cancelled() {
                return ItemOutcome::Cancelled(Vec::new());
            }
            match win::move_file(src, dst, false) {
                // F4.3: the whole tree moves in one atomic rename, no bytes
                // copied, no recursive scan needed at all.
                Ok(()) => return ItemOutcome::Completed,
                Err(e) if is_cross_device_error(&e) => {} // fall through to the copy fallback
                Err(e) => {
                    return ItemOutcome::NotCompleted(vec![(src.to_path_buf(), e.to_string())])
                }
            }
        }
        move_dir_via_copy(ctx, src, dst, policy, progress)
    } else {
        file_result_to_item(
            move_single_file(ctx, src, dst, false, force_fallback, progress),
            src,
            dst,
        )
    }
}

/// Turns a [`move_single_file`] result into an [`ItemOutcome`], surfacing a
/// partial destination file that could not be cleaned up on cancel as a
/// per-item error (T17 review finding 3) instead of silently dropping it -
/// `dst` is only used for that message.
fn file_result_to_item(
    result: Result<FileMoveOutcome, String>,
    src: &Path,
    dst: &Path,
) -> ItemOutcome {
    match result {
        Ok(FileMoveOutcome::Moved) => ItemOutcome::Completed,
        Ok(FileMoveOutcome::Cancelled {
            left_partial_file: None,
        }) => ItemOutcome::Cancelled(Vec::new()),
        Ok(FileMoveOutcome::Cancelled {
            left_partial_file: Some(reason),
        }) => ItemOutcome::Cancelled(vec![(
            src.to_path_buf(),
            format!(
                "cancelled, but could not remove the partial file left at \"{}\": {reason}",
                dst.display()
            ),
        )]),
        Err(message) => ItemOutcome::NotCompleted(vec![(src.to_path_buf(), message)]),
    }
}

/// Job-wide files/bytes progress across every top-level source in one move
/// job (F3.6, T17 review finding 5): grows its running totals lazily, only
/// when a chunk of work's size becomes known "for free" - a single file's
/// `fs::metadata` call, or a directory's [`scan::Plan`] once one is built
/// anyway for its fallback/merge copy - rather than via an eager, full
/// recursive pre-scan of every source up front, which would cost F4.3's
/// "near-instant" same-volume directory rename its whole point. A
/// same-volume directory rename that never needs a `Plan` at all is
/// therefore never reflected in these totals - it's already done by the
/// time anyone could see it in the operations strip anyway.
#[derive(Debug, Default)]
struct JobProgress {
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    bytes_total: u64,
}

impl JobProgress {
    fn new() -> Self {
        Self::default()
    }

    /// Registers `files`/`bytes` of work about to start (a `Plan`'s totals,
    /// or one file's size), returning the [`ProgressBase`] snapshot to
    /// report progress against while that work is running: `done` stays
    /// where it was, `total` grows to include the new work.
    fn begin(&mut self, files: u64, bytes: u64) -> ProgressBase {
        self.files_total += files;
        self.bytes_total += bytes;
        ProgressBase {
            files_done: self.files_done,
            files_total: self.files_total,
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
        }
    }

    /// Marks `files`/`bytes` - previously registered via [`Self::begin`] -
    /// as done, once that work has finished (successfully or not; skipped
    /// only when the job was cancelled mid-way, since no further progress is
    /// reported once the job ends anyway).
    fn advance(&mut self, files: u64, bytes: u64) {
        self.files_done += files;
        self.bytes_done += bytes;
    }

    /// `begin` immediately followed by `advance` - for work that completes
    /// atomically with no observable in-between state (a same-volume
    /// rename), so it's simply folded straight into the running totals
    /// without ever being reported mid-flight.
    fn complete_immediately(&mut self, files: u64, bytes: u64) {
        self.begin(files, bytes);
        self.advance(files, bytes);
    }
}

/// A top-level directory source that needs more than a single atomic
/// rename - either because the plain rename attempt in [`move_one_item`] hit
/// a cross-device error (F4.4), or because
/// [`move_job_with_fallback_forced`] forces this path unconditionally. (The
/// "`dst` already exists" merge case goes through
/// [`move_dir_merging_same_volume_first`] instead, which can skip real byte
/// copies per file - see its own doc comment.)
///
/// Builds one small [`scan::Plan`] for just this source and runs it through
/// [`copy::execute_plan`] exactly like a copy job would - which also gives
/// F3.8's conflict prompts and silent directory merging for free, satisfying
/// F4.5's "same conflict handling as F3.8" without reimplementing it.
///
/// Per F4.4's "a source is only removed once its whole copy succeeded":
/// nothing is removed from `src` while the copy is running. Only once
/// `copy::execute_plan` reports this source as fully `completed` (no
/// per-file errors or skips anywhere under it) and the job wasn't cancelled,
/// the source is cleaned up entry-by-entry via [`remove_plan_source`]: every
/// *file* the plan actually processed is removed with `fs::remove_file`,
/// then every *directory* the plan covers is removed, deepest first, with
/// the **non-recursive** `fs::remove_dir`. This is never a single top-level
/// `fs::remove_dir_all`, which would delete whatever happens to be in `src`
/// at cleanup time rather than specifically what the plan actually processed
/// (T17 review finding 2: reproduced data loss when a new file was written
/// into `src` mid-copy and silently deleted, purely because
/// `remove_dir_all` doesn't care what's actually in the directory it is told
/// to obliterate). Using the non-recursive `remove_dir` means a directory
/// that unexpectedly still has extra content in it at cleanup time (exactly
/// that scenario) makes `remove_dir` fail loudly ("directory not empty")
/// instead of silently destroying it: reported as a per-item error, with the
/// source correctly left as *not* fully removed (`ItemOutcome::NotCompleted`)
/// rather than reporting success on a partially cleaned up source.
fn move_dir_via_copy(
    ctx: &JobContext,
    src: &Path,
    dst: &Path,
    policy: &mut ConflictPolicy,
    progress: &mut JobProgress,
) -> ItemOutcome {
    let owned_src = src.to_path_buf();
    let plan = scan::build_plan(
        std::slice::from_ref(&owned_src),
        &Destination::As(dst.to_path_buf()),
    );
    let base = progress.begin(plan.total_files, plan.total_bytes);
    let sub = copy::execute_plan(ctx, std::slice::from_ref(&owned_src), &plan, policy, base);

    if sub.cancelled {
        return ItemOutcome::Cancelled(sub.errors);
    }
    progress.advance(plan.total_files, plan.total_bytes);

    if sub.completed.contains(&owned_src) {
        // No entry here was ever renamed away directly (this path never
        // attempts a per-file rename, unlike the merge path below) - nothing
        // to exclude from cleanup.
        let removal_errors = remove_plan_source(&plan, &std::collections::HashSet::new());
        if removal_errors.is_empty() {
            ItemOutcome::Completed
        } else {
            let mut errors = sub.errors;
            errors.extend(removal_errors);
            ItemOutcome::NotCompleted(errors)
        }
    } else {
        ItemOutcome::NotCompleted(sub.errors)
    }
}

/// F4.4's "the source is only removed once its whole copy succeeded":
/// removes every *file* (`fs::remove_file`) and, deepest first, every
/// *directory* (the **non-recursive** `fs::remove_dir`) that `plan` covers -
/// never a single top-level `fs::remove_dir_all`, which would delete
/// whatever happens to be in the source directory at cleanup time rather
/// than specifically what the plan actually processed (T17 review finding
/// 2). `plan.entries` is topologically ordered so that every directory
/// appears before its own descendants ([`scan::build_plan`]'s `walk_dir`
/// always pushes a directory before recursing into it); iterating it in
/// reverse therefore removes every file/subdirectory before the directory
/// that contains it, so `fs::remove_dir` - which fails on a non-empty
/// directory, unlike `remove_dir_all` - only ever has to remove a directory
/// the plan itself has already emptied, and correctly fails loudly instead
/// of silently deleting anything extra that was written into it during the
/// copy but was never part of the plan.
///
/// A file/directory that's already gone (e.g. a rename already moved it, in
/// [`move_dir_merging_same_volume_first`]'s per-file fast path) is treated
/// as success, not an error - matching the "already gone" handling used
/// elsewhere in this module/`ops::copy`. Every other removal failure is
/// collected and returned rather than aborting after the first one, so a
/// caller can report every entry that couldn't be cleaned up, not just the
/// first, and correctly treat the source as not fully removed. An empty
/// returned `Vec` means everything was removed successfully.
///
/// `already_renamed` - every `entry.src` (from
/// [`move_dir_merging_same_volume_first`]'s per-file rename pass) that was
/// *already* successfully renamed away before this function ever runs - is
/// skipped entirely: neither `remove_file` nor even an `exists()` check is
/// performed against that path again (T17 review finding 4, this round).
/// Without this, a path that a rename had already vacated could, by the time
/// cleanup finally ran, have been reoccupied by unrelated new content (e.g.
/// another entry in the *same* merge still being copied/prompted elsewhere
/// in the plan writes something new under that now-free name before this
/// runs) - the old "already gone -> treat as success" check above only
/// guards against the path being *absent*, not against it existing again as
/// something else entirely; re-attempting removal there could delete that
/// new content. [`move_dir_via_copy`] never renames anything itself, so it
/// always passes an empty set here.
fn remove_plan_source(
    plan: &Plan,
    already_renamed: &std::collections::HashSet<PathBuf>,
) -> Vec<(PathBuf, String)> {
    let mut errors = Vec::new();
    for entry in plan.entries.iter().rev() {
        if already_renamed.contains(&entry.src) {
            continue;
        }
        let result = match entry.kind {
            PlanKind::File => fs::remove_file(&entry.src),
            PlanKind::Dir => fs::remove_dir(&entry.src),
        };
        if let Err(e) = result {
            if !entry.src.exists() {
                continue; // already gone - a harmless race, not an error.
            }
            errors.push((
                entry.src.clone(),
                format!(
                    "moved to the destination, but could not remove this item from the \
                     source during move cleanup: {e}"
                ),
            ));
        }
    }
    errors
}

/// F3.8's "merge into an existing destination directory" (reused for F4.5),
/// optimized per F4.3 (T17 review finding 6): a file whose destination path
/// doesn't already exist moves by a real, byte-free [`win::move_file`]
/// rename when possible - only files that need [`ConflictPolicy`] to resolve
/// a real conflict, or that hit a genuine cross-device error for that one
/// file, go through [`copy::execute_plan`]'s chunked-copy machinery.
/// Directories in the plan are just [`copy::ensure_dir`]'d (merged, no
/// prompt, same as a plain copy job). `force_fallback` (test-only) skips the
/// per-file rename attempts entirely, so [`move_job_with_fallback_forced`]
/// still forces every byte through the copy engine even for a merge.
///
/// A directory whose own `ensure_dir` failed has all of its descendants
/// skipped outright (matching `copy::execute_plan`'s own `failed_dirs`
/// handling) rather than attempting renames into a destination directory
/// that doesn't exist.
///
/// Cleans up the source the same way [`move_dir_via_copy`] does (via
/// [`remove_plan_source`]) once every entry in the whole plan succeeded,
/// whether by rename or by copy - not just the ones that needed a real copy.
fn move_dir_merging_same_volume_first(
    ctx: &JobContext,
    src: &Path,
    dst: &Path,
    policy: &mut ConflictPolicy,
    progress: &mut JobProgress,
    force_fallback: bool,
) -> ItemOutcome {
    let owned_src = src.to_path_buf();
    let plan = scan::build_plan(
        std::slice::from_ref(&owned_src),
        &Destination::As(dst.to_path_buf()),
    );

    let mut errors: Vec<(PathBuf, String)> = plan.skipped.clone();
    let mut any_incomplete = !plan.skipped.is_empty();
    let mut remaining: Vec<PlanEntry> = Vec::new();
    let mut failed_dirs: Vec<PathBuf> = Vec::new();
    // Every `entry.src` (files only) successfully renamed away in the loop
    // below, so `remove_plan_source` below never touches that path again
    // (T17 review finding 4, this round) - see its own doc comment.
    let mut renamed_away: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

    for entry in &plan.entries {
        if ctx.is_cancelled() {
            // Everything gathered into `remaining` so far was never actually
            // attempted (no rename, no copy) - it's simply left in `src`
            // untouched, same as any other not-yet-reached plan entry, so
            // only genuine failures already in `errors` are reported here.
            return ItemOutcome::Cancelled(errors);
        }

        if failed_dirs.iter().any(|d| entry.dst.starts_with(d)) {
            any_incomplete = true;
            continue;
        }

        match entry.kind {
            PlanKind::Dir => {
                if let Err(e) = copy::ensure_dir(&entry.dst) {
                    errors.push((entry.src.clone(), e.to_string()));
                    failed_dirs.push(entry.dst.clone());
                    any_incomplete = true;
                }
            }
            PlanKind::File => {
                if force_fallback || entry.dst.exists() {
                    remaining.push(entry.clone());
                    continue;
                }
                // Read the size *before* attempting the rename (T17 review
                // finding 3, this round): `entry.src` no longer exists once
                // the rename below succeeds - it's already at `entry.dst` -
                // so reading it afterward always silently read 0 bytes.
                let bytes = fs::metadata(&entry.src).map(|m| m.len()).unwrap_or(0);
                match win::move_file(&entry.src, &entry.dst, false) {
                    Ok(()) => {
                        renamed_away.insert(entry.src.clone());
                        progress.complete_immediately(1, bytes);
                    }
                    Err(e) if is_cross_device_error(&e) => remaining.push(entry.clone()),
                    Err(e) => {
                        errors.push((entry.src.clone(), e.to_string()));
                        any_incomplete = true;
                    }
                }
            }
        }
    }

    if !remaining.is_empty() {
        let files = remaining.len() as u64;
        let bytes: u64 = remaining
            .iter()
            .map(|e| fs::metadata(&e.src).map(|m| m.len()).unwrap_or(0))
            .sum();
        let remaining_plan = Plan {
            entries: remaining,
            ..Plan::default()
        };
        let base = progress.begin(files, bytes);
        let sub = copy::execute_plan(
            ctx,
            std::slice::from_ref(&owned_src),
            &remaining_plan,
            policy,
            base,
        );
        if sub.cancelled {
            errors.extend(sub.errors);
            return ItemOutcome::Cancelled(errors);
        }
        progress.advance(files, bytes);
        if !sub.completed.contains(&owned_src) {
            any_incomplete = true;
        }
        errors.extend(sub.errors);
    }

    if any_incomplete {
        return ItemOutcome::NotCompleted(errors);
    }

    let removal_errors = remove_plan_source(&plan, &renamed_away);
    if removal_errors.is_empty() {
        ItemOutcome::Completed
    } else {
        errors.extend(removal_errors);
        ItemOutcome::NotCompleted(errors)
    }
}

/// What [`move_single_file`] did with one file.
enum FileMoveOutcome {
    Moved,
    /// The job was cancelled mid-fallback-copy (F3.9). `left_partial_file`
    /// is `Some` (holding the removal failure's message) when a partially
    /// written destination file could **not** be removed afterward (e.g.
    /// it's locked by another process) - surfaced by
    /// [`file_result_to_item`] as a per-item error rather than silently
    /// dropped (T17 review finding 3). `None` means either no destination
    /// file was ever created, or it was successfully removed - in both
    /// cases the source file itself is untouched.
    Cancelled {
        left_partial_file: Option<String>,
    },
}

/// Moves a single file `src` to `dst`, where any F3.8 conflict has already
/// been resolved by the caller (`overwrite` says whether `dst` is known to
/// already exist and the user chose to replace it).
///
/// Tries [`win::move_file`] first (F4.3) unless `force_fallback` is set
/// (test-only). On a cross-device error, falls back to
/// [`copy::copy_file_chunked`] followed by removing `src` - but only once
/// that copy fully succeeds (F4.4): if the copy fails or is cancelled, `src`
/// is left in place.
fn move_single_file(
    ctx: &JobContext,
    src: &Path,
    dst: &Path,
    overwrite: bool,
    force_fallback: bool,
    progress: &mut JobProgress,
) -> Result<FileMoveOutcome, String> {
    if ctx.is_cancelled() {
        return Ok(FileMoveOutcome::Cancelled {
            left_partial_file: None,
        });
    }

    let file_bytes = fs::metadata(src).map(|m| m.len()).unwrap_or(0);

    if !force_fallback {
        if overwrite {
            // Q5 (reused from copy, F4.5's "same conflict handling"): the
            // Overwrite choice clears a read-only destination first, so the
            // rename (which would otherwise fail with access-denied against
            // a read-only target) actually succeeds.
            clear_readonly_if_present(dst);
        }
        match win::move_file(src, dst, overwrite) {
            Ok(()) => {
                progress.complete_immediately(1, file_bytes);
                return Ok(FileMoveOutcome::Moved);
            }
            Err(e) if is_cross_device_error(&e) => {} // fall through to the copy fallback
            Err(e) => return Err(e.to_string()),
        }
    }

    let base = progress.begin(1, file_bytes);
    let mut on_progress = |bytes_so_far: u64| {
        ctx.progress(Progress {
            current: src.to_path_buf(),
            files_done: base.files_done,
            files_total: base.files_total,
            bytes_done: base.bytes_done + bytes_so_far,
            bytes_total: base.bytes_total,
        });
    };

    match copy::copy_file_chunked(ctx, src, dst, overwrite, &mut on_progress) {
        Ok(CopyOutcome { warning, .. }) => {
            progress.advance(1, file_bytes);
            if let Some(message) = warning {
                // The directory fallback/merge paths (`copy::execute_plan`,
                // reused by `move_dir_via_copy`/
                // `move_dir_merging_same_volume_first`) already treat a
                // non-`None` warning (mtime/read-only preservation failed,
                // F3.7) as a per-item error and leave the source in place;
                // this single-file fallback used to just discard it and
                // report a clean move instead (T17 review finding 2, this
                // round). Kept consistent here: report it, and don't remove
                // `src`, even though `dst` already has the fully-copied
                // content.
                return Err(message);
            }
            match fs::remove_file(src) {
                Ok(()) => Ok(FileMoveOutcome::Moved),
                Err(e) => Err(format!(
                    "moved (copied to \"{}\"), but could not remove the source file: {e}",
                    dst.display()
                )),
            }
        }
        Err(CopyError::Cancelled { left_partial_file }) => {
            Ok(FileMoveOutcome::Cancelled { left_partial_file })
        }
        Err(e) => {
            progress.advance(1, file_bytes);
            Err(e.to_string())
        }
    }
}

fn clear_readonly_if_present(dst: &Path) {
    if let Ok(existing) = fs::metadata(dst) {
        let mut perms = existing.permissions();
        if perms.readonly() {
            // Shared `ops::allow_write` helper (T238, follow-up to T73), not
            // a direct `set_readonly(false)` - on Unix that would make `dst`
            // world-writable instead of merely clearing the read-only
            // attribute, now that this path is reachable off Windows too.
            super::allow_write(&mut perms);
            let _ = fs::set_permissions(dst, perms);
        }
    }
}

/// A small `MoveFileExW` FFI wrapper (T17 review finding 4) - mirrors
/// `ops::copy`'s `GetFileInformationByHandle` wrapper for the same reason:
/// closing a real, narrow TOCTOU race that a purely path-based check can't.
///
/// `std::fs::rename` on Windows always calls `MoveFileExW` with
/// `MOVEFILE_REPLACE_EXISTING` set, so - even after [`move_one_item`] checks
/// `dst.exists()` itself first - a file that appears at `dst` in the narrow
/// window between that check and the actual rename would previously have
/// been silently replaced, bypassing F3.8's conflict prompt entirely.
/// Calling `MoveFileExW` directly instead, and only setting
/// `MOVEFILE_REPLACE_EXISTING` once an F3.8 conflict has actually been
/// resolved as Overwrite, closes that: the no-conflict path now *fails*
/// (`ERROR_ALREADY_EXISTS`) instead of silently overwriting if something
/// appears at `dst` in that window.
#[cfg(windows)]
mod win {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;

    #[link(name = "kernel32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn MoveFileExW(
            existing_file_name: *const u16,
            new_file_name: *const u16,
            flags: u32,
        ) -> i32;

        #[allow(non_snake_case)]
        fn GetFullPathNameW(
            file_name: *const u16,
            buffer_length: u32,
            buffer: *mut u16,
            file_part: *mut *mut u16,
        ) -> u32;
    }

    /// Converts `path` to its NUL-terminated, extended-length wide form for
    /// the `MoveFileExW` call. Any NUL-embedding rejection happens inside
    /// [`extended_length_wide`] itself (checked on the raw input, before
    /// normalization) - see its own doc comment for why.
    fn to_wide(path: &Path) -> io::Result<Vec<u16>> {
        Ok(extended_length_wide(path)?
            .into_iter()
            .chain(std::iter::once(0))
            .collect())
    }

    /// Calls `GetFullPathNameW` on `nul_terminated` (which must itself be a
    /// NUL-terminated UTF-16 buffer) and returns Windows' own normalized,
    /// fully-qualified form - *without* a trailing NUL - resolving trailing
    /// dots/spaces, `.`/`..`, forward-vs-back slashes, and relative
    /// components exactly the way Windows itself does when opening a path
    /// normally. This is the same call `std::fs::rename` makes internally
    /// before adding the `\\?\` prefix for a long path, and is what
    /// [`extended_length_wide`] is missing without this (T17 review finding
    /// 1, this round: reproduced trailing-dot/forward-slash bugs).
    ///
    /// Uses the standard "call twice, growing" pattern: `GetFullPathNameW`
    /// returns the number of `u16`s written (excluding the NUL terminator)
    /// if `buf` was big enough, or the required buffer size (*including* the
    /// NUL terminator) if it wasn't - which is always strictly larger than
    /// the buffer just tried, so this always terminates (in practice, in at
    /// most two iterations: the second call is sized exactly to fit).
    fn get_full_path_name_wide(nul_terminated: &[u16]) -> io::Result<Vec<u16>> {
        let mut buf_len: usize = 512;
        loop {
            let mut buf = vec![0u16; buf_len];
            // SAFETY: `nul_terminated` is a valid, NUL-terminated UTF-16
            // buffer; `buf` is a valid, writable buffer of `buf.len()` u16s,
            // and `buf.len()` is passed as `buffer_length`, so
            // `GetFullPathNameW` never writes past its end. `file_part` is
            // not needed here, so `null_mut()` is passed for it, which the
            // API documents as valid.
            let written = unsafe {
                GetFullPathNameW(
                    nul_terminated.as_ptr(),
                    buf.len() as u32,
                    buf.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            };
            if written == 0 {
                return Err(io::Error::last_os_error());
            }
            let written = written as usize;
            if written < buf.len() {
                // Fit: `written` is the length actually copied, excluding
                // the NUL terminator.
                buf.truncate(written);
                return Ok(buf);
            }
            // Didn't fit: `written` is the required buffer size, including
            // the NUL terminator this time - retry with a buffer of exactly
            // that size. `.max(buf_len + 1)` guarantees forward progress
            // (and therefore termination) even in the theoretical case where
            // `written` came back equal to `buf.len()` - which the API docs
            // say shouldn't happen, but a defensive guard costs nothing and
            // matches how std's own equivalent wrapper protects against the
            // same never-growing-buffer hang.
            buf_len = written.max(buf_len + 1);
        }
    }

    /// Adds the `\\?\` extended-length prefix to an already-normalized,
    /// absolute wide path (or `\\?\UNC\` in place of a leading `\\` for a
    /// UNC path).
    ///
    /// A path starting with `\\` isn't always a UNC path, though: normalizing
    /// a reserved device name like `nul` (a plausible typed move target, e.g.
    /// `"nul"` or `"nul.txt"` resolving that way) through `GetFullPathNameW`
    /// returns a *device* path, `\\.\nul`, and a caller-supplied path can
    /// already be `\\?\`-verbatim itself (see [`extended_length_wide`]'s own
    /// early return for that case, though a defensive check here is cheap).
    /// Naively treating either as UNC would turn `\\.\nul` into the
    /// nonsensical `\\?\UNC\.\nul` - not silent data loss (Win32 then just
    /// fails to resolve that bogus path), but still wrong. `std` leaves a
    /// path that already starts with `\\.\` or `\\?\` completely alone
    /// instead, which this matches.
    fn add_verbatim_prefix(normalized: &[u16]) -> Vec<u16> {
        const DEVICE_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'.' as u16, b'\\' as u16];
        const ALREADY_VERBATIM_PREFIX: [u16; 4] =
            [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        if normalized.starts_with(&DEVICE_PREFIX)
            || normalized.starts_with(&ALREADY_VERBATIM_PREFIX)
        {
            return normalized.to_vec();
        }
        const UNC_PREFIX: [u16; 2] = [b'\\' as u16, b'\\' as u16];
        if let Some(rest) = normalized.strip_prefix(&UNC_PREFIX) {
            // \\server\share\... -> \\?\UNC\server\share\...
            let mut out: Vec<u16> = br"\\?\UNC\".iter().map(|&b| b as u16).collect();
            out.extend_from_slice(rest);
            return out;
        }
        // C:\... -> \\?\C:\...
        const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        let mut out: Vec<u16> = VERBATIM_PREFIX.to_vec();
        out.extend_from_slice(normalized);
        out
    }

    /// Converts `path` to its `\\?\`-prefixed extended-length form, entirely
    /// in UTF-16 space (T17 review finding 1, this round, MAJOR regression,
    /// reproduced on a 377-character path): `MoveFileExW` is a raw Win32
    /// call, unlike `std::fs::rename`, which transparently applies this same
    /// prefix itself before ever reaching the OS. Without it, `MoveFileExW`
    /// is limited to `MAX_PATH` (260 characters) and fails outright with
    /// `ERROR_PATH_NOT_FOUND` (raw OS error 3) for anything longer - and
    /// since 3 isn't `ERROR_NOT_SAME_DEVICE`, [`super::is_cross_device_error`]
    /// doesn't catch it either, so there was no fallback: the item just
    /// silently failed to move.
    ///
    /// A path that doesn't already start with `\\?\` is first run through
    /// [`get_full_path_name_wide`] (`GetFullPathNameW`) to get Windows' own
    /// normalized, fully-qualified form - exactly what `std::fs::rename`
    /// does internally before adding the prefix - and *that* normalized
    /// result, not the raw input, gets the prefix added
    /// ([`add_verbatim_prefix`]). Without this normalization step
    /// (T17 review finding 1, this round, MAJOR regression, reproduced 3
    /// concrete ways): a trailing dot/space in a path component (e.g.
    /// `"b.txt."`) was taken completely literally instead of being resolved
    /// away the way Windows normally treats it (silently creating a
    /// wrong-named destination, or failing outright against an existing
    /// directory typed with a trailing dot), and forward slashes in a source
    /// path failed outright (`ERROR_PATH_NOT_FOUND`) instead of being
    /// normalized like backslashes - because the `\\?\` prefix makes
    /// `MoveFileExW` treat the rest of the path completely verbatim, with
    /// none of Windows' normal path cleanup applied.
    ///
    /// - A plain absolute path (`C:\...`) becomes `\\?\C:\...`.
    /// - A UNC path (`\\server\share\...`) becomes `\\?\UNC\server\share\...`.
    /// - A path that already starts with `\\?\` is left completely untouched
    ///   (no normalization applied) - it's already verbatim, matching
    ///   `std`'s own behavior for a caller-supplied `\\?\` path.
    ///
    /// Rejects a path with a NUL character embedded anywhere inside it (not
    /// just checked here on the raw input, before any normalization, since
    /// once such a NUL reached a NUL-terminated Win32 string API like
    /// `GetFullPathNameW`/`MoveFileExW`, everything from that first embedded
    /// NUL onward would simply be treated as if it weren't part of the path
    /// at all - possibly "succeeding" at moving the file to a shorter,
    /// different name than the one actually requested, rather than failing
    /// loudly. `std::fs::rename`/`std::fs::File::open` reject such a path
    /// the same way (via `sys::os_str::EncodeWide`'s own NUL check), so this
    /// matches std's behavior rather than Win32's raw one. In practice this
    /// is unreachable from the real UI (F6's target text field can't easily
    /// contain a NUL byte), but it's a cheap, defensive guard regardless.
    ///
    /// Applied to both `src` and `dst` in [`move_file`] below.
    fn extended_length_wide(path: &Path) -> io::Result<Vec<u16>> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains an embedded NUL character",
            ));
        }

        const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        if wide.starts_with(&VERBATIM_PREFIX) {
            return Ok(wide);
        }

        let nul_terminated: Vec<u16> = wide.iter().copied().chain(std::iter::once(0)).collect();
        Ok(match get_full_path_name_wide(&nul_terminated) {
            Ok(normalized) => add_verbatim_prefix(&normalized),
            // `GetFullPathNameW` failed (unexpected - it's a purely lexical
            // operation that doesn't touch the filesystem) - fall back to
            // the pre-normalization behavior rather than fail the whole move
            // outright over this extra step.
            Err(_) if path.is_absolute() => add_verbatim_prefix(&wide),
            Err(_) => wide,
        })
    }

    /// Renames `src` to `dst`. `replace_existing` must be `true` only when
    /// an F3.8 conflict at `dst` has already been resolved as Overwrite -
    /// otherwise `dst` must not exist, and this fails instead of silently
    /// replacing it if it does (closing the race described on this
    /// submodule's doc comment). Deliberately does **not** pass
    /// `MOVEFILE_COPY_ALLOWED`, so a cross-device `dst` still fails with
    /// `ERROR_NOT_SAME_DEVICE` (raw OS error 17, the same code
    /// `std::fs::rename` itself returned for it) rather than silently
    /// copying - `super::is_cross_device_error`'s check, and therefore this
    /// whole module's fallback-detection, depends on that. Both `src` and
    /// `dst` are converted to their extended-length `\\?\` form via
    /// [`extended_length_wide`] first, so a path over `MAX_PATH` still works
    /// (T17 review finding 1, this round).
    pub fn move_file(src: &Path, dst: &Path, replace_existing: bool) -> io::Result<()> {
        let src_w = to_wide(src)?;
        let dst_w = to_wide(dst)?;
        let flags = if replace_existing {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
        // SAFETY: `src_w`/`dst_w` are valid, NUL-terminated UTF-16 buffers
        // kept alive for the whole call (both are local `Vec<u16>`s that
        // outlive the call). `MoveFileExW` only reads through the two
        // pointers and writes nothing through either of them.
        let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), flags) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Unit tests for this `win` submodule's private FFI-adjacent helpers.
    /// These live here (rather than in `tests/move.rs`, a separate
    /// integration-test crate that only sees this crate's public API)
    /// because `add_verbatim_prefix`/`extended_length_wide`/`to_wide`/
    /// `get_full_path_name_wide` are all private to this module - reachable
    /// only from a descendant `mod tests` like this one.
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;
        use std::os::windows::ffi::OsStringExt;
        use std::path::PathBuf;

        fn wide_of(s: &str) -> Vec<u16> {
            s.encode_utf16().collect()
        }

        // ---- Hardening item 1: `\\.\...`/`\\?\...` must be left alone ----

        #[test]
        fn add_verbatim_prefix_leaves_a_device_path_untouched() {
            // The bug scenario: `GetFullPathNameW` normalizing a reserved
            // device name (e.g. a typed target of "nul") returns a device
            // path, `\\.\nul` - this must come back completely unchanged,
            // not turned into the nonsensical `\\?\UNC\.\nul`.
            let device = wide_of(r"\\.\nul");
            assert_eq!(add_verbatim_prefix(&device), device);

            let device_drive = wide_of(r"\\.\C:\foo");
            assert_eq!(add_verbatim_prefix(&device_drive), device_drive);
        }

        #[test]
        fn add_verbatim_prefix_leaves_an_already_verbatim_path_untouched() {
            let verbatim = wide_of(r"\\?\C:\already\verbatim");
            assert_eq!(add_verbatim_prefix(&verbatim), verbatim);
        }

        #[test]
        fn add_verbatim_prefix_still_prefixes_a_plain_absolute_path() {
            let plain = wide_of(r"C:\foo\bar.txt");
            assert_eq!(add_verbatim_prefix(&plain), wide_of(r"\\?\C:\foo\bar.txt"));
        }

        #[test]
        fn add_verbatim_prefix_still_prefixes_a_real_unc_path() {
            let unc = wide_of(r"\\server\share\file.txt");
            assert_eq!(
                add_verbatim_prefix(&unc),
                wide_of(r"\\?\UNC\server\share\file.txt")
            );
        }

        /// End-to-end (through `extended_length_wide`, which is what
        /// `move_file` actually calls): a typed target of "nul" - the
        /// realistic way a `\\.\...` device path shows up here - must not be
        /// turned into a UNC-shaped path by the whole pipeline either, not
        /// just at the `add_verbatim_prefix` unit level.
        #[test]
        fn extended_length_wide_of_reserved_device_name_stays_a_device_path_not_unc() {
            let path = Path::new(r"C:\some\dir\nul");
            let result = extended_length_wide(path).expect("no embedded NUL");
            let as_string = String::from_utf16(&result).expect("valid utf16");
            assert!(
                as_string.starts_with(r"\\.\"),
                "expected a device path, got {as_string:?}"
            );
            assert!(
                !as_string.contains("UNC"),
                "a device path must never be turned into a UNC-shaped path: {as_string:?}"
            );
        }

        // ---- Hardening item 2: no regression on the growing-buffer loop --

        #[test]
        fn get_full_path_name_wide_resolves_a_path_needing_buffer_growth() {
            // Comfortably longer than `get_full_path_name_wide`'s initial
            // 512-`u16` buffer, so this exercises the "didn't fit, retry
            // with a bigger buffer" branch touched by the `.max(buf_len + 1)`
            // fix - confirming it still terminates and still returns the
            // correct, fully resolved path (rather than looping forever or
            // returning a truncated one).
            let mut long = String::from(r"C:\");
            while long.encode_utf16().count() < 600 {
                long.push_str("a_segment\\");
            }
            long.push_str("file.txt");
            let nul_terminated: Vec<u16> = long.encode_utf16().chain(std::iter::once(0)).collect();

            let resolved =
                get_full_path_name_wide(&nul_terminated).expect("GetFullPathNameW must succeed");
            let as_string = String::from_utf16(&resolved).expect("valid utf16");
            assert_eq!(
                as_string, long,
                "an already-normalized long path should resolve to itself"
            );
        }

        // ---- Hardening item 3: an embedded NUL must be rejected, not -----
        // ---- silently truncated -------------------------------------------

        #[test]
        fn to_wide_rejects_an_embedded_nul_instead_of_truncating() {
            // Built directly from UTF-16 code units (not `Path::new`, which
            // can't easily be made to contain a NUL from a `&str`) so the
            // NUL really is embedded inside the path, not just at the end.
            let raw: Vec<u16> = wide_of(r"C:\dir\a")
                .into_iter()
                .chain(std::iter::once(0))
                .chain(wide_of("b.txt"))
                .collect();
            let path = PathBuf::from(std::ffi::OsString::from_wide(&raw));

            let err = to_wide(&path).expect_err("an embedded NUL must be rejected");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(
                err.to_string().contains("NUL"),
                "expected a clear NUL-related message, got {err}"
            );
        }

        #[test]
        fn extended_length_wide_rejects_an_embedded_nul_before_normalizing() {
            let raw: Vec<u16> = wide_of(r"C:\dir\a")
                .into_iter()
                .chain(std::iter::once(0))
                .chain(wide_of("b.txt"))
                .collect();
            let path = PathBuf::from(std::ffi::OsString::from_wide(&raw));

            let err = extended_length_wide(&path).expect_err("must reject an embedded NUL");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }

        /// The realistic end-to-end caller-visible behavior: `move_file`
        /// itself must reject an embedded-NUL `dst` with a clear error
        /// rather than silently moving the file to whatever Win32 would
        /// have truncated the name down to.
        #[test]
        fn move_file_rejects_an_embedded_nul_in_the_destination() {
            let dir =
                std::env::temp_dir().join(format!("commander_mv_nul_test_{}", std::process::id()));
            let _ = fs::create_dir_all(&dir);
            let src = dir.join("source.txt");
            fs::write(&src, b"hello").expect("write src");

            let raw: Vec<u16> = wide_of(dir.join("a").to_str().expect("utf8"))
                .into_iter()
                .chain(std::iter::once(0))
                .chain(wide_of("b.txt"))
                .collect();
            let bad_dst = PathBuf::from(std::ffi::OsString::from_wide(&raw));

            let err = move_file(&src, &bad_dst, false).expect_err("must reject embedded NUL");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(
                src.exists(),
                "the source file must be left completely untouched"
            );
            assert_eq!(fs::read(&src).expect("read src"), b"hello");

            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// Non-Windows fallback: this crate targets Windows only (DESIGN.md: "It
/// works on local drives only", Win32-specific throughout), so this exists
/// purely so the crate still compiles elsewhere. It does not close the same
/// TOCTOU race the Windows implementation does.
#[cfg(not(windows))]
mod win {
    use std::io;
    use std::path::Path;

    pub fn move_file(src: &Path, dst: &Path, replace_existing: bool) -> io::Result<()> {
        if !replace_existing && dst.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        std::fs::rename(src, dst)
    }
}
