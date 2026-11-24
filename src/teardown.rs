//! Bounded teardown (DESIGN.md section 5.28, F51.9; the fix for a T263
//! follow-up finding - see T264/T265's write-up in DESIGN.md). `JobQueue`'s
//! `Drop` (T264) and `SystemRemoteConnector`'s `Drop` (T265) both used to
//! call a plain, unbounded `join()`/`Runtime` drop, which can wait forever
//! for a thread stuck in blocking I/O that never checks its cancel flag (a
//! hung SMB read, a stalled DNS lookup). Both are rewritten on top of the one
//! shared primitive here: never wait past a budget for something that cannot
//! be interrupted - abandon it (detach the thread / stop joining it) instead.
//!
//! This module is egui-free and has no knowledge of jobs, connectors or
//! networking - it only knows about [`std::thread::JoinHandle`]s.

use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long [`join_within`] (and the two `Drop` impls built on it) wait for a
/// thread before giving up and detaching it instead (F51.9; Q321).
pub const TEARDOWN_BUDGET: Duration = Duration::from_secs(2);

/// How often [`join_within`] polls [`JoinHandle::is_finished`] while waiting
/// for `budget` to elapse.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// What [`join_within`] did with the handle it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinOutcome {
    /// The thread finished within `budget` and was joined.
    Joined,
    /// The thread was still running when `budget` elapsed; the handle was
    /// dropped instead of joined, so the thread keeps running on its own,
    /// detached from the caller.
    Detached,
}

/// Waits for `handle`'s thread to finish, but never past `budget`: polls
/// [`JoinHandle::is_finished`] (stable, non-blocking) at most every 10 ms, and
/// only calls [`JoinHandle::join`] once that returns `true` - so `join` itself
/// never blocks. If `budget` elapses first, `handle` is simply dropped
/// (detaching its thread, which keeps running to completion on its own,
/// unjoined) and this returns without waiting any further.
///
/// A thread that panicked still counts as [`JoinOutcome::Joined`]: its panic
/// payload is retrieved by the `join()` call and then dropped, never
/// re-raised (a panic from some other thread must never propagate into the
/// caller of `join_within`, typically a `Drop` impl, where a panic during an
/// unwind would abort the process).
pub fn join_within(handle: JoinHandle<()>, budget: Duration) -> JoinOutcome {
    let start = Instant::now();
    loop {
        if handle.is_finished() {
            // The payload of an `Err` (a panic) is intentionally dropped
            // here, never re-raised with `std::panic::resume_unwind`.
            let _ = handle.join();
            return JoinOutcome::Joined;
        }
        if start.elapsed() >= budget {
            return JoinOutcome::Detached;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Spawns `f` on a new, named, best-effort thread that is never joined - for
/// cleanup work that should happen if possible but must never hold up the
/// caller (e.g. closing a session whose owner has already moved on). A spawn
/// failure (the OS refusing to create the thread) is silently ignored: the
/// work is best-effort cleanup, not something the caller can act on.
pub fn spawn_detached(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = thread::Builder::new().name(name.to_string()).spawn(f);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use std::sync::Arc;

    #[test]
    fn a_quick_thread_is_joined_promptly() {
        let handle = thread::spawn(|| {
            thread::sleep(Duration::from_millis(20));
        });

        let start = Instant::now();
        let outcome = join_within(handle, Duration::from_secs(1));
        let elapsed = start.elapsed();

        assert_eq!(outcome, JoinOutcome::Joined);
        assert!(
            elapsed < Duration::from_secs(1),
            "join_within took {elapsed:?} for a 20 ms thread"
        );
    }

    #[test]
    fn a_blocked_thread_is_detached_after_its_budget() {
        let (tx, rx) = channel::<()>();
        let handle = thread::spawn(move || {
            let _ = rx.recv();
        });

        let start = Instant::now();
        let outcome = join_within(handle, Duration::from_millis(200));
        let elapsed = start.elapsed();

        assert_eq!(outcome, JoinOutcome::Detached);
        assert!(
            elapsed >= Duration::from_millis(200),
            "join_within returned after only {elapsed:?}, before its 200 ms budget"
        );
        assert!(
            elapsed < Duration::from_millis(1200),
            "join_within took {elapsed:?}, far longer than its 200 ms budget"
        );

        // Let the now-detached thread actually end, so it doesn't outlive
        // the test process as a dangling resource.
        let _ = tx.send(());
    }

    #[test]
    fn a_panicking_thread_is_joined_without_the_panic_escaping() {
        let handle = thread::spawn(|| {
            panic!("boom: simulated panic on a background thread");
        });

        let outcome = join_within(handle, Duration::from_secs(1));

        assert_eq!(outcome, JoinOutcome::Joined);
    }

    #[test]
    fn a_zero_budget_detaches_a_blocked_thread_at_once() {
        let (tx, rx) = channel::<()>();
        let handle = thread::spawn(move || {
            let _ = rx.recv();
        });

        let start = Instant::now();
        let outcome = join_within(handle, Duration::ZERO);
        let elapsed = start.elapsed();

        assert_eq!(outcome, JoinOutcome::Detached);
        assert!(
            elapsed < Duration::from_millis(200),
            "a zero budget should detach at once, took {elapsed:?}"
        );

        let _ = tx.send(());
    }

    #[test]
    fn spawn_detached_runs_its_closure() {
        let (tx, rx) = channel::<()>();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_in_thread = ran.clone();

        spawn_detached("teardown-test", move || {
            ran_in_thread.store(true, Ordering::SeqCst);
            let _ = tx.send(());
        });

        rx.recv_timeout(Duration::from_secs(1))
            .expect("spawn_detached's closure did not run in time");
        assert!(ran.load(Ordering::SeqCst));
    }
}
