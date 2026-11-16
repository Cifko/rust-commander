//! The Zip backend for F40 (DESIGN.md 5.20, T181): turns the `zip` crate's
//! own types into `archive::mod`'s backend-agnostic [`RawMember`]/
//! [`ArchiveError`] shapes. Q210's crate/feature choice and its pure-Rust
//! check are recorded in `docs/DESIGN.md`; this file only has the
//! reading/extracting logic itself.
//!
//! Both entry points open the file themselves (`read_members` for the
//! central directory, `extract_members` for streaming member data) and never
//! write to it - `ZipArchive::new` only ever takes a [`File`] opened for
//! reading.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

use chrono::{Local, LocalResult, NaiveDate, TimeZone};
use zip::result::ZipError;
use zip::ZipArchive;

use super::{ArchiveError, ArchiveFormat, RawMember};

/// Q217: a Zip member's DOS date-time, taken as local time (not the UTC
/// `zip`/`chrono` feature's own conversion would give, which this crate
/// deliberately does not enable - see Q210's report). `None` when the local
/// time it names does not exist at all (a spring-forward DST gap); an
/// ambiguous local time (a fall-back DST repeat) picks the earlier of the two
/// occurrences, a deterministic tie-break. `dt`'s own date/time fields are
/// already known to form a valid calendar date and time - `zip` only ever
/// hands out a `DateTime` (via `last_modified()`, see [`read_members`] below)
/// after checking that itself - so the two `_opt` calls below only fail
/// (giving `None`, the same "no time" result as any other invalid DOS value)
/// in the one case they still can: a leap second (`second() == 60`), which
/// `NaiveTime` has no representation for.
fn dos_to_system_time(dt: zip::DateTime) -> Option<SystemTime> {
    let date = NaiveDate::from_ymd_opt(dt.year().into(), dt.month().into(), dt.day().into())?;
    let naive = date.and_hms_opt(dt.hour().into(), dt.minute().into(), dt.second().into())?;
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(local) => Some(local.into()),
        LocalResult::Ambiguous(earliest, _latest) => Some(earliest.into()),
        LocalResult::None => None,
    }
}

/// True if `msg` mentions a multi-disk (split) archive, matched
/// case-insensitively so this catches both known spellings `zip` 9.6.0 uses
/// (see [`open_error`]'s own doc comment) without caring which one a future
/// crate version keeps.
fn mentions_multi_disk(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("multi-disk")
}

/// Maps a failure opening the archive itself, or reading its central
/// directory, to F40.12's texts.
///
/// A multi-disk (split) archive has no dedicated error variant in `zip` -
/// there is no substitute for matching on its message text, which is
/// necessarily fragile (a future crate version bump could silently stop
/// matching, which is exactly why `tests/archive.rs`'s
/// `patched_eocd_disk_number_gives_split` patches a real EOCD record's
/// disk-number field directly in the bytes as a regression test, rather than
/// trusting this match in isolation). Two call sites are known, both matched
/// here via [`mentions_multi_disk`]:
/// - `ZipError::InvalidArchive("Multi-disk ZIP files are not supported")`,
///   from `zip`'s `format/find_central_directory.rs` (its EOCD/EOCD64
///   consistency checks, e.g. `eocd.disk_number != 0`) - the call site a
///   real multi-disk EOCD actually hits, since these checks run before
///   central-directory parsing even starts;
/// - `ZipError::UnsupportedArchive("Support for multi-disk files is not
///   implemented")`, from `zip`'s `read/zip_archive.rs`
///   (`read_central_header`'s `dir_info.disk_number !=
///   dir_info.disk_with_central_directory` check) - kept for its original
///   intent even though, per the above, `find_central_directory_end` already
///   rejects any non-zero `disk_number` before `read_central_header` ever
///   runs, making this specific call site unreachable for Zip32 EOCDs:
///   `dir_info.disk_number` is already known to be `0` by the time it would
///   run, so it can never disagree with `dir_info.disk_with_central_directory`
///   (which is independently forced to `0` by that same earlier check). It
///   remains reachable for a Zip64-shaped EOCD: a `disk_number == 0` EOCD
///   whose Zip64 end-of-central-directory locator records a nonzero
///   `disk_with_central_directory`, matching an EOCD64 record's own field, can
///   pass every earlier `find_central_directory` check yet still disagree
///   here.
///
/// Every other failure to parse the file - including every other
/// `UnsupportedArchive`/`InvalidArchive` zip could in principle report -
/// falls back to F40.12's generic "not a valid ZIP archive, or it is
/// damaged" text, since that text does not itself distinguish the many ways
/// `zip` can fail to parse a file.
fn open_error(err: ZipError) -> ArchiveError {
    match err {
        ZipError::Io(e) => ArchiveError::Io(e),
        ZipError::UnsupportedArchive(msg) if mentions_multi_disk(msg) => ArchiveError::Split,
        ZipError::InvalidArchive(msg) if mentions_multi_disk(msg.as_ref()) => ArchiveError::Split,
        _ => ArchiveError::Invalid(ArchiveFormat::Zip),
    }
}

/// Maps a failure opening one specific member's own reader (`by_index`) to
/// F40.12's per-file texts - distinct from [`open_error`], which is only for
/// the whole-archive open/central-directory-read path and uses the generic
/// "not a valid ZIP archive, or it is damaged" text, a text F40.12 does not
/// list among its per-file reasons (MINOR 4 of T181's review). Anything
/// other than a genuine I/O failure here - the member's local header
/// disagreeing with the central directory, or being corrupt itself - is
/// reported as `Damaged`, consistent with "this member's own data couldn't
/// be read correctly".
fn member_open_error(err: ZipError) -> ArchiveError {
    match err {
        ZipError::Io(e) => ArchiveError::Io(e),
        _ => ArchiveError::Damaged,
    }
}

/// Wraps one member's own reader so [`extract_members`] can tell "the
/// problem came from reading/decoding the member's own data" (`zip`'s
/// decoder itself failing, e.g. a checksum mismatch or a corrupt Deflate
/// bitstream) apart from "the problem came from somewhere else" (a `visit`
/// failure on the *destination* side - a write failure, a cancellation -
/// which must pass through unchanged, since that is a later task's concern,
/// not this backend's). Records only the first `read` failure's
/// [`io::ErrorKind`]; later reads (there usually are none, `visit` typically
/// stops at the first error) do not overwrite it.
struct TrackedReader<'a, R> {
    inner: R,
    failed_kind: &'a mut Option<io::ErrorKind>,
}

impl<R: Read> Read for TrackedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.inner.read(buf) {
            Ok(n) => Ok(n),
            Err(e) => {
                if self.failed_kind.is_none() && e.kind() != io::ErrorKind::Interrupted {
                    *self.failed_kind = Some(e.kind());
                }
                Err(e)
            }
        }
    }
}

/// True for an [`io::ErrorKind`] `zip`'s own Deflate/Deflate64 decoders are
/// known to raise for a member whose compressed bytes don't decode to its
/// declared size/checksum - every single-byte corruption the reviewer tried
/// against a real Deflate member's compressed data fell into exactly one of
/// these three kinds (`InvalidData`: a checksum mismatch, or "larger than
/// declared size"; `InvalidInput`: "corrupt deflate stream";
/// `UnexpectedEof`: "incomplete deflate stream") - never a kind that could
/// also plausibly come from a write failure, which is why classification is
/// based on which *side* (source vs destination) actually failed, rather
/// than guessing from the kind alone; see [`TrackedReader`]'s own doc
/// comment.
fn is_decoder_failure_kind(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof
    )
}

/// F40.11/Q212: one [`RawMember`] per central-directory entry, read without
/// decrypting anything - each entry's metadata (including `encrypted`, from
/// its general-purpose bit flags) comes from `ZipArchive::by_index_data`,
/// which never touches a member's compressed bytes at all, encrypted or not.
pub fn read_members(file: &Path) -> Result<Vec<RawMember>, ArchiveError> {
    let handle = File::open(file).map_err(ArchiveError::Io)?;
    let archive = ZipArchive::new(handle).map_err(open_error)?;
    let mut members = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index).map_err(open_error)?;
        // `name()` decodes UTF-8 when the raw bytes are valid UTF-8, CP437
        // otherwise (F40.11) - see that method's own doc comment in `zip`.
        // It can only fail when neither decoding applies, which for CP437
        // (every byte value maps to some character) cannot happen; the
        // lossy fallback here is just so one unreadable name can never fail
        // the whole archive's read.
        let name = entry
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|_| String::from_utf8_lossy(entry.name_raw()).into_owned());
        members.push(RawMember {
            index,
            name,
            is_dir: entry.is_dir(),
            size: entry.size(),
            modified: entry.last_modified().and_then(dos_to_system_time),
            encrypted: entry.encrypted(),
            skip: false,
        });
    }
    Ok(members)
}

/// F40.12: streams the `wanted` members in archive order (`wanted`'s own
/// `BTreeSet` order, which is ascending and so matches the central
/// directory's - archive - order, since [`RawMember::index`] is assigned in
/// that same order by [`read_members`] above). An encrypted or
/// unsupported-method member is reported to `on_error` at once, without ever
/// being read (Q210/F40.12).
///
/// A failure surfacing once `visit` reads the member is told apart by
/// *source* (`zip`'s own decoder - e.g. a checksum mismatch, surfacing only
/// once the final read reaches EOF, or a corrupt Deflate bitstream failing
/// mid-stream) from *destination* (whatever `visit` itself does with the
/// bytes - a write failure, a cancellation): [`TrackedReader`] records
/// whether the member's own reader ever raised an `Err`, and which
/// [`io::ErrorKind`]. If `visit` fails with `ArchiveError::Io` and the
/// tracked reader recorded one of [`is_decoder_failure_kind`]'s kinds, that
/// is reinterpreted as `ArchiveError::Damaged` rather than passed through -
/// so one damaged member never stops the rest of the archive - regardless of
/// which of the several real decoder failure modes `zip` actually raised
/// (T181's review found a single fixed "Invalid checksum" message match, as
/// this used to be, only catches about half of them). Any other `visit`
/// failure (no source-side read ever failed, so the error must be the
/// destination's own) passes through unchanged, exactly as before.
pub fn extract_members(
    file: &Path,
    wanted: &BTreeSet<usize>,
    visit: &mut dyn FnMut(usize, &mut dyn Read) -> Result<bool, ArchiveError>,
    on_error: &mut dyn FnMut(usize, ArchiveError),
) -> Result<(), ArchiveError> {
    let handle = File::open(file).map_err(ArchiveError::Io)?;
    let mut archive = ZipArchive::new(handle).map_err(open_error)?;
    for &index in wanted {
        let Ok(entry) = archive.by_index_data(index) else {
            // The member list was built from this same archive; an index
            // that no longer resolves would mean the file changed under us
            // between the read and the extraction (F40.16). There's no
            // member left to extract, but the caller still needs to know -
            // otherwise a later Copy job could wrongly report this item as
            // completed when the file is actually missing.
            on_error(index, ArchiveError::Damaged);
            continue;
        };
        if entry.encrypted() {
            on_error(index, ArchiveError::Encrypted);
            continue;
        }
        let compression = entry.compression();
        if !zip::SUPPORTED_COMPRESSION_METHODS.contains(&compression) {
            // `Display` gives the method's own name (`CompressionMethod::
            // name_from_u16`, keyed on the method code zip stores - it knows
            // the name of a method this build can't decode, e.g. "Bzip2",
            // not just "Unknown") without matching the deprecated
            // `Unsupported(u16)` variant directly.
            on_error(index, ArchiveError::Unsupported(compression.to_string()));
            continue;
        }
        let reader = match archive.by_index(index) {
            Ok(zf) => zf,
            Err(err) => {
                on_error(index, member_open_error(err));
                continue;
            }
        };
        let mut failed_kind = None;
        let mut tracked = TrackedReader {
            inner: reader,
            failed_kind: &mut failed_kind,
        };
        match visit(index, &mut tracked as &mut dyn Read) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(ArchiveError::Io(_)) if failed_kind.is_some_and(is_decoder_failure_kind) => {
                on_error(index, ArchiveError::Damaged);
            }
            Err(e) => on_error(index, e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tracked_reader_tests {
    use super::*;

    /// Returns `io::ErrorKind::Interrupted` on its first call, then
    /// `io::ErrorKind::InvalidData` (standing in for a real decoder failure)
    /// on every call after that.
    struct FlakyReader {
        calls: u32,
    }

    impl Read for FlakyReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            match self.calls {
                1 => Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "simulated EINTR",
                )),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "simulated decoder failure",
                )),
            }
        }
    }

    /// T181's review (MINOR 1): a real `io::ErrorKind::Interrupted` can
    /// legitimately occur on the member's own reader before a genuine
    /// decoder failure; `Read::read_to_end`'s own default implementation (the
    /// one every `visit` closure in `extract_members`'s own callers uses)
    /// silently retries on `Interrupted` by calling `self.read()` again on
    /// the very same `TrackedReader` instance - so a later, real failure kind
    /// must still end up recorded, not lost behind the earlier `Interrupted`.
    ///
    /// This currently fails: `TrackedReader::read` records only the *first*
    /// error kind it ever sees (`if self.failed_kind.is_none()`), with no
    /// exemption for `Interrupted`, so `failed_kind` ends up `Some(Interrupted)`
    /// instead of `Some(InvalidData)` - which would make `extract_members`
    /// treat a genuinely damaged member as a raw `Io` error instead of
    /// `ArchiveError::Damaged` (`is_decoder_failure_kind` does not list
    /// `Interrupted`). Exercises `TrackedReader` directly, via a mock reader,
    /// since reproducing a real `Interrupted` from inside `zip`'s own Deflate
    /// decoder is not practical.
    #[test]
    fn interrupted_then_real_error_still_records_the_real_kind() {
        let mut failed_kind = None;
        let mut tracked = TrackedReader {
            inner: FlakyReader { calls: 0 },
            failed_kind: &mut failed_kind,
        };
        let mut buf = Vec::new();
        let err = tracked
            .read_to_end(&mut buf)
            .expect_err("the flaky reader never succeeds");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            failed_kind,
            Some(io::ErrorKind::InvalidData),
            "the later genuine decoder failure must be the recorded kind, not the \
             earlier Interrupted that read_to_end's own retry loop silently passed \
             through (T181 review MINOR 1)"
        );
    }
}
