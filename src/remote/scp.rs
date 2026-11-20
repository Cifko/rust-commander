//! SCP in `scp://` (task T204, DESIGN.md 5.21 "ScpFs" / F41.19): the
//! classic SCP protocol only ever copies files, so everything else
//! (`home`, `list`, `mkdir`, delete, rename) is done with plain POSIX shell
//! commands over an SSH exec channel, the way WinSCP's own SCP mode does.
//!
//! This module is split the same way `ssh.rs` is: the real pieces
//! ([`ScpFs`], built over whatever implements [`ExecTransport`]) and the
//! pure, unit-tested pieces that need no network at all:
//! - [`posix_quote`]: F41.19's single-quoting rule, used for every path in
//!   every command this module ever builds;
//! - [`parse_ls`]: reads one `ls -lanL`/`ls -lanL --full-time` listing
//!   (GNU, POSIX, BusyBox and macOS/BSD all share the same column layout,
//!   just with different padding - see its own doc comment);
//! - the scp wire-protocol codec (`encode_create`/`encode_time`/
//!   `encode_ok`/`encode_warning`/`encode_fatal`/`decode_control_line`/
//!   `decode_reply`): the `C<mode> <size> <name>`, `T<mtime> 0 <atime> 0`,
//!   `D`/`E`, `\0`, `\x01msg` and `\x02msg` records F41.19 describes.
//!
//! **The handshake this module implements** matches real `scp`/`scp.c`'s
//! own `source()`/`sink()` acking discipline (DESIGN.md's F41.19 text,
//! revised after review round 1's BLOCKER B3): the client sends the
//! initial `\0`, then acks every `T` record AND the `C` record
//! individually, in order, before any file data flows - a client that only
//! acks once, at the end, deadlocks against a real server (each side ends
//! up waiting on the other past `russh`'s 60s inactivity timeout). For
//! uploads (`scp -t -p`), the client (acting as `source()`) waits for an
//! ack after `T`, after `C`, and after the final `\0`, and - review round
//! 1's MAJOR M4 - only considers the upload done once it has also sent EOF
//! on the exec channel's stdin and seen the channel report exit status 0,
//! mirroring real `sink()`'s own "loop back and read stdin until EOF" exit
//! condition; skipping this leaks the remote `scp -t` process and the exec
//! channel for the rest of the session.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use chrono::{Datelike, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc};
use regex::Regex;

use super::{
    RemoteEntry, RemoteError, RemoteFs, RemoteKind, RemoteListing, RemoteMeta, RemotePath,
    RemoteWriter, SkipKind,
};

// ---------------------------------------------------------------------
// posix_quote (F41.19)
// ---------------------------------------------------------------------

/// F41.19's single-quoting rule: `'` + `s` + `'`, with every `'` in `s`
/// turned into `'\''` AND every `\` turned into `'\\'` (both escapes
/// applied in a single left-to-right pass), so the result is always safe
/// as one shell word regardless of what `s` contains - except a NUL byte
/// or a line break (`\n`/`\r`), which cannot be sent through a
/// single-quoted shell word (or, for a line break, through the one-line
/// `ls`/`scp` protocol records this module reads) at all; those give
/// [`RemoteError::NameNotSupported`] rather than a quoted (but broken)
/// string.
///
/// The `\` escape (review round 1's BLOCKER B1) exists because `sshd` runs
/// every exec command through the user's *login shell*, not necessarily a
/// POSIX one - `fish`, in particular, still treats `\` as an escape
/// character even inside single quotes (POSIX sh never does). A name like
/// `` \'; touch /tmp/pw; # `` quoted the old way (escaping only `'`) left a
/// bare `\` sitting inside the quotes; under `fish` that `\` escapes the
/// single quote that immediately follows it, ending the quoted word early
/// and running the rest of the name as a second command. Closing the quote
/// around every `\` too (exactly the same close/escape-outside/reopen
/// trick already used for `'`, just with the universally-understood
/// "`\\` outside quotes is one literal backslash" convention instead of
/// "`\'` outside quotes is one literal quote") means a raw `\` byte never
/// appears inside a quoted region at all, in the output this function
/// produces - so it can never be given shell-specific meaning there,
/// whether the login shell is POSIX sh, bash, dash, or fish.
pub fn posix_quote(s: &str) -> Result<String, RemoteError> {
    if s.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(RemoteError::NameNotSupported);
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        match ch {
            '\'' => out.push_str("'\\''"),
            '\\' => out.push_str("'\\\\'"),
            other => out.push(other),
        }
    }
    out.push('\'');
    Ok(out)
}

// ---------------------------------------------------------------------
// parse_ls (F41.19)
// ---------------------------------------------------------------------

/// Matches one `ls -lanL --full-time` row: `perm links uid gid size
/// YYYY-MM-DD HH:MM:SS[.frac] +ZZZZ name`. Q225/DESIGN.md: "`--full-time`
/// gives exact times on GNU AND BusyBox `ls`" - BusyBox's own output has
/// no fractional-seconds part (`HH:MM:SS +ZZZZ`, not `HH:MM:SS.NNNNNNNNN
/// +ZZZZ`), which is why the `.frac` part of the `time` group is optional.
/// Every field but the last is separated by `\s+` (alignment padding
/// varies - GNU, BusyBox and BSD all pad their numeric columns
/// differently); the single `\s` right before `name` is deliberately NOT
/// `\s+`, so a name is never mistaken to start with a padding space that
/// was never really part of it. `size` also accepts a device node's own
/// `major, minor` form (see [`parse_size_field`]) - a device file is
/// unlikely to ever need `scp://`'s own listing, but a row for one must
/// still parse as its own row rather than being mistaken for a wrapped
/// name (review round 1's MAJOR M3).
fn full_time_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?P<perm>\S+)\s+(?P<links>\d+)\s+(?P<uid>\S+)\s+(?P<gid>\S+)\s+(?P<size>\d+(?:,\s*\d+)?)\s+(?P<date>\d{4}-\d{2}-\d{2})\s+(?P<time>\d{2}:\d{2}:\d{2}(?:\.\d+)?)\s+(?P<zone>[+-]\d{4})\s(?P<name>.*)$",
        )
        .expect("scp.rs: fixed full-time ls regex must compile")
    })
}

/// Matches one plain `ls -lanL` row, shared by GNU (without
/// `--full-time`), POSIX, BusyBox and macOS/BSD: `perm links uid gid size
/// Mon day HH:MM name` for a recent file, or `perm links uid gid size Mon
/// day YYYY name` for one more than about six months old. See
/// [`full_time_regex`] for why the separators are `\s+` everywhere except
/// the single, mandatory `\s` right before `name`, and for the `size`
/// group's device-node form.
fn posix_date_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?P<perm>\S+)\s+(?P<links>\d+)\s+(?P<uid>\S+)\s+(?P<gid>\S+)\s+(?P<size>\d+(?:,\s*\d+)?)\s+(?P<mon>[A-Za-z]{3})\s+(?P<day>\d{1,2})\s+(?:(?P<hour>\d{1,2}):(?P<minute>\d{2})|(?P<year>\d{4}))\s(?P<name>.*)$",
        )
        .expect("scp.rs: fixed POSIX-date ls regex must compile")
    })
}

/// Matches GNU `ls -lanL`'s own placeholder row for an entry it could not
/// `stat` at all (review round 1's MAJOR M2/M3 - typically a dangling
/// symlink under `-L`, which has nothing to dereference to): permissions
/// `l?????????` (an `l` followed by nine `?`s - the shape F41.19/5.21 name
/// explicitly), with every other numeric field replaced by a bare `?`
/// too. This is a best-effort, documented approximation of GNU's real
/// output (not independently verified against a real GNU `ls`, since nothing
/// in DESIGN.md or the reference artifacts gives an exact byte-for-byte
/// sample) - what matters for F41.6's broken-link fallback is only that
/// such a row is recognised as its OWN row (never mistaken for a
/// line-break-wrapped name, and never swallows the valid row before it)
/// and produces a sensible `File`/size-0/`is_link` entry.
fn broken_link_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?P<perm>l\?{9})\s+\?\s+\?\s+\?\s+\?\s+\?\s(?P<name>.*)$")
            .expect("scp.rs: fixed broken-link ls regex must compile")
    })
}

/// `true` when `token` (meant to be the FIRST whitespace-separated field of
/// an `ls -l` row) has the shape of a permission string: at least 10
/// characters, a recognised file-type character first, and each of the
/// next 9 either a normal permission-bit character or `?` (GNU's own
/// "could not stat this" placeholder, [`broken_link_regex`]). Used by
/// [`parse_ls_at`] (review round 1's MAJOR M3) to tell a genuine
/// line-break-wrapped name (the line after it has no row shape at all)
/// apart from a row this parser simply does not otherwise understand (a
/// device node with a 1990s `ls` variant's own quirky columns, say) - the
/// latter must never be treated as a continuation of the row above it,
/// even when [`parse_row`] itself cannot make sense of the rest of the
/// line.
fn looks_like_a_row(line: &str) -> bool {
    let Some(first_token) = line.split_whitespace().next() else {
        return false;
    };
    if first_token.len() < 10 {
        return false;
    }
    let bytes = first_token.as_bytes();
    let type_ok = matches!(bytes[0], b'-' | b'd' | b'l' | b'b' | b'c' | b'p' | b's');
    let rest_ok = bytes[1..10].iter().all(|&b| {
        matches!(
            b,
            b'-' | b'r' | b'w' | b'x' | b's' | b'S' | b't' | b'T' | b'X' | b'?'
        )
    });
    type_ok && rest_ok
}

/// Parses an `ls -l` row's `size` field: a plain byte count, or - review
/// round 1's MAJOR M3 - a device node's own `major, minor` form (e.g.
/// `"8, 1"`), which is not a byte count at all and is read as `0`.
fn parse_size_field(text: &str) -> u64 {
    if text.contains(',') {
        0
    } else {
        text.parse().unwrap_or(0)
    }
}

fn month_number(abbrev: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lower = abbrev.to_ascii_lowercase();
    NAMES.iter().position(|m| *m == lower).map(|i| i as u32 + 1)
}

/// Builds a [`SystemTime`] from a non-negative Unix timestamp. Unlike
/// `chrono`'s own `From<SystemTime>`/`Into<SystemTime>` conversions (which
/// panic outside the range they can represent - see `format.rs`'s own
/// `format_date` for the same concern), this is a plain, fallible
/// `checked_add`: no real `ls` date can ever be far enough from 1970 to
/// overflow it, but there is no reason to risk a panic here either.
fn system_time_from_timestamp(secs: i64, nanos: u32) -> Option<SystemTime> {
    if secs >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs as u64, nanos))
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::new(secs.unsigned_abs(), 0))
    }
}

/// `+HHMM`/`-HHMM` (GNU full-time's own zone field) as signed seconds east
/// of UTC.
fn parse_zone_seconds(zone: &str) -> Option<i32> {
    if zone.len() != 5 {
        return None;
    }
    let sign = match zone.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hh: i32 = zone.get(1..3)?.parse().ok()?;
    let mm: i32 = zone.get(3..5)?.parse().ok()?;
    Some(sign * (hh * 3600 + mm * 60))
}

/// GNU `--full-time`'s own `YYYY-MM-DD HH:MM:SS[.frac] +ZZZZ` triple, read
/// as whatever timezone it names (never assumed to be UTC, unlike the
/// POSIX form below which has no timezone of its own to read).
fn full_time_to_system(date: &str, time: &str, zone: &str) -> Option<SystemTime> {
    let naive_date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let naive_time = NaiveTime::parse_from_str(time, "%H:%M:%S%.f")
        .or_else(|_| NaiveTime::parse_from_str(time, "%H:%M:%S"))
        .ok()?;
    let naive_dt = naive_date.and_time(naive_time);
    let offset = FixedOffset::east_opt(parse_zone_seconds(zone)?)?;
    let local_dt = offset.from_local_datetime(&naive_dt).single()?;
    let utc_dt = local_dt.with_timezone(&Utc);
    system_time_from_timestamp(utc_dt.timestamp(), utc_dt.timestamp_subsec_nanos())
}

/// The POSIX form's "old file" case: an explicit year, midnight UTC (F41.19:
/// "dates are read as UTC") - there is no finer precision available once a
/// year replaces the time-of-day column.
fn date_with_year(year: i32, month: u32, day: u32) -> Option<SystemTime> {
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let dt = Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0)?);
    system_time_from_timestamp(dt.timestamp(), 0)
}

/// F41.19: "A date without a year is taken as the latest such date that is
/// not more than one day in the future, and dates are read as UTC." Tries
/// this year first, then last year, returning the first candidate that
/// satisfies the "not more than one day in the future" rule.
fn resolve_dateless_year(
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    now: SystemTime,
) -> Option<SystemTime> {
    let now_secs = now.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
    let this_year = Utc.timestamp_opt(now_secs, 0).single()?.year();
    let max_allowed = now_secs + 24 * 3600;
    let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
    for year in [this_year, this_year - 1] {
        let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
            continue;
        };
        let dt = Utc.from_utc_datetime(&date.and_time(time));
        let secs = dt.timestamp();
        if secs <= max_allowed {
            return system_time_from_timestamp(secs, 0);
        }
    }
    None
}

/// `true` for an `ls` "total N" header line (also tolerated with no count
/// at all, since this is only ever used to decide "skip this line", never
/// to read the count itself).
fn is_total_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == "total" || trimmed.starts_with("total ")
}

fn build_meta(perm: &str, size: u64, modified: Option<SystemTime>) -> RemoteMeta {
    let first = perm.chars().next().unwrap_or('-');
    let is_link = first == 'l';
    let kind = if first == 'd' {
        RemoteKind::Dir
    } else {
        RemoteKind::File
    };
    let size = if kind == RemoteKind::Dir { 0 } else { size };
    RemoteMeta {
        kind,
        size,
        modified,
        is_link,
    }
}

/// Parses one already-known-non-blank, non-`total` `ls -l` row (any of the
/// four forms F41.19/5.21 mentions), returning its name and metadata, or
/// `None` when the line matches neither known column layout at all (F41.19:
/// a name containing a line break splits its own row across two raw text
/// lines - the second half of which is exactly a line that fails to parse
/// here).
fn parse_row(line: &str, now: SystemTime) -> Option<(String, RemoteMeta)> {
    if let Some(caps) = full_time_regex().captures(line) {
        let perm = caps.name("perm")?.as_str();
        let size = parse_size_field(caps.name("size")?.as_str());
        let name = caps.name("name")?.as_str().to_string();
        let modified = full_time_to_system(
            caps.name("date")?.as_str(),
            caps.name("time")?.as_str(),
            caps.name("zone")?.as_str(),
        );
        return Some((name, build_meta(perm, size, modified)));
    }
    if let Some(caps) = posix_date_regex().captures(line) {
        let perm = caps.name("perm")?.as_str();
        let size = parse_size_field(caps.name("size")?.as_str());
        let name = caps.name("name")?.as_str().to_string();
        let month = month_number(caps.name("mon")?.as_str())?;
        let day: u32 = caps.name("day")?.as_str().parse().ok()?;
        let modified = if let Some(year_m) = caps.name("year") {
            let year: i32 = year_m.as_str().parse().ok()?;
            date_with_year(year, month, day)
        } else {
            let hour: u32 = caps.name("hour")?.as_str().parse().ok()?;
            let minute: u32 = caps.name("minute")?.as_str().parse().ok()?;
            resolve_dateless_year(month, day, hour, minute, now)
        };
        return Some((name, build_meta(perm, size, modified)));
    }
    if let Some(caps) = broken_link_regex().captures(line) {
        // F41.6's broken-link fallback: `File`, size 0, `is_link`, and no
        // date at all (GNU could not `stat` it, so there is nothing to
        // read a date from here - unlike SFTP's `classify_possible_link`,
        // which still has the LINK's own `lstat` date to fall back on,
        // this row never carries one).
        let name = caps.name("name")?.as_str().to_string();
        return Some((
            name,
            RemoteMeta {
                kind: RemoteKind::File,
                size: 0,
                modified: None,
                is_link: true,
            },
        ));
    }
    None
}

fn commit_pending(pending: &mut Option<(String, RemoteMeta)>, entries: &mut Vec<RemoteEntry>) {
    if let Some((name, meta)) = pending.take() {
        if name != "." && name != ".." {
            entries.push(RemoteEntry { name, meta });
        }
    }
}

/// Reads one `ls -lanL`/`ls -lanL --full-time` listing (F41.19): skips
/// `total`, `.` and `..`; a name containing a line break is not listed at
/// all and is counted in [`RemoteListing::skipped`] instead
/// ([`SkipKind::LineBreaks`]) - such a name splits its own `ls` row across
/// two raw text lines, so this is detected as "a line that otherwise parses
/// as a normal row, immediately followed by a line that does not parse at
/// all" and drops BOTH halves, not just the unparsable second one.
pub fn parse_ls(text: &str) -> RemoteListing {
    parse_ls_at(text, SystemTime::now())
}

fn parse_ls_at(text: &str, now: SystemTime) -> RemoteListing {
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    let mut skipped_kind = SkipKind::None;
    let mut pending: Option<(String, RemoteMeta)> = None;

    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if is_total_line(line) {
            commit_pending(&mut pending, &mut entries);
            continue;
        }
        match parse_row(line, now) {
            Some(row) => {
                commit_pending(&mut pending, &mut entries);
                pending = Some(row);
            }
            None if looks_like_a_row(line) => {
                // This line has its own row shape (a 10-character
                // permission-like token first) even though `parse_row`
                // could not otherwise make sense of it - review round 1's
                // MAJOR M3: it must never be mistaken for a line-break
                // continuation of the row above it, which would both drop
                // that still-valid row AND miscount this one. The pending
                // row is committed normally; this one is simply dropped,
                // since there is nothing else sensible to build an entry
                // from here.
                commit_pending(&mut pending, &mut entries);
            }
            None => {
                if pending.take().is_some() {
                    // The previous, otherwise-valid-looking row's name
                    // actually continued onto this line (F41.19: a line
                    // break in the name) - both halves are dropped, and
                    // this counts as exactly one skipped name.
                    skipped += 1;
                    skipped_kind = SkipKind::LineBreaks;
                }
                // A stray unparsable line with no preceding candidate row
                // (first line of the output, or right after another
                // skipped one) is ignored outright - there is nothing
                // sensible to count it against.
            }
        }
    }
    commit_pending(&mut pending, &mut entries);

    RemoteListing {
        entries,
        skipped,
        skipped_kind,
    }
}

/// Reads a single-row `ls -lanL -d`/`ls -lanL --full-time -d` listing (used
/// by [`ScpFs::stat`]/[`ScpFs::lstat`], which do not have a dedicated
/// command of their own in F41.19's text - see this module's own `stat`/
/// `lstat` doc comments): the first row that parses at all, ignoring blank
/// and `total` lines.
fn parse_single_row(text: &str, now: SystemTime) -> Option<(String, RemoteMeta)> {
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() || is_total_line(line) {
            continue;
        }
        if let Some(row) = parse_row(line, now) {
            return Some(row);
        }
    }
    None
}

// ---------------------------------------------------------------------
// scp_codec (F41.19)
// ---------------------------------------------------------------------

/// One `C`/`D`/`T`/`E` control line of the scp data protocol, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlLine {
    /// `C<mode> <size> <name>`: a file is about to be sent.
    Create { mode: u32, size: u64, name: String },
    /// `D<mode> 0 <name>`: a directory is about to be entered. `ScpFs`
    /// never sends or expects this (it only ever transfers one file at a
    /// time) but [`decode_control_line`] still recognises it, so an
    /// unexpected one is reported with its own clear message rather than a
    /// generic "unreadable" one.
    EnterDir { mode: u32, name: String },
    /// `E`: leave the directory just entered.
    LeaveDir,
    /// `T<mtime> 0 <atime> 0`: the `-p` preserved times for the file that
    /// follows.
    Time { mtime: u64, atime: u64 },
}

/// A single-byte (`Ok`) or byte-plus-message (`Warning`/`Fatal`) reply in
/// the scp data protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Ok,
    Warning(String),
    Fatal(String),
}

pub fn encode_create(mode: u32, size: u64, name: &str) -> Vec<u8> {
    format!("C{mode:04o} {size} {name}\n").into_bytes()
}

pub fn encode_time(mtime: u64, atime: u64) -> Vec<u8> {
    format!("T{mtime} 0 {atime} 0\n").into_bytes()
}

pub fn encode_ok() -> Vec<u8> {
    vec![0]
}

pub fn encode_warning(message: &str) -> Vec<u8> {
    format!("\x01{message}\n").into_bytes()
}

pub fn encode_fatal(message: &str) -> Vec<u8> {
    format!("\x02{message}\n").into_bytes()
}

/// Decodes one already-newline-stripped `C`/`D`/`T`/`E` control line.
pub fn decode_control_line(line: &str) -> Result<ControlLine, RemoteError> {
    let bad = || RemoteError::Io(format!("unreadable scp control line: {line:?}"));
    if line == "E" {
        return Ok(ControlLine::LeaveDir);
    }
    let mut chars = line.chars();
    let tag = chars.next().ok_or_else(bad)?;
    let rest = chars.as_str();
    match tag {
        'T' => {
            let mut parts = rest.split(' ');
            let mtime: u64 = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
            let _musec = parts.next().ok_or_else(bad)?;
            let atime: u64 = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
            Ok(ControlLine::Time { mtime, atime })
        }
        'C' | 'D' => {
            let mut parts = rest.splitn(3, ' ');
            let mode = u32::from_str_radix(parts.next().ok_or_else(bad)?, 8).map_err(|_| bad())?;
            let size: u64 = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
            let name = parts.next().ok_or_else(bad)?.to_string();
            if tag == 'C' {
                Ok(ControlLine::Create { mode, size, name })
            } else {
                Ok(ControlLine::EnterDir { mode, name })
            }
        }
        _ => Err(bad()),
    }
}

/// Decodes one complete reply: `raw` is `&[0]` for [`Reply::Ok`], or the
/// full `\x01`/`\x02` byte plus message plus trailing `\n` for
/// [`Reply::Warning`]/[`Reply::Fatal`].
pub fn decode_reply(raw: &[u8]) -> Result<Reply, RemoteError> {
    match raw.first() {
        Some(0) => Ok(Reply::Ok),
        Some(1) => Ok(Reply::Warning(reply_message(&raw[1..]))),
        Some(2) => Ok(Reply::Fatal(reply_message(&raw[1..]))),
        _ => Err(RemoteError::Io("unreadable scp reply".to_string())),
    }
}

fn reply_message(rest: &[u8]) -> String {
    String::from_utf8_lossy(rest)
        .trim_end_matches('\n')
        .to_string()
}

/// F41.19: "a `\x02` or `\x01` record becomes `Io(msg)`, `PermissionDenied`
/// or `NotFound`, chosen by the message text".
fn map_scp_message(msg: &str) -> RemoteError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("no such file") {
        RemoteError::NotFound
    } else if lower.contains("permission denied") {
        RemoteError::PermissionDenied(msg.to_string())
    } else {
        RemoteError::Io(msg.to_string())
    }
}

// ---------------------------------------------------------------------
// ExecTransport (F41.19)
// ---------------------------------------------------------------------

/// One `LC_ALL=C <cmd> -- <quoted>...` command's full output (F41.19: every
/// such command is run to completion and its exit status checked - "exit
/// status 127 ... for `ls` or `scp` gives `ShellMissing`" applies to every
/// non-streaming command here too, not only `ls`).
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: i32,
}

/// A live, bidirectional exec-channel stream for the scp data protocol
/// (`scp -f`/`scp -t -p`).
pub trait ExecStream: Read + Write + Send {
    /// Signals that no more writing will happen (if that has not already
    /// implicitly happened), then waits for the command to exit, returning
    /// its exit status and whatever it wrote to stderr - used to turn an
    /// I/O error encountered mid-protocol into a clearer
    /// [`RemoteError`] (F41.19's exit-127/"not found" `ShellMissing` rule
    /// in particular).
    fn finish(&mut self) -> Result<(i32, Vec<u8>), RemoteError>;
}

/// The seam between [`ScpFs`] and a real SSH exec channel
/// (`ssh::SshExec`, T204) or a scripted fake (this module's own tests,
/// 5.21 "Test seam"): one blocking command that collects all output
/// ([`run`](ExecTransport::run)), or a long-lived stream for the scp data
/// protocol ([`stream`](ExecTransport::stream)).
pub trait ExecTransport: Send + Sync {
    fn run(&self, command: &str) -> Result<ExecOutput, RemoteError>;
    fn stream(&self, command: &str) -> Result<Box<dyn ExecStream>, RemoteError>;
    /// Best-effort, non-blocking-ish close ([`RemoteFs::close`]'s own
    /// contract). The default is a no-op, for a fake transport that owns
    /// nothing of its own to close.
    fn close(&self) {}
}

fn stderr_text(out: &ExecOutput) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

/// F41.19 (revised, review round 1's MINOR 2): "exit status 127, or a `:
/// command not found` / `: not found` suffix on the LAST line of stderr
/// (not a bare substring match, since GNU tools often echo the offending
/// path into their own error text) for `ls` or `scp`, gives
/// `ShellMissing`" - applied here to every command this module runs, since
/// none of `ls`, `rm`, `mv`, `mkdir` or `scp` being missing looks any
/// different from the others from this side of the exec channel. A bare
/// substring match on `"not found"` anywhere in stderr would misfire on,
/// say, `rm -f -- 'not found.txt'` failing with a permission error whose
/// text happens to echo that literal file name.
fn is_shell_missing(out: &ExecOutput) -> bool {
    out.status == 127 || last_stderr_line_signals_not_found(&out.stderr)
}

fn last_stderr_line_signals_not_found(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr);
    let last_line = text.lines().last().unwrap_or("").trim_end();
    last_line.ends_with(": command not found") || last_line.ends_with(": not found")
}

/// `true` only for an option-parsing failure specifically (review round
/// 1's MINOR 1): GNU tools commonly echo the offending option text back
/// (`"unrecognized option '--full-time'"`), but ALSO often echo the
/// command's own path argument into an unrelated error - a file that
/// happens to be named with the word "option" in it would otherwise turn
/// the `--full-time` fallback on for the rest of the session over a
/// completely unrelated failure. Requiring one of the specific phrases
/// `ls`/coreutils/BusyBox actually use for "that option is not supported"
/// (or, defensively, "option" together with "full-time" specifically)
/// avoids that false positive.
fn looks_like_option_error(out: &ExecOutput) -> bool {
    if out.status == 0 {
        return false;
    }
    let text = stderr_text(out).to_ascii_lowercase();
    text.contains("unrecognized option")
        || text.contains("illegal option")
        || text.contains("invalid option")
        || (text.contains("option") && text.contains("full-time"))
}

fn map_exec_output_error(out: &ExecOutput) -> RemoteError {
    if is_shell_missing(out) {
        return RemoteError::ShellMissing(stderr_text(out));
    }
    let stderr = stderr_text(out);
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("no such file") {
        RemoteError::NotFound
    } else if lower.contains("file exists") {
        RemoteError::Exists
    } else if lower.contains("permission denied") {
        RemoteError::PermissionDenied(stderr)
    } else if !stderr.is_empty() {
        RemoteError::Io(stderr)
    } else {
        RemoteError::Io(format!("the command exited with status {}", out.status))
    }
}

/// Turns an I/O error encountered while reading/writing an [`ExecStream`]
/// mid-protocol into a [`RemoteError`], using [`ExecStream::finish`] to
/// learn whether the command never really ran at all (F41.19's
/// exit-127/`: ... not found` `ShellMissing` rule, MINOR 2's own last-line
/// check, same as [`is_shell_missing`]).
fn map_stream_io_error(stream: &mut dyn ExecStream, io_err: std::io::Error) -> RemoteError {
    match stream.finish() {
        Ok((status, stderr_bytes)) => {
            let text = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
            if status == 127 || last_stderr_line_signals_not_found(&stderr_bytes) {
                RemoteError::ShellMissing(if text.is_empty() {
                    io_err.to_string()
                } else {
                    text
                })
            } else if !text.is_empty() {
                RemoteError::Io(text)
            } else {
                RemoteError::ConnectionLost(io_err.to_string())
            }
        }
        Err(_) => RemoteError::ConnectionLost(io_err.to_string()),
    }
}

// ---------------------------------------------------------------------
// The scp data-protocol reader/writer helpers, shared by ScpFs::open_read
// and ScpFs::create.
// ---------------------------------------------------------------------

enum Parsed {
    Control(ControlLine),
    Reply(Reply),
}

fn read_exact_mapped(stream: &mut dyn ExecStream, buf: &mut [u8]) -> Result<(), RemoteError> {
    stream
        .read_exact(buf)
        .map_err(|e| map_stream_io_error(stream, e))
}

fn read_line_mapped(stream: &mut dyn ExecStream) -> Result<String, RemoteError> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        read_exact_mapped(stream, &mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        bytes.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads one record off `stream`: a bare `\0` ack, a `\x01`/`\x02` message,
/// or a `T`/`C`/`D`/`E` control line.
fn read_record(stream: &mut dyn ExecStream) -> Result<Parsed, RemoteError> {
    let mut first = [0u8; 1];
    read_exact_mapped(stream, &mut first)?;
    match first[0] {
        0 => Ok(Parsed::Reply(Reply::Ok)),
        1 | 2 => {
            let msg = read_line_mapped(stream)?;
            Ok(Parsed::Reply(if first[0] == 1 {
                Reply::Warning(msg)
            } else {
                Reply::Fatal(msg)
            }))
        }
        b'T' | b'C' | b'D' | b'E' => {
            let mut line = String::new();
            line.push(first[0] as char);
            line.push_str(&read_line_mapped(stream)?);
            decode_control_line(&line).map(Parsed::Control)
        }
        other => Err(RemoteError::Io(format!(
            "unexpected scp protocol byte {other:#04x}"
        ))),
    }
}

fn expect_ok(stream: &mut dyn ExecStream) -> Result<(), RemoteError> {
    match read_record(stream)? {
        Parsed::Reply(Reply::Ok) => Ok(()),
        Parsed::Reply(Reply::Warning(msg) | Reply::Fatal(msg)) => Err(map_scp_message(&msg)),
        Parsed::Control(c) => Err(RemoteError::Io(format!(
            "unexpected scp record while waiting for an ack: {c:?}"
        ))),
    }
}

fn write_bytes(stream: &mut dyn ExecStream, bytes: &[u8]) -> Result<(), RemoteError> {
    stream
        .write_all(bytes)
        .map_err(|e| map_stream_io_error(stream, e))
}

/// Download side (F41.19 `open_read`, revised after review round 1's
/// BLOCKER B3): "send the initial `\0`; for each `T` record received,
/// reply `\0`; for the `C` record received, reply `\0`; only then stream
/// exactly `size` bytes". Real `scp -f`/`source()` waits for an ack after
/// EVERY `T`/`C` record before sending the next thing - a client that only
/// acks once, at the end, deadlocks against a real server, since each side
/// ends up waiting on the other. `T`'s own mtime/atime are read and
/// discarded (the caller already has the modification time from its own
/// prior `stat`/`list`, per F41.9); the `C` record's `size` is returned for
/// [`ScpReadAdapter`] to enforce.
fn read_create_record(stream: &mut dyn ExecStream) -> Result<u64, RemoteError> {
    loop {
        match read_record(stream)? {
            Parsed::Control(ControlLine::Time { .. }) => {
                write_bytes(stream, &encode_ok())?;
            }
            Parsed::Control(ControlLine::Create { size, .. }) => {
                write_bytes(stream, &encode_ok())?;
                return Ok(size);
            }
            Parsed::Control(other) => {
                return Err(RemoteError::Io(format!(
                    "unexpected scp record (expected a file): {other:?}"
                )))
            }
            Parsed::Reply(Reply::Warning(msg) | Reply::Fatal(msg)) => {
                return Err(map_scp_message(&msg))
            }
            Parsed::Reply(Reply::Ok) => {
                return Err(RemoteError::Io("unexpected scp ack".to_string()))
            }
        }
    }
}

/// F41.19 `open_read`'s own trailing step: "then send and expect the
/// trailing `\0`" - read the status after the file's data, then ack it.
fn finish_download(stream: &mut dyn ExecStream) -> std::io::Result<()> {
    let mut status = [0u8; 1];
    stream.read_exact(&mut status)?;
    match status[0] {
        0 => {}
        1 | 2 => {
            let mut msg = Vec::new();
            let mut b = [0u8; 1];
            loop {
                stream.read_exact(&mut b)?;
                if b[0] == b'\n' {
                    break;
                }
                msg.push(b[0]);
            }
            return Err(std::io::Error::other(
                String::from_utf8_lossy(&msg).into_owned(),
            ));
        }
        _ => return Err(std::io::Error::other("unexpected trailing scp status byte")),
    }
    stream.write_all(&[0])
}

/// The `Read` side of [`ScpFs::open_read`]: enforces exactly `size` bytes,
/// then runs [`finish_download`] once (on the last successful `read`, or
/// immediately for an empty file).
struct ScpReadAdapter {
    stream: Box<dyn ExecStream>,
    remaining: u64,
}

impl Read for ScpReadAdapter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 {
            return Ok(0);
        }
        let want = buf.len().min(self.remaining as usize);
        if want == 0 {
            return Ok(0);
        }
        let n = self.stream.read(&mut buf[..want])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the server closed the connection before sending the whole file",
            ));
        }
        self.remaining -= n as u64;
        if self.remaining == 0 {
            finish_download(&mut *self.stream)?;
        }
        Ok(n)
    }
}

/// The `Write`/[`RemoteWriter`] side of [`ScpFs::create`].
struct ScpWriteAdapter {
    stream: Option<Box<dyn ExecStream>>,
}

impl Write for ScpWriteAdapter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the writer has already finished"))?;
        stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the writer has already finished"))?;
        stream.flush()
    }
}

impl RemoteWriter for ScpWriteAdapter {
    fn finish(mut self: Box<Self>) -> Result<(), RemoteError> {
        let Some(mut stream) = self.stream.take() else {
            return Ok(());
        };
        write_bytes(&mut *stream, &encode_ok())?;
        expect_ok(&mut *stream)?;
        // Review round 1's MAJOR M4: real `sink()` loops back to read
        // another record and only exits once its own stdin reaches EOF -
        // without this, the remote `scp -t` process (and this exec
        // channel) stays open for the rest of the session, which breaks a
        // multi-file upload under a server's `MaxSessions` limit.
        // `ExecStream::finish` sends that EOF and waits for the channel to
        // actually close, returning its exit status.
        let (status, stderr) = stream.finish()?;
        if status != 0 {
            let text = String::from_utf8_lossy(&stderr).trim().to_string();
            return Err(if text.is_empty() {
                RemoteError::Io(format!("scp -t -p exited with status {status}"))
            } else {
                RemoteError::Io(text)
            });
        }
        Ok(())
    }
}

fn time_pair(t: SystemTime) -> (u64, u64) {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (secs, secs)
}

fn path_from_absolute(text: &str) -> RemotePath {
    let mut path = RemotePath::root();
    for part in text.split('/').filter(|p| !p.is_empty()) {
        path = path.child(part);
    }
    path
}

// ---------------------------------------------------------------------
// ScpFs (F41.19)
// ---------------------------------------------------------------------

/// F41.19's `RemoteFs` over an [`ExecTransport`] (task T204): everything
/// but the file data itself is a plain POSIX shell command (`pwd`, `ls`,
/// `mkdir`, `rm -f`/`rm -rf`, `mv`), always `LC_ALL=C` and always with every
/// path [`posix_quote`]-d; file data uses the classic `scp -f`/`scp -t -p`
/// protocol (see this module's own doc comment for the exact handshake
/// implemented here).
///
/// `stat`/`lstat` have no command of their own in F41.19's text (which only
/// spells out `home`/`list`/`mkdir`/delete/rename); this implementation
/// gives each a single-row `ls -lanLd` (`stat`, dereferencing)/`ls -land`
/// (`lstat`, not dereferencing) listing of the path itself, mirroring
/// `SftpFs`'s own F41.6 symlink rule (`lstat` follows up with a second,
/// dereferencing call when the raw row says the path is a symlink) - a
/// reasonable, documented extension beyond F41.19's own literal text, not
/// a command DESIGN.md names explicitly.
pub struct ScpFs {
    transport: Arc<dyn ExecTransport>,
    /// F41.19: "falling back to `ls -lanL` once per session when the first
    /// form fails because of an option error" - remembered here, for the
    /// lifetime of this one open session, so a server without
    /// `--full-time` is never asked for it a second time.
    full_time_unsupported: AtomicBool,
}

impl ScpFs {
    pub fn new(transport: Arc<dyn ExecTransport>) -> Self {
        ScpFs {
            transport,
            full_time_unsupported: AtomicBool::new(false),
        }
    }

    /// Runs one `ls <flags> [--full-time] -- <quoted_path>` listing,
    /// applying and remembering the `--full-time` fallback.
    ///
    /// Review round 1's MAJOR M2: GNU `ls -lanL` exits 1 (not 0) when a
    /// folder contains a dangling symlink it could not dereference under
    /// `-L`, while still printing every row it COULD read (plus the
    /// broken one as `l?????????`) to stdout - a non-empty stdout alongside
    /// a `1` exit status is accepted and parsed here, rather than the
    /// whole folder being reported as `NotFound`/`Io`. Dangling symlinks
    /// are common enough (home folders, `/etc`, `/usr/lib`) that refusing
    /// the whole listing over one of them would make `scp://` browsing
    /// unusable on a lot of real servers.
    fn run_ls(&self, flags: &str, quoted_path: &str) -> Result<String, RemoteError> {
        if !self.full_time_unsupported.load(Ordering::SeqCst) {
            let cmd = format!("LC_ALL=C ls {flags} --full-time -- {quoted_path}");
            let out = self.transport.run(&cmd)?;
            if out.status == 0 || (out.status == 1 && !out.stdout.is_empty()) {
                return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            if looks_like_option_error(&out) {
                self.full_time_unsupported.store(true, Ordering::SeqCst);
            } else {
                return Err(map_exec_output_error(&out));
            }
        }
        let cmd = format!("LC_ALL=C ls {flags} -- {quoted_path}");
        let out = self.transport.run(&cmd)?;
        if out.status == 0 || (out.status == 1 && !out.stdout.is_empty()) {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(map_exec_output_error(&out))
        }
    }

    fn run_simple(&self, cmd: &str) -> Result<(), RemoteError> {
        let out = self.transport.run(cmd)?;
        if out.status == 0 {
            Ok(())
        } else {
            Err(map_exec_output_error(&out))
        }
    }
}

impl RemoteFs for ScpFs {
    fn home(&self) -> Result<RemotePath, RemoteError> {
        let out = self.transport.run("LC_ALL=C pwd")?;
        if out.status != 0 {
            return Err(map_exec_output_error(&out));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let trimmed = text.trim();
        if !trimmed.starts_with('/') {
            return Err(RemoteError::Io(format!(
                "unexpected output from pwd: {trimmed:?}"
            )));
        }
        Ok(path_from_absolute(trimmed))
    }

    fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        let quoted = posix_quote(p.as_str())?;
        match self.run_ls("-lanLd", &quoted) {
            Ok(text) => match parse_single_row(&text, SystemTime::now()) {
                Some((_, meta)) => Ok(Some(meta)),
                None => Err(RemoteError::Io(format!(
                    "could not read the listing for \"{}\"",
                    p.as_str()
                ))),
            },
            Err(RemoteError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        let quoted = posix_quote(p.as_str())?;
        let row = match self.run_ls("-land", &quoted) {
            Ok(text) => match parse_single_row(&text, SystemTime::now()) {
                Some(row) => row,
                None => {
                    return Err(RemoteError::Io(format!(
                        "could not read the listing for \"{}\"",
                        p.as_str()
                    )))
                }
            },
            Err(RemoteError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let (_, meta) = row;
        if !meta.is_link {
            return Ok(Some(meta));
        }
        // F41.6's symlink rule (mirrors `SftpFs::classify_possible_link`):
        // follow once more to read the TARGET's kind/size/date; a target
        // that cannot be read this way gets the documented broken-link
        // fallback instead.
        match self.stat(p) {
            Ok(Some(target_meta)) => Ok(Some(RemoteMeta {
                is_link: true,
                ..target_meta
            })),
            _ => Ok(Some(RemoteMeta {
                kind: RemoteKind::File,
                size: 0,
                modified: meta.modified,
                is_link: true,
            })),
        }
    }

    fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
        let quoted = posix_quote(dir.as_str())?;
        let text = self.run_ls("-lanL", &quoted)?;
        Ok(parse_ls(&text))
    }

    fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
        let quoted = posix_quote(p.as_str())?;
        let cmd = format!("LC_ALL=C scp -f -- {quoted}");
        let mut stream = self.transport.stream(&cmd)?;
        write_bytes(&mut *stream, &[0])?;
        let size = read_create_record(&mut *stream)?;
        if size == 0 {
            finish_download(&mut *stream).map_err(|e| RemoteError::Io(e.to_string()))?;
        }
        Ok(Box::new(ScpReadAdapter {
            stream,
            remaining: size,
        }))
    }

    fn create(
        &self,
        p: &RemotePath,
        size: u64,
        modified: Option<SystemTime>,
    ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
        let quoted = posix_quote(p.as_str())?;
        let name = p.file_name().unwrap_or("file");
        if name.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
            return Err(RemoteError::NameNotSupported);
        }
        let cmd = format!("LC_ALL=C scp -t -p -- {quoted}");
        let mut stream = self.transport.stream(&cmd)?;
        expect_ok(&mut *stream)?;
        if let Some(t) = modified {
            let (mtime, atime) = time_pair(t);
            write_bytes(&mut *stream, &encode_time(mtime, atime))?;
            expect_ok(&mut *stream)?;
        }
        write_bytes(&mut *stream, &encode_create(0o644, size, name))?;
        expect_ok(&mut *stream)?;
        Ok(Box::new(ScpWriteAdapter {
            stream: Some(stream),
        }))
    }

    fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        let quoted = posix_quote(p.as_str())?;
        self.run_simple(&format!("LC_ALL=C mkdir -- {quoted}"))
    }

    fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
        let quoted = posix_quote(p.as_str())?;
        self.run_simple(&format!("LC_ALL=C rm -f -- {quoted}"))
    }

    fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        // Review round 1's MAJOR M1: `remove_dir`'s own contract (see its
        // doc comment on `RemoteFs`, and `transfer.rs`'s
        // `remove_plan_source`) is "`p` must already be an empty folder" -
        // a non-recursive `rmdir` upholds that; `rm -rf` does not, and
        // would silently delete a file that appeared in the folder after
        // planning, or a child whose own removal failed, during move
        // cleanup. Only the user-facing permanent-delete path
        // ([`RemoteFs::remove_tree`]) uses `rm -rf`.
        let quoted = posix_quote(p.as_str())?;
        self.run_simple(&format!("LC_ALL=C rmdir -- {quoted}"))
    }

    fn remove_tree(&self, p: &RemotePath) -> Result<(), RemoteError> {
        // Overrides the trait's default (lstat+list walk): F41.19 gives
        // `rm -rf` a folder or link directly, in one round trip, rather
        // than one exec call per entry.
        let quoted = posix_quote(p.as_str())?;
        self.run_simple(&format!("LC_ALL=C rm -rf -- {quoted}"))
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        let qf = posix_quote(from.as_str())?;
        let qt = posix_quote(to.as_str())?;
        self.run_simple(&format!("LC_ALL=C mv -- {qf} {qt}"))
    }

    fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
        Ok(self)
    }

    fn close(&self) {
        self.transport.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    // ---- posix_quote -------------------------------------------------

    #[test]
    fn posix_quote_handles_an_apostrophe() {
        assert_eq!(posix_quote("it's").unwrap(), "'it'\\''s'");
    }

    #[test]
    fn posix_quote_keeps_shell_metacharacters_inert() {
        assert_eq!(posix_quote("$(rm -rf /)").unwrap(), "'$(rm -rf /)'");
    }

    #[test]
    fn posix_quote_keeps_a_backtick_inert() {
        assert_eq!(posix_quote("a`b").unwrap(), "'a`b'");
    }

    #[test]
    fn posix_quote_refuses_a_nul_byte() {
        assert_eq!(posix_quote("a\0b"), Err(RemoteError::NameNotSupported));
    }

    #[test]
    fn posix_quote_refuses_a_line_break() {
        assert_eq!(posix_quote("a\nb"), Err(RemoteError::NameNotSupported));
        assert_eq!(posix_quote("a\rb"), Err(RemoteError::NameNotSupported));
    }

    // ---- posix_quote: BLOCKER B1 (backslash/fish safety) ---------------

    #[test]
    fn posix_quote_escapes_a_backslash_before_a_quote() {
        // `a\'b`: a backslash immediately followed by an apostrophe - the
        // exact shape of B1's own attack (`\'; touch /tmp/pw; #`), just
        // short enough to hand-verify.
        assert_eq!(posix_quote("a\\'b").unwrap(), "'a'\\\\''\\''b'");
    }

    #[test]
    fn posix_quote_escapes_a_trailing_backslash() {
        assert_eq!(posix_quote("trailing\\").unwrap(), "'trailing'\\\\''");
    }

    /// The exact reverse of [`posix_quote`]'s own quoting convention: toggles
    /// in/out of single-quoting on every `'`, and treats a `\` OUTSIDE
    /// quotes as escaping the next character - precisely what a POSIX
    /// shell (or, for a `\` outside quotes specifically, `fish` too - see
    /// `posix_quote`'s own doc comment) does with one already-tokenised
    /// command-line word. Used only to prove round trips here, independent
    /// of the production code's own logic, rather than by hand-deriving
    /// every expected quoted string (error-prone once both escapes are
    /// combined).
    fn reference_shell_unquote(token: &str) -> String {
        let mut out = String::new();
        let mut in_quotes = false;
        let mut chars = token.chars();
        while let Some(c) = chars.next() {
            if in_quotes {
                if c == '\'' {
                    in_quotes = false;
                } else {
                    out.push(c);
                }
            } else if c == '\'' {
                in_quotes = true;
            } else if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn posix_quote_round_trips_through_a_reference_shell_unquoter() {
        for sample in [
            "it's",
            "a\\'b",
            "trailing\\",
            "\\'; touch /tmp/pw; #",
            "$(rm -rf /)",
            "a`b",
            "back\\\\slash\\\\pair",
            "''''",
            "\\\\\\\\",
        ] {
            let quoted = posix_quote(sample).expect("no NUL/newline in any sample");
            assert_eq!(
                reference_shell_unquote(&quoted),
                sample,
                "round trip failed for {sample:?} -> {quoted:?}"
            );
        }
    }

    #[test]
    fn posix_quote_never_leaves_a_raw_backslash_inside_quotes() {
        // The precise property B1 is about: a quoted result must never
        // contain an UNESCAPED `\` while "inside" a single-quoted region,
        // since `fish` (unlike POSIX sh) still treats `\` specially there.
        // Every `\` this function ever emits sits immediately after a
        // closing `'` and immediately before a reopening `'` - i.e.
        // strictly OUTSIDE any quoted region. Mirrors a real shell's own
        // rule for a backslash encountered OUTSIDE quotes (it escapes - and
        // consumes - the very next character, which must therefore never
        // be double-counted as a toggle of its own); unlike
        // `reference_shell_unquote`, this only checks the invariant, never
        // reconstructs the original text.
        for sample in [
            "it's",
            "a\\'b",
            "trailing\\",
            "\\'; touch /tmp/pw; #",
            "\\\\\\\\",
            "''''",
        ] {
            let quoted = posix_quote(sample).expect("no NUL/newline in any sample");
            let mut in_quotes = false;
            let mut chars = quoted.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\'' => in_quotes = !in_quotes,
                    '\\' => {
                        assert!(
                            !in_quotes,
                            "found a raw backslash INSIDE quotes for {sample:?} -> {quoted:?}"
                        );
                        // Outside quotes, this backslash escapes (and
                        // consumes) the very next character, so it must
                        // never itself be read as a toggle.
                        chars.next();
                    }
                    _ => {}
                }
            }
            assert!(
                !in_quotes,
                "unbalanced quoting for {sample:?} -> {quoted:?}"
            );
        }
    }

    // ---- parse_ls: every sample form ----------------------------------

    #[test]
    fn parse_ls_reads_a_gnu_full_time_listing() {
        let text = "total 8\n\
drwxr-xr-x 2 1000 1000 4096 2024-01-15 09:47:00.000000000 +0000 docs\n\
-rw-r--r-- 1 1000 1000  220 2024-01-15 09:47:00.123456789 +0000 notes.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "docs");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
        assert_eq!(listing.entries[0].meta.size, 0);
        assert_eq!(listing.entries[1].name, "notes.txt");
        assert_eq!(listing.entries[1].meta.kind, RemoteKind::File);
        assert_eq!(listing.entries[1].meta.size, 220);

        let expected_dir = Utc
            .with_ymd_and_hms(2024, 1, 15, 9, 47, 0)
            .single()
            .unwrap();
        assert_eq!(
            listing.entries[0].meta.modified,
            Some(SystemTime::from(expected_dir))
        );
        let expected_file = expected_dir + chrono::Duration::nanoseconds(123_456_789);
        assert_eq!(
            listing.entries[1].meta.modified,
            Some(SystemTime::from(expected_file))
        );
    }

    #[test]
    fn parse_ls_reads_a_posix_listing_with_an_explicit_year() {
        // The "more than ~6 months old" POSIX form: month, day, YEAR
        // instead of a time - unambiguous, so this does not depend on
        // `now` at all.
        let text = "total 4\n\
-rw-r--r-- 1 1000 1000 13 Dec 31  2022 old.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "old.txt");
        assert_eq!(listing.entries[0].meta.size, 13);
        assert_eq!(
            listing.entries[0].meta.modified,
            Some(SystemTime::from(
                Utc.with_ymd_and_hms(2022, 12, 31, 0, 0, 0)
                    .single()
                    .unwrap()
            ))
        );
    }

    #[test]
    fn parse_ls_resolves_a_dateless_year_as_the_latest_not_more_than_a_day_future() {
        // A fixed `now` (2024-03-15 12:00 UTC): "Mar 20 09:00" is clearly
        // more than a day in the future for THIS year, so it must resolve
        // to LAST year instead; "Mar 14 09:00" is in the past for this
        // year, so it stays this year.
        let now = SystemTime::from(
            Utc.with_ymd_and_hms(2024, 3, 15, 12, 0, 0)
                .single()
                .unwrap(),
        );
        let text = "-rw-r--r-- 1 1000 1000 1 Mar 20 09:00 future_named.txt\n\
-rw-r--r-- 1 1000 1000 1 Mar 14 09:00 recent.txt\n";
        let listing = parse_ls_at(text, now);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(
            listing.entries[0].meta.modified,
            Some(SystemTime::from(
                Utc.with_ymd_and_hms(2023, 3, 20, 9, 0, 0).single().unwrap()
            ))
        );
        assert_eq!(
            listing.entries[1].meta.modified,
            Some(SystemTime::from(
                Utc.with_ymd_and_hms(2024, 3, 14, 9, 0, 0).single().unwrap()
            ))
        );
    }

    #[test]
    fn parse_ls_reads_a_busybox_style_listing() {
        // BusyBox's own plain `ls -l` (no `--full-time`): same column
        // layout as POSIX, just different padding.
        let text = "drwxr-xr-x    2 1000     1000          4096 Jan 15 09:47 docs\n\
-rw-r--r--    1 1000     1000           220 Jan 15 09:47 notes.txt\n";
        let now = SystemTime::from(Utc.with_ymd_and_hms(2024, 6, 1, 0, 0, 0).single().unwrap());
        let listing = parse_ls_at(text, now);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "docs");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
        assert_eq!(listing.entries[1].name, "notes.txt");
        assert_eq!(listing.entries[1].meta.size, 220);
    }

    #[test]
    fn parse_ls_reads_a_busybox_full_time_listing_without_fractional_seconds() {
        // Q225/DESIGN.md: "`--full-time` gives exact times on GNU AND
        // BusyBox `ls`" - BusyBox's own `--full-time` output has no
        // fractional-seconds part at all (`HH:MM:SS +ZZZZ`, never
        // `HH:MM:SS.NNNNNNNNN +ZZZZ`).
        let text =
            "-rw-r--r--    1 1000     1000           220 2024-01-15 09:47:00 +0000 notes.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "notes.txt");
        assert_eq!(listing.entries[0].meta.size, 220);
        assert_eq!(
            listing.entries[0].meta.modified,
            Some(SystemTime::from(
                Utc.with_ymd_and_hms(2024, 1, 15, 9, 47, 0)
                    .single()
                    .unwrap()
            ))
        );
    }

    #[test]
    fn parse_ls_reads_a_macos_bsd_style_listing() {
        // BSD/macOS `ls -l`: again the same layout, with its own
        // (narrower) padding.
        let text = "drwxr-xr-x  2 1000  1000   4096 Jan 15 09:47 docs\n\
-rw-r--r--  1 1000  1000    220 Jan 15 09:47 notes.txt\n";
        let now = SystemTime::from(Utc.with_ymd_and_hms(2024, 6, 1, 0, 0, 0).single().unwrap());
        let listing = parse_ls_at(text, now);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "docs");
        assert_eq!(listing.entries[1].name, "notes.txt");
        assert_eq!(listing.entries[1].meta.size, 220);
    }

    // ---- total / . / .. / names with spaces / line-break skip ---------

    #[test]
    fn parse_ls_drops_total_dot_and_dotdot_without_counting_them_as_skipped() {
        let text = "total 12\n\
drwxr-xr-x 2 0 0 4096 2024-01-15 09:47:00.000000000 +0000 .\n\
drwxr-xr-x 2 0 0 4096 2024-01-15 09:47:00.000000000 +0000 ..\n\
-rw-r--r-- 1 0 0  220 2024-01-15 09:47:00.000000000 +0000 notes.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "notes.txt");
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.skipped_kind, SkipKind::None);
    }

    #[test]
    fn parse_ls_keeps_an_embedded_space_in_a_name() {
        let text = "-rw-r--r-- 1 0 0 220 2024-01-15 09:47:00.000000000 +0000 my notes file.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "my notes file.txt");
    }

    #[test]
    fn parse_ls_skips_a_name_with_a_line_break_and_counts_it() {
        // The second line is what a line-break-containing name does to its
        // own row: it looks like garbage (no columns at all), because the
        // real name's text got split across both raw lines.
        let text = "total 8\n\
-rw-r--r-- 1 0 0 220 2024-01-15 09:47:00.000000000 +0000 oops_name_part_one\n\
part_two_after_the_line_break\n\
-rw-r--r-- 1 0 0   5 2024-01-15 09:47:00.000000000 +0000 fine.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "fine.txt");
        assert_eq!(listing.skipped, 1);
        assert_eq!(listing.skipped_kind, SkipKind::LineBreaks);
    }

    // ---- MAJOR M2/M3: broken-link and device-node rows -----------------

    #[test]
    fn parse_ls_reads_a_broken_symlink_row_as_a_broken_link_entry() {
        let text = "total 4\n\
-rw-r--r-- 1 0 0 5 2024-01-15 09:47:00.000000000 +0000 fine.txt\n\
l????????? ? ? ? ? ? broken\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "fine.txt");
        assert_eq!(listing.entries[1].name, "broken");
        assert_eq!(listing.entries[1].meta.kind, RemoteKind::File);
        assert_eq!(listing.entries[1].meta.size, 0);
        assert!(listing.entries[1].meta.is_link);
        assert_eq!(listing.entries[1].meta.modified, None);
        // Not a line-break false positive (MAJOR M3).
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.skipped_kind, SkipKind::None);
    }

    #[test]
    fn parse_ls_reads_a_device_node_row_with_a_major_minor_size() {
        let text = "total 0\n\
brw-rw---- 1 0 6 8, 1 2024-01-15 09:47:00.000000000 +0000 sda1\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "sda1");
        assert_eq!(listing.entries[0].meta.size, 0);
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::File);
    }

    #[test]
    fn parse_ls_an_unparseable_but_row_shaped_line_never_drops_the_valid_row_above_it() {
        // MAJOR M3's own regression: before the fix, a row this parser
        // cannot otherwise make sense of (but which still clearly starts
        // with its own 10-character permission string) was mistaken for a
        // line-break continuation of the PREVIOUS, perfectly valid row -
        // dropping it and miscounting a skip that never happened.
        let text = "total 8\n\
-rw-r--r-- 1 0 0 5 2024-01-15 09:47:00.000000000 +0000 fine.txt\n\
-rw-r--r-- ? ? ? ?            ?            ? some_future_ls_variant_row\n\
-rw-r--r-- 1 0 0 6 2024-01-15 09:47:00.000000000 +0000 fine2.txt\n";
        let listing = parse_ls(text);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "fine.txt");
        assert_eq!(listing.entries[1].name, "fine2.txt");
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.skipped_kind, SkipKind::None);
    }

    // ---- scp_codec round trip, including \x01 and \x02 -----------------

    #[test]
    fn codec_round_trips_create_time_and_leave_dir() {
        let encoded = encode_create(0o644, 1234, "notes.txt");
        assert_eq!(encoded, b"C0644 1234 notes.txt\n");
        let line = std::str::from_utf8(&encoded[..encoded.len() - 1]).unwrap();
        assert_eq!(
            decode_control_line(line).unwrap(),
            ControlLine::Create {
                mode: 0o644,
                size: 1234,
                name: "notes.txt".to_string()
            }
        );

        let encoded_t = encode_time(1_700_000_000, 1_700_000_001);
        assert_eq!(encoded_t, b"T1700000000 0 1700000001 0\n");
        let line_t = std::str::from_utf8(&encoded_t[..encoded_t.len() - 1]).unwrap();
        assert_eq!(
            decode_control_line(line_t).unwrap(),
            ControlLine::Time {
                mtime: 1_700_000_000,
                atime: 1_700_000_001
            }
        );

        assert_eq!(decode_control_line("E").unwrap(), ControlLine::LeaveDir);
    }

    #[test]
    fn codec_round_trips_ok_warning_and_fatal_replies() {
        assert_eq!(decode_reply(&encode_ok()).unwrap(), Reply::Ok);
        assert_eq!(
            decode_reply(&encode_warning("disk quota exceeded")).unwrap(),
            Reply::Warning("disk quota exceeded".to_string())
        );
        assert_eq!(
            decode_reply(&encode_fatal("No such file or directory")).unwrap(),
            Reply::Fatal("No such file or directory".to_string())
        );
    }

    #[test]
    fn map_scp_message_chooses_the_right_remote_error() {
        assert_eq!(
            map_scp_message("No such file or directory"),
            RemoteError::NotFound
        );
        assert_eq!(
            map_scp_message("scp: /x: Permission denied"),
            RemoteError::PermissionDenied("scp: /x: Permission denied".to_string())
        );
        assert_eq!(
            map_scp_message("disk full"),
            RemoteError::Io("disk full".to_string())
        );
    }

    // ---- ScpFs over a fake transport: exact command strings -----------

    struct FakeStream {
        read_data: VecDeque<u8>,
        /// Shared with the owning [`FakeTransport`] (review round 2: a
        /// test needs to inspect this AFTER the `Box<dyn ExecStream>` that
        /// owns the only other handle to it has been consumed/dropped by
        /// production code), so every byte the client ever writes stays
        /// inspectable via [`FakeTransport::written`].
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl Read for FakeStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.read_data.len());
            for slot in buf.iter_mut().take(n) {
                *slot = self.read_data.pop_front().expect("checked len above");
            }
            Ok(n)
        }
    }

    impl Write for FakeStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl ExecStream for FakeStream {
        fn finish(&mut self) -> Result<(i32, Vec<u8>), RemoteError> {
            Ok((0, Vec::new()))
        }
    }

    /// Records every command given to `run`/`stream`, and plays back
    /// scripted responses in order (looping the last one once the script
    /// runs out, so a test that does not care about a later call still
    /// gets SOMETHING sane back rather than a panic).
    struct FakeTransport {
        commands: Mutex<Vec<String>>,
        run_script: Mutex<VecDeque<ExecOutput>>,
        stream_bytes: Mutex<VecDeque<Vec<u8>>>,
        /// Every byte any [`FakeStream`] this transport ever handed out
        /// has been written (review round 2): one shared buffer is enough
        /// since every test using this only ever opens one stream.
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl FakeTransport {
        fn new() -> Self {
            FakeTransport {
                commands: Mutex::new(Vec::new()),
                run_script: Mutex::new(VecDeque::new()),
                stream_bytes: Mutex::new(VecDeque::new()),
                written: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn commands(&self) -> Vec<String> {
            self.commands.lock().unwrap().clone()
        }

        fn written(&self) -> Vec<u8> {
            self.written.lock().unwrap().clone()
        }

        fn push_run(&self, status: i32, stdout: &str, stderr: &str) {
            self.run_script.lock().unwrap().push_back(ExecOutput {
                stdout: stdout.as_bytes().to_vec(),
                stderr: stderr.as_bytes().to_vec(),
                status,
            });
        }

        fn push_stream_bytes(&self, bytes: Vec<u8>) {
            self.stream_bytes.lock().unwrap().push_back(bytes);
        }
    }

    impl ExecTransport for FakeTransport {
        fn run(&self, command: &str) -> Result<ExecOutput, RemoteError> {
            self.commands.lock().unwrap().push(command.to_string());
            let mut script = self.run_script.lock().unwrap();
            if let Some(out) = script.pop_front() {
                Ok(out)
            } else {
                Ok(ExecOutput {
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    status: 0,
                })
            }
        }

        fn stream(&self, command: &str) -> Result<Box<dyn ExecStream>, RemoteError> {
            self.commands.lock().unwrap().push(command.to_string());
            let bytes = self
                .stream_bytes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default();
            Ok(Box::new(FakeStream {
                read_data: VecDeque::from(bytes),
                written: self.written.clone(),
            }))
        }
    }

    fn fs_over(transport: Arc<FakeTransport>) -> ScpFs {
        ScpFs::new(transport)
    }

    #[test]
    fn mkdir_issues_exactly_the_expected_command() {
        let transport = Arc::new(FakeTransport::new());
        let fs = fs_over(transport.clone());
        let _ = fs.mkdir(&RemotePath::root().child("new dir"));
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C mkdir -- '/new dir'".to_string()]
        );
    }

    #[test]
    fn remove_file_issues_rm_f() {
        let transport = Arc::new(FakeTransport::new());
        let fs = fs_over(transport.clone());
        let _ = fs.remove_file(&RemotePath::root().child("a.txt"));
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C rm -f -- '/a.txt'".to_string()]
        );
    }

    #[test]
    fn remove_tree_issues_rm_rf() {
        let transport = Arc::new(FakeTransport::new());
        let fs = fs_over(transport.clone());
        let _ = fs.remove_tree(&RemotePath::root().child("dir"));
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C rm -rf -- '/dir'".to_string()]
        );
    }

    #[test]
    fn remove_dir_issues_rmdir_not_rm_rf() {
        // MAJOR M1: `remove_dir`'s "already empty" contract relies on this
        // being non-recursive.
        let transport = Arc::new(FakeTransport::new());
        let fs = fs_over(transport.clone());
        let _ = fs.remove_dir(&RemotePath::root().child("dir"));
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C rmdir -- '/dir'".to_string()]
        );
    }

    #[test]
    fn rename_issues_mv_with_both_paths_single_quoted() {
        let transport = Arc::new(FakeTransport::new());
        let fs = fs_over(transport.clone());
        let _ = fs.rename(
            &RemotePath::root().child("old.txt"),
            &RemotePath::root().child("new.txt"),
        );
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C mv -- '/old.txt' '/new.txt'".to_string()]
        );
    }

    #[test]
    fn open_read_issues_scp_f() {
        let transport = Arc::new(FakeTransport::new());
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&encode_create(0o644, 5, "file.txt"));
        bytes.extend_from_slice(b"hello");
        bytes.push(0);
        transport.push_stream_bytes(bytes);
        let fs = fs_over(transport.clone());

        let mut reader = fs.open_read(&RemotePath::root().child("file.txt")).unwrap();
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"hello");
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C scp -f -- '/file.txt'".to_string()]
        );
        // Review round 2: the client must send exactly 3 acks here - the
        // initial `\0`, the ack for the `C` record, and the final ack
        // after reading the trailing status byte - no more, no fewer.
        // Without this assertion, a client that never sent its own
        // trailing `\0` at all would still pass.
        assert_eq!(transport.written(), vec![0, 0, 0]);
    }

    #[test]
    fn open_read_acks_a_time_record_before_the_create_record() {
        // Review round 2: a dedicated unit-test-level check (not just the
        // loopback integration test) that BLOCKER B3's per-record acking
        // also covers an optional `T` record on the download side, not
        // only `C` - one more ack than `open_read_issues_scp_f` above.
        let transport = Arc::new(FakeTransport::new());
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&encode_time(1_700_000_000, 1_700_000_000));
        bytes.extend_from_slice(&encode_create(0o644, 5, "file.txt"));
        bytes.extend_from_slice(b"hello");
        bytes.push(0);
        transport.push_stream_bytes(bytes);
        let fs = fs_over(transport.clone());

        let mut reader = fs.open_read(&RemotePath::root().child("file.txt")).unwrap();
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"hello");
        // 4 acks: the initial `\0`, the ack for `T`, the ack for `C`, and
        // the final ack.
        assert_eq!(transport.written(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn create_issues_scp_t_p() {
        let transport = Arc::new(FakeTransport::new());
        // Acks for: the initial wait, the T ack, and the C ack, plus the
        // final ack read by `finish`.
        transport.push_stream_bytes(vec![0, 0, 0, 0]);
        let fs = fs_over(transport.clone());

        let mut writer = fs
            .create(
                &RemotePath::root().child("file.txt"),
                5,
                Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            )
            .unwrap();
        writer.write_all(b"hello").unwrap();
        writer.finish().unwrap();

        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C scp -t -p -- '/file.txt'".to_string()]
        );
        // Review round 2: assert the EXACT bytes the client sends - the
        // `T` record, the `C` record, the raw file data, and the final
        // `\0` - not just that something was written.
        let mut expected = Vec::new();
        expected.extend_from_slice(&encode_time(1_700_000_000, 1_700_000_000));
        expected.extend_from_slice(&encode_create(0o644, 5, "file.txt"));
        expected.extend_from_slice(b"hello");
        expected.push(0);
        assert_eq!(transport.written(), expected);
    }

    #[test]
    fn exit_127_gives_shell_missing() {
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(127, "", "bash: mkdir: command not found");
        let fs = fs_over(transport.clone());
        let err = fs
            .mkdir(&RemotePath::root().child("x"))
            .expect_err("exit 127 must be reported as ShellMissing");
        assert!(matches!(err, RemoteError::ShellMissing(_)), "got {err:?}");
    }

    // ---- The --full-time fallback, remembered per session -------------

    #[test]
    fn list_falls_back_to_plain_ls_once_per_session_after_an_option_error() {
        let transport = Arc::new(FakeTransport::new());
        // First `list`: --full-time fails with an option error, so the
        // fallback form is tried and succeeds.
        transport.push_run(2, "", "ls: unrecognized option '--full-time'");
        transport.push_run(0, "-rw-r--r-- 1 0 0 1 Jan 15 09:47 a.txt\n", "");
        // Second `list` (same `fs`): must go STRAIGHT to the fallback
        // form - only one `run` call, not two.
        transport.push_run(0, "-rw-r--r-- 1 0 0 1 Jan 15 09:47 b.txt\n", "");
        let fs = fs_over(transport.clone());

        let first = fs.list(&RemotePath::root()).unwrap();
        assert_eq!(first.entries[0].name, "a.txt");
        let second = fs.list(&RemotePath::root()).unwrap();
        assert_eq!(second.entries[0].name, "b.txt");

        assert_eq!(
            transport.commands(),
            vec![
                "LC_ALL=C ls -lanL --full-time -- '/'".to_string(),
                "LC_ALL=C ls -lanL -- '/'".to_string(),
                "LC_ALL=C ls -lanL -- '/'".to_string(),
            ]
        );
    }

    #[test]
    fn full_time_fallback_is_not_triggered_by_an_unrelated_option_shaped_stderr() {
        // MINOR 1: a failure whose stderr happens to contain the word
        // "option" for an unrelated reason (here: the path itself) must
        // NOT be read as "the server doesn't support --full-time" - that
        // would wrongly turn the fallback on for the rest of the session.
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            2,
            "",
            "ls: cannot access '/the option file.txt': No such file or directory",
        );
        let fs = fs_over(transport.clone());
        let err = fs
            .list(&RemotePath::root().child("the option file.txt"))
            .expect_err("a missing path must fail, not silently list nothing");
        assert_eq!(err, RemoteError::NotFound, "got {err:?}");

        // A SECOND call must still try `--full-time` again - the fallback
        // was never actually triggered.
        transport.push_run(0, "-rw-r--r-- 1 0 0 1 Jan 15 09:47 a.txt\n", "");
        let _ = fs.list(&RemotePath::root());
        assert_eq!(
            transport.commands(),
            vec![
                "LC_ALL=C ls -lanL --full-time -- '/the option file.txt'".to_string(),
                "LC_ALL=C ls -lanL --full-time -- '/'".to_string(),
            ]
        );
    }

    #[test]
    fn not_found_substring_elsewhere_in_stderr_does_not_misfire_as_shell_missing() {
        // MINOR 2: a path literally named "not found.txt" failing with an
        // unrelated permission error must not be misread as `ShellMissing`
        // just because the substring "not found" appears somewhere in
        // stderr - only exit 127, or a `: command not found`/`: not found`
        // suffix on stderr's OWN last line, counts.
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            1,
            "",
            "rm: cannot remove 'not found.txt': Permission denied",
        );
        let fs = fs_over(transport.clone());
        let err = fs
            .remove_file(&RemotePath::root().child("not found.txt"))
            .expect_err("a permission failure must still fail");
        assert!(
            matches!(err, RemoteError::PermissionDenied(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn list_succeeds_despite_exit_1_from_a_dangling_symlink() {
        // MAJOR M2: GNU `ls -lanL` exits 1 (not 0) when a folder contains a
        // dangling symlink, while still printing every row it could read.
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            1,
            "-rw-r--r-- 1 0 0 5 2024-01-15 09:47:00.000000000 +0000 fine.txt\n\
l????????? ? ? ? ? ? broken\n",
            "ls: cannot access 'broken': No such file or directory",
        );
        let fs = fs_over(transport.clone());
        let listing = fs
            .list(&RemotePath::root())
            .expect("a dangling symlink must not fail the whole listing");
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "fine.txt");
        assert_eq!(listing.entries[1].name, "broken");
        assert!(listing.entries[1].meta.is_link);
    }

    // ---- stat/lstat over a fake transport -------------------------------

    #[test]
    fn stat_reads_a_regular_file_via_ls_d() {
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            0,
            "-rw-r--r-- 1 0 0 220 2024-01-15 09:47:00.000000000 +0000 notes.txt\n",
            "",
        );
        let fs = fs_over(transport.clone());
        let meta = fs
            .stat(&RemotePath::root().child("notes.txt"))
            .unwrap()
            .unwrap();
        assert_eq!(meta.kind, RemoteKind::File);
        assert_eq!(meta.size, 220);
        assert!(!meta.is_link);
        assert_eq!(
            transport.commands(),
            vec!["LC_ALL=C ls -lanLd --full-time -- '/notes.txt'".to_string()]
        );
    }

    #[test]
    fn stat_of_a_missing_path_is_ok_none() {
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            2,
            "",
            "ls: cannot access '/missing.txt': No such file or directory",
        );
        let fs = fs_over(transport.clone());
        assert_eq!(
            fs.stat(&RemotePath::root().child("missing.txt")).unwrap(),
            None
        );
    }

    #[test]
    fn lstat_of_a_symlink_follows_once_to_report_the_target() {
        let transport = Arc::new(FakeTransport::new());
        // lstat's own un-dereferenced row: a symlink.
        transport.push_run(
            0,
            "lrwxrwxrwx 1 0 0 11 2024-01-15 09:47:00.000000000 +0000 link\n",
            "",
        );
        // The follow-up, dereferencing `stat` call reports the target: a
        // regular file.
        transport.push_run(
            0,
            "-rw-r--r-- 1 0 0 5 2024-01-15 09:47:00.000000000 +0000 link\n",
            "",
        );
        let fs = fs_over(transport.clone());
        let meta = fs
            .lstat(&RemotePath::root().child("link"))
            .unwrap()
            .unwrap();
        assert!(meta.is_link);
        assert_eq!(meta.kind, RemoteKind::File);
        assert_eq!(meta.size, 5);
        assert_eq!(
            transport.commands(),
            vec![
                "LC_ALL=C ls -land --full-time -- '/link'".to_string(),
                "LC_ALL=C ls -lanLd --full-time -- '/link'".to_string(),
            ]
        );
    }

    #[test]
    fn lstat_of_a_broken_symlink_falls_back_to_the_link_s_own_date() {
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            0,
            "lrwxrwxrwx 1 0 0 11 2024-01-15 09:47:00.000000000 +0000 broken\n",
            "",
        );
        // The follow-up `stat` fails: the target is missing.
        transport.push_run(
            2,
            "",
            "ls: cannot access '/broken': No such file or directory",
        );
        let fs = fs_over(transport.clone());
        let meta = fs
            .lstat(&RemotePath::root().child("broken"))
            .unwrap()
            .unwrap();
        assert!(meta.is_link);
        assert_eq!(meta.kind, RemoteKind::File);
        assert_eq!(meta.size, 0);
        assert!(meta.modified.is_some());
    }

    #[test]
    fn lstat_of_a_missing_path_is_ok_none() {
        let transport = Arc::new(FakeTransport::new());
        transport.push_run(
            2,
            "",
            "ls: cannot access '/missing.txt': No such file or directory",
        );
        let fs = fs_over(transport.clone());
        assert_eq!(
            fs.lstat(&RemotePath::root().child("missing.txt")).unwrap(),
            None
        );
    }
}
