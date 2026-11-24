//! `FindJob` (F50.2/F50.15, T256): runs [`walk::run`] on its own thread, so
//! opening the Find Files window, and starting a search in it, never blocks
//! the UI - a slow share or a huge tree only ever stalls the worker thread.
//!
//! This mirrors `compare::worker::Job`'s own shape exactly (5.27's own
//! note): one thread, an `mpsc` channel drained each frame
//! ([`FindJob::drain`]), an `AtomicBool` cancel flag set by both
//! [`FindJob::stop`] (asking the search to stop while the window keeps
//! showing its results, F50.15's `Stop`) and by [`Drop`] (closing the
//! window, F50.17) - the latter never joins the thread (Q187): a search
//! left running against a hung share is simply abandoned, its eventual
//! results dropped, exactly as `compare::worker::Job` already does.
//!
//! The one difference from `compare::worker::Job`: there is no `spawn_with`
//! test seam here. [`walk::run`] always takes a real [`FindQuery::root`] on
//! disk (there is no `FileSource`-style indirection to substitute), so every
//! test in this module below just points `FindJob::spawn` at a real
//! `tempfile::tempdir()` tree instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use std::thread::JoinHandle;

use super::walk::{self, WalkEvent};
use super::{FindEnd, FindMsg, FindQuery, FindStats, FoundItem};

/// How often the worker thread flushes a batch of [`FindMsg::Found`] items
/// and a [`FindMsg::Progress`], and calls `repaint`, at most (5.27's
/// "`FindJob`" rule) - the same cadence `compare::worker::Job`'s own
/// `REPAINT_INTERVAL` uses (Q187).
const REPAINT_INTERVAL: Duration = Duration::from_millis(50);

/// The other flush trigger (5.27): this many pending `Found` items flush at
/// once, regardless of how little time has passed.
const FLUSH_BATCH: usize = 256;

/// A search running (or finished) on its own thread (F50.2/F50.15, Q187):
/// `AppState::find`'s `FindWindow::job` holds at most one. Dropping it sets
/// `cancel`; see the module doc comment.
pub struct FindJob {
    cancel: Arc<AtomicBool>,
    rx: Receiver<FindMsg>,
    /// The test seam: lets a test join the thread (with its own timeout
    /// loop) to confirm cancelling actually stops it, rather than trusting
    /// a detached thread's behaviour from the outside - `compare::worker::
    /// Job::handle`'s own reasoning.
    #[cfg(test)]
    pub(crate) handle: Option<JoinHandle<()>>,
}

impl FindJob {
    /// Runs `q` on its own thread (F50.13: the root's own existence/kind is
    /// only ever checked there, never here), reporting its progress through
    /// `repaint` the same way every other background worker in this app
    /// does (`AppState::repaint`).
    pub fn spawn(q: FindQuery, repaint: Arc<dyn Fn() + Send + Sync>) -> FindJob {
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            run_job(q, &thread_cancel, &tx, repaint.as_ref());
        });
        #[cfg(not(test))]
        drop(handle);
        FindJob {
            cancel,
            rx,
            #[cfg(test)]
            handle: Some(handle),
        }
    }

    /// Asks the search to stop (F50.15's `Stop`): `AppState::find_stop`
    /// calls this rather than dropping the job outright, so the results
    /// found so far stay in `FindWindow::results` and `poll_find` can still
    /// see the eventual `Finished(FindEnd::Stopped(..))`.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Drains every message sent so far, without blocking, and reports
    /// whether the channel is now disconnected - the thread exited (with or
    /// without a final `Finished` message of its own, `FindStatus::
    /// Crashed`'s own case) - the same shape `compare::worker::Job::drain`
    /// already has.
    pub fn drain(&self) -> (Vec<FindMsg>, bool) {
        let mut messages = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(msg) => messages.push(msg),
                Err(mpsc::TryRecvError::Empty) => return (messages, false),
                Err(mpsc::TryRecvError::Disconnected) => return (messages, true),
            }
        }
    }
}

impl Drop for FindJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Runs on the worker thread: [`walk::run`] with a sink that batches `Found`
/// items, flushing them (plus a `Progress`) when [`FLUSH_BATCH`] items are
/// pending or [`REPAINT_INTERVAL`] has passed since the last flush, calling
/// `repaint` after each flush (5.27's "`FindJob`" rule). At the end,
/// whatever is still pending is flushed, `Finished` is sent, and `repaint`
/// is called once more, regardless of how the walk ended.
fn run_job(
    q: FindQuery,
    cancel: &AtomicBool,
    tx: &Sender<FindMsg>,
    repaint: &(dyn Fn() + Send + Sync),
) {
    let mut pending: Vec<FoundItem> = Vec::new();
    let mut current = q.root_shown.clone();
    let mut stats = FindStats::default();
    // `None` until the first flush, so the very first event is always shown
    // at once rather than waiting out a full `REPAINT_INTERVAL` it had no
    // part in starting (the same reasoning `compare::worker::run_job` uses
    // for its own `last_repaint`).
    let mut last_flush: Option<Instant> = None;

    let mut sink = |event: WalkEvent<'_>| {
        match event {
            WalkEvent::Found(item) => pending.push(item),
            WalkEvent::Entering(shown) => current = shown.to_string(),
            WalkEvent::Stats(s) => stats = s,
        }
        let due = pending.len() >= FLUSH_BATCH
            || match last_flush {
                None => true,
                Some(t) => t.elapsed() >= REPAINT_INTERVAL,
            };
        if due {
            if !pending.is_empty() {
                let _ = tx.send(FindMsg::Found(std::mem::take(&mut pending)));
            }
            let _ = tx.send(FindMsg::Progress {
                stats,
                current: current.clone(),
            });
            repaint();
            last_flush = Some(Instant::now());
        }
    };

    let result = walk::run(&q, cancel, &mut sink);

    // The final flush (5.27: "At the end it flushes, sends `Finished`, and
    // calls `repaint` once more"), whatever is left pending from the last
    // batch that did not happen to cross a flush boundary.
    if !pending.is_empty() {
        let _ = tx.send(FindMsg::Found(std::mem::take(&mut pending)));
    }
    let end = match result {
        Ok(stats) => FindEnd::Done(stats),
        Err(end) => end,
    };
    let _ = tx.send(FindMsg::Finished(end));
    repaint();
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;
    use std::sync::atomic::AtomicU32;

    use super::*;
    use crate::findfiles::mask::NameMatcher;

    fn counting_repaint() -> (Arc<dyn Fn() + Send + Sync>, Arc<AtomicU32>) {
        let count = Arc::new(AtomicU32::new(0));
        let counted = count.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        (repaint, count)
    }

    /// A plain `*` query rooted at `root`, with subfolders on and archives
    /// off - every test below only cares about real folders/files.
    fn query(root: &std::path::Path) -> FindQuery {
        FindQuery {
            root: root.to_path_buf(),
            root_shown: root.display().to_string(),
            names: NameMatcher::new("*", false).expect("mask should compile"),
            subfolders: true,
            archives: false,
            content: None,
            ansi: encoding_rs::WINDOWS_1252,
        }
    }

    /// Drains `job` until a `Finished` message arrives (or the channel
    /// disconnects with none), with a deadline rather than a fixed sleep -
    /// `compare::worker`'s own `drain_until_done` pattern.
    fn drain_until_done(job: &FindJob, timeout: Duration) -> Vec<FindMsg> {
        let deadline = Instant::now() + timeout;
        let mut all = Vec::new();
        loop {
            let (messages, disconnected) = job.drain();
            for msg in messages {
                let is_done = matches!(msg, FindMsg::Finished(_));
                all.push(msg);
                if is_done {
                    return all;
                }
            }
            if disconnected {
                return all;
            }
            assert!(Instant::now() < deadline, "job never finished in time");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Messages arrive as `Found` batches, then `Finished(Done(..))`, on a
    /// small real tree with a few matches.
    #[test]
    fn messages_arrive_as_found_batches_then_finished_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt", "c.log"] {
            File::create(dir.path().join(name)).expect("create file");
        }
        let (repaint, _count) = counting_repaint();
        let job = FindJob::spawn(query(dir.path()), repaint);
        let events = drain_until_done(&job, Duration::from_secs(5));

        let found: Vec<String> = events
            .iter()
            .filter_map(|m| match m {
                FindMsg::Found(items) => Some(items.iter().map(|i| i.name.clone())),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(found.len(), 3, "all three names should be found: {found:?}");

        match events.last() {
            Some(FindMsg::Finished(FindEnd::Done(stats))) => {
                assert_eq!(stats.found, 3);
                assert_eq!(stats.checked, 3);
            }
            other => panic!("expected Finished(Done(..)) last, got {other:?}"),
        }
    }

    /// Dropping a running `FindJob` over a 5,000-file tree lets its thread
    /// finish within 2 s (F50.17/Q187: dropping never joins, but the thread
    /// itself must still see `cancel` promptly and stop on its own).
    #[test]
    fn dropping_a_running_job_over_a_large_tree_stops_the_thread_promptly() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..5_000 {
            File::create(dir.path().join(format!("f{i}.txt"))).expect("create file");
        }
        let (repaint, _count) = counting_repaint();
        let mut job = FindJob::spawn(query(dir.path()), repaint);

        let handle = job.handle.take().expect("test handle");
        drop(job);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if handle.is_finished() {
                handle.join().expect("worker thread panicked");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker thread did not stop within 2s of being dropped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Tester spot check (T256 final acceptance): the same drop-stops-the-
    /// thread-promptly guarantee as `dropping_a_running_job_over_a_large_
    /// tree_stops_the_thread_promptly`, but over a *tiny* tree (20 files)
    /// instead of 5,000 - confirms the behaviour is not somehow tied to
    /// that specific size (e.g. only reliably exercising the cancel check
    /// because there happen to be many directory entries to iterate past
    /// it).
    #[test]
    fn dropping_a_running_job_over_a_tiny_tree_stops_the_thread_promptly() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..20 {
            File::create(dir.path().join(format!("f{i}.txt"))).expect("create file");
        }
        let (repaint, _count) = counting_repaint();
        let mut job = FindJob::spawn(query(dir.path()), repaint);

        let handle = job.handle.take().expect("test handle");
        drop(job);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if handle.is_finished() {
                handle.join().expect("worker thread panicked");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker thread did not stop within 2s of being dropped (tiny tree)"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Tester spot check (T256 final acceptance): the mirror image, over a
    /// tree an order of magnitude larger than the existing 5,000-file test
    /// (50,000 files across 50 nested subfolders) - confirms the cancel
    /// check is frequent enough (per directory entry/per folder, 5.27's own
    /// "Cancel is checked before each directory entry, before each folder"
    /// rule) that a much bigger tree does not push the stop time out past
    /// the same 2s bound.
    #[test]
    fn dropping_a_running_job_over_an_even_larger_tree_stops_the_thread_promptly() {
        let dir = tempfile::tempdir().expect("tempdir");
        for sub in 0..50 {
            let subdir = dir.path().join(format!("sub{sub}"));
            std::fs::create_dir(&subdir).expect("mkdir sub");
            for i in 0..1_000 {
                File::create(subdir.join(format!("f{i}.txt"))).expect("create file");
            }
        }
        let (repaint, _count) = counting_repaint();
        let mut job = FindJob::spawn(query(dir.path()), repaint);
        // Give the thread a moment to actually get going before cancelling
        // it, so this isn't trivially "drop before the thread was even
        // scheduled".
        std::thread::sleep(Duration::from_millis(20));

        let handle = job.handle.take().expect("test handle");
        drop(job);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if handle.is_finished() {
                handle.join().expect("worker thread panicked");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker thread did not stop within 2s of being dropped (50k-file tree)"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// `stop()` leaves the job running (results so far stay available) but
    /// ends the search with `Finished(Stopped(..))`, not `Done`.
    #[test]
    fn stop_gives_finished_stopped() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..5_000 {
            let path = dir.path().join(format!("f{i}.txt"));
            let mut f = File::create(&path).expect("create file");
            f.write_all(b"x").expect("write");
        }
        let (repaint, _count) = counting_repaint();
        let job = FindJob::spawn(query(dir.path()), repaint);
        job.stop();

        let events = drain_until_done(&job, Duration::from_secs(5));
        match events.last() {
            Some(FindMsg::Finished(FindEnd::Stopped(_))) => {}
            other => panic!("expected Finished(Stopped(..)) last, got {other:?}"),
        }
    }
}
