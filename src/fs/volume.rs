//! Volume labels in the Alt+F1/Alt+F2 drive menu (F31): the egui-free parts.
//!
//! See `docs/DESIGN.md` section 5.18 ("Volume labels (F31)"). [`drive_key`]
//! and [`clean_label`] are pure, built and unit-tested on every platform.
//! [`VolumeLabels`] is the background-thread-per-drive cache that answers
//! text instead of textures - the same "spawn a thread, `mpsc` channel, poll
//! every frame, never block the UI thread" shape `ui::icons::IconCache` uses
//! for F25/F26 (5.12/5.13 "Cache and thread"), but it is its own, parallel
//! cache: it holds cleaned label strings, not `egui::TextureHandle`s, so it
//! does not reuse `IconCache` itself. [`system_volume_label`] is the real
//! Windows lookup (`GetVolumeInformationW`), behind `#[cfg(windows)]`, in a
//! local `extern "system"` block kept private to this module (the Q83/Q119
//! pattern `icons::windows` already uses for `shell32`/`user32`/`gdi32`/
//! `ole32`; `kernel32` is already linked by `ops/copy.rs`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

/// F31.2/5.18: the key `crate::icons::drive_icon_key` already computes for a
/// drive root, taken out of its `IconKey::Drive` variant - `"C:\\"` for
/// `C:\`, `c:\`, `C:` and `c:/`; `None` for anything else (a UNC root, a path
/// naming more than a bare root, a relative path, or a non-letter "drive").
/// Matching `drive_icon_key`'s own rules keeps F26 (drive icons) and F31
/// (volume labels) agreeing on a drive's identity.
pub fn drive_key(root: &Path) -> Option<String> {
    match crate::icons::drive_icon_key(root) {
        Some(crate::icons::IconKey::Drive(key)) => Some(key),
        _ => None,
    }
}

/// F31.2: removes every control character, then trims leading and trailing
/// whitespace (FAT volumes pad their labels with spaces) - `None` if nothing
/// is left, so an empty-after-cleaning label counts as no label at all.
pub fn clean_label(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Returns the raw label of a drive root, or `None` on failure (F31.6: not
/// ready, access denied, any other error - no error is shown and nothing is
/// logged). May block; called only on a lookup thread, never the UI thread,
/// with a path whose [`drive_key`] is `Some`.
pub type LabelLookup = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

/// F31's label cache (5.18 "Cache"): one short-lived background thread per
/// pending drive lookup, so the UI thread never reads a label and never
/// waits for one (F31.4). Answers are kept by [`drive_key`]; an absent key
/// means "no label", exactly as an empty answer after [`clean_label`] does.
pub struct VolumeLabels {
    /// `None` means disabled (F31.8): no thread is ever started.
    lookup: Option<LabelLookup>,
    /// `None` exactly when `lookup` is.
    repaint: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The cleaned, non-empty answer for each drive key that has one.
    answers: HashMap<String, String>,
    /// Keys whose lookup has been started but not yet answered (F31.4/5): a
    /// key in here is never asked again until it is removed, by `poll`.
    pending: HashSet<String>,
    /// `None` exactly when `lookup` is.
    tx: Option<Sender<(String, Option<String>)>>,
    /// `None` exactly when `lookup` is.
    rx: Option<Receiver<(String, Option<String>)>>,
}

impl VolumeLabels {
    /// No lookup, no thread, no label (F31.8): `AppState::new`/
    /// `new_with_repaint`'s default, so every test and every non-Windows
    /// build keeps every entry at just its letter, unless a fake lookup is
    /// installed via [`VolumeLabels::new`].
    pub fn disabled() -> Self {
        Self {
            lookup: None,
            repaint: None,
            answers: HashMap::new(),
            pending: HashSet::new(),
            tx: None,
            rx: None,
        }
    }

    /// Enables real lookups through `lookup`, calling `repaint` whenever an
    /// answer arrives (5.18 "Cache") so the window repaints without input.
    pub fn new(lookup: LabelLookup, repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            lookup: Some(lookup),
            repaint: Some(repaint),
            answers: HashMap::new(),
            pending: HashSet::new(),
            tx: Some(tx),
            rx: Some(rx),
        }
    }

    /// Whether a real lookup is installed.
    pub fn is_enabled(&self) -> bool {
        self.lookup.is_some()
    }

    /// F31.4/F31.5: forgets the answer of every drive not in `drives`, then
    /// starts one lookup thread for each listed drive (by [`drive_key`]) that
    /// is not already pending - every drive is asked again on every call,
    /// even one that already has an answer (F31.5: "asked again every time
    /// the menu opens"), except one whose previous lookup has not returned
    /// yet. Never blocks. A no-op when disabled.
    pub fn refresh(&mut self, drives: &[PathBuf]) {
        let Some(lookup) = self.lookup.clone() else {
            return;
        };
        let keys: HashSet<String> = drives.iter().filter_map(|d| drive_key(d)).collect();
        self.answers.retain(|key, _| keys.contains(key));
        for key in keys {
            if self.pending.contains(&key) {
                continue;
            }
            // Marked pending before the spawn attempt (5.18 "Cache"): a
            // failed spawn below unmarks it again, so the next opening tries
            // again, rather than leaving it stuck "pending" forever.
            self.pending.insert(key.clone());
            let (Some(tx), Some(repaint)) = (self.tx.clone(), self.repaint.clone()) else {
                self.pending.remove(&key);
                continue;
            };
            let lookup = lookup.clone();
            let key_for_thread = key.clone();
            let spawned = std::thread::Builder::new()
                .name("volume-label".into())
                .spawn(move || {
                    let label = lookup(Path::new(&key_for_thread))
                        .as_deref()
                        .and_then(clean_label);
                    if tx.send((key_for_thread, label)).is_ok() {
                        repaint();
                    }
                });
            if spawned.is_err() {
                self.pending.remove(&key);
            }
        }
    }

    /// Takes every answer that has arrived since the last call, never
    /// blocking. `true` if at least one arrived. An answer is stored even if
    /// its drive was forgotten (by a later `refresh`) in the meantime, the
    /// same way F26.5 lets a late drive-icon answer land.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else {
            return false;
        };
        let mut any = false;
        while let Ok((key, label)) = rx.try_recv() {
            self.pending.remove(&key);
            match label {
                Some(label) => {
                    self.answers.insert(key, label);
                }
                None => {
                    self.answers.remove(&key);
                }
            }
            any = true;
        }
        any
    }

    /// The stored, cleaned, non-empty answer for `drive`, if any.
    pub fn label(&self, drive: &Path) -> Option<&str> {
        let key = drive_key(drive)?;
        self.answers.get(&key).map(String::as_str)
    }

    /// Whether any lookup is still pending - tests only: poll in a loop,
    /// with a deadline, until this turns `false`, rather than sleeping a
    /// fixed time (the same approach `IconCache::waiting` is for).
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }
}

/// The real Windows lookup (5.18 "Windows lookup"): `GetVolumeInformationW`
/// of `root`'s own root, never a UNC path or a folder (step 1, before any OS
/// call). `None` on any failure - a zero result, or `drive_key` already
/// refusing `root`.
#[cfg(windows)]
pub fn system_volume_label(root: &Path) -> Option<String> {
    let key = drive_key(root)?;
    win::get_volume_label(&key)
}

/// The Win32 FFI itself (5.18 "Windows lookup", Q83/Q119): `kernel32`'s
/// `GetVolumeInformationW`/`SetThreadErrorMode`, in a local `extern "system"`
/// block kept private to this module; [`get_volume_label`] is the only way
/// the rest of the crate reaches it.
#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;

    /// `SetThreadErrorMode`'s "suppress the OS's own error dialogs" flag
    /// (5.18 step 3), so an empty drive never shows a "There is no disk in
    /// the drive" system dialog. Affects only the calling thread.
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;

    /// `GetVolumeInformationW`'s volume-name buffer length (5.18 step 4):
    /// `MAX_PATH + 1`.
    const VOLUME_NAME_BUF_LEN: usize = 261;

    #[link(name = "kernel32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn GetVolumeInformationW(
            lpRootPathName: *const u16,
            lpVolumeNameBuffer: *mut u16,
            nVolumeNameSize: u32,
            lpVolumeSerialNumber: *mut u32,
            lpMaximumComponentLength: *mut u32,
            lpFileSystemFlags: *mut u32,
            lpFileSystemNameBuffer: *mut u16,
            nFileSystemNameSize: u32,
        ) -> i32;
        #[allow(non_snake_case)]
        fn SetThreadErrorMode(dwNewMode: u32, lpOldMode: *mut u32) -> i32;
    }

    /// `key` (already [`super::drive_key`]'s normalized `"C:\\"` form) widened
    /// to UTF-16 with a terminating NUL, for a Win32 wide-string argument.
    fn to_wide(key: &str) -> Vec<u16> {
        std::ffi::OsStr::new(key)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// 5.18 steps 2-5: widens `key`, suppresses the OS's own error dialogs
    /// for this thread only (restored before returning either way), calls
    /// `GetVolumeInformationW` with a `[u16; 261]` buffer, and returns `None`
    /// on a zero result or `Some` of the buffer up to its first NUL
    /// (`String::from_utf16_lossy`) otherwise - uncleaned; [`super::
    /// system_volume_label`]'s caller (`VolumeLabels::refresh`) cleans it.
    pub(super) fn get_volume_label(key: &str) -> Option<String> {
        let wide = to_wide(key);
        let mut buf = [0u16; VOLUME_NAME_BUF_LEN];
        let mut old_mode = 0u32;
        // SAFETY: `old_mode` is a valid, properly sized output for
        // `SetThreadErrorMode`'s second argument; `SEM_FAILCRITICALERRORS` is
        // a valid mode flag. This call has no further preconditions.
        unsafe {
            SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut old_mode);
        }
        // SAFETY: `wide` is a valid, NUL-terminated wide string kept alive
        // for the whole call; `buf` is a valid `[u16; 261]` buffer and its
        // length is passed as `nVolumeNameSize`, matching 5.18 step 4; the
        // five remaining output pointers are all null, which
        // `GetVolumeInformationW` accepts ("the caller does not need this
        // information").
        let result = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: restores the error mode this same thread had before the
        // call above, as `SetThreadErrorMode`'s own contract calls for;
        // `lpOldMode` is allowed to be null since this call's own previous
        // mode is not needed.
        unsafe {
            SetThreadErrorMode(old_mode, std::ptr::null_mut());
        }
        if result == 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    // --- clean_label ----------------------------------------------------

    #[test]
    fn clean_label_examples() {
        assert_eq!(clean_label("Data"), Some("Data".to_string()));
        assert_eq!(clean_label("  Data  "), Some("Data".to_string()));
        assert_eq!(
            clean_label("DATA       "), // "DATA" followed by seven spaces
            Some("DATA".to_string())
        );
        assert_eq!(clean_label("Da\tta"), Some("Data".to_string()));
        assert_eq!(clean_label(""), None);
        assert_eq!(clean_label("   "), None);
        assert_eq!(clean_label("\u{0}"), None);
        assert_eq!(clean_label("Žilina 2"), Some("Žilina 2".to_string()));
    }

    // --- drive_key --------------------------------------------------------

    #[test]
    fn drive_key_examples() {
        for text in [r"C:\", "c:\\", "C:", "c:/"] {
            assert_eq!(
                drive_key(Path::new(text)),
                Some("C:\\".to_string()),
                "{text:?} should normalize to C:\\"
            );
        }
        assert_eq!(drive_key(Path::new(r"\\server\share\")), None);
        assert_eq!(drive_key(Path::new(r"C:\Windows")), None);
        assert_eq!(drive_key(Path::new("relative")), None);
        assert_eq!(drive_key(Path::new(r"1:\")), None);
    }

    // --- VolumeLabels with a fake lookup -----------------------------------

    /// A fake [`LabelLookup`] (5.18/T108's own test seam): answers come from
    /// `answers` (keyed by [`drive_key`]), every call is recorded in `calls`
    /// *before* any blocking (so a blocked call still counts as "called",
    /// matching F31.9's wording), and `gated_key`'s call blocks on `gate`
    /// until a test opens it - every other key is answered at once.
    fn fake_lookup(
        answers: HashMap<String, Option<String>>,
        calls: Arc<Mutex<Vec<String>>>,
        gated_key: Option<String>,
        gate: Arc<(Mutex<bool>, Condvar)>,
    ) -> LabelLookup {
        Arc::new(move |root: &Path| {
            let key = drive_key(root).expect("fake lookup only called with a valid drive_key");
            calls.lock().expect("calls").push(key.clone());
            if gated_key.as_deref() == Some(key.as_str()) {
                let (is_open, condvar) = &*gate;
                let mut open = is_open.lock().expect("gate");
                while !*open {
                    open = condvar.wait(open).expect("gate wait");
                }
            }
            answers.get(&key).cloned().flatten()
        })
    }

    /// An ungated fake lookup - every key answers at once.
    fn fake_lookup_unblocked(
        answers: HashMap<String, Option<String>>,
        calls: Arc<Mutex<Vec<String>>>,
    ) -> LabelLookup {
        fake_lookup(
            answers,
            calls,
            None,
            Arc::new((Mutex::new(false), Condvar::new())),
        )
    }

    fn counting_repaint() -> (Arc<dyn Fn() + Send + Sync>, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        (
            Arc::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }),
            count,
        )
    }

    fn open_gate(gate: &Arc<(Mutex<bool>, Condvar)>) {
        let (is_open, condvar) = &**gate;
        *is_open.lock().expect("gate") = true;
        condvar.notify_all();
    }

    /// Polls `labels` until `!labels.waiting()`, or panics once `deadline`
    /// has passed - never a fixed sleep (5.12's "Test seam" approach).
    fn wait_until_ready(labels: &mut VolumeLabels, deadline: Duration) {
        let start = Instant::now();
        while labels.waiting() {
            if start.elapsed() > deadline {
                panic!("volume labels did not answer within {deadline:?}");
            }
            labels.poll();
            std::thread::yield_now();
        }
    }

    /// Waits (with a deadline, not a fixed sleep) until `count` reaches at
    /// least `target`.
    fn wait_until_count(count: &Arc<AtomicUsize>, target: usize, deadline: Duration) {
        let start = Instant::now();
        while count.load(Ordering::SeqCst) < target {
            if start.elapsed() > deadline {
                panic!(
                    "count only reached {} of {target} within {deadline:?}",
                    count.load(Ordering::SeqCst)
                );
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn disabled_refresh_calls_nothing_and_label_is_always_none() {
        let mut labels = VolumeLabels::disabled();
        assert!(!labels.is_enabled());
        labels.refresh(&[PathBuf::from(r"C:\")]);
        assert_eq!(labels.label(Path::new(r"C:\")), None);
        assert!(!labels.waiting());
        assert!(!labels.poll());
    }

    #[test]
    fn refresh_of_four_drives_calls_the_lookup_four_times_and_caches_cleaned_answers() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut answers = HashMap::new();
        answers.insert("C:\\".to_string(), Some("Windows".to_string()));
        answers.insert("D:\\".to_string(), Some(String::new())); // empty
        answers.insert("E:\\".to_string(), Some("  Backup  ".to_string()));
        answers.insert("F:\\".to_string(), None); // failed lookup
        let lookup = fake_lookup_unblocked(answers, calls.clone());
        let (repaint, repaint_count) = counting_repaint();
        let mut labels = VolumeLabels::new(lookup, repaint);

        let drives = vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
            PathBuf::from(r"F:\"),
        ];
        labels.refresh(&drives);
        wait_until_ready(&mut labels, Duration::from_secs(5));
        wait_until_count(&repaint_count, 4, Duration::from_secs(5));

        assert_eq!(labels.label(Path::new(r"C:\")), Some("Windows"));
        assert_eq!(
            labels.label(Path::new(r"D:\")),
            None,
            "an empty label is no label"
        );
        assert_eq!(labels.label(Path::new(r"E:\")), Some("Backup"));
        assert_eq!(
            labels.label(Path::new(r"F:\")),
            None,
            "a failed lookup is no label"
        );
        assert_eq!(calls.lock().expect("calls").len(), 4);
    }

    #[test]
    fn a_second_refresh_while_one_drive_is_blocked_asks_only_the_other_three_again() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut answers = HashMap::new();
        answers.insert("C:\\".to_string(), Some("Windows".to_string()));
        answers.insert("D:\\".to_string(), Some(String::new()));
        answers.insert("E:\\".to_string(), Some("  Backup  ".to_string()));
        answers.insert("F:\\".to_string(), Some("Win11".to_string()));
        let lookup = fake_lookup(
            answers,
            calls.clone(),
            Some("F:\\".to_string()),
            gate.clone(),
        );
        let (repaint, repaint_count) = counting_repaint();
        let mut labels = VolumeLabels::new(lookup, repaint);

        let drives = vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
            PathBuf::from(r"F:\"),
        ];
        labels.refresh(&drives);
        // Wait for all four lookups to have been called (F's call happens
        // too, it just blocks before answering).
        let deadline = Duration::from_secs(5);
        let start = Instant::now();
        while calls.lock().expect("calls").len() < 4 {
            if start.elapsed() > deadline {
                panic!("not every drive's lookup was called");
            }
            std::thread::yield_now();
        }
        // C, D and E answer; F stays pending. `repaint` only fires after an
        // answer is actually sent, so waiting for 3 repaints (rather than
        // polling until one specific drive's label shows up) is a reliable
        // proxy for "C, D and E have all sent their answers" - unlike
        // checking one drive's label, which can observe C before D or E
        // have actually answered.
        wait_until_count(&repaint_count, 3, deadline);
        assert!(labels.poll(), "C, D and E have all sent their answers");
        assert!(labels.waiting(), "F: is still pending");
        assert_eq!(labels.label(Path::new(r"F:\")), None);

        // Second refresh, F still blocked: only C, D, E are asked again.
        labels.refresh(&drives);
        let start = Instant::now();
        while calls.lock().expect("calls").len() < 7 {
            if start.elapsed() > deadline {
                panic!(
                    "expected 7 calls (C,D,E x2, F x1), got {}",
                    calls.lock().expect("calls").len()
                );
            }
            labels.poll();
            std::thread::yield_now();
        }
        assert_eq!(calls.lock().expect("calls").len(), 7);
        assert!(labels.waiting(), "F: is still pending, asked only once");
        assert_eq!(labels.label(Path::new(r"C:\")), Some("Windows"));

        open_gate(&gate);
        wait_until_ready(&mut labels, deadline);
        assert_eq!(labels.label(Path::new(r"F:\")), Some("Win11"));
        assert_eq!(
            calls.lock().expect("calls").len(),
            7,
            "F: was not asked a second time"
        );
    }

    #[test]
    fn refresh_with_a_shorter_list_forgets_the_missing_drives_answer() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut answers = HashMap::new();
        answers.insert("C:\\".to_string(), Some("Windows".to_string()));
        answers.insert("D:\\".to_string(), Some("Data".to_string()));
        answers.insert("E:\\".to_string(), Some("Backup".to_string()));
        let lookup = fake_lookup_unblocked(answers, calls.clone());
        let (repaint, _count) = counting_repaint();
        let mut labels = VolumeLabels::new(lookup, repaint);

        let full = vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
        ];
        labels.refresh(&full);
        wait_until_ready(&mut labels, Duration::from_secs(5));
        assert_eq!(labels.label(Path::new(r"E:\")), Some("Backup"));
        assert_eq!(calls.lock().expect("calls").len(), 3);

        let shorter = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        labels.refresh(&shorter);
        assert_eq!(
            labels.label(Path::new(r"E:\")),
            None,
            "E: is forgotten: it is not in the freshly read list"
        );
        wait_until_ready(&mut labels, Duration::from_secs(5));
        assert_eq!(calls.lock().expect("calls").len(), 5, "C and D asked again");

        // The same (shorter) list again forgets nothing further.
        labels.refresh(&shorter);
        wait_until_ready(&mut labels, Duration::from_secs(5));
        assert_eq!(labels.label(Path::new(r"C:\")), Some("Windows"));
        assert_eq!(labels.label(Path::new(r"D:\")), Some("Data"));
    }

    #[test]
    fn refresh_and_poll_return_at_once_while_a_lookup_is_blocked() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut answers = HashMap::new();
        answers.insert("C:\\".to_string(), Some("Windows".to_string()));
        let lookup = fake_lookup(
            answers,
            calls.clone(),
            Some("C:\\".to_string()),
            gate.clone(),
        );
        let (repaint, _count) = counting_repaint();
        let mut labels = VolumeLabels::new(lookup, repaint);

        let start = Instant::now();
        labels.refresh(&[PathBuf::from(r"C:\")]);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "refresh() must never block"
        );

        let start = Instant::now();
        let got = labels.poll();
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "poll() must never block"
        );
        assert!(!got, "nothing has arrived yet");
        assert!(labels.waiting());

        open_gate(&gate);
        wait_until_ready(&mut labels, Duration::from_secs(5));
    }

    #[test]
    fn poll_returns_false_when_nothing_arrived_and_true_when_something_did() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut answers = HashMap::new();
        answers.insert("C:\\".to_string(), Some("Windows".to_string()));
        let lookup = fake_lookup_unblocked(answers, calls);
        let (repaint, _count) = counting_repaint();
        let mut labels = VolumeLabels::new(lookup, repaint);

        assert!(!labels.poll(), "nothing requested yet");
        labels.refresh(&[PathBuf::from(r"C:\")]);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if labels.poll() {
                break;
            }
            if Instant::now() > deadline {
                panic!("poll never returned true");
            }
            std::thread::yield_now();
        }
        assert!(!labels.waiting());
        assert!(!labels.poll(), "already drained");
    }

    #[test]
    fn an_answer_that_arrives_after_its_drive_was_forgotten_is_still_stored() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut answers = HashMap::new();
        answers.insert("D:\\".to_string(), Some("Data".to_string()));
        let lookup = fake_lookup(answers, calls, Some("D:\\".to_string()), gate.clone());
        let (repaint, _count) = counting_repaint();
        let mut labels = VolumeLabels::new(lookup, repaint);

        labels.refresh(&[PathBuf::from(r"D:\")]);
        // D: is dropped from the freshly read list while its lookup is
        // still pending.
        labels.refresh(&[PathBuf::from(r"C:\")]);
        assert_eq!(labels.label(Path::new(r"D:\")), None);
        assert!(labels.waiting(), "D:'s lookup is not cancelled");

        open_gate(&gate);
        wait_until_ready(&mut labels, Duration::from_secs(5));
        assert_eq!(
            labels.label(Path::new(r"D:\")),
            Some("Data"),
            "the late answer is still stored even though D: was forgotten"
        );
    }

    // --- system_volume_label (Windows only) --------------------------------

    #[cfg(windows)]
    #[test]
    fn system_volume_label_smoke_test() {
        let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let root = PathBuf::from(format!("{system_drive}\\"));
        let _ = system_volume_label(&root); // must not panic; Some or None

        let existing = crate::fs::list_drives();
        let missing = (b'D'..=b'Z')
            .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
            .find(|root| !existing.contains(root));
        if let Some(missing) = missing {
            assert_eq!(system_volume_label(&missing), None);
        }

        assert_eq!(system_volume_label(Path::new(r"\\srv\share\")), None);
    }
}
