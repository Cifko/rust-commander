//! Persisted settings (F6): [`Settings`] and its TOML (de)serialization
//! ([`to_toml_string`]/[`from_toml_str`]), file load/save ([`load_from`]/
//! [`save_to`]) and the default app-data location ([`default_app_dir`],
//! [`SettingsLocation`]). See docs/DESIGN.md section 5.1 ("Additions for
//! F6-F9") for the exact schema and section 2.7/F6 for the behaviour.
//!
//! T21 built the pieces F6.5, F6.6 and F6.8 need: loading/saving a `Settings`
//! value at a known path, and a `SettingsLocation` that can only point at the
//! default app folder ([`SettingsLocation::in_app_dir`]). `Settings`'s
//! `theme` field ([`crate::theme::ThemeSettings`], F9) was added in T28. T31
//! adds the rest of `SettingsLocation` ([`SettingsLocation::location_file`],
//! [`SettingsLocation::is_default`]) and the location-file/move-settings
//! machinery ([`same_folder`], [`parse_folder_text`], [`LocationOutcome`],
//! [`read_location_file`], [`sync_location_file`], [`move_settings`]) that
//! F6.12-F6.16 (the Q22 "movable settings file" decision) need.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::launch::DEFAULT_TERMINAL_ARGUMENTS;
use crate::remote::{looks_like_url, parse_url, RemotePath, ServerKey, UrlPath};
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

/// The `[general]` section of the settings file (F17.6). `#[serde(default)]`
/// on the struct means a file missing this section entirely loads with
/// `confirm_exit` at its default; the `Default` impl below (rather than a
/// derived one, which would give `false`) is what makes that default `true`
/// (F17.6: "The setting is `general.confirm_exit` (default `true`)").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub confirm_exit: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self { confirm_exit: true }
    }
}

/// F18.1's drive-selector mode: the F1.15 combo box (`Combo`, the default) or
/// one button per drive (`Buttons`). Serialized as lowercase strings
/// (`"combo"`/`"buttons"`, F18.7), the same `#[serde(rename_all =
/// "lowercase")]` pattern [`MatchMode`] uses. Any other string (e.g.
/// `"tiles"`) fails to deserialize, which - like an invalid `MatchMode` -
/// makes the whole settings file invalid (F18.7, F6.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriveSelector {
    #[default]
    Combo,
    Buttons,
}

/// The `[panels]` section of the settings file (F18.7). `#[serde(default)]`
/// means a file missing this section, or missing `drive_selector` within it,
/// loads with `drive_selector` at its default (`Combo`, F18.7: "A file
/// without it loads as `\"combo\"`").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelSettings {
    pub drive_selector: DriveSelector,
}

/// The `[programs]` section of the settings file (F21.7, F21.8, F22.7, F42.1):
/// the program for F21's terminal (`terminal`, with `terminal_arguments` for
/// a custom one), and the viewer and editor for F3 and F4. An empty string
/// means the default: the default terminal, or the Windows file association.
/// Any string is valid, and a missing key takes its default (F6.6).
/// `embed_external_viewers` (F42.1) is the `Programs` tab's checkbox that
/// lets F3 show images, video, audio, PDF and Office files inside the viewer
/// window using their default application (F42.2-F42.11) instead of F36's
/// Text mode, when `viewer` is empty; it has no effect when `viewer` is not
/// empty. A non-boolean value makes the whole settings file invalid, the same
/// general F6.6 rule `confirm_exit`'s `bool` already follows (no special
/// handling is needed: `toml`/`serde` already reject a string or number where
/// a `bool` is expected).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgramSettings {
    pub terminal: String,
    pub terminal_arguments: String,
    pub viewer: String,
    pub editor: String,
    pub embed_external_viewers: bool,
}

impl Default for ProgramSettings {
    fn default() -> Self {
        Self {
            terminal: String::new(),
            terminal_arguments: DEFAULT_TERMINAL_ARGUMENTS.to_string(),
            viewer: String::new(),
            editor: String::new(),
            embed_external_viewers: false,
        }
    }
}

/// The `[bookmarks]` section of the settings file (F24.7): the saved folders
/// of the F24 bookmark popup, in list order, stored as shown paths (F23.6)
/// rather than `PathBuf`s so the file stays readable and portable (5.10,
/// Q103). `#[serde(default)]` means a file missing this section entirely, or
/// missing `paths` within it, loads with an empty list (5.10: "older files
/// load with an empty list").
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BookmarkSettings {
    pub paths: Vec<String>,
}

impl BookmarkSettings {
    /// The index of the first entry that is the same folder as `path`
    /// (F24.2, F24.5): `same_url_folder` (F41.17, Q232) when either side
    /// looks like an F41.1 URL, otherwise `same_folder` (F6.14) -
    /// case-insensitive, and ignoring one trailing `\` on either side - so
    /// `d:\x\` finds `D:\X`, and `\\SRV\share\` finds `\\srv\share`.
    pub fn position(&self, path: &str) -> Option<usize> {
        self.paths
            .iter()
            .position(|p| same_bookmark_folder(p, path))
    }

    /// F24.5: appends `path` unless `position(path)` already finds it in the
    /// list. Returns `(index, added)`: `(self.paths.len() - 1, true)` for a
    /// fresh append, or the existing entry's index and `false`, with the list
    /// left unchanged, for a duplicate.
    pub fn add(&mut self, path: &str) -> (usize, bool) {
        if let Some(i) = self.position(path) {
            return (i, false);
        }
        self.paths.push(path.to_string());
        (self.paths.len() - 1, true)
    }

    /// F24.6: removes the entry at `index`. Returns `false`, changing
    /// nothing, when `index` is out of range.
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.paths.len() {
            return false;
        }
        self.paths.remove(index);
        true
    }

    /// F24.6: swaps the entry at `index` with its neighbour above (`up ==
    /// true`) or below (`up == false`), returning the new index. Returns
    /// `None`, changing nothing, when `index` is out of range or already at
    /// that edge (the first entry for `up`, the last for down).
    pub fn move_entry(&mut self, index: usize, up: bool) -> Option<usize> {
        if index >= self.paths.len() {
            return None;
        }
        let other = if up {
            index.checked_sub(1)?
        } else {
            let other = index + 1;
            if other >= self.paths.len() {
                return None;
            }
            other
        };
        self.paths.swap(index, other);
        Some(other)
    }
}

/// `BookmarkSettings::{position, add}`'s own entry-equality rule (F24.5,
/// F41.17): `same_url_folder` when either `a` or `b` looks like an F41.1 URL
/// (a remote bookmark never collides with a local/UNC one, and checking
/// either side catches a URL entry compared against plain text too),
/// otherwise `same_folder`.
fn same_bookmark_folder(a: &str, b: &str) -> bool {
    if looks_like_url(a) || looks_like_url(b) {
        same_url_folder(a, b)
    } else {
        same_folder(Path::new(a), Path::new(b))
    }
}

/// F41.17's duplicate rule for a remote bookmark entry (Q232): parses `a`
/// and `b` as F41.1 URLs and compares the resulting `ServerKey`s (scheme,
/// user and host compared case-sensitively except `host`, which is folded
/// to ASCII lower case first with `to_ascii_lowercase` - the same folding
/// `AppState::server_key_for_url` uses for session identity, never
/// `to_lowercase`'s full-Unicode folding, so a non-ASCII host can never
/// compare differently here than it does for an actual connection - plus
/// the port) and their absolute paths exactly, case-sensitively - the same
/// comparison F41.9's "same server, same path" onto/into-itself check uses.
/// `false` whenever either side fails to parse as a URL, or its path is not
/// already absolute (F41.3's shown text - the only text a bookmark ever
/// stores for a remote folder, via Insert, F24.5/F41.17 - is always
/// absolute, never `~`-relative or the bare-home form).
pub fn same_url_folder(a: &str, b: &str) -> bool {
    let (server_a, path_a) = match url_server_and_path(a) {
        Some(parsed) => parsed,
        None => return false,
    };
    let (server_b, path_b) = match url_server_and_path(b) {
        Some(parsed) => parsed,
        None => return false,
    };
    server_a == server_b && path_a == path_b
}

/// `same_url_folder`'s own parse step: `text` as a `ServerKey` (an absent
/// user becomes the empty string, consistent on both sides of the
/// comparison) and its absolute `RemotePath`, or `None` when `text` does not
/// parse as a URL at all, or parses with a `Home`/`HomeRelative` path (never
/// a bookmark's own stored text, see `same_url_folder`'s doc comment).
fn url_server_and_path(text: &str) -> Option<(ServerKey, RemotePath)> {
    let url = parse_url(text).ok()?;
    let UrlPath::Absolute(path) = url.path else {
        return None;
    };
    let server = ServerKey {
        scheme: url.scheme,
        user: url.user.unwrap_or_default(),
        host: url.host.to_ascii_lowercase(),
        host_shown: url.host,
        port: url.port.unwrap_or_else(|| url.scheme.default_port()),
    };
    Some((server, path))
}

/// F41.17's Ctrl+P key (Q230, task T208): `text`'s own `ServerKey` - scheme,
/// user, host and port, "not the bookmark text" - if it is a remote
/// (`sftp://`/`scp://`/`ftps://`) bookmark with an absolute path, reusing
/// [`url_server_and_path`]'s own parse step so this can never disagree with
/// [`same_url_folder`] about which bookmarks are remote ones. `None` for a
/// local, UNC or archive bookmark (or any text that fails to parse as a
/// URL) - `AppState::toggle_bookmark_password`'s and `ui/panel_view.rs`'s own
/// " · password saved" marker both call this instead of parsing the text a
/// second way.
pub(crate) fn bookmark_password_key(text: &str) -> Option<ServerKey> {
    url_server_and_path(text).map(|(server, _)| server)
}

/// F30.1's cap on the number of history entries (Q150): "At most 200
/// entries. When an addition makes it 201, the oldest entry is dropped."
pub const COMMAND_HISTORY_CAP: usize = 200;

/// The `[command_history]` section of the settings file (F30.2): the
/// command line's history of submitted texts, oldest first and newest last.
/// `#[serde(default)]` means a file missing this section entirely, or
/// missing `commands` within it, loads with an empty list (F30.2: "The
/// default is an empty list").
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandHistorySettings {
    pub commands: Vec<String>,
}

impl CommandHistorySettings {
    /// F30.1: records a submitted command-line text.
    ///
    /// Trims `text` first. An empty result changes nothing and returns
    /// `false` (Enter on an empty or whitespace-only field records
    /// nothing). A result exactly equal to the current newest entry also
    /// changes nothing and returns `false` (submitting the newest entry
    /// again is a no-op). Otherwise every existing entry equal to the
    /// trimmed text is removed (so a duplicate moves to the newest
    /// position instead of accumulating), the trimmed text is appended as
    /// the newest entry, [`Self::enforce_cap`] runs, and this returns
    /// `true`.
    pub fn record(&mut self, text: &str) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.commands.last().map(String::as_str) == Some(trimmed) {
            return false;
        }
        self.commands.retain(|c| c != trimmed);
        self.commands.push(trimmed.to_string());
        self.enforce_cap();
        true
    }

    /// F30.2: drops entries from the front while there are more than
    /// [`COMMAND_HISTORY_CAP`], keeping the newest ones in order.
    pub fn enforce_cap(&mut self) {
        if self.commands.len() > COMMAND_HISTORY_CAP {
            let excess = self.commands.len() - COMMAND_HISTORY_CAP;
            self.commands.drain(..excess);
        }
    }

    /// F30.5: the indices (ascending, so oldest first) of the entries that
    /// contain `query` anywhere in them, compared after `to_lowercase()` on
    /// both sides (Unicode lowercase). An empty `query` matches every entry.
    pub fn matches(&self, query: &str) -> Vec<usize> {
        let needle = query.to_lowercase();
        self.commands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect()
    }
}

/// The `[window]` section of the settings file (F33.1): the main window's
/// last-seen normal placement (`x`, `y`, `width`, `height`, `dpi`, every one
/// optional, F33.3) plus whether it was last seen maximized (not optional -
/// every window is either maximized or not, so there is no "unknown" state to
/// default away). `#[serde(skip_serializing_if = "Option::is_none")]` on each
/// placement field is what makes the default value serialize as only
/// `maximized = false` (5.18: "The default `WindowSettings` writes only
/// `maximized = false`; absent values are not written"), the same way an
/// absent placement loads: [`WindowSettings::normal`] is `None` unless every
/// one of the five is present and in range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpi: Option<u32>,
    pub maximized: bool,
}

/// A fully-known normal placement (F33.1): the window's frame top-left (`x`,
/// `y`, physical pixels) and its content area's size (`width`, `height`,
/// logical pixels), plus the DPI (`dpi`, 96 at 100 %) of the monitor it was
/// on. Returned by [`WindowSettings::normal`] only once every field has
/// passed its F33.3 range check, so code that holds a `NormalPlacement`
/// never has to re-check those ranges itself (`window_geometry.rs`'s
/// `title_bar_rect`, `startup_size_raw`, `fallback_size_clamp`,
/// `startup_position`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
}

impl WindowSettings {
    /// F33.3: `Some` only when `x`, `y`, `width`, `height` and `dpi` are all
    /// `Some` and in range - `width`/`height` from 100 to 100000, `dpi` from
    /// 48 to 960, `x`/`y` from -1000000 to 1000000 - otherwise `None` (a
    /// missing value, or one hand-edited out of range, means "no usable
    /// normal placement", not an error: F33.3's "Otherwise the window opens
    /// at the default size and place, as today, with no error").
    pub fn normal(&self) -> Option<NormalPlacement> {
        let x = self.x?;
        let y = self.y?;
        let width = self.width?;
        let height = self.height?;
        let dpi = self.dpi?;
        if !(100..=100_000).contains(&width) || !(100..=100_000).contains(&height) {
            return None;
        }
        if !(48..=960).contains(&dpi) {
            return None;
        }
        if !(-1_000_000..=1_000_000).contains(&x) || !(-1_000_000..=1_000_000).contains(&y) {
            return None;
        }
        Some(NormalPlacement {
            x,
            y,
            width,
            height,
            dpi,
        })
    }

    /// Returns `self` with its five placement fields replaced by `p`'s,
    /// `maximized` kept as-is. Not called by `GeometryTracker::observe`
    /// itself (which builds its candidate `WindowSettings` by hand instead);
    /// today this is only a test-suite convenience for building a
    /// `WindowSettings` from a `NormalPlacement` without restating
    /// `maximized`, though it is part of this module's public, documented
    /// surface (docs/DESIGN.md section 5.18) for any future caller with the
    /// same need.
    pub fn with_normal(self, p: NormalPlacement) -> Self {
        Self {
            x: Some(p.x),
            y: Some(p.y),
            width: Some(p.width),
            height: Some(p.height),
            dpi: Some(p.dpi),
            maximized: self.maximized,
        }
    }
}

/// The `[pack]` section of the settings file (F45.12): the last compression
/// level used in the F45 Pack dialog. `level` is `i64`, not `u8`, so a
/// hand-edited value outside the dialog's `0..=9` range (including a
/// negative one) still deserializes instead of making the whole file
/// invalid; [`PackSettings::effective_level`] is what maps an out-of-range
/// value back to the default, per F33.3's "out of range means absent"
/// precedent. `#[serde(default)]` means a file missing this section
/// entirely, or missing `level` within it, loads with `level` at its
/// default (F45.12: "an older file without it loads as 6").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackSettings {
    pub level: i64,
}

impl Default for PackSettings {
    fn default() -> Self {
        // 6 is the `zip` crate's documented `Deflated` default (2.38), also
        // `ops::pack::DEFAULT_PACK_LEVEL` once T234 adds it.
        Self { level: 6 }
    }
}

impl PackSettings {
    /// F45.12: `level` as a `u8` when it is in the dialog's `0..=9` range,
    /// otherwise the default, 6 (F33.3's "out of range means absent"
    /// precedent: a hand-edited `level = 10`, `level = -1` or `level = 42`
    /// all load as the default rather than making the file invalid).
    pub fn effective_level(&self) -> u8 {
        if (0..=9).contains(&self.level) {
            self.level as u8
        } else {
            Self::default().level as u8
        }
    }
}

/// The whole settings file (F6.5's schema). `#[serde(default)]` on the
/// struct (and on every section struct nested inside it) is what makes
/// missing keys take their default value and makes a completely empty file
/// parse to `Settings::default()` (F6.6). Unknown keys are ignored: this is
/// serde's ordinary behaviour for a struct without `deny_unknown_fields`, so
/// no extra attribute is needed for that half of F6.6.
///
/// `theme` (F9, `ThemeSettings`) holds the `[theme]` section: the active
/// theme's name (F9.8) and the user's custom themes. `general` (F17.6) and
/// `panels` (F18.1) hold the `[general]` and `[panels]` sections T37 adds,
/// `programs` (F21.8, F22.7) holds `[programs]`, `bookmarks` (F24.7) holds
/// `[bookmarks]`, `command_history` (F30.2) holds `[command_history]`,
/// `window` (F33.1) holds `[window]`, and `pack` (F45.12) holds `[pack]`.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub quick_search: QuickSearchSettings,
    pub theme: ThemeSettings,
    pub general: GeneralSettings,
    pub panels: PanelSettings,
    pub programs: ProgramSettings,
    pub bookmarks: BookmarkSettings,
    pub command_history: CommandHistorySettings,
    pub window: WindowSettings,
    pub pack: PackSettings,
}

/// The result of loading `settings.toml` from a settings folder (F6.6).
///
/// `Loaded(Settings)` is left unboxed (not `Loaded(Box<Settings>)`): every
/// caller matches on this by value right away (`AppState`/`main.rs`, and
/// every test in `tests/settings.rs`/`tests/app.rs`), so boxing would only
/// add indirection with no benefit - `LoadOutcome` is never stored long-term
/// or passed around in a hot loop. T110 (F33's `window: WindowSettings`
/// field) is what pushes `Settings`' size past clippy's `large_enum_variant`
/// threshold relative to `Invalid`'s `String`/`Missing`'s unit variant.
#[allow(clippy::large_enum_variant)]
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

/// The location file's name inside the app folder, `location.toml` (F6.13).
pub const LOCATION_FILE_NAME: &str = "location.toml";

/// Where the settings file lives: the app folder (`%APPDATA%\Commander`) by
/// default, or a user-chosen folder (F6.12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsLocation {
    /// `%APPDATA%\Commander`, from [`default_app_dir`]. Also where the
    /// location file lives ([`SettingsLocation::location_file`]), regardless
    /// of `folder`.
    pub app_dir: PathBuf,
    /// The folder that holds `settings.toml`. Equal to `app_dir` by default;
    /// the user can point it elsewhere (F6.12-F6.16).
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

    /// `<app_dir>\location.toml` (F6.13) - always under `app_dir`, not
    /// `folder`, since the location file has to be found without already
    /// knowing where the settings folder is (Q36).
    pub fn location_file(&self) -> PathBuf {
        self.app_dir.join(LOCATION_FILE_NAME)
    }

    /// Whether `folder` is the app folder, using [`same_folder`]'s F6.14
    /// comparison. F6.13: "When the settings folder is the app folder, the
    /// location file does not exist" - [`sync_location_file`] uses this to
    /// decide whether to remove the location file or write it.
    pub fn is_default(&self) -> bool {
        same_folder(&self.folder, &self.app_dir)
    }
}

/// `%APPDATA%\Commander`, or `None` if the `APPDATA` environment variable is
/// not set (F6.9). Windows always sets `APPDATA` for a normal user session,
/// so `None` is an edge case (a stripped-down or misconfigured environment),
/// not the common path.
#[cfg(windows)]
pub fn default_app_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("Commander"))
}

/// `~/Library/Application Support/Commander` on macOS, or
/// `$XDG_CONFIG_HOME/commander` (falling back to `~/.config/commander` when
/// that variable is unset or empty) on Linux (F23.12, later pass T73). `None`
/// only in the edge case that `HOME` itself is not set.
#[cfg(not(windows))]
pub fn default_app_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("Library/Application Support/Commander"))
    } else {
        let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty());
        match xdg_config_home {
            Some(dir) => Some(PathBuf::from(dir).join("commander")),
            None => {
                let home = std::env::var_os("HOME")?;
                Some(PathBuf::from(home).join(".config/commander"))
            }
        }
    }
}

/// Serializes `settings` to a TOML string (the same text [`save_to`] writes
/// on success). Falls back to an empty string on the (practically
/// unreachable today, but real from T28 onward) case that `Settings` fails to
/// serialize, rather than panicking - see [`SettingsError::Serialize`]'s doc
/// comment. This fallback is fine here because `to_toml_string` never touches
/// disk; it exists for callers outside this module (tests, mainly) that want
/// the exact text a save would write without saving. `move_settings`'s own
/// read-back check (F6.15 step 3) does not use it - it re-loads the saved
/// file with `load_from` and compares the resulting `Settings` values for
/// equality instead; `save_to` itself does its own fallible serialization
/// rather than calling this function, precisely so it never writes that empty
/// fallback to disk.
pub fn to_toml_string(settings: &Settings) -> String {
    toml::to_string_pretty(settings).unwrap_or_default()
}

/// Parses a TOML string into a `Settings` value (F6.6): missing keys take
/// their default, unknown keys are ignored, and anything else that doesn't
/// parse (malformed TOML, or a value serde rejects such as an invalid `mode`
/// string) is an error carrying the parser's message. F30.2: the command
/// history is capped at [`COMMAND_HISTORY_CAP`] here, so every load path
/// (startup, [`load_from`], the F6.16 move check) sees at most that many
/// entries, even when the file on disk holds more.
pub fn from_toml_str(text: &str) -> Result<Settings, SettingsError> {
    let mut settings: Settings =
        toml::from_str(text).map_err(|e| SettingsError::Parse(e.to_string()))?;
    settings.command_history.enforce_cap();
    Ok(settings)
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

/// Saves `settings` to `path` (F6.5). Serialization happens before anything
/// touches disk, and any error from it (unreachable for today's plain
/// `Settings`, but reachable from T28 onward) is returned as
/// [`SettingsError::Serialize`] instead of writing an empty file over a good
/// one; the actual write goes through [`write_via_tmp_and_rename`], shared
/// with [`sync_location_file`] since F6.5 says the location file "is written
/// the same way".
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), SettingsError> {
    let text =
        toml::to_string_pretty(settings).map_err(|e| SettingsError::Serialize(e.to_string()))?;
    write_via_tmp_and_rename(path, &text)
}

/// Writes `text` to `path` (F6.5): creates `path`'s parent directory if it
/// doesn't exist yet, writes the text to `<path>.tmp` in the same directory
/// (flushing and `fsync`-ing it before the rename, so the data is actually on
/// disk and not just the rename's metadata), and then renames it over `path`.
/// `std::fs::rename` on Windows (same volume, which this always is -
/// `path.tmp` sits right next to `path`) replaces an existing destination
/// file, so a crash between the write and the rename leaves the previous
/// `path` untouched, and a crash during the write leaves only a `.tmp` file
/// behind, never a half-written `path`. If the write or the rename then
/// fails, the `.tmp` file is removed on a best-effort basis before returning
/// the error, so a failed save never leaves litter behind (F6.15).
fn write_via_tmp_and_rename(path: &Path, text: &str) -> Result<(), SettingsError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_path = tmp_path_for(path);
    if let Err(e) = write_and_sync(&tmp_path, text) {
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

// ---- T31 (F6.12-F6.16, Q22): the movable settings file -------------------

/// F6.14's folder-equality rule: two folders are "the same" when they are
/// equal after trimming, dropping one trailing `\`, and comparing
/// case-insensitively - so `D:\Cfg\` and `d:\cfg` are the same folder, but
/// `D:\Cfg` and `D:\Cfg\Sub` are not. `SettingsLocation::is_default` and
/// `AppState::confirm_dialog`'s OK sequence (5.2, T31) both use this instead
/// of `Path`'s own `PartialEq` (which doesn't ignore case).
#[cfg(windows)]
pub fn same_folder(a: &Path, b: &Path) -> bool {
    normalize_folder_for_compare(a) == normalize_folder_for_compare(b)
}

/// `path`'s display text, trimmed, with at most one trailing `\` dropped,
/// lowercased - the normal form [`same_folder`] compares.
#[cfg(windows)]
fn normalize_folder_for_compare(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.trim();
    let without_trailing_slash = trimmed.strip_suffix('\\').unwrap_or(trimmed);
    without_trailing_slash.to_lowercase()
}

/// The non-Windows twin (F23.12, later pass T73, Q101): the same trim-and-
/// drop-one-trailing-separator rule, but with `/` as the separator and a
/// case-*sensitive* compare - `same_folder` is otherwise Windows-style (case-
/// insensitive, because NTFS is), and Q101 left deciding the non-Windows rule
/// to this pass. Most Linux filesystems (ext4 and friends) are case-sensitive
/// by default, and this one rule is shared between macOS and Linux rather
/// than split further, so it is the rule applied on both.
#[cfg(not(windows))]
pub fn same_folder(a: &Path, b: &Path) -> bool {
    normalize_folder_for_compare(a) == normalize_folder_for_compare(b)
}

/// `path`'s display text, trimmed, with at most one trailing `/` dropped -
/// the normal form [`same_folder`] compares, off Windows.
#[cfg(not(windows))]
fn normalize_folder_for_compare(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.trim();
    trimmed.strip_suffix('/').unwrap_or(trimmed).to_string()
}

/// F6.12's `Folder:` field / F6.15 step 1: parses raw folder text into an
/// absolute path. An empty or whitespace-only `text` means the app folder
/// (F6.12: "An empty or whitespace-only field means the app folder"). Any
/// other `text` must be an absolute path with a drive letter (`D:\Settings`);
/// anything else - a relative path (`cfg`), a rooted-but-driveless path
/// (`\cfg`), a drive-relative path (`D:cfg`) or a UNC path
/// (`\\server\share\cfg`) - is the F6.15 step 1 error.
#[cfg(windows)]
pub fn parse_folder_text(text: &str, app_dir: &Path) -> Result<PathBuf, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(app_dir.to_path_buf());
    }
    let path = PathBuf::from(trimmed);
    let has_drive_prefix = matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            )
    );
    if has_drive_prefix && path.is_absolute() {
        Ok(path)
    } else {
        Err("Settings folder must be an absolute path on a drive, such as D:\\Settings".to_string())
    }
}

/// The non-Windows twin (F23.12, later pass T73): there is no drive-letter
/// concept, so any absolute path (one starting with `/`) is accepted.
#[cfg(not(windows))]
pub fn parse_folder_text(text: &str, app_dir: &Path) -> Result<PathBuf, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(app_dir.to_path_buf());
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err("Settings folder must be an absolute path, such as /home/me/settings".to_string())
    }
}

/// The result of reading `<app_dir>\location.toml` at startup (F6.6, F6.13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationOutcome {
    /// The file does not exist: the settings folder is the app folder.
    Default,
    /// The file exists and its `folder` value passes the F6.15 step 1 check:
    /// the settings folder is that folder.
    Custom(PathBuf),
    /// The file exists but could not be read, was not valid TOML, or named a
    /// missing or invalid `folder` - `reason` is the underlying error text.
    Invalid { reason: String },
}

/// The `location.toml` schema (5.1): a single required `folder` key. Not
/// `#[serde(default)]`, so a file missing `folder` fails to deserialize
/// (F6.6: "with a missing or invalid `folder`" is one of the Invalid cases).
#[derive(Deserialize)]
struct LocationFile {
    folder: String,
}

/// Read-only counterpart of [`LocationFile`], borrowing the string it writes
/// rather than owning it, for [`sync_location_file`].
#[derive(Serialize)]
struct LocationFileRef<'a> {
    folder: &'a str,
}

/// Reads `<app_dir>\location.toml` (F6.6). `main.rs` calls this before
/// `load_from` (5.2 "Settings file"), so the settings folder is known before
/// the settings file itself is loaded.
pub fn read_location_file(app_dir: &Path) -> LocationOutcome {
    let path = app_dir.join(LOCATION_FILE_NAME);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LocationOutcome::Default,
        Err(e) => {
            return LocationOutcome::Invalid {
                reason: e.to_string(),
            }
        }
    };
    let parsed: LocationFile = match toml::from_str(&text) {
        Ok(parsed) => parsed,
        Err(e) => {
            return LocationOutcome::Invalid {
                reason: e.to_string(),
            }
        }
    };
    match parse_folder_text(&parsed.folder, app_dir) {
        Ok(folder) => LocationOutcome::Custom(folder),
        Err(reason) => LocationOutcome::Invalid { reason },
    }
}

/// F6.13/F6.14: brings `loc.location_file()` in line with `loc.folder` -
/// removes it if `loc.is_default()` (removing an already-missing file is not
/// an error, so this is safe to call unconditionally), otherwise writes
/// `folder = "<loc.folder>"` to it via [`write_via_tmp_and_rename`], the same
/// `.tmp` + rename technique [`save_to`] uses (F6.5).
pub fn sync_location_file(loc: &SettingsLocation) -> Result<(), SettingsError> {
    let path = loc.location_file();
    if loc.is_default() {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    } else {
        let folder = loc.folder.to_string_lossy().into_owned();
        let text = toml::to_string_pretty(&LocationFileRef { folder: &folder })
            .map_err(|e| SettingsError::Serialize(e.to_string()))?;
        write_via_tmp_and_rename(&path, &text)
    }
}

/// The outcome of a successful [`move_settings`] (F6.15 steps 2-4 and 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// F6.15 step 6's message, when the old file existed but could not be
    /// deleted - the move still counts as done (`Ok`) in that case, and the
    /// caller (`AppState::confirm_dialog`) opens an Error dialog with it.
    pub old_file_error: Option<String>,
}

/// F6.15 steps 2, 3, 4 and 6, strictly in that order. Step 1 (the
/// absolute-path-with-a-drive-letter check) is the caller's job, via
/// [`parse_folder_text`]; step 5 (swapping in the new settings/location and
/// closing the dialog) is also the caller's, since this function never
/// touches `AppState`. `Err` carries the step 2-4 message; on `Err`, the old
/// settings file and the location file are exactly as they were before the
/// call, and any new settings file this call created has already been
/// removed again - the old file is never deleted until steps 3 and 4 have
/// both succeeded.
pub fn move_settings(
    from: &SettingsLocation,
    new_folder: &Path,
    settings: &Settings,
) -> Result<Moved, String> {
    let new_path = new_folder.join(SETTINGS_FILE_NAME);
    let old_path = from.file();

    // Captured before anything below writes to disk. `same_folder`/F6.14
    // (and so `SettingsLocation::is_default`) only compares folder text, not
    // canonical paths, so `new_folder` can be a different STRING that still
    // names the exact same directory as `from.folder` - a trailing `\` or
    // `/`, a different drive-letter case, or a `<folder>\.` suffix. In that
    // case `old_path` and `new_path` are the same file, and step 3 below
    // overwrites it intentionally; step 6 must then never "clean up" that
    // same file thinking it's the old one, whether by seeing it exists (it
    // does - step 3 just wrote it) or via the canonicalize check below. If
    // there was no file at `old_path` before this call at all, step 6 must
    // never delete anything either.
    let old_existed = old_path.exists();

    // Step 2 (Q37): never overwrite an existing file at the new location.
    // `try_exists` (rather than `exists`) is used so that an error telling
    // apart from "not found" (e.g. access denied) is not silently treated as
    // "nothing there" and papered over.
    match new_path.try_exists() {
        Ok(true) => {
            return Err(format!(
                "\"{}\" already exists. Choose another folder or remove that file.",
                new_path.display()
            ));
        }
        Ok(false) => {}
        Err(e) => {
            return Err(format!(
                "Settings could not be saved to \"{}\": {e}",
                new_path.display()
            ));
        }
    }

    // Step 3: create the new folder (`save_to` creates any missing parents)
    // and save the settings there, then read them back and compare with what
    // was saved (F6.8's round-trip equality, reused here as the read-back
    // check).
    if let Err(e) = save_to(&new_path, settings) {
        return Err(format!(
            "Settings could not be saved to \"{}\": {e}",
            new_path.display()
        ));
    }
    let read_back_matches =
        matches!(load_from(&new_path), LoadOutcome::Loaded(loaded) if &loaded == settings);
    if !read_back_matches {
        if let Err(e) = std::fs::remove_file(&new_path) {
            return Err(format!(
                "Settings could not be saved to \"{}\": the saved file could not be read back \
                 (the new file \"{}\" could not be removed: {e})",
                new_path.display(),
                new_path.display()
            ));
        }
        return Err(format!(
            "Settings could not be saved to \"{}\": the saved file could not be read back",
            new_path.display()
        ));
    }

    // Step 4: record (or clear) the location file for the new folder.
    let new_loc = SettingsLocation {
        app_dir: from.app_dir.clone(),
        folder: new_folder.to_path_buf(),
    };
    if let Err(e) = sync_location_file(&new_loc) {
        if let Err(remove_err) = std::fs::remove_file(&new_path) {
            return Err(format!(
                "The settings location could not be recorded in \"{}\": {e} (the new file \"{}\" \
                 could not be removed: {remove_err})",
                new_loc.location_file().display(),
                new_path.display()
            ));
        }
        return Err(format!(
            "The settings location could not be recorded in \"{}\": {e}",
            new_loc.location_file().display()
        ));
    }

    // Step 6: only now that steps 3 and 4 have both succeeded, best-effort
    // delete the old file. Folders are never deleted. Skip the delete
    // entirely when there was no old file to begin with, or when `old_path`
    // and `new_path` turn out to be the same file on disk (a same-folder
    // alias, see the `old_existed` comment above) - in both cases deleting
    // would either be a no-op error or would destroy the file step 3 just
    // wrote.
    let old_file_error = if !old_existed || paths_name_the_same_file(&old_path, &new_path) {
        None
    } else {
        std::fs::remove_file(&old_path).err().map(|e| {
            format!(
                "Settings were moved to \"{}\", but the old file \"{}\" could not be removed: {e}",
                new_path.display(),
                old_path.display()
            )
        })
    };

    Ok(Moved { old_file_error })
}

/// Whether `a` and `b` canonicalize to the same file on disk. Used only as
/// [`move_settings`] step 6's extra guard against deleting the very file step
/// 3 just wrote (see the `old_existed` comment there): a folder-text alias
/// (trailing `\`/`/`, drive-letter case, `<folder>\.`) can make `old_path` and
/// `new_path` differ as strings but name the same file. `false` on any
/// `canonicalize` error (e.g. a path that no longer exists), since that means
/// there is nothing to conflate them on.
fn paths_name_the_same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_has_prefix_mode() {
        assert_eq!(Settings::default().quick_search.mode, MatchMode::Prefix);
    }

    /// F17.6: the default settings ask for a close confirmation.
    #[test]
    fn default_settings_has_confirm_exit_true() {
        assert!(Settings::default().general.confirm_exit);
        assert!(GeneralSettings::default().confirm_exit);
    }

    /// F18.7: the default settings use the combo box.
    #[test]
    fn default_settings_has_combo_drive_selector() {
        assert_eq!(
            Settings::default().panels.drive_selector,
            DriveSelector::Combo
        );
        assert_eq!(
            PanelSettings::default().drive_selector,
            DriveSelector::Combo
        );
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

    // ---- T76 (F24): BookmarkSettings's list operations -------------------

    /// F24.7: the default bookmark list is empty.
    #[test]
    fn default_bookmark_settings_is_empty() {
        assert_eq!(BookmarkSettings::default().paths, Vec::<String>::new());
        assert_eq!(Settings::default().bookmarks.paths, Vec::<String>::new());
    }

    /// 5.10/Q101: `position` ignores case and one trailing `\`, for a local
    /// path (`d:\x\` finds `D:\X`).
    #[cfg(windows)]
    #[test]
    fn position_ignores_case_and_one_trailing_backslash_for_local_path() {
        let bookmarks = BookmarkSettings {
            paths: vec![r"D:\X".to_string()],
        };
        assert_eq!(bookmarks.position(r"d:\x\"), Some(0));
    }

    /// Q101 (F23.12, later pass T73): off Windows, `position` still ignores
    /// one trailing `/`, but the compare is case-*sensitive* (most Unix
    /// filesystems are) - `/a/B/` still finds `/a/B`, but `/a/b` does not,
    /// since that names a different filesystem location there.
    #[cfg(unix)]
    #[test]
    fn position_ignores_one_trailing_slash_but_is_case_sensitive_off_windows() {
        let bookmarks = BookmarkSettings {
            paths: vec!["/a/B".to_string()],
        };
        assert_eq!(
            bookmarks.position("/a/B/"),
            Some(0),
            "a trailing slash alone must still match"
        );
        assert_eq!(
            bookmarks.position("/a/b"),
            None,
            "a case difference must not match off Windows"
        );
    }

    /// The same rule for a UNC path (`\\SRV\share\` finds `\\srv\share`).
    #[cfg(windows)]
    #[test]
    fn position_ignores_case_and_one_trailing_backslash_for_unc_path() {
        let bookmarks = BookmarkSettings {
            paths: vec![r"\\srv\share".to_string()],
        };
        assert_eq!(bookmarks.position(r"\\SRV\share\"), Some(0));
    }

    /// `position` finds nothing when no entry matches.
    #[test]
    fn position_is_none_when_nothing_matches() {
        let bookmarks = BookmarkSettings {
            paths: vec![r"D:\X".to_string()],
        };
        assert_eq!(bookmarks.position(r"D:\Y"), None);
    }

    /// F24.5: a fresh append returns `(len - 1, true)` and the path is added
    /// at the end.
    #[test]
    fn add_appends_a_new_path() {
        let mut bookmarks = BookmarkSettings {
            paths: vec![r"D:\X".to_string()],
        };
        assert_eq!(bookmarks.add(r"D:\Y"), (1, true));
        assert_eq!(
            bookmarks.paths,
            vec![r"D:\X".to_string(), r"D:\Y".to_string()]
        );
    }

    /// F24.5/Q101: adding a path that is already in the list (compared as
    /// `position` does) returns the existing index and `false`, and the list
    /// is left unchanged.
    #[cfg(windows)]
    #[test]
    fn add_a_duplicate_returns_existing_index_unchanged() {
        let mut bookmarks = BookmarkSettings {
            paths: vec![r"D:\X".to_string()],
        };
        assert_eq!(bookmarks.add(r"d:\x\"), (0, false));
        assert_eq!(bookmarks.paths, vec![r"D:\X".to_string()]);
    }

    /// F24.6: `remove` removes the entry in range.
    #[test]
    fn remove_in_range_removes_the_entry() {
        let mut bookmarks = BookmarkSettings {
            paths: vec![r"D:\X".to_string(), r"D:\Y".to_string()],
        };
        assert!(bookmarks.remove(0));
        assert_eq!(bookmarks.paths, vec![r"D:\Y".to_string()]);
    }

    /// F24.6: `remove` out of range changes nothing and returns `false`.
    #[test]
    fn remove_out_of_range_changes_nothing() {
        let mut bookmarks = BookmarkSettings {
            paths: vec![r"D:\X".to_string()],
        };
        assert!(!bookmarks.remove(1));
        assert_eq!(bookmarks.paths, vec![r"D:\X".to_string()]);

        let mut empty = BookmarkSettings::default();
        assert!(!empty.remove(0));
        assert_eq!(empty.paths, Vec::<String>::new());
    }

    /// F24.6: `move_entry` swaps an entry with its neighbour above.
    #[test]
    fn move_entry_up_swaps_with_the_previous_entry() {
        let mut bookmarks = BookmarkSettings {
            paths: vec!["a".to_string(), "b".to_string(), "c".to_string()],
        };
        assert_eq!(bookmarks.move_entry(1, true), Some(0));
        assert_eq!(bookmarks.paths, vec!["b", "a", "c"]);
    }

    /// F24.6: `move_entry` swaps an entry with its neighbour below.
    #[test]
    fn move_entry_down_swaps_with_the_next_entry() {
        let mut bookmarks = BookmarkSettings {
            paths: vec!["a".to_string(), "b".to_string(), "c".to_string()],
        };
        assert_eq!(bookmarks.move_entry(1, false), Some(2));
        assert_eq!(bookmarks.paths, vec!["a", "c", "b"]);
    }

    /// F24.6: `move_entry` does nothing at the top edge (`up`) or the bottom
    /// edge (down).
    #[test]
    fn move_entry_at_the_edges_changes_nothing() {
        let mut bookmarks = BookmarkSettings {
            paths: vec!["a".to_string(), "b".to_string()],
        };
        assert_eq!(bookmarks.move_entry(0, true), None);
        assert_eq!(bookmarks.paths, vec!["a", "b"]);
        assert_eq!(bookmarks.move_entry(1, false), None);
        assert_eq!(bookmarks.paths, vec!["a", "b"]);
    }

    /// F24.6: `move_entry` out of range changes nothing and returns `None`.
    #[test]
    fn move_entry_out_of_range_changes_nothing() {
        let mut bookmarks = BookmarkSettings {
            paths: vec!["a".to_string()],
        };
        assert_eq!(bookmarks.move_entry(5, true), None);
        assert_eq!(bookmarks.move_entry(5, false), None);
        assert_eq!(bookmarks.paths, vec!["a"]);
    }

    /// `move_entry` on an empty list changes nothing and returns `None`,
    /// regardless of direction.
    #[test]
    fn move_entry_on_an_empty_list_changes_nothing() {
        let mut bookmarks = BookmarkSettings::default();
        assert_eq!(bookmarks.move_entry(0, true), None);
        assert_eq!(bookmarks.move_entry(0, false), None);
        assert_eq!(bookmarks.paths, Vec::<String>::new());
    }

    /// `same_folder` (and so `position`/`add`) drops at most one trailing
    /// `\`, so a drive root written as `C:\` and the same root written
    /// without the backslash, `C:`, compare equal - consistent with F24.5's
    /// own example (`D:\x` locally, `D:\` at a drive root).
    #[cfg(windows)]
    #[test]
    fn position_treats_drive_root_with_and_without_trailing_backslash_as_same() {
        let bookmarks = BookmarkSettings {
            paths: vec![r"C:\".to_string()],
        };
        assert_eq!(bookmarks.position("C:"), Some(0));

        let mut bookmarks = BookmarkSettings {
            paths: vec!["C:".to_string()],
        };
        assert_eq!(bookmarks.add(r"C:\"), (0, false));
        assert_eq!(bookmarks.paths, vec!["C:".to_string()]);
    }

    /// An empty path and a whitespace-only path both normalise to the empty
    /// string (`normalize_folder_for_compare` trims first), so `position`
    /// treats them as the same folder as each other and as a literal empty
    /// entry already in the list.
    #[test]
    fn position_and_add_treat_empty_and_whitespace_only_paths_as_the_same_folder() {
        let bookmarks = BookmarkSettings {
            paths: vec![String::new()],
        };
        assert_eq!(bookmarks.position(""), Some(0));
        assert_eq!(bookmarks.position("   "), Some(0));

        let mut bookmarks = BookmarkSettings {
            paths: vec!["   ".to_string()],
        };
        assert_eq!(bookmarks.add(""), (0, false));
        assert_eq!(bookmarks.paths, vec!["   ".to_string()]);
    }

    /// `position` on a completely empty list is `None` for an empty-string
    /// path too (there is nothing to match, not even itself).
    #[test]
    fn position_of_empty_path_on_empty_list_is_none() {
        let bookmarks = BookmarkSettings::default();
        assert_eq!(bookmarks.position(""), None);
    }

    /// F24.5/Q101: when several differently-cased/trailing-slash variants of
    /// the same folder are added in turn, the list keeps only the FIRST
    /// one's original spelling - later "duplicate" calls never rewrite the
    /// stored entry's casing or trailing slash.
    #[cfg(windows)]
    #[test]
    fn repeated_adds_of_case_and_slash_variants_keep_the_first_entrys_spelling() {
        let mut bookmarks = BookmarkSettings::default();
        assert_eq!(bookmarks.add(r"D:\Projects"), (0, true));
        assert_eq!(bookmarks.add(r"d:\projects"), (0, false));
        assert_eq!(bookmarks.add(r"D:\PROJECTS\"), (0, false));
        assert_eq!(bookmarks.add(r"D:\Projects\"), (0, false));
        assert_eq!(bookmarks.paths, vec![r"D:\Projects".to_string()]);
    }

    /// The same, for a UNC path: repeated case/trailing-slash variants never
    /// replace the originally stored spelling.
    #[cfg(windows)]
    #[test]
    fn repeated_adds_of_unc_case_and_slash_variants_keep_the_first_entrys_spelling() {
        let mut bookmarks = BookmarkSettings::default();
        assert_eq!(bookmarks.add(r"\\srv\share\docs"), (0, true));
        assert_eq!(bookmarks.add(r"\\SRV\share\docs"), (0, false));
        assert_eq!(bookmarks.add(r"\\srv\share\docs\"), (0, false));
        assert_eq!(bookmarks.paths, vec![r"\\srv\share\docs".to_string()]);
    }

    // ---- T202 (F41.17): BookmarkSettings's URL entries, via same_url_folder

    /// F41.17: a second Insert of the exact same remote folder is a
    /// duplicate, like any other bookmark.
    #[test]
    fn add_a_duplicate_remote_url_returns_existing_index_unchanged() {
        let mut bookmarks = BookmarkSettings {
            paths: vec!["sftp://bob@srv/home/bob/docs".to_string()],
        };
        assert_eq!(bookmarks.add("sftp://bob@srv/home/bob/docs"), (0, false));
        assert_eq!(
            bookmarks.paths,
            vec!["sftp://bob@srv/home/bob/docs".to_string()]
        );
    }

    /// F41.17/Q232: unlike a local path, a remote URL's path is compared
    /// case-SENSITIVELY, so `/home/bob/Docs` is a different bookmark from
    /// `/home/bob/docs`.
    #[test]
    fn position_compares_a_remote_urls_path_case_sensitively() {
        let bookmarks = BookmarkSettings {
            paths: vec!["sftp://bob@srv/home/bob/docs".to_string()],
        };
        assert_eq!(bookmarks.position("sftp://bob@srv/home/bob/Docs"), None);
    }

    /// F41.17/Q232: the server part of a remote URL (here, the host) is
    /// still compared the way `ServerKey` always does - case-insensitively -
    /// even though the path is case-sensitive.
    #[test]
    fn position_compares_a_remote_urls_host_case_insensitively() {
        let bookmarks = BookmarkSettings {
            paths: vec!["sftp://bob@srv/home/bob/docs".to_string()],
        };
        assert_eq!(bookmarks.position("sftp://bob@SRV/home/bob/docs"), Some(0));
    }

    /// A different user, port or scheme on an otherwise identical URL is a
    /// different server, so never a duplicate.
    #[test]
    fn position_treats_a_different_user_port_or_scheme_as_a_different_server() {
        let bookmarks = BookmarkSettings {
            paths: vec!["sftp://bob@srv/home/bob/docs".to_string()],
        };
        assert_eq!(bookmarks.position("sftp://alice@srv/home/bob/docs"), None);
        assert_eq!(
            bookmarks.position("sftp://bob@srv:2222/home/bob/docs"),
            None
        );
        assert_eq!(bookmarks.position("scp://bob@srv/home/bob/docs"), None);
    }

    /// A remote URL entry never collides with a local or UNC entry, however
    /// their text happens to compare byte-for-byte.
    #[test]
    fn a_remote_url_and_a_local_path_never_match() {
        let bookmarks = BookmarkSettings {
            paths: vec![r"D:\home\bob\docs".to_string()],
        };
        assert_eq!(bookmarks.position("sftp://bob@srv/home/bob/docs"), None);

        let bookmarks = BookmarkSettings {
            paths: vec!["sftp://bob@srv/home/bob/docs".to_string()],
        };
        assert_eq!(bookmarks.position(r"D:\home\bob\docs"), None);
    }

    /// Two different, independently typed URLs that fail to parse (e.g. a
    /// rejected scheme) are never considered the same folder just because
    /// they are equal as text after `same_folder`'s own case-folding -
    /// `same_bookmark_folder` routes to `same_url_folder` whenever either
    /// side merely *looks like* a URL, and `same_url_folder` itself returns
    /// `false` on a parse failure, never falling back to `same_folder`.
    #[test]
    fn an_unparseable_url_like_entry_never_matches_via_same_folder_fallback() {
        let bookmarks = BookmarkSettings {
            paths: vec!["ftp://bob@srv/home/bob/docs".to_string()],
        };
        assert_eq!(bookmarks.position("ftp://bob@srv/home/bob/docs"), None);
    }

    /// F41.17: Insert's own duplicate rule end to end through `add`, mirroring
    /// `repeated_adds_of_case_and_slash_variants_keep_the_first_entrys_spelling`
    /// for a remote URL: repeated "duplicate" adds never replace the first
    /// entry's own spelling.
    #[test]
    fn repeated_adds_of_a_remote_url_case_variant_keep_the_first_entrys_spelling() {
        let mut bookmarks = BookmarkSettings::default();
        assert_eq!(bookmarks.add("sftp://bob@srv/home/bob/docs"), (0, true));
        assert_eq!(bookmarks.add("sftp://bob@SRV/home/bob/docs"), (0, false));
        assert_eq!(
            bookmarks.paths,
            vec!["sftp://bob@srv/home/bob/docs".to_string()]
        );
    }

    // ---- T202 independent tester pass: same_url_folder edge cases beyond --
    // ---- the programmer's own round (same server/path, scheme, port, ------
    // ---- trailing slash and local-path-never-matches cases) ---------------

    /// Two otherwise identical URLs that differ ONLY by port (both explicit,
    /// neither the scheme's default) are a different server, never a
    /// duplicate - `ServerKey`'s own `Eq` includes `port`.
    #[test]
    fn same_url_folder_rejects_two_urls_differing_only_by_port() {
        assert!(!same_url_folder(
            "sftp://bob@srv:2222/home/bob/docs",
            "sftp://bob@srv:2223/home/bob/docs",
        ));
    }

    /// Two otherwise identical URLs that differ ONLY by scheme - `sftp://`
    /// vs `ftps://`, not the `scp://`/`sftp://` pair the programmer's own
    /// test already covers - are a different server too (F41.17/Q232: the
    /// `ServerKey` comparison includes `scheme`).
    #[test]
    fn same_url_folder_rejects_sftp_vs_ftps_on_an_otherwise_identical_url() {
        assert!(!same_url_folder(
            "sftp://bob@srv/home/bob/docs",
            "ftps://bob@srv/home/bob/docs",
        ));
    }

    /// The same server and path, but one URL has a trailing `/` and the
    /// other does not, ARE the same folder - F41.1's own grammar drops a
    /// trailing slash except at the root (`parse_url_trailing_slash_dropped_
    /// except_root` in `remote/mod.rs`), so `same_url_folder`'s path
    /// comparison, which runs on the already-parsed `RemotePath`s rather than
    /// the raw text, never sees a difference here.
    #[test]
    fn same_url_folder_matches_despite_a_trailing_slash_on_one_side() {
        assert!(same_url_folder(
            "sftp://bob@srv/home/bob/docs",
            "sftp://bob@srv/home/bob/docs/",
        ));
    }

    /// The same, the other way round (trailing slash on the first argument,
    /// not the second) - `same_url_folder` must not be order-sensitive about
    /// which side carries the slash.
    #[test]
    fn same_url_folder_matches_despite_a_trailing_slash_on_the_other_side() {
        assert!(same_url_folder(
            "sftp://bob@srv/home/bob/docs/",
            "sftp://bob@srv/home/bob/docs",
        ));
    }

    /// A remote URL entry compared against a plain Windows local path must
    /// never match, never panic, and never have the local path misread as a
    /// malformed URL - even when the local path's text contains a scheme
    /// word as a plain substring (not as its own `scheme://` prefix, so
    /// `looks_like_url` must not be fooled into treating it as one).
    #[test]
    fn same_url_folder_never_matches_or_panics_on_a_windows_path_containing_a_scheme_word() {
        assert!(!same_url_folder(
            "sftp://bob@srv/home/bob/docs",
            r"C:\Users\bob\sftp\docs",
        ));
        assert!(!same_bookmark_folder(
            "sftp://bob@srv/home/bob/docs",
            r"C:\Users\bob\sftp\docs",
        ));
        // And the reverse argument order, and a UNC-shaped local path too -
        // none of these panic, and none of them match.
        assert!(!same_url_folder(
            r"\\srv\sftp\bob\docs",
            "sftp://bob@srv/home/bob/docs",
        ));
        assert!(!same_bookmark_folder(
            r"\\srv\sftp\bob\docs",
            "sftp://bob@srv/home/bob/docs",
        ));
    }

    // ---- T100 (F30): CommandHistorySettings's record/enforce_cap/matches -

    fn example_history() -> CommandHistorySettings {
        CommandHistorySettings {
            commands: vec![
                r"cd D:\Projects".to_string(),
                "git status".to_string(),
                "dir /b".to_string(),
                "git log --oneline".to_string(),
                "notepad todo.txt".to_string(),
            ],
        }
    }

    /// F30.1: `record` trims the text before storing it.
    #[test]
    fn record_trims_the_text() {
        let mut history = CommandHistorySettings::default();
        assert!(history.record("  dir  "));
        assert_eq!(history.commands, vec!["dir".to_string()]);
    }

    /// F30.1: an empty or whitespace-only field records nothing.
    #[test]
    fn record_empty_or_whitespace_only_changes_nothing() {
        let mut history = CommandHistorySettings::default();
        assert!(!history.record(""));
        assert!(!history.record("   "));
        assert_eq!(history.commands, Vec::<String>::new());
    }

    /// F30.1: a new text is appended as the newest entry.
    #[test]
    fn record_appends_a_new_text() {
        let mut history = CommandHistorySettings {
            commands: vec!["dir /b".to_string()],
        };
        assert!(history.record("git status"));
        assert_eq!(
            history.commands,
            vec!["dir /b".to_string(), "git status".to_string()]
        );
    }

    /// F30.1: recording an existing, non-newest entry moves it to the end,
    /// with the rest of the list in the same order.
    #[test]
    fn record_an_older_duplicate_moves_it_to_the_end() {
        let mut history = CommandHistorySettings {
            commands: vec!["a".to_string(), "b".to_string(), "c".to_string()],
        };
        assert!(history.record("a"));
        assert_eq!(
            history.commands,
            vec!["b".to_string(), "c".to_string(), "a".to_string()]
        );
    }

    /// F30.1: recording a text that appears more than once (not just
    /// adjacent or at the end) removes every matching entry, not only the
    /// first one found, before appending the newest copy.
    #[test]
    fn record_removes_every_matching_duplicate_not_just_the_first() {
        let mut history = CommandHistorySettings {
            commands: vec![
                "a".to_string(),
                "x".to_string(),
                "a".to_string(),
                "b".to_string(),
            ],
        };
        assert!(history.record("a"));
        assert_eq!(
            history.commands,
            vec!["x".to_string(), "b".to_string(), "a".to_string()]
        );
    }

    /// F30.1: recording the current newest entry again changes nothing.
    #[test]
    fn record_the_newest_entry_again_changes_nothing() {
        let mut history = CommandHistorySettings {
            commands: vec!["a".to_string(), "b".to_string()],
        };
        assert!(!history.record("b"));
        assert_eq!(history.commands, vec!["a".to_string(), "b".to_string()]);
    }

    /// F30.1: texts are compared exactly (case included), so `DIR` and
    /// `dir` are both kept as separate entries.
    #[test]
    fn record_is_case_sensitive() {
        let mut history = CommandHistorySettings {
            commands: vec!["dir".to_string()],
        };
        assert!(history.record("DIR"));
        assert_eq!(history.commands, vec!["dir".to_string(), "DIR".to_string()]);
    }

    /// F30.1: 200 entries plus a new one gives 200, with the oldest gone.
    #[test]
    fn record_past_the_cap_drops_the_oldest() {
        let commands: Vec<String> = (0..COMMAND_HISTORY_CAP).map(|i| i.to_string()).collect();
        let mut history = CommandHistorySettings { commands };
        assert!(history.record("new"));
        assert_eq!(history.commands.len(), COMMAND_HISTORY_CAP);
        assert_eq!(history.commands.first(), Some(&"1".to_string()));
        assert_eq!(history.commands.last(), Some(&"new".to_string()));
    }

    /// F30.1: recording an already-present entry while at the cap keeps the
    /// length at the cap and drops nothing extra (the duplicate removal and
    /// the single append cancel out).
    #[test]
    fn record_existing_entry_at_the_cap_keeps_the_cap() {
        let commands: Vec<String> = (0..COMMAND_HISTORY_CAP).map(|i| i.to_string()).collect();
        let mut history = CommandHistorySettings { commands };
        assert!(history.record("0"));
        assert_eq!(history.commands.len(), COMMAND_HISTORY_CAP);
        assert_eq!(history.commands.first(), Some(&"1".to_string()));
        assert_eq!(history.commands.last(), Some(&"0".to_string()));
    }

    /// F30.2: `enforce_cap` keeps the last 200 entries, in order, from a
    /// list of 250.
    #[test]
    fn enforce_cap_keeps_the_newest_200_in_order() {
        let commands: Vec<String> = (0..250).map(|i| i.to_string()).collect();
        let mut history = CommandHistorySettings { commands };
        history.enforce_cap();
        assert_eq!(history.commands.len(), COMMAND_HISTORY_CAP);
        assert_eq!(history.commands.first(), Some(&"50".to_string()));
        assert_eq!(history.commands.last(), Some(&"249".to_string()));
    }

    /// F30.2: `enforce_cap` leaves a list at or under the cap unchanged.
    #[test]
    fn enforce_cap_leaves_a_short_list_unchanged() {
        let mut history = CommandHistorySettings {
            commands: vec!["a".to_string(), "b".to_string()],
        };
        history.enforce_cap();
        assert_eq!(history.commands, vec!["a".to_string(), "b".to_string()]);

        let commands: Vec<String> = (0..COMMAND_HISTORY_CAP).map(|i| i.to_string()).collect();
        let mut history = CommandHistorySettings { commands };
        let before = history.commands.clone();
        history.enforce_cap();
        assert_eq!(history.commands, before);
    }

    /// F30.5's examples table, on the example history (`cd D:\Projects`,
    /// `git status`, `dir /b`, `git log --oneline`, `notepad todo.txt`,
    /// oldest first).
    #[test]
    fn matches_follows_the_f30_5_examples_table() {
        let history = example_history();
        assert_eq!(history.matches(""), vec![0, 1, 2, 3, 4]);
        assert_eq!(history.matches("git"), vec![1, 3]);
        assert_eq!(history.matches("LOG"), vec![3]);
        assert_eq!(history.matches("status"), vec![1]);
        assert_eq!(history.matches("o"), vec![0, 3, 4]);
        assert_eq!(history.matches("git l"), vec![3]);
        assert_eq!(history.matches(r"d:\p"), vec![0]);
        assert_eq!(history.matches("x"), vec![4]);
        assert_eq!(history.matches("zz"), Vec::<usize>::new());
    }

    /// F30.5: the comparison lowercases both sides with Unicode rules, so
    /// `ÄB` matches an entry holding `xäby`.
    #[test]
    fn matches_is_unicode_case_insensitive() {
        let history = CommandHistorySettings {
            commands: vec!["xäby".to_string()],
        };
        assert_eq!(history.matches("ÄB"), vec![0]);
    }

    // ---- T110 (F33): WindowSettings::normal/with_normal ------------------

    /// F33.1: the default `WindowSettings` writes only `maximized = false`
    /// (every placement field absent, since `x`/`y`/`width`/`height`/`dpi`
    /// are all `None` and `skip_serializing_if` drops them).
    #[test]
    fn default_window_settings_writes_only_maximized_false() {
        assert_eq!(
            toml::to_string_pretty(&WindowSettings::default()).expect("serialize"),
            "maximized = false\n"
        );
        let text = to_toml_string(&Settings::default());
        assert!(text.contains("[window]"), "{text}");
        assert!(text.contains("maximized = false"), "{text}");
        assert!(!text.contains("x ="), "{text}");
    }

    fn full_window_settings() -> WindowSettings {
        WindowSettings {
            x: Some(3000),
            y: Some(200),
            width: Some(1200),
            height: Some(800),
            dpi: Some(96),
            maximized: false,
        }
    }

    /// F33.3: `normal()` is `Some` for a fully-populated, in-range value, and
    /// at every boundary (100/100000 for width and height, 48/960 for dpi,
    /// -1000000/1000000 for x and y).
    #[test]
    fn normal_is_some_for_valid_values_and_every_boundary() {
        let w = full_window_settings();
        assert_eq!(
            w.normal(),
            Some(NormalPlacement {
                x: 3000,
                y: 200,
                width: 1200,
                height: 800,
                dpi: 96,
            })
        );

        for (width, height, dpi, x, y) in [
            (100, 100, 48, -1_000_000, -1_000_000),
            (100_000, 100_000, 960, 1_000_000, 1_000_000),
        ] {
            let boundary = WindowSettings {
                x: Some(x),
                y: Some(y),
                width: Some(width),
                height: Some(height),
                dpi: Some(dpi),
                maximized: false,
            };
            assert!(
                boundary.normal().is_some(),
                "expected Some for width={width} height={height} dpi={dpi} x={x} y={y}"
            );
        }
    }

    /// F33.3: `normal()` is `None` for a value just outside each boundary,
    /// one field at a time, with every other field left valid.
    #[test]
    fn normal_is_none_just_outside_every_boundary() {
        let base = full_window_settings();

        let cases: [(WindowSettings, &str); 10] = [
            (
                WindowSettings {
                    width: Some(99),
                    ..base
                },
                "width below",
            ),
            (
                WindowSettings {
                    width: Some(100_001),
                    ..base
                },
                "width above",
            ),
            (
                WindowSettings {
                    height: Some(99),
                    ..base
                },
                "height below",
            ),
            (
                WindowSettings {
                    height: Some(100_001),
                    ..base
                },
                "height above",
            ),
            (
                WindowSettings {
                    dpi: Some(47),
                    ..base
                },
                "dpi below",
            ),
            (
                WindowSettings {
                    dpi: Some(961),
                    ..base
                },
                "dpi above",
            ),
            (
                WindowSettings {
                    x: Some(-1_000_001),
                    ..base
                },
                "x below",
            ),
            (
                WindowSettings {
                    x: Some(1_000_001),
                    ..base
                },
                "x above",
            ),
            (
                WindowSettings {
                    y: Some(-1_000_001),
                    ..base
                },
                "y below",
            ),
            (
                WindowSettings {
                    y: Some(1_000_001),
                    ..base
                },
                "y above",
            ),
        ];
        for (w, label) in cases {
            assert_eq!(w.normal(), None, "expected None for {label}");
        }
    }

    /// F33.3: `normal()` is `None` when any one of the five values is
    /// missing, one at a time.
    #[test]
    fn normal_is_none_when_any_value_is_missing() {
        let base = full_window_settings();
        assert_eq!(WindowSettings { x: None, ..base }.normal(), None);
        assert_eq!(WindowSettings { y: None, ..base }.normal(), None);
        assert_eq!(
            WindowSettings {
                width: None,
                ..base
            }
            .normal(),
            None
        );
        assert_eq!(
            WindowSettings {
                height: None,
                ..base
            }
            .normal(),
            None
        );
        assert_eq!(WindowSettings { dpi: None, ..base }.normal(), None);
        assert_eq!(WindowSettings::default().normal(), None);
    }

    /// `with_normal` replaces the five placement fields with `p`'s, keeping
    /// `maximized` as it was.
    #[test]
    fn with_normal_replaces_placement_keeps_maximized() {
        let w = WindowSettings {
            maximized: true,
            ..Default::default()
        };
        let p = NormalPlacement {
            x: 10,
            y: 20,
            width: 300,
            height: 400,
            dpi: 96,
        };
        assert_eq!(
            w.with_normal(p),
            WindowSettings {
                x: Some(10),
                y: Some(20),
                width: Some(300),
                height: Some(400),
                dpi: Some(96),
                maximized: true,
            }
        );
    }
}
