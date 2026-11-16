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
use std::path::Path;

use commander::archive::{self, ArchiveError, ArchiveFormat};
use commander::fs::{Entry, EntryKind};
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
