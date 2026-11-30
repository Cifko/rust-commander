//! F52.3/F52.5's background recursive-size walk: the plain state/thread
//! layer behind a marked directory's Space/Insert-triggered total (task
//! T279). `PanelState::start_dir_size` (`src/panel.rs`) is the only caller
//! today; this module itself knows nothing about panels, marks or the Size
//! column - just "walk this one directory, report its total".
//!
//! The walk reuses [`crate::ops::scan::build_plan`] (Q331) rather than a
//! second implementation, so the symlink/junction-skip and
//! unreadable-entry-is-skipped-not-fatal rules (F52.3, matching
//! `ops/scan.rs`'s own Q12) live in exactly one place. `build_plan` is
//! normally used to plan a copy/move's destination paths too; here the
//! destination half is never read or written to - only
//! [`crate::ops::scan::Plan::total_bytes`] is - so it is built with a dummy,
//! unused [`crate::ops::Destination::IntoDir`].

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crate::ops::scan::build_plan;
use crate::ops::Destination;

/// What finishes through a [`DirSizeHandle`]'s channel. There is no
/// `Err`/`Failed` variant (F52.7): an unreadable root, or a root that is
/// itself a directory symlink/junction (skipped by the exact same rule
/// `ops::scan` applies to every nested one, Q12), simply never sends
/// anything - the thread exits quietly and the caller is left showing
/// whatever it showed before the calculation started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirSizeMessage {
    Done(u64),
}

/// The outcome of one non-blocking poll of a [`DirSizeHandle`]. Unlike a
/// plain `Option`, this tells "still calculating" (`Pending`) apart from
/// "the background thread exited without ever sending anything, so nothing
/// will ever arrive" (`Disconnected`) - the two collapse to the same `Err`
/// kind (`mpsc::TryRecvError`) underneath, but a caller needs to know which
/// one it got: polling forever on a `Disconnected` calculation would leave
/// the UI showing "Calculating..." forever (see F52.7's unreadable/
/// unfollowed-root case, and junction roots in particular - `fs::listing::
/// read_dir` lists a junction as kind `Dir`, so Space on one starts a walk
/// that, by design, never sends anything).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirSizePoll {
    /// Still calculating; nothing new to show yet.
    Pending,
    /// The calculation finished.
    Done(DirSizeMessage),
    /// The background thread exited without sending - nothing will ever
    /// arrive for this handle. The caller should treat this the same as the
    /// calculation never having started (F52.7).
    Disconnected,
}

/// The receiving half of one background calculation, returned by [`start`].
/// Never joined/waited on (F52.6/Q334: "nothing un-killable is ever joined
/// or waited on by the UI thread") - a caller only ever polls it with
/// [`DirSizeHandle::try_recv`] and drops it (taking the detached thread's
/// `Sender` down with it, so a late send simply fails and is ignored) once
/// it no longer cares about the result.
pub struct DirSizeHandle {
    rx: Receiver<DirSizeMessage>,
}

impl DirSizeHandle {
    /// Polls for a finished result without blocking, distinguishing "still
    /// calculating" from "disconnected, nothing will ever arrive" (see
    /// [`DirSizePoll`]).
    pub fn try_recv(&self) -> DirSizePoll {
        match self.rx.try_recv() {
            Ok(msg) => DirSizePoll::Done(msg),
            Err(mpsc::TryRecvError::Empty) => DirSizePoll::Pending,
            Err(mpsc::TryRecvError::Disconnected) => DirSizePoll::Disconnected,
        }
    }
}

/// Spawns a detached thread that walks `root` recursively and reports the
/// sum of every regular file's size back through the returned handle
/// (F52.3), one short-lived thread per call (F52.5: no shared queue, no
/// interaction with `JobQueue`/the Queue window).
pub fn start(root: PathBuf) -> DirSizeHandle {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let plan = build_plan(
            std::slice::from_ref(&root),
            &Destination::IntoDir(PathBuf::new()),
        );
        // `plan.entries` is empty exactly when `root` itself could not be
        // classified at all: unreadable (`fs::symlink_metadata` failed), or
        // a directory symlink/junction (skipped, never followed, same as
        // any nested one) - `ops::scan::walk`/`walk_symlink` return before
        // ever pushing an entry for `root` in either case.
        //
        // That alone isn't enough, though: `walk_dir` pushes a `Dir` entry
        // for `root` itself *before* calling `fs::read_dir(root)` (so the
        // directory is still created even if empty, F3.7) - so a `root`
        // that is readable via `symlink_metadata` but whose `read_dir`
        // fails (access denied, or removed between the two calls) leaves
        // `plan.entries` non-empty (just the one `Dir` entry for `root`,
        // contributing no bytes) while recording `root` itself in
        // `plan.skipped`. Checking for that case too catches it - F52.7
        // wants nothing shown either way, not a misleading `Done(0)`.
        let root_was_skipped = plan.skipped.iter().any(|(path, _)| path == &root);
        if !plan.entries.is_empty() && !root_was_skipped {
            let _ = tx.send(DirSizeMessage::Done(plan.total_bytes));
        }
    });
    DirSizeHandle { rx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(windows)]
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn mkdir_all(path: &std::path::Path) {
        fs::create_dir_all(path).expect("create_dir_all");
    }

    fn write(path: &std::path::Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            mkdir_all(parent);
        }
        fs::write(path, contents).expect("write file");
    }

    /// Blocks the test thread (not the walk itself, which runs on its own
    /// background thread either way) for up to `timeout`, polling
    /// `try_recv` - there is no blocking `recv` on [`DirSizeHandle`] by
    /// design (Q334), so tests poll the same way a real caller would.
    fn recv_within(handle: &DirSizeHandle, timeout: Duration) -> Option<DirSizeMessage> {
        let start = Instant::now();
        loop {
            match handle.try_recv() {
                DirSizePoll::Done(msg) => return Some(msg),
                DirSizePoll::Disconnected => return None,
                DirSizePoll::Pending => {}
            }
            if start.elapsed() >= timeout {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn sums_every_regular_file_in_a_nested_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("tree");
        write(&root.join("top.txt"), b"12345"); // 5 bytes
        write(&root.join("sub").join("nested.txt"), b"1234567"); // 7 bytes
        mkdir_all(&root.join("sub").join("empty_sub"));

        let handle = start(root);

        let msg = recv_within(&handle, Duration::from_secs(5)).expect("a Done result");
        assert_eq!(msg, DirSizeMessage::Done(12));
    }

    #[test]
    fn empty_directory_reports_zero() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("empty");
        mkdir_all(&root);

        let handle = start(root);

        let msg = recv_within(&handle, Duration::from_secs(5)).expect("a Done result");
        assert_eq!(msg, DirSizeMessage::Done(0));
    }

    #[test]
    fn a_root_that_does_not_exist_sends_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("does_not_exist");

        let handle = start(root);

        assert_eq!(
            recv_within(&handle, Duration::from_millis(500)),
            None,
            "an unreadable root must send nothing (F52.7)"
        );
    }

    /// F52.3/Q12: a root that is itself a directory junction is skipped
    /// (never followed) by the same rule `ops::scan::walk` applies to any
    /// nested one, so nothing is sent - mirroring `ops/scan.rs`'s own
    /// `directory_junction_inside_a_scanned_dir_is_skipped_not_recursed`
    /// test, but with the junction as the walk's own root.
    #[cfg(windows)]
    #[test]
    fn a_root_that_is_itself_a_directory_junction_sends_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let target = base.join("junction_target");
        mkdir_all(&target);
        write(&target.join("inside.txt"), b"should not be counted");

        let link = base.join("link_to_target");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let handle = start(link);

        assert_eq!(
            recv_within(&handle, Duration::from_millis(500)),
            None,
            "a junction root must never be followed, so nothing is sent"
        );
    }

    /// Same as `ops/scan.rs`'s
    /// `directory_junction_nested_one_level_deeper_is_also_skipped_not_recursed`:
    /// a junction found *inside* the walk is skipped and not recursed into,
    /// so its target's contents never contribute to the total.
    #[cfg(windows)]
    #[test]
    fn a_nested_junction_is_skipped_and_its_target_excluded_from_the_total() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let root = base.join("tree");
        write(&root.join("top.txt"), b"12345"); // 5 bytes, counted
        mkdir_all(&root.join("sub"));

        let target = base.join("junction_target");
        mkdir_all(&target);
        write(&target.join("inside.txt"), b"should not be counted"); // excluded

        let link = root.join("sub").join("link_to_target");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let handle = start(root);

        let msg = recv_within(&handle, Duration::from_secs(5)).expect("a Done result");
        assert_eq!(msg, DirSizeMessage::Done(5));
    }

    /// Mirrors `ops/scan.rs`'s own
    /// `access_denied_subdirectory_is_recorded_as_skipped_not_aborting_the_scan`:
    /// an unreadable nested directory does not abort the walk, and a
    /// readable sibling file still contributes to the total (F52.3's
    /// "skipped, not fatal to the rest of the walk" rule). Duplicated here
    /// rather than shared, matching `ops/scan.rs`'s own precedent (it
    /// duplicated this fixture from `tests/panel.rs` for the same reason:
    /// `src/`'s unit test modules don't share code with each other).
    #[cfg(windows)]
    struct DenyReadGuard {
        path: PathBuf,
        username: String,
    }

    #[cfg(windows)]
    impl DenyReadGuard {
        fn new(path: &std::path::Path) -> Self {
            let username =
                std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
            let status = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{username}:(RD)"))
                .status()
                .expect("run icacls /deny");
            assert!(
                status.success(),
                "icacls /deny failed for {}",
                path.display()
            );
            Self {
                path: path.to_path_buf(),
                username,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for DenyReadGuard {
        fn drop(&mut self) {
            // Best-effort: never panic in a Drop impl (this can run during
            // an unwind), but still try hard to restore access so the temp
            // directory behind `self.path` can be cleaned up.
            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.username)
                .status();
        }
    }

    #[cfg(windows)]
    #[test]
    fn access_denied_subdirectory_is_skipped_not_fatal_to_the_rest_of_the_walk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("tree");
        write(&root.join("readable.txt"), b"12345"); // 5 bytes
        let locked = root.join("locked");
        mkdir_all(&locked);

        // Guard is declared after `dir`, so it drops (restoring access)
        // before `dir` drops (recursively deleting the tree), even on
        // panic.
        let _guard = DenyReadGuard::new(&locked);

        let handle = start(root);

        let msg = recv_within(&handle, Duration::from_secs(5)).expect("a Done result");
        assert_eq!(msg, DirSizeMessage::Done(5));
    }

    /// Reviewer MAJOR 1: `walk_dir` (`ops/scan.rs`) pushes a `Dir` entry for
    /// the root itself *before* `fs::read_dir(root)` runs, so an
    /// access-denied *root* (unlike the access-denied nested subdirectory
    /// above) leaves `plan.entries` non-empty - the earlier `plan.entries.
    /// is_empty()` check alone did not catch this and sent a misleading
    /// `Done(0)` instead of nothing. Denying read access on the root
    /// reproduces exactly that: `symlink_metadata` on it still succeeds
    /// (only traversal into it fails), so this exercises the `root` branch
    /// of the `plan.skipped` check rather than the already-covered
    /// "symlink_metadata on root fails outright" case
    /// (`a_root_that_does_not_exist_sends_nothing`).
    #[cfg(windows)]
    #[test]
    fn an_access_denied_root_sends_nothing_not_done_zero() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("locked_root");
        mkdir_all(&root);

        // Guard is declared after `dir`, so it drops (restoring access)
        // before `dir` drops (recursively deleting the tree), even on
        // panic.
        let _guard = DenyReadGuard::new(&root);

        let handle = start(root);

        assert_eq!(
            recv_within(&handle, Duration::from_secs(5)),
            None,
            "an access-denied root must send nothing (F52.7), not Done(0)"
        );
    }
}
