//! The 7z backend (Q211, T182): [`read_members`] and [`extract_members`],
//! wired into `archive/mod.rs`'s dispatch for [`super::ArchiveFormat::SevenZ`].
//!
//! Built on `sevenz-rust2` (Q211's checklist, recorded in the programmer
//! report for T182): a maintained, pure-Rust continuation of the
//! unmaintained `sevenz-rust`, with `default-features = false` plus only the
//! decoders this app needs (`aes256`, `bzip2`, `deflate`, `ppmd` - Copy,
//! LZMA, LZMA2, the BCJ filters and Delta are always compiled in). The
//! `aes256` feature is not for decrypting anything (no password is ever
//! supplied, Q213) - it is what turns an encrypted header or member into the
//! crate's own distinguishable `Error::PasswordRequired`, which
//! [`map_open_error`]/[`TerminalFailure::from_sv_error`] use to tell
//! "encrypted" apart from "damaged"/"unsupported" (Q211's checklist point
//! 5). Without it, the same archives would instead fail with
//! `Error::UnsupportedCompressionMethod("AES256_SHA256")`, indistinguishable
//! from a genuinely unsupported codec.
//!
//! [`read_members`] only ever reads the archive's header (`Archive::read_*`),
//! never a member's content, so listing never decompresses anything (Q211's
//! checklist point 3). [`extract_members`] drives the crate's own
//! [`BlockDecoder`] one solid block at a time, in block order - required for
//! correct decoding, since LZMA2/PPMd state is sequential across a whole
//! block - skipping (not writing) any entry that is not `wanted`, and
//! stopping (without decoding the rest of the current block, let alone any
//! later one) as soon as every `wanted` member has been found or `visit`
//! asks to stop (Q211's checklist point 4). A block that holds no `wanted`
//! member at all is never decoded in the first place (not even partially) -
//! its span is read from the crate's own [`BlockDecoder::entries`], which
//! costs nothing beyond the header already parsed at open time - and a block
//! that does hold one stops being decoded the moment its own last wanted
//! entry has been handled, rather than continuing through to that block's
//! true end (T182's review, MAJOR 1). A block-level decode failure (a
//! checksum mismatch, an unsupported codec, ...) is reported to every
//! *still-wanted* member inside that one block, and that one block only -
//! never to a member in a different block, including one already decoded or
//! one not yet reached (T182's review, MAJOR 1/2): combined with the
//! skip-if-nothing-wanted rule above, a damaged or unsupported block that the
//! job never actually needed can never fail a member it was never going to
//! touch.
//!
//! Neither function recurses over anything the archive declares (there is no
//! tree to walk here - `ArchiveIndex` builds that from the flat `RawMember`
//! list this module returns), and every size this module reads from the
//! archive header goes through `sevenz-rust2`'s own bounded parsing (checked
//! arithmetic, `bounded_count`, `MaxMemLimited`) before anything is
//! allocated - this module adds `MEMORY_LIMIT_KB` as a further cap on top,
//! so a header declaring a huge LZMA/PPMd dictionary cannot force a huge
//! allocation before a single byte of real content is read.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, SystemTime};

use sevenz_rust2::{Archive, BlockDecoder, Error as SvError, NtTime, Password};

use super::{ArchiveError, ArchiveFormat, RawMember};

/// Upper bound (in KiB) on the memory `sevenz-rust2` may commit to a single
/// decoder's dictionary/model, independently for the header and for each
/// block. An archive's own declared dictionary size is otherwise unbounded
/// attacker-controlled input (Q211's checklist, and this module's own
/// "never trust a declared size without a bound" bar) - 1 GiB is generous
/// for any real archive while still refusing a tiny file that declares an
/// enormous dictionary.
const MEMORY_LIMIT_KB: usize = 1 << 20;

/// F40's "Opens `file` read-only, reads the whole index, closes the file"
/// contract ([`super::read_index`]), for a 7z archive: header-only, without
/// decompressing any member's content (Q211's checklist point 3).
/// `RawMember::index` is each entry's position in `Archive::files` - the
/// archive's own order, and also what [`extract_members`] expects in
/// `wanted`.
pub fn read_members(file: &Path) -> Result<Vec<RawMember>, ArchiveError> {
    let mut source = File::open(file)?;
    let archive = Archive::read_with_memory_limit(&mut source, &Password::empty(), MEMORY_LIMIT_KB)
        .map_err(map_open_error)?;
    Ok(archive
        .files
        .iter()
        .enumerate()
        .map(|(index, entry)| RawMember {
            index,
            name: entry.name.clone(),
            is_dir: entry.is_directory,
            size: entry.size,
            // Q217: a 7z member's time is its UTC modification FILETIME,
            // when present.
            modified: entry
                .has_last_modified_date
                .then(|| nt_time_to_system_time(entry.last_modified_date))
                .flatten(),
            // Cheap per the archive's own metadata (which block, if any,
            // owns this entry, and whether that block uses the AES256
            // coder) - no decoding needed, so listing stays O(header size).
            // `is_file_encrypted` alone is not enough: per its own doc
            // comment, it reports `true` for *any* entry whose index falls
            // within an AES-encrypted block's span, including a streamless
            // one (a directory or a genuinely empty file) that carries no
            // real data to decrypt at all - gating on `has_stream` first
            // keeps those from being wrongly flagged (T182's review, MINOR
            // 5).
            encrypted: entry.has_stream && archive.is_file_encrypted(index),
            // A 7z anti-item: never listed at all (`RawMember::skip`'s own
            // doc), regardless of its other fields.
            skip: entry.is_anti_item,
        })
        .collect())
}

/// Maps a `sevenz-rust2` error from opening/reading the archive header to
/// F40.12's texts. `PasswordRequired` here specifically means the *header*
/// needed a password to decode - [`super::ArchiveError::EncryptedHeader`],
/// never [`super::ArchiveError::Encrypted`] (that is a per-*member* error,
/// only ever produced while streaming in [`extract_members`]).
fn map_open_error(e: SvError) -> ArchiveError {
    match e {
        SvError::PasswordRequired => ArchiveError::EncryptedHeader,
        // A truncated/malformed header can surface as a plain `io::Error`
        // (e.g. `UnexpectedEof` reading the 6-byte magic number) rather than
        // one of the dedicated parse-error variants below - the same
        // [`is_damaged_io_error`] check used in [`TerminalFailure::
        // from_sv_error`] tells that apart from a genuine OS/filesystem
        // failure (no real OS error code means the archive's own data is
        // bad, not the read itself), so only the latter still becomes
        // `ArchiveError::Io`.
        SvError::Io(io_err, _)
        | SvError::FileOpen(io_err, _)
        | SvError::MaybeBadPassword(io_err) => {
            if is_damaged_io_error(&io_err) {
                ArchiveError::Invalid(ArchiveFormat::SevenZ)
            } else {
                ArchiveError::Io(io_err)
            }
        }
        // Every other variant (bad signature, bad/unsupported header
        // encoding, checksum mismatches, malformed structure, ...) means
        // the file isn't a readable 7z archive - F40.12's `Invalid` bucket.
        _ => ArchiveError::Invalid(ArchiveFormat::SevenZ),
    }
}

/// Converts a 7z member's raw UTC FILETIME to a `SystemTime`, without
/// trusting the archive-declared value to be in `SystemTime`'s representable
/// range: `sevenz_rust2::NtTime`'s own `From<NtTime> for SystemTime` panics
/// out of range (its own doc says so), which a crafted archive could trigger
/// on purpose. This redoes the same arithmetic with checked operations only,
/// returning `None` instead of panicking for a value that doesn't fit -
/// matching Q217's own "no time" fallback for a Zip member's invalid/zero
/// DOS time.
fn nt_time_to_system_time(time: NtTime) -> Option<SystemTime> {
    const TICKS_PER_SEC: u64 = 10_000_000;
    // 100ns ticks between the FILETIME epoch (1601-01-01) and the Unix epoch
    // (1970-01-01): 11_644_473_600 seconds.
    const UNIX_EPOCH_TICKS: u64 = 11_644_473_600 * TICKS_PER_SEC;
    let ticks: u64 = time.into();
    if ticks >= UNIX_EPOCH_TICKS {
        let delta = ticks - UNIX_EPOCH_TICKS;
        let duration = Duration::new(
            delta / TICKS_PER_SEC,
            ((delta % TICKS_PER_SEC) * 100) as u32,
        );
        SystemTime::UNIX_EPOCH.checked_add(duration)
    } else {
        let delta = UNIX_EPOCH_TICKS - ticks;
        let duration = Duration::new(
            delta / TICKS_PER_SEC,
            ((delta % TICKS_PER_SEC) * 100) as u32,
        );
        SystemTime::UNIX_EPOCH.checked_sub(duration)
    }
}

/// What [`decode_block`] found once a block's own run finished.
enum BlockOutcome {
    /// The block is done; move on to whatever comes next in the archive.
    Continue,
    /// Every `wanted` member has now been found, or `visit` itself asked to
    /// stop (`Ok(false)`) - the whole [`extract_members`] call is done.
    Stop,
}

/// A block-level failure `sevenz-rust2` could not recover from, reduced to
/// just enough to build a fresh [`ArchiveError`] more than once (F40.12: "a
/// failure the reader cannot recover from ... gives that same error to every
/// remaining file of the job" - as narrowed by T182's review, MAJOR 1/2, that
/// "job" is now just the one block that actually failed, never the whole
/// call - see [`extract_members`]'s own doc comment). `ArchiveError` itself
/// cannot be `Clone` (it wraps `std::io::Error`, which isn't), so this stores
/// the pieces needed to rebuild an equivalent one on demand instead.
enum TerminalFailure {
    Io {
        raw_os_error: Option<i32>,
        kind: io::ErrorKind,
        message: String,
    },
    Encrypted,
    Unsupported(String),
    Damaged,
}

/// True for an `io::Error` that represents the *archive's own data* being
/// bad, rather than a real OS/filesystem failure reading it - T182's review,
/// MAJOR 2a. Two cases:
/// - `sevenz-rust2`'s own checksum-verification failure, looked up via
///   `io::Error::get_ref`'s downcast: the crate raises it as
///   `io::Error::other(Error::ChecksumVerificationFailed)`, which by the time
///   it reaches this module has already been re-wrapped as `SvError::Io(e,
///   "")` with an empty context string, indistinguishable by shape alone
///   from any other I/O failure - matching on the *inner* error this way is
///   the only way to recover which one it actually was.
/// - More generally, any other `io::Error` with no real OS error code
///   (`raw_os_error() == None`): every other synthetic error
///   `sevenz-rust2` raises while decoding a block - a declared size that
///   doesn't match what was actually decoded, EOF before a declared size was
///   reached, ... - is built the same way (`io::Error::new`/`io::Error::
///   other`, never `io::Error::from_raw_os_error`), so this one check covers
///   them all without needing a name for each. A genuine filesystem failure
///   (the archive file itself going away, being denied, a real disk error)
///   always carries a real OS error code, so this never misclassifies one of
///   those as `Damaged`.
fn is_damaged_io_error(e: &io::Error) -> bool {
    if matches!(
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<SvError>()),
        Some(SvError::ChecksumVerificationFailed)
    ) {
        return true;
    }
    e.raw_os_error().is_none()
}

impl TerminalFailure {
    /// Classifies a `sevenz-rust2` error raised while decoding a block
    /// (never while merely opening the archive - see [`map_open_error`] for
    /// that). `PasswordRequired` here means *this* block's own content
    /// needs a password - a per-member [`ArchiveError::Encrypted`], not
    /// [`ArchiveError::EncryptedHeader`] (the archive was already listed
    /// successfully, so its header was readable).
    fn from_sv_error(e: SvError) -> Self {
        match e {
            SvError::PasswordRequired => TerminalFailure::Encrypted,
            SvError::ChecksumVerificationFailed => TerminalFailure::Damaged,
            SvError::UnsupportedCompressionMethod(name) => TerminalFailure::Unsupported(name),
            // A real archive can legitimately declare an LZMA/PPMd
            // dictionary bigger than this module's own 1 GiB
            // `MEMORY_LIMIT_KB` bound (7-Zip allows this on 64-bit systems) -
            // that is "too demanding for us to handle", not "damaged"
            // (T182's review, MINOR 4). The open-time use of this same
            // variant (`map_open_error`) is deliberately left mapped to
            // `Invalid` instead; this arm only ever applies here, while
            // decoding a block's content.
            SvError::MaxMemLimited { .. } => {
                TerminalFailure::Unsupported("decoder needs more than 1 GiB of memory".to_string())
            }
            SvError::Io(io_err, _) if is_damaged_io_error(&io_err) => TerminalFailure::Damaged,
            SvError::Io(io_err, _)
            | SvError::FileOpen(io_err, _)
            | SvError::MaybeBadPassword(io_err) => TerminalFailure::Io {
                raw_os_error: io_err.raw_os_error(),
                kind: io_err.kind(),
                message: io_err.to_string(),
            },
            // Every other variant (malformed block/stream structure, ...)
            // means this part of the archive is unreadable - F40.12 has no
            // dedicated text for that beyond "damaged", the closest existing
            // bucket.
            _ => TerminalFailure::Damaged,
        }
    }

    fn to_archive_error(&self) -> ArchiveError {
        match self {
            TerminalFailure::Io {
                raw_os_error: Some(code),
                ..
            } => ArchiveError::Io(io::Error::from_raw_os_error(*code)),
            TerminalFailure::Io { kind, message, .. } => {
                ArchiveError::Io(io::Error::new(*kind, message.clone()))
            }
            TerminalFailure::Encrypted => ArchiveError::Encrypted,
            TerminalFailure::Unsupported(name) => ArchiveError::Unsupported(name.clone()),
            TerminalFailure::Damaged => ArchiveError::Damaged,
        }
    }
}

/// Wraps the reader `visit` is handed for one entry, so a later `Err` from
/// `visit` can be told apart by *source* (the crate's own decode stream
/// failing to produce this entry's bytes - a checksum mismatch, or any other
/// block-decode failure, [`is_damaged_io_error`]) from *destination*
/// (whatever `visit` itself does with the bytes once read - a write failure,
/// a cancellation) - mirroring the Zip backend's own `TrackedReader`
/// (`zip.rs`) and the shared `extract_members` contract it and this module
/// now both follow (`super::extract_members`'s own doc comment, T182's
/// review MAJOR 2). Records only the first `read` failure that actually came
/// from `inner` (there is normally at most one, since `visit` typically
/// stops reading at the first error).
struct TrackedReader<'a> {
    inner: &'a mut dyn Read,
    source_failed: &'a mut Option<bool>,
}

impl Read for TrackedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.inner.read(buf) {
            Ok(n) => Ok(n),
            Err(e) => {
                if self.source_failed.is_none() {
                    *self.source_failed = Some(is_damaged_io_error(&e));
                }
                Err(e)
            }
        }
    }
}

/// Decodes one solid block, in one pass, calling `visit` for each of its
/// entries that is still in `remaining` (removing it as it goes) and letting
/// `sevenz-rust2` auto-drain every entry it doesn't read - which is every
/// entry not in `remaining` - without bothering to copy its bytes out. This
/// is what "skips unwanted entries inside a solid block" (Q211's checklist
/// point 4) means: the block's bytes still have to be decoded in order (a
/// solid block's LZMA2/PPMd state depends on everything before the point
/// read so far), but nothing is written or returned for an entry nobody
/// asked for. Once every wanted entry in `[start, end)` has been handled,
/// decoding stops right there (`EntryDecision::SkipBlock`) rather than
/// continuing through to `end` (T182's review, MAJOR 1) - the caller
/// (`extract_members`) never even calls this function at all for a block
/// whose span holds no wanted entry in the first place.
///
/// `start` is this block's first file index (`archive`'s own order, matching
/// [`RawMember::index`]); entries are visited in that same order, one call
/// per entry, so this can recover each one's true index by counting calls
/// from `start` - `BlockDecoder::entries()`/`for_each_entries` already
/// guarantee that order and that every entry (streamed or not) in the
/// block's span gets exactly one call. `end` is this same block's own
/// exclusive end (`start + block.entries().len()`, computed by the caller
/// before `block` is handed over here) - every index this function ever
/// reports an error for, whether one it decoded itself or one it cascades a
/// block-level failure to, falls inside `[start, end)`, never beyond it
/// (MAJOR 1/2's "scoped to just this one block" requirement). The recovered
/// index is checked against the crate's own entry reference
/// (`std::ptr::eq`) before ever being handed to `visit` - a defensive check
/// against the block/file-index bookkeeping this module replicates
/// ([`extract_members`]'s own doc comment) ever disagreeing with the crate's
/// real iteration order, which "can't happen with the current crate" (T182's
/// review, MINOR 3) but would otherwise risk extracting the wrong file's
/// bytes under another file's name with no indication anything went wrong.
///
/// A failure classified as [`ArchiveError::Damaged`] - whether a genuine
/// checksum mismatch ([`is_damaged_io_error`]) or this index-mismatch
/// safety net - leaves the rest of this block's own decode stream in an
/// unknown state, so it is never resumed: every other still-wanted index in
/// `[start, end)` is reported the same `Damaged` error without attempting to
/// read it. A `visit` failure that is *not* a decode failure (the
/// destination side, not the source) does not poison anything - this
/// function keeps decoding the rest of the block normally, exactly as if
/// `visit` had returned `Ok(true)`.
fn decode_block(
    archive: &Archive,
    block: BlockDecoder<'_, File>,
    start: usize,
    end: usize,
    remaining: &mut BTreeSet<usize>,
    visit: &mut dyn FnMut(usize, &mut dyn Read) -> Result<bool, ArchiveError>,
    on_error: &mut dyn FnMut(usize, ArchiveError),
) -> Result<BlockOutcome, TerminalFailure> {
    struct Run<'a> {
        archive: &'a Archive,
        remaining: &'a mut BTreeSet<usize>,
        visit: &'a mut dyn FnMut(usize, &mut dyn Read) -> Result<bool, ArchiveError>,
        on_error: &'a mut dyn FnMut(usize, ArchiveError),
        end: usize,
        next_index: usize,
        stop: bool,
        damaged_block: bool,
    }

    let mut run = Run {
        archive,
        remaining,
        visit,
        on_error,
        end,
        next_index: start,
        stop: false,
        damaged_block: false,
    };

    let block_result = block.for_each_entries(&mut |entry, reader| -> Result<bool, SvError> {
        let idx = run.next_index;
        run.next_index += 1;

        // MINOR 3's hardening check: `entry` must really be `archive`'s own
        // entry at `idx`, not merely an entry this function *guessed* was at
        // `idx` by counting calls. A mismatch means the replicated
        // block/file-index bookkeeping no longer agrees with the crate's own
        // iteration order - treated as a hard failure for the rest of this
        // block (never a silent, possibly-wrong `visit` call).
        if idx >= run.archive.files.len() || !std::ptr::eq(entry, &run.archive.files[idx]) {
            run.damaged_block = true;
            return Ok(false);
        }

        if run.remaining.remove(&idx) {
            let mut source_failed = None;
            let mut tracked = TrackedReader {
                inner: reader,
                source_failed: &mut source_failed,
            };
            match (run.visit)(idx, &mut tracked as &mut dyn Read) {
                Ok(true) => {}
                Ok(false) => {
                    run.stop = true;
                    return Ok(false);
                }
                Err(e) => {
                    if source_failed == Some(true) {
                        // The crate's own decode stream failed producing
                        // this entry's bytes: this block's state is now
                        // unrecoverable (T182's review, MAJOR 2b). Report
                        // this member now, then abandon the rest of the
                        // block without draining or validating it further -
                        // the caller cascades the same error to every other
                        // still-wanted index in `[start, end)` once this
                        // closure returns.
                        (run.on_error)(idx, ArchiveError::Damaged);
                        run.damaged_block = true;
                        return Ok(false);
                    }
                    // Not a source-side failure: this entry's own bytes were
                    // read successfully, so the block's own decode state is
                    // still good. Per the shared `extract_members` contract
                    // (MAJOR 2c, `super::extract_members`'s own doc
                    // comment), report it like any other per-member error
                    // and keep going.
                    (run.on_error)(idx, e);
                }
            }
        }
        // Not wanted (or just handled above): if nothing still wanted falls
        // inside this block's own remaining span, stop decoding it right
        // here (MAJOR 1) rather than continuing on to `end` for nothing.
        if run.remaining.range(idx + 1..run.end).next().is_none() {
            if run.remaining.is_empty() {
                run.stop = true;
            }
            return Ok(false);
        }
        Ok(true)
    });

    match block_result {
        Ok(_) => {
            if run.damaged_block {
                // Cascade the same failure to every other still-wanted index
                // inside this block's own span - and no other (MAJOR 1
                // already means a block without any wanted index is never
                // reached at all, so there is nothing further to scope this
                // away from).
                let cascade: Vec<usize> = run.remaining.range(start..end).copied().collect();
                for idx in cascade {
                    run.remaining.remove(&idx);
                    (run.on_error)(idx, ArchiveError::Damaged);
                }
            }
            if run.stop {
                Ok(BlockOutcome::Stop)
            } else {
                Ok(BlockOutcome::Continue)
            }
        }
        // A genuine backend decode failure: either the block's own decoder
        // graph could not even be built (`MaxMemLimited`, an unsupported
        // codec) before any entry of this block was ever handed to the
        // closure above, or a wanted entry's own closure call already
        // returned `Ok(true)` and `for_each_entries_with_decision`'s own
        // post-closure drain of that entry's unread remainder then failed (a
        // CRC/LZMA failure in that entry's own tail, in a later unwanted
        // entry it still has to decode through, or the block's final
        // declared-size check). `run.stop`/`run.damaged_block` are never set
        // by returning `Ok(false)` from that closure (`EntryDecision::
        // SkipBlock`'s own doc: unread data is then neither drained nor
        // validated, so `for_each_entries` itself still returns `Ok`), so
        // reaching `Err` here always means one of those two. Either way, the
        // cascade below already correctly reports only the still-wanted
        // indices, leaving any already-delivered entry alone.
        Err(e) => Err(TerminalFailure::from_sv_error(e)),
    }
}

/// Opens `file` read-only and streams the `wanted` members in archive order
/// (Q211's checklist point 4), for a 7z archive.
///
/// Members are grouped by the solid block (if any) that owns them, decoded
/// one block at a time in block order (required for correct solid
/// decoding). A block whose own span ([`BlockDecoder::entries`]) holds no
/// `wanted` index is never decoded at all - not even partially - and a block
/// that does hold one stops being decoded as soon as its own last wanted
/// entry has been handled (T182's review, MAJOR 1; see [`decode_block`]'s
/// own doc comment). Within a block that is decoded, an entry that is not
/// `wanted` is still read through (not written) by the crate itself, since a
/// solid block's LZMA2/PPMd state is sequential - see [`decode_block`]. A
/// streamless entry that belongs to no block (a directory, an anti-item, or
/// a genuinely empty file) is visited directly, with no block to decode.
///
/// A block-level decode failure (a checksum mismatch, an unsupported codec,
/// a memory limit the archive legitimately exceeds, ...) is reported via
/// `on_error` to every still-wanted member inside that one block, and that
/// one block only - never to a member in a different block (T182's review,
/// MAJOR 1/2). Combined with the skip-if-nothing-wanted rule above, a
/// damaged or unsupported block the job never actually needed can never fail
/// a member it was never going to touch.
pub fn extract_members(
    file: &Path,
    wanted: &BTreeSet<usize>,
    visit: &mut dyn FnMut(usize, &mut dyn Read) -> Result<bool, ArchiveError>,
    on_error: &mut dyn FnMut(usize, ArchiveError),
) -> Result<(), ArchiveError> {
    let mut source = File::open(file)?;
    let archive = Archive::read_with_memory_limit(&mut source, &Password::empty(), MEMORY_LIMIT_KB)
        .map_err(map_open_error)?;
    let password = Password::empty();

    let file_block_index = &archive.stream_map.file_block_index;
    let total_files = archive.files.len();

    let mut remaining: BTreeSet<usize> = wanted
        .iter()
        .copied()
        .filter(|idx| *idx < total_files)
        .collect();

    let mut i = 0usize;
    while i < total_files && !remaining.is_empty() {
        let advance_to = match file_block_index[i] {
            Some(b) if archive.stream_map.block_first_file_index[b] == i => {
                let block = BlockDecoder::new_with_memory_limit(
                    1,
                    MEMORY_LIMIT_KB,
                    b,
                    &archive,
                    &password,
                    &mut source,
                );
                // `BlockDecoder::entries()` is the crate's own public,
                // already-correct span for this block - simpler and more
                // robust than this module separately reconstructing it from
                // `file_block_index` (T182's review, MINOR 3). A declared
                // span that doesn't move `i` forward would spin forever;
                // never trust it without a floor (the only place such a
                // span is used to drive this loop).
                let end = (i + block.entries().len()).max(i + 1);
                if remaining.range(i..end).next().is_none() {
                    // MAJOR 1: nothing in this block is wanted - never
                    // decode it at all, whether it is healthy, damaged,
                    // encrypted or simply unsupported.
                    end
                } else {
                    match decode_block(&archive, block, i, end, &mut remaining, visit, on_error) {
                        Ok(BlockOutcome::Continue) => end,
                        Ok(BlockOutcome::Stop) => return Ok(()),
                        Err(failure) => {
                            // Scoped to just this block's own still-wanted
                            // members (MAJOR 1/2) - a different, healthy
                            // block the job still needs is never touched by
                            // this.
                            let cascade: Vec<usize> = remaining.range(i..end).copied().collect();
                            for idx in cascade {
                                remaining.remove(&idx);
                                on_error(idx, failure.to_archive_error());
                            }
                            end
                        }
                    }
                }
            }
            _ => {
                match file_block_index[i] {
                    None => {
                        if remaining.remove(&i) {
                            let mut empty: &[u8] = &[];
                            match visit(i, &mut empty) {
                                Ok(true) => {}
                                Ok(false) => return Ok(()),
                                // No block, so no source read could ever
                                // fail here - a `visit` error at a
                                // streamless entry can only be the
                                // destination's own (MAJOR 2c's shared
                                // contract, `super::extract_members`'s own
                                // doc comment).
                                Err(e) => on_error(i, e),
                            }
                        }
                    }
                    Some(_) => {
                        // Unexpected: `i` is a mid-block index this loop
                        // never jumps to directly (every jump lands exactly
                        // on either a block's own start or past one
                        // streamless entry) - meaning `block_first_file_
                        // index`/`file_block_index` disagree with each
                        // other. "Can't happen with the current crate"
                        // (T182's review, MINOR 3), but a wanted index must
                        // never silently vanish with no report if it ever
                        // does.
                        if remaining.remove(&i) {
                            on_error(i, ArchiveError::Damaged);
                        }
                    }
                }
                i + 1
            }
        };
        i = advance_to;
    }
    Ok(())
}
