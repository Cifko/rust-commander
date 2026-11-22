//! Integration tests for `ops::mv` against real temp directories, per
//! docs/DESIGN.md T17: F4.3 (same-volume atomic rename), F4.4 (cross-volume
//! copy+remove, exercised via the test-only forced-fallback switch), F4.5
//! (conflicts and cancel, same machinery as F3.8/F3.9), and F4.6 (renaming
//! via the target).

use std::fs;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use commander::jobs::{ConflictChoice, JobEvent, JobId, JobOutcome, JobQueue};
use commander::ops::mv::{move_job, move_job_with_fallback_forced};
use commander::ops::Destination;

fn mkdir_all(path: &Path) {
    fs::create_dir_all(path).expect("create_dir_all");
}

fn write(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        mkdir_all(parent);
    }
    fs::write(path, contents).expect("write file");
}

fn noop_repaint() -> Box<dyn Fn() + Send> {
    Box::new(|| {})
}

/// Polls `queue` until `pred` matches one of the accumulated events, or
/// `timeout` elapses (failing the test with a clear message instead of
/// hanging). Mirrors `jobs.rs`'s/`tests/copy.rs`'s own helper of the same
/// name.
fn wait_for<F: Fn(&JobEvent) -> bool>(
    queue: &JobQueue,
    pred: F,
    timeout: Duration,
) -> Vec<JobEvent> {
    let start = Instant::now();
    let mut all = Vec::new();
    loop {
        all.extend(queue.poll());
        if all.iter().any(&pred) {
            return all;
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for a matching JobEvent, got {all:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_finished(queue: &JobQueue, id: JobId, timeout: Duration) -> JobOutcome {
    let events = wait_for(
        queue,
        |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
        timeout,
    );
    events
        .into_iter()
        .find_map(|e| match e {
            JobEvent::Finished(fid, outcome) if fid == id => Some(outcome),
            _ => None,
        })
        .expect("wait_for guarantees a matching Finished event is present")
}

/// Runs `sources` -> `dest` as a move job (via `job_builder`, either
/// `move_job` or `move_job_with_fallback_forced`) on a fresh `JobQueue`,
/// answering every `Conflict` event in order with the next entry of
/// `answers` (F4.5/F3.8) - mirrors `tests/copy.rs`'s
/// `run_copy_with_scripted_conflicts`. Panics if more conflicts arrive than
/// `answers` has entries.
fn run_move_with_scripted_conflicts(
    job_builder: impl FnOnce(Vec<PathBuf>, Destination) -> commander::jobs::JobRun,
    sources: Vec<PathBuf>,
    dest: Destination,
    answers: &[ConflictChoice],
) -> JobOutcome {
    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(job_builder(sources, dest));

    let start = Instant::now();
    let mut next_answer = 0usize;
    let outcome = 'wait: loop {
        for event in queue.poll() {
            match event {
                JobEvent::Conflict(cid, _) if cid == id => {
                    let choice = *answers.get(next_answer).unwrap_or_else(|| {
                        panic!("more conflicts than scripted answers (used {next_answer})")
                    });
                    next_answer += 1;
                    queue.answer_conflict(id, choice);
                }
                JobEvent::Finished(fid, outcome) if fid == id => break 'wait outcome,
                _ => {}
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "job never finished"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(
        next_answer,
        answers.len(),
        "expected exactly {} conflict(s) to be asked, but only {next_answer} were",
        answers.len()
    );
    outcome
}

// ---- F4.3: same-volume move is a real rename ---------------------------

/// F4.3: moving a large file on the same volume (the default, unforced
/// path) finishes essentially instantly and leaves byte-identical content at
/// the destination with no source left behind. `tempfile::tempdir` puts both
/// source and destination on the same drive in the normal test environment,
/// so this exercises the real rename path - `ops::mv::win::move_file`'s
/// `MoveFileExW` FFI wrapper, not `std::fs::rename` itself (see this
/// module's doc comment) - rather than the copy+remove fallback - noted here
/// rather than asserted directly, since there is no portable way from safe
/// Rust to prove "this was a rename, not a copy" other than by timing; a
/// 64 MiB move finishing in well under a second is strong circumstantial
/// evidence, and correctness of the result (which matters more) is asserted
/// directly.
#[test]
fn f4_3_same_volume_move_is_near_instant_and_correct() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("big.bin");
    let contents = vec![42u8; 64 * 1024 * 1024]; // 64 MiB
    write(&src, &contents);
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let queue = JobQueue::new(noop_repaint());
    let start = Instant::now();
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));
    let elapsed = start.elapsed();

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(
        !src.exists(),
        "source file must be gone after a successful move"
    );
    assert_eq!(
        fs::read(dest_dir.join("big.bin")).expect("read dst"),
        contents
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "a same-volume rename of one file should be near-instant, took {elapsed:?}"
    );
}

/// F4.3: moving a directory tree on the same volume also finishes
/// essentially instantly (a single `rename` of the whole tree, no
/// recursion) and the whole structure lands correctly at the destination.
#[test]
fn f4_3_same_volume_directory_move_is_near_instant_and_correct() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    write(&src.join("top.txt"), b"top contents");
    write(&src.join("sub").join("nested.txt"), b"nested contents");
    mkdir_all(&src.join("sub").join("empty_sub"));
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let queue = JobQueue::new(noop_repaint());
    let start = Instant::now();
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));
    let elapsed = start.elapsed();

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "source tree must be gone");

    let dst_root = dest_dir.join("tree");
    assert_eq!(
        fs::read(dst_root.join("top.txt")).expect("read"),
        b"top contents"
    );
    assert_eq!(
        fs::read(dst_root.join("sub").join("nested.txt")).expect("read"),
        b"nested contents"
    );
    assert!(dst_root.join("sub").join("empty_sub").is_dir());
    assert!(
        elapsed < Duration::from_secs(5),
        "a same-volume directory rename should be near-instant, took {elapsed:?}"
    );
}

// ---- F4.4: forced fallback (copy + remove) ------------------------------

/// F4.4: with the fallback forced, moving a single file copies it
/// byte-for-byte (preserving mtime/read-only, the same F3.7 guarantees copy
/// gives) and then removes the source.
#[test]
fn f4_4_forced_fallback_moves_a_file_by_copy_then_remove() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"hello world");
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

    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "source must be removed after a full copy");

    let dst_path = dest_dir.join("a.txt");
    assert_eq!(fs::read(&dst_path).expect("read dst"), b"hello world");
    let dst_meta = fs::metadata(&dst_path).expect("dst metadata");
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
        "mtime must be preserved"
    );
    assert!(dst_meta.permissions().readonly(), "read-only must be kept");

    // Cleanup: clear read-only so TempDir's own Drop can remove the dest file.
    let mut perms = fs::metadata(&dst_path).expect("metadata").permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&dst_path, perms).expect("clear readonly for cleanup");
}

/// F4.4: with the fallback forced, moving a directory tree recursively
/// copies every file and creates every (including empty) subdirectory, then
/// removes the whole source tree entry-by-entry, deepest first (never in one
/// `fs::remove_dir_all` - see `remove_plan_source`'s doc comment, T17 review
/// finding 2), only once everything under it copied successfully.
#[test]
fn f4_4_forced_fallback_moves_a_directory_tree_by_copy_then_remove() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    write(&src.join("top.txt"), b"top contents");
    write(&src.join("sub").join("nested.txt"), b"nested contents");
    mkdir_all(&src.join("sub").join("empty_sub"));
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "whole source tree must be removed");

    let dst_root = dest_dir.join("tree");
    assert_eq!(
        fs::read(dst_root.join("top.txt")).expect("read"),
        b"top contents"
    );
    assert_eq!(
        fs::read(dst_root.join("sub").join("nested.txt")).expect("read"),
        b"nested contents"
    );
    assert!(dst_root.join("sub").join("empty_sub").is_dir());
}

/// A genuine Windows access-denied fixture (mirrors `tests/copy.rs`'s
/// `DenyReadGuard`, duplicated here since `tests/` files don't share code):
/// denies "list folder / read data" on `path` via `icacls`, restoring access
/// when dropped (including on panic).
#[cfg(windows)]
struct DenyReadGuard {
    path: PathBuf,
    username: String,
}

#[cfg(windows)]
impl DenyReadGuard {
    fn new(path: &Path) -> Self {
        let username = std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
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
        let _ = Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.username)
            .status();
    }
}

/// F4.4: a failed copy (an unreadable nested file) leaves the *whole* source
/// directory tree in place, not deleted or even partially deleted - err
/// toward safety, per DESIGN.md - while a sibling top-level item that moved
/// successfully is gone. This also proves per-item granularity: one failing
/// source does not stop the whole job from moving the other sources (F3.10
/// reused via F4.5).
#[cfg(windows)]
#[test]
fn f4_4_failed_copy_leaves_that_source_in_place_but_others_still_move() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();

    let bad_tree = base.join("bad_tree");
    write(&bad_tree.join("locked.txt"), b"cannot read me");
    write(&bad_tree.join("ok_sibling.txt"), b"readable sibling");

    let good_file = base.join("good.txt");
    write(&good_file, b"moves fine");

    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    // Guard is declared after `dir`, so it drops (restoring access) before
    // `dir` drops (recursively deleting the tree), even on panic.
    let _guard = DenyReadGuard::new(&bad_tree.join("locked.txt"));

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![bad_tree.clone(), good_file.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.completed,
        vec![good_file.clone()],
        "only the good source should be reported as fully moved"
    );
    assert!(
        !outcome.errors.is_empty(),
        "the unreadable nested file should produce at least one error"
    );

    assert!(
        bad_tree.exists(),
        "a source with a failed nested copy must stay in place entirely"
    );
    assert!(
        bad_tree.join("locked.txt").exists(),
        "the specific unreadable file itself must still be in the (untouched) source tree"
    );
    assert!(
        bad_tree.join("ok_sibling.txt").exists(),
        "the readable sibling file must still be in the (untouched) source tree"
    );
    assert!(
        !good_file.exists(),
        "the other, fully successful source must have been moved"
    );
    assert_eq!(
        fs::read(dest_dir.join("good.txt")).expect("read moved good.txt"),
        b"moves fine"
    );
    // The readable sibling *was* successfully copied to the destination as
    // part of the (overall failed) attempt to move `bad_tree` - `copy`'s
    // per-file error collection (F3.10, reused here) doesn't stop copying
    // the rest of the tree just because one nested file failed. Since the
    // whole subtree wasn't 100% successful, `move_dir_via_copy` never
    // deletes anything from the source (see its doc comment) - so this file
    // now exists in both places, which is the safe, "err toward safety"
    // outcome the task description calls for (duplicated data, never lost
    // data) rather than a half-moved source tree.
    assert_eq!(
        fs::read(dest_dir.join("bad_tree").join("ok_sibling.txt")).expect("read copied sibling"),
        b"readable sibling"
    );
}

// ---- F4.5: conflicts and cancel (forced fallback path) ------------------

/// F4.5: Overwrite replaces the conflicting destination file's content, and
/// the source is removed as usual once the overwrite copy succeeds.
#[test]
fn f4_5_conflict_overwrite_replaces_destination_and_still_removes_source() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old content");

    let outcome = run_move_with_scripted_conflicts(
        move_job_with_fallback_forced,
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists());
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read"),
        b"new content"
    );
}

/// F4.5: Skip leaves both the existing destination file and the source file
/// untouched.
#[test]
fn f4_5_conflict_skip_leaves_both_source_and_destination_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old content");

    let outcome = run_move_with_scripted_conflicts(
        move_job_with_fallback_forced,
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Skip],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert!(
        outcome.completed.is_empty(),
        "a skipped source is not fully moved"
    );
    assert!(src.exists(), "Skip must leave the source file in place");
    assert_eq!(fs::read(&src).expect("read src"), b"new content");
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read dst"),
        b"old content",
        "Skip must not touch the existing destination file"
    );
}

/// F4.5: Cancel at a conflict prompt stops the whole job - a second source
/// queued behind the conflicting one is never even attempted, and the
/// conflicting source itself is left in place.
#[test]
fn f4_5_cancel_at_conflict_prompt_stops_the_whole_job_and_keeps_sources() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_dir = base.join("src");
    write(&src_dir.join("a.txt"), b"new a");
    write(&src_dir.join("b.txt"), b"new b");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old a");

    let sources = vec![src_dir.join("a.txt"), src_dir.join("b.txt")];
    let outcome = run_move_with_scripted_conflicts(
        move_job_with_fallback_forced,
        sources.clone(),
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Cancel],
    );

    assert!(outcome.cancelled);
    assert!(outcome.completed.is_empty());
    for src in &sources {
        assert!(src.exists(), "{src:?} must still exist after Cancel");
    }
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read a"),
        b"old a",
        "Cancel must not touch the conflicting destination file either"
    );
    assert!(
        !dest_dir.join("b.txt").exists(),
        "a source queued behind the cancelled conflict must never be moved"
    );
}

/// F4.5/F3.9: cancelling mid-move (forced fallback, so the copy step takes
/// real time) leaves the not-yet-completed item's source in place, while an
/// earlier, already-completed source in the same job stays moved.
#[test]
fn f4_5_cancel_mid_move_leaves_the_incomplete_sources_source_in_place() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let small = base.join("small.txt");
    write(&small, b"already done before the big one");
    // Large enough that cancelling as soon as the first Progress event
    // arrives still lands well before the whole copy finishes, regardless of
    // disk speed (mirrors `tests/copy.rs`'s
    // `f3_9_cancel_mid_copy_leaves_no_partial_file_and_keeps_earlier_completed_files`).
    let big = base.join("big.bin");
    write(&big, &vec![5u8; 1024 * 1024 * 200]); // 200 MiB
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let sources = vec![small.clone(), big.clone()];
    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        sources,
        Destination::IntoDir(dest_dir.clone()),
    ));

    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Progress(pid, _) if *pid == id),
        Duration::from_secs(5),
    );
    queue.cancel(id);

    let outcome = wait_finished(&queue, id, Duration::from_secs(30));
    assert!(outcome.cancelled);

    assert!(
        !small.exists(),
        "small.txt should have already been fully moved before cancel landed"
    );
    assert_eq!(
        fs::read(dest_dir.join("small.txt")).expect("read moved small.txt"),
        b"already done before the big one"
    );

    assert!(
        big.exists(),
        "big.bin's move was not complete when cancelled - its source must stay"
    );
    assert!(
        !dest_dir.join("big.bin").exists(),
        "no partial destination file should be left behind for the cancelled item"
    );
}

// ---- F4.6: renaming via the target ---------------------------------------

/// F4.6: moving a single file to a non-existent name in the *same* directory
/// acts as a rename - the old name is gone, the new name has the content.
#[test]
fn f4_6_rename_via_target_in_the_same_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"contents");
    let renamed = base.join("b.txt");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::As(renamed.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "a.txt must be gone");
    assert_eq!(fs::read(&renamed).expect("read b.txt"), b"contents");
}

/// F4.6: moving a single file to a non-existent name in a *different*
/// directory also works (a combined move + rename).
#[test]
fn f4_6_rename_via_target_across_directories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("x").join("a.txt");
    write(&src, b"contents");
    let other_dir = base.join("y");
    mkdir_all(&other_dir);
    let renamed = other_dir.join("b.txt");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::As(renamed.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "x\\a.txt must be gone");
    assert!(!base.join("x").join("b.txt").exists());
    assert_eq!(fs::read(&renamed).expect("read y\\b.txt"), b"contents");
}

/// F4.6, forced fallback: the same rename-via-target behavior must also hold
/// on the copy+remove path (F4.4), proving the rename-vs-copy choice is
/// transparent to the caller-visible result.
#[test]
fn f4_6_rename_via_target_also_works_on_the_forced_fallback_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"contents");
    let renamed = base.join("b.txt");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![src.clone()],
        Destination::As(renamed.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists());
    assert_eq!(fs::read(&renamed).expect("read b.txt"), b"contents");
}

/// F4.6, forced fallback: renaming via the target also works when the target
/// is in a *different* directory (a combined move + rename), not just the
/// same-directory case above.
#[test]
fn f4_6_rename_via_target_across_directories_also_works_on_the_forced_fallback_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("x").join("a.txt");
    write(&src, b"contents");
    let other_dir = base.join("y");
    mkdir_all(&other_dir);
    let renamed = other_dir.join("b.txt");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![src.clone()],
        Destination::As(renamed.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "x\\a.txt must be gone");
    assert!(!base.join("x").join("b.txt").exists());
    assert_eq!(fs::read(&renamed).expect("read y\\b.txt"), b"contents");
}

// ---- F4.5, real (non-forced) move_job: conflicts on the direct rename path

/// T17 review finding 7: F4.5's conflict handling (Overwrite) must also be
/// exercised through the *real* `move_job` (the direct-rename path), not
/// just the forced-fallback variant every other conflict test above uses.
#[test]
fn f4_5_real_move_job_conflict_overwrite_on_the_direct_rename_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old content");

    let outcome = run_move_with_scripted_conflicts(
        move_job,
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists());
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read"),
        b"new content"
    );
}

/// Same as above, but for Skip: the real `move_job`'s direct-rename path
/// must also leave both files untouched.
#[test]
fn f4_5_real_move_job_conflict_skip_on_the_direct_rename_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old content");

    let outcome = run_move_with_scripted_conflicts(
        move_job,
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Skip],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert!(
        outcome.completed.is_empty(),
        "a skipped source is not fully moved"
    );
    assert!(src.exists(), "Skip must leave the source file in place");
    assert_eq!(fs::read(&src).expect("read src"), b"new content");
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read dst"),
        b"old content",
        "Skip must not touch the existing destination file"
    );
}

// ---- T17 review finding 1: job-wide ConflictPolicy across sources -------

/// T17 review finding 1 (reproduced live by the reviewer): two directory
/// sources, each with its own nested conflict, must share one job-wide
/// `ConflictPolicy` - so answering "Overwrite all" at the first source's
/// conflict must NOT re-prompt for the second source's conflict. Before the
/// fix, `move_dir_via_copy` built a fresh `ConflictPolicy::Ask` per call,
/// forgetting "Overwrite all" between top-level directory sources.
#[test]
fn f4_1_review_finding_1_overwrite_all_is_remembered_across_two_directory_sources() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();

    let tree1 = base.join("tree1");
    write(&tree1.join("a.txt"), b"new1");
    let tree2 = base.join("tree2");
    write(&tree2.join("a.txt"), b"new2");

    let dest_dir = base.join("dest");
    write(&dest_dir.join("tree1").join("a.txt"), b"old1");
    write(&dest_dir.join("tree2").join("a.txt"), b"old2");

    let outcome = run_move_with_scripted_conflicts(
        move_job,
        vec![tree1.clone(), tree2.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::OverwriteAll],
    );

    // `run_move_with_scripted_conflicts` already asserts exactly as many
    // conflicts were asked as answers were scripted (1 here) - the core
    // regression check: before the fix, a second, unanswered conflict for
    // `tree2` would have made the job hang until the 10 s timeout panicked.
    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(
        outcome.completed,
        vec![tree1.clone(), tree2.clone()],
        "both directory sources must be fully moved"
    );
    assert!(!tree1.exists());
    assert!(!tree2.exists());
    assert_eq!(
        fs::read(dest_dir.join("tree1").join("a.txt")).expect("read"),
        b"new1",
        "tree1's conflict must have been overwritten"
    );
    assert_eq!(
        fs::read(dest_dir.join("tree2").join("a.txt")).expect("read"),
        b"new2",
        "tree2's conflict must also have been overwritten by the same \
         remembered 'Overwrite all' answer, without a second prompt"
    );
}

/// Same regression, but the first conflict comes from a top-level *file*
/// source and the "all" answer must still carry over into a *following*
/// directory source's nested conflict.
#[test]
fn f4_1_review_finding_1_overwrite_all_from_a_file_conflict_persists_into_a_following_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();

    let file_src = base.join("file.txt");
    write(&file_src, b"new file");
    let dir_src = base.join("dirX");
    write(&dir_src.join("inside.txt"), b"new inside");

    let dest_dir = base.join("dest");
    write(&dest_dir.join("file.txt"), b"old file");
    write(&dest_dir.join("dirX").join("inside.txt"), b"old inside");

    let outcome = run_move_with_scripted_conflicts(
        move_job,
        vec![file_src.clone(), dir_src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::OverwriteAll],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![file_src.clone(), dir_src.clone()]);
    assert!(!file_src.exists());
    assert!(!dir_src.exists());
    assert_eq!(
        fs::read(dest_dir.join("file.txt")).expect("read"),
        b"new file"
    );
    assert_eq!(
        fs::read(dest_dir.join("dirX").join("inside.txt")).expect("read"),
        b"new inside",
        "the 'Overwrite all' answer from the file conflict must carry over \
         into the following directory source's own conflict"
    );
}

// ---- T17 review finding 2: per-plan-entry cleanup, never remove_dir_all -

/// T17 review finding 2 (reproduced live by the reviewer, data loss): a
/// forced-fallback directory move must never remove anything from the
/// source that wasn't actually part of the scanned `Plan`. This reproduces
/// the reviewer's exact scenario: while a large file is still mid-copy, a
/// brand-new file is written into the source directory - it must survive,
/// not be silently deleted by an indiscriminate `fs::remove_dir_all`.
#[test]
fn f4_4_review_finding_2_new_file_written_into_source_mid_copy_is_not_deleted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    let big = src.join("big.bin");
    write(&big, &vec![9u8; 1024 * 1024 * 150]); // 150 MiB: copy takes real time
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));

    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Progress(pid, _) if *pid == id),
        Duration::from_secs(5),
    );

    // Simulate something else writing a brand-new file into the source
    // directory while the fallback copy is still running. This file was
    // never part of the scanned `Plan`.
    let interloper = src.join("new_during_copy.txt");
    write(&interloper, b"must survive");

    let outcome = wait_finished(&queue, id, Duration::from_secs(30));

    assert!(!outcome.cancelled);
    assert!(
        interloper.exists(),
        "a file written into the source mid-copy, never part of the plan, \
         must never be silently deleted"
    );
    assert_eq!(
        fs::read(&interloper).expect("read interloper"),
        b"must survive"
    );

    // The file that *was* actually planned was fully copied and then
    // correctly removed from the source.
    assert_eq!(
        fs::read(dest_dir.join("tree").join("big.bin"))
            .expect("read moved big.bin")
            .len(),
        1024 * 1024 * 150
    );
    assert!(
        !src.join("big.bin").exists(),
        "the planned file must have been removed from the source once copied"
    );

    // The directory itself could not be fully cleaned up (the interloper is
    // still in it, and `fs::remove_dir` correctly refuses to remove a
    // non-empty directory) - the source must be reported as not fully
    // moved, with an error, rather than silently reporting success.
    assert!(
        outcome.completed.is_empty(),
        "the source must not be reported as fully moved when cleanup was blocked \
         by unplanned content: {:?}",
        outcome.completed
    );
    assert!(
        !outcome.errors.is_empty(),
        "the blocked directory cleanup must be reported as an error"
    );
    assert!(src.exists(), "the source directory itself must still exist");
}

// ---- T17 review finding 3: a partial file that can't be cleaned up on ---
// ---- cancel must be reported, not silently dropped -----------------------

/// T17 review finding 3: if cancelling mid-copy leaves a partial destination
/// file that itself cannot be removed (e.g. it's locked open by another
/// process), that must be surfaced as a per-item error - not silently
/// dropped, per `ops::copy::execute_plan`'s own handling of the same
/// situation (T14 review finding 1).
#[test]
#[cfg(windows)]
fn f4_5_review_finding_3_unremovable_partial_file_on_cancel_is_reported_as_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("big.bin");
    write(&src, &vec![7u8; 1024 * 1024 * 60]); // 60 MiB: several chunks
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);
    let dst_path = dest_dir.join("big.bin");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job_with_fallback_forced(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));

    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Progress(pid, _) if *pid == id),
        Duration::from_secs(5),
    );

    // Lock the partial destination file open *without* FILE_SHARE_DELETE
    // (`std::fs::File::open`'s default share mode on Windows includes it, so
    // a plain `open` wouldn't block deletion - this explicitly requests only
    // read+write sharing), so the cleanup attempt that follows cancellation
    // fails to remove it.
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let locked_handle = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&dst_path)
        .expect("open partial dest file to lock it");

    queue.cancel(id);
    let outcome = wait_finished(&queue, id, Duration::from_secs(30));

    assert!(outcome.cancelled);
    assert!(
        src.exists(),
        "the source file itself must be untouched - the copy never fully succeeded"
    );
    assert!(
        dst_path.exists(),
        "the locked partial destination file could not be removed, so it must still exist"
    );
    assert_eq!(
        outcome.errors.len(),
        1,
        "the un-removable partial file must be reported as exactly one error: {:?}",
        outcome.errors
    );
    assert!(
        outcome.errors[0]
            .1
            .contains("could not remove the partial file"),
        "unexpected error message: {:?}",
        outcome.errors[0]
    );

    drop(locked_handle);
}

// ---- T17 review finding 1 (this round): long paths past MAX_PATH --------

/// T17 review finding 1 (this round, MAJOR regression, reproduced by the
/// reviewer on a 377-character path): a same-volume move of a file whose
/// path is longer than `MAX_PATH` (260 characters) must still succeed via
/// the real rename path, matching what `std::fs::rename` already handles
/// fine. Before the fix, `ops::mv::win::move_file`'s raw `MoveFileExW` call
/// had no `\\?\` extended-length prefix, so it failed outright with
/// `ERROR_PATH_NOT_FOUND` (raw OS error 3) for any such path - and since 3
/// isn't `ERROR_NOT_SAME_DEVICE`, there was no fallback either: the item
/// just silently failed to move.
#[test]
fn f4_3_review_finding_1_long_path_over_max_path_still_moves() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();

    // Build deeply nested source/destination directories whose full paths
    // comfortably exceed 260 characters, regardless of how long the OS's own
    // temp directory path happens to be.
    let mut src_dir = base.join("src_root");
    while src_dir.as_os_str().len() < 300 {
        src_dir = src_dir.join("a_moderately_long_directory_name_segment");
    }
    let src = src_dir.join("deep_file.txt");
    write(&src, b"deep contents");
    assert!(
        src.as_os_str().len() > 260,
        "test setup: src path must exceed MAX_PATH, was {} chars",
        src.as_os_str().len()
    );

    let mut dest_dir = base.join("dst_root");
    while dest_dir.as_os_str().len() < 300 {
        dest_dir = dest_dir.join("a_moderately_long_directory_name_segment");
    }
    mkdir_all(&dest_dir);
    assert!(
        dest_dir.as_os_str().len() > 260,
        "test setup: dest dir path must also exceed MAX_PATH, was {} chars",
        dest_dir.as_os_str().len()
    );

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "long-path source file must be gone");
    assert_eq!(
        fs::read(dest_dir.join("deep_file.txt")).expect("read moved deep file"),
        b"deep contents"
    );
}

// ---- T17 review finding 5 (this round): merge with mixed conflicts ------

/// T17 review finding 5 (this round): a same-volume merge with a MIX of
/// conflicting and non-conflicting files in the *same* merge operation -
/// the non-conflicting file takes the fast per-file rename path (F4.3) while
/// the conflicting one goes through `copy::execute_plan`'s conflict-prompt
/// machinery instead (F4.5/F3.8) - must still end with the whole source tree
/// fully removed, not just whichever entries went down one path or the
/// other.
#[test]
fn f4_5_review_finding_5_merge_with_mixed_conflicting_and_non_conflicting_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    write(&src.join("unique.txt"), b"no conflict here");
    write(&src.join("conflict.txt"), b"new conflict content");
    let dest_dir = base.join("dest");
    write(
        &dest_dir.join("tree").join("conflict.txt"),
        b"old conflict content",
    );

    let outcome = run_move_with_scripted_conflicts(
        move_job,
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(
        !src.exists(),
        "the whole merged source tree must be fully gone, including the \
         non-conflicting file's now-vacated directory"
    );

    let dst_root = dest_dir.join("tree");
    assert_eq!(
        fs::read(dst_root.join("unique.txt")).expect("read unique.txt"),
        b"no conflict here",
        "the non-conflicting file must have moved via the fast rename path"
    );
    assert_eq!(
        fs::read(dst_root.join("conflict.txt")).expect("read conflict.txt"),
        b"new conflict content",
        "the conflicting file must have been overwritten via the conflict prompt"
    );
}

// ---- T17 review finding 1 (fourth round): GetFullPathNameW normalization

/// T17 review finding 1 (fourth round, MAJOR regression): moving to a
/// typed target path ending in a trailing dot must land at the same file
/// Windows itself resolves that name to (stripping the trailing dot) -
/// matching what `copy.rs`'s std-based `File::create` already does - not
/// create a separate, literally-named "b.txt." file. Before this fix,
/// `extended_length_wide` added the `\\?\` verbatim prefix directly to the
/// raw path text with no normalization first, bypassing the trailing-dot
/// cleanup that `MoveFileExW` (and `std::fs::rename`) would otherwise apply
/// to a non-verbatim path.
#[cfg(windows)]
#[test]
fn f4_6_review_trailing_dot_target_resolves_to_the_dotless_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"contents");
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);
    // Typed target has a trailing dot - Windows treats this the same as
    // "b.txt" (no trailing dot) for a plain file rename.
    let typed_target = dest_dir.join("b.txt.");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::As(typed_target.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "source must be gone");

    let entries: Vec<String> = fs::read_dir(&dest_dir)
        .expect("read_dir dest")
        .map(|e| {
            e.expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec!["b.txt".to_string()],
        "the actual on-disk file name must be the dotless \"b.txt\", not a \
         literal \"b.txt.\" - got {entries:?}"
    );
    assert_eq!(
        fs::read(dest_dir.join("b.txt")).expect("read b.txt"),
        b"contents"
    );
}

/// T17 review finding 1 (fourth round, MAJOR regression): moving into a
/// typed destination directory whose name ends in a trailing dot (e.g.
/// "sub.") must still land inside the real, existing "sub" directory -
/// exactly as `copy.rs` already does - rather than failing outright with
/// `ERROR_PATH_NOT_FOUND` (raw OS error 3), which is what happened before
/// this fix because the raw `\\?\`-prefixed path made `MoveFileExW` require
/// a literal directory named "sub." to exist.
#[cfg(windows)]
#[test]
fn f4_6_review_trailing_dot_existing_directory_target_lands_inside_the_real_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"contents");
    let sub = base.join("sub");
    mkdir_all(&sub);
    // Typed destination directory has a trailing dot - Windows treats this
    // the same as the real "sub" directory (no trailing dot).
    let typed_dest = base.join("sub.");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(
        vec![src.clone()],
        Destination::IntoDir(typed_dest),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![src.clone()]);
    assert!(!src.exists(), "source must be gone");
    assert_eq!(
        fs::read(sub.join("a.txt")).expect("read moved file inside the real sub dir"),
        b"contents"
    );

    let entries: Vec<String> = fs::read_dir(base)
        .expect("read_dir base")
        .map(|e| {
            e.expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        !entries.contains(&"sub.".to_string()),
        "a literal \"sub.\" entry must never have been created, only the \
         real \"sub\" directory must exist: {entries:?}"
    );
}

/// T17 review finding 1 (fourth round): a source path containing forward
/// slashes instead of backslashes must be normalized the same way
/// `std::fs::rename` normalizes them, not fail outright with
/// `ERROR_PATH_NOT_FOUND` the way a raw, un-normalized `\\?\`-prefixed path
/// would.
#[test]
fn f4_3_review_forward_slashes_in_source_path_are_normalized() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let sub = base.join("sub");
    mkdir_all(&sub);
    let src = sub.join("a.txt");
    write(&src, b"contents");
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    // An equivalent path to `src`, but spelled with forward slashes instead
    // of backslashes - Windows treats these as equivalent for a normal
    // (non-verbatim) path.
    let forward_slash_src = PathBuf::from(format!(
        "{}/a.txt",
        sub.to_str()
            .expect("valid utf8 test path")
            .replace('\\', "/")
    ));
    assert!(
        forward_slash_src.exists(),
        "sanity: the forward-slash path must resolve to the same real file"
    );

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(
        vec![forward_slash_src.clone()],
        Destination::IntoDir(dest_dir.clone()),
    ));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
    assert_eq!(outcome.completed, vec![forward_slash_src.clone()]);
    assert!(!src.exists(), "source must be gone");
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read moved file"),
        b"contents"
    );
}

// ---- Hardening item 1: `GetFullPathNameW` device paths (`\\.\...`) -------

/// Hardening item 1 (final T17 review): moving to a target that normalizes
/// to a Win32 *device* path (`\\.\nul`, from the reserved name "nul" - a
/// name a user could plausibly type into the F4.1 target field) must not be
/// mis-treated as a UNC path (which `add_verbatim_prefix` used to do purely
/// because the normalized path starts with `\\`, turning it into the
/// nonsensical `\\?\UNC\.\nul`). End-to-end through the real (non-forced)
/// `move_job`, this must fail loudly with a per-item error - never silently
/// lose or truncate the source - regardless of the exact underlying Win32
/// error text, which isn't part of the documented contract here.
#[cfg(windows)]
#[test]
fn f4_2_hardening_reserved_device_name_target_fails_loudly_without_losing_the_source() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"contents");
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);
    let device_target = dest_dir.join("nul");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(move_job(vec![src.clone()], Destination::As(device_target)));
    let outcome = wait_finished(&queue, id, Duration::from_secs(10));

    assert!(!outcome.cancelled);
    assert!(
        outcome.completed.is_empty(),
        "moving onto a reserved device name must not be reported as a \
         successful move: {:?}",
        outcome.completed
    );
    assert!(
        !outcome.errors.is_empty(),
        "moving onto a reserved device name must be reported as an error, \
         not silently dropped"
    );
    assert!(
        src.exists(),
        "the source file must be left completely untouched - no data loss \
         even when the destination is nonsensical"
    );
    assert_eq!(fs::read(&src).expect("read src"), b"contents");
}
