//! F41.4/F41.18's trusted host-key store (task T196, Q223): [`KnownHosts`]
//! and the [`Trust`] outcome its `check` reports.
//!
//! The on-disk format is OpenSSH's own `known_hosts` line format - `[host]:port
//! key-type base64-key`, or `host key-type base64-key` for port 22 - "written
//! by us and read leniently" (F41.18): [`KnownHosts::parse`] never fails on a
//! line it cannot use. A comment, a blank line, a hashed hostname (`|1|...`)
//! and any `@`-marker line (`@cert-authority`/`@revoked`) are not turned into
//! an entry this app can match against, but each is kept verbatim so that
//! [`KnownHosts::serialise`] writes it back out unchanged - a user who seeds
//! or hand-edits the file (Q223) never has those lines silently dropped.
//! `~/.ssh/known_hosts` itself is never read or written (Q223): this is our
//! own file, at `<app folder>\known_hosts` (T206 installs it there), never
//! the settings folder.
//!
//! This app only ever stores one key per host+port (never several key types
//! for the same server, unlike a hand-written OpenSSH file might): `trust`
//! replaces whatever was there for that host and port. `check` therefore
//! answers [`Trust::Known`]/[`Trust::Unknown`]/[`Trust::Changed`] by looking
//! up the host (compared case-insensitively, F41.4) and port alone, then
//! comparing the key type and key material against every entry stored for
//! that host and port (a hand-edited file may still hold more than one).
//!
//! The file is never written to directly: every save goes to a `.tmp` file
//! next to it first, flushed and `fsync`-ed, then renamed into place (F6.5's
//! technique, reused here rather than shared with `settings.rs`'s private
//! copy of it, so this module stays free of a cross-module dependency for a
//! few lines of file I/O). `KnownHosts::trust` updates its in-memory entries
//! first and only then tries to save, so a save failure (F41.18's "It is
//! trusted for this session only") never rolls the trust back - the caller
//! still gets `Err` to show its own message, but the connection this trust
//! was for still proceeds. With `path: None` (no app folder, F6.9, any
//! test's `AppState`, or [`KnownHosts::load`] having failed to read an
//! existing file - see its own doc comment), nothing is ever saved: trust
//! lives only for the session, and the file already on disk (whatever it
//! holds) is never overwritten with a near-empty store.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine;
use sha2::{Digest, Sha256};

use super::HostKeyInfo;

/// What [`KnownHosts::check`] found for one offered host key (F41.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// A matching host+port entry exists with the same key type and key
    /// material: the connection continues with no dialog.
    Known,
    /// No entry exists for this host and port: the "Unknown server" dialog
    /// (F41.4).
    Unknown,
    /// An entry exists for this host and port, but with different key
    /// material (or a different key type): the "Warning: server key
    /// changed" dialog (F41.4). `trusted` is the key currently on file, with
    /// its fingerprint computed fresh (the file itself never stores one).
    Changed { trusted: HostKeyInfo },
}

/// One real, matchable entry: a host (already lowercased, F41.4's
/// case-insensitive compare) and port, with the key type and base64 key
/// exactly as read (or as given to [`KnownHosts::trust`]).
///
/// `original` is the exact source line this was parsed from (its original
/// host spelling/case and any trailing OpenSSH comment field included) -
/// [`KnownHosts::serialise`] reproduces it byte for byte for as long as
/// [`KnownHosts::trust`] has not replaced this entry, so seeding or
/// hand-editing the file (Q223) never silently loses a comment or
/// renormalises a line nothing actually changed. `None` for an entry
/// `trust` itself just created (or replaced), which has no original source
/// line to preserve and is written in this module's own canonical form
/// instead (lowercased host, no comment field).
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostEntry {
    host: String,
    port: u16,
    key_type: String,
    key_base64: String,
    original: Option<String>,
}

impl HostEntry {
    /// The line [`KnownHosts::serialise`] writes for this entry: `original`
    /// verbatim when there is one, otherwise the canonical bracketed
    /// `[host]:port` form for a non-default port, or plain `host` for port
    /// 22 (F41.18).
    fn to_line(&self) -> String {
        if let Some(original) = &self.original {
            return original.clone();
        }
        if self.port == 22 {
            format!("{} {} {}", self.host, self.key_type, self.key_base64)
        } else {
            format!(
                "[{}]:{} {} {}",
                self.host, self.port, self.key_type, self.key_base64
            )
        }
    }

    /// This entry's [`HostKeyInfo`], with its fingerprint computed fresh
    /// from the key material (never stored: see this module's own doc
    /// comment).
    fn to_host_key_info(&self) -> HostKeyInfo {
        HostKeyInfo {
            key_type: self.key_type.clone(),
            key_base64: self.key_base64.clone(),
            fingerprint: fingerprint_of(&self.key_base64),
        }
    }
}

/// One line of a parsed file: a real, matchable [`HostEntry`], or any other
/// line kept only so [`KnownHosts::serialise`] can reproduce it verbatim -
/// a comment, a blank line, a hashed hostname, an `@`-marker line, or a line
/// this lenient parser otherwise could not read as an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Entry(HostEntry),
    Raw(String),
}

impl Line {
    fn to_line(&self) -> String {
        match self {
            Line::Entry(entry) => entry.to_line(),
            Line::Raw(text) => text.clone(),
        }
    }
}

/// The trusted host-key store (F41.4, F41.18, Q223): `entries` holds every
/// line of the file, in order, as [`Line`] (so a comment or other kept-but-
/// unparsed line round-trips in its original position); `path` is where it
/// is saved, or `None` for an in-memory-only store (no app folder, or any
/// test's `AppState`).
#[derive(Debug, Clone, Default)]
pub struct KnownHosts {
    entries: Vec<Line>,
    path: Option<PathBuf>,
}

impl KnownHosts {
    /// Loads the store from `path` (F41.18/F6.6-style): with `path: None`,
    /// an empty in-memory-only store and no error. With a path, a missing
    /// file is also silently an empty store (first run: nothing has been
    /// trusted yet), but still with `path: Some(..)` - the file is created
    /// on the first [`KnownHosts::trust`].
    ///
    /// Any OTHER read failure (permission denied, a sharing violation, a
    /// file that isn't valid UTF-8 at all - e.g. the UTF-16LE that
    /// PowerShell 5's `> known_hosts` redirection writes, ...) also gives an
    /// empty store, plus the error's text for the caller to embed in its own
    /// message (T206's startup dialog), but with `path: None`: the file on
    /// disk could not be read, so its real contents are unknown, and this
    /// deliberately never lets a later [`KnownHosts::trust`] in the same run
    /// save an empty-ish store over whatever that file actually holds - the
    /// store behaves exactly as if there were no app folder at all (trust
    /// "for this session only", F41.18), rather than destroying a file that
    /// was never actually confirmed to be empty.
    pub fn load(path: Option<PathBuf>) -> (Self, Option<String>) {
        let Some(path) = path else {
            return (KnownHosts::default(), None);
        };
        match fs::read_to_string(&path) {
            Ok(text) => {
                let mut known = Self::parse(&text);
                known.path = Some(path);
                (known, None)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (
                KnownHosts {
                    entries: Vec::new(),
                    path: Some(path),
                },
                None,
            ),
            Err(e) => (KnownHosts::default(), Some(e.to_string())),
        }
    }

    /// Parses `text` into a store (pure, no path: this app's `load` is the
    /// only thing that ever sets one). Leniently: a comment (`#`), a blank
    /// line, a hashed hostname (`|1|...`), an `@`-marker line
    /// (`@cert-authority`/`@revoked`/...) and any line this cannot read as
    /// `[host]:port key-type base64-key`/`host key-type base64-key` are all
    /// kept verbatim rather than dropped or rejected (Q223). A leading UTF-8
    /// BOM (`\u{feff}`, as e.g. PowerShell's `Out-File -Encoding utf8`
    /// writes) is stripped first, so it never becomes part of the first
    /// line's host field - otherwise every lookup for that host would
    /// silently fail to match, since nothing else in the app ever types a
    /// BOM into a host name.
    pub fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let entries = text.lines().map(parse_line).collect();
        KnownHosts {
            entries,
            path: None,
        }
    }

    /// The exact text [`KnownHosts::load`]/a save would read back: every
    /// real entry exactly as it was originally read (or in canonical form,
    /// for one [`KnownHosts::trust`] just created or replaced), every other
    /// kept line exactly as read, each followed by `\n`.
    pub fn serialise(&self) -> String {
        let mut out = String::new();
        for line in &self.entries {
            out.push_str(&line.to_line());
            out.push('\n');
        }
        out
    }

    /// Checks an offered key against whatever is on file for `host`
    /// (compared ignoring case, F41.4) and `port`. [`Trust::Unknown`] when
    /// there is no entry for that host and port at all; [`Trust::Known`]
    /// when ANY entry for that host and port has this exact key type and
    /// key material - this app only ever writes one entry per host+port
    /// itself (see [`KnownHosts::trust`]), but a hand-seeded file (Q223,
    /// e.g. `ssh-keyscan`'s output) commonly has one line per key type
    /// (rsa/ecdsa/ed25519) for the same host, and the server only ever
    /// offers one of them - checking only the first line would otherwise
    /// raise a spurious "server key changed" warning for a key that
    /// actually is trusted, just not on the first matching line; otherwise
    /// [`Trust::Changed`], naming the first entry found for that host and
    /// port as `trusted` (there is at least one, since `None` above already
    /// covered "no entry at all").
    pub fn check(&self, host: &str, port: u16, key_type: &str, key_base64: &str) -> Trust {
        let host = host.to_lowercase();
        let mut first_for_host_port: Option<&HostEntry> = None;
        for line in &self.entries {
            let Line::Entry(entry) = line else {
                continue;
            };
            if entry.host != host || entry.port != port {
                continue;
            }
            if entry.key_type == key_type && entry.key_base64 == key_base64 {
                return Trust::Known;
            }
            if first_for_host_port.is_none() {
                first_for_host_port = Some(entry);
            }
        }
        match first_for_host_port {
            Some(entry) => Trust::Changed {
                trusted: entry.to_host_key_info(),
            },
            None => Trust::Unknown,
        }
    }

    /// Trusts `key` for `host` (compared ignoring case, so `trust`ing
    /// `"SRV"` replaces whatever was stored for `"srv"` too) and `port`,
    /// replacing any entry already on file for that host and port - never
    /// leaving two entries for the same server, whatever key type either
    /// one is. Updates the in-memory entries first, then saves (F41.18's
    /// `.tmp`-then-rename, when `path` is `Some`): a save failure is
    /// returned as `Err(reason)`, but the in-memory trust just made is kept
    /// either way, so the connection this was for still proceeds and later
    /// `check` calls this session see it as trusted ("It is trusted for
    /// this session only").
    pub fn trust(&mut self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), String> {
        let host = host.to_lowercase();
        self.entries.retain(
            |line| !matches!(line, Line::Entry(entry) if entry.host == host && entry.port == port),
        );
        self.entries.push(Line::Entry(HostEntry {
            host,
            port,
            key_type: key.key_type.clone(),
            key_base64: key.key_base64.clone(),
            original: None,
        }));
        match &self.path {
            Some(path) => {
                write_via_tmp_and_rename(path, &self.serialise()).map_err(|e| e.to_string())
            }
            None => Ok(()),
        }
    }
}

/// Parses one line (without its trailing `\n`) into a [`Line`]: see
/// [`KnownHosts::parse`]'s doc comment for exactly what is, and is not, read
/// as a real entry.
fn parse_line(raw: &str) -> Line {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('@') {
        return Line::Raw(raw.to_string());
    }
    let mut tokens = trimmed.split_whitespace();
    let Some(host_field) = tokens.next() else {
        return Line::Raw(raw.to_string());
    };
    // A hashed hostname (`|1|salt|hash`, OpenSSH's `HashKnownHosts`): this
    // parser does no salted hashing of its own, so such a line can never be
    // matched against - kept verbatim instead of dropped (Q223).
    if host_field.starts_with("|1|") {
        return Line::Raw(raw.to_string());
    }
    let (Some(key_type), Some(key_base64)) = (tokens.next(), tokens.next()) else {
        return Line::Raw(raw.to_string());
    };
    let Some((host, port)) = parse_host_field(host_field) else {
        return Line::Raw(raw.to_string());
    };
    Line::Entry(HostEntry {
        host: host.to_lowercase(),
        port,
        key_type: key_type.to_string(),
        key_base64: key_base64.to_string(),
        original: Some(raw.to_string()),
    })
}

/// Reads a host field as either `[host]:port` or plain `host` (port 22,
/// F41.18). `None` for a bracketed field that is not well formed (an
/// unterminated `[`, no `:port` after `]`, or a non-numeric port) - the
/// caller keeps the whole line verbatim instead.
fn parse_host_field(field: &str) -> Option<(&str, u16)> {
    match field.strip_prefix('[') {
        Some(rest) => {
            let (host, after) = rest.split_once(']')?;
            let port_str = after.strip_prefix(':')?;
            let port = port_str.parse().ok()?;
            Some((host, port))
        }
        None => Some((field, 22)),
    }
}

/// The OpenSSH `SHA256:<base64, no padding>` fingerprint (Q223) of a
/// base64-encoded key: decodes it, hashes the raw key bytes, then
/// base64-encodes the hash without padding. A key that is not valid base64
/// (a hand-edited file's mistake) hashes as empty bytes instead of
/// panicking; this is only ever shown to the user alongside the raw,
/// equally-garbled `key_base64` it came from, never trusted as if it
/// matched anything.
fn fingerprint_of(key_base64: &str) -> String {
    let raw = STANDARD.decode(key_base64).unwrap_or_default();
    let hash = Sha256::digest(&raw);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(hash))
}

/// Writes `text` to `path` the F6.5 way: `<path>.tmp` in the same directory,
/// flushed and `fsync`-ed, then renamed over `path` - so a crash leaves
/// either the previous file untouched or only a `.tmp` behind, never a half
/// written `path`. The `.tmp` file is removed on a best-effort basis if
/// either step fails.
fn write_via_tmp_and_rename(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = tmp_path_for(path);
    if let Err(e) = write_and_sync(&tmp_path, text) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

fn write_and_sync(path: &Path, text: &str) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// `path` with `.tmp` appended to its file name (F6.5).
fn tmp_path_for(path: &Path) -> PathBuf {
    let mut with_suffix = path.as_os_str().to_os_string();
    with_suffix.push(".tmp");
    PathBuf::from(with_suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key_type: &str, key_base64: &str) -> HostKeyInfo {
        HostKeyInfo {
            key_type: key_type.to_string(),
            key_base64: key_base64.to_string(),
            fingerprint: "unused: check/trust never trust the caller's own fingerprint text"
                .to_string(),
        }
    }

    // ---- parse/serialise round trip ---------------------------------------

    #[test]
    fn parse_then_serialise_round_trips_bracket_and_plain_host_forms() {
        let text = "[srv]:2222 ED25519 AAAA\nother ED25519 BBBB\n";
        let known = KnownHosts::parse(text);
        assert_eq!(known.serialise(), text);

        // And the entries are genuinely matchable, not just text that
        // happens to survive - a real round trip through `check` too.
        assert_eq!(known.check("srv", 2222, "ED25519", "AAAA"), Trust::Known);
        assert_eq!(known.check("other", 22, "ED25519", "BBBB"), Trust::Known);
    }

    #[test]
    fn comment_blank_hashed_and_cert_authority_lines_are_skipped_but_kept_on_save() {
        let text = concat!(
            "# a comment\n",
            "\n",
            "|1|abcd1234==|efgh5678== ssh-rsa CCCC\n",
            "@cert-authority *.example.com ssh-rsa DDDD\n",
            "srv ED25519 AAAA\n",
        );
        let known = KnownHosts::parse(text);

        // Every non-entry line reproduces exactly, in its original position.
        assert_eq!(known.serialise(), text);

        // None of the skipped lines becomes a matchable entry: an attempt to
        // check any of them as a host gives Unknown, not Known.
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Known);
        assert_eq!(
            known.check("abcd1234==", 22, "ssh-rsa", "efgh5678=="),
            Trust::Unknown
        );
        assert_eq!(
            known.check("*.example.com", 22, "ssh-rsa", "DDDD"),
            Trust::Unknown
        );
    }

    #[test]
    fn a_line_that_cannot_be_read_as_an_entry_is_kept_verbatim_too() {
        let text = "just one token\n[unterminated ED25519 AAAA\n[srv]nocolon ED25519 AAAA\n";
        let known = KnownHosts::parse(text);
        assert_eq!(known.serialise(), text);
    }

    #[test]
    fn parse_strips_a_leading_utf8_bom_so_the_first_entry_still_matches() {
        // PowerShell's `Out-File -Encoding utf8` (and others) writes a
        // leading BOM - it must not become part of the first line's host.
        let text = "\u{feff}srv ED25519 AAAA\n";
        let known = KnownHosts::parse(text);
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Known);
        // And the BOM itself never resurfaces in the written-out line.
        assert_eq!(known.serialise(), "srv ED25519 AAAA\n");
    }

    #[test]
    fn parsed_entries_preserve_their_original_text_including_comments_and_host_case() {
        // OpenSSH's optional trailing comment field, and the host exactly
        // as typed - a comment must never be silently dropped on save
        // (Q223), and the original spelling survives for as long as
        // nothing actually replaces this entry.
        let text = "SRV ED25519 AAAA this is a trailing comment\n";
        let mut known = KnownHosts::parse(text);
        assert_eq!(known.serialise(), text);

        // Still matchable case-insensitively despite the original spelling.
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Known);

        // Once `trust` replaces this host+port, the NEW entry has no
        // original source line to preserve, so it is written in this
        // module's own canonical form instead (lowercased host, no comment
        // field) - only the entry that was actually replaced loses its
        // original text, not any others.
        known
            .trust("SRV", 22, &key("ED25519", "BBBB"))
            .expect("trust replaces");
        assert_eq!(known.serialise(), "srv ED25519 BBBB\n");
    }

    // ---- check: Known / Unknown / Changed, case-insensitive host ---------

    #[test]
    fn check_gives_unknown_known_and_changed() {
        let mut known = KnownHosts::default();
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Unknown);

        known
            .trust("srv", 22, &key("ED25519", "AAAA"))
            .expect("trust (in memory, no path)");
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Known);

        // The host is compared ignoring case (F41.4).
        assert_eq!(known.check("SRV", 22, "ED25519", "AAAA"), Trust::Known);

        match known.check("srv", 22, "ED25519", "BBBB") {
            Trust::Changed { trusted } => {
                assert_eq!(trusted.key_type, "ED25519");
                assert_eq!(trusted.key_base64, "AAAA");
                // The fingerprint is computed, not copied from the caller's
                // (unused, deliberately wrong) text in `key()`.
                assert!(trusted.fingerprint.starts_with("SHA256:"));
                assert_ne!(
                    trusted.fingerprint,
                    "unused: check/trust never trust the caller's own fingerprint text"
                );
            }
            other => panic!("expected Changed, got {other:?}"),
        }

        // A different port is a different server entirely: still Unknown.
        assert_eq!(known.check("srv", 2222, "ED25519", "AAAA"), Trust::Unknown);
    }

    #[test]
    fn check_scans_every_entry_for_the_host_and_port_not_just_the_first() {
        // A hand-seeded file (Q223, e.g. `ssh-keyscan`'s output) commonly
        // has one line per key type for the same host - rsa first, then
        // ed25519, say. A server offering the SECOND line's key type must
        // resolve Known, not a spurious Changed against the unrelated
        // first line.
        let text = "srv ssh-rsa RSAKEY\nsrv ED25519 EDKEY\n";
        let known = KnownHosts::parse(text);

        assert_eq!(known.check("srv", 22, "ED25519", "EDKEY"), Trust::Known);
        assert_eq!(known.check("srv", 22, "ssh-rsa", "RSAKEY"), Trust::Known);

        // A genuinely different key (same type as the first line) is
        // Changed, naming the FIRST entry found for this host and port.
        match known.check("srv", 22, "ssh-rsa", "OTHERKEY") {
            Trust::Changed { trusted } => {
                assert_eq!(trusted.key_type, "ssh-rsa");
                assert_eq!(trusted.key_base64, "RSAKEY");
            }
            other => panic!("expected Changed, got {other:?}"),
        }
    }

    // ---- trust replaces the old key for the same host and port -----------

    #[test]
    fn trust_replaces_the_old_key_for_the_same_host_and_port() {
        let mut known = KnownHosts::default();
        known
            .trust("srv", 22, &key("ED25519", "AAAA"))
            .expect("first trust");
        known
            .trust("SRV", 22, &key("ED25519", "BBBB"))
            .expect("second trust, different case");

        // The new key is now known, the old one would be Changed, and there
        // is only one entry for this host+port (not two).
        assert_eq!(known.check("srv", 22, "ED25519", "BBBB"), Trust::Known);
        let entry_count = known
            .entries
            .iter()
            .filter(|line| matches!(line, Line::Entry(e) if e.host == "srv" && e.port == 22))
            .count();
        assert_eq!(entry_count, 1);

        // A different port for the same host is untouched.
        known
            .trust("srv", 2222, &key("ED25519", "CCCC"))
            .expect("different port");
        assert_eq!(known.check("srv", 22, "ED25519", "BBBB"), Trust::Known);
        assert_eq!(known.check("srv", 2222, "ED25519", "CCCC"), Trust::Known);
    }

    // ---- file rules: in memory when path is None, .tmp + rename otherwise

    #[test]
    fn with_no_path_trust_never_touches_disk_and_load_none_is_in_memory_only() {
        let (mut known, err) = KnownHosts::load(None);
        assert_eq!(err, None);
        known
            .trust("srv", 22, &key("ED25519", "AAAA"))
            .expect("in-memory trust always succeeds");
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Known);
    }

    #[test]
    fn load_missing_file_is_a_silent_empty_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("known_hosts");
        let (known, err) = KnownHosts::load(Some(path));
        assert_eq!(err, None);
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Unknown);
    }

    #[test]
    fn load_unreadable_file_gives_an_empty_store_and_the_reason_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        // A directory where a file is expected: `read_to_string` fails, but
        // not with `NotFound`.
        let path = dir.path().join("known_hosts");
        fs::create_dir(&path).expect("mkdir where a file is expected");
        let (known, err) = KnownHosts::load(Some(path));
        assert!(err.is_some(), "expected a reason text");
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Unknown);
    }

    #[test]
    fn load_non_utf8_file_keeps_path_none_so_trust_never_overwrites_the_original_bytes() {
        // Not valid UTF-8 at all (e.g. the UTF-16LE that PowerShell 5's
        // `ssh-keyscan srv > known_hosts` redirection writes) - `read_to_string`
        // fails with something other than `NotFound`.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("known_hosts");
        let original_bytes: &[u8] = &[0xFF, 0xFE, b's', 0, b'r', 0, b'v', 0, 0, 0];
        fs::write(&path, original_bytes).expect("seed a non-UTF-8 file");

        let (mut known, err) = KnownHosts::load(Some(path.clone()));
        assert!(err.is_some(), "expected a reason text");

        // MAJOR 1: the file could not be read, so its real contents are
        // unknown - `trust` must have nowhere to save to, so it never
        // overwrites whatever is actually on disk with this (empty)
        // in-memory store.
        known
            .trust("srv", 22, &key("ED25519", "AAAA"))
            .expect("in-memory trust still succeeds with nowhere to save");
        let bytes_after = fs::read(&path).expect("read back");
        assert_eq!(
            bytes_after, original_bytes,
            "the original file must be untouched"
        );
    }

    #[test]
    fn trust_saves_to_tmp_then_renames_and_a_later_load_sees_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("known_hosts");
        let (mut known, err) = KnownHosts::load(Some(path.clone()));
        assert_eq!(err, None);

        known
            .trust("srv", 22, &key("ED25519", "AAAA"))
            .expect("trust saves");
        assert!(path.exists(), "the real file now exists");
        assert!(
            !tmp_path_for(&path).exists(),
            "the .tmp file must not survive a successful save"
        );

        let (reloaded, err) = KnownHosts::load(Some(path));
        assert_eq!(err, None);
        assert_eq!(reloaded.check("srv", 22, "ED25519", "AAAA"), Trust::Known);
    }

    #[test]
    fn save_into_an_unwritable_folder_returns_err_and_keeps_the_in_memory_trust() {
        // The parent of `path` is itself a plain file, not a directory, so
        // `create_dir_all` for it can never succeed - a portable stand-in
        // for an unwritable/read-only folder.
        let blocker = tempfile::NamedTempFile::new().expect("tempfile");
        let path = blocker.path().join("sub").join("known_hosts");
        let mut known = KnownHosts {
            entries: Vec::new(),
            path: Some(path),
        };

        let err = known
            .trust("srv", 22, &key("ED25519", "AAAA"))
            .expect_err("save must fail");
        assert!(!err.is_empty());

        // The in-memory trust still happened (F41.18: "trusted for this
        // session only").
        assert_eq!(known.check("srv", 22, "ED25519", "AAAA"), Trust::Known);
    }
}
