//! Integration tests for the Zip backend (DESIGN.md T181, `archive::zip`):
//! F40.3's listing (Stored and Deflate members, an explicit and an implied
//! folder), a scale sanity check, the F40.12 "not a valid ZIP" error, an
//! encrypted member's flag, every single-byte corruption of a damaged
//! member's compressed data giving its per-member error (the rest of the
//! archive still extracts, in the same pass), a patched EOCD disk-number
//! field giving the split-archive error, and a UTF-8-flagged non-ASCII name
//! round trip.
//!
//! Also the 7z backend (DESIGN.md T182, `archive::sevenz`): F40.3's listing
//! as a *solid* 7z, extracting only a middle member of that solid block (the
//! F40.12 "skip unwanted entries inside a solid block" contract), an empty
//! file and an empty folder round-tripping, the F40.12 "not a valid 7z"
//! error, the two encrypted cases (`EncryptedHeader` and, per member,
//! `Encrypted`), and (T182's review) that a *non-solid* archive's unwanted
//! blocks are genuinely never decoded - correctness (a damaged unwanted
//! block never surfaces) and cost (wanting the last of many blocks must not
//! scale with how many unwanted ones come before it) - plus that a
//! corrupted *wanted* member is reported per-member (`Damaged`) without
//! losing every other wanted member in the same call.
//!
//! Every fixture is a real zip/7z built with the `zip`/`sevenz-rust2` crates'
//! own writers in a tempdir (`[dev-dependencies]` only) - never taken from
//! `reference/` (CLAUDE.md, DESIGN.md 5.20 "Testing").

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use commander::archive::{self, extract, ArchiveError, ArchiveFormat};
use commander::fs::{Entry, EntryKind};
use commander::jobs::{ConflictChoice, JobEvent, JobId, JobOutcome, JobQueue};
use commander::ops::Destination;
use sevenz_rust2::encoder_options::{AesEncoderOptions, PpmdOptions};
use sevenz_rust2::{
    Archive, ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, Password,
    SourceReader,
};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Deterministic, somewhat-compressible filler bytes of exactly `len` bytes.
fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn write_file(zip: &mut ZipWriter<File>, name: &str, method: CompressionMethod, len: usize) {
    let options = SimpleFileOptions::default().compression_method(method);
    zip.start_file(name, options).expect("start_file");
    zip.write_all(&content(len)).expect("write_all");
}

fn entry_named<'a>(entries: &'a [Entry], name: &str) -> &'a Entry {
    entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no entry named {name:?} in {entries:?}"))
}

/// F40's own worked example (DESIGN.md 5.20's table): `readme.txt`, an
/// explicit `docs/` directory entry, `docs/a.txt`, `docs/b.md`,
/// `docs/img/logo.png` (no explicit `docs/img/` entry) and `tools/run.bat`
/// (no explicit `tools/` entry) - Stored and Deflate members mixed, per
/// T181's own task text.
fn build_worked_example(path: &Path) {
    let file = File::create(path).expect("create");
    let mut zip = ZipWriter::new(file);
    write_file(&mut zip, "readme.txt", CompressionMethod::Stored, 120);
    zip.add_directory("docs", SimpleFileOptions::default())
        .expect("add_directory");
    write_file(&mut zip, "docs/a.txt", CompressionMethod::Deflated, 2_048);
    write_file(&mut zip, "docs/b.md", CompressionMethod::Stored, 300);
    write_file(
        &mut zip,
        "docs/img/logo.png",
        CompressionMethod::Deflated,
        5_000,
    );
    write_file(&mut zip, "tools/run.bat", CompressionMethod::Stored, 40);
    zip.finish().expect("finish");
}

#[test]
fn worked_example_lists_as_f40_3() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);

    let index = archive::read_index(&path).expect("read_index must succeed");
    assert_eq!(index.format, ArchiveFormat::Zip);
    assert_eq!(index.file, path);

    let root = index.list(&[]).expect("root listing");
    assert_eq!(root.len(), 4, "{root:?}");
    assert_eq!(root[0].kind, EntryKind::Parent, "Parent row first, F40.3");

    let docs = entry_named(&root, "docs");
    assert_eq!(docs.kind, EntryKind::Dir);
    assert!(docs.modified.is_some(), "docs has its own entry, F40.3");

    let tools = entry_named(&root, "tools");
    assert_eq!(tools.kind, EntryKind::Dir);
    assert_eq!(tools.modified, None, "tools is implied, F40.3");

    let readme = entry_named(&root, "readme.txt");
    assert_eq!(readme.kind, EntryKind::File);
    assert_eq!(readme.size, 120);

    let docs_listing = index.list(&["docs".to_string()]).expect("docs listing");
    assert_eq!(docs_listing.len(), 4, "{docs_listing:?}");
    assert_eq!(docs_listing[0].kind, EntryKind::Parent);
    let img = entry_named(&docs_listing, "img");
    assert_eq!(img.kind, EntryKind::Dir);
    assert_eq!(img.modified, None, "docs/img is implied, F40.3");
    assert_eq!(entry_named(&docs_listing, "a.txt").size, 2_048);
    assert_eq!(entry_named(&docs_listing, "b.md").size, 300);

    // The Stored and Deflate members round-trip to their original bytes
    // through the real extraction path, not just the listing.
    let a_txt = index.member(&["docs".into(), "a.txt".into()]).unwrap();
    let readme_member = index.member(&["readme.txt".into()]).unwrap();
    let wanted: BTreeSet<usize> = [a_txt.member, readme_member.member].into_iter().collect();
    let mut bodies = std::collections::HashMap::new();
    archive::extract_members(
        &path,
        ArchiveFormat::Zip,
        &wanted,
        &mut |idx, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).map_err(ArchiveError::Io)?;
            bodies.insert(idx, buf);
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} failed: {err:?}"),
    )
    .expect("extract_members");
    assert_eq!(bodies[&a_txt.member], content(2_048));
    assert_eq!(bodies[&readme_member.member], content(120));
}

#[test]
fn twenty_thousand_members_indexes_correctly() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("big.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..20_000u32 {
            zip.start_file(format!("f{i:05}.txt"), options)
                .expect("start_file");
            zip.write_all(b"x").expect("write_all");
        }
        zip.finish().expect("finish");
    }

    let index = archive::read_index(&path).expect("read_index must succeed");
    let root = index.list(&[]).expect("root listing");
    // The Parent row plus one row per member, all flat at the root.
    assert_eq!(root.len(), 20_001, "{}", root.len());
    assert_eq!(entry_named(&root, "f00000.txt").size, 1);
    assert_eq!(entry_named(&root, "f19999.txt").size, 1);
}

#[test]
fn non_zip_file_gives_invalid_with_exact_reason() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("x.zip");
    fs::write(&path, b"this is not a zip file, just some arbitrary bytes").expect("write");

    let err = archive::read_index(&path).expect_err("must fail to read");
    assert!(
        matches!(err, ArchiveError::Invalid(ArchiveFormat::Zip)),
        "{err:?}"
    );
    assert_eq!(
        err.reason(),
        "the file is not a valid ZIP archive, or it is damaged"
    );
}

/// Sets general-purpose bit 0 (encrypted) in both the local file header and
/// the central directory header of the archive's one entry - `zip`'s own
/// test suite uses the same direct byte-patching technique (see
/// `archive_with_unflagged_name` in its `write.rs` tests) for cases its
/// writer feature set can't produce on its own, which this crate's chosen
/// feature set (Q210: no `aes-crypto`) can't either.
fn patch_encrypted_flag(bytes: &mut [u8]) {
    const LOCAL_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
    const CENTRAL_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    let local = bytes
        .windows(4)
        .position(|w| w == LOCAL_SIG)
        .expect("local file header signature");
    bytes[local + 6] |= 0x01;
    let central = bytes
        .windows(4)
        .position(|w| w == CENTRAL_SIG)
        .expect("central directory header signature");
    bytes[central + 8] |= 0x01;
}

#[test]
fn encrypted_member_is_listed_with_encrypted_flag() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("enc.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "secret.txt", CompressionMethod::Stored, 16);
        zip.finish().expect("finish");
    }
    let mut bytes = fs::read(&path).expect("read");
    patch_encrypted_flag(&mut bytes);
    fs::write(&path, &bytes).expect("rewrite with the encrypted flag set");

    let index = archive::read_index(&path).expect("read_index must still list it");
    let root = index.list(&[]).expect("root listing");
    assert_eq!(entry_named(&root, "secret.txt").kind, EntryKind::File);

    let member = index
        .member(&["secret.txt".to_string()])
        .expect("secret.txt resolves to a file");
    assert!(
        member.encrypted,
        "general-purpose bit 0 must mark it encrypted"
    );

    // Extracting it gives the per-member Encrypted error at once, without
    // ever attempting to read (let alone decrypt) its bytes.
    let wanted: BTreeSet<usize> = [member.member].into_iter().collect();
    let mut errors = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::Zip,
        &wanted,
        &mut |idx, _reader| panic!("an encrypted member must not be read ({idx})"),
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].0, member.member);
    assert!(matches!(errors[0].1, ArchiveError::Encrypted));
}

/// Finds `name`'s local file header and returns `(data_start, compressed_
/// size)`, both byte offsets/lengths into `bytes` - read directly from the
/// local header's own fixed fields (valid here because the fixture is built
/// with a seekable `ZipWriter<File>`, which patches the real sizes into the
/// local header itself rather than deferring them to a trailing data
/// descriptor).
fn compressed_data_region(bytes: &[u8], name: &str) -> (usize, usize) {
    const LOCAL_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
    let needle = name.as_bytes();
    let mut search_from = 0;
    loop {
        let found = search_from
            + bytes[search_from..]
                .windows(4)
                .position(|w| w == LOCAL_SIG)
                .expect("local file header signature");
        let name_len = u16::from_le_bytes([bytes[found + 26], bytes[found + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[found + 28], bytes[found + 29]]) as usize;
        let candidate_name = &bytes[found + 30..found + 30 + name_len];
        if candidate_name == needle {
            let compressed_size = u32::from_le_bytes([
                bytes[found + 18],
                bytes[found + 19],
                bytes[found + 20],
                bytes[found + 21],
            ]) as usize;
            let data_start = found + 30 + name_len + extra_len;
            return (data_start, compressed_size);
        }
        search_from = found + 4;
    }
}

/// T181's review (MAJOR 2) found that only about 52% of all single-byte
/// corruptions of a real Deflate member's compressed data produce the one
/// specific "Invalid checksum" error the backend used to string-match on;
/// the rest split across three other real decoder failures (`InvalidInput`/
/// "corrupt deflate stream", `InvalidData`/"File is larger than its declared
/// uncompressed size", `UnexpectedEof`/"incomplete deflate stream"). This
/// test is the general-case proof that was missing: it flips *every* byte
/// offset in `broken.bin`'s compressed data (not just one that happens to
/// work) and asserts `ArchiveError::Damaged` every single time, while
/// `ok.bin` - the other member in the same archive - still extracts
/// byte-for-byte in the very same pass.
#[test]
fn every_corrupted_byte_in_deflate_member_is_damaged() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("damaged.zip");
    let payload = content(600);
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("broken.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.start_file("ok.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.finish().expect("finish");
    }

    let index = archive::read_index(&path).expect("read_index");
    let broken = index.member(&["broken.bin".to_string()]).unwrap();
    let ok = index.member(&["ok.bin".to_string()]).unwrap();

    let original = fs::read(&path).expect("read original");
    let (data_start, data_len) = compressed_data_region(&original, "broken.bin");
    assert!(data_len > 0, "broken.bin must have real compressed data");

    let wanted: BTreeSet<usize> = [broken.member, ok.member].into_iter().collect();
    let candidate = dir.path().join("candidate.zip");

    for offset in data_start..data_start + data_len {
        let mut bytes = original.clone();
        bytes[offset] ^= 0xFF;
        fs::write(&candidate, &bytes).expect("write candidate");

        let mut errors = Vec::new();
        let mut ok_body = Vec::new();
        archive::extract_members(
            &candidate,
            ArchiveFormat::Zip,
            &wanted,
            &mut |idx, reader| {
                if idx == ok.member {
                    reader.read_to_end(&mut ok_body).map_err(ArchiveError::Io)?;
                } else {
                    let mut discard = Vec::new();
                    reader.read_to_end(&mut discard).map_err(ArchiveError::Io)?;
                }
                Ok(true)
            },
            &mut |idx, err| errors.push((idx, err)),
        )
        .unwrap_or_else(|e| panic!("offset {offset}: extract_members itself failed: {e:?}"));

        assert_eq!(
            errors.len(),
            1,
            "offset {offset}: expected exactly one per-file error, got {errors:?}"
        );
        assert_eq!(errors[0].0, broken.member, "offset {offset}");
        assert!(
            matches!(errors[0].1, ArchiveError::Damaged),
            "offset {offset}: expected Damaged, got {:?}",
            errors[0].1
        );
        assert_eq!(
            ok_body, payload,
            "offset {offset}: ok.bin must still extract correctly"
        );
    }
}

/// Sets the end-of-central-directory record's own `disk_number` field (the
/// first 2 bytes after the EOCD's 4-byte signature) to a nonzero value,
/// directly in the bytes - the same technique T181's reviewer used to find
/// MAJOR 1: this is a real patched archive, not a simulated error, so it
/// genuinely exercises whichever code path `zip` 9.6.0 actually takes for a
/// multi-disk EOCD (`format/find_central_directory.rs`'s own consistency
/// check, which raises `ZipError::InvalidArchive("Multi-disk ZIP files are
/// not supported")` - a different variant and message than the
/// `UnsupportedArchive` one this backend used to match on alone, which this
/// test exists to catch a regression on).
fn patch_eocd_disk_number(bytes: &mut [u8]) {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    let eocd = bytes
        .windows(4)
        .position(|w| w == EOCD_SIG)
        .expect("end-of-central-directory signature");
    bytes[eocd + 4] = 1;
    bytes[eocd + 5] = 0;
}

#[test]
fn patched_eocd_disk_number_gives_split() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("split.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "a.txt", CompressionMethod::Stored, 16);
        zip.finish().expect("finish");
    }
    let mut bytes = fs::read(&path).expect("read");
    patch_eocd_disk_number(&mut bytes);
    fs::write(&path, &bytes).expect("rewrite with a nonzero disk number");

    let err = archive::read_index(&path).expect_err("a multi-disk EOCD must not read");
    assert!(matches!(err, ArchiveError::Split), "{err:?}");
    assert_eq!(
        err.reason(),
        "split (multi-volume) archives are not supported"
    );
}

#[test]
fn utf8_flagged_non_ascii_name_round_trips() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("unicode.zip");
    let name = "déjà vu/ünïcödé 文件.txt";
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(name, options).expect("start_file");
        zip.write_all(b"hello").expect("write_all");
        zip.finish().expect("finish");
    }

    let index = archive::read_index(&path).expect("read_index");
    let root = index.list(&[]).expect("root listing");
    let folder = entry_named(&root, "d\u{e9}j\u{e0} vu");
    assert_eq!(folder.kind, EntryKind::Dir);

    let inner = index.list(&["déjà vu".to_string()]).expect("inner listing");
    let file_entry = entry_named(&inner, "ünïcödé 文件.txt");
    assert_eq!(file_entry.kind, EntryKind::File);
    assert_eq!(file_entry.size, 5);

    let member = index
        .member(&["déjà vu".to_string(), "ünïcödé 文件.txt".to_string()])
        .expect("unicode member resolves");
    let wanted: BTreeSet<usize> = [member.member].into_iter().collect();
    let mut body = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::Zip,
        &wanted,
        &mut |_idx, reader| {
            reader.read_to_end(&mut body).map_err(ArchiveError::Io)?;
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} failed: {err:?}"),
    )
    .expect("extract_members");
    assert_eq!(body, b"hello");
}

/// Overwrites `name`'s declared uncompressed size, in both the local file
/// header and the central directory header, to `new_size` - the real
/// compressed data and its declared compressed size are left untouched, so
/// this creates exactly the "declared size disagrees with the real data"
/// shape T181's reviewer flagged as worth checking (T180's own lesson about
/// never trusting an archive-declared size/count, applied here to a single
/// Zip member).
fn patch_uncompressed_size(bytes: &mut [u8], name: &str, new_size: u32) {
    const LOCAL_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
    const CENTRAL_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    let needle = name.as_bytes();

    let mut search_from = 0;
    loop {
        let found = search_from
            + bytes[search_from..]
                .windows(4)
                .position(|w| w == LOCAL_SIG)
                .expect("local file header signature");
        let name_len = u16::from_le_bytes([bytes[found + 26], bytes[found + 27]]) as usize;
        if bytes[found + 30..found + 30 + name_len] == *needle {
            bytes[found + 22..found + 26].copy_from_slice(&new_size.to_le_bytes());
            break;
        }
        search_from = found + 4;
    }

    let mut search_from = 0;
    loop {
        let found = search_from
            + bytes[search_from..]
                .windows(4)
                .position(|w| w == CENTRAL_SIG)
                .expect("central directory header signature");
        let name_len = u16::from_le_bytes([bytes[found + 28], bytes[found + 29]]) as usize;
        if bytes[found + 46..found + 46 + name_len] == *needle {
            bytes[found + 24..found + 28].copy_from_slice(&new_size.to_le_bytes());
            break;
        }
        search_from = found + 4;
    }
}

/// A member whose declared uncompressed size is far *smaller* than what its
/// real (unmodified) compressed data actually holds must fail cleanly - the
/// underlying `zip` crate's own `Crc32Reader` caps a `read_to_end` at one byte
/// past the declared limit before raising "File is larger than its declared
/// uncompressed size" (`io::ErrorKind::InvalidData`, one of
/// [`is_decoder_failure_kind`]'s own three kinds - see `zip.rs`'s own
/// `crc32.rs` `with_size_limit`/`count`), so this can never read anywhere
/// close to the real (potentially huge) `RawMember::size` into memory before
/// erroring. A declared size far *larger* than the real data, conversely,
/// never gets more than the real bytes out (bounded by the member's own
/// unchanged *compressed* size, via `zip`'s own `Take` wrapper) and the real
/// checksum still matches them, so that member extracts correctly - the
/// inflated declared size is cosmetic (shown in the listing) only, never a
/// hang or an over-sized allocation.
#[test]
fn declared_uncompressed_size_mismatch_is_handled_safely() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("size_mismatch.zip");
    let payload = content(2_000);
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("too_small.bin", options)
            .expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.start_file("too_big.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.finish().expect("finish");
    }

    let mut bytes = fs::read(&path).expect("read");
    // Declares 10 bytes when 2,000 real bytes are stored.
    patch_uncompressed_size(&mut bytes, "too_small.bin", 10);
    // Declares 50 MB when 2,000 real bytes are stored.
    patch_uncompressed_size(&mut bytes, "too_big.bin", 50 * 1024 * 1024);
    fs::write(&path, &bytes).expect("rewrite with the mismatched sizes");

    let index = archive::read_index(&path).expect("a size mismatch must not stop listing");
    let root = index.list(&[]).expect("root listing");
    assert_eq!(entry_named(&root, "too_small.bin").size, 10);
    assert_eq!(entry_named(&root, "too_big.bin").size, 50 * 1024 * 1024);

    let too_small = index.member(&["too_small.bin".to_string()]).unwrap();
    let too_big = index.member(&["too_big.bin".to_string()]).unwrap();
    let wanted: BTreeSet<usize> = [too_small.member, too_big.member].into_iter().collect();

    let mut errors = Vec::new();
    let mut too_big_body = Vec::new();
    let start = std::time::Instant::now();
    archive::extract_members(
        &path,
        ArchiveFormat::Zip,
        &wanted,
        &mut |idx, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).map_err(ArchiveError::Io)?;
            if idx == too_big.member {
                too_big_body = buf;
            }
            Ok(true)
        },
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members itself must not fail outright");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "a bogus declared size must never make extraction hang"
    );

    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, too_small.member);
    assert!(
        matches!(errors[0].1, ArchiveError::Damaged),
        "too_small.bin's declared size is smaller than its real data, so it must give \
         the per-member Damaged error (not hang, and not abort the whole pass): {:?}",
        errors[0].1
    );
    assert_eq!(
        too_big_body, payload,
        "too_big.bin's real bytes must still extract correctly despite the inflated \
         declared size - that field is never trusted for an allocation"
    );
}

/// A member name using a backslash as its separator (some non-Info-ZIP tools
/// write names this way, even though the Zip spec says `/`) must flow into
/// [`commander::archive::ArchiveIndex::from_members`] exactly like a
/// forward-slash name would - T180's own `split_member_name` already splits
/// on both `/` and `\` uniformly (Q212), so this is a Zip-specific proof that
/// nothing in this backend's own `read_members` normalizes, rejects or
/// mis-escapes a backslash-separated name before it ever reaches that shared
/// logic.
#[test]
fn backslash_separated_name_flows_into_folder_tree() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("backslash.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("sub\\inner.txt", options)
            .expect("start_file with a backslash-separated name");
        zip.write_all(b"hi").expect("write_all");
        zip.finish().expect("finish");
    }

    let index = archive::read_index(&path).expect("read_index");
    let root = index.list(&[]).expect("root listing");
    let sub = entry_named(&root, "sub");
    assert_eq!(
        sub.kind,
        EntryKind::Dir,
        "a backslash must split into a folder level just like a forward slash: {root:?}"
    );

    let inner = index.list(&["sub".to_string()]).expect("sub listing");
    let inner_entry = entry_named(&inner, "inner.txt");
    assert_eq!(inner_entry.kind, EntryKind::File);
    assert_eq!(inner_entry.size, 2);

    let member = index
        .member(&["sub".to_string(), "inner.txt".to_string()])
        .expect("sub/inner.txt resolves");
    let wanted: BTreeSet<usize> = [member.member].into_iter().collect();
    let mut body = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::Zip,
        &wanted,
        &mut |_idx, reader| {
            reader.read_to_end(&mut body).map_err(ArchiveError::Io)?;
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} failed: {err:?}"),
    )
    .expect("extract_members");
    assert_eq!(body, b"hi");
}

/// A Zip file whose central directory is cut off partway through (the EOCD
/// record and its locator bytes are gone entirely, not just truncated in the
/// middle of one entry) must give the same F40.12 "not a valid ZIP archive,
/// or it is damaged" error as a wholly non-ZIP file - not panic, hang, or
/// succeed with a bogus empty/partial listing.
#[test]
fn truncated_central_directory_gives_invalid() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("truncated.zip");
    build_worked_example(&path);

    let original = fs::read(&path).expect("read original");
    // Cuts the file well before the central directory even starts (the
    // worked example's five members' local headers and data run well past
    // this point) - what remains is a prefix of real local file
    // header/content bytes with no central directory or EOCD at all.
    let truncated = &original[..original.len() / 4];
    fs::write(&path, truncated).expect("rewrite truncated");

    let err = archive::read_index(&path).expect_err("a truncated archive must not read");
    assert!(
        matches!(err, ArchiveError::Invalid(ArchiveFormat::Zip)),
        "{err:?}"
    );
    assert_eq!(
        err.reason(),
        "the file is not a valid ZIP archive, or it is damaged"
    );
}

/// `every_corrupted_byte_in_deflate_member_is_damaged` (above) only exercises
/// a Deflate member; a **Stored** member's data is never run through a
/// decoder at all, so a flipped byte there can only ever be caught by the
/// CRC-32 check every method shares (`Crc32Reader`, in the underlying `zip`
/// crate) - a different failure path than any of the three Deflate-decoder
/// kinds [`is_decoder_failure_kind`] lists, worth its own regression test
/// since nothing else here proves a Stored member's own checksum mismatch is
/// classified as `Damaged` rather than falling through as a raw `Io` error.
#[test]
fn corrupted_byte_in_stored_member_is_damaged() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("stored_damaged.zip");
    let payload = content(600);
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("broken.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.start_file("ok.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.finish().expect("finish");
    }

    let index = archive::read_index(&path).expect("read_index");
    let broken = index.member(&["broken.bin".to_string()]).unwrap();
    let ok = index.member(&["ok.bin".to_string()]).unwrap();

    let mut bytes = fs::read(&path).expect("read");
    let (data_start, data_len) = compressed_data_region(&bytes, "broken.bin");
    assert!(data_len > 0, "broken.bin must have real data");
    bytes[data_start] ^= 0xFF;
    fs::write(&path, &bytes).expect("rewrite with a corrupted byte");

    let wanted: BTreeSet<usize> = [broken.member, ok.member].into_iter().collect();
    let mut errors = Vec::new();
    let mut ok_body = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::Zip,
        &wanted,
        &mut |idx, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).map_err(ArchiveError::Io)?;
            if idx == ok.member {
                ok_body = buf;
            }
            Ok(true)
        },
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members");

    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, broken.member);
    assert!(
        matches!(errors[0].1, ArchiveError::Damaged),
        "a Stored member's checksum mismatch must give Damaged too, not just a Deflate \
         decoder failure: {:?}",
        errors[0].1
    );
    assert_eq!(ok_body, payload, "ok.bin must still extract correctly");
}

// ---- 7z backend (T182) ---------------------------------------------------

/// F40's own worked example (DESIGN.md 5.20's table), as a *solid* 7z: all
/// five files packed into one solid block (via `push_archive_entries`, in
/// archive order `readme.txt`(0), `docs/a.txt`(1), `docs/b.md`(2),
/// `docs/img/logo.png`(3), `tools/run.bat`(4) - so `docs/b.md` sits exactly
/// in the middle of the block, neither first nor last), with the explicit
/// `docs/` directory entry pushed separately afterwards (directories carry
/// no stream, so they are never part of a block).
fn build_worked_example_solid_7z(path: &Path) {
    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::LZMA2)]);

    let files: [(&str, usize); 5] = [
        ("readme.txt", 120),
        ("docs/a.txt", 2_048),
        ("docs/b.md", 300),
        ("docs/img/logo.png", 5_000),
        ("tools/run.bat", 40),
    ];
    let entries: Vec<ArchiveEntry> = files
        .iter()
        .map(|(name, _)| ArchiveEntry::new_file(name))
        .collect();
    let readers: Vec<SourceReader<std::io::Cursor<Vec<u8>>>> = files
        .iter()
        .map(|(_, len)| SourceReader::new(std::io::Cursor::new(content(*len))))
        .collect();
    sz.push_archive_entries(entries, readers)
        .expect("push_archive_entries (solid block)");

    let mut docs_dir = ArchiveEntry::new_directory("docs");
    docs_dir.last_modified_date = sevenz_rust2::NtTime::now();
    docs_dir.has_last_modified_date = true;
    sz.push_archive_entry(docs_dir, None::<std::io::Empty>)
        .expect("push docs/ directory entry");

    sz.finish().expect("finish");
}

#[test]
fn sevenz_worked_example_lists_as_f40_3() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.7z");
    build_worked_example_solid_7z(&path);

    let index = archive::read_index(&path).expect("read_index must succeed");
    assert_eq!(index.format, ArchiveFormat::SevenZ);
    assert_eq!(index.file, path);

    let root = index.list(&[]).expect("root listing");
    assert_eq!(root.len(), 4, "{root:?}");
    assert_eq!(root[0].kind, EntryKind::Parent, "Parent row first, F40.3");

    let docs = entry_named(&root, "docs");
    assert_eq!(docs.kind, EntryKind::Dir);
    assert!(docs.modified.is_some(), "docs has its own entry, F40.3");

    let tools = entry_named(&root, "tools");
    assert_eq!(tools.kind, EntryKind::Dir);
    assert_eq!(tools.modified, None, "tools is implied, F40.3");

    let readme = entry_named(&root, "readme.txt");
    assert_eq!(readme.kind, EntryKind::File);
    assert_eq!(readme.size, 120);

    let docs_listing = index.list(&["docs".to_string()]).expect("docs listing");
    assert_eq!(docs_listing.len(), 4, "{docs_listing:?}");
    assert_eq!(docs_listing[0].kind, EntryKind::Parent);
    let img = entry_named(&docs_listing, "img");
    assert_eq!(img.kind, EntryKind::Dir);
    assert_eq!(img.modified, None, "docs/img is implied, F40.3");
    assert_eq!(entry_named(&docs_listing, "a.txt").size, 2_048);
    assert_eq!(entry_named(&docs_listing, "b.md").size, 300);

    // The solid block round-trips to the original bytes through the real
    // extraction path too, not just the listing.
    let a_txt = index.member(&["docs".into(), "a.txt".into()]).unwrap();
    let readme_member = index.member(&["readme.txt".into()]).unwrap();
    let wanted: BTreeSet<usize> = [a_txt.member, readme_member.member].into_iter().collect();
    let mut bodies = std::collections::HashMap::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).map_err(ArchiveError::Io)?;
            bodies.insert(idx, buf);
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} failed: {err:?}"),
    )
    .expect("extract_members");
    assert_eq!(bodies[&a_txt.member], content(2_048));
    assert_eq!(bodies[&readme_member.member], content(120));
}

#[test]
fn sevenz_extracts_only_middle_member_of_solid_block() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.7z");
    build_worked_example_solid_7z(&path);

    let index = archive::read_index(&path).expect("read_index");
    let b_md = index
        .member(&["docs".into(), "b.md".into()])
        .expect("docs/b.md resolves");
    // `b_md.member` must genuinely sit in the middle of the 5-entry solid
    // block (indices 0..=4, `build_worked_example_solid_7z`'s own doc
    // comment) - neither the first entry decoded nor the last - otherwise
    // this test would not actually exercise "skip an unwanted entry inside
    // a solid block", only "extract the first/last and ignore the rest",
    // which a much simpler (and wrong, for a real solid block) backend could
    // also pass.
    assert_eq!(
        b_md.member, 2,
        "docs/b.md must be the middle of the 5-entry block"
    );

    let wanted: BTreeSet<usize> = [b_md.member].into_iter().collect();
    let mut visited = Vec::new();
    let mut body = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, reader| {
            visited.push(idx);
            reader.read_to_end(&mut body).map_err(ArchiveError::Io)?;
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} failed: {err:?}"),
    )
    .expect("extract_members");

    assert_eq!(
        visited,
        vec![b_md.member],
        "only docs/b.md's own index must ever reach `visit`"
    );
    assert_eq!(body, content(300));
}

/// An empty file (no stream at all, `has_stream == false`, the real 7z
/// representation of a 0-byte file - not a 0-length block entry) and an
/// empty folder (no children, no stream), pushed with no reader each.
fn build_empty_members_7z(path: &Path) {
    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.push_archive_entry(ArchiveEntry::new_file("empty.txt"), None::<std::io::Empty>)
        .expect("push empty.txt");
    sz.push_archive_entry(
        ArchiveEntry::new_directory("empty_dir"),
        None::<std::io::Empty>,
    )
    .expect("push empty_dir/");
    sz.finish().expect("finish");
}

#[test]
fn sevenz_empty_file_and_empty_folder_round_trip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("empties.7z");
    build_empty_members_7z(&path);

    let index = archive::read_index(&path).expect("read_index");
    let root = index.list(&[]).expect("root listing");
    let file_entry = entry_named(&root, "empty.txt");
    assert_eq!(file_entry.kind, EntryKind::File);
    assert_eq!(file_entry.size, 0);
    let dir_entry = entry_named(&root, "empty_dir");
    assert_eq!(dir_entry.kind, EntryKind::Dir);

    let empty_dir_listing = index
        .list(&["empty_dir".to_string()])
        .expect("empty_dir listing");
    assert_eq!(
        empty_dir_listing.len(),
        1,
        "only the Parent row, {empty_dir_listing:?}"
    );
    assert_eq!(empty_dir_listing[0].kind, EntryKind::Parent);

    let plan = index
        .plan(&["empty_dir".to_string()], path.join("empty_dir"))
        .expect("empty_dir must plan");
    assert!(plan.is_dir);
    assert!(plan.name_ok);
    assert_eq!(
        plan.dirs,
        vec![std::path::PathBuf::new()],
        "the wholly-empty folder needs its own dirs entry, F3.7/F40.7"
    );
    assert!(plan.files.is_empty());

    let member = index
        .member(&["empty.txt".to_string()])
        .expect("empty.txt resolves");
    assert_eq!(member.size, 0);
    let wanted: BTreeSet<usize> = [member.member].into_iter().collect();
    let mut body = Vec::new();
    let mut visited = false;
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |_idx, reader| {
            visited = true;
            reader.read_to_end(&mut body).map_err(ArchiveError::Io)?;
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} failed: {err:?}"),
    )
    .expect("extract_members");
    assert!(
        visited,
        "empty.txt must still reach `visit` (with zero bytes), not be silently skipped"
    );
    assert!(body.is_empty());
}

#[test]
fn sevenz_non_7z_file_gives_invalid_with_exact_reason() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("x.7z");
    fs::write(&path, b"this is not a 7z file, just some arbitrary bytes").expect("write");

    let err = archive::read_index(&path).expect_err("must fail to read");
    assert!(
        matches!(err, ArchiveError::Invalid(ArchiveFormat::SevenZ)),
        "{err:?}"
    );
    assert_eq!(
        err.reason(),
        "the file is not a valid 7z archive, or it is damaged"
    );
}

/// A whole-archive encrypted 7z: the one content method is AES256, and
/// `set_encrypt_header` defaults to `true`, so the header itself (which
/// holds every member's name) ends up AES-encrypted too - the archive
/// cannot be listed at all without the password (F40.12/Q213's "a 7z
/// archive with encrypted names").
fn build_header_encrypted_7z(path: &Path, password: &str) {
    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.set_content_methods(vec![AesEncoderOptions::new(Password::new(password)).into()]);
    sz.push_archive_entry(
        ArchiveEntry::new_file("secret.txt"),
        Some(std::io::Cursor::new(content(16))),
    )
    .expect("push secret.txt");
    sz.finish().expect("finish");
}

#[test]
fn sevenz_encrypted_header_gives_encrypted_header_error() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("enc_header.7z");
    build_header_encrypted_7z(&path, "hunter2");

    let err = archive::read_index(&path)
        .expect_err("an archive with an encrypted header cannot be listed");
    assert!(matches!(err, ArchiveError::EncryptedHeader), "{err:?}");
    assert_eq!(
        err.reason(),
        "the archive is encrypted. Encrypted archives are not supported"
    );
}

/// Only `secret.txt`'s own content is encrypted - `set_encrypt_header(false)`
/// keeps the header itself plain (LZMA-only), so names/listing still work,
/// and only extracting this one member fails.
fn build_member_encrypted_7z(path: &Path, password: &str) {
    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.set_encrypt_header(false);
    sz.set_content_methods(vec![AesEncoderOptions::new(Password::new(password)).into()]);
    sz.push_archive_entry(
        ArchiveEntry::new_file("secret.txt"),
        Some(std::io::Cursor::new(content(16))),
    )
    .expect("push secret.txt");
    sz.finish().expect("finish");
}

#[test]
fn sevenz_encrypted_member_gives_per_member_encrypted_error() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("enc_member.7z");
    build_member_encrypted_7z(&path, "hunter2");

    let index = archive::read_index(&path)
        .expect("the header itself is not encrypted, so listing succeeds");
    let member = index
        .member(&["secret.txt".to_string()])
        .expect("secret.txt resolves to a file");
    assert!(
        member.encrypted,
        "is_file_encrypted must flag this member without decoding it"
    );

    let wanted: BTreeSet<usize> = [member.member].into_iter().collect();
    let mut errors = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, _reader| panic!("an encrypted member must not be read ({idx})"),
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].0, member.member);
    assert!(
        matches!(errors[0].1, ArchiveError::Encrypted),
        "{:?}",
        errors[0].1
    );
}

// ---- T182's review: per-block skip (MAJOR 1) and per-block corruption
// (MAJOR 2) ----------------------------------------------------------------

/// Pseudo-random, non-trivially-compressible filler of exactly `len` bytes
/// (a tiny xorshift64 generator seeded from `seed`): unlike `content()`'s
/// cyclic filler, LZMA2 cannot compress this away to almost nothing, so
/// decoding it costs real, measurable time roughly proportional to its
/// size, which is the one property `sevenz_non_solid_unwanted_blocks_are_
/// never_decoded` below needs. Every other test below keeps using
/// `content()`, which is fine for them since they only check correctness,
/// never timing.
fn random_content(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// A *non-solid* 7z: each of `contents`'s files gets its own block (one
/// `push_archive_entry` call per file, never batched via
/// `push_archive_entries` the way `build_worked_example_solid_7z` is) - what
/// T182's review (MAJOR 1) found a real backend decoding regardless of
/// whether a block held anything `wanted`.
fn build_non_solid_7z(path: &Path, contents: &[Vec<u8>]) {
    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::LZMA2)]);
    for (i, data) in contents.iter().enumerate() {
        sz.push_archive_entry(
            ArchiveEntry::new_file(&format!("f{i:04}.bin")),
            Some(std::io::Cursor::new(data.clone())),
        )
        .unwrap_or_else(|e| panic!("push f{i:04}.bin: {e:?}"));
    }
    sz.finish().expect("finish");
}

/// Flips a few bytes inside `block_index`'s own packed (compressed) stream,
/// directly in the archive's bytes - the same "patch a real archive's own
/// bytes, not a simulated error" discipline `every_corrupted_byte_in_
/// deflate_member_is_damaged` uses for Zip. Located via `Archive`'s own
/// public pack-stream accessors (`pack_pos`, `StreamMap::
/// block_first_pack_stream_index`/`pack_stream_offsets`, `Archive::
/// pack_sizes`) rather than any hard-coded byte offset, so each of a
/// non-solid archive's own per-file blocks (one packed stream each here)
/// can be targeted individually without needing to know anything about the
/// header's own layout.
fn corrupt_block_pack_stream(path: &Path, block_index: usize) {
    let mut bytes = fs::read(path).expect("read");
    let archive = {
        let mut cursor = std::io::Cursor::new(bytes.clone());
        Archive::read(&mut cursor, &Password::empty()).expect("read archive header")
    };
    let pack_stream_index = archive.stream_map.block_first_pack_stream_index()[block_index];
    let offset = sevenz_rust2::SIGNATURE_HEADER_SIZE
        + archive.pack_pos()
        + archive.stream_map.pack_stream_offsets()[pack_stream_index];
    let len = archive.pack_sizes()[pack_stream_index];
    assert!(len >= 8, "block {block_index} must have real packed data");
    let at = offset as usize + (len as usize / 2);
    for b in &mut bytes[at..at + 4] {
        *b ^= 0xFF;
    }
    fs::write(path, &bytes).expect("write corrupted");
}

/// T182's review, MAJOR 1 (first bullet): a block nobody wants anything from
/// must never be decoded at all - including when it is itself damaged.
/// Block 0 (`f0000.bin`) is corrupted; only `f0001.bin`, in a different,
/// healthy block, is wanted. With the fix, block 0 is never even opened, so
/// its corruption can never surface; before the fix, `extract_members`
/// decoded every block up to the wanted one regardless (including the
/// corrupt one), and reported *that* block's error to every remaining
/// wanted member - including this test's own healthy one - without ever
/// reaching it.
#[test]
fn sevenz_corrupt_unwanted_block_never_surfaces() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("corrupt_unwanted.7z");
    let payload1 = content(3_000);
    build_non_solid_7z(&path, &[content(50_000), payload1.clone()]);
    corrupt_block_pack_stream(&path, 0);

    let index = archive::read_index(&path).expect("read_index must still succeed");
    let member1 = index
        .member(&["f0001.bin".to_string()])
        .expect("f0001.bin resolves");

    let wanted: BTreeSet<usize> = [member1.member].into_iter().collect();
    let mut body = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, reader| {
            assert_eq!(idx, member1.member);
            reader.read_to_end(&mut body).map_err(ArchiveError::Io)?;
            Ok(true)
        },
        &mut |idx, err| panic!("member {idx} must not fail: {err:?}"),
    )
    .expect("extract_members must succeed: the corrupt block is never touched");
    assert_eq!(body, payload1);
}

/// T182's review, MAJOR 1 (second bullet, measured cost): an unwanted block
/// must never be decoded at all, not just "decoded but ignored" - the
/// reviewer's own numbers found this cost 696ms instead of 8.7ms to extract
/// only the *last* of 400 non-solid blocks. This is a self-calibrating
/// version of that same measurement rather than an absolute-time threshold
/// (too flaky across machines): wanting only the *first* of many non-solid
/// blocks and wanting only the *last* must cost about the same - decoding
/// exactly one block's worth of real LZMA2 output either way - rather than
/// the last costing roughly `BLOCK_COUNT` times as much as the first, which
/// is what happens if every preceding block is decoded along the way
/// regardless of whether anything in it was wanted.
#[test]
fn sevenz_non_solid_unwanted_blocks_are_never_decoded() {
    const BLOCK_COUNT: usize = 60;
    const BLOCK_LEN: usize = 150_000;

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("many_blocks.7z");
    let contents: Vec<Vec<u8>> = (0..BLOCK_COUNT)
        .map(|i| random_content(BLOCK_LEN, i as u64 + 1))
        .collect();
    build_non_solid_7z(&path, &contents);

    let index = archive::read_index(&path).expect("read_index");
    let first = index.member(&["f0000.bin".to_string()]).unwrap().member;
    let last = index
        .member(&[format!("f{:04}.bin", BLOCK_COUNT - 1)])
        .unwrap()
        .member;

    let time_for = |member: usize| -> std::time::Duration {
        let wanted: BTreeSet<usize> = [member].into_iter().collect();
        let mut body = Vec::new();
        let start = std::time::Instant::now();
        archive::extract_members(
            &path,
            ArchiveFormat::SevenZ,
            &wanted,
            &mut |idx, reader| {
                assert_eq!(idx, member);
                reader.read_to_end(&mut body).map_err(ArchiveError::Io)?;
                Ok(true)
            },
            &mut |idx, err| panic!("member {idx} failed: {err:?}"),
        )
        .expect("extract_members");
        let elapsed = start.elapsed();
        assert_eq!(body.len(), BLOCK_LEN);
        elapsed
    };

    // Warms up the OS file cache/allocator before the two timed runs, so
    // neither measurement below is skewed by one-time setup cost unrelated
    // to what this test checks.
    let _ = time_for(first);

    let time_first = time_for(first);
    let time_last = time_for(last);

    assert!(
        time_last <= time_first * 5 + std::time::Duration::from_millis(20),
        "wanting only the last of {BLOCK_COUNT} blocks ({time_last:?}) must cost about the \
         same as wanting only the first ({time_first:?}), not scale with how many unwanted \
         blocks come before it"
    );
}

/// T182's review, MAJOR 2: a corrupted *wanted* member must report its own
/// per-member error (`on_error`, classified `Damaged`, F40.12's exact
/// reason text) and let every other wanted member - including one in a
/// different, healthy block - still extract in the very same call, rather
/// than aborting `extract_members` itself and losing every other member
/// along with it.
#[test]
fn sevenz_corrupted_wanted_member_is_damaged_other_block_still_extracts() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("corrupt_wanted.7z");
    let payload1 = content(3_000);
    build_non_solid_7z(&path, &[content(50_000), payload1.clone()]);
    corrupt_block_pack_stream(&path, 0);

    let index = archive::read_index(&path).expect("read_index must still succeed");
    let member0 = index.member(&["f0000.bin".to_string()]).unwrap().member;
    let member1 = index.member(&["f0001.bin".to_string()]).unwrap().member;

    let wanted: BTreeSet<usize> = [member0, member1].into_iter().collect();
    let mut body1 = Vec::new();
    let mut errors = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).map_err(ArchiveError::Io)?;
            if idx == member1 {
                body1 = buf;
            }
            Ok(true)
        },
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members itself must still succeed");

    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, member0);
    assert!(
        matches!(errors[0].1, ArchiveError::Damaged),
        "{:?}",
        errors[0].1
    );
    assert_eq!(
        errors[0].1.reason(),
        "the file is damaged in the archive (checksum mismatch)"
    );
    assert_eq!(body1, payload1);
}

// ---- T182's second review round: MINOR 1 (stale comment) and MINOR 2
// (`MaxMemLimited`'s misleading text) -------------------------------------

/// A minimal CRC-32 (IEEE 802.3, the same reflected poly-0xEDB88320
/// algorithm `crc32fast` - used internally by `sevenz-rust2` - implements)
/// for `absurd_declared_entry_count_fails_fast_without_hanging_or_allocating`
/// below, which hand-crafts raw 7z bytes and therefore cannot reuse
/// `sevenz-rust2`'s own (private) hasher: a transitive dependency's crate
/// cannot be `use`d unless it is also a direct dependency of this crate.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Corrupts one byte at `offset_within_block` (relative to `block_index`'s
/// own packed-stream start), a finer-grained sibling of `corrupt_block_pack_
/// stream` (which always flips a byte near the middle of the *whole*
/// block). Needed to corrupt one specific entry's own data within a solid
/// block shared by several entries, rather than the block as a whole.
fn corrupt_byte_in_block(path: &Path, block_index: usize, offset_within_block: usize) {
    let mut bytes = fs::read(path).expect("read");
    let archive = {
        let mut cursor = std::io::Cursor::new(bytes.clone());
        Archive::read(&mut cursor, &Password::empty()).expect("read archive header")
    };
    let pack_stream_index = archive.stream_map.block_first_pack_stream_index()[block_index];
    let offset = sevenz_rust2::SIGNATURE_HEADER_SIZE
        + archive.pack_pos()
        + archive.stream_map.pack_stream_offsets()[pack_stream_index]
        + offset_within_block as u64;
    bytes[offset as usize] ^= 0xFF;
    fs::write(path, &bytes).expect("write corrupted");
}

/// A solid (one-block), two-entry, Copy-method (uncompressed, so a byte
/// offset in the pack stream maps 1:1 to a byte offset in the decoded
/// content) 7z: `first`'s and `second`'s raw bytes, back to back, in that
/// order.
fn build_solid_copy_7z(path: &Path, first: &[u8], second: &[u8]) {
    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::COPY)]);
    let entries = vec![
        ArchiveEntry::new_file("first.bin"),
        ArchiveEntry::new_file("second.bin"),
    ];
    let readers: Vec<SourceReader<std::io::Cursor<Vec<u8>>>> = vec![
        SourceReader::new(std::io::Cursor::new(first.to_vec())),
        SourceReader::new(std::io::Cursor::new(second.to_vec())),
    ];
    sz.push_archive_entries(entries, readers)
        .expect("push_archive_entries (solid block)");
    sz.finish().expect("finish");
}

/// MINOR 1 of T182's second review round: the comment on `decode_block`'s
/// `Err(e) => Err(TerminalFailure::from_sv_error(e))` arm claimed reaching
/// that branch "always means exactly" that the error happened before any
/// entry of the block ever reached the closure. The reviewer found a real
/// counter-example: `for_each_entries_with_decision` (the underlying
/// `sevenz-rust2` reader, confirmed by reading its source directly -
/// `reader.rs`) calls the closure for one entry, and *afterwards*
/// unconditionally drains whatever that entry's own closure call left
/// unread (`io::copy(&mut decoder, &mut io::sink())`) to keep the solid
/// block's own decode state consistent and verify that entry's own CRC -
/// and that drain's own failure propagates as the very same `Err` this
/// comment describes, *after* the closure already ran and returned
/// `Ok(true)` for a wanted entry.
///
/// This test builds exactly that shape: `first.bin` (wanted) is only
/// partially read by `visit` (10 of its 100 bytes), and a byte in its own
/// unread tail is corrupted - so the crate's own post-closure drain of
/// `first.bin`'s remainder fails, *before the crate ever calls the closure
/// for `second.bin`* (also wanted). This proves the comment's "when" claim
/// false: `visited` below never includes `second.bin`'s index even though
/// the `Err` arm was reached - but it also proves the *behavior* the
/// reviewer called "already correct" - the cascade in `extract_members`'s
/// own caller still correctly reports `Damaged` for `second.bin` (the one
/// still-`wanted` index in this block), while `first.bin`'s own
/// already-delivered partial bytes are left alone (not reported as an
/// error, not re-delivered, not corrupted) - rather than losing that
/// cascade or wrongly reporting `first.bin` a second time.
#[test]
fn err_from_crate_can_follow_a_wanted_entrys_own_successful_visit() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("partial_read_then_corrupt.7z");
    let first = content(100);
    let second = content(50);
    build_solid_copy_7z(&path, &first, &second);

    let index = archive::read_index(&path).expect("read_index");
    let first_member = index.member(&["first.bin".to_string()]).unwrap().member;
    let second_member = index.member(&["second.bin".to_string()]).unwrap().member;
    assert_eq!(first_member, 0, "first.bin must be entry 0 of the block");
    assert_eq!(second_member, 1, "second.bin must be entry 1 of the block");

    // Corrupts a byte inside first.bin's own data (offset 50, well past the
    // 10 bytes `visit` itself reads below) - never inside second.bin's.
    corrupt_byte_in_block(&path, 0, 50);

    let wanted: BTreeSet<usize> = [first_member, second_member].into_iter().collect();
    let mut visited = Vec::new();
    let mut first_partial = Vec::new();
    let mut errors = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, reader| {
            visited.push(idx);
            if idx == first_member {
                let mut buf = [0u8; 10];
                reader.read_exact(&mut buf).map_err(ArchiveError::Io)?;
                first_partial = buf.to_vec();
                Ok(true)
            } else {
                panic!(
                    "second.bin's own visit must never be called: the crate's own drain of \
                     first.bin's unread tail must fail first"
                );
            }
        },
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members itself must still succeed: the failure is per-member, not fatal");

    assert_eq!(
        visited,
        vec![first_member],
        "second.bin must never reach `visit` - the Err happens while the crate drains \
         first.bin's own tail, strictly before second.bin's own turn"
    );
    assert_eq!(
        first_partial,
        first[..10],
        "the 10 bytes visit() did read must still be first.bin's own real, undamaged bytes"
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].0, second_member,
        "the still-wanted second.bin, not the already-handled first.bin, must be the one \
         reported - first.bin's successful (if partial) visit must not be reported again"
    );
    assert!(
        matches!(errors[0].1, ArchiveError::Damaged),
        "{:?}",
        errors[0].1
    );
}

/// MINOR 2 of T182's second review round: `TerminalFailure::from_sv_error`'s
/// `SvError::MaxMemLimited { .. }` arm hard-codes the text "LZMA dictionary
/// larger than 1 GiB", which the reviewer found wrong two ways: (a)
/// `sevenz-rust2` raises this same variant for PPMd too (confirmed by
/// reading `decoder.rs`'s own `get_ppmd_order_memory_size`, which performs
/// the exact same `memory_size_kb > max_mem_limit_kb` check as the LZMA/
/// LZMA2 arms), so the word "LZMA" is simply false for a PPMd-caused trip;
/// (b) the check compares *total* decoder memory against the 1 GiB limit,
/// so an exactly-1-GiB-dictionary LZMA archive (not "larger than 1 GiB") can
/// also trip it once its decoder overhead is added in.
///
/// This builds a real, fully valid 7z archive whose one member is
/// PPMd-compressed with a legal (`PpmdOptions::from_order_memory_size`
/// clamps to `ppmd_rust`'s own `PPMD7_MIN_MEM_SIZE..=PPMD7_MAX_MEM_SIZE`
/// range, confirmed by reading `ppmd-rust`'s `lib.rs`: order 2..=64, memory
/// 2048..=u32::MAX-36 bytes) memory size just over this module's own 1 GiB
/// `MEMORY_LIMIT_KB`, so opening it (listing) succeeds - only *extracting*
/// this one member hits the real `MaxMemLimited` path, with no LZMA
/// anywhere in this archive at all.
///
/// This test currently fails against the real backend: it pins the
/// *correct* F40.12 text (codec-neutral, and accurate about which value is
/// actually being compared) rather than today's wrong one, as a target for
/// the one-line fix this module still needs (`sevenz.rs`'s own
/// `TerminalFailure::from_sv_error`, the `SvError::MaxMemLimited` arm).
#[test]
fn max_mem_limited_text_is_codec_neutral_and_accurate_for_ppmd() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("ppmd_over_limit.7z");
    {
        let mut sz = ArchiveWriter::create(&path).expect("ArchiveWriter::create");
        // Just over `sevenz.rs`'s own `MEMORY_LIMIT_KB` (1 GiB, `1 << 20`
        // KiB) - a real, legal PPMd memory size (nowhere close to
        // `PPMD7_MAX_MEM_SIZE`, about 4 GiB), not an out-of-range value the
        // writer itself would reject or clamp away.
        let over_one_gib: u32 = (1u64 << 30) as u32 + (1 << 20);
        let options = PpmdOptions::from_order_memory_size(6, over_one_gib);
        sz.set_content_methods(vec![options.into()]);
        sz.push_archive_entry(
            ArchiveEntry::new_file("big_mem.bin"),
            Some(std::io::Cursor::new(content(32))),
        )
        .expect("push big_mem.bin (PPMd)");
        sz.finish().expect("finish");
    }

    let index = archive::read_index(&path)
        .expect("listing a PPMd member never decodes it, so the memory limit isn't hit yet");
    let member = index
        .member(&["big_mem.bin".to_string()])
        .expect("big_mem.bin resolves");

    let wanted: BTreeSet<usize> = [member.member].into_iter().collect();
    let mut errors = Vec::new();
    archive::extract_members(
        &path,
        ArchiveFormat::SevenZ,
        &wanted,
        &mut |idx, _reader| panic!("a MaxMemLimited member must never be read ({idx})"),
        &mut |idx, err| errors.push((idx, err)),
    )
    .expect("extract_members itself must still succeed: the failure is per-member");

    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, member.member);
    assert!(
        matches!(errors[0].1, ArchiveError::Unsupported(_)),
        "{:?}",
        errors[0].1
    );
    let reason = errors[0].1.reason();
    assert!(
        !reason.contains("LZMA"),
        "this archive has no LZMA anywhere in it - PPMd tripped the same memory limit, so the \
         text must not claim it was LZMA: {reason:?}"
    );
    assert_eq!(
        reason,
        "the file is compressed with a method that is not supported (decoder needs more than \
         1 GiB of memory)",
        "sevenz.rs's TerminalFailure::from_sv_error (the MaxMemLimited arm) still needs its \
         hard-coded text fixed to something codec-neutral and accurate like this"
    );
}

/// A hand-crafted, 43-byte 7z file (built from the public container format
/// directly - no proprietary tool involved) whose header claims one
/// trillion files while the file holding that claim is 43 bytes long: the
/// kind of input T180's own review found this crate family must never trust
/// a declared size/count on faith for (`sevenz.rs`'s own module doc: "every
/// size this module reads from the archive header goes through
/// `sevenz-rust2`'s own bounded parsing ... before anything is allocated").
///
/// Confirmed by reading `sevenz-rust2`'s own `reader.rs` (`read_files_info`,
/// `bounded_count`): the declared file count is checked against the actual
/// header buffer's own length *before* any `Vec<ArchiveEntry>` of that size
/// is ever allocated, so this must fail fast with a bounded error rather
/// than hang or try to allocate for a trillion entries.
#[test]
fn absurd_declared_entry_count_fails_fast_without_hanging_or_allocating() {
    const SEVEN_Z_SIGNATURE: [u8; 6] = [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
    const K_HEADER: u8 = 0x01;
    const K_FILES_INFO: u8 = 0x05;

    // kHeader, kFilesInfo, NumFiles = 1_000_000_000_000 encoded as a 7z
    // variable-length UINT64 (first byte 0xFF means "read 8 more raw
    // little-endian bytes" - `sevenz-rust2`'s own `read_variable_u64`).
    let mut raw_header = vec![K_HEADER, K_FILES_INFO, 0xFF];
    raw_header.extend_from_slice(&1_000_000_000_000u64.to_le_bytes());

    let mut start_header = Vec::new();
    start_header.extend_from_slice(&0u64.to_le_bytes()); // next_header_offset
    start_header.extend_from_slice(&(raw_header.len() as u64).to_le_bytes()); // next_header_size
    start_header.extend_from_slice(&crc32_ieee(&raw_header).to_le_bytes()); // next_header_crc

    let mut file = Vec::new();
    file.extend_from_slice(&SEVEN_Z_SIGNATURE);
    file.push(0); // version major
    file.push(4); // version minor
    file.extend_from_slice(&crc32_ieee(&start_header).to_le_bytes()); // start_header_crc
    file.extend_from_slice(&start_header);
    file.extend_from_slice(&raw_header);

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("absurd_count.7z");
    fs::write(&path, &file).expect("write hand-crafted archive");

    let start = std::time::Instant::now();
    let err = archive::read_index(&path).expect_err("an absurd declared file count must not read");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "a declared-count attack must fail fast, never hang"
    );
    assert!(
        matches!(err, ArchiveError::Invalid(ArchiveFormat::SevenZ)),
        "{err:?}"
    );
    assert_eq!(
        err.reason(),
        "the file is not a valid 7z archive, or it is damaged"
    );
}

/// A file far too short to even hold the fixed 32-byte 7z signature header -
/// the most basic "malformed/truncated signature header" shape - must give
/// F40.12's `Invalid` text, the same as any other unreadable 7z, rather than
/// a raw, un-F40.12 `io::Error` string such as "failed to fill whole
/// buffer" leaking through from the underlying `read_exact`.
///
/// This currently fails: `sevenz.rs`'s `map_open_error` maps every
/// `SvError::Io(..)` - including this one, a plain truncated-read EOF with
/// no real OS error code at all (`raw_os_error() == None`) - straight to
/// `ArchiveError::Io`, without the same `is_damaged_io_error` check
/// `TerminalFailure::from_sv_error` already applies on the *extraction*
/// path (`sevenz.rs`'s own `decode_block`/`TerminalFailure`) to tell a
/// genuine OS/filesystem failure apart from the archive's own data being
/// bad. A real "the file is gone, locked, or access is denied" failure
/// always carries a real OS error code (confirmed by reading
/// `is_damaged_io_error`'s own doc comment and logic in `sevenz.rs`), so
/// routing an open-time `Io` with no OS code through the very same
/// `is_damaged_io_error` check - falling back to `Invalid` instead of `Io`
/// when it is one - would fix this without touching the genuine-I/O-failure
/// case at all.
#[test]
fn truncated_signature_header_gives_invalid_not_a_raw_io_error() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("too_short.7z");
    // Five bytes: shorter than even the 6-byte magic number alone, let
    // alone the full 32-byte signature header.
    fs::write(&path, b"short").expect("write");

    let err = archive::read_index(&path).expect_err("a 5-byte file must not read as a 7z");
    assert!(
        matches!(err, ArchiveError::Invalid(ArchiveFormat::SevenZ)),
        "a truncated signature header must be reported the same way as any other unreadable \
         7z file (F40.12's Invalid text), not as a raw, non-F40.12 io::Error string: {err:?}"
    );
    assert_eq!(
        err.reason(),
        "the file is not a valid 7z archive, or it is damaged"
    );
}

// =====================================================================
// T183: `archive::extract` (`extract_job`, `unpack_member`) and
// `archive::temp` (covered separately by `src/archive/temp.rs`'s own unit
// tests, which already use real tempdirs).
// =====================================================================

/// A display-only "shown path" (F40.6's format) built by plain string
/// concatenation, never `Path::join` - deliberately, since some of the
/// fixtures below use member names (`a:b`) that `Path::join` mishandles on
/// Windows (see `PlannedMember::rel`'s own doc comment in `archive/mod.rs`):
/// joining a drive-prefixed-but-rootless part replaces the whole base path
/// instead of appending to it. `ExtractItem::source` is purely a label used
/// for error/progress text, never dereferenced as a real path, so this is
/// a safe, simple stand-in for what the real panel would show.
fn shown(archive_path: &Path, inner: &str) -> PathBuf {
    PathBuf::from(format!("{}\\{inner}", archive_path.display()))
}

/// A snapshot of an archive file's own bytes and modification time, taken
/// before running some extraction against it - every test below confirms
/// (via [`assert_archive_unchanged`]) that this is still exactly the same
/// afterward (DESIGN.md 5.20's "What must never happen": the archive is
/// never opened for writing).
fn archive_snapshot(path: &Path) -> (Vec<u8>, SystemTime) {
    let bytes = fs::read(path).expect("read archive for snapshot");
    let modified = fs::metadata(path)
        .expect("metadata for snapshot")
        .modified()
        .expect("modified for snapshot");
    (bytes, modified)
}

fn assert_archive_unchanged(path: &Path, snapshot: &(Vec<u8>, SystemTime)) {
    let now = archive_snapshot(path);
    assert_eq!(
        now.0, snapshot.0,
        "the archive's own bytes must be unchanged"
    );
    assert_eq!(
        now.1, snapshot.1,
        "the archive's own modification time must be unchanged"
    );
}

fn wait_for_finished(queue: &JobQueue, id: JobId) -> JobOutcome {
    let start = Instant::now();
    loop {
        for event in queue.poll() {
            if let JobEvent::Finished(fid, outcome) = event {
                if fid == id {
                    return outcome;
                }
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "job did not finish in time"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for_conflict(queue: &JobQueue, id: JobId) -> PathBuf {
    let start = Instant::now();
    loop {
        for event in queue.poll() {
            if let JobEvent::Conflict(cid, path) = event {
                if cid == id {
                    return path;
                }
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "conflict prompt never arrived"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// F40.7's first worked example, for the Zip backend: mark `a.txt` and
/// `[img]` inside `docs` and copy them out to an empty destination folder.
/// `D:\out\a.txt` (2,048 bytes) and `D:\out\img\logo.png` (5,000 bytes) must
/// appear, byte-identical to the archive's own content, each carrying its
/// member's own modification time (Q217).
#[test]
fn f40_7_example_one_extracts_marked_file_and_folder_zip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let a_txt = index
        .plan(
            &["docs".to_string(), "a.txt".to_string()],
            shown(&path, "docs\\a.txt"),
        )
        .expect("a.txt must plan");
    let img = index
        .plan(
            &["docs".to_string(), "img".to_string()],
            shown(&path, "docs\\img"),
        )
        .expect("img must plan");
    let a_txt_mtime = index
        .member(&["docs".to_string(), "a.txt".to_string()])
        .unwrap()
        .modified;
    let logo_mtime = index
        .member(&[
            "docs".to_string(),
            "img".to_string(),
            "logo.png".to_string(),
        ])
        .unwrap()
        .modified;

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![a_txt, img],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert!(!outcome.cancelled);
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);

    let a_dest = out.path().join("a.txt");
    let logo_dest = out.path().join("img").join("logo.png");
    assert_eq!(fs::read(&a_dest).expect("a.txt extracted"), content(2_048));
    assert_eq!(
        fs::read(&logo_dest).expect("img/logo.png extracted"),
        content(5_000)
    );

    if let Some(mtime) = a_txt_mtime {
        assert_eq!(
            fs::metadata(&a_dest).unwrap().modified().unwrap(),
            mtime,
            "a.txt's extracted mtime must be the member's own (Q217)"
        );
    }
    if let Some(mtime) = logo_mtime {
        assert_eq!(
            fs::metadata(&logo_dest).unwrap().modified().unwrap(),
            mtime,
            "logo.png's extracted mtime must be the member's own (Q217)"
        );
    }

    assert_archive_unchanged(&path, &before);
}

/// The same worked example, built as a solid 7z instead (the second of the
/// two formats T183's tests must cover).
#[test]
fn f40_7_example_one_extracts_marked_file_and_folder_sevenz() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.7z");
    build_worked_example_solid_7z(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let a_txt = index
        .plan(
            &["docs".to_string(), "a.txt".to_string()],
            shown(&path, "docs\\a.txt"),
        )
        .expect("a.txt must plan");
    let img = index
        .plan(
            &["docs".to_string(), "img".to_string()],
            shown(&path, "docs\\img"),
        )
        .expect("img must plan");

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![a_txt, img],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert!(!outcome.cancelled);
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);
    assert_eq!(
        fs::read(out.path().join("a.txt")).expect("a.txt extracted"),
        content(2_048)
    );
    assert_eq!(
        fs::read(out.path().join("img").join("logo.png")).expect("img/logo.png extracted"),
        content(5_000)
    );

    assert_archive_unchanged(&path, &before);
}

/// F40.7's second worked example: F5 on `readme.txt` alone, with the
/// dialog's field changed to a different name - a single-file item resolved
/// to `Destination::As` (copy-as/rename), not `IntoDir`.
#[test]
fn f40_7_example_two_copies_single_member_as_a_renamed_file() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let readme = index
        .plan(&["readme.txt".to_string()], shown(&path, "readme.txt"))
        .expect("readme.txt must plan");

    let out = tempdir().expect("tempdir");
    let dest_path = out.path().join("notes.txt");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![readme],
        Destination::As(dest_path.clone()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 1);
    assert_eq!(
        fs::read(&dest_path).expect("notes.txt extracted"),
        content(120)
    );

    assert_archive_unchanged(&path, &before);
}

/// An `IntoDir` folder item must merge into an already-existing destination
/// folder (F3.8's "merge, no prompt" rule for directories), not fail or
/// disturb what is already there.
#[test]
fn into_dir_folder_item_merges_with_an_existing_folder() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let docs = index
        .plan(&["docs".to_string()], shown(&path, "docs"))
        .expect("docs must plan");

    let out = tempdir().expect("tempdir");
    let existing_docs = out.path().join("docs");
    fs::create_dir_all(&existing_docs).expect("pre-create docs");
    fs::write(existing_docs.join("keep.txt"), b"already here").expect("pre-existing file");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![docs],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 1);
    assert_eq!(
        fs::read(existing_docs.join("keep.txt")).expect("pre-existing file"),
        b"already here",
        "merging into an existing folder must not disturb what was already there"
    );
    assert_eq!(
        fs::read(existing_docs.join("a.txt")).unwrap(),
        content(2_048)
    );
    assert_eq!(fs::read(existing_docs.join("b.md")).unwrap(), content(300));
    assert_eq!(
        fs::read(existing_docs.join("img").join("logo.png")).unwrap(),
        content(5_000)
    );

    assert_archive_unchanged(&path, &before);
}

/// A real filename conflict at the destination triggers `ask_conflict`
/// (F3.8); answering Skip leaves the pre-existing file untouched.
#[test]
fn conflict_skip_leaves_the_existing_destination_file_untouched() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let readme = index
        .plan(&["readme.txt".to_string()], shown(&path, "readme.txt"))
        .expect("readme.txt must plan");

    let out = tempdir().expect("tempdir");
    let dest_path = out.path().join("readme.txt");
    fs::write(&dest_path, b"pre-existing content, must survive a Skip").expect("pre-create");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![readme],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let conflict_path = wait_for_conflict(&queue, id);
    assert_eq!(conflict_path, dest_path);
    queue.answer_conflict(id, ConflictChoice::Skip);
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.completed.len(),
        0,
        "a skipped item must not count as completed"
    );
    assert_eq!(
        fs::read(&dest_path).expect("dest must still exist"),
        b"pre-existing content, must survive a Skip"
    );

    assert_archive_unchanged(&path, &before);
}

/// The same conflict, answered with Overwrite instead: the pre-existing file
/// is replaced with the archive member's own content.
#[test]
fn conflict_overwrite_replaces_the_existing_destination_file() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let readme = index
        .plan(&["readme.txt".to_string()], shown(&path, "readme.txt"))
        .expect("readme.txt must plan");

    let out = tempdir().expect("tempdir");
    let dest_path = out.path().join("readme.txt");
    fs::write(&dest_path, b"pre-existing content, must be replaced").expect("pre-create");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![readme],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let conflict_path = wait_for_conflict(&queue, id);
    assert_eq!(conflict_path, dest_path);
    queue.answer_conflict(id, ConflictChoice::Overwrite);
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.errors, Vec::new());
    assert_eq!(outcome.completed.len(), 1);
    assert_eq!(fs::read(&dest_path).expect("dest must exist"), content(120));

    assert_archive_unchanged(&path, &before);
}

/// Cancelling mid-extraction removes the partial file being written, but
/// keeps any already-finished file from the same job. Uses a large
/// ("big.bin") member so the test thread can reliably observe it partially
/// written (via its growing size on disk) before cancelling, since
/// `extract_job` reports progress once per output rather than per chunk.
#[test]
fn cancel_mid_extraction_removes_partial_file_but_keeps_finished_ones() {
    const SMALL_LEN: usize = 32;
    const BIG_LEN: usize = 100 * 1024 * 1024;

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "small.bin", CompressionMethod::Stored, SMALL_LEN);
        write_file(&mut zip, "big.bin", CompressionMethod::Stored, BIG_LEN);
        zip.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let small = index
        .plan(&["small.bin".to_string()], shown(&path, "small.bin"))
        .expect("small.bin must plan");
    let big = index
        .plan(&["big.bin".to_string()], shown(&path, "big.bin"))
        .expect("big.bin must plan");

    let out = tempdir().expect("tempdir");
    let small_dest = out.path().join("small.bin");
    let big_dest = out.path().join("big.bin");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![small, big],
        Destination::IntoDir(out.path().to_path_buf()),
    ));

    let start = Instant::now();
    loop {
        if let Ok(meta) = fs::metadata(&big_dest) {
            let len = meta.len() as usize;
            if len > 0 && len < BIG_LEN {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "big.bin was never observed partially written - cannot exercise cancellation \
             deterministically"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    queue.cancel(id);

    let outcome = wait_for_finished(&queue, id);
    assert!(outcome.cancelled);
    assert!(
        !big_dest.exists(),
        "the partial file being written must be removed on cancel"
    );
    assert!(
        small_dest.exists(),
        "an already-finished file from the same job must survive a later cancel"
    );
    assert_eq!(fs::read(&small_dest).unwrap(), content(SMALL_LEN));
    assert!(
        outcome.completed.contains(&shown(&path, "small.bin")),
        "small.bin's own item fully succeeded before the cancellation reached big.bin, so it \
         must still be reported completed (mirroring ops::copy's own per-source completion \
         rule): {:?}",
        outcome.completed
    );
    assert!(
        !outcome.completed.contains(&shown(&path, "big.bin")),
        "big.bin was cut short by the cancellation, so its item must not be completed"
    );

    assert_archive_unchanged(&path, &before);
}

/// An encrypted member and an `a:b`-style unsafe-named member each get their
/// own F40.12 per-file error and are never written, while every other member
/// in the same job still extracts successfully.
#[test]
fn encrypted_and_unsafe_members_fail_independently_while_others_extract() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("mixed.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        // `secret.txt` must be first so `patch_encrypted_flag`'s "first
        // local/central header found" patch targets it, not one of the
        // other members.
        write_file(&mut zip, "secret.txt", CompressionMethod::Stored, 16);
        write_file(&mut zip, "good1.txt", CompressionMethod::Stored, 40);
        write_file(&mut zip, "a:b", CompressionMethod::Stored, 8);
        write_file(&mut zip, "good2.txt", CompressionMethod::Stored, 50);
        zip.finish().expect("finish");
    }
    let mut bytes = fs::read(&path).expect("read");
    patch_encrypted_flag(&mut bytes);
    fs::write(&path, &bytes).expect("rewrite with the encrypted flag set on secret.txt");
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let secret = index
        .plan(&["secret.txt".to_string()], shown(&path, "secret.txt"))
        .expect("secret.txt must plan");
    assert!(
        index.member(&["secret.txt".to_string()]).unwrap().encrypted,
        "secret.txt must actually be flagged encrypted for this test to mean anything"
    );
    let good1 = index
        .plan(&["good1.txt".to_string()], shown(&path, "good1.txt"))
        .expect("good1.txt must plan");
    let unsafe_item = index
        .plan(&["a:b".to_string()], shown(&path, "a:b"))
        .expect("a:b must plan");
    assert!(
        !unsafe_item.name_ok,
        "a:b must be flagged name_ok == false for this test to mean anything"
    );
    let good2 = index
        .plan(&["good2.txt".to_string()], shown(&path, "good2.txt"))
        .expect("good2.txt must plan");

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![secret, good1, unsafe_item, good2],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.errors.len(), 2, "{:?}", outcome.errors);
    assert!(outcome.errors.iter().any(|(p, r)| {
        p == &shown(&path, "secret.txt")
            && r == "the file is encrypted. Encrypted archives are not supported"
    }));
    assert!(outcome
        .errors
        .iter()
        .any(|(p, r)| p == &shown(&path, "a:b") && r == "the name is not valid on Windows"));

    assert_eq!(fs::read(out.path().join("good1.txt")).unwrap(), content(40));
    assert_eq!(fs::read(out.path().join("good2.txt")).unwrap(), content(50));
    assert!(!out.path().join("secret.txt").exists());
    let listing: Vec<_> = fs::read_dir(out.path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert!(
        !listing.iter().any(|n| n == "a:b"),
        "a:b must never be written, {listing:?}"
    );

    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);

    assert_archive_unchanged(&path, &before);
}

/// A direct test that nothing is ever written outside the destination
/// folder, not just "no failure happened": a member under a folder whose own
/// name is drive-prefixed-but-unsafe (`a/C:evil/f.txt`, T180's own
/// zip-slip-equivalent finding) must never create anything - inside or
/// outside the destination - and a top-level `..`-containing member must not
/// even survive to be planned at all. The destination folder's own siblings
/// are compared before and after: if `Path::join`'s Windows drive-prefix
/// quirk were ever reintroduced into `extract_job`, this would show up as a
/// brand new sibling folder appearing next to the destination.
#[test]
fn nothing_is_written_outside_the_destination_folder() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("evil.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "safe.txt", CompressionMethod::Stored, 16);
        write_file(&mut zip, "a/C:evil/f.txt", CompressionMethod::Stored, 8);
        write_file(&mut zip, "../outside.txt", CompressionMethod::Stored, 8);
        zip.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    // `../outside.txt` must not even be listed (F40.11's zip-slip guard, at
    // the planning level already proven by T180's own tests) - confirmed
    // here too, since a regression here would otherwise sail past this
    // whole test.
    assert_eq!(index.list(&[]).unwrap().len(), 3, "[.., safe.txt, a]");

    let safe = index
        .plan(&["safe.txt".to_string()], shown(&path, "safe.txt"))
        .expect("safe.txt must plan");
    let a_item = index
        .plan(&["a".to_string()], shown(&path, "a"))
        .expect("a must plan");
    assert!(
        a_item.dirs.is_empty() || a_item.files.is_empty(),
        "sanity: a's only descendant (C:evil/f.txt) must never reach `files` \
         (T180's own zip-slip-equivalent guard): {a_item:?}"
    );
    assert!(
        a_item.files.is_empty(),
        "f.txt under the unsafe C:evil folder must never be collected for extraction: {a_item:?}"
    );

    let out_parent = tempdir().expect("tempdir");
    let out_dir = out_parent.path().join("out");
    fs::create_dir_all(&out_dir).expect("create out_dir");
    let before_siblings: Vec<_> = fs::read_dir(out_parent.path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![safe, a_item],
        Destination::IntoDir(out_dir.clone()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(
        fs::read(out_dir.join("safe.txt")).expect("safe.txt extracted"),
        content(16)
    );
    assert!(
        !out_dir.join("a").join("C:evil").exists(),
        "the unsafe-named folder must never be created, not even inside the destination"
    );

    let after_siblings: Vec<_> = fs::read_dir(out_parent.path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(
        before_siblings, after_siblings,
        "nothing may ever be written outside the destination folder"
    );

    assert_archive_unchanged(&path, &before);
}

/// T183's review MAJOR 2's own mutation recipe, run end-to-end through a
/// real archive and a real destination: a folder item whose own name is
/// itself unsafe (`a/Q:evil`, using a non-existent drive letter per the
/// reviewer's own suggestion, so a regression shows up as a loud, obviously
/// wrong failure - trying to write to a drive that doesn't exist - rather
/// than silently succeeding on a real one) must give exactly one F40.12
/// error for the whole item and create nothing at all: nothing under the
/// destination, and nothing on `Q:`.
#[test]
fn unsafe_item_name_creates_nothing_on_disk_or_on_a_nonexistent_drive() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("evil_item.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "a/Q:evil/f.txt", CompressionMethod::Stored, 8);
        zip.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let item = index
        .plan(
            &["a".to_string(), "Q:evil".to_string()],
            shown(&path, "a\\Q:evil"),
        )
        .expect("a/Q:evil must plan");
    assert!(
        !item.name_ok,
        "sanity: Q:evil must fail the Windows-name check for this test to mean anything"
    );

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![item],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors,
        vec![(
            shown(&path, "a\\Q:evil"),
            "the name is not valid on Windows".to_string()
        )]
    );
    assert!(outcome.completed.is_empty(), "{:?}", outcome.completed);
    assert!(
        fs::read_dir(out.path()).expect("read_dir").next().is_none(),
        "nothing at all must be created under the destination"
    );
    assert!(
        !Path::new(r"Q:\evil").exists(),
        "nothing must ever be written to the Q: drive"
    );

    assert_archive_unchanged(&path, &before);
}

/// The per-file sibling of the test above: a safe folder item (`a`) holding a
/// safe file (`ok.txt`), an NTFS-alternate-data-stream-style unsafe file
/// (`x.txt:evil`) and a drive-prefix-shaped unsafe file directly under the
/// item's own root (`Q:x.txt`, again a non-existent drive on purpose) - each
/// bad name must get its own distinct F40.12 error, nothing must ever be
/// written at either bad path (not even the ADS case's own base file,
/// `a\x.txt`, nor anything on `Q:`), and `ok.txt` must still extract
/// correctly in the very same job.
#[test]
fn unsafe_and_ads_style_file_names_each_fail_independently_without_writing_anything_unsafe() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("mixed_unsafe.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "a/ok.txt", CompressionMethod::Stored, 40);
        write_file(&mut zip, "a/x.txt:evil", CompressionMethod::Stored, 8);
        write_file(&mut zip, "a/Q:x.txt", CompressionMethod::Stored, 8);
        zip.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let item = index
        .plan(&["a".to_string()], shown(&path, "a"))
        .expect("a must plan");
    assert!(item.name_ok, "sanity: a itself is a safe name");
    assert_eq!(item.files.len(), 3, "{item:?}");

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![item],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    let mut errors = outcome.errors.clone();
    errors.sort();
    let mut expected = vec![
        (
            shown(&path, "a\\x.txt:evil"),
            "the name is not valid on Windows".to_string(),
        ),
        (
            shown(&path, "a\\Q:x.txt"),
            "the name is not valid on Windows".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(errors, expected);
    assert!(outcome.completed.is_empty(), "{:?}", outcome.completed);

    assert_eq!(
        fs::read(out.path().join("a").join("ok.txt")).expect("ok.txt extracted"),
        content(40)
    );
    assert!(
        !out.path().join("a").join("x.txt").exists(),
        "the ADS-style unsafe name must never create a plain x.txt alongside it"
    );
    assert!(
        !Path::new(r"Q:\x.txt").exists(),
        "nothing must ever be written to the Q: drive"
    );

    assert_archive_unchanged(&path, &before);
}

/// T183's review MAJOR 1 (first bullet): Q5's "the Overwrite choice clears
/// read-only first" must hold for extraction too, mirroring
/// `ops::copy::copy_file_chunked`'s own rule - overwriting a read-only
/// destination file must succeed, not fail with "Access is denied".
#[test]
fn overwrite_choice_clears_read_only_on_the_destination_file_first() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let readme = index
        .plan(&["readme.txt".to_string()], shown(&path, "readme.txt"))
        .expect("readme.txt must plan");

    let out = tempdir().expect("tempdir");
    let dest_path = out.path().join("readme.txt");
    fs::write(&dest_path, b"pre-existing, read-only, must be overwritten").expect("pre-create");
    let mut perms = fs::metadata(&dest_path).expect("metadata").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&dest_path, perms).expect("set read-only");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![readme],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let conflict_path = wait_for_conflict(&queue, id);
    assert_eq!(conflict_path, dest_path);
    queue.answer_conflict(id, ConflictChoice::Overwrite);
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.errors, Vec::new(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 1);
    assert_eq!(fs::read(&dest_path).expect("dest must exist"), content(120));

    assert_archive_unchanged(&path, &before);
}

/// T183's review MAJOR 1 (second bullet): Q5's file-vs-directory clash must
/// be a per-file error with no conflict prompt at all, mirroring
/// `ops::copy::copy_plan_file`'s identical handling - trying to extract a
/// file where a directory of the same name already exists must not ask
/// Overwrite/Skip (and then fail with "Access is denied" if Overwrite is
/// chosen), it must just fail outright and leave the directory alone.
#[test]
fn destination_path_that_is_a_directory_gives_a_per_file_error_without_a_conflict_prompt() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let readme = index
        .plan(&["readme.txt".to_string()], shown(&path, "readme.txt"))
        .expect("readme.txt must plan");

    let out = tempdir().expect("tempdir");
    let dest_path = out.path().join("readme.txt");
    fs::create_dir_all(&dest_path).expect("pre-create readme.txt as a directory");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![readme],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    // `wait_for_finished`'s own timeout is what would catch a regression
    // that wrongly raises a conflict prompt here instead of failing at
    // once: nothing ever answers it, so the job would never finish.
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors,
        vec![(
            shown(&path, "readme.txt"),
            format!(
                "\"{}\" already exists and is not a file",
                dest_path.display()
            )
        )]
    );
    assert!(outcome.completed.is_empty(), "{:?}", outcome.completed);
    assert!(
        dest_path.is_dir(),
        "the pre-existing directory must be left untouched"
    );

    assert_archive_unchanged(&path, &before);
}

/// Two marked items - a folder and a file inside that same folder - that
/// both resolve to the same underlying archive member within one extraction
/// job: confirmed working (the second output is copied from the file the
/// first one already wrote, rather than re-reading the archive), for the Zip
/// backend.
#[test]
fn duplicate_member_across_two_items_extracts_correctly_zip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let docs = index
        .plan(&["docs".to_string()], shown(&path, "docs"))
        .expect("docs must plan");
    let a_txt_alone = index
        .plan(
            &["docs".to_string(), "a.txt".to_string()],
            shown(&path, "docs\\a.txt"),
        )
        .expect("docs/a.txt must plan");

    // Sanity: both items really do resolve to the very same archive member -
    // otherwise this test would not actually exercise the duplicate-output
    // path at all.
    let a_txt_member = index
        .member(&["docs".to_string(), "a.txt".to_string()])
        .unwrap()
        .member;
    assert!(docs.files.iter().any(|f| f.member == a_txt_member));
    assert_eq!(a_txt_alone.files[0].member, a_txt_member);

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![docs, a_txt_alone],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);
    assert_eq!(
        fs::read(out.path().join("docs").join("a.txt")).expect("docs/a.txt extracted"),
        content(2_048)
    );
    assert_eq!(
        fs::read(out.path().join("a.txt")).expect("standalone a.txt extracted"),
        content(2_048)
    );

    assert_archive_unchanged(&path, &before);
}

/// Same scenario as above, for the 7z backend.
#[test]
fn duplicate_member_across_two_items_extracts_correctly_sevenz() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.7z");
    build_worked_example_solid_7z(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let docs = index
        .plan(&["docs".to_string()], shown(&path, "docs"))
        .expect("docs must plan");
    let a_txt_alone = index
        .plan(
            &["docs".to_string(), "a.txt".to_string()],
            shown(&path, "docs\\a.txt"),
        )
        .expect("docs/a.txt must plan");

    let a_txt_member = index
        .member(&["docs".to_string(), "a.txt".to_string()])
        .unwrap()
        .member;
    assert!(docs.files.iter().any(|f| f.member == a_txt_member));
    assert_eq!(a_txt_alone.files[0].member, a_txt_member);

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![docs, a_txt_alone],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);
    assert_eq!(
        fs::read(out.path().join("docs").join("a.txt")).expect("docs/a.txt extracted"),
        content(2_048)
    );
    assert_eq!(
        fs::read(out.path().join("a.txt")).expect("standalone a.txt extracted"),
        content(2_048)
    );

    assert_archive_unchanged(&path, &before);
}

/// T183's review MINOR A: a real bug - the duplicate-output branch never
/// created its destination's parent directory first (unlike the normal write
/// path, `write_chunked`, which already does), and `item.dirs` only lists
/// empty-folder *leaves*, not every intermediate level. Reproduced with
/// exactly the reviewer's own item ordering: a nested file item
/// (`docs\img\logo.png`) listed *first*, then a folder item (`docs`) that
/// contains it, both resolving to the very same archive member. `docs`'s own
/// `plan.dirs` only ever creates `out\docs` itself (no empty folders live
/// under it), so `out\docs\img` is never created ahead of time either way -
/// before the fix, the second (duplicate) output's own `fs::copy` call failed
/// with "The system cannot find the path specified" and the nested file was
/// never written at all.
#[test]
fn duplicate_member_nested_file_listed_before_its_folder_creates_missing_parent_zip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let logo_alone = index
        .plan(
            &[
                "docs".to_string(),
                "img".to_string(),
                "logo.png".to_string(),
            ],
            shown(&path, "docs\\img\\logo.png"),
        )
        .expect("docs/img/logo.png must plan");
    let docs = index
        .plan(&["docs".to_string()], shown(&path, "docs"))
        .expect("docs must plan");

    // Sanity: both items really do resolve to the very same archive member -
    // otherwise this would not actually exercise the duplicate-output path.
    let logo_member = index
        .member(&[
            "docs".to_string(),
            "img".to_string(),
            "logo.png".to_string(),
        ])
        .unwrap()
        .member;
    assert!(docs.files.iter().any(|f| f.member == logo_member));
    assert_eq!(logo_alone.files[0].member, logo_member);

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![logo_alone, docs],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);
    assert_eq!(
        fs::read(out.path().join("logo.png")).expect("standalone logo.png extracted"),
        content(5_000)
    );
    assert_eq!(
        fs::read(out.path().join("docs").join("img").join("logo.png"))
            .expect("docs/img/logo.png extracted - the missing parent must be created"),
        content(5_000)
    );

    assert_archive_unchanged(&path, &before);
}

/// T183's review MINOR B: the duplicate-output branch's own `clear_readonly`
/// call (needed for the same reason `write_chunked`'s normal path needs one -
/// `fs::copy`, like `File::create`, fails to overwrite a read-only
/// destination on Windows) had zero test coverage before this: deleting it
/// entirely would not have failed any existing test. "docs" and the
/// standalone "docs\a.txt" both resolve to the same member; `docs` is listed
/// first, so its own copy of `a.txt` is always the one written normally
/// (`first_written`), and the standalone item's own output always goes
/// through the duplicate branch - whose destination here already exists,
/// read-only, before the job runs. Answering the resulting conflict prompt
/// with Overwrite must succeed and leave the real extracted content (2,048
/// bytes, this fixture's own `docs/a.txt` size) behind.
#[test]
fn duplicate_member_overwrite_clears_read_only_on_the_duplicate_output_zip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let docs = index
        .plan(&["docs".to_string()], shown(&path, "docs"))
        .expect("docs must plan");
    let a_txt_alone = index
        .plan(
            &["docs".to_string(), "a.txt".to_string()],
            shown(&path, "docs\\a.txt"),
        )
        .expect("docs/a.txt must plan");

    let a_txt_member = index
        .member(&["docs".to_string(), "a.txt".to_string()])
        .unwrap()
        .member;
    assert!(docs.files.iter().any(|f| f.member == a_txt_member));
    assert_eq!(a_txt_alone.files[0].member, a_txt_member);

    let out = tempdir().expect("tempdir");
    let standalone_dest = out.path().join("a.txt");
    fs::write(
        &standalone_dest,
        b"pre-existing, read-only, must be overwritten",
    )
    .expect("pre-create");
    let mut perms = fs::metadata(&standalone_dest)
        .expect("metadata")
        .permissions();
    perms.set_readonly(true);
    fs::set_permissions(&standalone_dest, perms).expect("set read-only");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![docs, a_txt_alone],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    // The only conflict in this job: `docs`'s own copy of `a.txt` lands at a
    // fresh path and never prompts - only the standalone item's output
    // (`out\a.txt`, pre-existing and read-only) does.
    let conflict_path = wait_for_conflict(&queue, id);
    assert_eq!(conflict_path, standalone_dest);
    queue.answer_conflict(id, ConflictChoice::Overwrite);
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.errors, Vec::new(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.completed);
    assert_eq!(
        fs::read(&standalone_dest).expect("standalone dest must exist"),
        content(2_048)
    );
    assert_eq!(
        fs::read(out.path().join("docs").join("a.txt")).expect("docs/a.txt extracted"),
        content(2_048)
    );

    assert_archive_unchanged(&path, &before);
}

/// `unpack_member` (T186's future single-member unpack, F40.8) with `cancel`
/// set partway through stops cleanly and leaves no partial file - the same
/// large-member-plus-polling technique as the job-level cancel test above,
/// since `unpack_member` has no per-chunk progress callback either.
#[test]
fn unpack_member_cancel_partway_leaves_no_partial_file() {
    const BIG_LEN: usize = 100 * 1024 * 1024;

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "big.bin", CompressionMethod::Stored, BIG_LEN);
        zip.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let member = index
        .member(&["big.bin".to_string()])
        .expect("big.bin resolves");

    let dest_dir = tempdir().expect("tempdir");
    let dest_file = dest_dir.path().join("big.bin");
    let cancel = Arc::new(AtomicBool::new(false));

    let index_for_thread = index.clone();
    let cancel_for_thread = cancel.clone();
    let dest_for_thread = dest_file.clone();
    let handle = std::thread::spawn(move || {
        extract::unpack_member(
            &index_for_thread,
            &member,
            &dest_for_thread,
            &cancel_for_thread,
        )
    });

    let start = Instant::now();
    loop {
        if let Ok(meta) = fs::metadata(&dest_file) {
            let len = meta.len() as usize;
            if len > 0 && len < BIG_LEN {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "big.bin was never observed partially written"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    cancel.store(true, Ordering::SeqCst);

    let result = handle.join().expect("unpack_member must not panic");
    assert!(matches!(result, Err(ArchiveError::Cancelled)), "{result:?}");
    assert!(
        !dest_file.exists(),
        "a cancelled unpack_member must leave no partial file on disk"
    );

    assert_archive_unchanged(&path, &before);
}

/// `unpack_member` refuses an encrypted or unsafe-named member immediately,
/// without ever reading it (F40.12), mirroring `extract_job`'s own per-file
/// guard.
#[test]
fn unpack_member_refuses_encrypted_and_unsafe_members_without_reading() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("mixed.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        write_file(&mut zip, "secret.txt", CompressionMethod::Stored, 16);
        write_file(&mut zip, "a:b", CompressionMethod::Stored, 8);
        zip.finish().expect("finish");
    }
    let mut bytes = fs::read(&path).expect("read");
    patch_encrypted_flag(&mut bytes);
    fs::write(&path, &bytes).expect("rewrite with the encrypted flag set on secret.txt");
    let before = archive_snapshot(&path);

    let index = archive::read_index(&path).expect("read_index");
    let secret = index
        .member(&["secret.txt".to_string()])
        .expect("secret.txt resolves");
    assert!(secret.encrypted);
    let unsafe_member = index.member(&["a:b".to_string()]).expect("a:b resolves");
    assert!(!unsafe_member.name_ok);

    let cancel = AtomicBool::new(false);
    let out = tempdir().expect("tempdir");

    let secret_dest = out.path().join("secret.txt");
    let err = extract::unpack_member(&index, &secret, &secret_dest, &cancel)
        .expect_err("an encrypted member must be refused");
    assert!(matches!(err, ArchiveError::Encrypted), "{err:?}");
    assert!(!secret_dest.exists());

    let unsafe_dest = out.path().join("a_b_dest.bin");
    let err = extract::unpack_member(&index, &unsafe_member, &unsafe_dest, &cancel)
        .expect_err("an unsafe-named member must be refused");
    assert!(matches!(err, ArchiveError::InvalidName), "{err:?}");
    assert!(!unsafe_dest.exists());

    assert_archive_unchanged(&path, &before);
}

// ---- Tester's own adversarial pass over T183 (independent of the review
// rounds above): a zero-item job, `TempFiles::alloc` under sustained load,
// `unpack_member` against an out-of-range member index (API misuse, not a
// real UI-reachable path, but a defensive check given this module's own
// scrutiny bar), a genuinely deep (but `MAX_PATH`-safe) nested empty-folder
// chain actually extracted through `extract_job` for both backends, and a
// real mid-write I/O failure (a corrupted Deflate member) surfacing through
// `extract_job`'s own error list rather than `extract_members` directly. ----

/// F40.7's job machinery with nothing marked at all: DESIGN.md's "Extraction"
/// text never calls this out explicitly, but `dispatch`/`confirm_dialog`
/// could only ever reach `extract_job` with an empty `items` if every marked
/// row were somehow already gone by the time the job runs - a clean no-op
/// (no errors, nothing cancelled, nothing created, no hang) is the only
/// sane contract either way, exactly like a Copy job F3 would never actually
/// submit with zero sources, but here it is cheap to pin down directly: no
/// member is ever `wanted`, so `extract_job` never even calls into
/// `extract_members` and must still report cleanly.
#[test]
fn extract_job_with_zero_items_is_a_clean_no_op() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let out = tempdir().expect("tempdir");

    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        Vec::new(),
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.errors, Vec::new());
    assert_eq!(outcome.completed, Vec::<PathBuf>::new());
    assert!(
        fs::read_dir(out.path()).expect("read_dir").next().is_none(),
        "a zero-item job must create nothing at all under the destination"
    );

    assert_archive_unchanged(&path, &before);
}

/// `TempFiles::alloc`'s own doc comment promises two allocations for the
/// same member name "never collide" (Q208) - the existing unit test in
/// `archive/temp.rs` only ever checks this for 2 calls. This drives the same
/// name through several thousand rapid, sequential allocations (standing in
/// for "the same file viewed over and over" - F40.8's own repeat-View case)
/// and confirms every single path really is distinct, not just the first
/// couple.
#[test]
fn temp_files_alloc_many_rapid_allocations_for_the_same_name_never_collide() {
    let dir = tempdir().expect("tempdir");
    let mut files = archive::temp::TempFiles::new(dir.path().to_path_buf());

    const N: usize = 5_000;
    let mut seen = std::collections::HashSet::with_capacity(N);
    for _ in 0..N {
        let p = files.alloc("readme.txt");
        assert!(
            p.starts_with(dir.path()),
            "{p:?} must stay under the given root"
        );
        assert_eq!(p.file_name().unwrap(), "readme.txt");
        assert!(
            seen.insert(p.clone()),
            "allocation collided with an earlier one: {p:?}"
        );
    }
    assert_eq!(
        seen.len(),
        N,
        "every one of the {N} allocations must be distinct"
    );
}

/// Defensive/API-misuse robustness (not reachable through the real UI, since
/// every real `PlannedMember` comes from `ArchiveIndex::member`/`plan`, which
/// only ever return a member index that really exists): a hand-built
/// `PlannedMember` whose `member` field names an entry that does not exist in
/// the archive at all must fail safely - no panic, no file written - rather
/// than silently "succeeding" with nothing, which would make a caller
/// wrongly report the unpack as done. Covers the Zip backend, whose
/// `extract_members` explicitly reports an unresolvable index via `on_error`
/// (`zip.rs`'s own `archive.by_index_data(index)` failure branch).
#[test]
fn unpack_member_with_an_out_of_range_member_index_fails_safely_without_panicking_zip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.zip");
    build_worked_example(&path);
    let before = archive_snapshot(&path);

    let index = archive::read_index(&path).expect("read_index");
    let bogus = archive::PlannedMember {
        member: 9_999,
        rel: PathBuf::new(),
        size: 0,
        modified: None,
        encrypted: false,
        name_ok: true,
    };

    let cancel = AtomicBool::new(false);
    let dest = dir.path().join("out_of_range.bin");
    let result = extract::unpack_member(&index, &bogus, &dest, &cancel);
    assert!(
        result.is_err(),
        "an out-of-range member index must fail, not silently succeed: {result:?}"
    );
    assert!(
        !dest.exists(),
        "nothing must ever be written for a bogus member index"
    );

    assert_archive_unchanged(&path, &before);
}

/// Same defensive check, for the 7z backend - whose `extract_members`
/// (`sevenz.rs`) takes the opposite route to the same safe outcome: an
/// out-of-range index is silently filtered out of `remaining` before the
/// main loop even starts, so neither `visit` nor `on_error` is ever called
/// for it at all. `unpack_member`'s own fallback (`outcome.into_inner()
/// .unwrap_or(Err(ArchiveError::Damaged))`) is what actually turns that
/// "nothing happened" case into a real `Err` instead of panicking on
/// `Option::unwrap` or, worse, returning `Ok(())` with no file ever written -
/// this is the one test that exercises that fallback at all.
#[test]
fn unpack_member_with_an_out_of_range_member_index_fails_safely_without_panicking_sevenz() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pack.7z");
    build_worked_example_solid_7z(&path);
    let before = archive_snapshot(&path);

    let index = archive::read_index(&path).expect("read_index");
    let bogus = archive::PlannedMember {
        member: 9_999,
        rel: PathBuf::new(),
        size: 0,
        modified: None,
        encrypted: false,
        name_ok: true,
    };

    let cancel = AtomicBool::new(false);
    let dest = dir.path().join("out_of_range.bin");
    let result = extract::unpack_member(&index, &bogus, &dest, &cancel);
    assert!(
        result.is_err(),
        "an out-of-range member index must fail, not silently succeed: {result:?}"
    );
    assert!(
        !dest.exists(),
        "nothing must ever be written for a bogus member index"
    );

    assert_archive_unchanged(&path, &before);
}

/// An item whose own folder structure holds a long chain of nested, truly
/// empty folders - every other T183 test only ever goes two levels deep
/// (`docs/img`). `plan_item`'s leaf-only `dirs` rule (T180,
/// `ExtractItem::dirs`'s own doc comment) means this whole chain is exactly
/// one `dirs` entry, so `extract_job`'s own per-item dirs loop makes exactly
/// one `create_dir_all` call for it - this pins down that that single call
/// really does bring every missing ancestor level along with it when run
/// for real, and finishes near-instantly rather than scaling badly with
/// depth. `DEPTH` is kept well under Windows' ~260-character `MAX_PATH`
/// (together with the two short tempdirs involved) on purpose, so this stays
/// a deterministic correctness check rather than an environment-dependent
/// long-path test - the pathological, much deeper case is already guarded at
/// the planning layer itself (T180's own `very_deeply_nested_chain_plans_
/// quickly_and_without_crashing` and "separate chains" tests in
/// `archive/mod.rs`), which is what actually keeps this loop's own length
/// (the number of `dirs` entries, not any one entry's depth) bounded.
#[test]
fn extract_job_creates_every_missing_parent_for_a_deeply_nested_empty_folder_chain_zip() {
    const DEPTH: usize = 30;
    let names: Vec<String> = (0..DEPTH).map(|i| format!("d{i}")).collect();

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("deep.zip");
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        zip.add_directory(names.join("/"), SimpleFileOptions::default())
            .expect("add_directory");
        zip.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let item = index
        .plan(&[names[0].clone()], shown(&path, &names[0]))
        .expect("the outermost folder must plan");
    assert!(item.name_ok);
    assert!(item.files.is_empty());
    assert_eq!(
        item.dirs.len(),
        1,
        "the whole chain is one all-empty branch, so plan_item must emit exactly one dirs \
         entry for it, not one per level: {item:?}"
    );

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let start = Instant::now();
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![item],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "a {DEPTH}-deep chain must extract near-instantly, not scale badly with depth"
    );

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 1);

    let mut built = out.path().to_path_buf();
    for name in &names {
        built = built.join(name);
        assert!(built.is_dir(), "{built:?} must have been created");
    }

    assert_archive_unchanged(&path, &before);
}

/// Same scenario, for the 7z backend - confirming `extract_job`'s own dirs
/// loop has nothing format-specific about it either.
#[test]
fn extract_job_creates_every_missing_parent_for_a_deeply_nested_empty_folder_chain_sevenz() {
    const DEPTH: usize = 30;
    let names: Vec<String> = (0..DEPTH).map(|i| format!("d{i}")).collect();

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("deep.7z");
    {
        let mut sz = ArchiveWriter::create(&path).expect("ArchiveWriter::create");
        sz.push_archive_entry(
            ArchiveEntry::new_directory(&names.join("/")),
            None::<std::io::Empty>,
        )
        .expect("push the deep directory entry");
        sz.finish().expect("finish");
    }
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let item = index
        .plan(&[names[0].clone()], shown(&path, &names[0]))
        .expect("the outermost folder must plan");
    assert!(item.name_ok);
    assert!(item.files.is_empty());
    assert_eq!(item.dirs.len(), 1, "{item:?}");

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let start = Instant::now();
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![item],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "a {DEPTH}-deep chain must extract near-instantly, not scale badly with depth"
    );

    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.completed.len(), 1);

    let mut built = out.path().to_path_buf();
    for name in &names {
        built = built.join(name);
        assert!(built.is_dir(), "{built:?} must have been created");
    }

    assert_archive_unchanged(&path, &before);
}

/// A genuine mid-write I/O failure (not a planning-time refusal, and not
/// just `extract_members`'s own classification in isolation, which
/// `every_corrupted_byte_in_deflate_member_is_damaged` already covers): a
/// single-byte-corrupted Deflate member run through the real `extract_job`,
/// so `write_chunked`'s own `reader.read()` call is what actually surfaces
/// the error, gets turned into `WriteError::Io`, then `ArchiveError::Io` at
/// `extract_job`'s own `visit` closure, then reclassified back to
/// `ArchiveError::Damaged` by `zip.rs`'s own `TrackedReader`-based contract,
/// and finally lands in `extract_job`'s `errors` list - a path no existing
/// T183 test exercises (they only ever fail members at planning time:
/// encrypted or unsafe-named). The other, undamaged member in the very same
/// job must still extract correctly.
#[test]
fn extract_job_reports_a_genuinely_corrupted_member_as_an_error_and_still_extracts_the_rest() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("damaged_via_extract_job.zip");
    let payload = content(600);
    {
        let file = File::create(&path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("broken.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.start_file("ok.bin", options).expect("start_file");
        zip.write_all(&payload).expect("write_all");
        zip.finish().expect("finish");
    }

    let original = fs::read(&path).expect("read original");
    let (data_start, _data_len) = compressed_data_region(&original, "broken.bin");
    let mut bytes = original.clone();
    bytes[data_start] ^= 0xFF;
    fs::write(&path, &bytes).expect("corrupt broken.bin's compressed data");
    let before = archive_snapshot(&path);

    let index = Arc::new(archive::read_index(&path).expect("read_index"));
    let broken = index
        .plan(&["broken.bin".to_string()], shown(&path, "broken.bin"))
        .expect("broken.bin must still plan - it is only the bytes that are bad");
    let ok = index
        .plan(&["ok.bin".to_string()], shown(&path, "ok.bin"))
        .expect("ok.bin must plan");

    let out = tempdir().expect("tempdir");
    let queue = JobQueue::new(Box::new(|| {}));
    let id = queue.submit(extract::extract_job(
        index.clone(),
        vec![broken, ok],
        Destination::IntoDir(out.path().to_path_buf()),
    ));
    let outcome = wait_for_finished(&queue, id);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
    assert_eq!(outcome.errors[0].0, shown(&path, "broken.bin"));
    assert_eq!(
        outcome.errors[0].1,
        "the file is damaged in the archive (checksum mismatch)"
    );
    assert_eq!(outcome.completed, vec![shown(&path, "ok.bin")]);
    assert_eq!(fs::read(out.path().join("ok.bin")).unwrap(), payload);
    assert!(
        !out.path().join("broken.bin").exists(),
        "a member that fails mid-write must leave no partial file behind"
    );

    assert_archive_unchanged(&path, &before);
}
