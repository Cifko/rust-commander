//! Integration tests for `settings.rs` against real temp directories, per
//! docs/DESIGN.md T21 (F6.5, F6.6, F6.8).

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use commander::settings::{
    default_app_dir, from_toml_str, load_from, save_to, to_toml_string, LoadOutcome, MatchMode,
    QuickSearchSettings, Settings, SettingsLocation,
};

// ---- F6.5: tmp + rename, directory creation --------------------------

/// `save_to` writes the file via a `.tmp` sibling and then renames it into
/// place: right after a successful call, the final file holds the exact
/// serialized text and no `.tmp` file is left behind (it was consumed by the
/// rename, not just copied).
#[test]
fn save_to_writes_via_tmp_file_then_renames() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    let settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Regex,
        },
        ..Default::default()
    };

    save_to(&path, &settings).expect("save_to");

    assert!(path.is_file(), "settings.toml must exist after save_to");
    let tmp_path = dir.path().join("settings.toml.tmp");
    assert!(
        !tmp_path.exists(),
        "the .tmp file must be gone (renamed away), not left behind"
    );
    let on_disk = fs::read_to_string(&path).expect("read settings.toml");
    assert_eq!(on_disk, to_toml_string(&settings));
}

/// A second `save_to` call replaces the previous file's contents (via
/// rename-over, not append or a leftover stale file), and still leaves no
/// `.tmp` file behind.
#[test]
fn save_to_overwrites_existing_file_via_rename() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");

    save_to(
        &path,
        &Settings {
            quick_search: QuickSearchSettings {
                mode: MatchMode::Prefix,
            },
            ..Default::default()
        },
    )
    .expect("first save_to");
    save_to(
        &path,
        &Settings {
            quick_search: QuickSearchSettings {
                mode: MatchMode::Substring,
            },
            ..Default::default()
        },
    )
    .expect("second save_to");

    let loaded = from_toml_str(&fs::read_to_string(&path).expect("read")).expect("parse");
    assert_eq!(loaded.quick_search.mode, MatchMode::Substring);
    assert!(!dir.path().join("settings.toml.tmp").exists());
}

/// F6.5: "The folder is created on the first save." `save_to`'s target
/// directory (several levels deep, none of which exist yet) is created as
/// part of the call.
#[test]
fn save_to_creates_missing_parent_directories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir
        .path()
        .join("a")
        .join("b")
        .join("c")
        .join("settings.toml");
    assert!(!path.parent().expect("has parent").exists());

    save_to(&path, &Settings::default()).expect("save_to");

    assert!(path.is_file());
    assert!(path.parent().expect("has parent").is_dir());
}

/// F6.15: if `save_to` fails partway (here: the rename fails because `path`
/// is already an existing directory, which Windows will not let a file be
/// renamed over), the `.tmp` file is cleaned up rather than left behind.
#[test]
fn save_to_removes_tmp_file_when_rename_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::create_dir(&path).expect("create a directory at the destination path");
    let tmp_path = dir.path().join("settings.toml.tmp");

    let result = save_to(&path, &Settings::default());

    assert!(
        result.is_err(),
        "save_to must fail when the destination is an existing directory"
    );
    assert!(
        !tmp_path.exists(),
        "the .tmp file must be cleaned up after a failed rename, not left behind"
    );
}

/// F6.5/F6.15: if the write-and-sync step itself fails - here, because
/// `settings.toml.tmp` is already an existing directory, so `File::create`
/// cannot open it for writing - `save_to` returns an error (distinct from
/// `save_to_removes_tmp_file_when_rename_fails` above, which fails later, at
/// the rename step) and never creates the destination file.
#[test]
fn save_to_fails_when_write_and_sync_step_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    let tmp_path = dir.path().join("settings.toml.tmp");
    fs::create_dir(&tmp_path).expect("create a directory at the .tmp path");

    let result = save_to(&path, &Settings::default());

    assert!(
        result.is_err(),
        "save_to must fail when the .tmp path is an existing directory"
    );
    assert!(
        !path.exists(),
        "the destination file must not be created when the write-and-sync step fails"
    );
}

// ---- F6.6: missing, invalid TOML, bad mode value, unknown key, partial file

/// A nonexistent settings file loads as `Missing`, not an error.
#[test]
fn load_from_missing_file_is_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");

    assert_eq!(load_from(&path), LoadOutcome::Missing);
}

/// Malformed TOML (not valid syntax at all) loads as `Invalid` with a
/// non-empty reason, never panics.
#[test]
fn load_from_malformed_toml_is_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "this is not [valid toml").expect("write");

    match load_from(&path) {
        LoadOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// A `mode` value that isn't one of `prefix`/`substring`/`regex` is invalid
/// TOML for `Settings` (F6.6's "holding an invalid value" case), even though
/// the file is syntactically well-formed TOML.
#[test]
fn load_from_bad_mode_value_is_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "[quick_search]\nmode = \"sideways\"\n").expect("write");

    match load_from(&path) {
        LoadOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// F6.6: "Unknown keys are ignored." An unknown top-level key alongside a
/// known section, and an unknown key inside `[quick_search]` itself, must
/// both load successfully (not `Invalid`) with the known values applied.
#[test]
fn load_from_unknown_keys_are_ignored_not_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(
        &path,
        "totally_unknown_section = 1\n\n[quick_search]\nmode = \"substring\"\nfoo = \"bar\"\n",
    )
    .expect("write");

    match load_from(&path) {
        LoadOutcome::Loaded(settings) => {
            assert_eq!(settings.quick_search.mode, MatchMode::Substring);
        }
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F6.6's own example: "a file with only `[quick_search]\nmode = \"regex\"`
/// loads as mode Regex with every other setting at its default." - including
/// `theme` (F9, T28), which is at its default here too since `expected` is
/// built from `Settings::default()`.
#[test]
fn partial_file_loads_with_missing_keys_at_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "[quick_search]\nmode = \"regex\"\n").expect("write");

    match load_from(&path) {
        LoadOutcome::Loaded(settings) => {
            let mut expected = Settings::default();
            expected.quick_search.mode = MatchMode::Regex;
            assert_eq!(settings, expected);
        }
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// A genuinely corrupt/partial file - here, TOML truncated mid-table so the
/// last line is not a complete key/value pair - is invalid, not silently
/// accepted or defaulted.
#[test]
fn genuinely_corrupt_partial_file_is_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "[quick_search]\nmode =").expect("write");

    match load_from(&path) {
        LoadOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

// ---- F6.8: round trip --------------------------------------------------

/// Saving any `Settings` value and loading it back gives an equal value.
#[test]
fn round_trip_save_then_load_gives_equal_settings() {
    for mode in [MatchMode::Prefix, MatchMode::Substring, MatchMode::Regex] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.toml");
        let settings = Settings {
            quick_search: QuickSearchSettings { mode },
            ..Default::default()
        };

        save_to(&path, &settings).expect("save_to");

        match load_from(&path) {
            LoadOutcome::Loaded(loaded) => assert_eq!(loaded, settings, "mode={mode:?}"),
            other => panic!("expected Loaded, got {other:?} for mode={mode:?}"),
        }
    }
}

/// Round trip also holds through the string functions directly (without
/// touching the file system), for the default value specifically.
#[test]
fn round_trip_via_toml_string_functions() {
    let settings = Settings::default();
    let text = to_toml_string(&settings);
    let parsed = from_toml_str(&text).expect("from_toml_str");
    assert_eq!(parsed, settings);
}

// ---- F6.9: default_app_dir / SettingsLocation::in_app_dir ------------

/// `cargo test` runs every `#[test]` fn in this file on a shared pool of
/// threads within one process, but `APPDATA` is a process-wide environment
/// variable, so the one test below that reads and writes it takes this lock
/// for its whole body. No other test in this file touches `APPDATA`, so this
/// is (today) only a safeguard against a future test doing so without
/// noticing the shared, mutable, process-global state; it costs nothing
/// since there is no contention.
static APPDATA_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Restores the `APPDATA` environment variable to whatever it was before a
/// test that holds this guard changed it, including when that test panics
/// (e.g. from a failed `assert_eq!`), so a panic in one run can never leak a
/// test-chosen `APPDATA` value into later test runs that share this process.
struct AppDataEnvGuard {
    original: Option<std::ffi::OsString>,
}

impl AppDataEnvGuard {
    fn capture() -> Self {
        Self {
            original: std::env::var_os("APPDATA"),
        }
    }
}

impl Drop for AppDataEnvGuard {
    fn drop(&mut self) {
        match &self.original {
            Some(value) => std::env::set_var("APPDATA", value),
            None => std::env::remove_var("APPDATA"),
        }
    }
}

/// F6.9/F6.10: `default_app_dir` is `Some(<APPDATA>\Commander)` when
/// `APPDATA` is set, and `None` when it is not (the "APPDATA is not set"
/// edge case), reflecting the environment variable at call time rather than
/// some cached value. This also ties `default_app_dir` together with
/// `SettingsLocation::in_app_dir`/`file` end to end (not just each in
/// isolation): the composed location's `file()` is `<APPDATA>\Commander\
/// settings.toml`.
#[test]
fn default_app_dir_reflects_appdata_env_var_at_call_time() {
    let _lock = APPDATA_ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = AppDataEnvGuard::capture();

    std::env::set_var("APPDATA", r"C:\Users\test\AppData\Roaming");
    let app_dir = default_app_dir();
    assert_eq!(
        app_dir,
        Some(PathBuf::from(r"C:\Users\test\AppData\Roaming\Commander"))
    );
    let loc = SettingsLocation::in_app_dir(app_dir.expect("APPDATA was just set"));
    assert_eq!(
        loc.file(),
        PathBuf::from(r"C:\Users\test\AppData\Roaming\Commander\settings.toml")
    );

    std::env::remove_var("APPDATA");
    assert_eq!(
        default_app_dir(),
        None,
        "default_app_dir must be None once APPDATA is unset"
    );
}
