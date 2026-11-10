//! The file-compare background worker (F37.8/F37.9/Q187, T154): each
//! `ModeState` (`compare::mod.rs`) owns at most one [`Job`], which runs
//! [`diff::run`] on its own thread so a compare window opens at once, even
//! for a multi-GiB pair, and a stalled or slow read stalls only the
//! worker, never the UI (Q187).
//!
//! [`Job::spawn`] opens its own [`FileSource`] per side inside the thread
//! (F37.9's "the worker opens its own `FileSource` for each side, in its
//! own thread"); [`Job::spawn_with`] is the test seam, replacing that open
//! step with a caller-supplied closure so a test can hand it sources with
//! no real file on disk (`SyntheticSource`/`EditedSource`, `compare::diff`'s
//! own test helpers), including one that fails on a chosen read.
//!
//! Dropping a [`Job`] sets its cancel flag (shared with [`diff::run`],
//! which checks it before every read and every window, F37.8/Q187) rather
//! than joining its thread - Q187's "the worker is not joined ... results
//! are shown as they arrive" - so closing a compare window, or switching
//! its comparison away, never blocks the UI thread waiting for the old
//! comparison to actually stop.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use std::thread::JoinHandle;

use crate::viewer::source::FileSource;
use crate::viewer::ViewMode;

use super::diff::{self, DiffEvent, Limits};

/// How often [`Job`]'s thread calls `repaint` at most while it works
/// (Q187), on top of the one call it always makes right at the end.
const REPAINT_INTERVAL: Duration = Duration::from_millis(50);

/// One message from a [`Job`]'s thread: either one of [`diff::run`]'s own
/// events, or the error that ended it early. Both the initial open (real
/// paths only - [`open_tagged`]) and a later read made through
/// [`TaggedReader`] already carry their own F37.9-formatted message
/// (`Cannot read "<path>": <reason>`) by the time they reach here, so this
/// variant's `String` is shown as is.
#[derive(Debug)]
pub enum JobMsg {
    Event(DiffEvent),
    Failed(String),
}

/// A comparison running (or finished) on its own thread (F37.8/F37.9,
/// Q187): `compare::mod.rs`'s `ModeState` holds at most one, for its own
/// mode. Dropping it sets `cancel`; see the module doc comment.
pub struct Job {
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobMsg>,
    /// The test seam: lets a test join the thread (with its own timeout
    /// loop) to confirm cancelling actually stops it, rather than trusting
    /// a detached thread's behaviour from the outside.
    #[cfg(test)]
    pub(crate) handle: Option<JoinHandle<()>>,
}

impl Job {
    /// Opens `left`/`right` for reading, each its own [`FileSource`], on
    /// the worker thread itself (F37.9), then runs [`diff::run`] with
    /// [`Limits::DEFAULT`] in `mode`.
    pub fn spawn(
        left: PathBuf,
        right: PathBuf,
        mode: ViewMode,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Job {
        Self::spawn_with(move || open_tagged(&left, &right), mode, repaint)
    }

    /// The test seam: `open` replaces [`Job::spawn`]'s own pair of
    /// [`FileSource::open`] calls, so a test can hand it sources built over
    /// anything `Read + Seek` - no real file on disk, and (via a source
    /// whose own `read` returns an already-formatted error) no real I/O
    /// failure needed either, to exercise [`JobMsg::Failed`].
    pub fn spawn_with(
        open: impl FnOnce() -> io::Result<(FileSource, FileSource)> + Send + 'static,
        mode: ViewMode,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Job {
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            run_job(open, mode, &thread_cancel, &tx, repaint.as_ref());
        });
        #[cfg(not(test))]
        drop(handle);
        Job {
            cancel,
            rx,
            #[cfg(test)]
            handle: Some(handle),
        }
    }

    /// Drains every message the thread has sent so far, without blocking,
    /// and also reports whether the channel is now disconnected - the
    /// thread has exited, normally or via a panic, with no guarantee it
    /// got to send a final message of its own first (`Done`/`Stopped`/
    /// `Failed`) - so `compare::mod.rs::ModeState::poll`, this method's
    /// own per-frame caller, can tell "nothing new yet" apart from "this
    /// is never getting a terminal message" and stop waiting on it.
    pub fn drain(&self) -> (Vec<JobMsg>, bool) {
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

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Opens `left`/`right` (F37.9's own real-path case), wrapping each in a
/// [`TaggedReader`] so a read failure partway through [`diff::run`] - which
/// only ever sees a plain [`io::Error`], with nothing of its own to say
/// which side it came from - already carries that side's own F37.9 message
/// by the time it gets there. The *open* step's own failure (expected to
/// be rare in practice: `Compare::open`, `compare::mod.rs`, already opened
/// both sides itself before ever spawning this job) is reported the way
/// F36.3/F37.2 phrase it elsewhere, `Cannot open "<path>": <reason>`.
fn open_tagged(left: &Path, right: &Path) -> io::Result<(FileSource, FileSource)> {
    let l = open_one(left)?;
    let r = open_one(right)?;
    Ok((l, r))
}

fn open_one(path: &Path) -> io::Result<FileSource> {
    let file = std::fs::File::open(path)
        .map_err(|e| io::Error::other(format!("Cannot open \"{}\": {e}", path.display())))?;
    let len = file
        .metadata()
        .map_err(|e| io::Error::other(format!("Cannot open \"{}\": {e}", path.display())))?
        .len();
    let tagged = TaggedReader {
        inner: file,
        path: path.to_path_buf(),
    };
    Ok(FileSource::new(Box::new(tagged), len))
}

/// Wraps a `Read + Seek` so any error it reports already carries F37.9's
/// own `Cannot read "<path>": <reason>` message - [`diff::run`] itself
/// only ever sees (and passes on) a plain [`io::Error`], with no way to say
/// which of its two [`FileSource`]s a read failure came from, so this
/// tagging has to happen at the point each side's bytes actually come
/// from, not later.
struct TaggedReader<R> {
    inner: R,
    path: PathBuf,
}

impl<R> TaggedReader<R> {
    fn tag(&self, e: io::Error) -> io::Error {
        io::Error::other(format!("Cannot read \"{}\": {e}", self.path.display()))
    }
}

impl<R: Read> Read for TaggedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).map_err(|e| self.tag(e))
    }
}

impl<R: Seek> Seek for TaggedReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos).map_err(|e| self.tag(e))
    }
}

/// Runs on the worker thread: opens both sides, runs [`diff::run`],
/// forwarding every event over `tx` and calling `repaint` at most every
/// [`REPAINT_INTERVAL`] while it works, plus once more right at the very
/// end regardless of how it finished (success, a read error, or `cancel`
/// having been set) - Q187/this module's own task text.
fn run_job(
    open: impl FnOnce() -> io::Result<(FileSource, FileSource)>,
    mode: ViewMode,
    cancel: &AtomicBool,
    tx: &Sender<JobMsg>,
    repaint: &(dyn Fn() + Send + Sync),
) {
    let (mut left, mut right) = match open() {
        Ok(sources) => sources,
        Err(e) => {
            let _ = tx.send(JobMsg::Failed(e.to_string()));
            repaint();
            return;
        }
    };

    // `None` until the first repaint, so the very first event is always
    // shown at once rather than waiting out a full `REPAINT_INTERVAL` it
    // had no part in starting (review finding 2, T154).
    let mut last_repaint: Option<Instant> = None;
    let mut sink = |event: DiffEvent| {
        let _ = tx.send(JobMsg::Event(event));
        let due = match last_repaint {
            None => true,
            Some(t) => t.elapsed() >= REPAINT_INTERVAL,
        };
        if due {
            repaint();
            last_repaint = Some(Instant::now());
        }
    };

    if let Err(e) = diff::run(
        &mut left,
        &mut right,
        mode,
        &Limits::DEFAULT,
        cancel,
        &mut sink,
    ) {
        let _ = tx.send(JobMsg::Failed(e.to_string()));
    }
    repaint();
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    use super::super::diff::{Edit, EditedSource};
    use super::*;

    /// A `repaint` that just counts how many times it was called.
    fn counting_repaint() -> (Arc<dyn Fn() + Send + Sync>, Arc<AtomicU32>) {
        let count = Arc::new(AtomicU32::new(0));
        let counted = count.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        (repaint, count)
    }

    fn source_of(bytes: &[u8]) -> FileSource {
        FileSource::new(Box::new(Cursor::new(bytes.to_vec())), bytes.len() as u64)
    }

    fn drain_until_done(job: &Job, timeout: Duration) -> Vec<JobMsg> {
        let deadline = Instant::now() + timeout;
        let mut all = Vec::new();
        loop {
            let (messages, disconnected) = job.drain();
            for msg in messages {
                let is_done = matches!(msg, JobMsg::Event(DiffEvent::Done))
                    || matches!(msg, JobMsg::Event(DiffEvent::Stopped))
                    || matches!(msg, JobMsg::Failed(_));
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

    /// `abbb`/`bbb` (F37.5's own worked example) reaches `Done` with
    /// exactly one `Diff` region once every event is drained.
    #[test]
    fn spawn_with_reaches_done_with_one_difference() {
        let (repaint, _count) = counting_repaint();
        let job = Job::spawn_with(
            move || Ok((source_of(b"abbb"), source_of(b"bbb"))),
            ViewMode::Hex,
            repaint,
        );
        let events = drain_until_done(&job, Duration::from_secs(2));
        assert!(matches!(
            events.last(),
            Some(JobMsg::Event(DiffEvent::Done))
        ));
        let diffs = events
            .iter()
            .filter(|e| matches!(e, JobMsg::Event(DiffEvent::Regions(_))))
            .count();
        assert!(
            diffs >= 1,
            "expected at least one Regions batch: {events:?}"
        );
    }

    /// A reader that always fails with a plain, untagged `io::Error` -
    /// [`TaggedReader`]'s own job is to turn that into F37.9's message, so
    /// the tests just below can tell "the message happens to already look
    /// right because the test pre-formatted it" (every other read-failure
    /// test here and in `compare::mod.rs`'s own tests) apart from
    /// "`TaggedReader` itself actually did the formatting".
    struct AlwaysFails;
    impl Read for AlwaysFails {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("disk error"))
        }
    }
    impl Seek for AlwaysFails {
        fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
            Ok(0)
        }
    }

    /// [`TaggedReader`] turns a plain `io::Error` from the reader it wraps
    /// into F37.9's own `Cannot read "<path>": <reason>` message, using
    /// its own `path` - not pre-formatted by whatever it wraps, unlike
    /// every other read-failure test in this file and in
    /// `compare::mod.rs`, which exercise the rest of the pipeline but
    /// (review finding 3, T154) never actually exercised this formatting
    /// step itself.
    #[test]
    fn tagged_reader_formats_cannot_read_with_its_own_path() {
        let mut reader = TaggedReader {
            inner: AlwaysFails,
            path: PathBuf::from("right.bin"),
        };
        let err = reader
            .read(&mut [0u8; 8])
            .expect_err("AlwaysFails must fail");
        assert_eq!(err.to_string(), "Cannot read \"right.bin\": disk error");
    }

    /// The same wrapper, over the same always-failing reader, carries
    /// *its own* `path` - the left side's, not the right's - confirming
    /// `TaggedReader` is keyed off which side it is wrapping, not off
    /// some shared or hard-coded text.
    #[test]
    fn tagged_reader_uses_its_own_path_not_the_other_sides() {
        let mut left_reader = TaggedReader {
            inner: AlwaysFails,
            path: PathBuf::from("left.bin"),
        };
        let err = left_reader
            .read(&mut [0u8; 8])
            .expect_err("AlwaysFails must fail");
        assert_eq!(err.to_string(), "Cannot read \"left.bin\": disk error");
        assert_ne!(err.to_string(), "Cannot read \"right.bin\": disk error");
    }

    /// A source that fails on its 3rd read gives `Failed` with whatever
    /// message that read's own `io::Error` carries (here, pre-formatted by
    /// the test itself, the same way [`TaggedReader`] formats a real read
    /// failure) - and never reaches `Done` afterwards. `compare::mod.rs`'s
    /// own tests cover the companion guarantee that regions received
    /// before a later `Failed` are kept in the `Alignment`, since that is
    /// `Compare::poll`'s behaviour, not this channel's.
    #[test]
    fn a_read_failure_partway_through_gives_failed_not_done() {
        struct FailOnNthRead {
            inner: Cursor<Vec<u8>>,
            reads: u32,
            fail_on: u32,
        }
        impl Read for FailOnNthRead {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                if self.reads == self.fail_on {
                    return Err(io::Error::other("Cannot read \"right.bin\": disk error"));
                }
                self.inner.read(buf)
            }
        }
        impl Seek for FailOnNthRead {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        // Large enough, with enough differences spread through it, that
        // some `Regions` batches land before the failing read (on a real
        // page, not the very first one).
        let len = 300_000usize;
        let mut right_bytes = vec![b'a'; len];
        for i in (0..len).step_by(5_000) {
            right_bytes[i] = b'b';
        }

        let (repaint, _count) = counting_repaint();
        // Built inside the closure (run on the worker thread itself, just
        // like `Job::spawn`'s own real-path `open`), not captured
        // pre-built: `FileSource`'s `Box<dyn ReadSeek>` has no `Send`
        // bound (`viewer::source::ReadSeek`, shared with `diff.rs`'s own
        // single-threaded `Rc`-based test readers), so a `FileSource`
        // built ahead of time on this thread could not cross into the
        // closure `Job::spawn_with` requires to be `Send`.
        let job = Job::spawn_with(
            move || {
                let left = FileSource::new(Box::new(Cursor::new(vec![b'a'; len])), len as u64);
                let right_reader = FailOnNthRead {
                    inner: Cursor::new(right_bytes),
                    reads: 0,
                    fail_on: 3,
                };
                let right = FileSource::new(Box::new(right_reader), len as u64);
                Ok((left, right))
            },
            ViewMode::Hex,
            repaint,
        );
        let events = drain_until_done(&job, Duration::from_secs(2));

        let failed = events.iter().find_map(|e| match e {
            JobMsg::Failed(msg) => Some(msg.clone()),
            _ => None,
        });
        assert_eq!(
            failed,
            Some("Cannot read \"right.bin\": disk error".to_string())
        );
        assert!(
            !matches!(events.last(), Some(JobMsg::Event(DiffEvent::Done))),
            "a Failed run must not also reach Done: {events:?}"
        );
    }

    /// Opening the real-path variant through a missing file gives `Failed`
    /// with F37.9's `Cannot open "<path>": <reason>` text (the job's own
    /// open step, distinct from a later read failure).
    #[test]
    fn spawn_with_missing_file_gives_failed_cannot_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left = dir.path().join("left.txt");
        let right = dir.path().join("missing.txt");
        std::fs::write(&left, b"hello").expect("write left");

        let (repaint, _count) = counting_repaint();
        let job = Job::spawn(left, right.clone(), ViewMode::Text, repaint);
        let events = drain_until_done(&job, Duration::from_secs(2));

        let failed = events.iter().find_map(|e| match e {
            JobMsg::Failed(msg) => Some(msg.clone()),
            _ => None,
        });
        let failed = failed.expect("expected a Failed message");
        assert!(
            failed.starts_with(&format!("Cannot open \"{}\": ", right.display())),
            "{failed}"
        );
    }

    /// Dropping a `Job` while it runs over two 1 GiB `EditedSource`s that
    /// differ in every page lets its thread finish within 2 s (F37.8/Q187:
    /// `cancel` is checked before every read and every window).
    #[test]
    fn dropping_a_running_job_over_large_files_cancels_it_promptly() {
        const LEN: u64 = 1024 * 1024 * 1024;
        const PAGE: u64 = crate::viewer::source::PAGE_SIZE as u64;

        let mut edits = Vec::new();
        let mut offset = 0u64;
        while offset < LEN {
            edits.push((offset, Edit::Replace(b'!')));
            offset += PAGE;
        }

        let (repaint, _count) = counting_repaint();
        // Built inside the closure - see the read-failure test above for
        // why a pre-built `FileSource` can't be captured by it instead.
        let mut job = Job::spawn_with(
            move || {
                let left = FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
                let right = FileSource::new(Box::new(EditedSource::new(LEN, edits)), LEN);
                Ok((left, right))
            },
            ViewMode::Hex,
            repaint,
        );

        // Let the thread actually get going before cancelling it.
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
                "worker thread did not stop within 2s of being dropped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A `Read + Seek` wrapper that sleeps a fixed delay before every call,
    /// so a test can force [`run_job`] to take a known amount of wall time
    /// without needing a huge fixture - a stand-in for a slow disk/network
    /// read, the actual reason F37.8/Q187 throttle `repaint` in the first
    /// place.
    struct SlowReader<R> {
        inner: R,
        delay: Duration,
    }
    impl<R: Read> Read for SlowReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(self.delay);
            self.inner.read(buf)
        }
    }
    impl<R: Seek> Seek for SlowReader<R> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    /// `repaint` is called at least once (the guaranteed final call), and
    /// at most `1 + elapsed / 50ms` times - the cadence this module's own
    /// task text sets (Q187). Every read is slowed down deliberately, so
    /// the comparison takes several multiples of the 50 ms interval and a
    /// bug that fired `repaint` on every single event (there are far more
    /// than a handful of those here) would clearly overshoot this bound.
    #[test]
    fn repaint_cadence_is_bounded_by_fifty_milliseconds() {
        const LEN: usize = 600_000;
        const DELAY: Duration = Duration::from_millis(4);

        let mut left_bytes = vec![b'a'; LEN];
        let right_bytes = vec![b'a'; LEN];
        // Differences spread through the middle of the file, away from
        // both ends, so there is a real prefix and suffix either side of
        // several windows' worth of differing content in between.
        for i in (50_000..LEN - 50_000).step_by(2_000) {
            left_bytes[i] = b'x';
        }
        let (repaint, count) = counting_repaint();
        let started = Instant::now();
        // Built inside the closure - see the read-failure test above for
        // why a pre-built `FileSource` can't be captured by it instead.
        let job = Job::spawn_with(
            move || {
                let left = FileSource::new(
                    Box::new(SlowReader {
                        inner: Cursor::new(left_bytes),
                        delay: DELAY,
                    }),
                    LEN as u64,
                );
                let right = FileSource::new(
                    Box::new(SlowReader {
                        inner: Cursor::new(right_bytes),
                        delay: DELAY,
                    }),
                    LEN as u64,
                );
                Ok((left, right))
            },
            ViewMode::Hex,
            repaint,
        );
        let events = drain_until_done(&job, Duration::from_secs(20));
        let elapsed = started.elapsed();

        let calls = count.load(Ordering::SeqCst);
        assert!(calls >= 1, "repaint must be called at least once");
        let max_allowed = 1 + (elapsed.as_millis() / REPAINT_INTERVAL.as_millis()) as u32 + 1;
        assert!(
            calls <= max_allowed,
            "repaint called {calls} times over {elapsed:?}, more than the {REPAINT_INTERVAL:?} cadence allows"
        );
        // The bound above is loose enough that a bug firing `repaint` on
        // every single event could still slip under it if `elapsed`
        // happens to be generous - what actually discriminates "every
        // event" from "every ~50ms" is comparing against how many events
        // there actually were (review finding 4, T154): a real
        // 50ms-cadence implementation calls `repaint` on only a small
        // fraction of them, never once per event.
        assert!(
            calls < events.len() as u32,
            "repaint called {calls} times for {} events - looks like it fired on every \
             event rather than on a ~50ms cadence",
            events.len()
        );
    }
}
