//! T231 (diagnostics, no F-number) end-to-end checks for
//! `commander::crash_log`.
//!
//! `src/crash_log.rs`'s own unit tests already cover `resolve_log_path`,
//! `format_entry`, `append_entry`'s parent-directory creation, and
//! `install_at` calling the previous hook - all exercised via
//! `std::panic::catch_unwind` *inside this same test binary's process*.
//! What that can't prove is T231's actual real-world promise: that a
//! genuinely crashing process - one where nothing downstream ever catches
//! the panic - still leaves a `crash.log` behind after it exits. This file
//! proves that by re-executing this very test binary as a real child OS
//! process (`std::env::current_exe()`), filtered (`--exact`) to run just
//! one of the two tests below, with `APPDATA` overridden to a throwaway
//! temp directory so neither test ever touches the real
//! `%APPDATA%\Commander\crash.log`.
//!
//! Both tests double as both "child" and "parent" depending on whether
//! `ROLE_VAR` is set in their own process's environment: unset (a normal
//! `cargo test` run), they spawn the child and make assertions about what
//! it left behind; set (only ever true inside the spawned child, which
//! `run_child` always filters to exactly one test), they just install the
//! real hook and panic for real.

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};

/// Sentinel env var name: unset means "this is a normal `cargo test` run,
/// act as the parent"; set (to any value) means "this process is the
/// child `run_child` spawned, act as the child".
const ROLE_VAR: &str = "CRASH_LOG_E2E_ROLE";

/// Spawns this same test binary as a child process via
/// `std::env::current_exe()`, filtered with `--exact` to `test_name` only
/// so the child never also re-runs (and re-spawns) the other test in this
/// file, with `envs` applied on top of the parent's own environment.
/// Returns the child's exit status once it has fully exited.
fn run_child(test_name: &str, envs: &[(&str, &str)]) -> ExitStatus {
    let exe = env::current_exe().expect("current_exe() should resolve inside `cargo test`");
    let mut cmd = Command::new(exe);
    cmd.args([test_name, "--exact", "--nocapture", "--test-threads=1"]);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.status()
        .expect("spawning this test binary as a child process should succeed")
}

/// Proves T231's primary path for real: a genuine panic, in a genuine
/// separate OS process, with the real `install()` hook installed (the
/// same call `main.rs` makes), leaves a `crash.log` under
/// `<APPDATA>\Commander` containing that panic's message, location and a
/// non-trivial backtrace - then still lets the process exit non-zero, same
/// as an uninstrumented panic would.
#[test]
fn install_writes_a_real_crash_log_from_a_genuinely_separate_os_process() {
    const MARKER: &str =
        "T231 e2e marker: install_writes_a_real_crash_log_from_a_genuinely_separate_os_process";

    if env::var_os(ROLE_VAR).is_some() {
        // Child role: install the real hook and panic for real. Nothing
        // here catches this - the installed hook, not `catch_unwind`, is
        // what writes the log entry.
        commander::crash_log::install();
        panic!("{MARKER}");
    }

    // Parent role: a fresh, throwaway `%APPDATA%` so this can never land
    // in the real `%APPDATA%\Commander\crash.log`.
    let app_data_dir = tempfile::tempdir().expect("tempdir");

    let status = run_child(
        "install_writes_a_real_crash_log_from_a_genuinely_separate_os_process",
        &[
            (ROLE_VAR, "1"),
            (
                "APPDATA",
                app_data_dir
                    .path()
                    .to_str()
                    .expect("tempdir path should be valid UTF-8"),
            ),
        ],
    );

    assert!(
        !status.success(),
        "a child process that panics with nothing catching it must exit non-zero, \
         same as it would with no crash-log hook installed at all"
    );

    let log_path = app_data_dir.path().join("Commander").join("crash.log");
    let contents = std::fs::read_to_string(&log_path).unwrap_or_else(|e| {
        panic!("expected a crash log to exist at {log_path:?} after the child panicked: {e}")
    });

    assert!(
        contents.contains(MARKER),
        "crash.log should contain the panic's own message, got:\n{contents}"
    );
    assert!(
        contents.contains("crash_log_t231_e2e.rs"),
        "crash.log's location should point at this test file's own panic! call site, got:\n{contents}"
    );
    assert!(
        contents.matches('\n').count() > 5,
        "crash.log's entry should be more than just one line - a timestamp+location+message \
         line plus a genuine multi-line backtrace (Backtrace::force_capture, not just a one-line \
         \"disabled backtrace\" placeholder), got:\n{contents}"
    );
}

/// A regular file standing in for a directory, restored to whatever it was
/// (or removed, if it did not exist) when dropped - including on an early
/// return from a failed assertion - so a test that deliberately makes
/// `append_entry`'s fallback branch fire can never permanently change the
/// one piece of real, shared system state it has to touch to prove that
/// branch is reachable at all: `std::env::temp_dir()`'s own `crash.log`
/// (that path is hard-coded in production code, not overridable, so there
/// is no throwaway substitute for it here).
struct RestoreSystemTempCrashLog {
    path: PathBuf,
    original: Option<Vec<u8>>,
}

impl RestoreSystemTempCrashLog {
    fn capture(path: PathBuf) -> Self {
        let original = std::fs::read(&path).ok();
        Self { path, original }
    }
}

impl Drop for RestoreSystemTempCrashLog {
    fn drop(&mut self) {
        match &self.original {
            Some(bytes) => {
                let _ = std::fs::write(&self.path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// Proves `append_entry`'s documented second attempt - retrying at
/// `temp_dir().join("crash.log")" when the primary write fails - is
/// actually reachable, not just plausible-looking, by making the primary
/// write fail in a way that touches no real system state: `APPDATA` is
/// pointed at a plain file (inside a throwaway tempdir) standing where a
/// directory needs to be, so `default_app_dir()` resolves to a path
/// through that file, and neither `create_dir_all` nor `OpenOptions::open`
/// can ever succeed there. The one real, shared location this still has to
/// touch to observe the fallback - the system temp dir's own `crash.log` -
/// is captured and restored by `RestoreSystemTempCrashLog` either way.
#[test]
fn append_entry_falls_back_to_the_system_temp_dir_when_the_appdata_folder_cannot_be_created() {
    const MARKER: &str = "T231 e2e marker: append_entry_falls_back_to_the_system_temp_dir_when_the_appdata_folder_cannot_be_created";

    if env::var_os(ROLE_VAR).is_some() {
        commander::crash_log::install();
        panic!("{MARKER}");
    }

    let scratch = tempfile::tempdir().expect("tempdir");
    // Stands where `APPDATA` would normally point. `default_app_dir()`
    // then resolves to `<blocker>/Commander` - a path through a file, not
    // a directory - so the primary write can never succeed, no matter what
    // else is true on this machine.
    let blocker = scratch.path().join("blocker_not_a_directory");
    std::fs::write(&blocker, b"not a directory").expect("write blocker file");

    let system_temp_log = std::env::temp_dir().join("crash.log");
    let guard = RestoreSystemTempCrashLog::capture(system_temp_log.clone());

    let status = run_child(
        "append_entry_falls_back_to_the_system_temp_dir_when_the_appdata_folder_cannot_be_created",
        &[
            (ROLE_VAR, "1"),
            (
                "APPDATA",
                blocker
                    .to_str()
                    .expect("tempdir path should be valid UTF-8"),
            ),
        ],
    );
    assert!(
        !status.success(),
        "a child process that panics with nothing catching it must exit non-zero"
    );

    // The primary path must genuinely be unreachable here, or this test
    // would not actually be exercising the fallback branch at all.
    let primary_path = blocker.join("Commander").join("crash.log");
    assert!(
        !primary_path.exists(),
        "a file can never contain a child directory - if this exists, \
         the test's own premise (a path through a file) is broken, not just the fallback"
    );

    let contents = std::fs::read_to_string(&system_temp_log).unwrap_or_else(|e| {
        panic!(
            "expected append_entry's fallback to have written {system_temp_log:?}: {e}\n\
             (if the system temp dir happens to be read-only on this machine, that would \
             also explain this - see this test's own doc comment)"
        )
    });
    assert!(
        contents.contains(MARKER),
        "the system temp dir's crash.log should contain this test's own panic message \
         (appended after whatever, if anything, was already in that file - restored by \
         `RestoreSystemTempCrashLog` once this test ends), got:\n{contents}"
    );

    drop(guard);
}
