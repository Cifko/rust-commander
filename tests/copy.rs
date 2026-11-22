//! Integration tests for `ops::copy` against real temp directories, per
//! docs/DESIGN.md T14 (F3.7-F3.10): directory recursion, conflict prompts
//! (including the "all" choices), cancel with partial-file cleanup, and
//! per-file error collection - all driven through a real `JobQueue` (T12),
//! with conflicts answered by a scripted responder.

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use commander::jobs::{ConflictChoice, JobEvent, JobId, JobOutcome, JobQueue};
use commander::ops::copy::copy_job;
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
/// hanging). Mirrors `jobs.rs`'s own test helper of the same name.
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

/// Runs `sources` -> `dest` as a copy job on a fresh `JobQueue`, answering
/// every `Conflict` event in order with the next entry of `answers` (F3.8) -
/// the "scripted responder" the design calls for. Panics if more conflicts
/// arrive than `answers` has entries, so a test's expectations about how
/// many prompts should appear (e.g. "only prompted once" for
/// Overwrite all/Skip all) are actually enforced.
fn run_copy_with_scripted_conflicts(
    sources: Vec<PathBuf>,
    dest: Destination,
    answers: &[ConflictChoice],
) -> JobOutcome {
    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(copy_job(sources, dest));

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

/// F3.7: copying a directory tree produces byte-identical files, matching
/// mtimes and read-only attribute, and the full structure including an empty
/// subdirectory.
#[test]
fn f3_7_directory_tree_is_copied_recursively_with_structure_and_attributes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    write(&src.join("top.txt"), b"top contents");
    write(
        &src.join("sub").join("nested.txt"),
        b"nested contents, a bit longer",
    );
    mkdir_all(&src.join("sub").join("empty_sub"));

    let mtime = std::time::SystemTime::now() - Duration::from_secs(7200);
    fs::OpenOptions::new()
        .write(true)
        .open(src.join("top.txt"))
        .expect("open for write")
        .set_modified(mtime)
        .expect("set_modified");
    let mut perms = fs::metadata(src.join("top.txt"))
        .expect("metadata")
        .permissions();
    perms.set_readonly(true);
    fs::set_permissions(src.join("top.txt"), perms).expect("set_permissions");

    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let outcome = run_copy_with_scripted_conflicts(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[],
    );

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed, vec![src.clone()]);

    let dst_root = dest_dir.join("tree");
    assert!(dst_root.join("sub").join("empty_sub").is_dir());
    assert_eq!(
        fs::read(dst_root.join("top.txt")).expect("read dst top.txt"),
        b"top contents"
    );
    assert_eq!(
        fs::read(dst_root.join("sub").join("nested.txt")).expect("read dst nested.txt"),
        b"nested contents, a bit longer"
    );

    let dst_top_meta = fs::metadata(dst_root.join("top.txt")).expect("dst top.txt metadata");
    assert_eq!(
        dst_top_meta
            .modified()
            .expect("modified")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("duration_since")
            .as_secs(),
        mtime
            .duration_since(std::time::UNIX_EPOCH)
            .expect("duration_since")
            .as_secs(),
        "destination mtime must match the source's"
    );
    assert!(
        dst_top_meta.permissions().readonly(),
        "read-only attribute must be kept"
    );

    // Cleanup: clear read-only so TempDir's Drop can remove the source file.
    // Windows-only crate: clippy::permissions_set_readonly_false's
    // world-writable-on-Unix warning doesn't apply here.
    let mut perms = fs::metadata(src.join("top.txt"))
        .expect("metadata")
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(src.join("top.txt"), perms).expect("clear readonly for cleanup");
}

// ---- F3.8: conflicts -------------------------------------------------

/// F3.8: Overwrite replaces a single conflicting file's content.
#[test]
fn f3_8_overwrite_replaces_the_conflicting_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old content");

    let outcome = run_copy_with_scripted_conflicts(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert_eq!(outcome.completed, vec![src]);
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read"),
        b"new content"
    );
}

/// F3.8: an existing destination subdirectory with the same name as one in
/// the source tree merges silently (no conflict prompt at all - enforced by
/// `run_copy_with_scripted_conflicts` via the empty `answers` list), and a
/// pre-existing, unrelated file already inside that destination subdirectory
/// survives the merge untouched.
#[test]
fn f3_8_directory_merge_is_silent_and_keeps_pre_existing_unrelated_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    write(&src.join("sub").join("new.txt"), b"new file from source");

    let dest_dir = base.join("dest");
    // Pre-existing destination subdirectory with the same name as the one
    // under `src`, already containing an unrelated file.
    write(
        &dest_dir.join("tree").join("sub").join("unrelated.txt"),
        b"do not touch me",
    );

    let outcome = run_copy_with_scripted_conflicts(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[], // no conflict answers scripted: the directory merge must not prompt at all
    );

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed, vec![src]);

    let merged_sub = dest_dir.join("tree").join("sub");
    assert_eq!(
        fs::read(merged_sub.join("new.txt")).expect("read new.txt"),
        b"new file from source"
    );
    assert_eq!(
        fs::read(merged_sub.join("unrelated.txt")).expect("read unrelated.txt"),
        b"do not touch me",
        "a pre-existing unrelated file in the merged directory must survive untouched"
    );
}

/// Q5: choosing Overwrite for a read-only destination file clears the
/// read-only attribute first, so the overwrite actually succeeds instead of
/// failing with an access-denied error.
#[test]
fn f3_8_overwrite_clears_read_only_destination_file_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    let dst_path = dest_dir.join("a.txt");
    write(&dst_path, b"old content");
    let mut perms = fs::metadata(&dst_path).expect("metadata").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&dst_path, perms).expect("set_permissions");

    let outcome = run_copy_with_scripted_conflicts(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "overwriting a read-only destination file must succeed (Q5: Overwrite clears \
         read-only first), got errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed, vec![src]);
    assert_eq!(
        fs::read(&dst_path).expect("read"),
        b"new content",
        "the read-only destination file must have been overwritten"
    );
}

/// F3.8: Skip leaves the existing destination file's content untouched.
#[test]
fn f3_8_skip_leaves_the_existing_destination_file_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("a.txt");
    write(&src, b"new content");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old content");

    let outcome = run_copy_with_scripted_conflicts(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Skip],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert!(
        outcome.completed.is_empty(),
        "a skipped source is not fully processed"
    );
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read"),
        b"old content",
        "Skip must not touch the existing destination file's content"
    );
}

/// F3.8: Overwrite all is only prompted once for the first conflict, and
/// every later conflict in the same job is auto-overwritten without asking
/// again.
#[test]
fn f3_8_overwrite_all_is_prompted_once_then_applies_to_every_later_conflict() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_dir = base.join("src");
    write(&src_dir.join("a.txt"), b"new a");
    write(&src_dir.join("b.txt"), b"new b");
    write(&src_dir.join("c.txt"), b"new c");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old a");
    write(&dest_dir.join("b.txt"), b"old b");
    write(&dest_dir.join("c.txt"), b"old c");

    let sources = vec![
        src_dir.join("a.txt"),
        src_dir.join("b.txt"),
        src_dir.join("c.txt"),
    ];
    // `run_copy_with_scripted_conflicts` asserts exactly this many
    // `ask_conflict` calls happened - proving OverwriteAll suppressed the
    // prompt for the second and third conflicts.
    let outcome = run_copy_with_scripted_conflicts(
        sources.clone(),
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::OverwriteAll],
    );

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed.len(), 3);
    assert_eq!(fs::read(dest_dir.join("a.txt")).expect("read a"), b"new a");
    assert_eq!(fs::read(dest_dir.join("b.txt")).expect("read b"), b"new b");
    assert_eq!(fs::read(dest_dir.join("c.txt")).expect("read c"), b"new c");
}

/// F3.8: Skip all is only prompted once, and every later conflict is
/// auto-skipped, leaving every existing destination file untouched.
#[test]
fn f3_8_skip_all_is_prompted_once_then_applies_to_every_later_conflict() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_dir = base.join("src");
    write(&src_dir.join("a.txt"), b"new a");
    write(&src_dir.join("b.txt"), b"new b");
    write(&src_dir.join("c.txt"), b"new c");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old a");
    write(&dest_dir.join("b.txt"), b"old b");
    write(&dest_dir.join("c.txt"), b"old c");

    let sources = vec![
        src_dir.join("a.txt"),
        src_dir.join("b.txt"),
        src_dir.join("c.txt"),
    ];
    let outcome = run_copy_with_scripted_conflicts(
        sources,
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::SkipAll],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert!(outcome.completed.is_empty());
    assert_eq!(fs::read(dest_dir.join("a.txt")).expect("read a"), b"old a");
    assert_eq!(fs::read(dest_dir.join("b.txt")).expect("read b"), b"old b");
    assert_eq!(fs::read(dest_dir.join("c.txt")).expect("read c"), b"old c");
}

/// F3.8/F3.9: Cancel at a conflict prompt stops the whole job - a second
/// source queued behind the conflicting one is never even attempted.
#[test]
fn f3_8_cancel_at_conflict_prompt_stops_the_whole_job() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_dir = base.join("src");
    write(&src_dir.join("a.txt"), b"new a");
    write(&src_dir.join("b.txt"), b"new b");
    let dest_dir = base.join("dest");
    write(&dest_dir.join("a.txt"), b"old a");

    let sources = vec![src_dir.join("a.txt"), src_dir.join("b.txt")];
    let outcome = run_copy_with_scripted_conflicts(
        sources,
        Destination::IntoDir(dest_dir.clone()),
        &[ConflictChoice::Cancel],
    );

    assert!(outcome.cancelled);
    assert!(outcome.completed.is_empty());
    assert_eq!(
        fs::read(dest_dir.join("a.txt")).expect("read a"),
        b"old a",
        "Cancel must not touch the conflicting file either"
    );
    assert!(
        !dest_dir.join("b.txt").exists(),
        "a source queued behind the cancelled conflict must never be copied"
    );
}

// ---- F3.9: cancel mid-copy --------------------------------------------

/// F3.9: cancelling mid-copy of a large file leaves no partial file at the
/// destination, while a file that already finished earlier in the same job
/// is kept.
#[test]
fn f3_9_cancel_mid_copy_leaves_no_partial_file_and_keeps_earlier_completed_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_dir = base.join("src");
    write(
        &src_dir.join("small.txt"),
        b"already done before the big one",
    );
    // Large enough that cancelling as soon as the very *first* Progress
    // event arrives (see below) still lands well before the whole copy
    // would naturally finish, regardless of how fast the disk is - avoiding
    // a timing race against real I/O throughput.
    let big_contents = vec![5u8; 1024 * 1024 * 200]; // 200 MiB
    write(&src_dir.join("big.bin"), &big_contents);
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    let sources = vec![src_dir.join("small.txt"), src_dir.join("big.bin")];
    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(copy_job(sources, Destination::IntoDir(dest_dir.clone())));

    // `JobContext::progress` (T12) always lets the *first* call through
    // regardless of throttling, so the very first `Progress` event for this
    // job is guaranteed to arrive almost immediately - for `small.txt`
    // (tiny, and copied first), which is essentially done the instant that
    // event is sent. Cancelling right away therefore reliably lands while
    // `big.bin` (200 MiB) is still, in practice, far from finished, without
    // needing to race the test's own polling against real disk throughput
    // the way waiting for a "checkpoint reached mid-big.bin" signal would.
    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Progress(pid, _) if *pid == id),
        Duration::from_secs(5),
    );
    queue.cancel(id);

    let outcome = wait_finished(&queue, id, Duration::from_secs(30));
    assert!(outcome.cancelled);
    assert_eq!(
        fs::read(dest_dir.join("small.txt")).expect("small.txt must be kept"),
        b"already done before the big one"
    );
    assert!(
        !dest_dir.join("big.bin").exists(),
        "the partially written big.bin must be removed on cancel"
    );
}

// ---- F3.10: per-file errors ---------------------------------------------

/// A genuine Windows access-denied fixture (mirrors the `DenyReadGuard`
/// pattern used elsewhere in this codebase, e.g. `tests/panel.rs` and
/// `src/ops/scan.rs`'s own tests - duplicated here since `src/`'s unit tests
/// and `tests/`'s integration tests don't share code): denies "list folder /
/// read data" on `path` via `icacls`, restoring access when dropped
/// (including on panic).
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

/// F3.10: an unreadable source file is collected as a per-file error, but
/// the job still copies the other files instead of stopping.
#[cfg(windows)]
#[test]
fn f3_10_unreadable_source_file_is_collected_as_an_error_without_stopping_the_job() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_dir = base.join("src");
    write(&src_dir.join("locked.txt"), b"cannot read me");
    write(&src_dir.join("ok.txt"), b"perfectly readable");
    let dest_dir = base.join("dest");
    mkdir_all(&dest_dir);

    // Guard is declared after `dir`, so it drops (restoring access) before
    // `dir` drops (recursively deleting the tree), even on panic.
    let _guard = DenyReadGuard::new(&src_dir.join("locked.txt"));

    let sources = vec![src_dir.join("locked.txt"), src_dir.join("ok.txt")];
    let outcome =
        run_copy_with_scripted_conflicts(sources, Destination::IntoDir(dest_dir.clone()), &[]);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        1,
        "expected exactly one per-file error, got {:?}",
        outcome.errors
    );
    assert_eq!(outcome.errors[0].0, src_dir.join("locked.txt"));
    assert_eq!(
        outcome.completed,
        vec![src_dir.join("ok.txt")],
        "the readable source must still be reported as fully processed"
    );
    assert_eq!(
        fs::read(dest_dir.join("ok.txt")).expect("ok.txt must have been copied"),
        b"perfectly readable"
    );
    assert!(
        !dest_dir.join("locked.txt").exists(),
        "the unreadable source must not have produced a destination file"
    );
}

/// T14 review finding 5: when a destination directory can't be created
/// because a plain file already occupies that path, every plan entry nested
/// under it is skipped outright - without attempting them and without an
/// error of their own - so the one real cause (the directory's own
/// `ensure_dir` failure) isn't buried under a pile of per-file errors for
/// everything that would have gone inside it. A sibling file at the same
/// level as the blocked directory is copied normally, proving only the
/// blocked subtree is affected.
#[test]
fn f3_10_children_of_a_failed_directory_are_skipped_without_their_own_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("tree");
    write(&src.join("top.txt"), b"top level file, sibling of sub");
    write(&src.join("sub").join("nested1.txt"), b"nested file one");
    write(&src.join("sub").join("nested2.txt"), b"nested file two");
    write(
        &src.join("sub").join("deeper").join("nested3.txt"),
        b"nested file three, one level deeper still",
    );

    let dest_dir = base.join("dest");
    // Pre-create the destination directory tree itself is going into, then
    // block the "sub" subdirectory specifically with a plain file where a
    // directory would need to be created.
    mkdir_all(&dest_dir.join("tree"));
    write(
        &dest_dir.join("tree").join("sub"),
        b"i am a file, not a dir",
    );

    let outcome = run_copy_with_scripted_conflicts(
        vec![src.clone()],
        Destination::IntoDir(dest_dir.clone()),
        &[], // the file-vs-directory clash is a per-item error, not a conflict prompt
    );

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        1,
        "expected exactly one error (the tree/sub directory creation failure itself), \
         not one per file nested under it, got {:?}",
        outcome.errors
    );
    assert_eq!(
        outcome.errors[0].0,
        src.join("sub"),
        "the single reported error must be for the blocked directory itself"
    );
    assert!(
        outcome.completed.is_empty(),
        "a source with a failed subdirectory is not fully processed, got {:?}",
        outcome.completed
    );

    // The blocked directory must still be the plain file it was, untouched.
    assert_eq!(
        fs::read(dest_dir.join("tree").join("sub")).expect("read blocked sub"),
        b"i am a file, not a dir"
    );
    // Nothing nested under the blocked directory was ever written.
    assert!(!dest_dir
        .join("tree")
        .join("sub")
        .join("nested1.txt")
        .exists());
    assert!(!dest_dir
        .join("tree")
        .join("sub")
        .join("nested2.txt")
        .exists());
    assert!(!dest_dir
        .join("tree")
        .join("sub")
        .join("deeper")
        .join("nested3.txt")
        .exists());
    // The sibling file at the same level as the blocked directory is
    // unaffected: only the blocked subtree is skipped.
    assert_eq!(
        fs::read(dest_dir.join("tree").join("top.txt")).expect("read top.txt"),
        b"top level file, sibling of sub"
    );
}
