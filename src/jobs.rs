//! `JobQueue`: the single background worker that runs copy/move/delete jobs
//! (F3.5/F3.6/F3.8/F3.9/F3.12), so the UI thread never blocks on recursive
//! file-system work (DESIGN.md section 5 "Rules the modules must share" -
//! "Threading").
//!
//! # Design choice: a generic job runner (Option A), not `OpKind` yet
//!
//! DESIGN.md's `jobs.rs` sketch has `JobQueue::new` take a `Box<dyn Trasher>`
//! and `JobQueue::submit` take `OpKind`/`Destination`. None of `Trasher`
//! (`ops/delete.rs`, T19), `OpKind` or `Destination` (`ops/mod.rs`, T13)
//! exist yet, and this task's own description asks for "unit tests with a
//! dummy job" - so this module is built around a generic, boxed job closure
//! instead of those not-yet-existing types:
//!
//! ```ignore
//! pub type JobRun = Box<dyn FnOnce(&JobContext) -> JobOutcome + Send + 'static>;
//! pub fn submit(&self, run: JobRun) -> JobId;
//! ```
//!
//! `JobQueue::new` therefore only takes the `repaint` callback for now (no
//! `Trasher`). **T13/T14/T17 extended this**: once `OpKind` and
//! `Destination` existed, a thin wrapper (`ops::copy::copy_job`,
//! `ops::mv::move_job`) sat on top of the mechanics built here, building a
//! `JobRun` closure that already carries its own `sources`/`Destination`
//! rather than reading them from `JobQueue` itself.
//!
//! **T19 (`ops::delete`) deliberately did *not* extend `JobQueue::new` with
//! the `Box<dyn Trasher>` parameter this comment used to predict.** Instead,
//! `ops::delete::delete_job(sources, trasher: Box<dyn Trasher>) -> JobRun`
//! follows the exact same shape as `copy_job`/`move_job`: the trasher is a
//! parameter of the `*_job` builder, closed over by the returned `JobRun`,
//! not threaded through the queue itself. See `ops::delete`'s own module doc
//! for the full reasoning (in short: `JobQueue` stays fully generic with no
//! `OpKind`/`Trasher` awareness at all, matching how `sources`/`Destination`
//! already work for copy/move; and `Box`, not `Arc`, because `Trasher` is
//! only `Send`, not `Sync`, and ownership is all a single job ever needs).
//!
//! # Threads and channels
//! - One worker thread runs for the lifetime of the `JobQueue`, pulling jobs
//!   off a FIFO queue (`Mutex<VecDeque<QueuedJob>>` + `Condvar`) one at a
//!   time (F3.12/Q11: jobs never run concurrently).
//! - Progress/conflict/lifecycle events flow back to the caller (the UI
//!   thread) through an `mpsc` channel; [`JobQueue::poll`] drains it
//!   non-blockingly, and the worker calls the `repaint` callback after every
//!   send so an otherwise-idle `egui` context wakes up promptly (T7's
//!   `ctx.request_repaint()` pattern).
//! - [`JobContext::ask_conflict`] blocks *only the worker thread* on a
//!   per-job reply channel; [`JobQueue::answer_conflict`] (called from the
//!   UI thread) sends the reply. The UI thread never blocks.
//! - [`JobQueue::cancel`] removes a still-queued job outright (it never
//!   starts running at all) or, for the running job, flips an `AtomicBool`
//!   that the job's own code must observe via [`JobContext::is_cancelled`]
//!   (mirrors the "Chunked copy" rule: "Check `is_cancelled()` between
//!   chunks").

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::teardown;

/// Identifies one submitted job. Returned by [`JobQueue::submit`] and used
/// to target [`JobQueue::cancel`] / [`JobQueue::answer_conflict`], and to
/// match a [`JobEvent`] to the job it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(u64);

/// The user's answer to a destination-already-exists prompt (F3.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Overwrite,
    Skip,
    OverwriteAll,
    SkipAll,
    Cancel,
}

/// A progress snapshot for the operations strip (F3.6): the file currently
/// being processed, how many files/bytes are done out of the total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub current: PathBuf,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Something the worker thread reports back to whoever is polling the
/// queue (the UI thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEvent {
    Started(JobId),
    Progress(JobId, Progress),
    Conflict(JobId, PathBuf),
    Finished(JobId, JobOutcome),
}

/// The result of a finished job (F3.10/F5.4): whether it was cancelled
/// (F3.9), any per-item errors collected along the way, and which sources
/// were fully processed (used by `AppState::on_job_events`, T15, to clear
/// marks per F1.16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobOutcome {
    pub cancelled: bool,
    pub errors: Vec<(PathBuf, String)>,
    pub completed: Vec<PathBuf>,
}

/// Progress events are throttled to at most this often (DESIGN.md's
/// "Threading" rule: "at most about 20 per second").
const PROGRESS_THROTTLE: Duration = Duration::from_millis(50);

/// Given to a running job by the worker thread so it can report progress,
/// ask about conflicts, and check for cancellation, without knowing
/// anything about threads or channels itself.
pub struct JobContext {
    id: JobId,
    cancel: Arc<AtomicBool>,
    events_tx: Sender<JobEvent>,
    repaint: Arc<Mutex<Box<dyn Fn() + Send>>>,
    conflict_rx: Receiver<ConflictChoice>,
    last_progress: std::cell::Cell<Option<Instant>>,
}

impl JobContext {
    /// Whether [`JobQueue::cancel`] has been called for this job. Job
    /// executors (T14/T17/T19) must check this between chunks/items and
    /// stop promptly when it becomes true.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Reports a progress snapshot (F3.6), throttled to at most roughly
    /// 20/sec: calls faster than that are silently dropped, so a job can
    /// call this as often as it likes (e.g. after every chunk) without
    /// flooding the event channel.
    pub fn progress(&self, p: Progress) {
        let now = Instant::now();
        let due = match self.last_progress.get() {
            None => true,
            Some(last) => now.duration_since(last) >= PROGRESS_THROTTLE,
        };
        if !due {
            return;
        }
        self.last_progress.set(Some(now));
        self.send_event(JobEvent::Progress(self.id, p));
    }

    /// F3.8: reports that `dest` already exists and blocks *this worker
    /// thread only* until [`JobQueue::answer_conflict`] is called for this
    /// job's id from the UI thread. Any answer already buffered on the
    /// reply channel from *before* this call (a stale/duplicate
    /// `answer_conflict`, or a leftover from a conflict this job already
    /// resolved) is discarded first, so only a genuinely fresh answer sent
    /// after this call can be returned here - this is what makes
    /// [`JobQueue::answer_conflict`]'s "no-op if not currently waiting"
    /// claim actually true. If the queue is torn down while this is
    /// waiting (the reply channel's sender is dropped), this returns
    /// `ConflictChoice::Cancel` rather than blocking forever.
    ///
    /// The drain above can discard a `Cancel` sent by [`JobQueue::cancel`]
    /// (it looks just like any other stale answer). That's fine only
    /// because `cancel()` sets [`JobContext::is_cancelled`]'s flag (with
    /// `SeqCst`) *before* sending that message: checking the flag here,
    /// right after draining and before sending a new `Conflict` event or
    /// blocking, means a cancel that raced with (or preceded) this call is
    /// never missed - either the drain didn't reach it yet and `recv()`
    /// below still gets it normally, or it did discard it and the flag is
    /// already visibly set by the time this check runs.
    pub fn ask_conflict(&self, dest: &Path) -> ConflictChoice {
        while self.conflict_rx.try_recv().is_ok() {}
        if self.is_cancelled() {
            return ConflictChoice::Cancel;
        }
        self.send_event(JobEvent::Conflict(self.id, dest.to_path_buf()));
        self.conflict_rx.recv().unwrap_or(ConflictChoice::Cancel)
    }

    fn send_event(&self, event: JobEvent) {
        // The receiving end (`JobQueue::events_rx`) only goes away when the
        // whole `JobQueue` is dropped, at which point nobody cares about
        // events from the job that's still finishing up during shutdown.
        let _ = self.events_tx.send(event);
        call_repaint(&self.repaint);
    }
}

/// A job's body: runs on the worker thread with a [`JobContext`] and
/// produces a [`JobOutcome`] when done. See the module doc for why this,
/// rather than DESIGN's `OpKind`-based `submit`, is what T12 builds.
pub type JobRun = Box<dyn FnOnce(&JobContext) -> JobOutcome + Send + 'static>;

struct QueuedJob {
    id: JobId,
    run: JobRun,
    cancel: Arc<AtomicBool>,
    conflict_rx: Receiver<ConflictChoice>,
}

/// State shared between the `JobQueue` handle (used from the UI thread) and
/// the worker thread.
struct Inner {
    queue: Mutex<VecDeque<QueuedJob>>,
    not_empty_or_shutdown: Condvar,
    shutdown: AtomicBool,
    cancel_flags: Mutex<HashMap<JobId, Arc<AtomicBool>>>,
    conflict_senders: Mutex<HashMap<JobId, Sender<ConflictChoice>>>,
}

/// Recovers a `Mutex`'s guard even if a previous holder panicked while
/// holding it. The maps/queue guarded here hold plain data (no invariants
/// that a panic mid-update could leave broken in a way that matters), so
/// recovering and carrying on is preferable to poisoning the whole queue -
/// this is the "documented justified exception" to CLAUDE.md's
/// no-`unwrap`-on-fallible-paths rule for lock results.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn call_repaint(repaint: &Mutex<Box<dyn Fn() + Send>>) {
    (lock(repaint))();
}

/// One worker thread, FIFO job queue, and the event channel job progress
/// flows back through (F3.5/F3.6/F3.8/F3.9/F3.12).
pub struct JobQueue {
    inner: Arc<Inner>,
    events_rx: Receiver<JobEvent>,
    next_id: AtomicU64,
    worker: Option<JoinHandle<()>>,
    /// How long [`Drop`] waits for the worker thread before detaching it
    /// instead of joining it (F51.9; Q321). `TEARDOWN_BUDGET` outside tests;
    /// lowered by [`JobQueue::new_with_drop_budget`] so the regression tests
    /// for a stuck job don't have to wait 2 real seconds.
    drop_budget: Duration,
}

impl JobQueue {
    /// Starts the worker thread. `repaint` is called (from the worker
    /// thread) every time an event is sent, so an idle `egui::Context` wakes
    /// up and the UI's next frame picks the event up via [`JobQueue::poll`]
    /// (DESIGN.md's "Threading" rule).
    ///
    /// Note: DESIGN.md also has this take a `Box<dyn Trasher>`; that's added
    /// once T19 introduces `ops::delete::Trasher` (see the module doc).
    pub fn new(repaint: Box<dyn Fn() + Send>) -> Self {
        Self::new_with_budget(repaint, teardown::TEARDOWN_BUDGET)
    }

    /// As [`JobQueue::new`], but with a `drop_budget` other than
    /// [`teardown::TEARDOWN_BUDGET`] - only tests need a shorter one, so a
    /// test blocking a job on purpose doesn't also have to wait out the real
    /// 2 s budget before `Drop` gives up on it.
    #[cfg(test)]
    fn new_with_drop_budget(repaint: Box<dyn Fn() + Send>, budget: Duration) -> Self {
        Self::new_with_budget(repaint, budget)
    }

    fn new_with_budget(repaint: Box<dyn Fn() + Send>, drop_budget: Duration) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::new(VecDeque::new()),
            not_empty_or_shutdown: Condvar::new(),
            shutdown: AtomicBool::new(false),
            cancel_flags: Mutex::new(HashMap::new()),
            conflict_senders: Mutex::new(HashMap::new()),
        });
        let (events_tx, events_rx) = mpsc::channel();
        let repaint = Arc::new(Mutex::new(repaint));

        let worker_inner = inner.clone();
        let worker = thread::spawn(move || worker_loop(worker_inner, events_tx, repaint));

        JobQueue {
            inner,
            events_rx,
            next_id: AtomicU64::new(0),
            worker: Some(worker),
            drop_budget,
        }
    }

    /// Queues `run` to execute on the worker thread once every
    /// earlier-submitted job has finished (F3.12: FIFO, one at a time).
    ///
    /// This is the generic entry point T13/T16/T18/T20 will build the
    /// `OpKind`-based `submit` on top of (see the module doc).
    pub fn submit(&self, run: JobRun) -> JobId {
        let id = JobId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let cancel = Arc::new(AtomicBool::new(false));
        let (conflict_tx, conflict_rx) = mpsc::channel();

        lock(&self.inner.cancel_flags).insert(id, cancel.clone());
        lock(&self.inner.conflict_senders).insert(id, conflict_tx);

        let job = QueuedJob {
            id,
            run,
            cancel,
            conflict_rx,
        };
        lock(&self.inner.queue).push_back(job);
        self.inner.not_empty_or_shutdown.notify_one();
        id
    }

    /// Cancels job `id`. If it hasn't started yet, it's removed from the
    /// queue and never runs at all (and its now-useless bookkeeping in
    /// `cancel_flags`/`conflict_senders` is removed right away, rather than
    /// waiting for a `run_job` that will never happen) - since it never
    /// runs, no `Started`/`Finished` event is ever sent for it, so this
    /// returns `true` to let the caller (`AppState::cancel_job`) know it
    /// must clean up its own bookkeeping for `id` itself (F3.12's queued
    /// list). If it's the currently running job, its
    /// [`JobContext::is_cancelled`] flag flips to `true`, which the job's
    /// own code must observe to actually stop (F3.9); if that job is
    /// currently blocked in [`JobContext::ask_conflict`] instead of polling
    /// `is_cancelled`, it's also woken immediately with
    /// `ConflictChoice::Cancel` so "Cancel at a conflict prompt" (F3.9)
    /// works - a normal `Finished` event still follows, so this returns
    /// `false`. Cancelling a job that has already finished (or an unknown
    /// id) does nothing and also returns `false`.
    pub fn cancel(&self, id: JobId) -> bool {
        let removed_from_queue = {
            let mut queue = lock(&self.inner.queue);
            let before = queue.len();
            queue.retain(|job| job.id != id);
            before != queue.len()
        };

        if removed_from_queue {
            lock(&self.inner.cancel_flags).remove(&id);
            lock(&self.inner.conflict_senders).remove(&id);
            return true;
        }

        if let Some(flag) = lock(&self.inner.cancel_flags).get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
        // Wake a job blocked in `ask_conflict` for this id, if any; a
        // harmless no-op otherwise (unknown/finished id, or a job that
        // isn't currently waiting - `ask_conflict` discards stale answers
        // like this one before it next blocks, per its doc comment).
        if let Some(tx) = lock(&self.inner.conflict_senders).get(&id) {
            let _ = tx.send(ConflictChoice::Cancel);
        }
        false
    }

    /// Delivers `choice` to a job blocked in [`JobContext::ask_conflict`]
    /// for `id`. A no-op if that job isn't currently waiting on a conflict
    /// (unknown id, already finished): an answer sent before the job has
    /// reached `ask_conflict`, or a stale duplicate left over after it
    /// already got a reply, is buffered but then discarded by
    /// `ask_conflict` itself the next time (or first time) it blocks,
    /// rather than being silently applied to a later conflict.
    pub fn answer_conflict(&self, id: JobId, choice: ConflictChoice) {
        if let Some(tx) = lock(&self.inner.conflict_senders).get(&id) {
            let _ = tx.send(choice);
        }
    }

    /// Non-blocking drain of every [`JobEvent`] sent since the last call.
    /// Called once per UI frame (T15).
    pub fn poll(&self) -> Vec<JobEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events_rx.try_recv() {
            events.push(event);
        }
        events
    }
}

impl Drop for JobQueue {
    /// Signals the worker to stop and joins it, so a `JobQueue` never leaks
    /// its thread and never hangs the app on close, even mid-job or mid
    /// conflict-prompt:
    /// - `shutdown` is set *while holding the queue's mutex* (the same one
    ///   the worker's wait loop checks `shutdown` under before calling
    ///   `Condvar::wait`), which closes the lost-wakeup race window where
    ///   the worker could check `shutdown == false` and then go to sleep
    ///   just after this store+notify would otherwise have happened.
    /// - The still-queued jobs are dropped outright so nothing new starts.
    /// - Every running/queued job's cancel flag is force-set, so a job that
    ///   is (or was about to start) polling [`JobContext::is_cancelled`]
    ///   observes it and returns promptly.
    /// - Every conflict-reply `Sender` is dropped, so a worker currently
    ///   blocked in [`JobContext::ask_conflict`]'s `recv()` gets a
    ///   channel-closed error and falls back to `ConflictChoice::Cancel`
    ///   (as that method's doc already promises) instead of blocking
    ///   forever with nobody left to call `answer_conflict`.
    ///
    /// The one thing this still can't fully help is a job whose own body
    /// ignores both of those signals entirely (e.g. blocked in some
    /// unrelated, uncancellable blocking I/O): `drop` no longer waits for it
    /// forever (F51.9, the T263 follow-up fix) - [`teardown::join_within`]
    /// detaches it after `drop_budget` instead, so the `JobQueue` itself is
    /// always dropped promptly either way.
    fn drop(&mut self) {
        {
            let mut guard = lock(&self.inner.queue);
            self.inner.shutdown.store(true, Ordering::SeqCst);
            guard.clear();
        }
        self.inner.not_empty_or_shutdown.notify_all();

        for flag in lock(&self.inner.cancel_flags).values() {
            flag.store(true, Ordering::SeqCst);
        }
        lock(&self.inner.conflict_senders).clear();

        if let Some(handle) = self.worker.take() {
            let _ = teardown::join_within(handle, self.drop_budget);
        }
    }
}

fn worker_loop(
    inner: Arc<Inner>,
    events_tx: Sender<JobEvent>,
    repaint: Arc<Mutex<Box<dyn Fn() + Send>>>,
) {
    loop {
        let job = {
            let mut guard = lock(&inner.queue);
            loop {
                if let Some(job) = guard.pop_front() {
                    break job;
                }
                if inner.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                guard = inner
                    .not_empty_or_shutdown
                    .wait(guard)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        run_job(&inner, &events_tx, &repaint, job);
    }
}

fn run_job(
    inner: &Arc<Inner>,
    events_tx: &Sender<JobEvent>,
    repaint: &Arc<Mutex<Box<dyn Fn() + Send>>>,
    job: QueuedJob,
) {
    let QueuedJob {
        id,
        run,
        cancel,
        conflict_rx,
    } = job;

    let _ = events_tx.send(JobEvent::Started(id));
    call_repaint(repaint);

    let ctx = JobContext {
        id,
        cancel,
        events_tx: events_tx.clone(),
        repaint: repaint.clone(),
        conflict_rx,
        last_progress: std::cell::Cell::new(None),
    };
    // A panic inside `run` (a bug in a job executor) must not take the
    // worker thread down with it - that would silently stop *every*
    // subsequent queued job from ever running, with no Finished event for
    // the job that panicked and no diagnostic beyond the panic message.
    // Catch it, synthesize an error outcome, and keep the worker going.
    let outcome = match panic::catch_unwind(AssertUnwindSafe(|| run(&ctx))) {
        Ok(outcome) => outcome,
        Err(_) => JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::new(), "internal error: job panicked".to_string())],
            completed: Vec::new(),
        },
    };

    let _ = events_tx.send(JobEvent::Finished(id, outcome));
    call_repaint(repaint);

    // The job is done; forget its per-job bookkeeping so the maps don't
    // grow without bound over the app's lifetime.
    lock(&inner.cancel_flags).remove(&id);
    lock(&inner.conflict_senders).remove(&id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::channel;

    fn empty_outcome() -> JobOutcome {
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }
    }

    fn noop_repaint() -> Box<dyn Fn() + Send> {
        Box::new(|| {})
    }

    /// Polls `queue` until `pred` matches one of the accumulated events, or
    /// `timeout` elapses (in which case the test fails with a clear
    /// message rather than hanging forever).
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

    #[test]
    fn dummy_job_runs_to_completion() {
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|_ctx| JobOutcome {
            cancelled: false,
            errors: vec![("bad.txt".into(), "boom".to_string())],
            completed: vec![PathBuf::from("a.txt")],
        }));

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(!outcome.cancelled);
        assert_eq!(outcome.completed, vec![PathBuf::from("a.txt")]);
        assert_eq!(
            outcome.errors,
            vec![(PathBuf::from("bad.txt"), "boom".to_string())]
        );
    }

    #[test]
    fn jobs_run_fifo_one_at_a_time() {
        let queue = JobQueue::new(noop_repaint());
        let order = Arc::new(Mutex::new(Vec::new()));
        let concurrent = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));

        let mut ids = Vec::new();
        for n in 0..3u32 {
            let order = order.clone();
            let concurrent = concurrent.clone();
            let max_concurrent = max_concurrent.clone();
            let id = queue.submit(Box::new(move |_ctx| {
                let now_running = concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                max_concurrent.fetch_max(now_running, Ordering::SeqCst);
                order.lock().unwrap_or_else(|p| p.into_inner()).push(n);
                thread::sleep(Duration::from_millis(20));
                concurrent.fetch_sub(1, Ordering::SeqCst);
                empty_outcome()
            }));
            ids.push(id);
        }

        for id in ids {
            wait_finished(&queue, id, Duration::from_secs(5));
        }

        assert_eq!(
            *order.lock().unwrap_or_else(|p| p.into_inner()),
            vec![0, 1, 2]
        );
        assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancelling_the_running_job_stops_it_early() {
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| loop {
            if ctx.is_cancelled() {
                return JobOutcome {
                    cancelled: true,
                    errors: Vec::new(),
                    completed: Vec::new(),
                };
            }
            thread::sleep(Duration::from_millis(5));
        }));

        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Started(sid) if *sid == id),
            Duration::from_secs(5),
        );
        queue.cancel(id);

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.cancelled);
    }

    #[test]
    fn cancelling_a_queued_job_removes_it_before_it_runs() {
        let queue = JobQueue::new(noop_repaint());

        // Job A blocks on a gate the test controls, so job B is guaranteed
        // to still be queued (not running) while we cancel it.
        let (gate_tx, gate_rx) = channel::<()>();
        let id_a = queue.submit(Box::new(move |_ctx| {
            let _ = gate_rx.recv();
            empty_outcome()
        }));

        let ran = Arc::new(AtomicBool::new(false));
        let ran_in_job = ran.clone();
        let id_b = queue.submit(Box::new(move |_ctx| {
            ran_in_job.store(true, Ordering::SeqCst);
            empty_outcome()
        }));

        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Started(sid) if *sid == id_a),
            Duration::from_secs(5),
        );
        queue.cancel(id_b);
        let _ = gate_tx.send(());

        // Cancelling a queued job must also drop its now-useless bookkeeping
        // right away, not just remove it from the run queue (it will never
        // reach `run_job`'s own cleanup, since it never runs).
        assert!(
            !lock(&queue.inner.cancel_flags).contains_key(&id_b),
            "cancelled queued job's cancel flag was not removed"
        );
        assert!(
            !lock(&queue.inner.conflict_senders).contains_key(&id_b),
            "cancelled queued job's conflict sender was not removed"
        );

        wait_finished(&queue, id_a, Duration::from_secs(5));
        // Give the worker a moment to have picked B up if cancel() hadn't
        // removed it, then confirm it never ran and never even started.
        thread::sleep(Duration::from_millis(50));
        let events = queue.poll();
        assert!(!ran.load(Ordering::SeqCst), "cancelled queued job ran");
        assert!(
            !events.iter().any(
                |e| matches!(e, JobEvent::Started(sid) | JobEvent::Finished(sid, _) if *sid == id_b)
            ),
            "cancelled queued job produced Started/Finished events: {events:?}"
        );
    }

    #[test]
    fn conflict_round_trip() {
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| {
            let choice = ctx.ask_conflict(Path::new(r"C:\dest\file.txt"));
            JobOutcome {
                cancelled: false,
                errors: Vec::new(),
                completed: if choice == ConflictChoice::Overwrite {
                    vec![PathBuf::from(r"C:\dest\file.txt")]
                } else {
                    Vec::new()
                },
            }
        }));

        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id),
            Duration::from_secs(5),
        );
        let conflict_path = events.into_iter().find_map(|e| match e {
            JobEvent::Conflict(cid, path) if cid == id => Some(path),
            _ => None,
        });
        assert_eq!(conflict_path, Some(PathBuf::from(r"C:\dest\file.txt")));

        queue.answer_conflict(id, ConflictChoice::Overwrite);

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert_eq!(outcome.completed, vec![PathBuf::from(r"C:\dest\file.txt")]);
    }

    #[test]
    fn cancel_wakes_a_job_blocked_in_ask_conflict() {
        // F3.9: "Cancel" must also work while a job is sitting at a
        // conflict prompt, not just while it's actively looping and
        // checking `is_cancelled()`.
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| {
            let choice = ctx.ask_conflict(Path::new(r"C:\dest\file.txt"));
            JobOutcome {
                cancelled: choice == ConflictChoice::Cancel,
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }));

        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id),
            Duration::from_secs(5),
        );
        queue.cancel(id);

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(
            outcome.cancelled,
            "cancel() while blocked in ask_conflict should deliver Cancel"
        );
    }

    #[test]
    fn cancel_before_ask_conflict_still_stops_the_job() {
        // Regression test: cancel() sends ConflictChoice::Cancel on the
        // reply channel, but ask_conflict's stale-answer drain runs before
        // its is_cancelled() check - if cancel() lands *before* the job
        // calls ask_conflict, the drain would otherwise silently discard
        // that Cancel as if it were just a stale answer, leaving the job
        // blocking on a brand-new Conflict prompt forever instead of
        // stopping. Use a gate to guarantee cancel() happens before (or
        // during) the job's call to ask_conflict.
        let queue = JobQueue::new(noop_repaint());
        let (gate_tx, gate_rx) = channel::<()>();
        let id = queue.submit(Box::new(move |ctx| {
            // Don't call ask_conflict until the test releases the gate,
            // which it only does after calling cancel(id).
            let _ = gate_rx.recv();
            let choice = ctx.ask_conflict(Path::new(r"C:\dest\file.txt"));
            JobOutcome {
                cancelled: choice == ConflictChoice::Cancel,
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }));

        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Started(sid) if *sid == id),
            Duration::from_secs(5),
        );
        queue.cancel(id);
        let _ = gate_tx.send(());

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(
            outcome.cancelled,
            "cancel() sent before ask_conflict was called should still stop the job, \
             not leave it blocked on a fresh Conflict prompt"
        );
    }

    #[test]
    fn stale_conflict_answer_is_not_applied_to_a_later_ask_conflict() {
        // A `answer_conflict` sent before the job has even called
        // `ask_conflict` (a stale/early answer) must not be silently
        // handed back the moment the job actually does ask - it must
        // still block for a *fresh* answer.
        let queue = JobQueue::new(noop_repaint());
        let (start_tx, start_rx) = channel::<()>();
        let id = queue.submit(Box::new(move |ctx| {
            // Don't call ask_conflict until the test tells us to, so the
            // stale answer is guaranteed to already be buffered first.
            let _ = start_rx.recv();
            let choice = ctx.ask_conflict(Path::new(r"C:\dest\file.txt"));
            JobOutcome {
                cancelled: false,
                errors: Vec::new(),
                completed: if choice == ConflictChoice::Overwrite {
                    vec![PathBuf::from(r"C:\dest\file.txt")]
                } else {
                    Vec::new()
                },
            }
        }));

        // Send a stale answer before the job has ever asked anything.
        queue.answer_conflict(id, ConflictChoice::Overwrite);
        let _ = start_tx.send(());

        // Wait for the job to actually reach ask_conflict (rather than a
        // fixed sleep, which could let the drain race past a fresh answer
        // sent too early on a loaded machine) and confirm it hasn't
        // finished yet using the stale buffered answer.
        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id),
            Duration::from_secs(5),
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, JobEvent::Finished(fid, _) if *fid == id)),
            "job finished using a stale pre-buffered conflict answer instead of blocking"
        );

        // A fresh answer now unblocks it and is the one actually applied.
        queue.answer_conflict(id, ConflictChoice::Skip);
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.completed.is_empty(), "Skip should not overwrite");
    }

    #[test]
    fn two_conflicts_in_a_row_each_get_a_fresh_answer() {
        // F3.8: a job that hits two separate conflicts (e.g. two existing
        // destination files in the same copy) must have each `ask_conflict`
        // call block for, and receive, its *own* answer - not the first
        // answer leaking into (or being reused by) the second prompt.
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| {
            let first = ctx.ask_conflict(Path::new(r"C:\dest\a.txt"));
            let second = ctx.ask_conflict(Path::new(r"C:\dest\b.txt"));
            JobOutcome {
                cancelled: false,
                errors: Vec::new(),
                completed: vec![
                    PathBuf::from(format!("a:{first:?}")),
                    PathBuf::from(format!("b:{second:?}")),
                ],
            }
        }));

        // Wait for the first conflict (a.txt) and confirm the job hasn't
        // raced ahead to finish already.
        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, p) if *cid == id && p == Path::new(r"C:\dest\a.txt")),
            Duration::from_secs(5),
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, JobEvent::Finished(fid, _) if *fid == id)),
            "job finished before the first conflict was even answered"
        );
        queue.answer_conflict(id, ConflictChoice::Overwrite);

        // Wait for the *second* conflict (b.txt) - a fresh prompt for a
        // different path - and confirm the job is still waiting, i.e. the
        // first answer did not also resolve this second `ask_conflict`.
        let events2 = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, p) if *cid == id && p == Path::new(r"C:\dest\b.txt")),
            Duration::from_secs(5),
        );
        assert!(
            !events2
                .iter()
                .any(|e| matches!(e, JobEvent::Finished(fid, _) if *fid == id)),
            "second ask_conflict resolved without a fresh answer (first answer leaked into it)"
        );
        // Give the worker a moment to prove it's genuinely still blocked
        // rather than about to finish on its own.
        thread::sleep(Duration::from_millis(50));
        assert!(
            !queue
                .poll()
                .iter()
                .any(|e| matches!(e, JobEvent::Finished(fid, _) if *fid == id)),
            "job finished without the second conflict ever being answered"
        );

        queue.answer_conflict(id, ConflictChoice::Skip);

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert_eq!(
            outcome.completed,
            vec![PathBuf::from("a:Overwrite"), PathBuf::from("b:Skip")],
            "each ask_conflict call must resolve to its own distinct answer, in order"
        );
    }

    #[test]
    fn progress_event_carries_the_reported_fields() {
        // F3.6: the strip needs every field of `Progress` (current file,
        // files done/total, bytes done/total) as the job reported them, not
        // just proof that *some* Progress event arrived.
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| {
            ctx.progress(Progress {
                current: PathBuf::from("first.txt"),
                files_done: 1,
                files_total: 3,
                bytes_done: 100,
                bytes_total: 1000,
            });
            // Space the second call out past the throttle window so it is
            // guaranteed to also go through (rather than being dropped as
            // "too soon after the last one").
            thread::sleep(PROGRESS_THROTTLE + Duration::from_millis(20));
            ctx.progress(Progress {
                current: PathBuf::from("second.txt"),
                files_done: 2,
                files_total: 3,
                bytes_done: 500,
                bytes_total: 1000,
            });
            empty_outcome()
        }));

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

        assert_eq!(
            progress.len(),
            2,
            "both calls, spaced past the throttle window, should each produce an event: {progress:?}"
        );
        assert_eq!(
            progress[0],
            &Progress {
                current: PathBuf::from("first.txt"),
                files_done: 1,
                files_total: 3,
                bytes_done: 100,
                bytes_total: 1000,
            }
        );
        assert_eq!(
            progress[1],
            &Progress {
                current: PathBuf::from("second.txt"),
                files_done: 2,
                files_total: 3,
                bytes_done: 500,
                bytes_total: 1000,
            }
        );
    }

    #[test]
    fn poll_does_not_block_when_there_is_nothing_new() {
        // `poll` is documented (and relied on by the UI's per-frame loop) as
        // a non-blocking drain: it must return right away - empty - when the
        // job is still running/alive but hasn't produced anything new,
        // rather than waiting for the next event.
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| {
            while !ctx.is_cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            JobOutcome {
                cancelled: true,
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }));

        // Drain up through Started; the job then goes quiet (no more events)
        // while it loops on is_cancelled().
        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Started(sid) if *sid == id),
            Duration::from_secs(5),
        );

        let start = Instant::now();
        let events = queue.poll();
        let elapsed = start.elapsed();

        assert!(
            events.is_empty(),
            "no new events were sent; poll() should return empty, got {events:?}"
        );
        assert!(
            elapsed < Duration::from_millis(200),
            "poll() took {elapsed:?} - it must return immediately instead of blocking"
        );

        queue.cancel(id);
        wait_finished(&queue, id, Duration::from_secs(5));
    }

    #[test]
    fn panicking_job_still_finishes_and_queue_keeps_working() {
        let queue = JobQueue::new(noop_repaint());

        let panicking_id = queue.submit(Box::new(|_ctx| {
            panic!("boom: simulated bug in a job executor");
        }));

        let outcome = wait_finished(&queue, panicking_id, Duration::from_secs(5));
        assert!(!outcome.cancelled);
        assert_eq!(
            outcome.errors.len(),
            1,
            "a panicking job should still produce a Finished event with an error"
        );

        // The worker thread must have survived the panic and still be
        // processing the queue.
        let next_id = queue.submit(Box::new(|_ctx| JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: vec![PathBuf::from("after-panic.txt")],
        }));
        let next_outcome = wait_finished(&queue, next_id, Duration::from_secs(5));
        assert!(next_outcome.errors.is_empty());
        assert_eq!(
            next_outcome.completed,
            vec![PathBuf::from("after-panic.txt")]
        );
    }

    #[test]
    fn progress_is_throttled() {
        // A wall-clock-timing assumption here (e.g. "the second call lands
        // within the 50ms throttle window") can flake on a loaded CI
        // machine. Instead, fire ~1000 progress() calls back-to-back with
        // no sleeps in between and confirm throttling drops the vast
        // majority of them, while the very first call always gets through.
        const CALLS: u64 = 1000;
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(|ctx| {
            for n in 0..CALLS {
                ctx.progress(Progress {
                    current: PathBuf::from(format!("file-{n}")),
                    files_done: n,
                    files_total: CALLS,
                    bytes_done: 0,
                    bytes_total: 1,
                });
            }
            empty_outcome()
        }));

        // `wait_for` accumulates every event polled along the way (not just
        // the one it's looking for), so this also captures the Progress
        // events sent before Finished.
        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
            Duration::from_secs(5),
        );
        let progress_events: Vec<&Progress> = events
            .iter()
            .filter_map(|e| match e {
                JobEvent::Progress(pid, p) if *pid == id => Some(p),
                _ => None,
            })
            .collect();

        assert!(
            !progress_events.is_empty(),
            "at least the first progress() call must always go through"
        );
        assert_eq!(
            progress_events[0].current,
            PathBuf::from("file-0"),
            "the first progress() call must always go through"
        );
        assert!(
            progress_events.len() < 100,
            "expected throttling to drop most of {CALLS} back-to-back calls, \
             but {} events arrived",
            progress_events.len()
        );
    }

    #[test]
    fn repaint_callback_is_invoked_on_events() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_in_cb = calls.clone();
        let queue = JobQueue::new(Box::new(move || {
            calls_in_cb.fetch_add(1, Ordering::SeqCst);
        }));

        let id = queue.submit(Box::new(|_ctx| empty_outcome()));
        wait_finished(&queue, id, Duration::from_secs(5));

        // At least Started + Finished each trigger a repaint.
        assert!(calls.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn drop_does_not_hang() {
        let (done_tx, done_rx) = channel();
        thread::spawn(move || {
            let queue = JobQueue::new(noop_repaint());
            let id = queue.submit(Box::new(|_ctx| empty_outcome()));
            wait_finished(&queue, id, Duration::from_secs(5));
            drop(queue);
            let _ = done_tx.send(());
        });

        if done_rx.recv_timeout(Duration::from_secs(10)).is_err() {
            panic!("JobQueue did not drop/join its worker thread in time");
        }
    }

    #[test]
    fn drop_does_not_hang_when_blocked_in_ask_conflict() {
        // Regression test: dropping the queue while a job is sitting at a
        // conflict prompt, with nobody ever going to call
        // answer_conflict(), must not hang forever. Bounded by an outer
        // recv_timeout so a real regression fails fast instead of hanging
        // the whole test suite.
        let (done_tx, done_rx) = channel();
        thread::spawn(move || {
            let queue = JobQueue::new(noop_repaint());
            let id = queue.submit(Box::new(|ctx| {
                let choice = ctx.ask_conflict(Path::new(r"C:\dest\file.txt"));
                JobOutcome {
                    cancelled: choice == ConflictChoice::Cancel,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }));
            wait_for(
                &queue,
                |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id),
                Duration::from_secs(5),
            );
            drop(queue);
            let _ = done_tx.send(());
        });

        if done_rx.recv_timeout(Duration::from_secs(10)).is_err() {
            panic!("JobQueue::drop hung while a job was blocked in ask_conflict");
        }
    }

    #[test]
    fn drop_does_not_hang_when_job_polls_is_cancelled() {
        // Regression test: dropping the queue while a job is running and
        // looping on is_cancelled() (rather than blocked on the conflict
        // channel) must also not hang forever.
        let (done_tx, done_rx) = channel();
        thread::spawn(move || {
            let queue = JobQueue::new(noop_repaint());
            let id = queue.submit(Box::new(|ctx| loop {
                if ctx.is_cancelled() {
                    return JobOutcome {
                        cancelled: true,
                        errors: Vec::new(),
                        completed: Vec::new(),
                    };
                }
                thread::sleep(Duration::from_millis(5));
            }));
            wait_for(
                &queue,
                |e| matches!(e, JobEvent::Started(sid) if *sid == id),
                Duration::from_secs(5),
            );
            drop(queue);
            let _ = done_tx.send(());
        });

        if done_rx.recv_timeout(Duration::from_secs(10)).is_err() {
            panic!("JobQueue::drop hung while a job was looping on is_cancelled()");
        }
    }

    #[test]
    fn drop_detaches_a_job_that_never_checks_cancel_instead_of_hanging() {
        // F51.9 (T263 follow-up): a job stuck in some uncancellable blocking
        // call (never polling `is_cancelled()`) must not hold up `Drop`
        // forever. With a short drop budget, `Drop` must give up on it and
        // return promptly - bounded by an outer `recv_timeout` so a real
        // regression (an unbounded join) fails the test instead of hanging
        // the whole suite.
        let (done_tx, done_rx) = channel::<Duration>();
        let (gate_tx, gate_rx) = channel::<()>();
        thread::spawn(move || {
            let queue = JobQueue::new_with_drop_budget(noop_repaint(), Duration::from_millis(200));
            let id = queue.submit(Box::new(move |_ctx| {
                // Blocks on a gate forever, never looking at is_cancelled().
                let _ = gate_rx.recv();
                empty_outcome()
            }));
            wait_for(
                &queue,
                |e| matches!(e, JobEvent::Started(sid) if *sid == id),
                Duration::from_secs(5),
            );

            let start = Instant::now();
            drop(queue);
            let elapsed = start.elapsed();
            let _ = done_tx.send(elapsed);
        });

        let elapsed = done_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("JobQueue::drop hung on a job that never checks is_cancelled()");
        assert!(
            elapsed < Duration::from_millis(1200),
            "drop took {elapsed:?}, far longer than its 200 ms drop_budget"
        );

        // Let the now-detached job thread actually finish.
        let _ = gate_tx.send(());
    }

    #[test]
    fn drop_still_joins_a_job_that_promptly_honors_cancel() {
        // The flip side of the test above: a job that *does* check
        // is_cancelled() must still be properly joined (not detached) by
        // Drop, even though the join is now bounded. Right after `drop`
        // returns, the job's own "I was cancelled and am exiting" side
        // effect must already be visible.
        let exited = Arc::new(AtomicBool::new(false));
        let exited_in_job = exited.clone();

        let queue = JobQueue::new_with_drop_budget(noop_repaint(), Duration::from_millis(200));
        let id = queue.submit(Box::new(move |ctx| {
            while !ctx.is_cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            exited_in_job.store(true, Ordering::SeqCst);
            empty_outcome()
        }));
        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Started(sid) if *sid == id),
            Duration::from_secs(5),
        );

        drop(queue);

        assert!(
            exited.load(Ordering::SeqCst),
            "Drop must join (not detach) a job that honors cancel, so its own \
             exit side effect is already visible once Drop returns"
        );
    }
}
