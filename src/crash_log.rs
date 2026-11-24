//! Crash log (DESIGN.md task T231; diagnostics only, no F-number - not part
//! of the reference app's observed behavior, requested directly by the user
//! during T209's manual testing to unblock a reproducible crash they had no
//! information about). A release build has no console
//! (`main.rs`'s `#![cfg_attr(not(debug_assertions), windows_subsystem =
//! "windows")]`), so a panic's message and backtrace otherwise go nowhere
//! visible outside a debugger. [`install`] is the only thing `main.rs` calls
//! - everything else here is private, exercised by this module's own tests.

use std::backtrace::Backtrace;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};

use crate::settings::default_app_dir;

/// `crash.log`'s file name, inside the folder [`log_path`] resolves.
const CRASH_LOG_FILE_NAME: &str = "crash.log";

/// [`log_path`]'s pure decision: `app_dir`'s folder
/// (`%APPDATA%\Commander` in practice, from [`default_app_dir`]) normally,
/// or `temp_dir` when `app_dir` is `None` - the same `APPDATA`-unset edge
/// case F6.9 already documents for the settings file.
fn resolve_log_path(app_dir: Option<PathBuf>, temp_dir: PathBuf) -> PathBuf {
    app_dir.unwrap_or(temp_dir).join(CRASH_LOG_FILE_NAME)
}

/// [`resolve_log_path`] fed from the real [`default_app_dir`]/
/// [`std::env::temp_dir`].
fn log_path() -> PathBuf {
    resolve_log_path(default_app_dir(), std::env::temp_dir())
}

/// A panic payload's message, decoded from a `dyn Any` that is almost always
/// a `&'static str` (`panic!("literal")`) or a `String` (`panic!("{}", ...)`/
/// a `.expect(...)` message); anything else (e.g. `panic_any` with a custom
/// payload type) falls back to a fixed placeholder rather than losing the
/// rest of the log entry or the caller having to `unwrap`/`expect` on it.
/// Shared by [`panic_message`] (the panic hook) and `panic_retry` (T263,
/// which has no `PanicHookInfo` of its own, only `catch_unwind`'s raw
/// payload), so there is exactly one safe downcast, not two hand-rolled
/// copies.
pub(crate) fn payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// A panic's message, decoded from `info.payload()` via [`payload_message`].
fn panic_message(info: &PanicHookInfo<'_>) -> String {
    payload_message(info.payload())
}

/// One log entry's text: a timestamp, the panic's message and location, and
/// a forced backtrace. Ends with a blank line so repeated entries appended
/// to the same file (crashes during one debugging session all land in the
/// same file - "append, don't truncate") stay visually separated.
fn format_entry(timestamp: &str, message: &str, location: &str, backtrace: &Backtrace) -> String {
    format!("[{timestamp}] panic at {location}: {message}\n{backtrace}\n\n")
}

/// Appends `entry` to `path`, creating both the file and its parent
/// directory if either does not exist yet (append, not truncate). The
/// directory matters on a fresh install: `%APPDATA%\Commander` is normally
/// only created inside `settings::save_to`, which may never have run yet
/// before this crashes - without `create_dir_all` here, that first crash
/// would otherwise write nothing anywhere, silently defeating the whole
/// feature. If writing to `path` still fails (e.g. a read-only folder),
/// retries once at `temp_dir().join(CRASH_LOG_FILE_NAME)` - a location that
/// is writable in practice even then. Swallows its own I/O errors either
/// way: this runs from inside a panic hook, already handling one failure,
/// so a second failure here must never itself panic or stop the
/// previously-installed hook (passed `entry`'s panic) from still running.
fn append_entry(path: &Path, entry: &str) {
    if try_append(path, entry) {
        return;
    }
    let fallback = std::env::temp_dir().join(CRASH_LOG_FILE_NAME);
    if path != fallback.as_path() {
        try_append(&fallback, entry);
    }
}

/// One attempt at [`append_entry`]'s job, reporting whether the write
/// actually succeeded so the caller can decide whether to retry elsewhere.
fn try_append(path: &Path, entry: &str) -> bool {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(mut file) => file.write_all(entry.as_bytes()).is_ok(),
        Err(_) => false,
    }
}

/// Installs the crash-log panic hook. Called once, early in `main()`.
///
/// Writes every panic's message, location and a forced backtrace
/// (`Backtrace::force_capture`, which - unlike `Backtrace::capture` - always
/// captures regardless of `RUST_BACKTRACE`, the whole point here: there is
/// no console in a release build to set that variable for) to [`log_path`],
/// then still calls whatever hook was previously installed (Rust's own
/// default hook in practice, which prints to stderr - a debug build's
/// console - so that existing behavior is unchanged).
pub fn install() {
    install_at(log_path());
}

/// [`install`]'s real body, taking the log path explicitly so this module's
/// own tests can point it at a throwaway file instead of the real
/// `%APPDATA%\Commander\crash.log`.
fn install_at(path: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = panic_message(info);
        let location = info
            .location()
            .map(|l| l.to_string())
            .unwrap_or_else(|| "<unknown location>".to_string());
        let backtrace = Backtrace::force_capture();
        let timestamp = chrono::Local::now()
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string();
        append_entry(
            &path,
            &format_entry(&timestamp, &message, &location, &backtrace),
        );
        previous(info);
    }));
}

/// Appends one short, timestamped note line to the real crash log (T263,
/// Q313): `panic_retry` uses this to record a caught panic's recovery -
/// "reopening the window (consecutive panic k of N)" or "giving up after N
/// consecutive panics" - so crash.log can tell "the process died here" apart
/// from "the app recovered here", which a bare panic entry (already written
/// by [`install`]'s hook before this ever runs) cannot do on its own.
/// Swallows its own I/O errors, like [`append_entry`] already does, since
/// this can run from the same place a just-caught panic is being handled.
pub fn note(text: &str) {
    note_at(log_path(), text);
}

/// [`note`]'s real body, taking the log path explicitly so this module's own
/// tests can point it at a throwaway file - the same split [`install`]/
/// [`install_at`] already use.
fn note_at(path: PathBuf, text: &str) {
    let timestamp = chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    append_entry(&path, &format!("[{timestamp}] {text}\n\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    /// Serializes this module's panic-hook-mutating tests only.
    /// `std::panic::set_hook`/`take_hook` are genuinely global process
    /// state, and `cargo test` otherwise runs tests in parallel threads
    /// within the same process - two of these tests racing could leave one
    /// with the wrong hook installed, or restore the wrong "previous" hook
    /// at the end.
    static HOOK_LOCK: Mutex<()> = Mutex::new(());

    /// `std::panic::take_hook`/`set_hook`'s own hook type, named here only
    /// to keep [`RestoreHookOnDrop`] under clippy's `type_complexity` limit.
    type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync>;

    /// Restores `std::panic`'s hook to `self.0` when dropped - including
    /// when dropped during unwinding, so a test that mutates the global
    /// panic hook can't leave some other test's (or no) hook installed
    /// process-wide, pointing at a since-deleted temp file, if anything
    /// between taking the original hook and the end of the test
    /// unexpectedly panics.
    struct RestoreHookOnDrop(Option<PanicHook>);

    impl Drop for RestoreHookOnDrop {
        fn drop(&mut self) {
            if let Some(hook) = self.0.take() {
                std::panic::set_hook(hook);
            }
        }
    }

    #[test]
    fn resolve_log_path_prefers_app_dir() {
        let app_dir = PathBuf::from("C:/Users/test/AppData/Roaming/Commander");
        let temp = PathBuf::from("C:/temp");
        assert_eq!(
            resolve_log_path(Some(app_dir.clone()), temp),
            app_dir.join(CRASH_LOG_FILE_NAME)
        );
    }

    #[test]
    fn resolve_log_path_falls_back_to_temp_dir_when_app_dir_is_none() {
        let temp = PathBuf::from("C:/temp");
        assert_eq!(
            resolve_log_path(None, temp.clone()),
            temp.join(CRASH_LOG_FILE_NAME)
        );
    }

    #[test]
    fn format_entry_includes_message_location_timestamp_and_backtrace() {
        let backtrace = Backtrace::force_capture();
        let entry = format_entry(
            "2024-01-01 00:00:00.000",
            "boom",
            "src/main.rs:1:2",
            &backtrace,
        );
        assert!(entry.contains("boom"));
        assert!(entry.contains("src/main.rs:1:2"));
        assert!(entry.contains("2024-01-01 00:00:00.000"));
        assert!(entry.ends_with("\n\n"));
    }

    #[test]
    fn append_entry_creates_the_file_then_appends_rather_than_truncates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(CRASH_LOG_FILE_NAME);

        append_entry(&path, "first\n");
        append_entry(&path, "second\n");

        let contents = std::fs::read_to_string(&path).expect("log file should exist");
        assert_eq!(contents, "first\nsecond\n");
    }

    #[test]
    fn append_entry_creates_a_missing_parent_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("nested").join("sub");
        let path = nested.join(CRASH_LOG_FILE_NAME);
        assert!(!nested.exists(), "the nested folder must not exist yet");

        append_entry(&path, "entry\n");

        assert!(
            nested.is_dir(),
            "append_entry must create the missing parent directory"
        );
        let contents = std::fs::read_to_string(&path).expect("log file should exist");
        assert_eq!(contents, "entry\n");
    }

    #[test]
    fn install_writes_a_panic_to_the_log_file_then_calls_the_previous_hook() {
        // Guards the whole hook-swap/panic/restore sequence below so no
        // other test running in parallel observes - or replaces - the hook
        // in between.
        let _guard = HOOK_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(CRASH_LOG_FILE_NAME);

        static PREVIOUS_HOOK_CALLED: AtomicBool = AtomicBool::new(false);
        PREVIOUS_HOOK_CALLED.store(false, Ordering::SeqCst);

        // `_restore` puts the hook that was really installed before this
        // test back once this test ends, on any path (including an early
        // panic in this test itself) - see `RestoreHookOnDrop`'s own doc
        // comment.
        let _restore = RestoreHookOnDrop(Some(std::panic::take_hook()));
        // A recording stand-in for "the previously-installed hook", so the
        // test can assert `install_at` really does call it, not just that
        // it logs.
        std::panic::set_hook(Box::new(|_| {
            PREVIOUS_HOOK_CALLED.store(true, Ordering::SeqCst);
        }));
        install_at(path.clone());

        // Panics on a throwaway thread, caught with `catch_unwind` so the
        // test binary itself does not abort.
        let thread_result =
            std::thread::spawn(|| std::panic::catch_unwind(|| panic!("T231 crash log test panic")))
                .join();
        // Restores the real hook now, before any assertion below can fail -
        // `PREVIOUS_HOOK_CALLED` is already captured by this point, so this
        // doesn't affect what's being checked. Left installed any longer,
        // a failing assertion's own panic message would go to the recorder
        // instead of stderr (with no explanation why), and the recorder
        // would keep swallowing stderr panic messages from any other test
        // that happens to run in that window.
        drop(_restore);

        assert!(
            thread_result.is_ok(),
            "the spawned thread itself must not panic"
        );
        assert!(
            thread_result.unwrap().is_err(),
            "the inner closure must have panicked"
        );

        let contents = std::fs::read_to_string(&path).expect("crash log should have been written");
        assert!(!contents.is_empty());
        assert!(contents.contains("T231 crash log test panic"));
        assert!(
            PREVIOUS_HOOK_CALLED.load(Ordering::SeqCst),
            "install_at's hook must still call the previously-installed hook"
        );
    }

    #[test]
    fn payload_message_decodes_a_str_payload() {
        let payload: &str = "boom";
        assert_eq!(payload_message(&payload), "boom");
    }

    #[test]
    fn payload_message_decodes_a_string_payload() {
        let payload: String = "boom".to_string();
        assert_eq!(payload_message(&payload), "boom");
    }

    #[test]
    fn payload_message_falls_back_for_a_non_string_payload() {
        let payload: i32 = 42;
        assert_eq!(payload_message(&payload), "<non-string panic payload>");
    }

    #[test]
    fn note_at_appends_a_timestamped_line_and_does_not_truncate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(CRASH_LOG_FILE_NAME);

        note_at(path.clone(), "first note");
        note_at(path.clone(), "second note");

        let contents = std::fs::read_to_string(&path).expect("log file should exist");
        assert!(contents.contains("first note"));
        assert!(contents.contains("second note"));
        // Both lines must still be there - appended, not overwritten by the
        // second call.
        let first_at = contents.find("first note").expect("first note present");
        let second_at = contents.find("second note").expect("second note present");
        assert!(first_at < second_at);
        assert!(contents.contains('['), "note_at must prefix a timestamp");
    }
}
