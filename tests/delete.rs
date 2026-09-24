//! Integration tests for `ops::delete` against a real `JobQueue`, per
//! docs/DESIGN.md T19: F5.3 (one Recycle Bin call per top-level target, and
//! items-done/total progress) and F5.4 (per-item failures don't stop the
//! job). Also covers cancelling between items.
//!
//! Every test here uses `FakeTrasher` (defined below), which only records
//! the paths it's asked to trash - in a shared `Arc<Mutex<Vec<PathBuf>>>>`,
//! so the test can read them back after `delete_job` (which takes ownership
//! of the `Box<dyn Trasher>`) has run on the worker thread - and never
//! touches the file system or the real Recycle Bin.
//! `commander::ops::delete::SystemTrash` (the `trash`-crate-backed
//! implementation) is never named anywhere in this file, per DESIGN.md's
//! "Delete" rule: "Tests must never send anything to the real Recycle Bin."

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use commander::jobs::{JobEvent, JobId, JobOutcome, JobQueue, Progress};
use commander::ops::delete::{delete_job, Trasher};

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
/// hanging) - mirrors `jobs.rs`'s/`tests/copy.rs`'s/`tests/move.rs`'s own
/// helper of the same name.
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

/// A [`Trasher`] used only by this file's tests: records every path passed
/// to `trash()`, in call order, into a shared `Arc<Mutex<Vec<PathBuf>>>` -
/// never touching the real file system or Recycle Bin. Can be configured to
/// fail for specific paths (F5.4) and to block on a gate right after
/// recording a specific path (used by the cancel tests to pause the job at a
/// known point).
struct FakeTrasher {
    calls: Arc<Mutex<Vec<PathBuf>>>,
    fail_for: Vec<PathBuf>,
    pause_after: Option<PathBuf>,
    gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// Slept (unconditionally, before returning) on every call - used only
    /// by the progress test below, to space calls out past
    /// `jobs::PROGRESS_THROTTLE` (50ms) so every one of the three items'
    /// `Progress` events is guaranteed to actually go through instead of
    /// being throttle-dropped (mirrors `jobs.rs`'s own
    /// `progress_event_carries_the_reported_fields` test doing the same for
    /// the same reason).
    delay: Duration,
}

impl FakeTrasher {
    fn new(fail_for: Vec<PathBuf>) -> (Arc<Mutex<Vec<PathBuf>>>, Self) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            calls.clone(),
            FakeTrasher {
                calls,
                fail_for,
                pause_after: None,
                gate: Mutex::new(None),
                delay: Duration::ZERO,
            },
        )
    }

    /// Like [`Self::new`], but blocks (once) right after recording a call
    /// for `pause_after`, until the test sends on `gate_tx`.
    fn with_gate(
        pause_after: PathBuf,
    ) -> (Arc<Mutex<Vec<PathBuf>>>, std::sync::mpsc::Sender<()>, Self) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        (
            calls.clone(),
            gate_tx,
            FakeTrasher {
                calls,
                fail_for: Vec::new(),
                pause_after: Some(pause_after),
                gate: Mutex::new(Some(gate_rx)),
                delay: Duration::ZERO,
            },
        )
    }

    /// Like [`Self::new`], but sleeps `delay` on every call - see the
    /// `delay` field's own doc comment.
    fn with_delay(delay: Duration) -> (Arc<Mutex<Vec<PathBuf>>>, Self) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            calls.clone(),
            FakeTrasher {
                calls,
                fail_for: Vec::new(),
                pause_after: None,
                gate: Mutex::new(None),
                delay,
            },
        )
    }
}

impl Trasher for FakeTrasher {
    fn trash(&self, path: &Path) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(path.to_path_buf());
        if self.pause_after.as_deref() == Some(path) {
            if let Some(gate) = self.gate.lock().unwrap_or_else(|p| p.into_inner()).take() {
                let _ = gate.recv();
            }
        }
        if !self.delay.is_zero() {
            thread::sleep(self.delay);
        }
        if self.fail_for.contains(&path.to_path_buf()) {
            Err(format!("simulated failure for {}", path.display()))
        } else {
            Ok(())
        }
    }
}

// ---- F5.3: one trash() call per top-level source (file and directory) ----

#[test]
fn deleting_a_file_and_a_directory_is_one_call_each_not_one_per_file_inside() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let file = base.join("a.txt");
    write(&file, b"hello");
    let sub = base.join("sub");
    mkdir_all(&sub);
    write(&sub.join("inside1.txt"), b"one");
    write(&sub.join("inside2.txt"), b"two");
    mkdir_all(&sub.join("nested"));
    write(&sub.join("nested").join("inside3.txt"), b"three");

    let (calls, fake) = FakeTrasher::new(Vec::new());
    let queue = JobQueue::new(noop_repaint());
    let sources = vec![file.clone(), sub.clone()];
    let id = queue.submit(delete_job(sources, Box::new(fake)));
    let outcome = wait_finished(&queue, id, Duration::from_secs(5));

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert_eq!(outcome.completed, vec![file.clone(), sub.clone()]);
    assert_eq!(
        *calls.lock().unwrap_or_else(|p| p.into_inner()),
        vec![file, sub],
        "exactly one trash() call per top-level source - the directory's own contents \
         (inside1.txt, inside2.txt, nested/inside3.txt) must never be walked/passed to \
         trash() individually"
    );
}

// ---- F5.3: progress events show items done/total ------------------------

#[test]
fn progress_events_report_items_done_and_total_as_the_job_proceeds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    let b = base.join("b.txt");
    let c = base.join("c.txt");
    write(&a, b"a");
    write(&b, b"b");
    write(&c, b"c");

    // Space the (otherwise near-instant) fake trash() calls out past
    // `jobs::PROGRESS_THROTTLE` (50ms) so all three items' Progress events
    // are guaranteed to go through rather than being throttle-dropped.
    let (_calls, fake) = FakeTrasher::with_delay(Duration::from_millis(60));
    let queue = JobQueue::new(noop_repaint());
    let sources = vec![a.clone(), b.clone(), c.clone()];
    let id = queue.submit(delete_job(sources, Box::new(fake)));

    let events = wait_for(
        &queue,
        |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
        Duration::from_secs(5),
    );
    let progress: Vec<&Progress> = events
        .iter()
        .filter_map(|e| match e {
            JobEvent::Progress(pid, p) if *pid == id => Some(p),
            _ => None,
        })
        .collect();

    assert!(
        !progress.is_empty(),
        "expected at least one Progress event, got {events:?}"
    );
    for p in &progress {
        assert_eq!(p.files_total, 3, "total item count must always be 3");
        assert!(p.files_done < p.files_total, "done must stay below total");
        assert_eq!(
            p.bytes_done, p.files_done,
            "bytes_done must mirror files_done for delete jobs (no byte-level \
             progress), otherwise ops_strip.rs's progress_fraction misreads \
             bytes_total == 0 as instantly done"
        );
        assert_eq!(
            p.bytes_total, p.files_total,
            "bytes_total must mirror files_total for delete jobs, for the same reason"
        );
    }
    let files_done_seen: Vec<u64> = progress.iter().map(|p| p.files_done).collect();
    assert_eq!(
        files_done_seen,
        vec![0, 1, 2],
        "files_done should count 0, 1, 2 as each of the 3 items starts"
    );

    let outcome = events
        .into_iter()
        .find_map(|e| match e {
            JobEvent::Finished(fid, outcome) if fid == id => Some(outcome),
            _ => None,
        })
        .expect("Finished event present");
    assert_eq!(outcome.completed.len(), 3);
}

// ---- F5.4: one item's failure doesn't stop the job -----------------------

#[test]
fn one_items_failure_does_not_stop_the_job_and_is_collected_as_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    let locked = base.join("locked.txt");
    let c = base.join("c.txt");
    write(&a, b"a");
    write(&locked, b"locked");
    write(&c, b"c");

    let (calls, fake) = FakeTrasher::new(vec![locked.clone()]);
    let queue = JobQueue::new(noop_repaint());
    let sources = vec![a.clone(), locked.clone(), c.clone()];
    let id = queue.submit(delete_job(sources, Box::new(fake)));

    let outcome = wait_finished(&queue, id, Duration::from_secs(5));

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.completed,
        vec![a.clone(), c.clone()],
        "the two non-failing items must still be trashed"
    );
    assert_eq!(outcome.errors.len(), 1);
    let (err_path, err_message) = &outcome.errors[0];
    assert_eq!(err_path, &locked);
    assert!(err_message.contains("locked.txt"));
    assert_eq!(
        *calls.lock().unwrap_or_else(|p| p.into_inner()),
        vec![a, locked, c],
        "every item, including the one that fails, is still attempted"
    );
}

// ---- Cancel: cancelling between items stops remaining items -------------

#[test]
fn cancelling_between_items_stops_remaining_items_from_being_trashed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    let b = base.join("b.txt");
    let c = base.join("c.txt");
    write(&a, b"a");
    write(&b, b"b");
    write(&c, b"c");

    let (calls, gate_tx, fake) = FakeTrasher::with_gate(a.clone());
    let queue = JobQueue::new(noop_repaint());
    let sources = vec![a.clone(), b.clone(), c.clone()];
    let id = queue.submit(delete_job(sources, Box::new(fake)));

    // Wait until the job has recorded the call for `a` (and is now paused
    // inside `trash()`, blocked on the gate) before cancelling.
    let start = Instant::now();
    loop {
        if calls.lock().unwrap_or_else(|p| p.into_inner()).contains(&a) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for the first item to be recorded"
        );
        thread::sleep(Duration::from_millis(5));
    }

    queue.cancel(id);
    let _ = gate_tx.send(());

    let outcome = wait_finished(&queue, id, Duration::from_secs(5));
    assert!(outcome.cancelled);

    assert_eq!(
        *calls.lock().unwrap_or_else(|p| p.into_inner()),
        vec![a.clone()],
        "only the first item (already in flight when cancel() was called) should have been \
         passed to trash(); b and c must never be attempted"
    );
    assert_eq!(outcome.completed, vec![a]);
}

/// A lighter-weight companion to the mid-job test above: cancelling right
/// after `Started` (before the job necessarily reaches its first item)
/// confirms the `is_cancelled()` check at the very top of the loop also
/// works, not just the one between items.
#[test]
fn cancelling_immediately_prevents_later_items_from_being_trashed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    let b = base.join("b.txt");
    write(&a, b"a");
    write(&b, b"b");

    let (calls, gate_tx, fake) = FakeTrasher::with_gate(a.clone());
    let queue = JobQueue::new(noop_repaint());
    let sources = vec![a.clone(), b.clone()];
    let id = queue.submit(delete_job(sources, Box::new(fake)));

    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Started(sid) if *sid == id),
        Duration::from_secs(5),
    );
    queue.cancel(id);
    // Release the gate in case `trash()` for `a` was already called and is
    // blocked on it - otherwise this test could hang instead of failing.
    let _ = gate_tx.send(());

    let outcome = wait_finished(&queue, id, Duration::from_secs(5));
    assert!(outcome.cancelled);
    let recorded = calls.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(
        recorded.len() <= 1,
        "cancelling this early must never let more than the item already in flight through: \
         {recorded:?}"
    );
    assert!(
        !recorded.contains(&b),
        "b must never be attempted once cancel() has been called"
    );
}

// ---- SystemTrash is never referenced in this file ------------------------
//
// (Documented, not separately asserted: `commander::ops::delete::SystemTrash`
// is never imported or constructed anywhere in this file - every test above
// uses `FakeTrasher`, which never touches the file system or the real
// Recycle Bin.)

// ---- Sanity: delete_job composes normally with the rest of JobQueue -----

#[test]
fn multiple_delete_jobs_still_run_fifo() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    let b = base.join("b.txt");
    write(&a, b"a");
    write(&b, b"b");

    let (calls, fake_a) = FakeTrasher::new(Vec::new());
    let queue = JobQueue::new(noop_repaint());
    let id1 = queue.submit(delete_job(vec![a.clone()], Box::new(fake_a)));
    let outcome1 = wait_finished(&queue, id1, Duration::from_secs(5));
    assert!(outcome1.errors.is_empty());

    let (calls2, fake_b) = FakeTrasher::new(Vec::new());
    let id2 = queue.submit(delete_job(vec![b.clone()], Box::new(fake_b)));
    let outcome2 = wait_finished(&queue, id2, Duration::from_secs(5));
    assert!(outcome2.errors.is_empty());

    assert_eq!(*calls.lock().unwrap_or_else(|p| p.into_inner()), vec![a]);
    assert_eq!(*calls2.lock().unwrap_or_else(|p| p.into_inner()), vec![b]);
}
