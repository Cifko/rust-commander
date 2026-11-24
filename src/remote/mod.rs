//! F41's egui-free URL and path core (DESIGN.md 5.21, task T194): remote
//! server identity ([`Scheme`], [`ServerKey`], [`Endpoint`]), remote paths
//! ([`RemotePath`], [`UrlPath`]), the URL parser ([`looks_like_url`],
//! [`parse_url`]) that implements F41.1's exact syntax and rejection texts,
//! the `cd`/path-field resolver for an already-open remote panel
//! ([`resolve_typed`], Q232), the F41.3 display text ([`RemoteLoc::shown`])
//! and the F41.17 two-tier history redaction ([`redact_urls`]: an exact
//! Tier 1 for a recognised `cd` form, a best-effort Tier 2 for everything
//! else).
//!
//! Nothing here touches the network, a crate beyond what the workspace
//! already depends on, or `egui`. The real connectors
//! (`remote::ssh`/`scp`/`ftps`) and the rest of F41's machinery are later
//! tasks (T197 onward, 5.21 "Key interfaces").
//!
//! Task T195 adds the rest of this module's egui-free core: the listing
//! types ([`RemoteKind`], [`RemoteMeta`], [`RemoteEntry`], [`RemoteListing`],
//! [`to_entries`]), [`RemoteError`], the [`RemoteFs`]/[`RemoteWriter`]
//! traits, the connect-time types ([`AuthInput`], [`HostKeyInfo`],
//! [`ConnectError`]), the [`RemoteConnector`] trait with [`NoRemoteConnector`],
//! the session map ([`Sessions`]) and the F41.8/F41.9/F41.15 message
//! helpers. `remote/localdir.rs` (also T195) holds the test-seam
//! `LocalDirFs` and `FakeConnector` that the rest of F41's tasks build their
//! own tests on.
//!
//! Task T196 gives [`KnownHosts`] its real home in `remote/known_hosts.rs`
//! (re-exported here so `remote::KnownHosts` keeps resolving for every
//! caller already written against this path), with a real `check`/`trust`
//! that `FakeConnector::connect` now calls too, instead of its own earlier
//! scripted stand-in.
//!
//! Task T208 adds F41.17/F41.18's saved-password store in
//! `remote/secrets.rs`: the `SecretStore` trait, `NoSecretStore`/
//! `MemorySecretStore` (tests) and the Q229 backend (Windows Credential
//! Manager), unlike `KnownHosts` reached as `remote::secrets::SecretStore`
//! etc. rather than re-exported here, the same way `remote::transfer`'s and
//! `remote::worker`'s own items already are.

pub mod edit;
pub mod ftps;
pub mod known_hosts;
pub mod localdir;
pub mod scp;
pub mod secrets;
pub mod ssh;
pub mod transfer;
pub mod worker;

pub use known_hosts::{KnownHosts, Trust};

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use regex::Regex;
use thiserror::Error;

use crate::fs::{Entry, EntryKind};
use crate::net::Credentials;

/// Which of F41's three remote protocols a server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scheme {
    Sftp,
    Scp,
    Ftps,
}

impl Scheme {
    /// F41.1's defaults: 22 for `sftp://`/`scp://`, 21 for `ftps://` (Q224).
    pub fn default_port(self) -> u16 {
        match self {
            Scheme::Sftp | Scheme::Scp => 22,
            Scheme::Ftps => 21,
        }
    }

    /// The lower-case scheme word, as written in a URL and in every shown
    /// address (F41.3).
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Sftp => "sftp",
            Scheme::Scp => "scp",
            Scheme::Ftps => "ftps",
        }
    }

    /// True for `sftp://` and `scp://`, which share one SSH host-key store
    /// (F41.4). False for `ftps://`, which has no host keys.
    pub fn is_ssh(self) -> bool {
        matches!(self, Scheme::Sftp | Scheme::Scp)
    }
}

/// One session's identity (F41.16): shared by both panels and every job that
/// uses that server.
///
/// `host` is kept lowercased, because SSH/FTP host names are compared
/// ignoring case (F41.1); `host_shown` keeps the spelling as first typed, for
/// display (F41.3). Equality and hashing use `(scheme, user, host, port)`
/// only - `host_shown` never affects identity, so a server reached through
/// two different letter cases is still the one open session.
#[derive(Debug, Clone)]
pub struct ServerKey {
    pub scheme: Scheme,
    pub user: String,
    pub host: String,
    pub host_shown: String,
    pub port: u16,
}

impl PartialEq for ServerKey {
    fn eq(&self, other: &Self) -> bool {
        self.scheme == other.scheme
            && self.user == other.user
            && self.host == other.host
            && self.port == other.port
    }
}

impl Eq for ServerKey {}

impl std::hash::Hash for ServerKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.scheme.hash(state);
        self.user.hash(state);
        self.host.hash(state);
        self.port.hash(state);
    }
}

impl ServerKey {
    /// The address with no user, for F41.2's `Connecting to ...` and
    /// F41.5's "needs a user name and password" texts: `sftp://srv`, or
    /// `sftp://srv:2222` when the port is not the scheme's default.
    pub fn address(&self) -> String {
        if self.port == self.scheme.default_port() {
            format!("{}://{}", self.scheme.as_str(), self.host_shown)
        } else {
            format!(
                "{}://{}:{}",
                self.scheme.as_str(),
                self.host_shown,
                self.port
            )
        }
    }

    /// The address with the user, for F41.17's
    /// `Connect to sftp://bob@srv once in this session first, ...` and
    /// similar texts: `sftp://bob@srv`, or `sftp://bob@srv:2222`.
    pub fn address_with_user(&self) -> String {
        if self.port == self.scheme.default_port() {
            format!(
                "{}://{}@{}",
                self.scheme.as_str(),
                self.user,
                self.host_shown
            )
        } else {
            format!(
                "{}://{}@{}:{}",
                self.scheme.as_str(),
                self.user,
                self.host_shown,
                self.port
            )
        }
    }
}

/// Where credentials and host keys are keyed (F41.4, F41.5): no user, since
/// a host key and a saved password belong to the server and the signed-in
/// user respectively, not to one panel's session. `host` is lowercased, as
/// in [`ServerKey`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Endpoint {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
}

/// An absolute POSIX path on a remote server, already folded (F41.1): no
/// `.` or `..` component, no empty component (so no repeated or trailing
/// `/`), and it always starts with `/`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemotePath(String);

impl RemotePath {
    /// The server's root folder, shown as `/`.
    pub fn root() -> Self {
        RemotePath("/".to_string())
    }

    /// Builds an already-folded path from its non-empty, non-`.`/`..` parts,
    /// `[]` meaning the root.
    fn from_parts(parts: &[String]) -> RemotePath {
        if parts.is_empty() {
            RemotePath::root()
        } else {
            RemotePath(format!("/{}", parts.join("/")))
        }
    }

    /// This path's components, in order, never empty and never `.`/`..`.
    fn parts(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|p| !p.is_empty())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0 == "/"
    }

    /// `None` at the root, which has no parent (F1.3: `[..]`/Backspace do
    /// nothing there).
    pub fn parent(&self) -> Option<RemotePath> {
        if self.is_root() {
            return None;
        }
        let mut parts: Vec<String> = self.parts().map(String::from).collect();
        parts.pop();
        Some(RemotePath::from_parts(&parts))
    }

    /// The last component's name, or `None` at the root.
    pub fn file_name(&self) -> Option<&str> {
        if self.is_root() {
            None
        } else {
            self.0.rsplit('/').next()
        }
    }

    /// This path with one more component appended. `name` must not contain
    /// `/` - callers only ever pass a single folder or file name, never a
    /// multi-part path.
    pub fn child(&self, name: &str) -> RemotePath {
        if self.is_root() {
            RemotePath(format!("/{name}"))
        } else {
            RemotePath(format!("{}/{name}", self.0))
        }
    }

    /// True when `self` is `other` or a path below it, compared component by
    /// component and case-sensitively (F41.9's "same server" checks use
    /// this to tell a copy/move into itself).
    pub fn is_same_or_inside(&self, other: &RemotePath) -> bool {
        if self.0 == other.0 || other.is_root() {
            return true;
        }
        self.0
            .strip_prefix(other.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// What the path part of a URL means (F41.1, Q220): absent, the root, an
/// absolute path, or relative to the server's home folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlPath {
    /// No path at all (`sftp://srv`): the home folder.
    Home,
    /// A first part `~` (`sftp://srv/~/docs`): relative to the home folder.
    /// The parts after `~`, already folded.
    HomeRelative(Vec<String>),
    /// `/x/y` or `/` (the root): an absolute path.
    Absolute(RemotePath),
}

/// A remote URL as typed (F41.1) - not yet resolved against any session.
/// `user`/`password` are percent-decoded; `host` keeps the letter case as
/// typed; the path is taken literally (never percent-decoded) and folded.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteUrl {
    pub scheme: Scheme,
    pub user: Option<String>,
    pub password: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    pub path: UrlPath,
}

/// F41.23: a typed password must never appear in a `Debug` output. The
/// field is printed as `Some("***")`/`None`, never the real text.
impl std::fmt::Debug for RemoteUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteUrl")
            .field("scheme", &self.scheme)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("host", &self.host)
            .field("port", &self.port)
            .field("path", &self.path)
            .finish()
    }
}

/// The scheme words F41.1 recognises at the start of a URL, lowercased.
/// `ftp` is included only so [`parse_url`] can reject it with its own text;
/// [`looks_like_url`] still reports it as "looks like a URL" so that `cd`
/// and the other callers route it here instead of treating it as a local
/// path or sending it to the F12.8 "other scheme" rules.
const SCHEME_WORDS: [&str; 4] = ["sftp", "scp", "ftps", "ftp"];

/// Matches one of [`SCHEME_WORDS`] at the start of `body` (already trimmed
/// and dequoted), comparing the scheme ignoring ASCII case. Returns the
/// matched scheme word (lowercased) and the text after `://`.
///
/// Compares bytes rather than calling `str::split_at` with a byte offset
/// computed from the (ASCII) scheme word: `body` itself may be non-ASCII
/// (e.g. typed CJK text), and an offset derived independently of its actual
/// content could land in the middle of a multi-byte character, which would
/// panic. Slicing `body` only happens once the first `marker_len` bytes are
/// confirmed to be exactly `<scheme>://` (all ASCII), so that offset is
/// always a char boundary.
fn strip_scheme(body: &str) -> Option<(&'static str, &str)> {
    for scheme in SCHEME_WORDS {
        let marker_len = scheme.len() + 3; // "<scheme>" + "://"
        let Some(head) = body.as_bytes().get(..marker_len) else {
            continue;
        };
        let (scheme_bytes, sep_bytes) = head.split_at(scheme.len());
        if scheme_bytes.eq_ignore_ascii_case(scheme.as_bytes()) && sep_bytes == b"://" {
            return Some((scheme, &body[marker_len..]));
        }
    }
    None
}

/// F41.1: true when `text`, after trimming and removing one pair of
/// surrounding double quotes, starts with `sftp://`, `scp://`, `ftps://` or
/// `ftp://` (scheme compared ignoring ASCII case).
pub fn looks_like_url(text: &str) -> bool {
    let body = crate::cmdline::strip_surrounding_quotes(text.trim());
    strip_scheme(body).is_some()
}

/// Decodes `%XX` escapes in `s` (F41.1: user and password are
/// percent-decoded, `%40` is `@` and `%3A` is `:`). A `%` not followed by two
/// hex digits is left as typed, since F41.1 gives no error text for a
/// malformed escape.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Splits `hostport` (the text between `@` and the first `/`, or the whole
/// authority when there is no user) into the host and an optional port
/// text. Handles a bracketed IPv6 host (`[::1]`, `[::1]:2222`); any text
/// left over after a closing `]` that is not `:<port>` is treated the same
/// as a missing host, since F41.1 gives no other text for it.
fn split_host_port(hostport: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':')?)
        };
        Some((host, port))
    } else {
        match hostport.rfind(':') {
            Some(idx) => Some((&hostport[..idx], Some(&hostport[idx + 1..]))),
            None => Some((hostport, None)),
        }
    }
}

/// Finds where a URL's authority ends in `rest` (the text right after a
/// `scheme://` marker): the first `/` or `"`, or the end of `rest` when
/// neither appears. Returns `(authority, tail)`; `tail` is either empty or
/// starts with the character that ended it.
///
/// Shared by [`parse_url`] and [`redact_urls`], so the two can never
/// disagree on WHERE the authority ends - the BLOCKER this fixed (round 3
/// of T194's review) was exactly that drift: `parse_url` used to stop only
/// at `/`, while `redact_urls` already stopped at `/` or `"` (round 2's
/// MINOR 1), so a password containing a literal `"` was accepted by
/// `parse_url` but never redacted by `redact_urls`. `parse_url` rejects a
/// non-empty `tail` that does not start with `/` (see its own doc comment),
/// so after that check, a `"` can never legitimately be part of a password
/// in either function's view.
fn split_rest(rest: &str) -> (&str, &str) {
    match rest.find(['/', '"']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    }
}

/// Splits `authority` (the text between a URL's `://` and the next `/`, or
/// the whole remainder when there is no path) into its userinfo and
/// `host[:port]` parts: the LAST `@` separates them, not the first, because
/// a host cannot itself contain an unencoded `@` (there is no escaping for
/// it) but a password can (it is taken literally up to this point, not
/// percent-decoded-then-split), so splitting on the first `@` would leak
/// part of a password that contains one into the host. `None` for the
/// userinfo half means `authority` has no `@` at all (no user, no
/// password).
///
/// Shared by [`parse_url`] and [`redact_urls`], so the two can never
/// disagree on where a password starts and ends - the BLOCKER this fixed
/// (round 2 of T194's review) was exactly that drift: `redact_urls` used to
/// have its own, narrower idea of what a "user" looks like.
fn split_authority(authority: &str) -> (Option<&str>, &str) {
    match authority.rfind('@') {
        Some(idx) => (Some(&authority[..idx]), &authority[idx + 1..]),
        None => (None, authority),
    }
}

/// Splits `userinfo` (the half of an authority before its last `@`) into the
/// raw (not percent-decoded) user and password text: the FIRST `:` ends the
/// user, because a user cannot contain one, so everything after it -
/// including any further `:`/`@` - is the password. `None` for the password
/// half means `userinfo` has no `:` at all (a user with no password).
///
/// Shared by [`parse_url`] and [`redact_urls`]; see [`split_authority`].
fn split_userinfo(userinfo: &str) -> (&str, Option<&str>) {
    match userinfo.find(':') {
        Some(idx) => (&userinfo[..idx], Some(&userinfo[idx + 1..])),
        None => (userinfo, None),
    }
}

/// Folds a sequence of literal path parts (F41.1: `.` is dropped, `..`
/// removes the previous part but stops - is a no-op - once the stack is
/// empty). Used both for a URL's path and for [`resolve_typed`]'s relative
/// text, which fold the same way (Q232).
fn fold_parts<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut stack: Vec<String> = Vec::new();
    for part in parts {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other.to_string()),
        }
    }
    stack
}

/// Parses the literal path text after the authority (F41.1, Q220): `""` is
/// [`UrlPath::Home`], `"/"` is the root, a first part `~` is home-relative,
/// and anything else is absolute. `path_part` is either empty or starts
/// with `/`.
fn parse_path_part(path_part: &str) -> UrlPath {
    if path_part.is_empty() {
        return UrlPath::Home;
    }
    let mut raw_parts = path_part.split('/').filter(|p| !p.is_empty());
    let Some(first) = raw_parts.next() else {
        return UrlPath::Absolute(RemotePath::root());
    };
    if first == "~" {
        UrlPath::HomeRelative(fold_parts(raw_parts))
    } else {
        let folded = fold_parts(std::iter::once(first).chain(raw_parts));
        UrlPath::Absolute(RemotePath::from_parts(&folded))
    }
}

/// F41.1: parses typed URL text into a [`RemoteUrl`], or returns the full
/// `"<text>" is not a supported address: <why>` message. Nothing is
/// contacted; this is pure text parsing. Callers normally check
/// [`looks_like_url`] first; given text with none of [`SCHEME_WORDS`] at the
/// front, this still returns an `Err`, just without a `<why>` clause (F41.1
/// has no such text, since that case is not supposed to reach this
/// function).
pub fn parse_url(text: &str) -> Result<RemoteUrl, String> {
    let body = crate::cmdline::strip_surrounding_quotes(text.trim());
    // F41.23: every rejection message is built from a redacted copy of
    // `body`, never `body` itself - a password that [`redact_for_error_message`]
    // can see (which, since it uses the same splitting helpers as this
    // function, plus its own blind fallback for a malformed authority, is
    // any non-empty `user:password@` it recognises, grammar-correct or
    // not) must never reach an error text, even when that very password is
    // also *why* the text is being rejected (e.g. a bad port after a
    // `user:password@` prefix, or the quote/slash rejections below). This
    // is also what makes a REJECTED URL's typed password redacted from the
    // history the same way (F41.23's own wording: there is no narrower
    // exception for one that never became a real credential).
    //
    // This is deliberately NOT `redact_urls(body)` (MAJOR 1, round 6 of
    // T194's review): `body` is never a `cd` LINE (it never starts with
    // `cd `, since callers hand this function an already-isolated URL
    // argument, not a whole command line), so `redact_urls` would always
    // fall through to its own Tier 2, best-effort pass here - which is
    // only an approximation, never a guarantee, and F41.23 gives no
    // "best effort" exception for a URL's own rejection message.
    // `redact_for_error_message` instead gives this call site its own
    // EXACT guarantee, the same way Tier 1 does for a `cd` target -
    // see its own doc comment for why that is sound specifically here.
    let redacted = redact_for_error_message(body);
    let not_supported = |why: &str| format!("\"{redacted}\" is not a supported address: {why}");

    let (scheme_word, rest) =
        strip_scheme(body).ok_or_else(|| format!("\"{redacted}\" is not a supported address."))?;

    if scheme_word == "ftp" {
        return Err(not_supported("plain ftp:// is not supported; use ftps://"));
    }
    let scheme = match scheme_word {
        "sftp" => Scheme::Sftp,
        "scp" => Scheme::Scp,
        _ => Scheme::Ftps,
    };

    // MINOR 2 (round 2 of T194's review): the authority ends at the first
    // `/` or `"`, never a later one, so either character inside what the
    // user intended as a password is read as the end of the authority
    // instead - there is no escaping for either in the userinfo, so this
    // text cannot be told apart from a literal path (for `/`) or from
    // unrelated text following a closing quote (for `"`, see
    // `redact_urls`'s MINOR 1). This is NOT a case `parse_path_part` or the
    // rest of this function ever turns into a real, usable password - what
    // follows either fails the quote check below, or gets misread as a
    // bogus host/port/path and rejected some other way. Round 2 accepted
    // echoing that leftover text verbatim in `not_supported`'s message as
    // a documented limitation; round 4 of T194's review revoked that
    // acceptance (F41.23's wording gives no exception for a rejected URL),
    // so `redacted` above (built from `redact_for_error_message`, which has
    // the same blind fallback for this same reason) already has it removed
    // by the time any message here is built - this function never needs
    // its own, separate redaction step for it.
    let (authority, tail) = split_rest(rest);
    // A `"` can never start a valid path (F41.1 has no such path form), so
    // a non-empty tail that does not start with `/` is rejected outright -
    // `parse_path_part` below assumes its input is either empty or starts
    // with `/`, and must never be handed a tail starting with `"`.
    if !tail.is_empty() && !tail.starts_with('/') {
        return Err(not_supported(
            "it contains a quote character before the path",
        ));
    }
    let path_part = tail;

    let (userinfo, hostport) = split_authority(authority);

    let (user, password) = match userinfo {
        None => (None, None),
        Some(info) => {
            let (user_raw, password_raw) = split_userinfo(info);
            if user_raw.is_empty() {
                return Err(not_supported("the user name is empty"));
            }
            match password_raw {
                Some("") => {
                    return Err(not_supported("the password is empty"));
                }
                Some(pw) => (Some(percent_decode(user_raw)), Some(percent_decode(pw))),
                None => (Some(percent_decode(user_raw)), None),
            }
        }
    };

    let (host_part, port_str) =
        split_host_port(hostport).ok_or_else(|| not_supported("the server name is missing"))?;

    if host_part.is_empty() {
        return Err(not_supported("the server name is missing"));
    }
    if host_part
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(not_supported(
            "it contains a space or a control character in the server name",
        ));
    }
    // MINOR 2 (round 7 of T194's review): an UNBRACKETED host containing a
    // literal `[` or `]` (only reachable when `hostport` itself did not
    // start with `[` - `split_host_port`'s bracketed branch already keeps
    // either character out of `host_part` in the normal case) round-trips
    // wrong through `rebuild_redacted_url`: that function always
    // re-brackets a host containing `:` as if it were IPv6 ([`host.contains
    // ':'`]), so `a]:b` (from `sftp://a]:b:22/x`, a host containing a
    // literal `]`) comes back as `[a]:b]:22`, which `split_host_port`
    // re-reads as the bracketed host `a` followed by a bogus `]:22` tail -
    // a different, mis-parsed meaning, not the original literal host. This
    // doesn't leak anything (F41.23 has no stake in this), but it is a real
    // round-trip bug, so such a host is rejected up front instead.
    if !hostport.starts_with('[') && host_part.chars().any(|c| c == '[' || c == ']') {
        return Err(not_supported(
            "it contains `[` or `]` outside IPv6 brackets in the server name",
        ));
    }

    let port = match port_str {
        None => None,
        Some(p) => {
            let port_err = || not_supported("the port must be a number from 1 to 65535");
            // `u32::from_str` accepts a leading `+` (and would silently turn
            // `+22` into port 22), but F41.1 asks for a plain number, so
            // every byte must be an ASCII digit first.
            if !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(port_err());
            }
            let value: u32 = p.parse().map_err(|_| port_err())?;
            if !(1..=65535).contains(&value) {
                return Err(port_err());
            }
            Some(value as u16)
        }
    };

    Ok(RemoteUrl {
        scheme,
        user,
        password,
        host: host_part.to_string(),
        port,
        path: parse_path_part(path_part),
    })
}

/// F41.7 / Q232: what typed `cd`/path-field text resolves to, before it is
/// turned into a real [`RemotePath`] (which needs the server's home folder
/// for the `Home` case - a network round trip the caller, not this pure
/// function, is responsible for).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    Path(RemotePath),
    /// Relative to the home folder; the parts after `~`, already folded.
    /// `[]` is the home folder itself.
    Home(Vec<String>),
}

/// F41.7 / Q232: resolves `cd`/path-field text typed while the active
/// panel's remote folder is `current`.
///
/// - `\` is read as `/` in `text`, as Windows users type it from habit;
/// - text starting with `/` is absolute on the same server;
/// - `~` or `~/x` is relative to the server's home folder;
/// - any other text is relative to `current`;
/// - `.` and `..` fold as in [`parse_url`], and `..` past the root (or past
///   the start of a home-relative path) is a no-op;
/// - matching is case-sensitive throughout - there is no case-insensitive
///   fallback, unlike local/share paths (F40.4).
///
/// Text that is a URL, a drive letter, a UNC path or a bookmark is routed
/// elsewhere by the caller before this function ever runs (F41.7).
pub fn resolve_typed(current: &RemotePath, text: &str) -> Typed {
    let normalized = text.replace('\\', "/");
    let trimmed = normalized.trim();

    if let Some(rest) = trimmed.strip_prefix('/') {
        let folded = fold_parts(rest.split('/').filter(|p| !p.is_empty()));
        return Typed::Path(RemotePath::from_parts(&folded));
    }
    if trimmed == "~" {
        return Typed::Home(Vec::new());
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Typed::Home(fold_parts(rest.split('/').filter(|p| !p.is_empty())));
    }

    let mut parts: Vec<&str> = current.parts().collect();
    for part in trimmed.split('/').filter(|p| !p.is_empty()) {
        match part {
            "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let owned: Vec<String> = parts.into_iter().map(String::from).collect();
    Typed::Path(RemotePath::from_parts(&owned))
}

/// A resolved remote folder: a server plus the absolute path inside it. The
/// parallel of F40's `archive` for `PanelState::remote` (Q218).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLoc {
    pub server: ServerKey,
    pub path: RemotePath,
}

impl RemoteLoc {
    /// F41.3's display text: `<scheme>://<user>@<host>[:<port>]<absolute
    /// path>`, lower-case scheme, host as first typed, the port only when
    /// it is not the scheme's default, and the path always absolute (never
    /// `~`) - for example `sftp://bob@srv/home/bob/docs` or
    /// `sftp://bob@srv/` for the root.
    pub fn shown(&self) -> String {
        let mut text = self.server.address_with_user();
        text.push_str(self.path.as_str());
        text
    }
}

/// Tier 2 (F41.17 round 5's decision, DESIGN.md's F41.17 "Command history
/// (F30)") helper: bounds how far [`blind_redact_password`] may look past a
/// `scheme://` marker's own `/`-or-`"`-bounded authority ([`split_rest`])
/// when that bounded authority turned up no `@` at all - i.e. when the real
/// end of the authority lies beyond the first `/` or `"`, because a literal
/// `/` or `"` ended up where a password was intended (F41.1's quote
/// rejection, and the pre-existing `/`-in-password case, round 2's MINOR 2).
/// Returns the prefix of `after` (the text right after the `scheme://`
/// marker) up to, but not including, whichever comes first:
/// - the first whitespace character (a new shell token starts there, the
///   same boundary that keeps this from eating unrelated later text, round
///   2's MINOR 1);
/// - the start of another recognised `scheme://` marker (so a nested
///   marker's own authority, round 3's fix, is never swallowed by this
///   wider scan - it is left for [`redact_all_markers`]'s next loop
///   iteration to handle on its own);
/// - the end of `after`.
///
/// Only used as [`blind_redact_line`]'s own `fallback_region` argument to
/// [`redact_all_markers`] now - a recognised `cd` form never reaches this,
/// since Tier 1 ([`redact_urls`]) redacts its one target exactly, by
/// construction, instead of scanning for a password-shaped region at all
/// (round 5 of T194's review: this blind, independently-guessed boundary
/// rule was itself found to disagree with `parse_url` in two ways for a
/// `cd` target - see `redact_urls`'s own doc comment). Contrast
/// [`redact_for_error_message`]'s own, deliberately UNbounded
/// `fallback_region` (round 7's fix).
fn blind_redact_region(after: &str) -> &str {
    let ws_end = after
        .find(|c: char| c.is_whitespace())
        .unwrap_or(after.len());
    let marker_end = scheme_marker_pattern()
        .find(after)
        .map(|m| m.start())
        .unwrap_or(after.len());
    &after[..ws_end.min(marker_end)]
}

/// F41.1/F41.23's blind redaction rule, used only as [`redact_all_markers`]'s
/// fallback (see [`blind_redact_region`]'s doc comment for Tier 2's own
/// bound on `region`, and [`redact_for_error_message`]'s for the unbounded
/// one): when `region` contains a `:` before its LAST `@`, returns `region`
/// with everything from that first `:` up to (not including) that `@`
/// removed - exactly what the grammar-aware path in [`redact_all_markers`]
/// already does for a well-formed `user:password@`, but without parsing
/// anything, so it can never drift from a different idea of "password" the
/// way several independently-written copies of this scan have already
/// drifted from each other over six prior rounds of T194's review. `None`
/// when there is nothing password-shaped to redact: no `:`, no `@` at all,
/// or the first `:` comes after every `@`.
///
/// This is deliberately "blind": it does not try to tell a real password
/// apart from other text the way [`split_authority`]/[`split_userinfo`] do
/// for a well-formed authority. [`redact_all_markers`] has two call sites for
/// it, at different points in its loop (round 9 of T194's review added the
/// first; the second predates it):
/// - when `whole_text_is_one_url` is true, BEFORE any grammar split is even
///   computed, over the WHOLE unbounded `fallback_region(after)` - this is
///   the one case where a blind pass runs first, specifically because `text`
///   is known to be exactly one URL (see [`redact_all_markers`]'s own doc
///   comment for why that makes an unbounded blind pass safe);
/// - otherwise, as a genuine fallback once the grammar-aware split above has
///   already found no `@` at all in its own bounded authority - the
///   situation F41.23 says must still redact a typed password: a malformed
///   URL whose authority never properly closes before the real `/` or `"`.
fn blind_redact_password(region: &str) -> Option<String> {
    let colon = region.find(':')?;
    let at = region.rfind('@')?;
    if colon < at {
        let mut out = String::with_capacity(region.len());
        out.push_str(&region[..colon]);
        out.push('@');
        out.push_str(&region[at + 1..]);
        Some(out)
    } else {
        None
    }
}

/// Finds candidate `scheme://` markers in free text for
/// [`redact_all_markers`] (used by both Tier 2's [`blind_redact_line`] and
/// [`redact_for_error_message`] - see its own doc comment): one of
/// [`SCHEME_WORDS`] (which includes `ftp` even though `parse_url` goes on to
/// reject it - a password typed after `ftp://` must be redacted just the
/// same) immediately followed by `://`, scheme compared ignoring ASCII
/// case. This only locates where a URL *might* start; [`redact_all_markers`]
/// then uses [`split_rest`], [`split_authority`] and [`split_userinfo`], the
/// exact same functions [`parse_url`] itself uses, to decide what, if
/// anything, to redact there, so the two can never disagree about where an
/// authority or a password starts and ends (that drift was a BLOCKER found
/// in round 2 of T194's review for the password's own bounds, and again in
/// round 3 for where the authority itself ends). Compiled once; the pattern
/// is built from a fixed literal, not user input, so a build failure here
/// would be a programming error, not a runtime one.
fn scheme_marker_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        let schemes = SCHEME_WORDS.join("|");
        Regex::new(&format!(r"(?i)(?:{schemes})://"))
            .expect("redact_urls: fixed literal pattern must compile")
    })
}

/// The shared per-marker redaction core for EVERY "scan text for
/// `scheme://` markers and redact each one's password-shaped region" pass
/// in this file (the MAJOR fix, round 7 of T194's review, finally closing
/// the recurring drift behind rounds 1-6: this file had grown three
/// independently-written copies of essentially this same scan - Tier 2's
/// [`blind_redact_line`], Tier 1's [`redact_cd_target`] rebuild, and
/// [`redact_for_error_message`] - and every round so far found the latest
/// copy had already drifted from the others in some new way; round 7's own
/// drift was that [`redact_for_error_message`] only ever looked at the
/// FIRST marker, so a second embedded URL's password survived in an error
/// message even though Tier 1's history redaction already handled the same
/// "second URL in the path" case, round 6's MAJOR 3). [`blind_redact_line`]
/// and [`redact_for_error_message`] now both route through this one loop;
/// see [`redact_cd_target`]'s own doc comment for why Tier 1's "blank the
/// whole target" shortcut deliberately does NOT (a separate, documented
/// policy choice for that case, not an oversight).
///
/// Walks EVERY [`scheme_marker_pattern`] match in `text`, in order, splicing
/// the (possibly redacted) result of each back together with the untouched
/// text between them. For each marker, the authority right after it is
/// found and split exactly as [`parse_url`] itself does ([`split_rest`],
/// [`split_authority`], [`split_userinfo`]), so this can never disagree
/// with `parse_url` about where a password starts and ends:
/// - a non-empty password in that grammar-aware, bounded authority loses
///   just its `:password` part, leaving `user@host...` - the common,
///   well-formed case;
/// - otherwise (no `@` at all in the bounded authority - the real one may
///   lie beyond the `/` or `"` that bounded it: a malformed password
///   containing a literal `/` or `"`, round 2's MINOR 2 / round 3's quote
///   rejection), falls back to the blind, parsing-free
///   [`blind_redact_password`] over `fallback_region(after)` - how far
///   past the bounded authority that blind fallback may look is the one
///   thing that differs by caller, so it is the one thing callers supply
///   (see [`blind_redact_region`] for Tier 2's bounded version, and
///   [`redact_for_error_message`] for the unbounded one);
/// - anything else (an `@` with no `:`, or an empty password - `user:@host`,
///   `parse_url`'s own "the password is empty" rejection) is left as typed,
///   since there is nothing to redact.
///
/// `whole_text_is_one_url` (named `quote_tail_has_no_host` before round 10 of
/// T194's review, for the one narrower symptom that name was coined to
/// describe - see below; renamed once round 9 had already broadened what
/// this flag actually governs well past that original symptom). When true
/// (only [`redact_for_error_message`] passes true; see its own doc comment
/// for why it alone can), EVERY marker's authority is first offered to the
/// blind, parsing-free [`blind_redact_password`] over the WHOLE UNBOUNDED
/// `fallback_region(after)`, never just the bounded, `/`-or-`"`-terminated
/// authority the grammar-aware split above uses, before any grammar split is
/// even computed; only when that blind pass finds nothing password-shaped
/// does this fall through to the grammar-aware split above. This is sound
/// here, and only here, specifically because `text` IS (or, for an
/// already-rejected one, already WAS) exactly the one string [`parse_url`]
/// itself goes on to parse as a whole: there is no other content around it
/// this blind, wider pass could over-redact at a cost (unlike
/// [`blind_redact_line`]'s longer command line, where [`blind_redact_region`]'s
/// bound exists precisely to protect unrelated later text - see its own doc
/// comment), so a blind pass that occasionally hides a byte more than a real
/// password would cost nothing.
///
/// Round 8 found one symptom of trusting the bounded, grammar-aware split
/// too early: when that bounded authority DOES contain an `@` (so the
/// split above looks complete - a "found a user/password/host" case, not
/// the "no `@` at all" one above) but its `tail` starts with `"`, that `@`
/// can still be spurious rather than the real user/host separator. A typed
/// password containing both a literal `@` and a literal `"` (e.g.
/// `user:SECRET1@SECRET2"...`) makes [`split_rest`] cut the bounded
/// authority off at the `"` - the FIRST one, which lies inside the
/// password, before the password's own real end - so [`split_authority`]'s
/// `rfind('@')` lands on the `@` inside the password instead of a real host
/// separator, and everything from there to the cut point (`SECRET2`, pure
/// password text) is misread as a "host". Round 8's fix blanked the BOUNDED
/// authority wholesale in that one narrow case, directly in the match arm
/// below - but left anything past the `"` - the REST of the same typed
/// password - to be copied through unexamined by the caller's own loop once
/// this marker's turn ended, since nothing before round 9 ever scanned text
/// past a marker's bounded authority for ANOTHER password-shaped span. Round
/// 9 (BLOCKERs 1 and 2 of that round's review) found this same
/// unexamined-remainder gap recurs without any `"` at all: a password
/// containing a literal `/` (so the bounded split ends there instead) can
/// just as easily carry the grammar into misreading password text as a
/// bogus port/host/path past that `/`, and a user containing `@` can make
/// the bounded split miss the password entirely (no `:` ends up in what the
/// bounded view treats as userinfo). Trying the blind pass FIRST, over the
/// unbounded remainder, before ANY grammar split, closes every one of these
/// at once, the same way the "no `@` at all" case below already did - this
/// is not a new mechanism, just applying the existing one earlier and
/// unconditionally instead of gating it on which way the bounded split
/// happened to come out. That earlier, unconditional blind pass also made
/// round 8's own bounded-authority-blanking fallback provably unreachable:
/// whenever `whole_text_is_one_url` is true and the grammar-aware split below
/// finds a non-empty password with a `"`-starting `tail`, the blind pass
/// above - scanning the very same text, just unbounded - is guaranteed to
/// have already found and redacted a password-shaped span first (see the
/// proof in round 10's review notes for why the two conditions cannot both
/// hold). Round 10 of T194's review deleted that now-dead arm rather than
/// keep it as a "second line of defence" - it never actually defended
/// anything once round 9 landed, so keeping it stated that way was
/// misleading.
///
/// A marker that falls entirely inside a region a PREVIOUS iteration
/// already consumed (`m.end() <= pos`) is skipped outright rather than
/// reprocessed. This guard is required for basic CORRECTNESS, not merely an
/// extra safety margin: without it, such a marker is still handed to the
/// `out.push_str(&text[pos..m.end()])` slice below with `pos > m.end()`,
/// which panics outright (a real user-input crash, not just a missed
/// redaction) rather than silently misbehaving - regression test
/// `redact_all_markers_skip_guard_prevents_a_panic_on_overlapping_markers`
/// disables this exact guard to confirm it. This is also what makes an
/// UNBOUNDED `fallback_region` (used by [`redact_for_error_message`]) safe
/// even when the blind fallback it triggers swallows a later marker whole:
/// that later marker's own password, if it has one, is either already
/// inside the blind redaction just performed, or sits to the right of the
/// LAST `@` in the consumed region - which [`blind_redact_password`] cannot
/// have left behind, because that `@` is by definition the rightmost one
/// anywhere in the region it scanned. A bounded `fallback_region` that
/// always stops before the next marker (like [`blind_redact_region`]) is
/// less likely to ever reach this guard in practice, but the guard is not
/// unique to the unbounded case - it is kept unconditional so neither
/// caller's loop can ever panic on overlapping markers, without the two
/// callers needing two different loops.
fn redact_all_markers(
    text: &str,
    fallback_region: impl Fn(&str) -> &str,
    whole_text_is_one_url: bool,
) -> String {
    let marker = scheme_marker_pattern();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for m in marker.find_iter(text) {
        if m.end() <= pos {
            // Already covered by a previous, wider redaction - see this
            // function's own doc comment.
            continue;
        }
        // `m.start()` can still be less than `pos` here (but never past
        // `m.end()`, the only case excluded above) when this marker's own
        // `://` was partially swallowed as literal (unredacted) text by a
        // previous marker's BOUNDED authority scan - e.g. a password
        // containing text that itself looks like a scheme marker (MINOR 1,
        // round 3 of T194's review). This marker's own authority still
        // gets scanned and redacted below, rather than being left copied
        // into the output unredacted.
        out.push_str(&text[pos..m.end()]);

        let after = &text[m.end()..];

        // Round 9 of T194's review (BLOCKERs 1 and 2): when `text` is
        // exactly the one string `parse_url` will (or already did) see as a
        // whole, a GRAMMAR-AWARE split can itself be the thing that misreads
        // password text as host/port/path - not just in the "tail starts
        // with a quote" case round 8's fix narrowly targeted, but whenever
        // the typed password contains a character (`@`, `:`, `/`, `"`) that
        // the grammar treats as structural. Trying the blind, parsing-free
        // [`blind_redact_password`] over the WHOLE unbounded
        // `fallback_region(after)` first, before trusting any grammar split
        // at all, closes every one of those cases at once: it either finds
        // and removes a password-shaped span (sound here specifically
        // because over-redacting a rejected URL's own error text is
        // harmless - there is no other content in `text` for it to cost),
        // or - when there is truly nothing password-shaped in the whole
        // remainder (no `@`, no `:`, or the only `:` comes after the last
        // `@`) - returns `None` and this falls through to the narrower,
        // grammar-aware split below exactly as before. See
        // [`redact_for_error_message`] for why only it, not
        // [`blind_redact_line`], passes `whole_text_is_one_url: true` and
        // so only it takes this branch.
        if whole_text_is_one_url {
            let region = fallback_region(after);
            if let Some(redacted_region) = blind_redact_password(region) {
                out.push_str(&redacted_region);
                pos = m.end() + region.len();
                continue;
            }
        }

        let (authority, _tail) = split_rest(after);

        let (userinfo, hostport) = split_authority(authority);
        match userinfo.map(split_userinfo) {
            Some((user_raw, Some(password))) if !password.is_empty() => {
                // Round 8 of T194's review once blanked the whole bounded
                // authority here instead, for the one case where its `@` was
                // spurious (a `"`-terminated `tail`) rather than a real
                // user/host separator. Round 10 proved that branch had
                // already become unreachable: whenever `whole_text_is_one_url`
                // is true, the blind pass above (added in round 9) always
                // finds and redacts that same spurious-`@` text first, so
                // this arm is only ever reached once a password-shaped span
                // has already been ruled out there - see this function's own
                // doc comment for the full argument. The dead branch was
                // deleted rather than kept as a "second line of defence" it
                // never actually was.
                out.push_str(user_raw);
                out.push('@');
                out.push_str(hostport);
                pos = m.end() + authority.len();
            }
            // `authority` has no `@` at all (`split_authority` returned
            // `None`) - the grammar-aware path above found nothing to
            // split, so fall back to the blind rule over whatever region
            // the caller's `fallback_region` says can see past it.
            None => {
                let region = fallback_region(after);
                match blind_redact_password(region) {
                    Some(redacted_region) => {
                        out.push_str(&redacted_region);
                        pos = m.end() + region.len();
                    }
                    // Nothing password-shaped even in the wider region
                    // (e.g. `host:port` with no userinfo at all, or an
                    // empty authority) - keep the bounded authority
                    // exactly as typed.
                    None => {
                        out.push_str(authority);
                        pos = m.end() + authority.len();
                    }
                }
            }
            // `authority` has an `@` but no `:` in the userinfo, or an
            // empty password (`user:@host`, rejected by `parse_url` with
            // its own text, whose literal text is part of that rejection
            // message) - in every case there is nothing to redact, so the
            // authority is kept exactly as typed.
            _ => {
                out.push_str(authority);
                pos = m.end() + authority.len();
            }
        }
    }
    out.push_str(&text[pos..]);
    out
}

/// [`parse_url`]'s own EXACT redaction for its rejection message (MAJOR 1,
/// round 6 of T194's review; rebuilt on top of the shared
/// [`redact_all_markers`] loop in round 7) - a third case, alongside Tier 1
/// and Tier 2, that needs neither's exact shape: `body` here is always
/// exactly the one URL text `parse_url` was given to parse, never a longer
/// command line with other content that must be protected from
/// over-redaction the way Tier 2's [`blind_redact_line`] protects it (round
/// 2's MINOR 1) - so this can give an exact guarantee, the same spirit as
/// Tier 1's "the whole thing is sensitive, no partial/guessed boundary"
/// philosophy, just applied directly to this one piece of error-message
/// text rather than to a rebuilt [`RemoteUrl`].
///
/// Supplies [`redact_all_markers`] an UNBOUNDED `fallback_region` (the
/// identity function - the whole remainder after a marker, never stopping
/// at whitespace or the next marker the way [`blind_redact_region`] does
/// for Tier 2): there is no surrounding text here to protect from
/// over-redaction, since `body` is just the one URL text, not a longer line
/// spliced together with other arguments. This is also what closes round
/// 7's own gap: [`redact_all_markers`] walks every marker `body` contains,
/// not just the first, so a SECOND embedded `scheme://user:password@` later
/// in `body` (e.g. inside what `parse_url` reads as the first URL's own
/// path - round 6's MAJOR 3 fixed the equivalent case for Tier 1's history
/// redaction, but this call site had kept its own, single-marker copy of
/// the scan until now) is redacted here too, not just hidden from the
/// stored history.
///
/// Passes `whole_text_is_one_url: true` (round 8 of T194's review, under
/// this flag's original name; broadened in round 9 - see
/// [`redact_all_markers`]'s own doc comment for the current, full rule):
/// `body` here is exactly the text [`parse_url`] itself goes on to parse
/// (or, for an already-rejected one, already did), with nothing else around
/// it that a blind, unbounded redaction pass could cost by over-redacting -
/// unlike [`blind_redact_line`]'s longer command line, where that same
/// blind pass is bounded instead.
///
/// Guards against a latent gap [`redact_all_markers`]'s own loop cannot
/// close by itself (round 10 of T194's review, MINOR 4): that loop only
/// ever redacts around a [`scheme_marker_pattern`] match, so when `body`
/// has NONE at all - any scheme other than [`SCHEME_WORDS`], e.g.
/// `http://user:password@host` - the loop's `find_iter` yields nothing and
/// `body` would otherwise come back completely unredacted. [`parse_url`]'s
/// only caller today always checks [`looks_like_url`] first, which itself
/// only ever recognises [`SCHEME_WORDS`], so this never actually happens
/// yet - but [`parse_url`] is `pub`, with no such guard of its own, so a
/// future or direct caller could reach it. Falling back to the same blind,
/// parsing-free [`blind_redact_password`] over the WHOLE `body` in that case
/// keeps this call site's guarantee unconditional rather than relying on a
/// caller it cannot see.
fn redact_for_error_message(body: &str) -> String {
    if scheme_marker_pattern().find(body).is_none() {
        return blind_redact_password(body).unwrap_or_else(|| body.to_string());
    }
    redact_all_markers(body, |after| after, true)
}

/// Tier 2 (F41.17 round 5's decision, DESIGN.md's F41.17 "Command history
/// (F30)"): the best-effort, approximate redaction pass for any command
/// line that is NOT a recognised `cd` form with a URL-shaped target - a
/// different command with a URL-shaped substring somewhere in its
/// arguments, or free text. [`redact_urls`] is the only caller; it falls
/// back to this whenever its own exact Tier 1 path does not apply.
///
/// Supplies [`redact_all_markers`] (round 7 of T194's review: this used to
/// be its own, separately-written copy of that same loop) [`blind_redact_region`]
/// as its `fallback_region` - BOUNDED to stop at the first whitespace or
/// the start of another marker, never further, so a URL with no path
/// (nothing to stop it at a `/`) still can't eat into unrelated text later
/// on the same line, such as a separate quoted argument that happens to
/// contain `@` (MINOR 1, round 2 of T194's review) - unlike
/// [`redact_for_error_message`]'s own unbounded version, which is safe only
/// because there, unlike here, there is no OTHER content later on the same
/// text that needs protecting from over-redaction.
///
/// This whole pass remains an approximation for this secondary, non-`cd`
/// case, not a guarantee (round 5: that is exactly what Tier 1 exists to
/// provide for the primary, recognised `cd` case instead).
///
/// Passes `whole_text_is_one_url: false` (T194 final acceptance testing's
/// fix - see [`redact_all_markers`]'s own doc comment): `text` here is a
/// whole command line, where a `"` far more often marks an ordinary
/// token-quoting boundary than the inside of a malformed authority, so
/// treating every such tail as proof of "no real host" would risk
/// over-redacting a perfectly valid, already-quoted URL elsewhere on the
/// line. DESIGN.md's F41.17 text already accepts this narrower case - a
/// password containing both a literal `@` and a literal `"`/`/` - as a
/// documented limitation of this best-effort tier.
fn blind_redact_line(text: &str) -> String {
    redact_all_markers(text, blind_redact_region, false)
}

/// Percent-encodes `user` for [`rebuild_redacted_url`] (MAJOR 2, round 6 of
/// T194's review): `RemoteUrl::user` is already percent-DECODED by
/// [`parse_url`] (its own doc comment), so writing it back into rebuilt URL
/// text verbatim can change what re-parsing that text later produces - the
/// whole point of the rebuild is for the result to be safe to store and
/// later replay. Escapes `%` (so a literal `%` already in the decoded text
/// is never misread as the start of a different escape on the way back
/// in), `:` ([`split_userinfo`]'s own user/password separator), `/` and `"`
/// (both end the authority early, [`split_rest`]) and any ASCII control
/// character (which could otherwise corrupt the single-line stored history
/// text itself, e.g. a literal newline), as `%XX` of the byte's value - the
/// same escapes [`percent_decode`] must be able to undo. An ordinary ASCII
/// space is deliberately left literal: a `cd` target is never word-split -
/// `cmdline::parse` always takes the WHOLE remainder of a recognised `cd`
/// form as its one argument (see `redact_cd_target`'s own doc comment) - so
/// an internal space round-trips exactly, with nothing to protect it from
/// (`redact_urls`'s own re-quoting, see its doc comment, instead handles
/// the one case that does need protecting: significant LEADING/TRAILING
/// whitespace, which can only come from a path component, not from here).
/// Every other byte, including every byte of a multi-byte UTF-8 character,
/// is copied through unchanged: only specific ASCII bytes are ever
/// rewritten, so the result stays valid UTF-8 without this needing to
/// reason about `char` boundaries at all. `@` is deliberately left
/// literal too: [`split_authority`] splits an authority on the LAST `@`,
/// so a literal `@` in the rebuilt user still round-trips to the same user
/// text (there is nothing else after it in a password-free authority for
/// it to be confused with).
fn percent_encode_user(user: &str) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(user.len());
    for byte in user.bytes() {
        match byte {
            b'%' | b':' | b'/' | b'"' => {
                out.extend(format!("%{byte:02X}").into_bytes());
            }
            b if b.is_ascii_control() => {
                out.extend(format!("%{b:02X}").into_bytes());
            }
            b => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Tier 1's rebuild step (F41.17 round 5's decision): renders `url` back to
/// display text using ONLY its own parsed fields - scheme, user, host, port
/// and path - never `password` and never any raw text `parse_url` was given.
/// This is what makes Tier 1 exact-by-construction: there is no
/// password-shaped substring left in the output to miss, because the
/// output never derives from the original text's bytes at all.
///
/// The user is re-encoded via [`percent_encode_user`] (MAJOR 2, round 6 of
/// T194's review) - `url.user` is already percent-decoded, so writing it
/// back verbatim could change the server identity re-parsing this text
/// later would produce, or even introduce a new password-shaped fragment
/// (see that function's own doc comment).
///
/// An IPv6 host (the only way `host` can itself contain a `:` - `parse_url`
/// otherwise consumes a trailing `:port` into `port`, not `host`) is
/// re-bracketed, since that is the only way such a host can be written back
/// as valid F41.1 syntax.
///
/// Deliberately does not hide a port that happens to equal the scheme's
/// default the way [`RemoteLoc::shown`]/[`ServerKey::address`] do: the goal
/// here is to reproduce exactly the server identity `url` was parsed into,
/// not F41.3's own display convention, and showing exactly what was typed
/// (now that the password is gone) is simplest and avoids re-deriving a
/// choice this function has no other reason to make.
fn rebuild_redacted_url(url: &RemoteUrl) -> String {
    let mut text = String::new();
    text.push_str(url.scheme.as_str());
    text.push_str("://");
    if let Some(user) = &url.user {
        text.push_str(&percent_encode_user(user));
        text.push('@');
    }
    if url.host.contains(':') {
        text.push('[');
        text.push_str(&url.host);
        text.push(']');
    } else {
        text.push_str(&url.host);
    }
    if let Some(port) = url.port {
        text.push(':');
        text.push_str(&port.to_string());
    }
    match &url.path {
        UrlPath::Home => {}
        UrlPath::HomeRelative(parts) => {
            text.push_str("/~");
            for part in parts {
                text.push('/');
                text.push_str(part);
            }
        }
        UrlPath::Absolute(path) => {
            // MINOR 1 (round 7 of T194's review): a literal absolute path
            // whose first component is itself `~` (e.g. from
            // `sftp://srv/x/../~`, which folds to `Absolute(["~"])`) would
            // otherwise round-trip through plain `/~` here, which
            // `parse_path_part` reads as the DIFFERENT `HomeRelative([])`
            // meaning on reparse (its own "first == '~'" check only looks
            // at the first non-empty segment, with no way to tell a
            // literal one from a real home-relative marker - that
            // distinction only exists in `UrlPath` itself, not in the
            // written-out text). Writing `/./~...` instead keeps this
            // `Absolute` on reparse: `parse_path_part`'s own `.`-folding
            // drops the leading `./`, leaving `~` as an ordinary path part
            // rather than the first segment that check looks at.
            if path.parts().next() == Some("~") {
                text.push_str("/.");
            }
            text.push_str(path.as_str());
        }
    }
    text
}

/// A fixed, clearly-a-placeholder stand-in for a `cd` target that failed to
/// parse at all (Tier 1's `Err` case) - never a fragment of the typed text.
const CD_TARGET_PLACEHOLDER: &str = "<redacted>";

/// Tier 1 (F41.17 round 5's decision): the exact redaction for one already-
/// isolated `cd` target - the same text [`looks_like_url`]/[`parse_url`]
/// themselves are given for real execution (F41.7), never a separately-
/// guessed boundary. Only called once [`cd_target_span`] has confirmed
/// `target` is a recognised `cd` form's whole argument; this function
/// itself only decides what to do once that target also
/// [`looks_like_url`] - the same gate real `cd` execution uses before ever
/// calling [`parse_url`] on it.
///
/// - `Ok(url)`: the replacement is rebuilt entirely from `url`'s own fields
///   ([`rebuild_redacted_url`]), never from `target`'s raw text, so there is
///   no password-shaped substring left over to miss - the guarantee this
///   exists for. EXCEPT when `target`'s raw text itself contains a second
///   `scheme://` marker (see below) - `parse_url` accepts a second
///   `scheme://user:password@...` occurrence as ordinary PATH text once it
///   appears after the first URL's own path separator (correct, existing
///   parsing behaviour - the whole thing is still just one URL with an
///   unusual-looking path), but `url.path` would then carry that second
///   URL's own un-redacted password straight through the rebuild, which
///   only ever omits the FIRST URL's `password` field. MAJOR 3, round 6 of
///   T194's review.
/// - `Err(_)`: the WHOLE target is replaced with [`CD_TARGET_PLACEHOLDER`],
///   never scanned for a narrower password-shaped region within it - there
///   is nothing else on a `cd` line that needs protecting from
///   over-redaction, since the target is the one argument. This is also
///   what fixes the round 5 regression: a malformed target (a password
///   containing a space AND a `/`, or a quote) that a blind, independently-
///   guessed boundary rule either mangled or missed is instead blanked
///   wholesale, with no boundary to get wrong.
///
/// Both of the above "blank the whole thing, don't scan for a narrower
/// region" choices are a DELIBERATE, Tier-1-specific policy (reaffirmed in
/// round 7 of T194's review, when [`redact_for_error_message`] and
/// [`blind_redact_line`] were unified onto the shared, per-marker
/// [`redact_all_markers`] loop instead): this function could equally well
/// have routed its second-marker case through that same loop rather than
/// blanking the whole target, but DESIGN.md's own F41.17 text already
/// specifies "the WHOLE target text is treated as sensitive" for a
/// malformed one, and this function's job is only ever to protect the one
/// `cd` target - unlike [`redact_all_markers`]'s two callers, there is no
/// other content on the line for an over-broad redaction here to cost
/// anything, so the simpler, coarser rule is kept on purpose, not because
/// nobody got around to making it finer-grained.
///
/// `target` itself is left untouched when it does not look like a URL at
/// all (e.g. an ordinary local `cd` target) - there is nothing to redact,
/// and [`parse_url`] is never given text it was never meant to see.
fn redact_cd_target(target: &str) -> Option<String> {
    if !looks_like_url(target) {
        return None;
    }
    // MAJOR 3 (round 6 of T194's review): a second recognised scheme
    // marker anywhere in the RAW target text means the rebuild below
    // cannot be trusted to have removed every password - see this
    // function's own doc comment. Blanking wholesale here, before ever
    // calling `parse_url`, is consistent with Tier 1's own "whole target
    // is sensitive, no partial redaction" philosophy for its `Err` case.
    if scheme_marker_pattern().find_iter(target).nth(1).is_some() {
        return Some(CD_TARGET_PLACEHOLDER.to_string());
    }
    Some(match parse_url(target) {
        Ok(url) => rebuild_redacted_url(&url),
        Err(_) => CD_TARGET_PLACEHOLDER.to_string(),
    })
}

/// Finds the exact `cd`-target substring within a submitted command line,
/// for [`redact_urls`]'s Tier 1 dispatch. Reuses `crate::cmdline::parse`
/// (F12.5's own `cd`-form recognition) to decide whether `text` is a
/// recognised `cd` form with an argument at all, and to extract that
/// argument - the exact same text `cd`'s own real resolution hands to
/// [`looks_like_url`]/[`parse_url`] - rather than reimplementing any part of
/// that extraction here.
///
/// `cmdline::parse` always builds its `cd` argument as a trimmed suffix of
/// `text.trim_end()` (see its own doc comment: everything after `cd`/`cd
/// /d` is the one argument, with no further internal splitting), so once
/// that argument is known, it can always be found again by length alone,
/// counted back from the end of `text.trim_end()` - never by a separate
/// scan that could land on the wrong occurrence of the same text typed
/// earlier on the line. Returns `(before, target, after)` so callers can
/// splice a replacement back in without disturbing the `cd`/`cd /d` prefix
/// or any surrounding whitespace, exactly as typed. `None` when `text` is
/// not a recognised `cd` form with an argument (bare `cd`, or any other
/// command) - [`redact_urls`] falls back to Tier 2 for those.
fn cd_target_span(text: &str) -> Option<(&str, &str, &str)> {
    let crate::cmdline::CommandLine::Cd(Some(target)) = crate::cmdline::parse(text) else {
        return None;
    };
    let trimmed_end = text.trim_end();
    if !trimmed_end.ends_with(target.as_str()) {
        // Not expected given how `cmdline::parse` builds `target` (see
        // above) - guards against ever mis-splicing if that ever changes,
        // by falling back to Tier 2 instead of panicking or guessing.
        return None;
    }
    let split_at = trimmed_end.len() - target.len();
    Some((
        &text[..split_at],
        &trimmed_end[split_at..],
        &text[trimmed_end.len()..],
    ))
}

/// F41.17's two-tier history redaction entry point (decided in T194's
/// round 5 review, DESIGN.md's F41.17 "Command history (F30)", after five
/// rounds of two independently-written "where does the URL/password end"
/// rules drifting apart):
///
/// - **Tier 1 (exact):** when `text` is a recognised `cd` form (F12.5) whose
///   one argument looks like a URL, the argument is redacted exactly via
///   [`cd_target_span`] and [`redact_cd_target`] - see their doc comments.
/// - **Tier 2 (best-effort):** everything else falls back to
///   [`blind_redact_line`], a heuristic scan for a `scheme://user:pass@`
///   pattern anywhere in the text - approximate defense-in-depth, not a
///   guarantee.
///
/// For example, `cd sftp://bob:pw@srv/x` is stored as `cd sftp://bob@srv/x`
/// (Tier 1, rebuilt from the parsed URL). `cd sftp://srv:2222/mail/bob@corp`
/// (a valid URL with no userinfo at all) is stored unchanged (Tier 1, same
/// rebuild - there is no password to remove, and nothing else to corrupt).
/// `cd "sftp://bob:my pa/ss@srv/x"` (a malformed target - the password's
/// own space and `/` make `parse_url` reject it) is stored as
/// `cd <redacted>` (Tier 1's `Err` case - the whole target, not a guessed
/// sub-region of it).
pub fn redact_urls(text: &str) -> String {
    if let Some((before, target, after)) = cd_target_span(text) {
        if let Some(replacement) = redact_cd_target(target) {
            // MINOR 2 (round 6 of T194's review): `rebuild_redacted_url`
            // drops the original target's own quoting by construction -
            // it is built fresh from the parsed fields, never spliced
            // from the original bytes - which is fine when the result has
            // no leading/trailing whitespace of its own (the common
            // case, and every existing test of this splice). But a path
            // component's trailing whitespace is significant
            // (`parse_path_part` never trims one), and that is the ONLY
            // way the rebuilt text can end up with leading or trailing
            // whitespace at all (an unquoted `cd` argument is always
            // trimmed by `cmdline::parse` before it ever reaches here) -
            // splicing such text back in unquoted would let the next
            // `cmdline::parse` call on this stored line silently trim it
            // away on replay, changing the target. Re-quoting only in
            // that case keeps it exactly as typed; [`CD_TARGET_PLACEHOLDER`]
            // never has stray whitespace, so it is never re-quoted here.
            let replacement = if replacement.trim().len() != replacement.len() {
                format!("\"{replacement}\"")
            } else {
                replacement
            };
            return format!("{before}{replacement}{after}");
        }
    }
    blind_redact_line(text)
}

// =====================================================================
// T195: the remote core types and session map.
// =====================================================================

/// What a remote listing row or a `stat`/`lstat` result names (F41.6): a
/// file or a directory. There is no separate "symbolic link" case -
/// [`RemoteMeta::is_link`] carries that instead, so a link to a folder is
/// still `Dir` (shown and walked as one) and a link to a file is still
/// `File`, per F41.6's own symlink rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteKind {
    File,
    Dir,
}

/// One remote path's metadata, from `stat`/`lstat` or one row of a
/// [`RemoteListing`] (F41.6). `size` is meaningless for a `Dir` - always 0,
/// by convention ([`to_entries`] and every [`RemoteFs`] implementation keep
/// this). `is_link` is true when the path itself (not what it points to) is
/// a symbolic link; `kind`/`size`/`modified` already describe the *target*
/// when there is one and it could be read - a broken or unreadable link
/// instead gets `kind: File, size: 0` and the link's own `modified` (F41.6:
/// "a broken link ... is listed as a file of size 0 with the link's own
/// date").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMeta {
    pub kind: RemoteKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub is_link: bool,
}

/// One row of a [`RemoteListing`]: a bare name (no path) and its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub meta: RemoteMeta,
}

/// F41.19/F41.20: why some rows a `list` call saw are missing from
/// [`RemoteListing::entries`]. The exact status-line wording for each case
/// is `ui`'s job (T207); this only says which case applies, and how many
/// rows it cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipKind {
    /// `skipped` is always 0 here: every row the server sent was read.
    None,
    /// SCP only (F41.19): a name containing a line break cannot be parsed
    /// out of `ls` output.
    LineBreaks,
    /// FTPS only (F41.20): a `MLSD`/`LIST` line the client could not parse.
    UnparsableLines,
}

/// One folder's listing (F41.6), plus F41.19/F41.20's skipped-row counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteListing {
    pub entries: Vec<RemoteEntry>,
    pub skipped: usize,
    pub skipped_kind: SkipKind,
}

/// F41.6: turns one folder's raw entries into panel rows - a leading
/// `[..]` row when `has_parent`, then one row per entry, in `listing`'s own
/// order (unsorted; `apply_listing`, not this function, sorts). A `.`/`..`
/// name is dropped here rather than trusted never to appear, since F41.6
/// says they are "never listed" regardless of what a given server actually
/// sends. `Entry::hidden` is always `false` (Q231: a remote row is never
/// considered hidden).
pub fn to_entries(listing: Vec<RemoteEntry>, has_parent: bool) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(listing.len() + 1);
    if has_parent {
        entries.push(Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        });
    }
    for item in listing {
        if item.name == "." || item.name == ".." {
            continue;
        }
        let kind = match item.meta.kind {
            RemoteKind::Dir => EntryKind::Dir,
            RemoteKind::File => EntryKind::File,
        };
        let size = if kind == EntryKind::Dir {
            0
        } else {
            item.meta.size
        };
        entries.push(Entry {
            name: item.name,
            kind,
            size,
            modified: item.meta.modified,
            hidden: false,
        });
    }
    entries
}

/// Why a [`RemoteFs`] call failed (F41.8-F41.20). For the variants that
/// carry a `String`, that text already IS the `<reason>` F41.8's error
/// texts and F41.9-F41.20's per-file errors build on ("`<reason>` is the
/// library's or the server's own text") - [`RemoteError::reason`] passes it
/// straight through rather than wrapping it in another sentence of its own.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RemoteError {
    #[error("the file does not exist")]
    NotFound,
    #[error("it is not a directory")]
    NotDir,
    #[error("it already exists")]
    Exists,
    #[error("{0}")]
    PermissionDenied(String),
    /// `0` is the operation/command name (F41.20: "the server does not
    /// support this (`<command>`)").
    #[error("the server does not support this ({0})")]
    Unsupported(String),
    #[error("{0}")]
    ConnectionLost(String),
    /// F41.14/F41.16's exact per-file text for a job whose reconnect would
    /// need a dialog - a job never opens one.
    #[error("the server needs you to sign in again; open it in a panel first")]
    NeedsSignIn,
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    ShellMissing(String),
    /// SCP only (F41.19): a name `posix_quote` refuses outright (it
    /// contains NUL or a line break).
    #[error("the name cannot be sent to the server")]
    NameNotSupported,
}

impl RemoteError {
    /// The `<reason>` text for F41.8's `Cannot open "...": <reason>` family
    /// and F41.9-F41.20's per-file `(shown path, reason)` errors. Just this
    /// enum's own `Display`, derived by `thiserror` from the `#[error(...)]`
    /// attributes above (the `archive::ArchiveError::reason` pattern).
    pub fn reason(&self) -> String {
        self.to_string()
    }
}

/// A remote file being written (F41.9's upload direction, F41.13, F41.14).
/// `Write` streams the bytes; `finish` commits it (e.g. SFTP's
/// `set_metadata(mtime)`, after `create`'s own `size`/`modified` upfront
/// hint). Dropping without calling `finish` aborts: the destination is left
/// as whatever was written, uncommitted - callers remove it themselves,
/// best effort (F3.9).
pub trait RemoteWriter: Write + Send {
    fn finish(self: Box<Self>) -> Result<(), RemoteError>;
}

/// One open remote session (F41.16). Synchronous by design (Q219): every
/// implementation blocks its own calling thread until the call completes,
/// rather than exposing `async` here, so a worker/job thread is the only
/// thing that ever waits on the network - never the UI thread (F41.21).
/// `Send + Sync` because one session is shared by both panels and every job
/// that uses that server (F41.16).
pub trait RemoteFs: Send + Sync {
    fn home(&self) -> Result<RemotePath, RemoteError>;
    /// Follows links. `Ok(None)` means nothing exists there.
    fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError>;
    /// Does not follow the final component (F41.11's delete planning):
    /// [`RemoteMeta::is_link`] is `true` for a link, whatever its target's
    /// own kind, per [`RemoteMeta`]'s own doc comment.
    fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError>;
    /// Implementations must drop `.` and `..` rows themselves (F41.6: "never
    /// listed" - a typical SFTP `READDIR` and FTPS `LIST -a` both include
    /// them) rather than relying on a caller to filter them out: both
    /// [`to_entries`] and [`RemoteFs::remove_tree`]'s default below also
    /// filter defensively, but `remove_tree`'s `p.child(&entry.name)` on an
    /// unfiltered `".."` would otherwise target `p`'s own PARENT - the
    /// shared delete path for every backend (F41.11), so this is not merely
    /// cosmetic.
    fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError>;
    fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError>;
    /// `size`/`modified` are given up front: SCP's `scp -t` protocol needs
    /// the size before the first byte (F41.19).
    fn create(
        &self,
        p: &RemotePath,
        size: u64,
        modified: Option<SystemTime>,
    ) -> Result<Box<dyn RemoteWriter>, RemoteError>;
    fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError>;
    /// Also removes a symbolic link (never its target).
    fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError>;
    /// `p` must already be an empty folder.
    fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError>;

    /// Deletes `p`, recursively for a folder (F41.11). The default walks
    /// with [`RemoteFs::lstat`] and [`RemoteFs::list`] and never follows a
    /// link: a link row - whatever [`RemoteMeta::kind`] its target made it
    /// list as - is removed with [`RemoteFs::remove_file`], exactly like a
    /// plain file, never recursed into with another `remove_tree` call.
    /// This is what keeps a symlink pointing outside the deleted tree
    /// untouched, however deep it sits.
    ///
    /// `.`/`..` rows, and any row whose name contains `/`, are skipped
    /// defensively, even though [`RemoteFs::list`]'s own contract already
    /// says implementations must drop `.`/`..` themselves: a `.`/`..` row
    /// that got through anyway would otherwise resolve, via
    /// [`RemotePath::child`], to `p` itself or to `p`'s own PARENT - this is
    /// the shared delete path for every backend, so a real server sending
    /// `.`/`..` on an `ls -a`-equivalent listing (typical for SFTP/FTPS)
    /// must never be able to walk this up and out of the tree being
    /// deleted. A `/`-containing name is skipped for the same reason:
    /// `RemotePath::child` does not fold it, so trusting it could silently
    /// target a path nested somewhere else entirely.
    fn remove_tree(&self, p: &RemotePath) -> Result<(), RemoteError> {
        let Some(meta) = self.lstat(p)? else {
            return Ok(());
        };
        if meta.is_link || meta.kind == RemoteKind::File {
            return self.remove_file(p);
        }
        for entry in self.list(p)?.entries {
            if entry.name == "." || entry.name == ".." || entry.name.contains('/') {
                continue;
            }
            let child = p.child(&entry.name);
            if entry.meta.is_link || entry.meta.kind == RemoteKind::File {
                self.remove_file(&child)?;
            } else {
                self.remove_tree(&child)?;
            }
        }
        self.remove_dir(p)
    }
    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError>;
    /// A second, independent connection to the same server, for a job that
    /// must not block the panels' own listings (FTPS, Q226). Every other
    /// backend just hands back `self`.
    fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError>;
    /// Closes the session, best effort (F41.16's exit): never blocks long,
    /// and never fails visibly.
    fn close(&self);
}

/// What `RemoteConnector::connect` tries for credentials (F41.5): nothing
/// yet (go straight to the dialog) or a user name and password.
/// `net::Credentials`'s own `Debug` already redacts the password, so
/// deriving `Debug` here is still F41.23-safe.
#[derive(Debug, Clone)]
pub enum AuthInput {
    None,
    Password(Credentials),
}

/// One SSH host key, as offered or trusted (F41.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyInfo {
    pub key_type: String,
    pub key_base64: String,
    /// `"SHA256:..."`, shown in both host-key dialogs.
    pub fingerprint: String,
}

/// Why `RemoteConnector::connect` failed (F41.4, F41.5, F41.8, F41.19,
/// F41.20).
#[derive(Debug, Clone)]
pub enum ConnectError {
    Unreachable(String),
    Timeout,
    Handshake(String),
    /// Boxed (and `HostKeyChanged`'s two fields too): `HostKeyInfo` is three
    /// `String`s, and an unboxed pair of them here would make every
    /// `Result<_, ConnectError>` carry that size on every call, even the
    /// overwhelmingly more common variants that need none of it (clippy's
    /// `result_large_err`).
    HostKeyUnknown(Box<HostKeyInfo>),
    HostKeyChanged {
        trusted: Box<HostKeyInfo>,
        offered: Box<HostKeyInfo>,
    },
    /// No usable credentials were given at all (no user anywhere, or a user
    /// with no password and nothing saved/remembered for it).
    NeedsCredentials,
    /// Credentials were sent and refused.
    AuthFailed,
    /// SSH only (F41.5): the server's allowed authentication methods have
    /// neither `password` nor `keyboard-interactive`.
    NoPasswordMethods(Vec<String>),
    /// SFTP only (F41.8): the server does not offer the `sftp` subsystem.
    NoSftp(String),
    /// SCP only (F41.19): the server's shell cannot run the commands
    /// `scp://` needs.
    ShellMissing(String),
    /// FTPS only (F41.20): the server refused `AUTH TLS`.
    TlsRefused,
    /// FTPS only (F41.20): the certificate could not be trusted.
    Certificate(String),
    Other(String),
}

/// The seam between the app and the real network code (5.21 "Test seam"):
/// `connect` does the whole handshake - TCP, the host-key or certificate
/// check against `trust` (never writing to it; the caller decides
/// whether/when to call `KnownHosts::trust`, after the user accepts a
/// dialog), authentication and opening the subsystem - blocking the
/// caller's own (worker) thread throughout. `shutdown` closes whatever
/// process-wide resource the real implementation owns (Q219's
/// `tokio::runtime::Runtime`), within the given best-effort budget (F41.16's
/// exit).
pub trait RemoteConnector: Send + Sync + 'static {
    fn connect(
        &self,
        server: &ServerKey,
        auth: &AuthInput,
        trust: &KnownHosts,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError>;

    /// F51 (2.44, 5.28): the call `net::worker`/`remote::worker` use instead
    /// of `connect` directly, so the Connecting view can show F51.3's log
    /// lines and F51.5's Cancel can abandon the attempt. The default body
    /// below only checks `reporter.is_cancelled()` up front (so an
    /// already-cancelled request never even starts) and otherwise forwards
    /// to `connect` unchanged - this is a *provided* method precisely so
    /// that no existing `connect` implementor (`NoRemoteConnector`,
    /// `remote::localdir::FakeConnector` before T266 overrode it, and any
    /// future one) has to change just to keep compiling. `connect` itself
    /// stays the call every other caller uses (fork, the transfer pool,
    /// existing tests) and is never removed.
    fn connect_logged(
        &self,
        server: &ServerKey,
        auth: &AuthInput,
        trust: &KnownHosts,
        reporter: &crate::connecting::ConnectReporter,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        if reporter.is_cancelled() {
            return Err(ConnectError::Other(
                crate::connecting::CANCELLED_TEXT.to_string(),
            ));
        }
        self.connect(server, auth, trust)
    }

    fn shutdown(&self, budget: Duration);
}

/// The text every platform/test without a real connector refuses with.
/// `AppState::new`/`new_with_repaint` install [`NoRemoteConnector`]; only
/// `main.rs` installs the real one, so no test can ever open a network
/// connection to a real server (5.21 "Test seam").
const NO_REMOTE_CONNECTOR_TEXT: &str =
    "Remote servers are disabled in this build (no remote connector configured).";

/// The default connector: refuses every server.
pub struct NoRemoteConnector;

impl RemoteConnector for NoRemoteConnector {
    fn connect(
        &self,
        _server: &ServerKey,
        _auth: &AuthInput,
        _trust: &KnownHosts,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        Err(ConnectError::Other(NO_REMOTE_CONNECTOR_TEXT.to_string()))
    }

    fn shutdown(&self, _budget: Duration) {}
}

/// Recovers a `Mutex`'s guard even if a previous holder panicked while
/// holding it - the `jobs.rs` "documented justified exception" to CLAUDE.md's
/// no-`unwrap`-on-fallible-paths rule for lock results: the map guarded here
/// holds plain data with no invariant a panic mid-update could leave broken
/// in a way that matters, so recovering and carrying on beats poisoning
/// every later call for the rest of the session. `pub(crate)` so
/// `remote::localdir`'s own test-seam `Mutex`es can share it too, rather
/// than each duplicating the same one-line idiom.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The open remote sessions of this app run (F41.16): shared by `AppState`
/// (the UI thread) and every worker/job thread that uses a server, so a
/// session opened by one panel's navigation is immediately available to the
/// other panel and to every transfer job that reaches the same server.
#[derive(Default)]
pub struct Sessions {
    sessions: Mutex<HashMap<ServerKey, Arc<dyn RemoteFs>>>,
}

impl Sessions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &ServerKey) -> Option<Arc<dyn RemoteFs>> {
        lock(&self.sessions).get(key).cloned()
    }

    /// Replaces any existing session for `key`. The caller (`poll_net`)
    /// always stores a newly-opened session, even for a stale result, so
    /// the latest one is always the one kept open and, eventually, closed.
    pub fn insert(&self, key: ServerKey, fs: Arc<dyn RemoteFs>) {
        lock(&self.sessions).insert(key, fs);
    }

    /// Drops the session for `key` (F41.16: after a `ConnectionLost`), so
    /// the next request on that server reconnects instead of reusing it.
    pub fn drop_session(&self, key: &ServerKey) {
        lock(&self.sessions).remove(key);
    }

    pub fn is_open(&self, key: &ServerKey) -> bool {
        lock(&self.sessions).contains_key(key)
    }

    /// Takes every open session out at once (F41.16's exit), for the caller
    /// to call `close` on - this never calls `close` itself, so `Sessions`
    /// stays free of any blocking/network concern of its own.
    pub fn close_all(&self) -> Vec<Arc<dyn RemoteFs>> {
        lock(&self.sessions).drain().map(|(_, fs)| fs).collect()
    }
}

/// F41.15's compare refusal (`open_compare`), next to F40's archive one.
pub const COMPARE_REMOTE_ERROR: &str =
    "Files on a remote server cannot be compared. Copy them to a local folder first (F5).";

/// `": <reason>"`, or nothing when `reason` is empty (the `net::mod`
/// `with_reason` pattern, repeated here rather than made `pub(crate)` there,
/// since F41's own texts are the only other place this exact shape is
/// needed).
fn with_reason(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}

/// F41.8's connect-time Error dialog text, for the [`ConnectError`] variants
/// `poll_net` does not turn into a dialog of their own. `HostKeyUnknown`,
/// `HostKeyChanged`, `NeedsCredentials` and `AuthFailed` open
/// `Dialog::HostKey`/`Dialog::RemoteCredentials` instead (5.21 "Rules");
/// this function is never called for those in practice, but still gives
/// each a sensible, redaction-safe text of its own rather than panicking,
/// since nothing here can see that calling convention to enforce it.
pub fn connect_error_message(err: &ConnectError, server: &ServerKey) -> String {
    let host = &server.host_shown;
    match err {
        ConnectError::Unreachable(reason) | ConnectError::Other(reason) => {
            format!("Cannot reach the server \"{host}\"{}", with_reason(reason))
        }
        ConnectError::Timeout => {
            format!("The server \"{host}\" did not respond within 20 seconds.")
        }
        ConnectError::Handshake(reason) => {
            format!(
                "Cannot connect securely to \"{host}\"{}",
                with_reason(reason)
            )
        }
        ConnectError::HostKeyUnknown(_) => {
            format!("The host key of \"{host}\" must be confirmed before connecting.")
        }
        ConnectError::HostKeyChanged { .. } => {
            format!(
                "The host key of \"{host}\" has changed and must be confirmed before connecting."
            )
        }
        // F41.5's exact dialog text uses the scheme-and-host address, not
        // the bare host name `connect_error_message`'s other arms use.
        ConnectError::NeedsCredentials => {
            format!(
                "The server \"{}\" needs a user name and password.",
                server.address()
            )
        }
        // F41.5's exact `error_text` line for a refused sign-in has no
        // "for \"<server>\"" suffix at all.
        ConnectError::AuthFailed => "The user name or password was not accepted.".to_string(),
        ConnectError::NoPasswordMethods(methods) => format!(
            "The server \"{host}\" does not accept password sign-in (it allows: {}). \
Signing in with a key is not supported yet.",
            methods.join(", ")
        ),
        ConnectError::NoSftp(reason) => format!(
            "The server \"{host}\" does not offer SFTP{}. Try scp:// instead.",
            with_reason(reason)
        ),
        ConnectError::ShellMissing(reason) => format!(
            "The server \"{host}\" could not run the commands scp:// needs (a POSIX shell \
with ls, rm, mv, mkdir and scp){}. Try sftp:// instead.",
            with_reason(reason)
        ),
        ConnectError::TlsRefused => format!(
            "The server \"{host}\" does not support FTPS (it refused AUTH TLS). \
Plain FTP is not supported."
        ),
        ConnectError::Certificate(reason) => format!(
            "The server \"{host}\" presented a certificate that cannot be trusted{}. \
The connection was not made.",
            with_reason(reason)
        ),
    }
}

/// F41.8's listing/read Error dialog text, once a session is open. `shown`
/// is the attempted location's F41.3 display text.
pub fn folder_error_message(err: &RemoteError, shown: &str) -> String {
    match err {
        RemoteError::NotFound => format!("The directory \"{shown}\" does not exist."),
        RemoteError::NotDir => format!("\"{shown}\" is not a directory."),
        other => format!("Cannot open \"{shown}\": {}", other.reason()),
    }
}

/// F41.13's "remote archive" refusal (Enter/F38 on a `.zip`/`.7z` name in a
/// remote panel): `name` is the entry's own name.
pub fn remote_archive_message(name: &str) -> String {
    format!("\"{name}\" is on a remote server. Copy it to a local folder first (F5) to open it.")
}

/// F41.9's "the target's server is not open" dialog text (the F23.6
/// pattern), for a `Transfer` target typed as URL text.
pub fn not_open_message(server: &ServerKey) -> String {
    format!(
        "The server \"{}\" is not open. Open it in a panel first.",
        server.address_with_user()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- looks_like_url -----------------------------------------------

    #[test]
    fn looks_like_url_recognises_the_three_schemes_and_ftp() {
        assert!(looks_like_url("sftp://srv"));
        assert!(looks_like_url("scp://srv"));
        assert!(looks_like_url("ftps://srv"));
        assert!(looks_like_url("ftp://srv"));
    }

    #[test]
    fn looks_like_url_is_case_insensitive_and_trims_and_dequotes() {
        assert!(looks_like_url("SFTP://srv"));
        assert!(looks_like_url("  sftp://srv  "));
        assert!(looks_like_url("\"sftp://srv/my docs\""));
    }

    #[test]
    fn looks_like_url_rejects_other_schemes() {
        assert!(!looks_like_url("http://srv"));
        assert!(!looks_like_url("smb://srv"));
        assert!(!looks_like_url("C:\\x"));
    }

    #[test]
    fn looks_like_url_does_not_panic_on_non_ascii_text() {
        // Regression: `strip_scheme` used to slice at a byte offset derived
        // from the (ASCII) scheme length, which panicked once that offset
        // fell inside a multi-byte UTF-8 character. Every byte of "日本語"
        // is multi-byte, so any of the scheme lengths tried would have hit
        // this. This runs on every typed `cd`/path-field keystroke, so a
        // panic here is a real UI-thread crash for Czech/Slovak/CJK names.
        assert!(!looks_like_url("日本語"));
        assert!(!looks_like_url("日本語://srv"));
    }

    #[test]
    fn parse_url_does_not_panic_on_non_ascii_text() {
        let err = parse_url("日本語").unwrap_err();
        assert_eq!(err, "\"日本語\" is not a supported address.");
    }

    #[test]
    fn parse_url_redacts_a_password_for_an_unsupported_scheme_called_directly() {
        // Regression (round 10 of T194's review, MINOR 4): `parse_url` is
        // `pub`, with no `looks_like_url` guard of its own, so it can be
        // called directly with a scheme `looks_like_url` would never have
        // let through (`http` is not one of `SCHEME_WORDS` - see the
        // `assert!(!looks_like_url("http://srv"))` above). Before this fix,
        // `redact_for_error_message`'s marker-scanning loop had no
        // `scheme_marker_pattern` match to anchor on anywhere in a scheme it
        // doesn't recognise, so it returned the typed text completely
        // unredacted - leaking a typed password in the rejection message.
        let err = parse_url("http://user:TopSecret@host").unwrap_err();
        assert!(
            !err.contains("TopSecret"),
            "an unsupported scheme's own rejection text leaked a typed password: {err}"
        );
        // The fallback blind pass has no scheme boundary to respect (there
        // is no `scheme_marker_pattern` match at all here, by construction),
        // so it blanks everything between the first `:` and the last `@` in
        // the WHOLE text, not just a `user:password` slice - swallowing
        // `http` and `//user` as collateral too. That is strictly safe
        // (nothing sensitive survives) even though it is not as narrowly
        // targeted as the grammar-aware path used for a recognised scheme;
        // this exact shape is pinned here so a future change to this
        // fallback is deliberate, not an accidental further drift.
        assert_eq!(err, "\"http@host\" is not a supported address.");
    }

    // ---- parse_url: accepted forms -------------------------------------

    #[test]
    fn parse_url_home_when_no_path() {
        let url = parse_url("sftp://srv").expect("parses");
        assert_eq!(url.scheme, Scheme::Sftp);
        assert_eq!(url.host, "srv");
        assert_eq!(url.port, None);
        assert_eq!(url.user, None);
        assert_eq!(url.password, None);
        assert_eq!(url.path, UrlPath::Home);
    }

    #[test]
    fn parse_url_root_when_trailing_slash() {
        let url = parse_url("sftp://srv/").expect("parses");
        assert_eq!(url.path, UrlPath::Absolute(RemotePath::root()));
    }

    #[test]
    fn parse_url_home_relative_with_tilde() {
        let url = parse_url("sftp://srv/~/docs").expect("parses");
        assert_eq!(url.path, UrlPath::HomeRelative(vec!["docs".to_string()]));
    }

    #[test]
    fn parse_url_absolute_path() {
        let url = parse_url("sftp://srv/x/y").expect("parses");
        assert_eq!(
            url.path,
            UrlPath::Absolute(RemotePath::from_parts(&["x".to_string(), "y".to_string()]))
        );
    }

    #[test]
    fn parse_url_folds_dot_dotdot_and_repeated_slashes() {
        let url = parse_url("sftp://srv/a//b/./c/../d").expect("parses");
        assert_eq!(
            url.path,
            UrlPath::Absolute(RemotePath::from_parts(&[
                "a".to_string(),
                "b".to_string(),
                "d".to_string(),
            ]))
        );
    }

    #[test]
    fn parse_url_dotdot_past_root_stays_at_root() {
        let url = parse_url("sftp://srv/../..").expect("parses");
        assert_eq!(url.path, UrlPath::Absolute(RemotePath::root()));
    }

    #[test]
    fn parse_url_trailing_slash_dropped_except_root() {
        let url = parse_url("sftp://srv/etc/").expect("parses");
        assert_eq!(
            url.path,
            UrlPath::Absolute(RemotePath::from_parts(&["etc".to_string()]))
        );
    }

    #[test]
    fn parse_url_ipv6_bracketed_host() {
        let url = parse_url("sftp://[::1]").expect("parses");
        assert_eq!(url.host, "::1");
        assert_eq!(url.port, None);
    }

    #[test]
    fn parse_url_ipv6_bracketed_host_with_port() {
        let url = parse_url("sftp://[::1]:2222/x").expect("parses");
        assert_eq!(url.host, "::1");
        assert_eq!(url.port, Some(2222));
    }

    #[test]
    fn parse_url_non_default_port() {
        let url = parse_url("ftps://srv:2121/pub").expect("parses");
        assert_eq!(url.port, Some(2121));
    }

    #[test]
    fn parse_url_user_and_password() {
        let url = parse_url("sftp://bob:pw@srv/x").expect("parses");
        assert_eq!(url.user, Some("bob".to_string()));
        assert_eq!(url.password, Some("pw".to_string()));
    }

    #[test]
    fn parse_url_user_only_no_password() {
        let url = parse_url("sftp://bob@srv").expect("parses");
        assert_eq!(url.user, Some("bob".to_string()));
        assert_eq!(url.password, None);
    }

    #[test]
    fn parse_url_percent_decodes_user_and_password() {
        let url = parse_url("sftp://bob%40x:p%3Aw@srv").expect("parses");
        assert_eq!(url.user, Some("bob@x".to_string()));
        assert_eq!(url.password, Some("p:w".to_string()));
    }

    #[test]
    fn parse_url_path_is_not_percent_decoded() {
        let url = parse_url("sftp://srv/My%20Docs").expect("parses");
        assert_eq!(
            url.path,
            UrlPath::Absolute(RemotePath::from_parts(&["My%20Docs".to_string()]))
        );
    }

    #[test]
    fn parse_url_trims_and_dequotes() {
        let a = parse_url("  sftp://srv  ").expect("parses");
        let b = parse_url("\"sftp://srv\"").expect("parses");
        assert_eq!(a.host, "srv");
        assert_eq!(b.host, "srv");
    }

    #[test]
    fn parse_url_scheme_is_case_insensitive() {
        let url = parse_url("SFTP://srv").expect("parses");
        assert_eq!(url.scheme, Scheme::Sftp);
    }

    // ---- parse_url: rejections -----------------------------------------

    #[test]
    fn parse_url_rejects_missing_server_name() {
        let err = parse_url("sftp://").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://\" is not a supported address: the server name is missing"
        );
    }

    #[test]
    fn parse_url_rejects_missing_server_name_with_user_only() {
        let err = parse_url("sftp://bob@").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://bob@\" is not a supported address: the server name is missing"
        );
    }

    #[test]
    fn parse_url_rejects_bad_port_out_of_range() {
        let err = parse_url("sftp://srv:70000").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://srv:70000\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_rejects_bad_port_zero() {
        let err = parse_url("sftp://srv:0").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://srv:0\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_rejects_bad_port_not_a_number() {
        let err = parse_url("sftp://srv:abc").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://srv:abc\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_rejects_leading_plus_in_port() {
        // MINOR 1: `u32::from_str` accepts a leading `+`, but F41.1 asks for
        // a plain "number from 1 to 65535" - `+22` is not one.
        let err = parse_url("sftp://srv:+22").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://srv:+22\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_percent_decode_escape_at_end_of_user_and_password() {
        // MINOR 2: closes the coverage gap around percent_decode's bound
        // check by putting the `%XX` escape at the very end of both the
        // user and the password portion.
        let url = parse_url("sftp://bob%40:p%3A@srv").expect("parses");
        assert_eq!(url.user, Some("bob@".to_string()));
        assert_eq!(url.password, Some("p:".to_string()));
    }

    #[test]
    fn parse_url_rejects_empty_user() {
        let err = parse_url("sftp://@srv").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://@srv\" is not a supported address: the user name is empty"
        );
    }

    #[test]
    fn parse_url_rejects_empty_password() {
        // Round 9 of T194's review: `redact_for_error_message`'s blind pass
        // now runs unconditionally, before any grammar split, and an empty
        // password still has a `:` immediately before the `@` for it to
        // match on - so the (empty, non-secret) password's own `:` no
        // longer survives into this message either. Harmless: the message
        // text itself already says why.
        let err = parse_url("sftp://bob:@srv").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://bob@srv\" is not a supported address: the password is empty"
        );
    }

    #[test]
    fn parse_url_rejects_space_in_host() {
        let err = parse_url("sftp://my host").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://my host\" is not a supported address: it contains a space or a control character in the server name"
        );
    }

    #[test]
    fn parse_url_rejects_a_bracket_in_an_unbracketed_host() {
        // MINOR 2 (round 7 of T194's review): `cd sftp://bob:pw@a]:b:22/x`
        // used to be accepted, then mis-round-tripped by
        // `rebuild_redacted_url` (its re-bracketing logic re-reads the `]`
        // as closing a bracket that was never opened) - see `parse_url`'s
        // own doc comment at this check for the full repro. Rejecting it
        // up front avoids that silent reinterpretation.
        let err = parse_url("sftp://bob:pw@a]:b:22/x").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://bob@a]:b:22/x\" is not a supported address: it contains `[` or `]` outside IPv6 brackets in the server name"
        );
        // A genuinely bracketed IPv6 host is unaffected.
        assert!(parse_url("sftp://[::1]:22/x").is_ok());
    }

    #[test]
    fn parse_url_rejects_control_char_in_host() {
        let err = parse_url("sftp://sr\tv").unwrap_err();
        assert_eq!(
            err,
            "\"sftp://sr\tv\" is not a supported address: it contains a space or a control character in the server name"
        );
    }

    #[test]
    fn parse_url_rejects_plain_ftp_with_its_own_text() {
        let err = parse_url("ftp://srv").unwrap_err();
        assert_eq!(
            err,
            "\"ftp://srv\" is not a supported address: plain ftp:// is not supported; use ftps://"
        );
    }

    #[test]
    fn parse_url_ftp_rejection_is_not_the_generic_not_supported_text() {
        let err = parse_url("ftp://srv").unwrap_err();
        assert!(!err.contains("the server name is missing"));
        assert!(err.contains("plain ftp:// is not supported; use ftps://"));
    }

    #[test]
    fn parse_url_rejection_never_leaks_the_password() {
        // F41.23: "a password must never reach ... an error text" - even
        // when the rejection is about something else entirely (here, a bad
        // port after a `user:password@` prefix). The message must still
        // name the address so the user can see what was wrong, just with
        // the password itself removed.
        let err = parse_url("sftp://bob:hunter2@srv:abc").unwrap_err();
        assert!(
            !err.contains("hunter2"),
            "error text leaked the password: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://bob@srv:abc\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_rejection_never_leaks_a_password_when_the_user_contains_at() {
        // BLOCKER (round 2 of T194's review): round 1's fix made
        // `parse_url` accept a user containing `@` (anything up to the
        // first `:` of the userinfo), but `redact_urls`'s own pattern used
        // to have a narrower, independently-written user character class
        // that didn't match such a user - so the whole URL failed to
        // redact at all, and the raw password reached this error text.
        let err = parse_url("sftp://bob@corp.com:pw@srv:abc").unwrap_err();
        assert!(
            !err.contains("pw@srv"),
            "error text leaked the password: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://bob@corp.com@srv:abc\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_rejection_never_leaks_a_password_when_the_user_contains_a_space() {
        // Same BLOCKER as above, with a space in the user instead of `@`.
        let err = parse_url("sftp://bob smith:pw@srv:abc").unwrap_err();
        assert!(
            !err.contains("pw@srv"),
            "error text leaked the password: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://bob smith@srv:abc\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_password_with_at_and_colon_does_not_leak_into_host() {
        // MAJOR 1: the authority must split on the LAST `@`, not the
        // first, or part of a password containing `@` ends up in the host.
        let url = parse_url("sftp://bob:p@ss:w0rd@srv").expect("parses");
        assert_eq!(url.user, Some("bob".to_string()));
        assert_eq!(url.password, Some("p@ss:w0rd".to_string()));
        assert_eq!(url.host, "srv");
    }

    // ---- F41.3 display forms --------------------------------------------

    fn server(scheme: Scheme, user: &str, host: &str, port: u16) -> ServerKey {
        ServerKey {
            scheme,
            user: user.to_string(),
            host: host.to_lowercase(),
            host_shown: host.to_string(),
            port,
        }
    }

    #[test]
    fn server_key_address_hides_default_port() {
        let key = server(Scheme::Sftp, "bob", "srv", 22);
        assert_eq!(key.address(), "sftp://srv");
        assert_eq!(key.address_with_user(), "sftp://bob@srv");
    }

    #[test]
    fn server_key_address_shows_non_default_port() {
        let key = server(Scheme::Ftps, "alice", "ftp.example", 2121);
        assert_eq!(key.address(), "ftps://ftp.example:2121");
        assert_eq!(key.address_with_user(), "ftps://alice@ftp.example:2121");
    }

    #[test]
    fn remote_loc_shown_hides_default_port_and_shows_absolute_path() {
        let loc = RemoteLoc {
            server: server(Scheme::Sftp, "bob", "srv", 22),
            path: RemotePath::from_parts(&["home".to_string(), "bob".to_string()]),
        };
        assert_eq!(loc.shown(), "sftp://bob@srv/home/bob");
    }

    #[test]
    fn remote_loc_shown_root_is_a_single_slash() {
        let loc = RemoteLoc {
            server: server(Scheme::Sftp, "bob", "srv", 22),
            path: RemotePath::root(),
        };
        assert_eq!(loc.shown(), "sftp://bob@srv/");
    }

    #[test]
    fn remote_loc_shown_shows_non_default_port() {
        let loc = RemoteLoc {
            server: server(Scheme::Ftps, "alice", "ftp.example", 2121),
            path: RemotePath::from_parts(&["pub".to_string()]),
        };
        assert_eq!(loc.shown(), "ftps://alice@ftp.example:2121/pub");
    }

    // ---- ServerKey Eq/Hash rule ------------------------------------------

    #[test]
    fn server_key_equality_ignores_host_case_and_host_shown() {
        let a = ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "srv".to_string(),
            host_shown: "SRV".to_string(),
            port: 22,
        };
        let b = ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "srv".to_string(),
            host_shown: "srv".to_string(),
            port: 22,
        };
        assert_eq!(a, b);

        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut ha = DefaultHasher::new();
        a.hash(&mut ha);
        let mut hb = DefaultHasher::new();
        b.hash(&mut hb);
        assert_eq!(ha.finish(), hb.finish());
    }

    #[test]
    fn server_key_inequality_on_user_host_port_or_scheme() {
        let base = server(Scheme::Sftp, "bob", "srv", 22);
        assert_ne!(base, server(Scheme::Scp, "bob", "srv", 22));
        assert_ne!(base, server(Scheme::Sftp, "alice", "srv", 22));
        assert_ne!(base, server(Scheme::Sftp, "bob", "other", 22));
        assert_ne!(base, server(Scheme::Sftp, "bob", "srv", 23));
    }

    // ---- RemotePath -------------------------------------------------------

    #[test]
    fn remote_path_parent_and_file_name() {
        let path = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        assert_eq!(path.file_name(), Some("bob"));
        let parent = path.parent().expect("has a parent");
        assert_eq!(parent.as_str(), "/home");
        assert_eq!(parent.file_name(), Some("home"));
        let root = parent.parent().expect("still has a parent");
        assert!(root.is_root());
        assert_eq!(root.parent(), None);
        assert_eq!(root.file_name(), None);
    }

    #[test]
    fn remote_path_child() {
        let root = RemotePath::root();
        assert_eq!(root.child("etc").as_str(), "/etc");
        let home = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        assert_eq!(home.child("docs").as_str(), "/home/bob/docs");
    }

    #[test]
    fn remote_path_is_same_or_inside() {
        let root = RemotePath::root();
        let docs =
            RemotePath::from_parts(&["home".to_string(), "bob".to_string(), "docs".to_string()]);
        let home = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        let other = RemotePath::from_parts(&["home".to_string(), "bobby".to_string()]);

        assert!(docs.is_same_or_inside(&root));
        assert!(docs.is_same_or_inside(&home));
        assert!(docs.is_same_or_inside(&docs));
        assert!(!home.is_same_or_inside(&docs));
        assert!(!other.is_same_or_inside(&home));
    }

    // ---- resolve_typed / Q232 ----------------------------------------------

    #[test]
    fn resolve_typed_relative_to_current() {
        let current = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        let got = resolve_typed(&current, "docs");
        assert_eq!(
            got,
            Typed::Path(RemotePath::from_parts(&[
                "home".to_string(),
                "bob".to_string(),
                "docs".to_string(),
            ]))
        );
    }

    #[test]
    fn resolve_typed_absolute() {
        let current = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        let got = resolve_typed(&current, "/etc");
        assert_eq!(
            got,
            Typed::Path(RemotePath::from_parts(&["etc".to_string()]))
        );
    }

    #[test]
    fn resolve_typed_home() {
        let current = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        assert_eq!(resolve_typed(&current, "~"), Typed::Home(Vec::new()));
    }

    #[test]
    fn resolve_typed_home_relative() {
        let current = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        assert_eq!(
            resolve_typed(&current, "~/x"),
            Typed::Home(vec!["x".to_string()])
        );
    }

    #[test]
    fn resolve_typed_dotdot_at_root_stays_at_root() {
        let root = RemotePath::root();
        assert_eq!(resolve_typed(&root, ".."), Typed::Path(RemotePath::root()));
    }

    #[test]
    fn resolve_typed_dotdot_relative_to_current() {
        let current =
            RemotePath::from_parts(&["home".to_string(), "bob".to_string(), "docs".to_string()]);
        assert_eq!(
            resolve_typed(&current, ".."),
            Typed::Path(RemotePath::from_parts(&[
                "home".to_string(),
                "bob".to_string(),
            ]))
        );
    }

    #[test]
    fn resolve_typed_backslash_read_as_slash() {
        let current = RemotePath::root();
        assert_eq!(
            resolve_typed(&current, "a\\b"),
            Typed::Path(RemotePath::from_parts(&["a".to_string(), "b".to_string()]))
        );
        assert_eq!(
            resolve_typed(&current, "\\etc"),
            Typed::Path(RemotePath::from_parts(&["etc".to_string()]))
        );
    }

    #[test]
    fn resolve_typed_is_case_sensitive() {
        let current = RemotePath::from_parts(&["home".to_string(), "bob".to_string()]);
        let got = resolve_typed(&current, "DOCS");
        assert_eq!(
            got,
            Typed::Path(RemotePath::from_parts(&[
                "home".to_string(),
                "bob".to_string(),
                "DOCS".to_string(),
            ]))
        );
        assert_ne!(
            got,
            Typed::Path(RemotePath::from_parts(&[
                "home".to_string(),
                "bob".to_string(),
                "docs".to_string(),
            ]))
        );
    }

    // ---- redact_urls --------------------------------------------------------

    #[test]
    fn redact_urls_removes_the_password() {
        assert_eq!(redact_urls("cd sftp://bob:pw@srv/x"), "cd sftp://bob@srv/x");
    }

    #[test]
    fn redact_urls_handles_two_urls_in_one_line() {
        let text = "copy sftp://bob:pw@srv/a to ftps://alice:secret@ftp.example/b";
        assert_eq!(
            redact_urls(text),
            "copy sftp://bob@srv/a to ftps://alice@ftp.example/b"
        );
    }

    #[test]
    fn redact_urls_leaves_a_url_with_no_password_alone() {
        assert_eq!(redact_urls("cd sftp://bob@srv/x"), "cd sftp://bob@srv/x");
    }

    #[test]
    fn redact_urls_leaves_non_url_text_alone() {
        assert_eq!(redact_urls("cd C:\\x"), "cd C:\\x");
    }

    // ---- Round 5 regressions (T194's review, round 5): the blind
    // region/password fallback this round removed had its own,
    // independently-guessed idea of where a `cd` target's URL/password
    // text ends, which disagreed with `parse_url` in two directions.

    #[test]
    fn redact_urls_does_not_corrupt_a_valid_url_with_no_userinfo() {
        // The round 5 regression: `sftp://srv:2222/mail/bob@corp` is a
        // VALID url with no userinfo at all (`srv` is the host, `2222` the
        // port, `/mail/bob@corp` the path) - the old blind fallback's
        // "first `:`, last `@`" rule fired on the PATH portion (which
        // `parse_url` never treats as userinfo) and mangled this into
        // `sftp://srv@corp`, silently dropping `/mail/bob`. Tier 1's `Ok`
        // path rebuilds from the parsed struct's own fields instead, so it
        // reproduces this exact URL byte-for-byte - there is no userinfo
        // to drop in the first place.
        let url = parse_url("sftp://srv:2222/mail/bob@corp").expect("a valid URL");
        assert_eq!(url.user, None);
        assert_eq!(url.host, "srv");
        assert_eq!(url.port, Some(2222));
        assert_eq!(rebuild_redacted_url(&url), "sftp://srv:2222/mail/bob@corp");

        let history = redact_urls("cd sftp://srv:2222/mail/bob@corp");
        assert_eq!(history, "cd sftp://srv:2222/mail/bob@corp");
        // Specifically: the old mangled form must not appear.
        assert!(!history.contains("srv@corp"));
        assert!(history.contains("/mail/bob@corp"));
    }

    #[test]
    fn redact_urls_blanks_a_password_containing_both_a_space_and_a_slash() {
        // The other round 5 regression: `parse_url` accepts a space inside
        // a password (`redact_urls_redacts_a_password_containing_a_space`
        // above), but the old blind fallback's region stopped at the
        // first whitespace, so a password containing BOTH a space and a
        // `/` (`my pa/ss`) was left completely unredacted: the `/` ended
        // the bounded authority before the fallback's wider,
        // whitespace-bounded scan could even start. Here `parse_url`
        // actually rejects the whole thing (the leftover `/ss@srv` text is
        // misread as a bogus port), so Tier 1's `Err` case blanks the
        // entire target - there is no way for the raw password text to
        // survive into the stored history at all.
        assert!(parse_url("sftp://bob:my pa/ss@srv/x").is_err());
        let history = redact_urls(r#"cd "sftp://bob:my pa/ss@srv/x""#);
        assert!(
            !history.contains("my pa/ss"),
            "history still contains the raw password text: {history:?}"
        );
        assert_eq!(history, "cd <redacted>");
    }

    #[test]
    fn redact_urls_blanks_a_cd_target_with_an_empty_password() {
        // Round 5 restructuring: `sftp://bob:@srv` is still rejected by
        // `parse_url` ("the password is empty"), so under Tier 1 this is
        // the `Err` case - the whole target is blanked, not left alone.
        // (Before round 5, Tier 2's grammar-aware path special-cased an
        // empty password as "nothing to redact"; that special case only
        // still applies outside a recognised `cd` form - see
        // `blind_redact_line_leaves_an_empty_password_alone` below.)
        assert_eq!(redact_urls("cd sftp://bob:@srv"), "cd <redacted>");
    }

    #[test]
    fn blind_redact_line_leaves_an_empty_password_alone() {
        // Tier 2's own case, preserved: there is nothing to hide, and the
        // literal text is part of `parse_url`'s own "the password is
        // empty" rejection message.
        assert_eq!(
            blind_redact_line("copy sftp://bob:@srv/x y"),
            "copy sftp://bob:@srv/x y"
        );
    }

    #[test]
    fn redact_urls_redacts_a_password_containing_a_space() {
        // MAJOR 2(a): `parse_url` accepts a password with a space, so this
        // must be stripped too, not stop at the first space. Round 5: this
        // is a `cd` form whose target parses `Ok`, so it goes through
        // Tier 1's rebuild-from-struct path, which also drops the
        // surrounding quotes (the replacement text is built fresh, never
        // spliced from the original quoted bytes).
        assert_eq!(
            redact_urls(r#"cd "sftp://bob:my pw@srv/x""#),
            "cd sftp://bob@srv/x"
        );
    }

    #[test]
    fn redact_urls_blanks_a_rejected_ftp_cd_target_wholesale() {
        // MAJOR 2(b)'s original point - `looks_like_url` recognises
        // `ftp://` as a URL (even though `parse_url` goes on to reject it)
        // - still holds, but round 5's Tier 1 handles a `cd` form's `Err`
        // case by blanking the whole target, not just the password, since
        // nothing else on a `cd` line needs protecting from
        // over-redaction. `blind_redact_line_redacts_ftp_scheme_too` below
        // keeps the original, narrower-redaction coverage for Tier 2.
        assert_eq!(redact_urls("cd ftp://bob:hunter2@srv"), "cd <redacted>");
    }

    #[test]
    fn blind_redact_line_redacts_ftp_scheme_too() {
        assert_eq!(
            blind_redact_line("copy ftp://bob:hunter2@srv/x y"),
            "copy ftp://bob@srv/x y"
        );
    }

    #[test]
    fn redact_urls_redacts_a_password_when_the_user_contains_at() {
        // BLOCKER (round 2 of T194's review): see
        // `parse_url_rejection_never_leaks_a_password_when_the_user_contains_at`.
        // This used to come back completely unchanged, password and all.
        // Round 5: this `cd` target still parses `Ok` (the user, not the
        // authority grammar, is what contains `@`), so Tier 1's rebuild
        // happens to produce the identical text.
        assert_eq!(
            redact_urls("cd sftp://bob@corp.com:pw@srv/x"),
            "cd sftp://bob@corp.com@srv/x"
        );
    }

    #[test]
    fn redact_urls_redacts_a_password_when_the_user_contains_a_space() {
        // Same BLOCKER as above, with a space in the user instead of `@`.
        // Round 5: Tier 1's rebuild also drops the surrounding quotes (see
        // `redact_urls_redacts_a_password_containing_a_space` above).
        assert_eq!(
            redact_urls(r#"cd "sftp://bob smith:pw@srv/x""#),
            "cd sftp://bob smith@srv/x"
        );
    }

    #[test]
    fn redact_urls_does_not_corrupt_unrelated_quoted_text_after_a_pathless_url() {
        // MINOR 1 (round 2 of T194's review): with no `/` in the URL itself
        // to stop it, the password match used to run on past the URL's own
        // token and eat into a later, separate quoted argument that
        // happens to contain `@` - corrupting that argument even though it
        // held no password of its own.
        assert_eq!(
            redact_urls(r#"copy sftp://bob:pw@srv "me@home.txt""#),
            r#"copy sftp://bob@srv "me@home.txt""#
        );
    }

    #[test]
    fn redact_urls_redacts_a_password_containing_at_and_colon() {
        // Consistent with MAJOR 1's fix to parse_url: the password can
        // itself contain `@`/`:`, and the match must still land on the
        // last `@` (the one before the host), not the first.
        assert_eq!(
            redact_urls("cd sftp://bob:p@ss:w0rd@srv/x"),
            "cd sftp://bob@srv/x"
        );
    }

    // ---- F41.23: no password in Debug output --------------------------------

    #[test]
    fn remote_url_debug_never_contains_the_password() {
        let url = parse_url("sftp://bob:super-secret-pw@srv/x").expect("parses");
        assert_eq!(url.password, Some("super-secret-pw".to_string()));
        let debug = format!("{url:?}");
        assert!(
            !debug.contains("super-secret-pw"),
            "Debug output leaked the password: {debug}"
        );
        // Strict: not just the literal secret value, but the whole
        // password field's content - the only thing allowed through is the
        // fixed "***" placeholder.
        assert!(debug.contains("\"***\""));
    }

    // ---- BLOCKER (round 3 of T194's review): a `"` in the authority -----

    #[test]
    fn parse_url_rejects_a_quote_before_the_path() {
        // Confirmed repro: this used to succeed with password `pa"ss`
        // (`parse_url` stopped only at `/`), while `redact_urls` already
        // stopped at `/` or `"` (round 2's MINOR 1) and so could never see
        // that password to redact it - a real, connectable credential that
        // was invisible to history redaction. Rejecting it outright means
        // no `Ok` password can ever contain a `"`, so `redact_urls` never
        // needs to redact one across a quote.
        let err = parse_url(r#"sftp://bob:pa"ss@srv/x"#).unwrap_err();
        assert!(err.contains("it contains a quote character before the path"));
    }

    #[test]
    fn parse_url_rejects_a_quote_before_the_path_with_a_bad_port_too() {
        // Same repro, with a non-numeric port after the real `@` that
        // `parse_url` never even reaches, since the quote ends the
        // authority first - confirms the rejection happens before any
        // port parsing, regardless of what follows.
        let err = parse_url(r#"sftp://bob:pa"ss@srv:abc/x"#).unwrap_err();
        assert!(err.contains("it contains a quote character before the path"));
    }

    #[test]
    fn parse_url_rejects_a_quote_before_the_path_without_leaking_the_password() {
        // Round 4 of T194's review: F41.1/F41.23's wording (updated by the
        // orchestrator this round) is explicit that this applies to a
        // *typed* password even when the URL around it is rejected as
        // malformed - there is no narrower exception for one that never
        // became a real credential. The rejection reason alone (checked
        // above) was never enough on its own.
        let err = parse_url(r#"sftp://bob:pa"ss@srv/x"#).unwrap_err();
        assert!(
            !err.contains(r#"pa"ss"#),
            "error text leaked the password: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://bob@srv/x\" is not a supported address: it contains a quote character before the path"
        );
    }

    #[test]
    fn a_password_containing_a_quote_never_becomes_a_usable_credential() {
        // The property that actually matters for F41.23: a password
        // containing a `"` can never reach a real, usable `RemoteUrl` (and
        // so never reaches a saved password, a session credential or a
        // live connection) in either function's view - `parse_url` always
        // rejects it, so it never shows up as `Ok(..).password`.
        for text in [r#"sftp://bob:pa"ss@srv/x"#, r#"sftp://bob:pa"ss@srv:abc/x"#] {
            assert!(
                parse_url(text).is_err(),
                "a password containing '\"' must never parse: {text}"
            );
        }
        // What remains is NOT a leftover-text leak the way it used to be:
        // round 4 closed that gap (see
        // `parse_url_rejects_a_quote_before_the_path_without_leaking_the_password`
        // and `parse_url_rejects_slash_in_password_position_without_leaking_it`
        // below) - the previously-accepted exception for a rejected URL's
        // own typed password has been revoked, for this `"` case and for
        // the pre-existing `/` case alike.
    }

    #[test]
    fn parse_url_rejects_slash_in_password_position_without_leaking_it() {
        // Round 4 of T194's review: revokes round 2's MINOR 2 acceptance.
        // This used to echo `pa/ss` verbatim in the rejection message, on
        // the reasoning that it never became a real credential - F41.23's
        // own wording (updated this round) does not allow that exception.
        // The leftover text here is misread as a bogus `host:port` (`bob`
        // port `pa`), which is *why* this rejects with a port error rather
        // than the quote-rejection text above - the password is still
        // removed from the message either way.
        let err = parse_url("sftp://bob:pa/ss@srv/x").unwrap_err();
        assert!(
            !err.contains("pa/ss"),
            "error text leaked the password: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://bob@srv/x\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn redact_urls_blanks_a_slash_terminated_password_fragment_wholesale() {
        // Round 4: this used to be left unredacted (round 2's MINOR 2,
        // documented as an accepted limitation) - that acceptance was
        // revoked, so the command history no longer echoes it. Round 5:
        // `parse_url` still rejects this target (the leftover `/ss@srv`
        // text is misread as a bogus port), so under Tier 1 this is now
        // the `Err` case - the whole target is blanked, not scanned for a
        // narrower password-shaped region within it. The non-`cd` version,
        // `blind_redact_line_redacts_a_slash_terminated_password_fragment`
        // below, keeps the original narrower-redaction coverage.
        assert_eq!(redact_urls("cd sftp://bob:pa/ss@srv/x"), "cd <redacted>");
    }

    #[test]
    fn blind_redact_line_redacts_a_slash_terminated_password_fragment() {
        assert_eq!(
            blind_redact_line("copy sftp://bob:pa/ss@srv/x y"),
            "copy sftp://bob@srv/x y"
        );
    }

    #[test]
    fn redact_urls_blanks_a_quote_terminated_password_fragment_wholesale() {
        // The `"` counterpart of the test above: round 5's Tier 1 blanks
        // the whole malformed `cd` target rather than echoing any part of
        // it.
        assert_eq!(redact_urls(r#"cd sftp://bob:pa"ss@srv/x"#), "cd <redacted>");
    }

    #[test]
    fn blind_redact_line_redacts_a_quote_terminated_password_fragment() {
        assert_eq!(
            blind_redact_line(r#"copy sftp://bob:pa"ss@srv/x y"#),
            "copy sftp://bob@srv/x y"
        );
    }

    #[test]
    fn redact_urls_blanks_a_quote_in_password_cd_target_wholesale() {
        // A trailing, unmatched `"` right after the target - a different
        // shape of quote-in-password than the test above, with the stray
        // quote at the very end rather than needing one of its own earlier
        // in the text. Still a recognised `cd` form whose target
        // `parse_url` rejects, so Tier 1 blanks it wholesale.
        let history = redact_urls(r#"cd sftp://bob:pa"ss@srv/x""#);
        assert!(
            !history.contains(r#"pa"ss"#),
            "history still contains the raw password text: {history:?}"
        );
        assert_eq!(history, "cd <redacted>");
    }

    // ---- MINOR 1 (round 3 of T194's review, optional): nested markers ---

    #[test]
    fn blind_redact_line_redacts_a_nested_scheme_markers_own_authority_too() {
        // A scheme marker that appears INSIDE a previous authority being
        // scanned (here, inside what reads as the first URL's password)
        // used to be skipped past entirely, leaving its own authority -
        // and its own password - copied verbatim into the output. Resuming
        // the scan right after the inner marker instead means its
        // authority gets redacted too. Kept as a non-`cd` (Tier 2) case
        // since round 5 moved `cd`'s own version of this input to the
        // exact Tier 1 path below.
        assert_eq!(
            blind_redact_line("copy ftps://a:b@sftp://c:d@host/x y"),
            "copy ftps://a@sftp://c@host/x y"
        );
    }

    #[test]
    fn redact_urls_blanks_a_cd_target_with_a_nested_scheme_marker_wholesale() {
        // Round 5: this is a `cd` target, so Tier 1 applies - `parse_url`
        // rejects it (the inner `sftp://` marker's own `//` is misread as
        // the start of the path, leaving a bogus empty port), so the whole
        // target is blanked rather than echoing either URL's host.
        assert!(parse_url("ftps://a:b@sftp://c:d@host/x").is_err());
        assert_eq!(
            redact_urls("cd ftps://a:b@sftp://c:d@host/x"),
            "cd <redacted>"
        );
    }

    // ---- MAJOR: parse_url/redact_urls agreement, table-driven -----------

    /// One row of the invariant table below. `raw_password` is a
    /// hand-written (not derived from any parsing logic in this module, so
    /// it cannot drift the same way `parse_url` and `redact_urls`
    /// themselves have, several times over) description of what, if
    /// anything, a human would recognise as "the password" in `input`,
    /// written EXACTLY as it appears in the RAW input text - not
    /// percent-decoded, not re-encoded from `url.password`, and not
    /// otherwise derived from any logic that could itself drift. This is
    /// checked against `redact_urls`' output directly (round 4 of T194's
    /// review: round 3's table compared against the DECODED
    /// `url.password` instead, which can legitimately differ from the raw
    /// text - e.g. once percent-encoding is involved - making that check
    /// vacuously true regardless of whether real redaction happened, M8).
    /// `None` means there is no password-shaped text at all to check.
    ///
    /// Every row's password is a distinct string (`pw1`, `pw2`, ...) so a
    /// `contains` check can never accidentally pass because one row's
    /// expected text matches unrelated content from a different part of
    /// the same, or another, row's input.
    struct Case {
        input: &'static str,
        raw_password: Option<&'static str>,
    }

    const INVARIANT_TABLE: &[Case] = &[
        // A user containing `@` (round 1/2 BLOCKER territory).
        Case {
            input: "sftp://a@b:pw1@srv/x",
            raw_password: Some("pw1"),
        },
        // A user containing a space.
        Case {
            input: "sftp://a b:pw2@srv/x",
            raw_password: Some("pw2"),
        },
        // A user that is just `@` (percent-encoded).
        Case {
            input: "sftp://%40:pw3@srv/x",
            raw_password: Some("pw3"),
        },
        // A user that is `@@` (percent-encoded).
        Case {
            input: "sftp://%40%40:pw4@srv/x",
            raw_password: Some("pw4"),
        },
        // A password containing both `@` and `:` (MAJOR 1 territory).
        Case {
            input: "sftp://bob:p@w5:x5@srv/y",
            raw_password: Some("p@w5:x5"),
        },
        // A password containing `"` (round 3 BLOCKER) - rejected outright;
        // round 4 closes the gap where the leftover text used to be
        // echoed verbatim (see the dedicated `parse_url_rejects_a_quote_
        // before_the_path_without_leaking_the_password` test), so this now
        // has a real, checkable raw password too.
        Case {
            input: r#"sftp://bob:pa"ss6@srv/x"#,
            raw_password: Some(r#"pa"ss6"#),
        },
        // Same, for the pre-existing `/`-in-password case (round 2's
        // MINOR 2, now closed - see `parse_url_rejects_slash_in_password_
        // position_without_leaking_it`).
        Case {
            input: "sftp://bob:pa/ss7@srv/x",
            raw_password: Some("pa/ss7"),
        },
        // `host:port` with NO userinfo at all - must not be misread as a
        // user/password pair.
        Case {
            input: "sftp://host:2222/x",
            raw_password: None,
        },
        // An empty authority.
        Case {
            input: "sftp:///x",
            raw_password: None,
        },
        // Non-ASCII text, nowhere near a password.
        Case {
            input: "日本語",
            raw_password: None,
        },
        // M7 coverage: an upper-case scheme. `parse_url` already matches
        // schemes ignoring ASCII case (`strip_scheme`); without the same
        // `(?i)` on `scheme_marker_pattern`, `redact_urls` would fail to
        // recognise this marker at all and leave the password untouched.
        Case {
            input: "SFTP://bob:pw8@srv/x",
            raw_password: Some("pw8"),
        },
        // M7 coverage, a different scheme and a mixed (not all-upper)
        // case, so this can't pass by coincidence of one particular
        // casing.
        Case {
            input: "Ftps://bob:pw9@h",
            raw_password: Some("pw9"),
        },
        // A pathless URL.
        Case {
            input: "sftp://bob:pw10@srv",
            raw_password: Some("pw10"),
        },
        // An explicit, non-default port.
        Case {
            input: "sftp://bob:pw11@srv:2222/x",
            raw_password: Some("pw11"),
        },
        // An IPv6 host.
        Case {
            input: "sftp://bob:pw12@[::1]/x",
            raw_password: Some("pw12"),
        },
        // A fully double-quoted URL.
        Case {
            input: r#""sftp://bob:pw13@srv/x""#,
            raw_password: Some("pw13"),
        },
        // Padded with surrounding whitespace.
        Case {
            input: "  sftp://bob:pw14@srv  ",
            raw_password: Some("pw14"),
        },
        // M8 coverage: a percent-encoded password. `raw_password` is the
        // RAW (still-encoded) text, deliberately NOT the decoded value
        // (`pAss15`) - a mutation that skips redacting any password
        // containing `%` would leave this exact raw substring sitting in
        // `redact_urls`' output untouched, which this row's check would
        // catch; comparing against the decoded value instead (as round
        // 3's table did) could never catch it, since the decoded text
        // never appears in the raw output either way.
        Case {
            input: "sftp://bob:p%41ss15@srv/x",
            raw_password: Some("p%41ss15"),
        },
    ];

    #[test]
    fn parse_url_and_redact_urls_never_disagree_on_a_password() {
        // Round 5 restructuring: `redact_urls(case.input)` (no `cd` prefix)
        // exercises Tier 2's best-effort `blind_redact_line` path (none of
        // these inputs is a recognised `cd` form on its own), and
        // `redact_urls(&cd)` (prefixed with `cd `) exercises Tier 1's exact
        // path - every row's `input` starts with a scheme word, so
        // `looks_like_url` is true and `cd_target_span`/`redact_cd_target`
        // apply. Tier 1's own guarantee holds unconditionally here by
        // construction (its rebuild never includes `password`, and its
        // `Err` case blanks the whole target), so this loop is really
        // confirming Tier 2 still holds the same guarantee it always did,
        // plus that `parse_url`'s own error text (built from
        // `redact_for_error_message`, which shares `redact_all_markers`'s
        // loop with Tier 2 - see its doc comment) never leaks a password
        // either.
        for case in INVARIANT_TABLE {
            let result = parse_url(case.input);
            let Some(p) = case.raw_password else {
                continue;
            };
            let plain = redact_urls(case.input);
            assert!(
                !plain.contains(p),
                "redact_urls({:?}) = {plain:?} still contains the raw password text {p:?}",
                case.input
            );
            let cd = format!("cd {}", case.input);
            let redacted_cd = redact_urls(&cd);
            assert!(
                !redacted_cd.contains(p),
                "redact_urls({cd:?}) = {redacted_cd:?} still contains the raw password text {p:?}"
            );
            if let Err(e) = &result {
                assert!(
                    !e.contains(p),
                    "parse_url({:?}) rejected with {e:?}, which still contains the raw \
                     password text {p:?}",
                    case.input
                );
            }
        }
    }

    // A few of the MAJOR fix's required inputs are about multi-token
    // command lines rather than a single URL, so they exercise
    // `redact_urls` directly instead of going through the table above
    // (`parse_url` only ever receives isolated URL text, never a whole
    // typed command - see its own doc comment).

    #[test]
    fn redact_urls_on_a_fully_quoted_command_still_redacts_the_password() {
        // Round 5: a `cd` form takes its entire remainder as the one
        // argument (`cmdline::parse`'s own rule - see `redact_urls`'s doc
        // comment), so a line with two separately-quoted tokens like this
        // is not how a real second `cd` argument would ever be typed; this
        // non-`cd` version keeps the original coverage of this case.
        assert_eq!(
            redact_urls(r#"copy "sftp://bob:pw@srv" "me@x""#),
            r#"copy "sftp://bob@srv" "me@x""#
        );
    }

    #[test]
    fn redact_urls_blanks_a_cd_target_with_trailing_text_wholesale() {
        // The `cd` counterpart of the test above: since `cd`'s whole
        // remainder - both quoted tokens together - is the one target,
        // `parse_url` rejects it (a literal `"` appears before where a
        // path would have to start), so Tier 1's `Err` case blanks all of
        // it, including the second, unrelated-looking quoted token - there
        // is nothing else on a `cd` line to protect from over-redaction.
        assert!(parse_url(r#"sftp://bob:pw@srv" "me@x"#).is_err());
        assert_eq!(
            redact_urls(r#"cd "sftp://bob:pw@srv" "me@x""#),
            "cd <redacted>"
        );
    }

    #[test]
    fn redact_urls_on_a_pathless_url_before_an_unrelated_quoted_at_sign_stays_bounded() {
        // Round 2's MINOR 1 case, formalised here alongside the new table
        // (already covered by
        // `redact_urls_does_not_corrupt_unrelated_quoted_text_after_a_pathless_url`
        // above; repeated here so this invariant-focused section is
        // self-contained).
        assert_eq!(
            redact_urls(r#"copy sftp://bob:pw@srv "me@home.txt""#),
            r#"copy sftp://bob@srv "me@home.txt""#
        );
    }

    // ---- Round 6 of T194's review ---------------------------------------

    #[test]
    fn parse_url_rejection_message_never_leaks_a_password_containing_a_space_and_a_slash() {
        // MAJOR 1: `parse_url`'s own rejection message used to be built
        // from `redact_urls(body)`, but `body` (the bare URL text being
        // parsed) is never a `cd` LINE, so that call always fell through
        // to Tier 2's best-effort pass, which stops at the first
        // whitespace - never reaching the real password here, which has
        // both a space and a `/` in it. `redact_for_error_message` gives
        // this call site its own exact guarantee instead.
        let err = parse_url("sftp://bob:my pa/ss@srv/x").unwrap_err();
        assert!(
            !err.contains("my pa/ss"),
            "error text leaked the password: {err}"
        );
        assert!(
            !err.contains("pa/ss"),
            "error text leaked part of the password: {err}"
        );
    }

    #[test]
    fn redact_cd_target_blanks_a_second_embedded_url_in_the_path() {
        // MAJOR 3: `parse_url` accepts a second `scheme://...` occurrence
        // as ordinary path text once it appears after the first URL's own
        // path separator - correct, existing parsing behaviour (the whole
        // thing is just one URL with an unusual-looking path). But Tier
        // 1's Ok-rebuild echoes the parsed path VERBATIM, which would
        // carry that second URL's own un-redacted password straight into
        // the stored history. The whole target is blanked instead, same
        // as a malformed one.
        let history = redact_urls("cd sftp://bob:pw@srv/a sftp://eve:pw2@h");
        assert!(
            !history.contains("pw"),
            "history still contains a password: {history:?}"
        );
        assert!(
            !history.contains("pw2"),
            "history still contains a password: {history:?}"
        );
        assert_eq!(history, "cd <redacted>");
    }

    #[test]
    fn redact_cd_target_blanks_a_repeated_cd_sftp_target() {
        // Same MAJOR 3 fix, with the second marker's own leading text
        // looking like a second whole `cd` command rather than a bare
        // URL - `cd`'s own grammar still takes the entire remainder as
        // one target (`cmdline::parse`'s rule), so this is one target
        // containing two scheme markers either way.
        let history = redact_urls("cd sftp://bob:pw@srv/x cd sftp://bob:pw@srv/x");
        assert!(
            !history.contains("pw"),
            "history still contains a password: {history:?}"
        );
        assert_eq!(history, "cd <redacted>");
    }

    #[test]
    fn redact_urls_requotes_a_rebuilt_target_with_significant_trailing_whitespace() {
        // MINOR 2: `rebuild_redacted_url`'s own text is spliced back in
        // unquoted by default (it drops the original target's own
        // quoting by construction), but a path component's trailing
        // whitespace is significant (`parse_path_part` never trims one) -
        // splicing it back unquoted would let the next `cmdline::parse`
        // call on the stored line trim it away on replay, silently
        // changing the target. Re-quoting keeps it exactly as typed.
        let history = redact_urls("cd \"sftp://srv/x \"");
        assert_eq!(history, "cd \"sftp://srv/x \"");

        // Confirm the quoting actually matters: replaying the quoted
        // form reproduces the original trailing-whitespace path
        // component, where replaying it unquoted would not have.
        let crate::cmdline::CommandLine::Cd(Some(replayed)) = crate::cmdline::parse(&history)
        else {
            panic!("expected a cd form, got: {history:?}");
        };
        let url = parse_url(&replayed).expect("the replayed target parses");
        assert_eq!(
            url.path,
            UrlPath::Absolute(RemotePath::from_parts(&["x ".to_string()]))
        );
    }

    #[test]
    fn redact_urls_does_not_requote_the_placeholder() {
        // The placeholder never has stray whitespace, so a malformed
        // target that happened to be quoted must still come back
        // unquoted - this is already covered by several Tier 1 `Err`
        // tests above (e.g.
        // `redact_urls_blanks_a_password_containing_both_a_space_and_a_slash`);
        // kept here as an explicit regression check right alongside the
        // new quoting logic.
        assert_eq!(
            redact_urls(r#"cd "sftp://bob:my pa/ss@srv/x""#),
            "cd <redacted>"
        );
    }

    #[test]
    fn rebuild_redacted_url_round_trips_through_parse_url() {
        // MAJOR 2 (plus MINOR 1's strengthened coverage): re-parsing
        // `rebuild_redacted_url`'s own output must reproduce the SAME
        // server identity and path as the original - with no password -
        // not just text that merely looks plausible. The first three
        // rows are MAJOR 2's own confirmed repros (a user containing
        // `%2F`, `%3A` and `%22`); the rest are MINOR 1's strengthened
        // rows (an IPv6 host, a home-relative path, and the bare root
        // path), plus a couple of other representative shapes.
        //
        // The IPv6 host needs BOTH a with-port and a without-port row:
        // dropping the re-bracketing is only exposed by the without-port
        // one - with a port present, `split_host_port`'s own non-bracket
        // fallback (`rfind(':')`) happens to still find the right split
        // point anyway, since the appended `:<port>` is always the LAST
        // colon in the text regardless of how many colons the IPv6
        // address itself has, so that mutation would otherwise survive
        // undetected even with the with-port row alone. The
        // `.../x/../~` row is MINOR 1 (round 7): it folds to a literal
        // `Absolute(["~"])`, which used to round-trip through plain `/~`
        // and reparse as the different `HomeRelative([])` instead. The
        // last two rows are MINOR 3 (round 7): `percent_encode_user`'s `%`
        // and control-character escape arms had no test coverage at all -
        // removing either still left all of round 6's tests passing. A
        // user containing an already-once-percent-encoded `%` (`%2541`
        // decodes once to the literal text `%41`, not to `A`) must be
        // re-escaped back to `%2541`, not left as `%41` (which would
        // decode differently - to `A` - on a second pass); a user
        // containing an encoded control character (`%0A`, a newline) must
        // never reach the rebuilt text as a literal control character,
        // since that would itself corrupt the single-line stored history
        // text it is meant for.
        let inputs = [
            "sftp://a%2Fb:pw@srv/x",
            "sftp://a%3Ab:pw@srv/x",
            "sftp://a%22b:pw@srv/x",
            "sftp://bob:pw@[::1]:2222/x",
            "sftp://bob:pw@[::1]/x",
            "sftp://bob:pw@srv/~/x",
            "sftp://bob:pw@srv/",
            "sftp://bob:pw@srv",
            "sftp://bob:pw@srv/x/../~",
            "scp://bob:pw@srv:2200/a/b",
            "ftps://bob:pw@srv:21",
            "sftp://a%2541:pw@srv/x",
            "sftp://a%0A:pw@srv/x",
        ];
        for input in inputs {
            let original = parse_url(input).unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
            let rebuilt = rebuild_redacted_url(&original);
            assert!(
                !rebuilt.contains("pw"),
                "rebuilt text still contains the password: {rebuilt:?}"
            );
            assert!(
                !rebuilt.chars().any(char::is_control),
                "rebuilt text contains a raw control character: {rebuilt:?}"
            );
            let reparsed = parse_url(&rebuilt).unwrap_or_else(|e| {
                panic!("rebuilt text {rebuilt:?} (from {input:?}) must reparse: {e}")
            });
            let mut expected = original.clone();
            expected.password = None;
            assert_eq!(
                reparsed, expected,
                "round trip through rebuild_redacted_url changed the parsed URL: \
                 {input:?} -> {rebuilt:?} -> {reparsed:?}"
            );
        }
    }

    // ---- Round 7 of T194's review ---------------------------------------

    #[test]
    fn parse_url_rejection_message_redacts_a_second_embedded_url_too() {
        // MAJOR (round 7): `redact_for_error_message` used to stop after
        // the first `scheme://` marker, so a second embedded URL's own
        // password survived verbatim in the rejection text, even though
        // Tier 1's history redaction (round 6's MAJOR 3) already blanked
        // the equivalent "second URL in the path" case for `cd`. The
        // first URL's own bad port is what makes `parse_url` reject this
        // at all; neither password may survive in the resulting text.
        let err = parse_url("sftp://u:p@h:bad/sftp://bob:secretpw@srv").unwrap_err();
        assert!(
            !err.contains("secretpw"),
            "error text leaked the second URL's password: {err}"
        );
        // The first URL's own password is a single letter, `p` - checked
        // as `:p@` (its exact `user:password@` shape) rather than a bare
        // `contains("p")`, which would also match ordinary letters
        // elsewhere in the text (e.g. "supported").
        assert!(
            !err.contains(":p@"),
            "error text leaked the first URL's own password: {err}"
        );
        // Round 9 of T194's review broadened the blind pass this relies on
        // to run unconditionally, over the WHOLE unbounded remainder,
        // before any grammar split - closing BLOCKER 2's own leaks over a
        // `/`-terminated tail meant this one marker's own blind pass now
        // also reaches (and so consumes) the second embedded URL in one
        // step, rather than leaving it for the loop's next iteration to
        // redact per-marker. Over-redacting `h:bad` (the first URL's own,
        // non-secret host/port) along the way is accepted collateral, not
        // a new leak - no password survives either way.
        assert_eq!(
            err,
            "\"sftp://u@srv\" is not a supported address: \
             the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn parse_url_rejection_message_redacts_a_second_embedded_url_with_a_space_before_it() {
        // Same MAJOR repro, with the second marker separated from the
        // first URL's path by a space rather than appearing directly in
        // it - still one piece of URL text handed to `parse_url` (e.g. a
        // typed address with trailing garbage), not a multi-argument
        // command line.
        let err = parse_url("sftp://u:p@h:bad/x sftp://bob:secretpw@srv").unwrap_err();
        assert!(
            !err.contains("secretpw"),
            "error text leaked the second URL's password: {err}"
        );
        assert!(
            !err.contains(":p@"),
            "error text leaked the first URL's own password: {err}"
        );
    }

    #[test]
    fn blind_redact_line_redacts_a_second_embedded_url_too() {
        // The same MAJOR repro threaded through Tier 2's `blind_redact_line`
        // path independently (via `redact_urls` on a non-`cd` line, so
        // `cd_target_span` does not apply and the text falls through to
        // Tier 2) - confirms the shared `redact_all_markers` loop closes
        // this gap for both of its callers, not just
        // `redact_for_error_message`.
        let line = redact_urls("echo sftp://u:p@h:bad/sftp://bob:secretpw@srv");
        assert!(
            !line.contains("secretpw"),
            "history still leaked the second URL's password: {line:?}"
        );
        assert!(
            !line.contains(":p@"),
            "history still leaked the first URL's own password: {line:?}"
        );
    }

    #[test]
    fn redact_cd_target_still_blanks_wholesale_for_the_same_repro() {
        // Tier 1's own `cd` path for the identical text: `redact_cd_target`
        // keeps its separate "blank the whole target" policy (a deliberate
        // choice reaffirmed in round 7, not an oversight - see its own doc
        // comment), so this is blanked wholesale rather than redacted
        // per-marker, but it must still never leak either password.
        let history = redact_urls("cd sftp://u:p@h:bad/sftp://bob:secretpw@srv");
        assert!(
            !history.contains("secretpw"),
            "history still leaked the second URL's password: {history:?}"
        );
        assert!(
            !history.contains(":p@"),
            "history still leaked the first URL's own password: {history:?}"
        );
        assert_eq!(history, "cd <redacted>");
    }

    // ---- Round 8 of T194's review ---------------------------------------

    #[test]
    fn redact_all_markers_skip_guard_prevents_a_panic_on_overlapping_markers() {
        // MINOR 1 (round 8): regression test for the "skip already-consumed
        // markers" guard in `redact_all_markers` (`if m.end() <= pos`). With
        // that guard disabled, this exact input makes a later marker's
        // `m.end()` fall BEHIND `pos` (a previous iteration already
        // consumed past it via its bounded authority), so
        // `&text[pos..m.end()]` panics with a "slice index starts at ...
        // but ends at ..." message instead of returning an `Err`. The
        // second URL's password (`q`) must never appear in the result
        // either way.
        let err = parse_url("sftp://a:sftp://b:q@h").unwrap_err();
        assert!(
            !err.contains('q'),
            "error text leaked the second URL's password: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://a@h\" is not a supported address: the port must be a number from 1 to 65535"
        );
    }

    #[test]
    fn redact_for_error_message_skip_guard_prevents_a_panic_too() {
        // Same guard, exercised through `redact_for_error_message` directly
        // on a line (not just the one URL text `parse_url` itself sees),
        // confirming the fix holds for both of `redact_all_markers`'s
        // callers, not just the one `parse_url` happens to use.
        let line = redact_for_error_message("sftp://h/sftp://u:p@h2");
        assert!(
            !line.contains(":p@"),
            "result leaked the second URL's password: {line:?}"
        );
    }

    // ---- T194 final acceptance testing: a quote-terminated authority's
    // spurious internal `@` ------------------------------------------------

    #[test]
    fn parse_url_error_does_not_leak_password_text_past_an_internal_at_before_a_quote() {
        // Pins the same bug class as `tests/remote_url.rs`'s
        // `parse_url_error_redacts_password_text_past_an_internal_at_before_a_quote`,
        // at the unit level and with fresh literals: a typed password
        // containing BOTH a literal `@` and a literal `"` makes
        // `split_rest`'s bounded authority end at the `"` that sits INSIDE
        // the password, so `split_authority`'s `rfind('@')` on that bounded
        // slice lands on the password's own internal `@` instead of a real
        // user/host separator. `parse_url` itself never reaches
        // `split_authority` at all for this tail - it rejects outright on
        // the bare `"` rule before ever computing a host - so whatever
        // `split_authority` would call "host" here is a value `parse_url`
        // never actually produces, and must never be echoed as if it were
        // real, unredacted host text (see `redact_all_markers`'s own doc
        // comment on `whole_text_is_one_url`, which this exercises).
        let line = r#"sftp://opZ:FirstHalfZ@SecondHalfZ"ThirdHalfZ@zzz.example/path"#;
        let err = parse_url(line).expect_err("a literal '\"' before the path must be rejected");
        assert!(
            !err.contains("FirstHalfZ"),
            "leaked the password's first half: {err}"
        );
        assert!(
            !err.contains("SecondHalfZ"),
            "leaked the password's second half - the bug this pins: {err}"
        );
        assert!(
            !err.contains("ThirdHalfZ"),
            "leaked the typed password's text past the quote too - round 9's own gap: {err}"
        );
        assert_eq!(
            err,
            "\"sftp://opZ@zzz.example/path\" is not a supported address: it \
             contains a quote character before the path"
        );
    }

    #[test]
    fn parse_url_accepts_a_password_containing_at_and_slash_as_a_real_host_split() {
        // The `/`-tail counterpart of the test above - a tail starting
        // with `/` is a legitimate end of the authority (unlike `"`, which
        // `parse_url` only ever treats as an outright rejection), so
        // `parse_url` itself goes on to call `split_authority` on the
        // bounded authority and parses this successfully: `SecondHalfZ`
        // is a genuine, real `host` field, not lost password text.
        //
        // `redact_for_error_message`'s OWN output is a different story as
        // of round 9 of T194's review: BLOCKER 2 of that round found a
        // `/`-terminated bounded authority can, for OTHER inputs, misread
        // real password text as host/port/path on a REJECTED url (see
        // `redact_all_markers`'s own doc comment) - closing that required
        // trying a blind, unbounded redaction first, over the whole
        // remainder, before trusting any grammar split, for every input
        // this function sees, not just the ones that actually go on to be
        // rejected. For THIS particular, successfully-parsing input, that
        // blind pass's own "last `@` in the whole remainder" rule lands
        // past `SecondHalfZ` (inside the literal path's own `@`), so it
        // swallows the real host as collateral - harmless (nothing
        // sensitive leaks; the real `url.host` above is unaffected, since
        // `redact_for_error_message`'s output is only ever actually shown
        // for a REJECTED url, never this accepted one), but it does mean
        // this function no longer guarantees a real host survives it,
        // unlike before round 9. Only the password-secrecy guarantee -
        // never the host-visibility one - is load-bearing here now.
        let line = "sftp://opZ:FirstHalfZ@SecondHalfZ/tail@zzz.example/path";
        let url = parse_url(line).expect("a '/' tail is a valid authority boundary");
        assert_eq!(url.user, Some("opZ".to_string()));
        assert_eq!(url.password, Some("FirstHalfZ".to_string()));
        assert_eq!(url.host, "SecondHalfZ");

        let redacted = redact_for_error_message(line);
        assert!(
            !redacted.contains("FirstHalfZ"),
            "the real password must still be redacted: {redacted}"
        );
        assert_eq!(redacted, "sftp://opZ@zzz.example/path");
    }

    // ---- T195: to_entries ------------------------------------------------

    fn flat_meta(kind: RemoteKind, size: u64) -> RemoteMeta {
        RemoteMeta {
            kind,
            size,
            modified: None,
            is_link: false,
        }
    }

    #[test]
    fn to_entries_drops_dot_and_dot_dot_adds_parent_row_and_never_marks_hidden() {
        let listing = vec![
            RemoteEntry {
                name: ".".to_string(),
                meta: flat_meta(RemoteKind::Dir, 0),
            },
            RemoteEntry {
                name: "..".to_string(),
                meta: flat_meta(RemoteKind::Dir, 0),
            },
            RemoteEntry {
                name: "docs".to_string(),
                meta: flat_meta(RemoteKind::Dir, 4096),
            },
            RemoteEntry {
                name: "notes.txt".to_string(),
                meta: flat_meta(RemoteKind::File, 12),
            },
        ];

        let entries = to_entries(listing, true);
        assert_eq!(entries.len(), 3, "the server's own '.'/'..' are dropped");
        assert_eq!(entries[0].kind, EntryKind::Parent);
        assert_eq!(entries[0].name, "..");
        assert_eq!(entries[1].name, "docs");
        assert_eq!(entries[1].kind, EntryKind::Dir);
        assert_eq!(entries[1].size, 0, "a Dir's size is always 0");
        assert_eq!(entries[2].name, "notes.txt");
        assert_eq!(entries[2].size, 12);
        assert!(entries.iter().all(|e| !e.hidden), "Q231: never hidden");
    }

    #[test]
    fn to_entries_with_no_parent_and_an_empty_listing_is_empty() {
        assert!(to_entries(Vec::new(), false).is_empty());
    }

    // ---- T195: RemoteError::reason ---------------------------------------

    #[test]
    fn remote_error_reason_matches_the_designs_exact_fixed_wordings() {
        assert_eq!(
            RemoteError::NeedsSignIn.reason(),
            "the server needs you to sign in again; open it in a panel first"
        );
        assert_eq!(
            RemoteError::Unsupported("RNFR".to_string()).reason(),
            "the server does not support this (RNFR)"
        );
        assert_eq!(
            RemoteError::PermissionDenied("Access is denied.".to_string()).reason(),
            "Access is denied."
        );
    }

    // ---- T195: message helpers' exact texts -------------------------------

    fn srv(host: &str) -> ServerKey {
        ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: host.to_string(),
            host_shown: host.to_string(),
            port: 22,
        }
    }

    #[test]
    fn connect_error_message_f41_8_exact_texts() {
        let server = srv("srv");
        assert_eq!(
            connect_error_message(
                &ConnectError::Unreachable("The network path was not found.".to_string()),
                &server
            ),
            "Cannot reach the server \"srv\": The network path was not found."
        );
        assert_eq!(
            connect_error_message(&ConnectError::Unreachable(String::new()), &server),
            "Cannot reach the server \"srv\""
        );
        assert_eq!(
            connect_error_message(&ConnectError::Timeout, &server),
            "The server \"srv\" did not respond within 20 seconds."
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::Handshake("protocol error".to_string()),
                &server
            ),
            "Cannot connect securely to \"srv\": protocol error"
        );
        assert_eq!(
            connect_error_message(&ConnectError::Handshake(String::new()), &server),
            "Cannot connect securely to \"srv\"",
            "no dangling ': ' when the reason is empty"
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::NoPasswordMethods(vec!["publickey".to_string()]),
                &server
            ),
            "The server \"srv\" does not accept password sign-in (it allows: publickey). \
Signing in with a key is not supported yet."
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::NoSftp("subsystem request failed".to_string()),
                &server
            ),
            "The server \"srv\" does not offer SFTP: subsystem request failed. \
Try scp:// instead."
        );
        assert_eq!(
            connect_error_message(&ConnectError::NoSftp(String::new()), &server),
            "The server \"srv\" does not offer SFTP. Try scp:// instead.",
            "no dangling ': ' when the reason is empty"
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::ShellMissing("no POSIX shell".to_string()),
                &server
            ),
            "The server \"srv\" could not run the commands scp:// needs (a POSIX shell with \
ls, rm, mv, mkdir and scp): no POSIX shell. Try sftp:// instead."
        );
        assert_eq!(
            connect_error_message(&ConnectError::ShellMissing(String::new()), &server),
            "The server \"srv\" could not run the commands scp:// needs (a POSIX shell with \
ls, rm, mv, mkdir and scp). Try sftp:// instead.",
            "no dangling ': ' when the reason is empty"
        );
        assert_eq!(
            connect_error_message(&ConnectError::TlsRefused, &server),
            "The server \"srv\" does not support FTPS (it refused AUTH TLS). \
Plain FTP is not supported."
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::Certificate("self-signed".to_string()),
                &server
            ),
            "The server \"srv\" presented a certificate that cannot be trusted: self-signed. \
The connection was not made."
        );
        assert_eq!(
            connect_error_message(&ConnectError::Certificate(String::new()), &server),
            "The server \"srv\" presented a certificate that cannot be trusted. \
The connection was not made.",
            "no dangling ': ' when the reason is empty"
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::Other(NO_REMOTE_CONNECTOR_TEXT.to_string()),
                &server
            ),
            "Cannot reach the server \"srv\": \
Remote servers are disabled in this build (no remote connector configured)."
        );
    }

    #[test]
    fn connect_error_message_host_key_credentials_and_auth_exact_texts() {
        let server = srv("srv");
        let info = HostKeyInfo {
            key_type: "ED25519".to_string(),
            key_base64: "AAAA".to_string(),
            fingerprint: "SHA256:AAAA1111".to_string(),
        };
        assert_eq!(
            connect_error_message(
                &ConnectError::HostKeyUnknown(Box::new(info.clone())),
                &server
            ),
            "The host key of \"srv\" must be confirmed before connecting."
        );
        assert_eq!(
            connect_error_message(
                &ConnectError::HostKeyChanged {
                    trusted: Box::new(info.clone()),
                    offered: Box::new(info.clone()),
                },
                &server
            ),
            "The host key of \"srv\" has changed and must be confirmed before connecting."
        );
        // F41.5's exact dialog text: the scheme-and-host address, not the
        // bare host name every other arm above uses.
        assert_eq!(
            connect_error_message(&ConnectError::NeedsCredentials, &server),
            "The server \"sftp://srv\" needs a user name and password."
        );
        // F41.5's exact `error_text` line: no "for \"<server>\"" suffix.
        assert_eq!(
            connect_error_message(&ConnectError::AuthFailed, &server),
            "The user name or password was not accepted."
        );
    }

    #[test]
    fn folder_error_message_f41_8_exact_texts() {
        assert_eq!(
            folder_error_message(&RemoteError::NotFound, "sftp://bob@srv/home/bob/nope"),
            "The directory \"sftp://bob@srv/home/bob/nope\" does not exist."
        );
        assert_eq!(
            folder_error_message(&RemoteError::NotDir, "sftp://bob@srv/home/bob/notes.txt"),
            "\"sftp://bob@srv/home/bob/notes.txt\" is not a directory."
        );
        assert_eq!(
            folder_error_message(
                &RemoteError::PermissionDenied("Access is denied.".to_string()),
                "sftp://bob@srv/etc/secret"
            ),
            "Cannot open \"sftp://bob@srv/etc/secret\": Access is denied."
        );
    }

    #[test]
    fn remote_archive_message_f41_13_exact_text() {
        assert_eq!(
            remote_archive_message("pack.zip"),
            "\"pack.zip\" is on a remote server. Copy it to a local folder first (F5) to open it."
        );
    }

    #[test]
    fn not_open_message_f41_9_exact_text() {
        assert_eq!(
            not_open_message(&srv("srv")),
            "The server \"sftp://bob@srv\" is not open. Open it in a panel first."
        );
    }

    #[test]
    fn compare_remote_error_f41_15_exact_text() {
        assert_eq!(
            COMPARE_REMOTE_ERROR,
            "Files on a remote server cannot be compared. Copy them to a local folder first (F5)."
        );
    }

    // ---- T195: Sessions ----------------------------------------------------

    struct DummyFs;

    impl RemoteFs for DummyFs {
        fn home(&self) -> Result<RemotePath, RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn stat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn lstat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn list(&self, _dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn open_read(&self, _p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn create(
            &self,
            _p: &RemotePath,
            _size: u64,
            _modified: Option<SystemTime>,
        ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn mkdir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn remove_file(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn remove_dir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn rename(&self, _from: &RemotePath, _to: &RemotePath) -> Result<(), RemoteError> {
            unimplemented!("not exercised by the Sessions tests")
        }
        fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
            Ok(self)
        }
        fn close(&self) {}
    }

    #[test]
    fn sessions_insert_get_is_open_and_drop_session() {
        let sessions = Sessions::new();
        let key = srv("srv");
        assert!(sessions.get(&key).is_none());
        assert!(!sessions.is_open(&key));

        sessions.insert(key.clone(), Arc::new(DummyFs));
        assert!(sessions.is_open(&key));
        assert!(sessions.get(&key).is_some());

        sessions.drop_session(&key);
        assert!(!sessions.is_open(&key));
        assert!(sessions.get(&key).is_none());
    }

    #[test]
    fn sessions_insert_replaces_the_entry_for_the_same_key() {
        let sessions = Sessions::new();
        let key = srv("srv");
        let first = Arc::new(DummyFs);
        let second = Arc::new(DummyFs);
        sessions.insert(key.clone(), first.clone());
        sessions.insert(key.clone(), second.clone());

        let closed = sessions.close_all();
        assert_eq!(closed.len(), 1, "the second insert replaced the first");
    }

    #[test]
    fn sessions_close_all_takes_every_open_session_and_empties_the_map() {
        let sessions = Sessions::new();
        sessions.insert(srv("a"), Arc::new(DummyFs));
        sessions.insert(srv("b"), Arc::new(DummyFs));

        let closed = sessions.close_all();
        assert_eq!(closed.len(), 2);
        assert!(!sessions.is_open(&srv("a")));
        assert!(!sessions.is_open(&srv("b")));
        assert!(sessions.close_all().is_empty(), "already drained");
    }

    // ---- T195: RemoteFs::remove_tree's default, in isolation --------------
    //
    // `remote::localdir`'s own test proves this against a real, OS-backed
    // symlink - but creating one needs a privilege not every account/CI
    // environment has, so that test skips itself (with a note) when it
    // can't. This one exercises the exact same default method
    // deterministically, with no OS or privilege dependency at all, so the
    // "never follow a link" guarantee always has at least one test that
    // actually ran.

    /// A tiny in-memory tree: `Dir` holds its children's names, `Link`
    /// marks a name as a link without saying anything about what it
    /// "points to" (nothing here represents that at all) - if
    /// `remove_tree`'s default ever tried to recurse into one, `list`
    /// would be asked for a path this map has no entry for, and `list`
    /// below turns that into `RemoteError::NotDir` (never a panic), which
    /// would fail the test loudly rather than silently doing the wrong
    /// thing.
    #[derive(Clone)]
    enum Node {
        Dir(Vec<String>),
        File,
        Link(RemoteKind),
    }

    struct TreeFs {
        nodes: Mutex<HashMap<String, Node>>,
        removed: Mutex<Vec<String>>,
    }

    impl TreeFs {
        fn new(nodes: HashMap<String, Node>) -> Self {
            TreeFs {
                nodes: Mutex::new(nodes),
                removed: Mutex::new(Vec::new()),
            }
        }

        fn meta_of(node: &Node) -> RemoteMeta {
            match node {
                Node::Dir(_) => flat_meta(RemoteKind::Dir, 0),
                Node::File => flat_meta(RemoteKind::File, 0),
                Node::Link(kind) => RemoteMeta {
                    kind: *kind,
                    size: 0,
                    modified: None,
                    is_link: true,
                },
            }
        }
    }

    impl RemoteFs for TreeFs {
        fn home(&self) -> Result<RemotePath, RemoteError> {
            unimplemented!("not exercised by this test")
        }
        fn stat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            unimplemented!("not exercised by this test")
        }
        fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            Ok(lock(&self.nodes).get(p.as_str()).map(Self::meta_of))
        }
        fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
            let nodes = lock(&self.nodes);
            let Some(Node::Dir(children)) = nodes.get(dir.as_str()) else {
                return Err(RemoteError::NotDir);
            };
            let entries = children
                .iter()
                .map(|name| {
                    // A real server's listing can itself include these two
                    // (F41.6 says implementations must drop them - this
                    // fake deliberately does NOT, to prove `remove_tree`'s
                    // own defensive skip works). Reported as a plain `Dir`
                    // with no backing node of their own: their exact meta
                    // never matters, since `remove_tree` must skip them by
                    // NAME before ever looking at it or recursing.
                    let meta = if name == "." || name == ".." {
                        Self::meta_of(&Node::Dir(Vec::new()))
                    } else {
                        let child_path = dir.child(name);
                        let node = nodes
                            .get(child_path.as_str())
                            .expect("every listed child has its own node");
                        Self::meta_of(node)
                    };
                    RemoteEntry {
                        name: name.clone(),
                        meta,
                    }
                })
                .collect();
            Ok(RemoteListing {
                entries,
                skipped: 0,
                skipped_kind: SkipKind::None,
            })
        }
        fn open_read(&self, _p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
            unimplemented!("not exercised by this test")
        }
        fn create(
            &self,
            _p: &RemotePath,
            _size: u64,
            _modified: Option<SystemTime>,
        ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
            unimplemented!("not exercised by this test")
        }
        fn mkdir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unimplemented!("not exercised by this test")
        }
        fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
            lock(&self.nodes).remove(p.as_str());
            lock(&self.removed).push(p.as_str().to_string());
            Ok(())
        }
        fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
            lock(&self.nodes).remove(p.as_str());
            lock(&self.removed).push(p.as_str().to_string());
            Ok(())
        }
        fn rename(&self, _from: &RemotePath, _to: &RemotePath) -> Result<(), RemoteError> {
            unimplemented!("not exercised by this test")
        }
        fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
            Ok(self)
        }
        fn close(&self) {}
    }

    #[test]
    fn remove_tree_default_never_recurses_into_a_link_whatever_its_apparent_kind() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "/folder".to_string(),
            Node::Dir(vec!["link".to_string(), "file.txt".to_string()]),
        );
        // Looks like a directory per F41.6's listing rule, but must still
        // never be recursed into.
        nodes.insert("/folder/link".to_string(), Node::Link(RemoteKind::Dir));
        nodes.insert("/folder/file.txt".to_string(), Node::File);
        let fs = TreeFs::new(nodes);

        fs.remove_tree(&RemotePath::root().child("folder"))
            .expect("remove_tree");

        assert_eq!(
            lock(&fs.removed).clone(),
            vec![
                "/folder/link".to_string(),
                "/folder/file.txt".to_string(),
                "/folder".to_string(),
            ]
        );
    }

    #[test]
    fn remove_tree_default_skips_dot_and_dot_dot_rows_from_list() {
        let mut nodes = HashMap::new();
        // A typical SFTP READDIR/FTPS `LIST -a` sends these two rows too
        // (F41.6 says implementations must drop them, but this proves the
        // default `remove_tree` does not simply trust that).
        nodes.insert(
            "/folder".to_string(),
            Node::Dir(vec![
                ".".to_string(),
                "..".to_string(),
                "file.txt".to_string(),
            ]),
        );
        nodes.insert("/folder/file.txt".to_string(), Node::File);
        // Deliberately no "/folder/." or "/folder/.." node, and no "/" (the
        // real parent `..` would resolve to) node either - if `remove_tree`
        // ever tried to recurse into either, `list`/`lstat` would be asked
        // for a path this map has no entry for at all, which fails loudly
        // (`NotDir`/`None`) rather than silently reaching outside `/folder`.
        let fs = TreeFs::new(nodes);

        fs.remove_tree(&RemotePath::root().child("folder"))
            .expect("remove_tree");

        assert_eq!(
            lock(&fs.removed).clone(),
            vec!["/folder/file.txt".to_string(), "/folder".to_string()],
            "only the folder's own real contents (and the folder itself) were removed"
        );
    }

    #[test]
    fn remove_tree_on_a_missing_path_is_a_no_op() {
        let fs = TreeFs::new(HashMap::new());
        fs.remove_tree(&RemotePath::root().child("gone"))
            .expect("remove_tree on a missing path does nothing");
        assert!(lock(&fs.removed).is_empty());
    }

    #[test]
    fn remove_tree_on_a_link_itself_removes_the_link_not_its_apparent_contents() {
        let mut nodes = HashMap::new();
        nodes.insert("/link".to_string(), Node::Link(RemoteKind::Dir));
        let fs = TreeFs::new(nodes);

        fs.remove_tree(&RemotePath::root().child("link"))
            .expect("remove_tree");

        assert_eq!(lock(&fs.removed).clone(), vec!["/link".to_string()]);
    }

    // ---- RemoteConnector::connect_logged's default body (F51, T266) ------

    #[test]
    fn connect_logged_default_body_with_an_already_cancelled_reporter_never_calls_connect() {
        use crate::connecting::{ConnectReporter, CANCELLED_TEXT};
        use std::sync::atomic::AtomicBool;

        let connector = NoRemoteConnector;
        let cancel = Arc::new(AtomicBool::new(true));
        let (tx, _rx) = std::sync::mpsc::channel();
        let reporter = ConnectReporter::new(1, crate::app::Side::Left, cancel, tx, Arc::new(|| {}));

        let server = ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "srv".to_string(),
            host_shown: "srv".to_string(),
            port: 22,
        };
        let err = match connector.connect_logged(
            &server,
            &AuthInput::None,
            &KnownHosts::default(),
            &reporter,
        ) {
            Ok(_) => panic!("expected an Err"),
            Err(e) => e,
        };

        match err {
            ConnectError::Other(text) => {
                assert_eq!(text, CANCELLED_TEXT);
                assert!(
                    !text.contains("disabled in this build"),
                    "connect_logged must not have forwarded to connect() at all: {text}"
                );
            }
            other => panic!("expected ConnectError::Other(CANCELLED_TEXT), got {other:?}"),
        }
    }
}
