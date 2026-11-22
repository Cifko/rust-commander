//! Integration tests for `settings.rs` against real temp directories, per
//! docs/DESIGN.md T21 (F6.5, F6.6, F6.8) and T31 (F6.12-F6.16, the Q22
//! "movable settings file" decision).

use std::fs;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use commander::settings::{
    default_app_dir, from_toml_str, load_from, move_settings, parse_folder_text,
    read_location_file, same_folder, save_to, sync_location_file, to_toml_string, BookmarkSettings,
    CommandHistorySettings, DriveSelector, GeneralSettings, LoadOutcome, LocationOutcome,
    MatchMode, PackSettings, PanelSettings, ProgramSettings, QuickSearchSettings, Settings,
    SettingsLocation, WindowSettings, COMMAND_HISTORY_CAP, LOCATION_FILE_NAME, SETTINGS_FILE_NAME,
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
#[cfg(windows)]
static APPDATA_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Restores the `APPDATA` environment variable to whatever it was before a
/// test that holds this guard changed it, including when that test panics
/// (e.g. from a failed `assert_eq!`), so a panic in one run can never leak a
/// test-chosen `APPDATA` value into later test runs that share this process.
#[cfg(windows)]
struct AppDataEnvGuard {
    original: Option<std::ffi::OsString>,
}

#[cfg(windows)]
impl AppDataEnvGuard {
    fn capture() -> Self {
        Self {
            original: std::env::var_os("APPDATA"),
        }
    }
}

#[cfg(windows)]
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
#[cfg(windows)]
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

// ---- F6.9/F23.12 (later pass, T73): default_app_dir / parse_folder_text
// off Windows - same env-var-lock-and-restore pattern as `APPDATA_ENV_LOCK`/
// `AppDataEnvGuard` above, for `HOME`/`XDG_CONFIG_HOME` instead.

#[cfg(unix)]
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(unix)]
struct EnvVarGuard {
    name: &'static str,
    original: Option<std::ffi::OsString>,
}

#[cfg(unix)]
impl EnvVarGuard {
    fn capture(name: &'static str) -> Self {
        Self {
            name,
            original: std::env::var_os(name),
        }
    }
}

#[cfg(unix)]
impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match &self.original {
            Some(value) => std::env::set_var(self.name, value),
            None => std::env::remove_var(self.name),
        }
    }
}

/// F23.12: on Linux, `default_app_dir` is `$XDG_CONFIG_HOME/commander` when
/// that variable is set (and non-empty).
#[cfg(target_os = "linux")]
#[test]
fn default_app_dir_uses_xdg_config_home_when_set() {
    let _lock = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore_xdg = EnvVarGuard::capture("XDG_CONFIG_HOME");
    let _restore_home = EnvVarGuard::capture("HOME");

    std::env::set_var("XDG_CONFIG_HOME", "/home/test/.config");
    std::env::set_var("HOME", "/home/test");
    assert_eq!(
        default_app_dir(),
        Some(PathBuf::from("/home/test/.config/commander"))
    );
}

/// F23.12: on Linux, `default_app_dir` falls back to `~/.config/commander`
/// when `XDG_CONFIG_HOME` is not set (or empty).
#[cfg(target_os = "linux")]
#[test]
fn default_app_dir_falls_back_to_dot_config_when_xdg_config_home_is_unset() {
    let _lock = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore_xdg = EnvVarGuard::capture("XDG_CONFIG_HOME");
    let _restore_home = EnvVarGuard::capture("HOME");

    std::env::remove_var("XDG_CONFIG_HOME");
    std::env::set_var("HOME", "/home/test");
    assert_eq!(
        default_app_dir(),
        Some(PathBuf::from("/home/test/.config/commander"))
    );

    std::env::set_var("XDG_CONFIG_HOME", "");
    assert_eq!(
        default_app_dir(),
        Some(PathBuf::from("/home/test/.config/commander")),
        "an empty XDG_CONFIG_HOME must be treated the same as unset"
    );
}

/// F23.12: on macOS, `default_app_dir` is
/// `~/Library/Application Support/Commander`. This pass has no Mac to run
/// it on (the task report records that as an accepted gap); it is written
/// now so a later macOS pass starts from a real check, not a blind spot.
#[cfg(target_os = "macos")]
#[test]
fn default_app_dir_uses_library_application_support_on_macos() {
    let _lock = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore_home = EnvVarGuard::capture("HOME");

    std::env::set_var("HOME", "/Users/test");
    assert_eq!(
        default_app_dir(),
        Some(PathBuf::from(
            "/Users/test/Library/Application Support/Commander"
        ))
    );
}

/// F23.12: off Windows, `parse_folder_text` accepts any absolute path (no
/// drive-letter concept), and an empty/whitespace-only text still means the
/// app folder.
#[cfg(unix)]
#[test]
fn parse_folder_text_off_windows_accepts_any_absolute_path() {
    let app_dir = PathBuf::from("/home/me/.config/commander");
    assert_eq!(parse_folder_text("", &app_dir), Ok(app_dir.clone()));
    assert_eq!(parse_folder_text("   ", &app_dir), Ok(app_dir.clone()));
    assert_eq!(
        parse_folder_text("/home/me/settings", &app_dir),
        Ok(PathBuf::from("/home/me/settings"))
    );
}

/// F23.12: off Windows, a relative folder text is rejected with the F23.12
/// message (no drive letter in the example, unlike the Windows wording).
#[cfg(unix)]
#[test]
fn parse_folder_text_off_windows_rejects_a_relative_path_with_the_f23_12_message() {
    let app_dir = PathBuf::from("/home/me/.config/commander");
    assert_eq!(
        parse_folder_text("relative/path", &app_dir),
        Err("Settings folder must be an absolute path, such as /home/me/settings".to_string())
    );
}

// ---- T31 (F6.12-F6.16, Q22): the movable settings file -------------------

// ---- same_folder / parse_folder_text (F6.14, F6.15 step 1) --------------

/// F6.14's own example: `D:\Cfg\` and `d:\cfg` are the same folder (equal
/// after trimming, dropping one trailing `\`, and comparing
/// case-insensitively).
#[cfg(windows)]
#[test]
fn same_folder_f6_14_example_matches_despite_case_and_trailing_slash() {
    assert!(same_folder(Path::new(r"D:\Cfg\"), Path::new(r"d:\cfg"),));
}

/// `same_folder` is not merely "same length prefix": a folder is not the
/// same as one of its own subfolders, and unrelated folders are not equal
/// either.
#[test]
fn same_folder_distinguishes_unrelated_and_nested_folders() {
    assert!(!same_folder(Path::new(r"D:\Cfg"), Path::new(r"D:\Cfg\Sub")));
    assert!(!same_folder(Path::new(r"D:\Cfg"), Path::new(r"D:\Other")));
    // Only one trailing `\` is dropped, so two are not the same as none.
    assert!(!same_folder(Path::new(r"D:\Cfg\\"), Path::new(r"D:\Cfg")));
}

/// F6.12: "An empty or whitespace-only field means the app folder."
#[test]
fn parse_folder_text_empty_or_whitespace_means_app_dir() {
    let app_dir = PathBuf::from(r"C:\Users\me\AppData\Roaming\Commander");
    assert_eq!(parse_folder_text("", &app_dir), Ok(app_dir.clone()));
    assert_eq!(parse_folder_text("   ", &app_dir), Ok(app_dir.clone()));
    assert_eq!(parse_folder_text("\t\n", &app_dir), Ok(app_dir));
}

/// F6.15 step 1's own example: an absolute path with a drive letter (like
/// `D:\Settings`) parses successfully - trimmed, and even with a trailing
/// backslash.
#[cfg(windows)]
#[test]
fn parse_folder_text_absolute_drive_path_is_ok() {
    let app_dir = PathBuf::from(r"C:\Users\me\AppData\Roaming\Commander");
    assert_eq!(
        parse_folder_text(r"D:\Settings", &app_dir),
        Ok(PathBuf::from(r"D:\Settings"))
    );
    assert_eq!(
        parse_folder_text("  D:\\Settings\\  ", &app_dir),
        Ok(PathBuf::from(r"D:\Settings\"))
    );
}

/// F6.15 step 1's own counter-examples: `cfg` (relative), `\cfg` (rooted but
/// no drive), `D:cfg` (drive-relative, not absolute) and `\\server\share\cfg`
/// (a UNC path, no drive letter) are all rejected with the exact F6.15 step 1
/// wording.
#[cfg(windows)]
#[test]
fn parse_folder_text_rejects_every_f6_15_step_1_counter_example() {
    let app_dir = PathBuf::from(r"C:\Users\me\AppData\Roaming\Commander");
    let expected = "Settings folder must be an absolute path on a drive, such as D:\\Settings";
    for text in [r"cfg", r"\cfg", r"D:cfg", r"\\server\share\cfg"] {
        assert_eq!(
            parse_folder_text(text, &app_dir),
            Err(expected.to_string()),
            "text={text:?}"
        );
    }
}

// ---- read_location_file (F6.6) -------------------------------------------

/// A missing location file is `Default` (F6.6: "Location file missing: the
/// settings folder is the app folder").
#[test]
fn read_location_file_missing_is_default() {
    let app_dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(read_location_file(app_dir.path()), LocationOutcome::Default);
}

/// A valid location file (a `folder` that passes the F6.15 step 1 check) is
/// `Custom(folder)`.
#[cfg(windows)]
#[test]
fn read_location_file_valid_is_custom() {
    let app_dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        app_dir.path().join(LOCATION_FILE_NAME),
        "folder = \"D:\\\\Sync\\\\Commander\"\n",
    )
    .expect("write location.toml");

    assert_eq!(
        read_location_file(app_dir.path()),
        LocationOutcome::Custom(PathBuf::from(r"D:\Sync\Commander"))
    );
}

/// Malformed TOML in the location file is `Invalid` with a non-empty reason.
#[test]
fn read_location_file_invalid_toml_is_invalid() {
    let app_dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        app_dir.path().join(LOCATION_FILE_NAME),
        "this is not [valid toml",
    )
    .expect("write");

    match read_location_file(app_dir.path()) {
        LocationOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// F6.6: "with a missing or invalid `folder`" - a relative `folder` value
/// fails the F6.15 step 1 check and so is `Invalid`, not silently accepted.
#[test]
fn read_location_file_relative_folder_is_invalid() {
    let app_dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        app_dir.path().join(LOCATION_FILE_NAME),
        "folder = \"relative\\\\path\"\n",
    )
    .expect("write");

    match read_location_file(app_dir.path()) {
        LocationOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

// ---- move_settings (F6.15 steps 2, 3, 4, 6) ------------------------------

/// The plain success path: moving `<A>\settings.toml` to a brand-new
/// `<T>\sub` folder saves the new settings there, records the new folder in
/// the location file, and deletes the old file - matching F6.16's first
/// example end to end.
#[test]
fn move_settings_success_writes_new_file_location_file_and_deletes_old_file() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    save_to(&from.file(), &Settings::default()).expect("seed the old file");
    let new_folder = t.path().join("sub");
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Regex,
        },
        ..Default::default()
    };

    let moved = move_settings(&from, &new_folder, &new_settings).expect("move_settings");

    assert_eq!(moved.old_file_error, None);
    match load_from(&new_folder.join(SETTINGS_FILE_NAME)) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, new_settings),
        other => panic!("expected the new file to load back, got {other:?}"),
    }
    assert!(!from.file().exists(), "the old file must be gone");
    match read_location_file(a.path()) {
        LocationOutcome::Custom(folder) => assert!(same_folder(&folder, &new_folder)),
        other => panic!("expected a Custom location file, got {other:?}"),
    }
}

/// F6.15 step 2/Q37: a `settings.toml` already sitting at the new location is
/// never overwritten - `move_settings` fails with the exact "already exists"
/// wording and leaves that file untouched.
#[test]
fn move_settings_refuses_to_overwrite_an_existing_target_file() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    save_to(&from.file(), &Settings::default()).expect("seed the old file");
    let target_file = t.path().join(SETTINGS_FILE_NAME);
    fs::write(&target_file, "mode = \"already here\"\n").expect("seed the target file");
    let target_bytes_before = fs::read(&target_file).expect("read target before");

    let result = move_settings(&from, t.path(), &Settings::default());

    assert_eq!(
        result,
        Err(format!(
            "\"{}\" already exists. Choose another folder or remove that file.",
            target_file.display()
        ))
    );
    assert_eq!(
        fs::read(&target_file).expect("read target after"),
        target_bytes_before,
        "the existing target file must be byte-for-byte unchanged"
    );
    assert!(from.file().exists(), "the old file must still exist");
}

/// A new folder that cannot actually be created (an ancestor component,
/// `<T>\afile`, is a plain file, not a directory) fails at F6.15 step 3's
/// save, with the exact message wording (the OS reason itself is not
/// checked, since it's platform-specific text).
#[test]
fn move_settings_with_an_unusable_target_folder_fails_at_the_save_step() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    save_to(&from.file(), &Settings::default()).expect("seed the old file");
    let a_file = t.path().join("afile");
    fs::write(&a_file, b"not a directory").expect("create a file where a folder is expected");
    let new_folder = a_file.join("sub");

    let result = move_settings(&from, &new_folder, &Settings::default());

    let expected_prefix = format!(
        "Settings could not be saved to \"{}\": ",
        new_folder.join(SETTINGS_FILE_NAME).display()
    );
    match result {
        Err(message) => assert!(
            message.starts_with(&expected_prefix),
            "unexpected message: {message:?}"
        ),
        Ok(moved) => panic!("expected an error, got Ok({moved:?})"),
    }
    assert!(from.file().exists(), "the old file must still exist");
}

/// F6.15's rollback guarantee: if the location file cannot be written (step
/// 4), the new settings file that step 3 just created is removed again, and
/// the old file is left completely unchanged. Simulated the way
/// `tests/settings.rs`'s own `save_to` failure tests do: a directory sits at
/// the path `sync_location_file` needs to write to
/// (`<app_dir>\location.toml`), so the rename in `write_via_tmp_and_rename`
/// fails.
#[test]
fn move_settings_rolls_back_the_new_file_when_the_location_file_cannot_be_written() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    save_to(&from.file(), &Settings::default()).expect("seed the old file");
    let old_bytes_before = fs::read(from.file()).expect("read old file before");
    fs::create_dir(a.path().join(LOCATION_FILE_NAME))
        .expect("create a directory at the location file's path");
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Substring,
        },
        ..Default::default()
    };

    let result = move_settings(&from, t.path(), &new_settings);

    let expected_prefix = format!(
        "The settings location could not be recorded in \"{}\": ",
        a.path().join(LOCATION_FILE_NAME).display()
    );
    match result {
        Err(message) => assert!(
            message.starts_with(&expected_prefix),
            "unexpected message: {message:?}"
        ),
        Ok(moved) => panic!("expected an error, got Ok({moved:?})"),
    }
    assert!(
        !t.path().join(SETTINGS_FILE_NAME).exists(),
        "the new settings file must be removed again on rollback"
    );
    assert!(from.file().exists(), "the old file must still exist");
    assert_eq!(
        fs::read(from.file()).expect("read old file after"),
        old_bytes_before,
        "the old file must be byte-for-byte unchanged after a rolled-back move"
    );
}

/// Review fix-up (BLOCKER): the old-folder text and the new-folder text can
/// be different STRINGS that name the exact same directory on disk - here, a
/// trailing `\` appended to the app folder's own path - which `same_folder`
/// (F6.14, text-only) doesn't catch. With no `settings.toml` in the app
/// folder beforehand, `move_settings` must not end up deleting the very file
/// step 3 just wrote: `Ok` must come back with the new file still on disk,
/// holding the settings that were passed in.
#[cfg(windows)]
#[test]
fn move_settings_trailing_backslash_alias_of_the_same_empty_folder_does_not_delete_the_new_file() {
    let a = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    assert!(!from.file().exists(), "no old file to begin with");
    let new_folder = PathBuf::from(format!("{}\\", a.path().display()));
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Regex,
        },
        ..Default::default()
    };

    let moved = move_settings(&from, &new_folder, &new_settings).expect("move_settings");

    assert_eq!(moved.old_file_error, None);
    assert!(
        a.path().join(SETTINGS_FILE_NAME).exists(),
        "the settings file must still exist somewhere after a successful move"
    );
    match load_from(&a.path().join(SETTINGS_FILE_NAME)) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, new_settings),
        other => panic!("expected the settings file to still load back, got {other:?}"),
    }
}

/// The same alias bug, but with a trailing `/` instead of `\`.
#[test]
fn move_settings_trailing_forward_slash_alias_of_the_same_empty_folder_does_not_delete_the_new_file(
) {
    let a = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    assert!(!from.file().exists(), "no old file to begin with");
    let new_folder = PathBuf::from(format!("{}/", a.path().display()));
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Substring,
        },
        ..Default::default()
    };

    let moved = move_settings(&from, &new_folder, &new_settings).expect("move_settings");

    assert_eq!(moved.old_file_error, None);
    assert!(
        a.path().join(SETTINGS_FILE_NAME).exists(),
        "the settings file must still exist somewhere after a successful move"
    );
    match load_from(&a.path().join(SETTINGS_FILE_NAME)) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, new_settings),
        other => panic!("expected the settings file to still load back, got {other:?}"),
    }
}

/// The same alias family again, but this time there *is* a pre-existing old
/// file: the new-folder text is a `<folder>\.` alias of the old folder,
/// canonicalizing to the very same directory. Since that alias names a file
/// that already exists, step 2/Q37 correctly refuses the move outright (as
/// `move_settings_refuses_to_overwrite_an_existing_target_file` already
/// covers for an unrelated target) - but the regression this pins down is
/// that refusal must leave the pre-existing file completely untouched, not
/// deleted, even though `old_path` and `new_path` name the same file.
#[test]
fn move_settings_dot_alias_of_an_existing_folder_is_refused_without_touching_the_file() {
    let a = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    save_to(&from.file(), &Settings::default()).expect("seed the old file");
    let old_bytes_before = fs::read(from.file()).expect("read old file before");
    let new_folder = a.path().join(".");

    let result = move_settings(&from, &new_folder, &Settings::default());

    assert!(
        matches!(result, Err(ref message) if message.contains("already exists")),
        "expected an already-exists error, got {result:?}"
    );
    assert!(
        a.path().join(SETTINGS_FILE_NAME).exists(),
        "the settings file must still exist after a refused move"
    );
    assert_eq!(
        fs::read(a.path().join(SETTINGS_FILE_NAME)).expect("read after"),
        old_bytes_before,
        "the file must be byte-for-byte unchanged, not deleted or overwritten"
    );
}

/// The same alias bug once more, this time via a case difference (F6.14's own
/// example is `D:\Cfg\` vs `d:\cfg`): the new-folder text is the old folder's
/// path with its case flipped, which NTFS treats as the same directory.
/// `move_settings` must still end up with exactly one settings file, holding
/// the new settings.
#[cfg(windows)]
#[test]
fn move_settings_case_flip_alias_of_the_same_empty_folder_does_not_delete_the_new_file() {
    let a = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    assert!(!from.file().exists(), "no old file to begin with");
    let flipped: String = a
        .path()
        .display()
        .to_string()
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect();
    let new_folder = PathBuf::from(flipped);
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Substring,
        },
        ..Default::default()
    };

    let moved = move_settings(&from, &new_folder, &new_settings).expect("move_settings");

    assert_eq!(moved.old_file_error, None);
    assert!(
        a.path().join(SETTINGS_FILE_NAME).exists(),
        "the settings file must still exist somewhere after a successful move"
    );
    match load_from(&a.path().join(SETTINGS_FILE_NAME)) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, new_settings),
        other => panic!("expected the settings file to still load back, got {other:?}"),
    }
}

/// F6.15's plain success path with no pre-existing old file at all (a fresh
/// install: the app folder never had a `settings.toml`) - distinct from
/// `move_settings_success_writes_new_file_location_file_and_deletes_old_file`
/// above, which always seeds an old file first. Step 6 must not try (and
/// fail) to delete a file that was never there.
#[test]
fn move_settings_succeeds_with_no_pre_existing_old_file() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    assert!(
        !from.file().exists(),
        "sanity: no old file to begin with, as on a fresh install"
    );
    let new_folder = t.path().join("sub");
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Regex,
        },
        ..Default::default()
    };

    let moved = move_settings(&from, &new_folder, &new_settings).expect("move_settings");

    assert_eq!(
        moved.old_file_error, None,
        "nothing to delete, so no delete error"
    );
    match load_from(&new_folder.join(SETTINGS_FILE_NAME)) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, new_settings),
        other => panic!("expected the new file to load back, got {other:?}"),
    }
    match read_location_file(a.path()) {
        LocationOutcome::Custom(folder) => assert!(same_folder(&folder, &new_folder)),
        other => panic!("expected a Custom location file, got {other:?}"),
    }
}

/// F6.15 step 6: a move that otherwise succeeds fully (the new file is
/// written and read back, and the location file is recorded) still "counts
/// as done" (`Ok`) even when the old file can't actually be deleted
/// afterwards - here, because it is locked open elsewhere (the same
/// `share_mode` technique `tests/move.rs`'s cancel-cleanup test uses: opening
/// it without `FILE_SHARE_DELETE` so `std::fs::remove_file` fails with a
/// sharing violation), standing in for another process/handle holding the
/// file, e.g. an antivirus scan or the file still being open. `Moved` carries
/// the F6.15 step 6 message in that case, and the old (undeletable) file is
/// left exactly as it was; this is the one `move_settings` outcome none of
/// the tests above exercise, since they either have no old file, a
/// deletable one, or fail earlier.
#[test]
#[cfg(windows)]
fn move_settings_succeeds_but_reports_when_the_old_file_cannot_be_deleted() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let from = SettingsLocation::in_app_dir(a.path().to_path_buf());
    save_to(&from.file(), &Settings::default()).expect("seed the old file");

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let locked_handle = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE) // no FILE_SHARE_DELETE
        .open(from.file())
        .expect("open the old file to lock it against deletion");

    let new_folder = t.path().join("sub");
    let new_settings = Settings {
        quick_search: QuickSearchSettings {
            mode: MatchMode::Regex,
        },
        ..Default::default()
    };

    let result = move_settings(&from, &new_folder, &new_settings);

    // Unlock right away, regardless of what the move returned, so this
    // test's own tempdir can clean itself up afterwards.
    drop(locked_handle);

    let moved = result.expect("the move itself must still count as done (F6.15 step 6)");
    let expected_prefix = format!(
        "Settings were moved to \"{}\", but the old file \"{}\" could not be removed: ",
        new_folder.join(SETTINGS_FILE_NAME).display(),
        from.file().display()
    );
    match &moved.old_file_error {
        Some(message) => assert!(
            message.starts_with(&expected_prefix),
            "unexpected message: {message:?}"
        ),
        None => panic!("expected Some(old_file_error), got None"),
    }
    match load_from(&new_folder.join(SETTINGS_FILE_NAME)) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, new_settings),
        other => panic!("expected the new file to load back regardless, got {other:?}"),
    }
    assert!(
        from.file().exists(),
        "the undeletable old file must still exist"
    );
}

// ---- sync_location_file (F6.13/F6.14) ------------------------------------

/// A non-default location writes `<app_dir>\location.toml` naming `folder`.
#[test]
fn sync_location_file_writes_the_folder_for_a_non_default_location() {
    let a = tempfile::tempdir().expect("tempdir");
    let t = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation {
        app_dir: a.path().to_path_buf(),
        folder: t.path().to_path_buf(),
    };

    sync_location_file(&loc).expect("sync_location_file");

    match read_location_file(a.path()) {
        LocationOutcome::Custom(folder) => assert!(same_folder(&folder, t.path())),
        other => panic!("expected a Custom location file, got {other:?}"),
    }
    assert!(!a.path().join(format!("{LOCATION_FILE_NAME}.tmp")).exists());
}

/// A default location (`folder == app_dir`) removes any existing location
/// file, and is a no-op (not an error) when there is none to remove.
#[test]
fn sync_location_file_removes_the_file_for_the_default_location() {
    let a = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(a.path().to_path_buf());
    fs::write(a.path().join(LOCATION_FILE_NAME), "folder = \"D:\\\\X\"\n")
        .expect("seed an existing location file");

    sync_location_file(&loc).expect("sync_location_file removes the existing file");
    assert_eq!(read_location_file(a.path()), LocationOutcome::Default);

    sync_location_file(&loc).expect("sync_location_file is a no-op when already default");
    assert_eq!(read_location_file(a.path()), LocationOutcome::Default);
}

// ---- T37 (F17, F18): GeneralSettings/PanelSettings/DriveSelector ---------

/// F17.6/F18.7: the defaults are `confirm_exit == true` and
/// `drive_selector == Combo`, both directly and through `Settings::default`.
#[test]
fn general_and_panel_settings_defaults() {
    assert!(GeneralSettings::default().confirm_exit);
    assert_eq!(
        PanelSettings::default().drive_selector,
        DriveSelector::Combo
    );

    let settings = Settings::default();
    assert!(settings.general.confirm_exit);
    assert_eq!(settings.panels.drive_selector, DriveSelector::Combo);
}

/// A full round trip (save then load) through `general`/`panels` gives an
/// equal `Settings` back, for every combination of the two new fields.
#[test]
fn round_trip_save_then_load_covers_general_and_panels() {
    for confirm_exit in [true, false] {
        for drive_selector in [DriveSelector::Combo, DriveSelector::Buttons] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("settings.toml");
            let settings = Settings {
                general: GeneralSettings { confirm_exit },
                panels: PanelSettings { drive_selector },
                ..Default::default()
            };

            save_to(&path, &settings).expect("save_to");

            match load_from(&path) {
                LoadOutcome::Loaded(loaded) => assert_eq!(
                    loaded, settings,
                    "confirm_exit={confirm_exit} drive_selector={drive_selector:?}"
                ),
                other => panic!(
                    "expected Loaded, got {other:?} for confirm_exit={confirm_exit} \
                     drive_selector={drive_selector:?}"
                ),
            }
        }
    }
}

/// A settings file missing both `[general]` and `[panels]` entirely (only an
/// unrelated section present) loads with both at their defaults, not an
/// error - the same `#[serde(default)]` pattern as every other section.
#[test]
fn file_missing_general_and_panels_tables_loads_defaults() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "[quick_search]\nmode = \"regex\"\n").expect("write");

    match load_from(&path) {
        LoadOutcome::Loaded(settings) => {
            assert!(settings.general.confirm_exit);
            assert_eq!(settings.panels.drive_selector, DriveSelector::Combo);
        }
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F18.7: `drive_selector = "tiles"` (an unknown enum value) makes the whole
/// settings file invalid, the same as an unknown `quick_search.mode`.
#[test]
fn drive_selector_unknown_value_is_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "[panels]\ndrive_selector = \"tiles\"\n").expect("write");

    match load_from(&path) {
        LoadOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// F18.7 (by way of F6.6's general "invalid value" convention):
/// `confirm_exit = "yes"` (a string where a bool is expected) also makes the
/// whole file invalid.
#[test]
fn confirm_exit_wrong_type_is_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    fs::write(&path, "[general]\nconfirm_exit = \"yes\"\n").expect("write");

    match load_from(&path) {
        LoadOutcome::Invalid { reason } => assert!(!reason.is_empty()),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// The default settings, when saved, write both a `[general]` and a
/// `[panels]` table (not just the pre-T37 `[quick_search]`/`[theme]`).
#[test]
fn default_settings_write_both_general_and_panels_tables() {
    let text = to_toml_string(&Settings::default());
    assert!(
        text.contains("[general]"),
        "expected a [general] table in:\n{text}"
    );
    assert!(
        text.contains("[panels]"),
        "expected a [panels] table in:\n{text}"
    );
    assert!(text.contains("confirm_exit = true"), "in:\n{text}");
    assert!(text.contains("drive_selector = \"combo\""), "in:\n{text}");
}

// ---- T62 (F21.7, F21.8, F22.7): the `[programs]` table -------------------

/// F21.8/F22.7/F42.1: the defaults are an empty terminal, `/K {command}` as
/// its arguments, empty viewer and editor, and `embed_external_viewers`
/// unchecked.
#[test]
fn program_settings_defaults() {
    let expected = ProgramSettings {
        terminal: String::new(),
        terminal_arguments: "/K {command}".to_string(),
        viewer: String::new(),
        editor: String::new(),
        embed_external_viewers: false,
    };
    assert_eq!(ProgramSettings::default(), expected);
    assert_eq!(Settings::default().programs, expected);
}

/// Saving and loading `[programs]` gives back the same values, including
/// `embed_external_viewers` (F42.1).
#[test]
fn programs_round_trip_through_toml() {
    let settings = Settings {
        programs: ProgramSettings {
            terminal: r#""C:\Tools\term.exe""#.to_string(),
            terminal_arguments: "-e {command}".to_string(),
            viewer: "notepad.exe".to_string(),
            editor: r"C:\Program Files\Editor\ed.exe".to_string(),
            embed_external_viewers: true,
        },
        ..Default::default()
    };
    let text = to_toml_string(&settings);
    assert_eq!(from_toml_str(&text).expect("round trip"), settings);
}

/// F42.1/F6.8: a full round trip through TOML preserves
/// `embed_external_viewers` for both `true` and `false`, independent of the
/// other `[programs]` fields.
#[test]
fn embed_external_viewers_round_trip_through_toml() {
    for embed_external_viewers in [true, false] {
        let settings = Settings {
            programs: ProgramSettings {
                embed_external_viewers,
                ..ProgramSettings::default()
            },
            ..Default::default()
        };
        let text = to_toml_string(&settings);
        assert_eq!(
            from_toml_str(&text).expect("round trip"),
            settings,
            "embed_external_viewers={embed_external_viewers}"
        );
    }
}

/// F42.1: an older settings file with a `[programs]` table but no
/// `embed_external_viewers` key at all loads successfully, with the value
/// defaulting to `false` - critical, since no settings file saved before this
/// key existed has it.
#[test]
fn file_without_embed_external_viewers_key_loads_as_false() {
    let loaded = from_toml_str(
        "[programs]\nterminal = \"\"\nterminal_arguments = \"/K {command}\"\n\
         viewer = \"\"\neditor = \"\"\n",
    )
    .expect("valid file");
    assert!(!loaded.programs.embed_external_viewers);
}

/// Tester independent check (T210/F42.1): a more realistic pre-T210 file -
/// several populated sections, non-empty `terminal`/`viewer` values (`wt.exe`
/// and `irfanview.exe`, different literals from the all-empty-strings case
/// [`file_without_embed_external_viewers_key_loads_as_false`] above already
/// covers), and going through the real `load_from` file path rather than
/// `from_toml_str` on an in-memory string - still loads successfully with
/// `embed_external_viewers` defaulting to `false`, and leaves the file's
/// other values untouched.
#[test]
fn realistic_older_file_on_disk_loads_with_embed_external_viewers_false() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(
        &path,
        "[general]\nconfirm_exit = true\n\n\
         [programs]\nterminal = \"wt.exe\"\nterminal_arguments = \"-d {command}\"\n\
         viewer = \"irfanview.exe\"\neditor = \"\"\n",
    )
    .expect("write settings");

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => {
            assert!(
                !loaded.programs.embed_external_viewers,
                "a key missing from an on-disk pre-T210 file should default to false"
            );
            assert!(loaded.general.confirm_exit, "other sections load untouched");
            assert_eq!(loaded.programs.terminal, "wt.exe");
            assert_eq!(loaded.programs.viewer, "irfanview.exe");
        }
        other => panic!("expected the settings file to load, got {other:?}"),
    }
}

/// F42.1/F6.6: a non-boolean `embed_external_viewers` value (here, a string)
/// makes the whole settings file invalid, the same general rule
/// `confirm_exit`'s `bool` already follows.
#[test]
fn embed_external_viewers_wrong_type_is_invalid() {
    assert!(from_toml_str("[programs]\nembed_external_viewers = \"yes\"\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[programs]\nembed_external_viewers = \"yes\"\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// Tester independent check (T210/F42.1/F6.6): an integer literal (`1`), a
/// different non-boolean type from the string literal
/// [`embed_external_viewers_wrong_type_is_invalid`] above already checks,
/// also makes the whole settings file invalid through the real `load_from`
/// path, not just a weaker `from_toml_str`-only check. TOML's own bool type
/// does not coerce from an integer (unlike some languages' "truthy" values),
/// so this must fail the same way a string does.
#[test]
fn embed_external_viewers_integer_value_is_invalid() {
    assert!(from_toml_str("[programs]\nembed_external_viewers = 1\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[programs]\nembed_external_viewers = 1\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// F6.6: a file without `[programs]` (an older file) loads the defaults.
#[test]
fn file_without_programs_table_loads_program_defaults() {
    let loaded = from_toml_str("[general]\nconfirm_exit = false\n").expect("valid file");
    assert!(!loaded.general.confirm_exit);
    assert_eq!(loaded.programs, ProgramSettings::default());
}

/// F21.8/F6.6: a `[programs]` value that is not a string makes the file
/// invalid.
#[test]
fn non_string_program_value_makes_the_file_invalid() {
    assert!(from_toml_str("[programs]\nviewer = 3\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[programs]\nviewer = 3\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// F6.10 / F21.8: the default settings write the `[programs]` table, with its
/// keys.
#[test]
fn default_settings_write_the_programs_table() {
    let text = to_toml_string(&Settings::default());
    assert!(text.contains("[programs]"), "{text}");
    assert!(text.contains("terminal = \"\""), "{text}");
    assert!(
        text.contains("terminal_arguments = \"/K {command}\""),
        "{text}"
    );
    assert!(text.contains("viewer = \"\""), "{text}");
    assert!(text.contains("editor = \"\""), "{text}");
    assert!(text.contains("embed_external_viewers = false"), "{text}");
}

// ---- T76 (F24, 5.10): the `[bookmarks]` table -----------------------------

/// F24.7: the default bookmark list is empty.
#[test]
fn bookmark_settings_default_is_empty_list() {
    assert_eq!(BookmarkSettings::default().paths, Vec::<String>::new());
    assert_eq!(Settings::default().bookmarks.paths, Vec::<String>::new());
}

/// F24.7: a round trip through the settings file keeps every backslash and
/// the exact order of the three example paths (a local folder, a drive root,
/// and a UNC path).
#[test]
fn bookmarks_round_trip_keeps_backslashes_and_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    let settings = Settings {
        bookmarks: BookmarkSettings {
            paths: vec![
                r"D:\Projects".to_string(),
                r"C:\".to_string(),
                r"\\srv\share\docs".to_string(),
            ],
        },
        ..Default::default()
    };

    save_to(&path, &settings).expect("save_to");

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.bookmarks.paths, settings.bookmarks.paths),
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F6.6/5.10: a file with no `[bookmarks]` section at all loads an empty
/// list, not an error.
#[test]
fn file_without_bookmarks_table_loads_empty_list() {
    let loaded = from_toml_str("[general]\nconfirm_exit = false\n").expect("valid file");
    assert_eq!(loaded.bookmarks.paths, Vec::<String>::new());
}

/// 5.10: `paths = "x"` (a string instead of an array) makes the whole
/// settings file invalid.
#[test]
fn bookmarks_paths_wrong_type_is_invalid() {
    assert!(from_toml_str("[bookmarks]\npaths = \"x\"\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[bookmarks]\npaths = \"x\"\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// 5.10: `paths = [1]` (an array with a non-string element) also makes the
/// whole settings file invalid.
#[test]
fn bookmarks_paths_wrong_element_type_is_invalid() {
    assert!(from_toml_str("[bookmarks]\npaths = [1]\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[bookmarks]\npaths = [1]\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// F24.7: the default settings, when written out, include the `[bookmarks]`
/// table with an empty `paths` array.
#[test]
fn default_settings_write_the_bookmarks_table() {
    let text = to_toml_string(&Settings::default());
    assert!(text.contains("[bookmarks]"), "{text}");
    assert!(text.contains("paths = []"), "{text}");
}

// ---- T100 (F30, 5.17): the `[command_history]` table ----------------------

/// F30.2: the default history list is empty.
#[test]
fn command_history_settings_default_is_empty_list() {
    assert_eq!(
        CommandHistorySettings::default().commands,
        Vec::<String>::new()
    );
    assert_eq!(
        Settings::default().command_history.commands,
        Vec::<String>::new()
    );
}

/// F30.2: a round trip through the settings file keeps every character
/// (quotes, backslashes, the UNC prefix) and the exact order of the three
/// example commands.
#[test]
fn command_history_round_trip_keeps_every_character_and_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    let settings = Settings {
        command_history: CommandHistorySettings {
            commands: vec![
                r#"cd "C:\Program Files""#.to_string(),
                "echo 'a' & dir".to_string(),
                r"\\srv\share".to_string(),
            ],
        },
        ..Default::default()
    };

    save_to(&path, &settings).expect("save_to");

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => assert_eq!(
            loaded.command_history.commands,
            settings.command_history.commands
        ),
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F6.6/F30.2: a file with no `[command_history]` section at all loads an
/// empty list, not an error.
#[test]
fn file_without_command_history_table_loads_empty_list() {
    let loaded = from_toml_str("[general]\nconfirm_exit = false\n").expect("valid file");
    assert_eq!(loaded.command_history.commands, Vec::<String>::new());
}

/// 5.17: `commands = "x"` (a string instead of an array) makes the whole
/// settings file invalid.
#[test]
fn command_history_commands_wrong_type_is_invalid() {
    assert!(from_toml_str("[command_history]\ncommands = \"x\"\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[command_history]\ncommands = \"x\"\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// 5.17: `commands = [1]` (an array with a non-string element) also makes
/// the whole settings file invalid.
#[test]
fn command_history_commands_wrong_element_type_is_invalid() {
    assert!(from_toml_str("[command_history]\ncommands = [1]\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[command_history]\ncommands = [1]\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// F30.2: a file on disk with 250 entries loads only the newest 200, in
/// order, through `load_from` (which goes through `from_toml_str`).
#[test]
fn file_with_250_entries_loads_the_newest_200() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    let commands: Vec<String> = (0..250).map(|i| i.to_string()).collect();
    let settings = Settings {
        command_history: CommandHistorySettings { commands },
        ..Default::default()
    };
    // Serialize directly so the file on disk holds all 250 entries (`save_to`
    // doesn't enforce the cap itself; only loading, via `from_toml_str`, does).
    let text = toml::to_string_pretty(&settings).expect("serialize");
    fs::write(&path, text).expect("write settings");

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => {
            assert_eq!(loaded.command_history.commands.len(), COMMAND_HISTORY_CAP);
            assert_eq!(
                loaded.command_history.commands.first(),
                Some(&"50".to_string())
            );
            assert_eq!(
                loaded.command_history.commands.last(),
                Some(&"249".to_string())
            );
        }
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F30.2: the default settings, when written out, include the
/// `[command_history]` table with an empty `commands` array.
#[test]
fn default_settings_write_the_command_history_table() {
    let text = to_toml_string(&Settings::default());
    assert!(text.contains("[command_history]"), "{text}");
    assert!(text.contains("commands = []"), "{text}");
}

/// F30.2: "Entries are used as stored, so hand-edited duplicates or empty
/// strings are kept and shown." Loading never deduplicates or filters the
/// list - only `enforce_cap` (entry count) runs on load, nothing else.
#[test]
fn file_with_hand_edited_duplicates_and_empty_strings_loads_them_as_stored() {
    let loaded = from_toml_str("[command_history]\ncommands = [\"dir\", \"\", \"dir\", \"dir\"]\n")
        .expect("valid file");
    assert_eq!(
        loaded.command_history.commands,
        vec![
            "dir".to_string(),
            String::new(),
            "dir".to_string(),
            "dir".to_string(),
        ]
    );
}

// ---- T110 (F33, 5.18 "Window geometry"): the `[window]` table -----------

/// F33.1: the default settings, when written out, hold a `[window]` table
/// with only `maximized = false` - every placement field absent.
#[test]
fn default_settings_write_only_maximized_false_in_the_window_table() {
    let text = to_toml_string(&Settings::default());
    assert!(text.contains("[window]"), "{text}");
    assert!(text.contains("maximized = false"), "{text}");
    assert!(!text.contains("x ="), "{text}");
}

/// A round trip with every `[window]` value set, including negative `x` and
/// `y` (a window whose frame sits left of/above the primary monitor's
/// origin, in a multi-monitor setup), gives back an equal `Settings`.
#[test]
fn window_round_trip_with_every_value_including_negative_x_and_y() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    let settings = Settings {
        window: WindowSettings {
            x: Some(-500),
            y: Some(-32),
            width: Some(1264),
            height: Some(800),
            dpi: Some(144),
            maximized: true,
        },
        ..Default::default()
    };

    save_to(&path, &settings).expect("save_to");

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, settings),
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F6.6/F33.3: a file with no `[window]` section at all, and one with only
/// `maximized = true` (every placement key absent), both load successfully -
/// the first with every `WindowSettings` field at its default, the second
/// with `maximized` true and `normal()` still `None`.
#[test]
fn file_without_window_table_and_file_with_only_maximized_load() {
    let loaded = from_toml_str("[general]\nconfirm_exit = false\n").expect("valid file");
    assert_eq!(loaded.window, WindowSettings::default());

    let loaded = from_toml_str("[window]\nmaximized = true\n").expect("valid file");
    assert!(loaded.window.maximized);
    assert_eq!(loaded.window.normal(), None);
}

/// F33.3/F6.6: `x` of the wrong type, a negative `width` (still the wrong
/// type for the `u32` field, since TOML has no unsigned integer type of its
/// own and a negative literal cannot deserialize into one) and a non-bool
/// `maximized` each make the whole settings file invalid.
#[test]
fn window_table_wrong_types_are_invalid() {
    for body in [
        "[window]\nx = \"a\"\n",
        "[window]\nwidth = -5\n",
        "[window]\nmaximized = 1\n",
    ] {
        assert!(from_toml_str(body).is_err(), "expected Err for {body:?}");

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(SETTINGS_FILE_NAME);
        fs::write(&path, body).expect("write settings");
        assert!(
            matches!(load_from(&path), LoadOutcome::Invalid { .. }),
            "expected Invalid for {body:?}"
        );
    }
}

/// T111/F33.9's "manual checks" item - "a start with hand-edited out-of-range
/// values (default size and place, no error)" - run through the FULL chain a
/// real start uses, not just `WindowSettings::normal()`'s own boundary tests
/// (T110, `src/settings.rs`) or `window_geometry.rs`'s own unit tests (which
/// only ever feed `startup_size_raw`/`fallback_size_clamp`/
/// `startup_position` a `WindowSettings` with every field *missing* -
/// `WindowSettings::default()` - never one with a value *present* but out of
/// `normal()`'s range). A hand-edited file with `width = 50` (just under
/// `normal()`'s 100 minimum, F33.3) and every other placement value in range
/// still loads successfully with no error (F33.3: "a value of the wrong type
/// makes the file invalid ... [an out-of-range one] opens at the default
/// size and place, as today, with no error") - and the resulting
/// `WindowSettings`, pushed through `startup_size_raw`/`fallback_size_clamp`/
/// `startup_position` exactly as `main.rs` would, gives `None` for all
/// three, so `NativeOptions` is left untouched and winit's own default
/// size/place apply, same as a freshly installed app with no `[window]`
/// table at all. `fallback_size_clamp`/`startup_position` must also never
/// call `on_screen` here - `normal()`'s own range check must be what stops
/// it, not `on_screen` happening to reject the strip.
#[test]
fn window_table_out_of_range_value_loads_but_gives_no_startup_placement() {
    let body =
        "[window]\nx = 3000\ny = 200\nwidth = 50\nheight = 800\ndpi = 96\nmaximized = false\n";

    let loaded = from_toml_str(body).expect("out-of-range values still load (F33.3: no error)");
    assert_eq!(
        loaded.window.normal(),
        None,
        "width = 50 is under normal()'s 100 minimum"
    );

    assert_eq!(
        commander::window_geometry::startup_size_raw(&loaded.window),
        None,
        "startup_size_raw must leave NativeOptions.viewport.inner_size untouched"
    );
    assert_eq!(
        commander::window_geometry::fallback_size_clamp(&loaded.window, &|_| true, &|| None),
        None,
        "fallback_size_clamp must leave the window_builder narrowing step untouched"
    );

    let on_screen_called = std::cell::Cell::new(false);
    assert_eq!(
        commander::window_geometry::startup_position(
            &loaded.window,
            &|_| {
                on_screen_called.set(true);
                true
            },
            &|| None,
        ),
        None,
        "startup_position must leave the window_builder position hook untouched"
    );
    assert!(
        !on_screen_called.get(),
        "normal()'s own range check must short-circuit before on_screen is ever called"
    );

    // Loading through a real file on disk, exactly as `main.rs` does via
    // `load_from`, not just `from_toml_str` directly - belt and suspenders
    // against a hypothetical divergence between the two entry points.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, body).expect("write settings");
    match load_from(&path) {
        LoadOutcome::Loaded(settings) => {
            assert_eq!(settings.window.normal(), None);
            assert_eq!(
                commander::window_geometry::startup_size_raw(&settings.window),
                None
            );
        }
        other => panic!("expected Loaded (F33.3: no error), got {other:?}"),
    }
}

// ---- T232 (F45.12): the `[pack]` table ------------------------------------

/// F45.12: the default level is 6, both on a bare `PackSettings` and inside
/// `Settings`.
#[test]
fn pack_settings_default_level_is_six() {
    assert_eq!(PackSettings::default().level, 6);
    assert_eq!(Settings::default().pack.level, 6);
    assert_eq!(Settings::default().pack.effective_level(), 6);
}

/// F45.12: "Every key is optional ... so an older file without it loads as
/// 6" - a file with no `[pack]` section at all (one predating F45) loads
/// `level == 6`.
#[test]
fn file_without_pack_table_loads_level_six() {
    let loaded = from_toml_str("[general]\nconfirm_exit = false\n").expect("valid file");
    assert_eq!(loaded.pack.level, 6);
    assert_eq!(loaded.pack.effective_level(), 6);
}

/// F45.12: `level = 0` and `level = 9` - the control's own extremes - load
/// exactly as written, not clamped away.
#[test]
fn pack_level_zero_and_nine_load_as_is() {
    let loaded = from_toml_str("[pack]\nlevel = 0\n").expect("valid file");
    assert_eq!(loaded.pack.level, 0);
    assert_eq!(loaded.pack.effective_level(), 0);

    let loaded = from_toml_str("[pack]\nlevel = 9\n").expect("valid file");
    assert_eq!(loaded.pack.level, 9);
    assert_eq!(loaded.pack.effective_level(), 9);
}

/// F45.12/F33.3: a value outside `0..=9` - above the range, below it, or far
/// out - loads as-is in `level` (so a round trip doesn't silently rewrite a
/// hand-edited value) but `effective_level()` gives the default, 6.
#[test]
fn pack_level_out_of_range_gives_effective_level_six() {
    for level in [10, -1, 42] {
        let loaded = from_toml_str(&format!("[pack]\nlevel = {level}\n")).expect("valid file");
        assert_eq!(loaded.pack.level, level, "level for {level}");
        assert_eq!(
            loaded.pack.effective_level(),
            6,
            "effective_level for {level}"
        );
    }
}

/// F45.12/F6.6: `level = "x"` (the wrong type) makes the whole settings file
/// invalid, the same general rule every other key follows.
#[test]
fn pack_level_wrong_type_is_invalid() {
    assert!(from_toml_str("[pack]\nlevel = \"x\"\n").is_err());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    fs::write(&path, "[pack]\nlevel = \"x\"\n").expect("write settings");
    assert!(matches!(load_from(&path), LoadOutcome::Invalid { .. }));
}

/// F6.8: a round trip through the settings file keeps a non-default level
/// exactly.
#[test]
fn pack_level_round_trip_is_exact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(SETTINGS_FILE_NAME);
    let settings = Settings {
        pack: PackSettings { level: 3 },
        ..Default::default()
    };

    save_to(&path, &settings).expect("save_to");

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded, settings),
        other => panic!("expected Loaded, got {other:?}"),
    }
}
