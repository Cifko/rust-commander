//! Persisted settings (F6): [`Settings`] and its TOML (de)serialization
//! ([`to_toml_string`]/[`from_toml_str`]), file load/save ([`load_from`]/
//! [`save_to`]) and the default app-data location ([`default_app_dir`],
//! [`SettingsLocation`]). See docs/DESIGN.md section 5.1 ("Additions for
//! F6-F9") for the exact schema and section 2.7/F6 for the behaviour.
//!
//! T21 builds only the pieces F6.5, F6.6 and F6.8 need: loading/saving a
//! `Settings` value at a known path, and a `SettingsLocation` that can only
//! point at the default app folder ([`SettingsLocation::in_app_dir`]). The
//! rest of `SettingsLocation` (`location_file`, `is_default`) and the
//! location-file/move-settings machinery (`same_folder`, `parse_folder_text`,
//! `LocationOutcome`, `read_location_file`, `sync_location_file`,
//! `move_settings`) are T31's job (F6.12-F6.16), not this one. `Settings`'s
//! `theme` field ([`crate::theme::ThemeSettings`], F9) was added in T28.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::theme::ThemeSettings;

/// F8's quick-search match mode (F8.12). The default is `Prefix` (F6.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode {
    #[default]
    Prefix,
    Substring,
    Regex,
}

/// The `[quick_search]` section of the settings file.
///
/// `#[serde(default)]` means a file missing this section entirely, or
/// missing `mode` within it, loads with every field at its default (F6.6:
/// "Missing keys take their default value").
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickSearchSettings {
    pub mode: MatchMode,
}

/// The whole settings file (F6.5's schema). `#[serde(default)]` on the
/// struct (and on every section struct nested inside it) is what makes
/// missing keys take their default value and makes a completely empty file
/// parse to `Settings::default()` (F6.6). Unknown keys are ignored: this is
/// serde's ordinary behaviour for a struct without `deny_unknown_fields`, so
/// no extra attribute is needed for that half of F6.6.
///
/// `theme` (F9, `ThemeSettings`) holds the `[theme]` section: the active
/// theme's name (F9.8) and the user's custom themes.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub quick_search: QuickSearchSettings,
    pub theme: ThemeSettings,
}

/// The result of loading `settings.toml` from a settings folder (F6.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// The file was read and parsed successfully.
    Loaded(Settings),
    /// The file does not exist. Callers use `Settings::default()` silently
    /// (F6.6: "defaults are used silently, and no file is created until the
    /// first OK").
    Missing,
    /// The file exists but could not be read or parsed (not valid TOML, or
    /// holding an invalid value such as a bad `mode` string, F6.6). `reason`
    /// is the underlying OS/parse error text, for callers to embed in the
    /// F6.6 error message.
    Invalid { reason: String },
}

/// Errors from saving a settings (or, from T31, a location) file.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// Any OS error while creating the parent directory, writing the `.tmp`
    /// file or renaming it into place.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The value could not be serialized to TOML. In practice `Settings`
    /// always serializes today, but from T28 onward (a hand-written `Rgb`
    /// serde impl and nested theme tables) this becomes reachable; `save_to`
    /// serializes before touching disk and returns this error instead of
    /// writing an empty (or partial) file over a good one.
    #[error("{0}")]
    Serialize(String),
    /// The text was not valid TOML, or held a value serde could not parse
    /// into `Settings` (e.g. an invalid `mode` string, F6.6).
    #[error("{0}")]
    Parse(String),
    /// F6.9: `AppState` has no `settings_location` (`APPDATA` is unset), so
    /// there is nowhere to save to.
    #[error("no settings file location is configured")]
    NoLocation,
}

/// The settings file's name inside its settings folder, always
/// `settings.toml` (F6.12: "the file is always `settings.toml`").
pub const SETTINGS_FILE_NAME: &str = "settings.toml";

/// Where the settings file lives: the app folder (`%APPDATA%\Commander`) by
/// default, or a user-chosen folder (F6.12, T31).
///
/// T21 only builds the default case ([`SettingsLocation::in_app_dir`]) and
/// [`SettingsLocation::file`]; a settings-folder field distinct from
/// `app_dir` (and everything that changes it) is T31's job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsLocation {
    /// `%APPDATA%\Commander`, from [`default_app_dir`]. Also where the
    /// location file lives (T31), regardless of `folder`.
    pub app_dir: PathBuf,
    /// The folder that holds `settings.toml`. Equal to `app_dir` by default;
    /// from T31, the user can point it elsewhere.
    pub folder: PathBuf,
}

impl SettingsLocation {
    /// The default location: the settings folder is the app folder itself
    /// (F6.10).
    pub fn in_app_dir(app_dir: PathBuf) -> Self {
        let folder = app_dir.clone();
        Self { app_dir, folder }
    }

    /// `<folder>\settings.toml` (F6.5).
    pub fn file(&self) -> PathBuf {
        self.folder.join(SETTINGS_FILE_NAME)
    }
}

/// `%APPDATA%\Commander`, or `None` if the `APPDATA` environment variable is
/// not set (F6.9). Windows always sets `APPDATA` for a normal user session,
/// so `None` is an edge case (a stripped-down or misconfigured environment),
/// not the common path.
pub fn default_app_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("Commander"))
}

/// Serializes `settings` to a TOML string (the same text [`save_to`] writes
/// on success). Falls back to an empty string on the (practically
/// unreachable today, but real from T28 onward) case that `Settings` fails to
/// serialize, rather than panicking - see [`SettingsError::Serialize`]'s doc
/// comment. This fallback is fine here because `to_toml_string` never touches
/// disk (T31 uses it only for a plain-string comparison in a read-back
/// check); `save_to` itself does its own fallible serialization instead of
/// calling this function, precisely so it never writes that empty fallback
/// to disk.
pub fn to_toml_string(settings: &Settings) -> String {
    toml::to_string_pretty(settings).unwrap_or_default()
}

/// Parses a TOML string into a `Settings` value (F6.6): missing keys take
/// their default, unknown keys are ignored, and anything else that doesn't
/// parse (malformed TOML, or a value serde rejects such as an invalid `mode`
/// string) is an error carrying the parser's message.
pub fn from_toml_str(text: &str) -> Result<Settings, SettingsError> {
    toml::from_str(text).map_err(|e| SettingsError::Parse(e.to_string()))
}

/// Loads `settings.toml` from `path` (F6.6). Distinguishes "the file does
/// not exist" ([`LoadOutcome::Missing`]) from every other read/parse failure
/// ([`LoadOutcome::Invalid`]), since callers treat them differently (F6.6:
/// a missing settings file in the app folder is silent, but any other
/// failure to read shows an Error dialog).
pub fn load_from(path: &Path) -> LoadOutcome {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LoadOutcome::Missing,
        Err(e) => {
            return LoadOutcome::Invalid {
                reason: e.to_string(),
            }
        }
    };
    match from_toml_str(&text) {
        Ok(settings) => LoadOutcome::Loaded(settings),
        Err(e) => LoadOutcome::Invalid {
            reason: e.to_string(),
        },
    }
}

/// Saves `settings` to `path` (F6.5): creates `path`'s parent directory if
/// it doesn't exist yet, writes the TOML text to `<path>.tmp` in the same
/// directory (flushing and `fsync`-ing it before the rename, so the data is
/// actually on disk and not just the rename's metadata), and then renames it
/// over `path`. `std::fs::rename` on Windows (same volume, which this always
/// is - `path.tmp` sits right next to `path`) replaces an existing
/// destination file, so a crash between the write and the rename leaves the
/// previous `path` untouched, and a crash during the write leaves only a
/// `.tmp` file behind, never a half-written `path`.
///
/// Serialization happens before anything touches disk, and any error from it
/// (unreachable for today's plain `Settings`, but reachable from T28 onward)
/// is returned as [`SettingsError::Serialize`] instead of writing an empty
/// file over a good one. If the write or the rename then fails, the `.tmp`
/// file is removed on a best-effort basis before returning the error, so a
/// failed save never leaves litter behind (F6.15).
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), SettingsError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text =
        toml::to_string_pretty(settings).map_err(|e| SettingsError::Serialize(e.to_string()))?;
    let tmp_path = tmp_path_for(path);
    if let Err(e) = write_and_sync(&tmp_path, &text) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    Ok(())
}

/// Writes `text` to `path`, flushing and `fsync`-ing it before returning, so
/// the data is durably on disk before the caller renames `path` into place
/// (see [`save_to`]).
fn write_and_sync(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// `path` with `.tmp` appended to its file name, e.g. `settings.toml` ->
/// `settings.toml.tmp` (F6.5). Appending to the `OsString` (rather than
/// going through `&str`) keeps this correct even for a non-UTF-8 path.
fn tmp_path_for(path: &Path) -> PathBuf {
    let mut with_suffix = path.as_os_str().to_os_string();
    with_suffix.push(".tmp");
    PathBuf::from(with_suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_has_prefix_mode() {
        assert_eq!(Settings::default().quick_search.mode, MatchMode::Prefix);
    }

    #[test]
    fn settings_location_in_app_dir_uses_app_dir_as_folder() {
        let app_dir = PathBuf::from(r"C:\Users\me\AppData\Roaming\Commander");
        let loc = SettingsLocation::in_app_dir(app_dir.clone());
        assert_eq!(loc.app_dir, app_dir);
        assert_eq!(loc.folder, app_dir);
        assert_eq!(loc.file(), app_dir.join("settings.toml"));
    }

    #[test]
    fn empty_file_parses_to_default_settings() {
        assert_eq!(
            from_toml_str("").expect("empty is valid TOML"),
            Settings::default()
        );
    }

    #[test]
    fn tmp_path_for_appends_tmp_suffix() {
        let path = Path::new(r"C:\a\settings.toml");
        assert_eq!(tmp_path_for(path), PathBuf::from(r"C:\a\settings.toml.tmp"));
    }
}
