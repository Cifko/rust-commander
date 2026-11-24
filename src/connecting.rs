//! F51's egui-free Connecting-view core (DESIGN.md 2.44, 5.28; task T266):
//! the per-request connect log line type, the cloneable sink/cancel-flag
//! ([`ConnectReporter`]) handed from the UI down through a worker to a
//! [`crate::remote::RemoteConnector::connect_logged`] call, and the F51.2
//! two-column line formatting ([`format_line`]).
//!
//! This module is egui-free and knows nothing about workers, connectors or
//! networking beyond the plain data it defines here - it is built on in
//! `src/remote/mod.rs` (the provided `connect_logged` method), `net::worker`/
//! `remote::worker` and `AppState` by later tasks (T267-T269).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::Side;

/// F51.1: how long a request must be pending, with at least one log line,
/// before the Connecting view actually appears - so a fast connect never
/// flashes it.
pub const CONNECTING_VIEW_DELAY: Duration = Duration::from_millis(300);

/// F51.2: a connect log keeps only its most recent lines; older ones drop
/// off once a request runs long enough to exceed this.
pub const MAX_LOG_LINES: usize = 100;

/// The `ConnectError::Other`/`NetError::Other` text of an attempt stopped by
/// its own cancel flag (F51.5). Never shown to the user: a result carrying
/// this text is always stale by the time it could arrive at `AppState` - its
/// `PendingNav` is already gone (Cancel, a replacing navigation, the
/// timeout, or `disconnect_all` all drop it first).
pub const CANCELLED_TEXT: &str = "cancelled";

/// One line of a connect attempt's log (F51.2): `at` is how long after the
/// attempt started ([`ConnectReporter::new`]'s own call) the line was
/// produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectLine {
    pub at: Duration,
    pub text: String,
}

/// One line travelling from a worker (or the real connector it drives) back
/// to `AppState`, on its own channel (5.28 "Log events travel on their own
/// channel" - kept separate from the panel-result channels so a log line
/// never has to wait behind a modal dialog).
#[derive(Debug)]
pub struct ConnectLogEvent {
    pub id: u64,
    pub side: Side,
    pub line: ConnectLine,
}

/// [`ConnectReporter`]'s shared state, once it is not silent.
struct Inner {
    id: u64,
    side: Side,
    start: Instant,
    tx: Sender<ConnectLogEvent>,
    cancel: Arc<AtomicBool>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

/// A cloneable sink plus cancel flag (5.28 "One cancel flag per request"):
/// handed to a worker, and through it to
/// [`crate::remote::RemoteConnector::connect_logged`]. `None` is
/// [`ConnectReporter::silent`] - every caller that is not a user-visible
/// panel navigation (`fork`, the transfer pool, and every existing test).
#[derive(Clone)]
pub struct ConnectReporter(Option<Arc<Inner>>);

impl ConnectReporter {
    /// A reporter for one real, user-visible connect attempt: `id`/`side`
    /// identify which `PendingNav` its lines belong to, `cancel` is the flag
    /// `PendingNav::connect_cancel` owns, `tx` is `AppState`'s
    /// `connect_log_tx`, and `repaint` requests a repaint after each line
    /// (there are only about 10 lines per connect, so this is cheap).
    pub fn new(
        id: u64,
        side: Side,
        cancel: Arc<AtomicBool>,
        tx: Sender<ConnectLogEvent>,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        ConnectReporter(Some(Arc::new(Inner {
            id,
            side,
            start: Instant::now(),
            tx,
            cancel,
            repaint,
        })))
    }

    /// No lines are ever sent, and [`ConnectReporter::is_cancelled`] is
    /// always `false`.
    pub fn silent() -> Self {
        ConnectReporter(None)
    }

    /// Sends one line (F51.2), timestamped with how long this reporter has
    /// existed, then requests a repaint. Does nothing for a silent
    /// reporter. A send that fails (the receiver, `AppState`'s
    /// `connect_log_rx`, has been dropped - e.g. the whole `AppState` is
    /// gone) is silently ignored: there is nothing left to deliver the line
    /// to, and this must never panic on a background thread.
    pub fn line(&self, text: impl Into<String>) {
        let Some(inner) = &self.0 else { return };
        let event = ConnectLogEvent {
            id: inner.id,
            side: inner.side,
            line: ConnectLine {
                at: inner.start.elapsed(),
                text: text.into(),
            },
        };
        let _ = inner.tx.send(event);
        (inner.repaint)();
    }

    /// Always `false` for a silent reporter.
    pub fn is_cancelled(&self) -> bool {
        match &self.0 {
            Some(inner) => inner.cancel.load(Ordering::SeqCst),
            None => false,
        }
    }
}

/// F51.2's two columns for one log row: `("0.4 s", text)`.
pub fn format_line(line: &ConnectLine) -> (String, &str) {
    (format!("{:.1} s", line.at.as_secs_f64()), &line.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::sync::Mutex;

    fn repaint_counter() -> (Arc<dyn Fn() + Send + Sync>, Arc<Mutex<u32>>) {
        let count = Arc::new(Mutex::new(0u32));
        let count_in_closure = count.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            *count_in_closure.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        });
        (repaint, count)
    }

    #[test]
    fn lines_arrive_in_order_with_the_right_id_side_and_non_decreasing_at() {
        let (tx, rx) = channel();
        let (repaint, count) = repaint_counter();
        let cancel = Arc::new(AtomicBool::new(false));
        let reporter = ConnectReporter::new(7, Side::Right, cancel, tx, repaint);

        reporter.line("Connecting to srv...");
        std::thread::sleep(Duration::from_millis(5));
        reporter.line("Signed in.");

        let first = rx.recv().expect("first line");
        let second = rx.recv().expect("second line");

        assert_eq!(first.id, 7);
        assert_eq!(first.side, Side::Right);
        assert_eq!(first.line.text, "Connecting to srv...");
        assert_eq!(second.line.text, "Signed in.");
        assert!(second.line.at >= first.line.at);
        assert_eq!(*count.lock().unwrap_or_else(|p| p.into_inner()), 2);
    }

    #[test]
    fn a_silent_reporter_sends_nothing_and_is_never_cancelled() {
        let reporter = ConnectReporter::silent();
        assert!(!reporter.is_cancelled());
        // No channel/receiver exists at all for a silent reporter - calling
        // `line` must still not panic.
        reporter.line("ignored");
    }

    #[test]
    fn line_after_the_receiver_is_dropped_does_not_panic() {
        let (tx, rx) = channel();
        let (repaint, _count) = repaint_counter();
        let cancel = Arc::new(AtomicBool::new(false));
        let reporter = ConnectReporter::new(1, Side::Left, cancel, tx, repaint);
        drop(rx);

        reporter.line("nobody is listening");
    }

    #[test]
    fn format_line_examples() {
        assert_eq!(
            format_line(&ConnectLine {
                at: Duration::from_millis(400),
                text: "x".to_string(),
            }),
            ("0.4 s".to_string(), "x")
        );
        assert_eq!(
            format_line(&ConnectLine {
                at: Duration::from_secs(12),
                text: "y".to_string(),
            }),
            ("12.0 s".to_string(), "y")
        );
        assert_eq!(
            format_line(&ConnectLine {
                at: Duration::ZERO,
                text: "z".to_string(),
            }),
            ("0.0 s".to_string(), "z")
        );
    }
}
