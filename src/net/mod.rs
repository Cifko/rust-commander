//! Network shares by UNC path (F23): the pure, egui-free parts.
//!
//! See `docs/DESIGN.md` section 5.9 ("Additions and rules for F23"). This
//! module holds the UNC text parser (F23.1), the share and path types, the
//! in-memory credentials (F23.5), the error texts (F23.8), the mount registry
//! that maps a share to the local folder it is reached through (F23.4, F23.6)
//! and the `NetBackend` seam. It touches no OS API and no window itself; the
//! real backends are `windows::SystemNetBackend` (T72) and
//! `linux::SystemNetBackend` (T75).

pub mod linux;
pub mod windows;
pub mod worker;

use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::fs::{sort_entries, Entry, EntryKind};

/// How long a share read may take before the UI gives up on it (F23.9).
pub const NET_TIMEOUT: Duration = Duration::from_secs(20);

/// The text of the F23.1 "share name missing" error. Shortened since F23.14
/// (T79): a bare `\\server` now lists the server's shares (`parse_unc_target`
/// returns `UncTarget::Server` for it) rather than always being rejected, so
/// the old "browsing is not supported" sentence no longer applies; this text
/// is reached only through `parse_unc`, which still errors on a bare server
/// (5.9 "UNC parsing", 5.11).
const SHARE_MISSING: &str = "Type a share name after the server, for example \\\\srv\\share.";

/// A server and a share, as the user typed them (F23.1).
///
/// Equality is ASCII case-insensitive on both fields, because SMB names are
/// case-insensitive. The letter case is still kept for display.
#[derive(Debug, Clone)]
pub struct ShareName {
    pub server: String,
    pub share: String,
}

impl PartialEq for ShareName {
    fn eq(&self, other: &Self) -> bool {
        self.server.eq_ignore_ascii_case(&other.server)
            && self.share.eq_ignore_ascii_case(&other.share)
    }
}

impl Eq for ShareName {}

impl Hash for ShareName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.server.to_ascii_lowercase().hash(state);
        self.share.to_ascii_lowercase().hash(state);
    }
}

impl ShareName {
    /// The share root as text: `\\server\share\` (F23.1, F23.6).
    pub fn root_text(&self) -> String {
        format!(r"\\{}\{}\", self.server, self.share)
    }

    /// The share without the trailing separator: `\\server\share`. `pub(crate)`
    /// (not just module-private) so `app.rs` can build F23.6's "share is not
    /// open" message (`map_transfer_target`), which needs this exact,
    /// no-trailing-separator form.
    pub(crate) fn base_text(&self) -> String {
        format!(r"\\{}\{}", self.server, self.share)
    }
}

/// A path inside a share: the share plus the folders below its root.
///
/// `rest` holds the folder names after folding, so it never contains `.`,
/// `..` or empty names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncPath {
    pub share: ShareName,
    pub rest: Vec<String>,
}

impl UncPath {
    /// The path as shown to the user: `\\s\sh\` for the root, or
    /// `\\s\sh\a\b` inside (F23.6).
    pub fn display(&self) -> String {
        let mut text = self.share.root_text();
        text.push_str(&self.rest.join(r"\"));
        text
    }

    /// The same text as a `PathBuf`.
    pub fn windows_path(&self) -> PathBuf {
        PathBuf::from(self.display())
    }
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// Trims the text and removes one pair of surrounding double quotes (F23.1).
fn unquoted(text: &str) -> &str {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        &text[1..text.len() - 1]
    } else {
        text
    }
}

/// The text after the two leading separators, if there are two. On Windows
/// `/` counts as `\`, so `\/`, `/\` and `//` all start a UNC path. Elsewhere
/// only `\\` does.
fn strip_unc_prefix(body: &str) -> Option<&str> {
    let sep = |c: char| c == '\\' || (cfg!(windows) && c == '/');
    let mut chars = body.char_indices();
    match (chars.next(), chars.next()) {
        (Some((_, first)), Some((i, second))) if sep(first) && sep(second) => {
            Some(&body[i + second.len_utf8()..])
        }
        _ => None,
    }
}

/// True when the text, after trimming and removing one pair of quotes, ends
/// with a path separator (`\` or `/` - both fold a trailing folder
/// separator everywhere once past the UNC prefix, F23.1's "`\\srv\share/docs`
/// gives `[docs]` on every OS"). `pub(crate)` so `app.rs`'s
/// `map_transfer_target` (5.9 "Display") can tell whether a trailing
/// separator must be re-appended after mapping UNC text to a share's local
/// path - `UncPath::rest` itself drops any trailing empty piece, so that
/// information doesn't survive `parse_unc`.
pub(crate) fn ends_with_separator(text: &str) -> bool {
    unquoted(text).chars().next_back().is_some_and(is_sep)
}

/// True when the text is a UNC path (F23.1): after trimming and removing one
/// pair of quotes, it starts with two backslashes. On Windows `/` counts as
/// `\`, so `//` and mixed forms count too.
pub fn looks_like_unc(text: &str) -> bool {
    strip_unc_prefix(unquoted(text)).is_some()
}

/// What a UNC-looking text names (F23.1, F23.14): a share and the folders
/// below it (`Path`), or just a server with no share typed yet (`Server`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UncTarget {
    Server(String),
    Path(UncPath),
}

/// Parses UNC text (F23.1), classifying a bare server (F23.14) rather than
/// rejecting it.
///
/// Returns the full F23.1 "not supported" text when the text is rejected.
/// Nothing is contacted here. `parse_unc` is built on top of this: it maps
/// `Server(_)` to [`SHARE_MISSING`], for callers (the Copy/Move target field,
/// 5.11) that still want a share, not a server.
pub fn parse_unc_target(text: &str) -> Result<UncTarget, String> {
    let body = unquoted(text);
    let not_supported = || format!("\"{body}\" is not a supported network path.");

    let rest = strip_unc_prefix(body).ok_or_else(not_supported)?;
    // An empty server, as in `\\\x`.
    if rest.starts_with(is_sep) {
        return Err(not_supported());
    }

    let pieces: Vec<&str> = rest.split(is_sep).filter(|p| !p.is_empty()).collect();
    let server = *pieces.first().ok_or_else(not_supported)?;
    if matches!(server, "?" | "." | "..") {
        return Err(not_supported());
    }
    let Some(&share) = pieces.get(1) else {
        return Ok(UncTarget::Server(server.to_string()));
    };
    if matches!(share, "." | "..") {
        return Err(not_supported());
    }

    let mut folders: Vec<String> = Vec::new();
    for piece in &pieces[2..] {
        match *piece {
            "." => {}
            ".." => {
                folders.pop();
            }
            name => folders.push(name.to_string()),
        }
    }

    Ok(UncTarget::Path(UncPath {
        share: ShareName {
            server: server.to_string(),
            share: share.to_string(),
        },
        rest: folders,
    }))
}

/// Parses UNC text into a share and folders (F23.1).
///
/// Returns the full F23.1 error text when the text is rejected. Nothing is
/// contacted here.
pub fn parse_unc(text: &str) -> Result<UncPath, String> {
    match parse_unc_target(text)? {
        UncTarget::Path(unc) => Ok(unc),
        UncTarget::Server(_) => Err(SHARE_MISSING.to_string()),
    }
}

/// `Some(server)` when `path`'s whole text is `\\server` (F23.14): two
/// backslashes, then one non-empty name with no `\` or `/` that is not `?`,
/// `.` or `..`. This is a share list's path (5.11 "Share-list panels").
pub fn server_of_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let rest = text.strip_prefix(r"\\")?;
    if rest.is_empty() || rest.contains(['\\', '/']) || matches!(rest, "?" | "." | "..") {
        return None;
    }
    Some(rest.to_string())
}

/// F23.14's relative text in a share list: `/` counts as `\` on Windows, the
/// text is split on separators, `.` is dropped, and `..` pops and stops at
/// the server. `None` when nothing is left; otherwise `\\server\a\b`.
pub fn join_server(server: &str, text: &str) -> Option<String> {
    let sep = |c: char| c == '\\' || (cfg!(windows) && c == '/');
    let mut folded: Vec<&str> = Vec::new();
    for piece in text.split(sep).filter(|p| !p.is_empty()) {
        match piece {
            "." => {}
            ".." => {
                folded.pop();
            }
            name => folded.push(name),
        }
    }
    if folded.is_empty() {
        return None;
    }
    Some(format!(r"\\{server}\{}", folded.join(r"\")))
}

/// A user name and password for one server, kept in memory only (F23.5).
///
/// It has no serde impls, and `Debug` never prints the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("password", &"***")
            .finish()
    }
}

/// Splits `DOMAIN\user` into the domain and the user (F23.5).
///
/// `user@domain` and a plain `user` are returned whole, with no domain.
pub fn split_user(user: &str) -> (Option<&str>, &str) {
    match user.split_once('\\') {
        Some((domain, name)) if !domain.is_empty() && !name.is_empty() => (Some(domain), name),
        _ => (None, user),
    }
}

/// Why a share could not be opened, before the text is built (F23.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// The share refused access. The string is the OS reason, or empty (F23.5).
    AccessDenied(String),
    /// The server cannot be found or reached. The string is the OS reason.
    Unreachable(String),
    /// The server has no such share.
    NoShare,
    /// Windows is already connected to the server under another user name
    /// (OS error 1219).
    CredentialConflict,
    /// A tool the backend needs is missing. The string is the full F23.8 text.
    /// Only the later macOS and Linux backends produce it (Q81).
    ToolMissing(String),
    /// Any other failure. The string is the OS reason.
    Other(String),
}

/// The OS's text for an I/O error, without Rust's ` (os error N)` suffix.
/// Shared by `worker.rs` (F23.8's `Read` text) and `windows.rs`
/// (`classify_windows_error`'s reason text).
pub(crate) fn os_text(e: &io::Error) -> String {
    let text = e.to_string();
    match (e.raw_os_error(), text.rfind(" (os error ")) {
        (Some(_), Some(cut)) => text[..cut].to_string(),
        _ => text,
    }
}

/// `": <reason>"`, or nothing when the reason is empty.
fn with_reason(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}

/// The F23.8/F23.14 text for Windows error 1219 (already connected to the
/// server under another user name), shared by [`net_error_message`] and
/// [`share_list_error_message`] so the two copies cannot drift apart.
fn credential_conflict_message(server: &str) -> String {
    format!(
        "Windows is already connected to the server \"{server}\" with a different user name. \
Close that connection first, or use the same user name."
    )
}

/// The F23.8 Error dialog text for a share-level failure.
pub fn net_error_message(err: &NetError, share: &ShareName) -> String {
    match err {
        NetError::AccessDenied(reason) | NetError::Other(reason) => {
            format!(
                "Cannot open \"{}\"{}",
                share.root_text(),
                with_reason(reason)
            )
        }
        NetError::Unreachable(reason) => format!(
            "Cannot reach the server \"{}\"{}",
            share.server,
            with_reason(reason)
        ),
        NetError::NoShare => format!("The share \"{}\" does not exist.", share.base_text()),
        NetError::CredentialConflict => credential_conflict_message(&share.server),
        NetError::ToolMissing(text) => text.clone(),
    }
}

/// The F23.8 text for a read that gets no result within `NET_TIMEOUT` (F23.9).
pub fn timeout_message(server: &str) -> String {
    format!(
        "The server \"{}\" did not respond within {} seconds.",
        server,
        NET_TIMEOUT.as_secs()
    )
}

/// The F23.14 "Errors" Error dialog text for a share-list failure.
pub fn share_list_error_message(err: &NetError, server: &str) -> String {
    match err {
        NetError::Unreachable(reason) => {
            format!(
                "Cannot reach the server \"{server}\"{}",
                with_reason(reason)
            )
        }
        NetError::CredentialConflict => credential_conflict_message(server),
        NetError::ToolMissing(text) => text.clone(),
        NetError::AccessDenied(reason) | NetError::Other(reason) => format!(
            "Cannot list the shares of \"\\\\{server}\"{}",
            with_reason(reason)
        ),
        NetError::NoShare => format!("Cannot list the shares of \"\\\\{server}\""),
    }
}

/// The F23.14 text for a share list with no row to show (an empty list, or
/// one with only `$` shares).
pub fn no_shares_message(server: &str) -> String {
    format!("The server \"{server}\" has no shared folders to show.")
}

/// A share that is open, and the local folder it is reached through.
///
/// `local_root` is either a UNC root (`\\srv\share\`, the Windows backend) or
/// a local folder that stands for the share (a mount folder, or a tempdir in
/// tests). `owned` marks mounts the app made and must close at exit (F23.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub share: ShareName,
    pub local_root: PathBuf,
    pub owned: bool,
}

/// A server's disk shares (F23.14), as `NetBackend::list_shares` reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareList {
    /// The share names as the server reports them, in any order.
    pub names: Vec<String>,
    /// The owned `\\server\IPC$` connection made to list with credentials
    /// (5.11 "Credentials", Q112), or `None` when listing used no credentials.
    pub session: Option<Mount>,
}

/// `Dir` entries for the shares to show (F23.14, Q109, Q110): empty names,
/// names ending in `$` and case-insensitive duplicates (the first one wins)
/// are dropped, then the rest are sorted as F1.2 sorts directories. No
/// `Parent` row - a share list is always a root.
pub fn share_entries(names: &[String]) -> Vec<Entry> {
    let mut seen: Vec<String> = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    for name in names {
        if name.is_empty() || name.ends_with('$') {
            continue;
        }
        let folded = name.to_lowercase();
        if seen.contains(&folded) {
            continue;
        }
        seen.push(folded);
        entries.push(Entry {
            name: name.clone(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: false,
        });
    }
    sort_entries(&mut entries);
    entries
}

/// True when the path starts with `\\`, the form of a UNC path. `pub(crate)`
/// so callers outside this module (F52.4: `PanelState::start_dir_size`
/// excluding SMB share listings, which are opened as plain UNC paths through
/// `std::fs` with both `archive` and `remote` staying `None`) can reuse this
/// one check instead of duplicating the `\\` test.
pub(crate) fn is_unc_path(path: &Path) -> bool {
    path.to_string_lossy().starts_with(r"\\")
}

impl Mount {
    /// The local path of a path inside this share.
    pub fn local_path(&self, unc: &UncPath) -> PathBuf {
        if is_unc_path(&self.local_root) {
            return unc.windows_path();
        }
        let mut path = self.local_root.clone();
        for part in &unc.rest {
            path.push(part);
        }
        path
    }
}

/// The text every platform without a real backend refuses with, both for a
/// share connect ([`NoNetBackend::connect`]) and, since F23.14, for listing a
/// server's shares ([`NetBackend::list_shares`]'s default body).
const NO_BACKEND_TEXT: &str =
    "Network shares are disabled in this build (no network backend configured).";

/// The seam between the app and the OS share support (5.9 "Test seam").
///
/// `connect` makes the share reachable and returns where it is. `disconnect`
/// undoes an owned mount (best effort). `list_shares` lists a server's disk
/// shares (F23.14); its default body refuses, so `NoNetBackend` and every
/// test fake that implements only `connect`/`disconnect` keep compiling
/// unchanged (5.11).
pub trait NetBackend: Send + Sync + 'static {
    fn connect(&self, share: &ShareName, creds: Option<&Credentials>) -> Result<Mount, NetError>;
    fn disconnect(&self, mount: &Mount);

    fn list_shares(
        &self,
        _server: &str,
        _creds: Option<&Credentials>,
    ) -> Result<ShareList, NetError> {
        Err(NetError::Other(NO_BACKEND_TEXT.to_string()))
    }
}

/// The default backend: refuses every share (F23.12 on platforms without a
/// backend, and tests that do not use a fake).
pub struct NoNetBackend;

impl NetBackend for NoNetBackend {
    fn connect(&self, _share: &ShareName, _creds: Option<&Credentials>) -> Result<Mount, NetError> {
        Err(NetError::Other(NO_BACKEND_TEXT.to_string()))
    }

    fn disconnect(&self, _mount: &Mount) {}
}

/// The open shares of this session (F23.4, F23.6).
#[derive(Debug, Default, Clone)]
pub struct Mounts {
    list: Vec<Mount>,
}

impl Mounts {
    /// Adds a mount, replacing the entry for the same share. `owned` is
    /// OR'd with the entry it replaces (if any), rather than overwritten
    /// outright: a stale no-credentials `Open` result landing after a
    /// with-credentials `Open` has already connected (`owned: true`) must
    /// not silently turn that into `owned: false` and leak the connection at
    /// exit, since `take_owned`/`disconnect_all` would then never see it.
    pub fn add(&mut self, mount: Mount) {
        match self.list.iter_mut().find(|m| m.share == mount.share) {
            Some(slot) => {
                let owned = slot.owned || mount.owned;
                *slot = mount;
                slot.owned = owned;
            }
            None => self.list.push(mount),
        }
    }

    /// The mount for a share, ignoring case.
    pub fn by_share(&self, share: &ShareName) -> Option<&Mount> {
        self.list.iter().find(|m| &m.share == share)
    }

    /// The mount whose `local_root` contains `path`. The deepest one wins.
    pub fn containing(&self, path: &Path) -> Option<&Mount> {
        self.list
            .iter()
            .filter(|m| path.starts_with(&m.local_root))
            .max_by_key(|m| m.local_root.components().count())
    }

    /// True when the path is inside an open share, or (on Windows) is a UNC path.
    pub fn is_network(&self, path: &Path) -> bool {
        self.containing(path).is_some() || (cfg!(windows) && is_unc_path(path))
    }

    /// The share root that a panel in `path` may not leave (F23.4).
    pub fn share_root_of(&self, path: &Path) -> Option<PathBuf> {
        if let Some(mount) = self.containing(path) {
            return Some(mount.local_root.clone());
        }
        if cfg!(windows) && is_unc_path(path) {
            let text = path.to_string_lossy();
            if let Ok(unc) = parse_unc(&text) {
                return Some(PathBuf::from(unc.share.root_text()));
            }
        }
        None
    }

    /// The path as the user sees it (F23.6): `\\srv\share\...` inside a
    /// mount, and the path unchanged elsewhere.
    pub fn display_path(&self, path: &Path) -> String {
        let Some(mount) = self.containing(path) else {
            return path.display().to_string();
        };
        if is_unc_path(&mount.local_root) {
            return path.display().to_string();
        }
        let relative = path
            .strip_prefix(&mount.local_root)
            .unwrap_or(Path::new(""));
        let parts: Vec<String> = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let mut text = mount.share.root_text();
        text.push_str(&parts.join(r"\"));
        text
    }

    /// The local path of a UNC path whose share is open, or `None` if it is not.
    pub fn to_local(&self, unc: &UncPath) -> Option<PathBuf> {
        self.by_share(&unc.share).map(|m| m.local_path(unc))
    }

    /// Removes and returns the mounts the app made (F23.10). Others stay.
    pub fn take_owned(&mut self) -> Vec<Mount> {
        let (owned, kept): (Vec<Mount>, Vec<Mount>) = std::mem::take(&mut self.list)
            .into_iter()
            .partition(|m| m.owned);
        self.list = kept;
        owned
    }
}
