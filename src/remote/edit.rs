//! F41.14's background watch over a downloaded remote file opened for Edit
//! (F4, task T201): once the temporary file's size or modification time
//! changes and then stays the same for one more poll, [`EditEvent::Changed`]
//! is sent so `AppState::poll_net` can queue an upload
//! (`remote::transfer::upload_job`). This mirrors the "write through a
//! buffer, checking a cancel flag" shape the rest of F40/F41 already use,
//! adapted here into a small poll loop instead - there is nothing to cancel
//! mid-chunk, only a watch to stop.
//!
//! Egui-free, like the rest of `remote::*` - nothing here knows about jobs,
//! sessions or dialogs. `AppState` is what turns a `Changed` event into an
//! actual upload.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// What a [`start_watch`] thread reports back once a save has settled.
/// `watch` is the id `start_watch` was given, so `AppState` can tell which
/// of its (possibly several) open edit watches this is for.
pub enum EditEvent {
    Changed { watch: u64 },
}

/// One file's background watch thread (F41.14), running for the rest of the
/// session unless dropped first. Dropping this sets the stop flag
/// `start_watch`'s own thread checks - the `UnpackCancelGuard` pattern
/// (`app::UnpackCancelGuard`), but for a watch that keeps running across
/// many saves instead of a single cancel-once operation.
pub struct EditWatch {
    stop: Arc<AtomicBool>,
}

impl Drop for EditWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The two numbers `start_watch` compares poll to poll (F41.14: "its size or
/// modification time changes"). `None` when the file could not be read at
/// all (e.g. briefly missing while an editor replaces it) - treated as "no
/// known state", so a later successful read always counts as a change.
type FileState = Option<(u64, Option<SystemTime>)>;

fn file_state(file: &std::path::Path) -> FileState {
    let meta = fs::metadata(file).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// Spawns `start_watch`'s own background thread watching `file` for a
/// settled save (F41.14): every `poll` interval, `fs::metadata(file)` is
/// read and compared against the last known (initially, the file's own
/// state right when the watch starts - there is no earlier "uploaded" state
/// yet) - once a *new* state is seen twice in a row (changed, then
/// unchanged for one more poll), that counts as "settled", `tx` gets
/// `EditEvent::Changed { watch: id }`, `repaint` is called, and the newly
/// uploaded state becomes the new baseline for the next save. The thread
/// exits as soon as sending fails (the app has gone) or the returned
/// [`EditWatch`] is dropped (checked both right before and right after each
/// sleep, so a drop is noticed promptly rather than only after a full `poll`
/// has already elapsed).
pub fn start_watch(
    id: u64,
    file: PathBuf,
    tx: Sender<EditEvent>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    poll: Duration,
) -> EditWatch {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    // Read right here, on the caller's own thread, before the watch thread
    // is even spawned - never inside the new thread itself, which could
    // otherwise race a write made right after this call returns (the new
    // thread might not get scheduled until after that write, and would then
    // wrongly capture the *post*-write state as its own starting point,
    // missing that very save entirely).
    let mut last = file_state(&file);
    std::thread::spawn(move || {
        let mut candidate: FileState = None;
        loop {
            if stop_thread.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(poll);
            if stop_thread.load(Ordering::SeqCst) {
                return;
            }
            let current = file_state(&file);
            if current.is_none() {
                // Review MINOR 1 (round 2): the file is momentarily
                // unreadable (e.g. a write-temp-then-rename save, caught
                // mid-swap) - never treated as a state of its own, since
                // `None` otherwise looks exactly like `candidate`'s own
                // "nothing noticed yet" starting value and would wrongly
                // count as "the same new state held for one extra poll"
                // on the very first poll that sees the file missing. Skip
                // this poll entirely: neither `last` nor `candidate`
                // changes, so the next poll picks up exactly where this one
                // left off.
                continue;
            }
            if current == last {
                // Back to (or still at) the last known/uploaded state: no
                // save in progress, nothing pending either.
                candidate = None;
                continue;
            }
            if candidate == current {
                // The same new state held for one extra poll - settled.
                last = current;
                candidate = None;
                if tx.send(EditEvent::Changed { watch: id }).is_err() {
                    return;
                }
                repaint();
            } else {
                // A change was just noticed (or the file is still actively
                // changing) - wait for it to stay put for one more poll.
                candidate = current;
            }
        }
    });
    EditWatch { stop }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::Instant;

    fn recv_within(rx: &mpsc::Receiver<EditEvent>, timeout: Duration) -> Option<u64> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(EditEvent::Changed { watch }) = rx.try_recv() {
                return Some(watch);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn no_event_within(rx: &mpsc::Receiver<EditEvent>, timeout: Duration) -> bool {
        recv_within(rx, timeout).is_none()
    }

    #[test]
    fn a_single_settled_write_fires_exactly_one_changed_event() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"before").expect("write");

        let (tx, rx) = mpsc::channel();
        let repainted = Arc::new(AtomicUsize::new(0));
        let repainted_clone = repainted.clone();
        let _watch = start_watch(
            7,
            file.clone(),
            tx,
            Arc::new(move || {
                repainted_clone.fetch_add(1, Ordering::SeqCst);
            }),
            Duration::from_millis(10),
        );

        std::fs::write(&file, b"after-edit").expect("write");

        let watch = recv_within(&rx, Duration::from_secs(5)).expect("one Changed event");
        assert_eq!(watch, 7);
        assert!(repainted.load(Ordering::SeqCst) >= 1);

        // No second event for the same, now-settled save.
        assert!(
            no_event_within(&rx, Duration::from_millis(100)),
            "a save that never changed again must fire only once"
        );
    }

    /// Review MINOR 1 (round 2): a write-temp-then-rename save makes the
    /// file briefly disappear mid-swap - that must never itself count as a
    /// "settled" state (which would queue a doomed upload of a file that no
    /// longer exists), and the real final content must still fire exactly
    /// once once it actually settles.
    #[test]
    fn a_file_momentarily_missing_mid_save_never_counts_as_a_settled_change() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"before").expect("write");

        let (tx, rx) = mpsc::channel();
        let _watch = start_watch(
            1,
            file.clone(),
            tx,
            Arc::new(|| {}),
            Duration::from_millis(10),
        );

        // Simulate the missing-file window of a write-temp-then-rename
        // save: remove the file, give the watch thread time to poll it
        // while it's gone, then put the real final content back.
        std::fs::remove_file(&file).expect("remove");
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&file, b"after").expect("write");

        let watch = recv_within(&rx, Duration::from_secs(5)).expect("one Changed event");
        assert_eq!(watch, 1);
        assert_eq!(
            std::fs::read(&file).expect("read"),
            b"after",
            "the event must correspond to the real final content, never the missing state"
        );
        assert!(
            no_event_within(&rx, Duration::from_millis(100)),
            "must fire only once"
        );
    }

    /// Independent acceptance pass (T201), point 6: a REAL write-temp/
    /// delete-original/rename-into-place save (the actual editor pattern
    /// the review's MINOR 1 fix is for, as opposed to
    /// `a_file_momentarily_missing_mid_save_never_counts_as_a_settled_change`'s
    /// plain remove-then-recreate) - the file is genuinely absent for a real
    /// window spanning several polls (not just instantaneously, the way a
    /// same-volume `fs::rename` onto an existing destination tends to be on
    /// NTFS), and must still produce exactly one upload of the real final
    /// bytes, never a spurious one of a file that, for that one poll,
    /// didn't exist at all.
    #[test]
    fn a_real_write_temp_delete_original_rename_into_place_save_never_uploads_a_missing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"before").expect("write");

        let (tx, rx) = mpsc::channel();
        let _watch = start_watch(
            1,
            file.clone(),
            tx,
            Arc::new(|| {}),
            Duration::from_millis(10),
        );

        let tmp = dir.path().join("notes.txt.tmp");
        std::fs::write(&tmp, b"after-rename").expect("write tmp");
        std::fs::remove_file(&file).expect("remove original");
        // The watch polls every 10ms - 30ms guarantees at least one (likely
        // several) of those polls lands while `file` is genuinely missing
        // from disk, not merely a race that might not actually exercise the
        // missing-file branch at all.
        std::thread::sleep(Duration::from_millis(30));
        std::fs::rename(&tmp, &file).expect("rename tmp into place");

        let watch = recv_within(&rx, Duration::from_secs(5)).expect("one Changed event");
        assert_eq!(watch, 1);
        assert_eq!(
            std::fs::read(&file).expect("read"),
            b"after-rename",
            "the event must correspond to the real final content, never the missing state"
        );
        assert!(
            no_event_within(&rx, Duration::from_millis(100)),
            "must fire only once"
        );
    }

    #[test]
    fn a_second_write_fires_a_second_changed_event() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"before").expect("write");

        let (tx, rx) = mpsc::channel();
        let _watch = start_watch(
            1,
            file.clone(),
            tx,
            Arc::new(|| {}),
            Duration::from_millis(10),
        );

        std::fs::write(&file, b"edit-one").expect("write");
        recv_within(&rx, Duration::from_secs(5)).expect("first Changed event");

        std::fs::write(&file, b"edit-two-longer").expect("write");
        recv_within(&rx, Duration::from_secs(5)).expect("second Changed event");
    }

    #[test]
    fn dropping_the_watch_stops_the_thread_so_a_later_write_sends_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"before").expect("write");

        let (tx, rx) = mpsc::channel();
        let watch = start_watch(
            1,
            file.clone(),
            tx,
            Arc::new(|| {}),
            Duration::from_millis(5),
        );
        drop(watch);

        std::fs::write(&file, b"after-drop").expect("write");
        assert!(
            no_event_within(&rx, Duration::from_millis(200)),
            "a dropped watch must never fire again"
        );
    }
}
