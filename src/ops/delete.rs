//! Delete executor (F5.3/F5.4): moves each top-level target to the Windows
//! Recycle Bin, one [`Trasher::trash`] call per source - never a recursive
//! walk of a directory's own contents, since the `trash` crate's Windows
//! backend already recycles a whole directory (and everything inside it) as
//! a single unit (see [`Trasher`]'s doc comment for how this was confirmed).
//! Per-item failures are collected instead of aborting the job (F5.4, same
//! pattern as F3.10), and [`JobContext::is_cancelled`] is checked before
//! each item (F5.2's "Cancel" reused via the operations strip's Cancel
//! button, T15).
//!
//! # Design choice: `delete_job` takes its own `Box<dyn Trasher>`, not a
//! `JobQueue::new` parameter
//!
//! DESIGN.md's `jobs.rs` sketch (and `jobs.rs`'s own T12 module doc, written
//! in anticipation of this task) has `JobQueue::new` take a
//! `Box<dyn Trasher>`. This module deliberately does **not** do that.
//! Instead, [`delete_job`] - mirroring [`super::copy::copy_job`]'s
//! `(sources, dest)` and [`super::mv::move_job`]'s same shape - takes the
//! trasher as its own parameter and closes over it in the returned
//! [`crate::jobs::JobRun`]:
//!
//! ```ignore
//! pub fn delete_job(sources: Vec<PathBuf>, trasher: Box<dyn Trasher>) -> JobRun
//! ```
//!
//! Reasons:
//! - `jobs::JobQueue` is a deliberately generic job runner with no knowledge
//!   of `OpKind`/copy/move/delete at all (see its own module doc) - every
//!   other per-operation input (`sources`, `Destination`) already flows in
//!   as a parameter to the `*_job` builder that constructs the `JobRun`
//!   closure, not through `JobQueue::new`. Piping `Trasher` through
//!   `JobQueue::new` instead would be the only exception to that pattern,
//!   for no benefit: nothing about `Trasher` is used anywhere else in
//!   `jobs.rs`, and a `JobQueue` only ever runs one job at a time (F3.12) so
//!   there's no shared-across-jobs state to justify storing it centrally.
//! - `Box<dyn Trasher>`, not `Arc<dyn Trasher>` (which the task description
//!   offered as one option): the trait is declared `Trasher: Send + 'static`
//!   (no `Sync` bound, matching DESIGN.md's exact signature), and
//!   `Arc<dyn Trasher>` is only `Send` itself when the pointee is *also*
//!   `Sync` (`impl<T: ?Sized + Send + Sync> Send for Arc<T>`) - which isn't
//!   guaranteed here. `Box<dyn Trasher>` needs only the `Send` already
//!   required, and ownership is exactly what's needed anyway: the trasher is
//!   moved once into one job's `JobRun` closure and used only by that job's
//!   single run on the worker thread, never shared or cloned across jobs.
//!   [`SystemTrash`] is a zero-sized, stateless unit struct, so building a
//!   fresh `Box::new(SystemTrash)` for every delete confirmation (T20) costs
//!   nothing.
//!
//! `jobs.rs`'s own module doc (written before this task) speculated
//! `JobQueue::new` would grow this parameter; this comment is the "T19
//! extends this" follow-up that doc predicted, explaining why it turned out
//! not to be necessary.

use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use crate::jobs::{JobContext, JobOutcome, JobRun, Progress};

/// Moves one path to the Recycle Bin (F5.3). Implemented by [`SystemTrash`]
/// for the real app and by a fake in tests (`tests/delete.rs`), per
/// DESIGN.md's "Delete" rule: "go through `Trasher` so tests use a fake that
/// records the paths... Tests must never send anything to the real Recycle
/// Bin."
///
/// A single `trash()` call on a *directory* path recycles that directory and
/// everything inside it as one unit - confirmed by reading the `trash` crate
/// (v5.2.9)'s own source rather than assumed: its Windows backend
/// (`src/windows.rs`, `delete_specified_canonicalized`) calls
/// `IFileOperation::DeleteItem` once per path and then `PerformOperations`,
/// the same COM shell API Windows Explorer's own "Delete" command uses,
/// which recycles a directory item (and its whole contents) as a single
/// shell operation - and `delete_all_canonicalized`'s own doc comment reads
/// "Removes all files and folder paths recursively." So [`delete_job`] below
/// calls `trash()` exactly once per top-level source, never walking a
/// directory's contents itself (unlike `ops::copy`/`ops::mv`, which must
/// recurse for byte-level work).
pub trait Trasher: Send + 'static {
    fn trash(&self, path: &Path) -> Result<(), String>;
}

/// The real [`Trasher`], backed by the `trash` crate. Only ever constructed
/// by `main.rs` (DESIGN.md's "Delete" rule: "`SystemTrash` is only used by
/// `main.rs`") - never in a test, which must use a fake instead so nothing
/// touches the real Recycle Bin.
///
/// A zero-sized unit struct: it holds no state of its own (each call goes
/// straight to `trash::delete`), so a fresh instance is free to construct
/// wherever one is needed.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemTrash;

impl Trasher for SystemTrash {
    /// Delegates to `trash::delete`, wrapped in `catch_unwind` (T20's review
    /// hardening): the `trash` crate's Windows backend is known to `.unwrap()`
    /// a `CoCreateInstance()` result internally, which can in principle panic
    /// (e.g. COM not initialized on this thread, or some other unexpected
    /// shell-API failure). Without this, that panic would propagate out of
    /// `execute_delete`'s per-item loop, straight through `delete_job`'s
    /// `JobRun` closure, to `jobs::run_job`'s own `catch_unwind` - which
    /// would turn the *whole job* into one generic "internal error: job
    /// panicked" `JobOutcome`, losing F5.4's per-item error granularity (the
    /// other, unrelated items in the same delete would wrongly show as
    /// failed/incomplete too, even though only one item's `trash()` call
    /// actually misbehaved). Catching it here instead keeps the panic scoped
    /// to the one item that caused it, exactly like a normal `Err` return.
    fn trash(&self, path: &Path) -> Result<(), String> {
        match panic::catch_unwind(AssertUnwindSafe(|| trash::delete(path))) {
            Ok(result) => result.map_err(|e| e.to_string()),
            Err(_) => Err(format!(
                "internal error: recycling \"{}\" panicked",
                path.display()
            )),
        }
    }
}

/// Builds the [`JobRun`] T20 submits to [`crate::jobs::JobQueue`] for F8/
/// Delete (F5.3): moves each top-level source to the Recycle Bin via
/// `trasher`, one [`Trasher::trash`] call per source (see [`Trasher`]'s doc
/// comment for why no recursive walk is needed here). See this module's own
/// doc comment for why `trasher` is a parameter here rather than threaded
/// through `JobQueue::new`.
pub fn delete_job(sources: Vec<PathBuf>, trasher: Box<dyn Trasher>) -> JobRun {
    Box::new(move |ctx| execute_delete(ctx, &sources, trasher.as_ref()))
}

/// Runs the whole delete job: one `trasher.trash()` call per top-level
/// source, in order.
///
/// - F5.3's progress ("items done / total"): a [`Progress`] is reported
///   before each item is attempted, with `files_done`/`files_total` counting
///   top-level sources (not bytes/files within a directory - trashing has no
///   meaningful byte-level progress, per F5.3). `bytes_done`/`bytes_total`
///   mirror `files_done`/`files_total` (rather than staying `0`/`0`): T15's
///   `ui/ops_strip.rs` (`progress_fraction`) reads a `bytes_total` of `0` as
///   "fully done" for its progress bar, which would show 100% while a
///   multi-item delete job is still only partway through - mirroring the
///   item counts instead makes that bar fill in sensibly as each item
///   finishes, without `ui/ops_strip.rs` needing a delete-specific rendering
///   path.
/// - F5.4: a `trash()` failure for one item is recorded as a per-item error
///   and the job continues with the next item, exactly like F3.10.
/// - Cancel (F5.2, via the operations strip's Cancel button, T15):
///   `ctx.is_cancelled()` is checked before starting each item - an
///   individual `trash()` call is treated as an atomic OS call that can't be
///   cancelled mid-way, unlike a chunked copy - so items after the
///   cancellation point are never attempted at all.
fn execute_delete(ctx: &JobContext, sources: &[PathBuf], trasher: &dyn Trasher) -> JobOutcome {
    let mut errors = Vec::new();
    let mut completed = Vec::new();
    let mut cancelled = false;
    let total = sources.len() as u64;

    for (index, src) in sources.iter().enumerate() {
        if ctx.is_cancelled() {
            cancelled = true;
            break;
        }

        let done = index as u64;
        ctx.progress(Progress {
            current: src.clone(),
            files_done: done,
            files_total: total,
            bytes_done: done,
            bytes_total: total,
        });

        match trasher.trash(src) {
            Ok(()) => completed.push(src.clone()),
            Err(message) => errors.push((src.clone(), message)),
        }
    }

    JobOutcome {
        cancelled,
        errors,
        completed,
    }
}

// `execute_delete` itself needs a real `JobContext`, which only
// `jobs::JobQueue` can hand out (its fields are private to `jobs.rs`) - so
// the F5.3/F5.4/cancel behavior that depends on it (progress events,
// continuing past a per-item error, stopping at the cancellation point) is
// exercised end-to-end in `tests/delete.rs` via `delete_job` and a real
// `JobQueue`, mirroring `tests/copy.rs`/`tests/move.rs`. There is
// deliberately no `#[cfg(test)] mod tests` in this file: a unit-test-only
// fake `Trasher` here would exercise nothing beyond the fake itself, since
// `execute_delete` can't be called without a real `JobContext`.
