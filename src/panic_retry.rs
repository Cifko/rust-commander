//! Panic retry (DESIGN.md task T263; diagnostics/robustness, no F-number -
//! not part of the reference app's observed behavior, requested directly by
//! the user after a real crash in everyday use, see T263's own write-up in
//! DESIGN.md for the full finding/root-cause). `main.rs` calls
//! `eframe::run_native` through [`run_with_panic_retry`] instead of once
//! directly, so a panic that escapes it (the egui-wgpu shared-staging-buffer
//! race T263 documents, or anything else) restarts the UI instead of ending
//! the process - the one thing the user ruled out.
//!
//! [`run_with_panic_retry`] is the only public entry point `main.rs` calls;
//! everything else here is private, taking its side effects (the clock, the
//! sleep and the crash-log note) as parameters so this module's own tests
//! can drive it without a real clock, a real sleep or a real file - the
//! same `install`/`install_at` split `crash_log.rs` already uses.

use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

use crate::crash_log;

/// How many consecutive quick panics [`run_with_panic_retry`] rides out
/// before giving up, how long an attempt must run to count as "healthy"
/// (resetting the consecutive count) rather than "quick", and how long to
/// pause before each retry (Q310, Q311).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Give up after this many consecutive quick panics. Treated as `1` when
    /// given as `0` (Q310: "A `max_consecutive_panics` of 0 behaves as 1").
    pub max_consecutive_panics: u32,
    /// An attempt that ran for at least this long before panicking resets
    /// the consecutive count to 0 first, so it counts as the first panic of
    /// a new run rather than extending the previous one (Q310).
    pub healthy_after: Duration,
    /// Slept before each retry, giving the OS/GPU driver time to finish
    /// tearing down the dead window's surface before a new one is created
    /// (Q311).
    pub delay: Duration,
}

/// The policy `main.rs` uses: give up after 3 consecutive panics that each
/// ran for less than 30 seconds, pausing 500 ms before each retry (Q310,
/// Q311 - the two real panics T263 found were 38 seconds apart, well past
/// `healthy_after`).
pub const DEFAULT_POLICY: RetryPolicy = RetryPolicy {
    max_consecutive_panics: 3,
    healthy_after: Duration::from_secs(30),
    delay: Duration::from_millis(500),
};

/// Runs `attempt` under [`std::panic::catch_unwind`], retrying it according
/// to `policy` whenever it panics, instead of letting that panic escape to
/// `main` and end the process (T263). The first attempt that *returns*
/// (`Ok` or `Err`) without panicking is returned as-is - an `Err` is an
/// ordinary failure (e.g. "failed to get the current directory"), not a
/// panic, so it is never retried.
///
/// On a panic, if the attempt ran for at least `policy.healthy_after`, the
/// consecutive-panic count resets to 0 first (so a panic that happens again
/// much later, e.g. another viewer open an hour into a long session, is
/// never blocked by an unrelated earlier run). The count then goes up by 1:
/// below `policy.max_consecutive_panics`, a "reopening" note is written to
/// crash.log (Q313), the thread sleeps `policy.delay`, and `attempt` runs
/// again; at the cap, a "giving up" note is written instead and this
/// returns an `Err` naming the count and the last panic's message (Q314).
/// The panic payload is otherwise dropped, never re-raised with
/// `resume_unwind` - this function itself never panics.
pub fn run_with_panic_retry<T>(
    policy: RetryPolicy,
    attempt: impl FnMut() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    run_with_panic_retry_with(policy, attempt, Instant::now, std::thread::sleep, |text| {
        crash_log::note(text)
    })
}

/// [`run_with_panic_retry`]'s real body, taking the clock, the sleep and the
/// note sink as parameters so this module's own tests can drive it with a
/// fake clock, a recording sleep and a recording note sink instead of the
/// real ones.
fn run_with_panic_retry_with<T>(
    policy: RetryPolicy,
    mut attempt: impl FnMut() -> anyhow::Result<T>,
    mut clock: impl FnMut() -> Instant,
    mut sleep: impl FnMut(Duration),
    mut note: impl FnMut(&str),
) -> anyhow::Result<T> {
    // Q310: "A `max_consecutive_panics` of 0 behaves as 1" - there is always
    // at least one attempt.
    let cap = policy.max_consecutive_panics.max(1);
    let mut consecutive: u32 = 0;

    loop {
        let started_at = clock();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(&mut attempt));
        match outcome {
            // `attempt` returned without panicking, `Ok(T)` or `Err(..)`
            // alike - neither is retried.
            Ok(result) => return result,
            Err(payload) => {
                let finished_at = clock();
                if finished_at.saturating_duration_since(started_at) >= policy.healthy_after {
                    consecutive = 0;
                }
                consecutive += 1;
                let message = crash_log::payload_message(payload.as_ref());

                if consecutive < cap {
                    note(&format!(
                        "reopening the window (consecutive panic {consecutive} of {cap})"
                    ));
                    sleep(policy.delay);
                } else {
                    note(&format!("giving up after {cap} consecutive panics"));
                    return Err(anyhow::anyhow!(
                        "commander panicked {cap} times in a row (most recent panic: \
                         {message}); see crash.log for details"
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// A clock whose successive calls return `start` advanced by each
    /// entry of `increments` in turn (0 once `increments` runs out), so a
    /// test can script exactly how much time each attempt appears to take -
    /// [`run_with_panic_retry_with`] calls the clock exactly twice per
    /// attempt (once when it starts, once right after it panics), so
    /// `increments[2*k+1]` is "how long attempt `k` (0-based) ran for".
    struct FakeClock {
        now: RefCell<Instant>,
        increments: RefCell<VecDeque<Duration>>,
    }

    impl FakeClock {
        fn new(increments: Vec<Duration>) -> Self {
            FakeClock {
                now: RefCell::new(Instant::now()),
                increments: RefCell::new(increments.into()),
            }
        }

        fn tick(&self) -> Instant {
            let step = self
                .increments
                .borrow_mut()
                .pop_front()
                .unwrap_or(Duration::ZERO);
            let next = *self.now.borrow() + step;
            *self.now.borrow_mut() = next;
            next
        }
    }

    /// A recording stand-in for `std::thread::sleep`, so a test can assert
    /// exactly which durations were slept without a real sleep slowing the
    /// test suite down.
    #[derive(Default)]
    struct RecordingSleep(Arc<Mutex<Vec<Duration>>>);

    impl RecordingSleep {
        fn calls(&self) -> Vec<Duration> {
            self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }
    }

    /// A recording stand-in for `crash_log::note`, so a test can assert
    /// exactly which note lines were written without touching a real file.
    #[derive(Default)]
    struct RecordingNotes(Arc<Mutex<Vec<String>>>);

    impl RecordingNotes {
        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }
    }

    fn no_sleep_calls() -> Vec<Duration> {
        Vec::new()
    }

    #[test]
    fn ok_on_the_first_attempt_is_returned_without_sleeping_or_noting() {
        let clock = FakeClock::new(Vec::new());
        let sleep = RecordingSleep::default();
        let sleep_calls = sleep.0.clone();
        let notes = RecordingNotes::default();
        let note_calls = notes.0.clone();
        let mut calls = 0u32;

        let result = run_with_panic_retry_with(
            DEFAULT_POLICY,
            || {
                calls += 1;
                Ok(7)
            },
            || clock.tick(),
            move |d| {
                sleep_calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(d)
            },
            move |text: &str| {
                note_calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(text.to_string())
            },
        );

        assert_eq!(result.unwrap(), 7);
        assert_eq!(calls, 1);
        assert_eq!(sleep.calls(), no_sleep_calls());
        assert!(notes.calls().is_empty());
    }

    #[test]
    fn an_ordinary_error_without_a_panic_is_returned_without_retrying() {
        let clock = FakeClock::new(Vec::new());
        let mut calls = 0u32;

        let result: anyhow::Result<i32> = run_with_panic_retry_with(
            DEFAULT_POLICY,
            || {
                calls += 1;
                Err(anyhow::anyhow!("failed to get the current directory"))
            },
            || clock.tick(),
            |_| {},
            |_| {},
        );

        assert_eq!(calls, 1);
        let err = result.unwrap_err();
        assert!(err
            .to_string()
            .contains("failed to get the current directory"));
    }

    #[test]
    fn two_panics_then_ok_retries_twice_and_notes_each_reopening() {
        let clock = FakeClock::new(Vec::new());
        let sleep = RecordingSleep::default();
        let sleep_calls = sleep.0.clone();
        let notes = RecordingNotes::default();
        let note_calls = notes.0.clone();
        let mut calls = 0u32;

        let result = run_with_panic_retry_with(
            DEFAULT_POLICY,
            || {
                calls += 1;
                if calls < 3 {
                    panic!("boom {calls}");
                }
                Ok(())
            },
            || clock.tick(),
            move |d| {
                sleep_calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(d)
            },
            move |text: &str| {
                note_calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(text.to_string())
            },
        );

        assert!(result.is_ok());
        assert_eq!(calls, 3);
        assert_eq!(
            sleep.calls(),
            vec![DEFAULT_POLICY.delay, DEFAULT_POLICY.delay]
        );
        let notes = notes.calls();
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("reopening the window (consecutive panic 1 of 3)"));
        assert!(notes[1].contains("reopening the window (consecutive panic 2 of 3)"));
    }

    #[test]
    fn always_panicking_gives_up_after_the_cap_and_never_lets_the_panic_escape() {
        let clock = FakeClock::new(Vec::new());
        let notes = RecordingNotes::default();
        let note_calls = notes.0.clone();
        let calls = Arc::new(Mutex::new(0u32));
        let calls_in = calls.clone();

        // The outer `catch_unwind` asserts the helper itself never panics -
        // the same pattern `crash_log`'s own
        // `install_writes_a_panic_to_the_log_file_then_calls_the_previous_hook`
        // test uses.
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            run_with_panic_retry_with(
                DEFAULT_POLICY,
                || -> anyhow::Result<()> {
                    *calls_in.lock().unwrap_or_else(|p| p.into_inner()) += 1;
                    panic!("always boom");
                },
                || clock.tick(),
                |_| {},
                move |text: &str| {
                    note_calls
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(text.to_string())
                },
            )
        }));

        assert!(result.is_ok(), "run_with_panic_retry must never panic");
        let result = result.unwrap();
        assert_eq!(*calls.lock().unwrap_or_else(|p| p.into_inner()), 3);
        let err = result.unwrap_err();
        let text = err.to_string();
        assert!(text.contains('3'));
        assert!(text.contains("always boom"));
        // Two "reopening" notes (attempts 1 and 2, below the cap) plus
        // exactly one "giving up" note (attempt 3, at the cap).
        let notes = notes.calls();
        assert_eq!(notes.len(), 3);
        assert!(notes[0].contains("reopening the window (consecutive panic 1 of 3)"));
        assert!(notes[1].contains("reopening the window (consecutive panic 2 of 3)"));
        assert!(notes[2].contains("giving up after 3 consecutive panics"));
    }

    #[test]
    fn a_healthy_attempt_resets_the_consecutive_count() {
        // Each of attempts 1-4 "runs" for 31s (>= healthy_after, 30s), so the
        // count resets to 1 after each of them instead of accumulating.
        // Attempts 5 and 6 run for 0s, so the count becomes 2 then 3, which
        // gives up - 6 calls total before the `Err`.
        let increments = vec![
            Duration::ZERO,
            Duration::from_secs(31), // attempt 1: elapsed 31s, resets, count -> 1
            Duration::ZERO,
            Duration::from_secs(31), // attempt 2: elapsed 31s, resets, count -> 1
            Duration::ZERO,
            Duration::from_secs(31), // attempt 3: elapsed 31s, resets, count -> 1
            Duration::ZERO,
            Duration::from_secs(31), // attempt 4: elapsed 31s, resets, count -> 1
            Duration::ZERO,
            Duration::ZERO, // attempt 5: elapsed 0s, no reset, count -> 2
            Duration::ZERO,
            Duration::ZERO, // attempt 6: elapsed 0s, no reset, count -> 3, gives up
        ];
        let clock = FakeClock::new(increments);
        let calls = Arc::new(Mutex::new(0u32));
        let calls_in = calls.clone();

        let result: anyhow::Result<()> = run_with_panic_retry_with(
            DEFAULT_POLICY,
            || {
                *calls_in.lock().unwrap_or_else(|p| p.into_inner()) += 1;
                panic!("boom");
            },
            || clock.tick(),
            |_| {},
            |_| {},
        );

        assert_eq!(*calls.lock().unwrap_or_else(|p| p.into_inner()), 6);
        assert!(result.is_err());
    }

    #[test]
    fn max_consecutive_panics_of_one_gives_up_after_a_single_panic() {
        let clock = FakeClock::new(Vec::new());
        let sleep = RecordingSleep::default();
        let sleep_calls = sleep.0.clone();
        let mut calls = 0u32;
        let policy = RetryPolicy {
            max_consecutive_panics: 1,
            ..DEFAULT_POLICY
        };

        let result: anyhow::Result<()> = run_with_panic_retry_with(
            policy,
            || {
                calls += 1;
                panic!("boom");
            },
            || clock.tick(),
            move |d| {
                sleep_calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(d)
            },
            |_| {},
        );

        assert_eq!(calls, 1);
        assert!(result.is_err());
        assert_eq!(sleep.calls(), no_sleep_calls());
    }

    #[test]
    fn max_consecutive_panics_of_zero_behaves_as_one() {
        let clock = FakeClock::new(Vec::new());
        let sleep = RecordingSleep::default();
        let sleep_calls = sleep.0.clone();
        let mut calls = 0u32;
        let policy = RetryPolicy {
            max_consecutive_panics: 0,
            ..DEFAULT_POLICY
        };

        let result: anyhow::Result<()> = run_with_panic_retry_with(
            policy,
            || {
                calls += 1;
                panic!("boom");
            },
            || clock.tick(),
            move |d| {
                sleep_calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(d)
            },
            |_| {},
        );

        assert_eq!(calls, 1);
        assert!(result.is_err());
        assert_eq!(sleep.calls(), no_sleep_calls());
    }

    #[test]
    fn a_non_string_payload_is_handled_with_the_placeholder_message() {
        let clock = FakeClock::new(Vec::new());
        let policy = RetryPolicy {
            max_consecutive_panics: 1,
            ..DEFAULT_POLICY
        };

        let result: anyhow::Result<()> = run_with_panic_retry_with(
            policy,
            || std::panic::panic_any(42_i32),
            || clock.tick(),
            |_| {},
            |_| {},
        );

        let err = result.unwrap_err();
        assert!(err.to_string().contains("<non-string panic payload>"));
    }
}
