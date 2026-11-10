//! File compare (F37, Shift+F2): a side-by-side, synced-scroll diff viewer
//! for the two files under the main window's panel cursors. This module
//! tree is built task by task (T152-T159).
//!
//! `diff.rs` (T153) is the egui-free diff core: [`diff::run`] compares two
//! [`crate::viewer::FileSource`]s and reports the result as a stream of
//! [`diff::DiffEvent`]s, so it can run on a background thread (F37.8/F37.9)
//! with no dependency on `egui` or any UI type.
//!
//! `worker.rs` (T154) runs [`diff::run`] on its own thread, one [`worker::Job`]
//! per compare window and mode (Q187). This file (T154) adds the
//! window-facing model on top of both: [`Compare`], one per open compare
//! window, and [`ModeState`], one per mode (Text always built by
//! [`Compare::open`]; Hex only once [`Compare::ensure_hex`] is first
//! called, F37.12's lazy build) - still with no `egui` dependency; T155
//! onward adds the window shell and the rest of the UI on top of this.

pub mod diff;
pub mod worker;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::viewer::source::FileSource;
use crate::viewer::ViewMode;

use diff::{Alignment, DiffEvent, Region, RegionKind};
use worker::{Job, JobMsg};

/// The keyboard actions a compare window understands (F37.10), mapped from a
/// key event by `ui/keys.rs::map_compare_key` - `Compare`'s own counterpart
/// to `viewer::ViewerAction` (T131), extended with `NextDiff`/`PrevDiff`
/// (F37.13, Q186) and `ScrollLeft`/`ScrollRight` (F37.10's Hex-only sideways
/// scroll). `Close` is applied by the caller (`ui/compare_view.rs`), not by
/// any method on `Compare` - closing a compare window means dropping its
/// `Compare` (and so its two render `FileSource`s and any still-running
/// `Job`), which `AppState::close_compare` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareAction {
    ToggleMode,
    Close,
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
    NextDiff,
    PrevDiff,
    ScrollLeft,
    ScrollRight,
}

/// One compare window's state (F37.1/F37.3): both sides' render
/// [`FileSource`]s (F37.9 - distinct from the worker's own, opened again
/// inside its own thread, F37.9's "the worker opens its own `FileSource`
/// for each side"), the pane mode and each mode's own comparison progress.
pub struct Compare {
    pub id: u64,
    pub left_path: PathBuf,
    pub right_path: PathBuf,
    pub mode: ViewMode,
    pub left: FileSource,
    pub right: FileSource,
    pub text: ModeState,
    pub hex: Option<ModeState>,
    /// Set on construction (F37.1: "gets keyboard focus when it opens"),
    /// the same one-shot-flag convention `viewer::Viewer::focus_pending`
    /// already uses.
    pub focus_pending: bool,
    /// Whether `left_path`/`right_path` are the same file (Q189:
    /// `std::fs::canonicalize` equal) - decided once, in [`Compare::open`],
    /// and reused by [`Compare::ensure_hex`] so Hex mode gets the same
    /// instant `Identical` with no job, rather than re-running (and
    /// potentially disagreeing with, if the file was renamed in between)
    /// the canonicalize check.
    same_file: bool,
}

/// One mode's (Text or Hex) own comparison progress (F37.5/F37.8): the
/// alignment built so far, the status it implies, and the background
/// [`Job`] computing it, if one is still running.
pub struct ModeState {
    pub alignment: Alignment,
    pub status: CompareStatus,
    /// Whether any [`DiffEvent::Approximate`] has arrived yet (F37.8:
    /// "whenever a deadline was hit or a resync ran, the status adds
    /// ` (approximate)`") - sticky until `Done`, since a window earlier in
    /// the file that needed a resync or hit its deadline must still mark
    /// the final result, even once later windows go back to committing
    /// normally.
    approximate: bool,
    job: Option<Job>,
}

/// A mode's comparison status (F37.5/F37.8/F37.9), shown in the status bar
/// (F37.11, a later task). `Identical` is reached either instantly, for
/// the same-file shortcut (Q189), or at `Done` once a real comparison
/// finds no `Diff` region at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareStatus {
    Running { done: u64 },
    Identical,
    Differences { approximate: bool },
    Stopped,
    Failed(String),
}

impl ModeState {
    /// The same-file shortcut (Q189): one `Equal` region spanning the
    /// whole file, `Identical`, no job.
    fn identical(len: u64) -> Self {
        let mut alignment = Alignment::new();
        if len > 0 {
            alignment.push(Region {
                left: 0..len,
                right: 0..len,
                kind: RegionKind::Equal,
            });
        }
        ModeState {
            alignment,
            status: CompareStatus::Identical,
            approximate: false,
            job: None,
        }
    }

    /// A freshly spawned comparison: an empty alignment, `Running { done: 0 }`.
    fn running(job: Job) -> Self {
        ModeState {
            alignment: Alignment::new(),
            status: CompareStatus::Running { done: 0 },
            approximate: false,
            job: Some(job),
        }
    }

    /// Drains `job`'s channel into `alignment`/`status`/`approximate`
    /// ([`Compare::poll`]'s own per-mode work). Does nothing once `job` is
    /// already `None` - no comparison running, either the same-file
    /// shortcut or one that already finished.
    ///
    /// If the channel comes back disconnected with no terminal message of
    /// its own (`Stopped`/`Done`/`Failed`) having arrived in this same
    /// batch, the worker thread exited early - most plausibly a panic,
    /// since a normal finish always sends one of those first (review
    /// finding 1, T154). Without this, `status` would otherwise stay
    /// stuck at whatever `Running { .. }` it last saw, forever, since
    /// nothing would ever again call `job.drain()` for new messages that
    /// are never coming.
    fn poll(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let (messages, disconnected) = job.drain();
        let mut finished = false;
        for msg in messages {
            match msg {
                JobMsg::Event(DiffEvent::Regions(regions)) => {
                    for region in regions {
                        self.alignment.push(region);
                    }
                }
                JobMsg::Event(DiffEvent::Progress { done }) => {
                    if matches!(self.status, CompareStatus::Running { .. }) {
                        self.status = CompareStatus::Running { done };
                    }
                }
                JobMsg::Event(DiffEvent::Approximate) => {
                    self.approximate = true;
                }
                JobMsg::Event(DiffEvent::Stopped) => {
                    self.status = CompareStatus::Stopped;
                    finished = true;
                }
                JobMsg::Event(DiffEvent::Done) => {
                    self.status = if self.alignment.diff_indices().is_empty() {
                        CompareStatus::Identical
                    } else {
                        CompareStatus::Differences {
                            approximate: self.approximate,
                        }
                    };
                    finished = true;
                }
                JobMsg::Failed(message) => {
                    self.status = CompareStatus::Failed(message);
                    finished = true;
                }
            }
        }
        if disconnected && !finished {
            self.status = CompareStatus::Failed("comparison stopped unexpectedly".to_string());
            finished = true;
        }
        if finished {
            self.job = None;
        }
    }
}

impl Compare {
    /// Opens `left_path`/`right_path` (F37.1): both render [`FileSource`]s,
    /// left first - the `Err` carries whichever path failed to open, for
    /// the caller to turn into F37.2's message. If the two paths are the
    /// same file (Q189), Text mode starts `Identical` with no job;
    /// otherwise it spawns the Text comparison right away.
    pub fn open(
        id: u64,
        left_path: PathBuf,
        right_path: PathBuf,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Compare, (PathBuf, io::Error)> {
        let left = FileSource::open(&left_path).map_err(|e| (left_path.clone(), e))?;
        let right = FileSource::open(&right_path).map_err(|e| (right_path.clone(), e))?;

        let same_file = canonicalize_eq(&left_path, &right_path);
        let text = if same_file {
            ModeState::identical(left.len())
        } else {
            ModeState::running(Job::spawn(
                left_path.clone(),
                right_path.clone(),
                ViewMode::Text,
                repaint,
            ))
        };

        Ok(Compare {
            id,
            left_path,
            right_path,
            mode: ViewMode::Text,
            left,
            right,
            text,
            hex: None,
            focus_pending: true,
            same_file,
        })
    }

    /// Drains both modes' channels into their `Alignment`/`status`
    /// ([`ModeState::poll`]). Called once per frame.
    pub fn poll(&mut self) {
        self.text.poll();
        if let Some(hex) = &mut self.hex {
            hex.poll();
        }
    }

    /// Starts the Hex comparison the first time it is needed (F37.12: Text
    /// is always compared right away since the window opens in it, but Hex
    /// only once the user actually switches to it). Builds the same
    /// instant `Identical` state [`Compare::open`] did for Text, with no
    /// job, when the two paths are the same file (Q189).
    pub fn ensure_hex(&mut self, repaint: Arc<dyn Fn() + Send + Sync>) {
        if self.hex.is_some() {
            return;
        }
        let state = if self.same_file {
            ModeState::identical(self.left.len())
        } else {
            ModeState::running(Job::spawn(
                self.left_path.clone(),
                self.right_path.clone(),
                ViewMode::Hex,
                repaint,
            ))
        };
        self.hex = Some(state);
    }
}

/// Q189: two paths count as the same file when `std::fs::canonicalize`
/// resolves both to the same path. Either failing to canonicalize (e.g. a
/// file removed between opening it and this check) means "not the same
/// file" - [`Compare::open`]'s own [`FileSource::open`] calls just above
/// are what already decide whether the paths are usable at all.
fn canonicalize_eq(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(l), Ok(r)) => l == r,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::io::{Read, Seek, SeekFrom};
    use std::time::{Duration, Instant};

    use super::*;
    use diff::{Edit, EditedSource};

    fn counting_repaint() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    fn poll_until_done(state: &mut ModeState, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            state.poll();
            if state.job.is_none() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "comparison never finished in time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A worker thread that panics (simulated via a panicking `open`)
    /// disconnects the channel with no terminal message of its own - no
    /// `Stopped`/`Done`/`Failed` ever arrives. `ModeState::poll` must
    /// still notice and move on to `Failed`, rather than leaving `status`
    /// stuck at `Running` forever because nothing is ever going to poll
    /// it into a different state again (review finding 1, T154).
    #[test]
    fn a_worker_panic_gives_failed_instead_of_a_stuck_running_status() {
        let job = Job::spawn_with(
            || panic!("simulated worker panic"),
            ViewMode::Hex,
            counting_repaint(),
        );
        let mut state = ModeState::running(job);

        poll_until_done(&mut state, Duration::from_secs(2));

        assert_eq!(
            state.status,
            CompareStatus::Failed("comparison stopped unexpectedly".to_string())
        );
        assert!(state.job.is_none());
    }

    /// F37.5's own worked example, through the real worker: `abbb` (left)
    /// vs `bbb` (right) gives exactly one difference once polled to
    /// completion, in both Text and Hex (`ensure_hex`'s lazy build).
    #[test]
    fn abbb_vs_bbb_gives_one_difference_in_both_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, b"abbb").expect("write left");
        std::fs::write(&right_path, b"bbb").expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");

        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.alignment.diff_indices().len(), 1);
        assert!(matches!(
            compare.text.status,
            CompareStatus::Differences { .. }
        ));

        compare.ensure_hex(counting_repaint());
        poll_until_done(compare.hex.as_mut().expect("hex"), Duration::from_secs(2));
        assert_eq!(
            compare
                .hex
                .as_ref()
                .expect("hex")
                .alignment
                .diff_indices()
                .len(),
            1
        );
    }

    /// Two distinct temp files with identical bytes reach `Identical`
    /// through the real job (not the same-file shortcut: the paths
    /// differ, so a `Job` is actually spawned, confirmed below).
    #[test]
    fn identical_bytes_in_distinct_files_give_identical_via_a_real_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, b"same content").expect("write left");
        std::fs::write(&right_path, b"same content").expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        assert!(
            compare.text.job.is_some(),
            "distinct paths must spawn a real job, not take the same-file shortcut"
        );

        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.status, CompareStatus::Identical);
        assert!(compare.text.job.is_none());
    }

    /// The same path given for both sides (Q189) gives `Identical`
    /// instantly, with no job spawned at all.
    #[test]
    fn same_path_twice_gives_identical_with_no_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("file.txt");
        std::fs::write(&path, b"hello").expect("write");

        let compare = Compare::open(1, path.clone(), path, counting_repaint()).expect("open");
        assert_eq!(compare.text.status, CompareStatus::Identical);
        assert!(compare.text.job.is_none());
    }

    /// A missing right file gives `Err` carrying the right path (left is
    /// checked first, but it opens fine here).
    #[test]
    fn missing_right_file_gives_err_with_the_right_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("missing.txt");
        std::fs::write(&left_path, b"hello").expect("write left");

        let err = match Compare::open(1, left_path, right_path.clone(), counting_repaint()) {
            Ok(_) => panic!("missing right file must fail to open"),
            Err(e) => e,
        };
        assert_eq!(err.0, right_path);
    }

    /// A seam source that fails on a read partway through gives `Failed`,
    /// and the regions already received before that failure stay in the
    /// `Alignment` - `ModeState::poll` only ever appends to it and never
    /// clears it on a later `Failed`.
    #[test]
    fn a_read_failure_partway_through_keeps_the_regions_already_received() {
        struct FailOnNthRead {
            inner: Cursor<Vec<u8>>,
            reads: u32,
            fail_on: u32,
        }
        impl Read for FailOnNthRead {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                if self.reads == self.fail_on {
                    return Err(io::Error::other("Cannot read \"right.bin\": seam failure"));
                }
                self.inner.read(buf)
            }
        }
        impl Seek for FailOnNthRead {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        const LEN: usize = 5_000_000;
        let left_bytes = vec![b'a'; LEN];
        let mut right_bytes = vec![b'a'; LEN];
        // A real identical prefix and suffix, with differences spread
        // through the middle - several 256 KiB Hex windows' worth, so
        // more than one gets committed (and so sends a `Regions` batch)
        // before the failing read lands.
        for i in (100_000..LEN - 100_000).step_by(20_000) {
            right_bytes[i] = b'b';
        }

        // Built inside the closure (on the worker thread itself), not
        // captured pre-built: `FileSource`'s `Box<dyn ReadSeek>` has no
        // `Send` bound (`viewer::source::ReadSeek`, shared with `diff.rs`'s
        // own single-threaded `Rc`-based test readers), so a `FileSource`
        // built ahead of time on this thread could not cross into the
        // closure `Job::spawn_with` requires to be `Send`.
        let job = Job::spawn_with(
            move || {
                let left = FileSource::new(Box::new(Cursor::new(left_bytes)), LEN as u64);
                let right = FileSource::new(
                    Box::new(FailOnNthRead {
                        inner: Cursor::new(right_bytes),
                        reads: 0,
                        fail_on: 30,
                    }),
                    LEN as u64,
                );
                Ok((left, right))
            },
            ViewMode::Hex,
            counting_repaint(),
        );
        let mut state = ModeState::running(job);
        poll_until_done(&mut state, Duration::from_secs(5));

        match &state.status {
            CompareStatus::Failed(message) => {
                assert_eq!(message, "Cannot read \"right.bin\": seam failure");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert!(
            !state.alignment.regions().is_empty(),
            "regions received before the failure must be kept"
        );
    }

    /// Dropping a `Compare` while a job runs over two 1 GiB `EditedSource`s
    /// that differ in every page lets the thread finish within 2 s
    /// (F37.8/Q187: `cancel` is checked before every read and every
    /// window) - exercised through `Compare` itself, not just `Job`
    /// directly, so the drop glue (`Compare` -> `ModeState` -> `Job`) is
    /// what is actually under test.
    #[test]
    fn dropping_a_compare_while_a_job_runs_over_large_files_cancels_it_promptly() {
        const LEN: u64 = 1024 * 1024 * 1024;
        const PAGE: u64 = crate::viewer::source::PAGE_SIZE as u64;

        let mut edits = Vec::new();
        let mut offset = 0u64;
        while offset < LEN {
            edits.push((offset, Edit::Replace(b'!')));
            offset += PAGE;
        }

        // Built inside the closure - see the read-failure test above for
        // why a pre-built `FileSource` can't be captured by it instead.
        let job = Job::spawn_with(
            move || {
                let left_source =
                    FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
                let right_source = FileSource::new(Box::new(EditedSource::new(LEN, edits)), LEN);
                Ok((left_source, right_source))
            },
            ViewMode::Hex,
            counting_repaint(),
        );
        std::thread::sleep(Duration::from_millis(20));

        let mut compare = Compare {
            id: 1,
            left_path: PathBuf::from("left"),
            right_path: PathBuf::from("right"),
            mode: ViewMode::Text,
            left: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
            right: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
            text: ModeState::running(job),
            hex: None,
            focus_pending: true,
            same_file: false,
        };

        let handle = compare
            .text
            .job
            .as_mut()
            .expect("job still running")
            .handle
            .take()
            .expect("test handle");
        drop(compare);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if handle.is_finished() {
                handle.join().expect("worker thread panicked");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker thread did not stop within 2s of the Compare being dropped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// F37.3/Q174/T155 (code review MINOR, round 2): the design's own
    /// "closing the main window ... closes every compare window" is not a
    /// separate line of code anywhere - `AppState::on_close_requested`
    /// deliberately never touches `compares` (mirroring the same, already-
    /// settled behaviour for `viewers`, Q174: "nothing in them can be
    /// lost"). The real teardown path is just `AppState::compares: Vec
    /// <Compare>` itself being dropped when the whole `AppState` (and so
    /// the real app's process) goes away - each `Compare`'s own `Drop`
    /// (through `ModeState` to `Job`) is what actually stops a still-running
    /// background comparison, exactly as the single-`Compare` test just
    /// above already proves for one compare window. This test instead
    /// proves it for the *collection* a real `AppState` holds: two
    /// `Compare`s, each with its own real background job over large,
    /// always-differing files, dropped together in one `Vec<Compare>` -
    /// standing in for the whole main window's state going away at once -
    /// both worker threads must still stop within 2s.
    #[test]
    fn dropping_the_whole_compares_vec_at_once_cancels_every_jobs_thread() {
        const LEN: u64 = 1024 * 1024 * 1024;
        const PAGE: u64 = crate::viewer::source::PAGE_SIZE as u64;

        fn big_diffing_job() -> Job {
            let mut edits = Vec::new();
            let mut offset = 0u64;
            while offset < LEN {
                edits.push((offset, Edit::Replace(b'!')));
                offset += PAGE;
            }
            Job::spawn_with(
                move || {
                    let left_source =
                        FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
                    let right_source =
                        FileSource::new(Box::new(EditedSource::new(LEN, edits)), LEN);
                    Ok((left_source, right_source))
                },
                ViewMode::Hex,
                counting_repaint(),
            )
        }

        fn compare_with_job(id: u64, job: Job) -> Compare {
            Compare {
                id,
                left_path: PathBuf::from("left"),
                right_path: PathBuf::from("right"),
                mode: ViewMode::Text,
                left: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
                right: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
                text: ModeState::running(job),
                hex: None,
                focus_pending: true,
                same_file: false,
            }
        }

        let mut compares = vec![
            compare_with_job(1, big_diffing_job()),
            compare_with_job(2, big_diffing_job()),
        ];
        std::thread::sleep(Duration::from_millis(20));

        let handles: Vec<_> = compares
            .iter_mut()
            .map(|compare| {
                compare
                    .text
                    .job
                    .as_mut()
                    .expect("job still running")
                    .handle
                    .take()
                    .expect("test handle")
            })
            .collect();

        // Stands in for the whole main window's state (`AppState::compares`)
        // going away at once - F37.3's own "closes every compare window
        // without asking" - rather than each `Compare` being dropped one at
        // a time.
        drop(compares);

        let deadline = Instant::now() + Duration::from_secs(2);
        for handle in handles {
            loop {
                if handle.is_finished() {
                    handle.join().expect("worker thread panicked");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "a worker thread did not stop within 2s of the whole compares Vec being dropped"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
