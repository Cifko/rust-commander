//! T254 (F50): integration tests for `findfiles::walk::run` (F50.8, F50.13
//! for real folders) and `findfiles::{FindForm::validate, status_text}`
//! (F50.5, F50.15); T255 (F50): archives in the walker (F50.12, F50.13 for
//! archives). Exercised through the crate's public API only, on a tempdir
//! copy of F50's example tree (section 4, right after "### F50 - Find
//! Files"):
//!
//! ```text
//! a.txt            "Hello World" CR LF, UTF-8 without a BOM
//! b.TXT            FF FE, then "Ahoj svet" in UTF-16LE
//! c.log            9E 6C 74 FD 20 6B F4 F2   ("žltý kôň" in Windows-1250)
//! d.bin            00 4D 5A 90 00 FF
//! docs.zip         Deflate members: readme.txt ("Hello zip"), img/x.png (01..0A)
//! sub\e.txt        "hello again", UTF-8
//! sub\deep\f.md    "nothing here", UTF-8
//! sub\Text\        an empty folder
//! ```
//!
//! `docs.zip` is a real zip, built with the `zip` crate's own writer
//! (`[dev-dependencies]` only), never taken from `reference/`. Its members
//! are Deflate-compressed, so the raw bytes of `docs.zip` itself contain
//! neither `Hello` nor `hello` (5.27's own worked example, section 4).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use commander::findfiles::mask::NameMatcher;
use commander::findfiles::walk::{run, WalkEvent};
use commander::findfiles::{
    status_text, ContentNeedle, FindEnd, FindForm, FindQuery, FindStats, FindStatus, FoundItem,
};
use encoding_rs::WINDOWS_1252;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("mkdir_all");
    }
    let mut f = std::fs::File::create(path).expect("create file");
    f.write_all(contents).expect("write file");
}

fn mkdir_all(path: &Path) {
    std::fs::create_dir_all(path).expect("mkdir_all");
}

/// F50.12/section 4's `docs.zip`: Deflate-compressed `readme.txt` ("Hello
/// zip") and `img/x.png` (10 bytes, `01..=0A`), with no explicit `img/`
/// directory entry (implied, exactly like F40's own worked example).
fn build_docs_zip(path: &Path) {
    let file = std::fs::File::create(path).expect("create");
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("readme.txt", options).expect("start_file");
    zip.write_all(b"Hello zip").expect("write_all");
    zip.start_file("img/x.png", options).expect("start_file");
    zip.write_all(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
        .expect("write_all");
    zip.finish().expect("finish");
}

/// Builds F50's example tree under `root`, with a real `docs.zip` fixture
/// (T255).
fn example_tree(root: &Path) {
    write_file(&root.join("a.txt"), b"Hello World\r\n");
    let mut b_txt = vec![0xFF, 0xFE];
    b_txt.extend(b"Ahoj svet".iter().flat_map(|&b| [b, 0]));
    write_file(&root.join("b.TXT"), &b_txt);
    write_file(
        &root.join("c.log"),
        &[0x9E, 0x6C, 0x74, 0xFD, 0x20, 0x6B, 0xF4, 0xF2],
    );
    write_file(&root.join("d.bin"), &[0x00, 0x4D, 0x5A, 0x90, 0x00, 0xFF]);
    build_docs_zip(&root.join("docs.zip"));
    write_file(&root.join("sub").join("e.txt"), b"hello again");
    write_file(&root.join("sub").join("deep").join("f.md"), b"nothing here");
    mkdir_all(&root.join("sub").join("Text"));
}

fn query(root: &Path, mask: &str, subfolders: bool) -> FindQuery {
    FindQuery {
        root: root.to_path_buf(),
        root_shown: root.display().to_string(),
        names: NameMatcher::new(mask, false).expect("mask should compile"),
        subfolders,
        archives: false,
        content: None,
        ansi: WINDOWS_1252,
    }
}

fn query_regex(root: &Path, pattern: &str, subfolders: bool) -> FindQuery {
    FindQuery {
        names: NameMatcher::new(pattern, true).expect("regex should compile"),
        ..query(root, "*", subfolders)
    }
}

fn run_collect(q: &FindQuery) -> (Vec<FoundItem>, FindStats) {
    let cancel = AtomicBool::new(false);
    let mut found = Vec::new();
    let stats = run(q, &cancel, &mut |event| {
        if let WalkEvent::Found(item) = event {
            found.push(item);
        }
    })
    .expect("walk should finish normally");
    (found, stats)
}

fn shown(items: &[FoundItem]) -> Vec<String> {
    items.iter().map(|i| i.shown.clone()).collect()
}

const SEP: char = std::path::MAIN_SEPARATOR;

fn dir_text(path: &Path) -> String {
    format!("{}{SEP}", path.display())
}

/// `query`, with `archives` set (F50.12, T255).
fn query_archives(root: &Path, mask: &str, subfolders: bool, archives: bool) -> FindQuery {
    FindQuery {
        archives,
        ..query(root, mask, subfolders)
    }
}

/// An archive member's shown path (F40.6): `archive_file` joined with
/// `parts`. Mirrors `app::archive_path`'s own text form (never built via
/// `Path::join` on a member name, same as that helper) without being able to
/// call it directly - `archive_path` is `pub(crate)`, not reachable from this
/// external test crate.
fn member_shown(archive_file: &Path, parts: &[&str]) -> String {
    format!(
        "{}{SEP}{}",
        archive_file.display(),
        parts.join(&SEP.to_string())
    )
}

/// A folder's shown path inside an archive (trailing separator, F50.14).
/// `member_shown(archive_file, &[])` already ends in `SEP` (the archive's
/// own root), so this only needs to add one for a non-empty `parts`.
fn member_dir_shown(archive_file: &Path, parts: &[&str]) -> String {
    if parts.is_empty() {
        member_shown(archive_file, parts)
    } else {
        format!("{}{SEP}", member_shown(archive_file, parts))
    }
}

// ---------------------------------------------------------------------
// F50.6/F50.7 name-matching examples, in order.
// ---------------------------------------------------------------------

#[test]
fn star_dot_txt_example_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, stats) = run_collect(&query(&root, "*.txt", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.checked, 7);
}

#[test]
fn question_dot_txt_example_matches_the_same_three() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "?.txt", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
}

#[test]
fn multi_part_mask_example() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "*.txt; *.md", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
            root.join("sub")
                .join("deep")
                .join("f.md")
                .display()
                .to_string(),
        ]
    );
}

#[test]
fn bare_word_matches_folder_names_too() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "te", true));
    assert_eq!(
        shown(&found),
        vec![dir_text(&root.join("sub").join("Text"))]
    );
    assert!(found[0].is_dir);
}

#[test]
fn star_and_star_dot_star_and_empty_mask_give_every_entry_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let expected = vec![
        dir_text(&root.join("sub")),
        root.join("a.txt").display().to_string(),
        root.join("b.TXT").display().to_string(),
        root.join("c.log").display().to_string(),
        root.join("d.bin").display().to_string(),
        root.join("docs.zip").display().to_string(),
        dir_text(&root.join("sub").join("deep")),
        dir_text(&root.join("sub").join("Text")),
        root.join("sub").join("e.txt").display().to_string(),
        root.join("sub")
            .join("deep")
            .join("f.md")
            .display()
            .to_string(),
    ];

    for mask in ["*", "*.*", ""] {
        let (found, _) = run_collect(&query(&root, mask, true));
        assert_eq!(shown(&found), expected, "mask {mask:?}");
    }
}

#[test]
fn regex_mode_examples() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query_regex(&root, r"^[ab]\.", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
        ]
    );

    let (found2, _) = run_collect(&query_regex(&root, r"\.(md|log)$", true));
    assert_eq!(
        shown(&found2),
        vec![
            root.join("c.log").display().to_string(),
            root.join("sub")
                .join("deep")
                .join("f.md")
                .display()
                .to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// Subfolders off.
// ---------------------------------------------------------------------

#[test]
fn subfolders_off_only_lists_the_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "*", false));
    assert_eq!(
        shown(&found),
        vec![
            dir_text(&root.join("sub")),
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("c.log").display().to_string(),
            root.join("d.bin").display().to_string(),
            root.join("docs.zip").display().to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// Content search.
// ---------------------------------------------------------------------

#[test]
fn content_hello_finds_a_txt_and_sub_e_txt_never_folders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let mut q = query(&root, "*", true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let (found, _) = run_collect(&q);
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert!(found.iter().all(|f| !f.is_dir));
}

// ---------------------------------------------------------------------
// FoundItem's exact fields for a folder result.
// ---------------------------------------------------------------------

#[test]
fn found_item_fields_for_sub_text_folder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "te", true));
    assert_eq!(found.len(), 1);
    let item = &found[0];
    assert_eq!(item.folder, root.join("sub"));
    assert_eq!(item.name, "Text");
    assert!(item.is_dir);
    assert!(item.shown.ends_with(SEP));
}

// ---------------------------------------------------------------------
// F50.12 archives (T255).
// ---------------------------------------------------------------------

/// F50.12's own worked example: mask `*`, subfolders on, archives on - the
/// F50.6 `*` list with three more rows right after `docs.zip`:
/// `docs.zip\img\`, `docs.zip\readme.txt`, `docs.zip\img\x.png`.
#[test]
fn archives_on_star_mask_full_example() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let (found, _) = run_collect(&query_archives(&root, "*", true, true));
    assert_eq!(
        shown(&found),
        vec![
            dir_text(&root.join("sub")),
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("c.log").display().to_string(),
            root.join("d.bin").display().to_string(),
            zip.display().to_string(),
            member_dir_shown(&zip, &["img"]),
            member_shown(&zip, &["readme.txt"]),
            member_shown(&zip, &["img", "x.png"]),
            dir_text(&root.join("sub").join("deep")),
            dir_text(&root.join("sub").join("Text")),
            root.join("sub").join("e.txt").display().to_string(),
            root.join("sub")
                .join("deep")
                .join("f.md")
                .display()
                .to_string(),
        ]
    );
}

/// Review MINOR (T255): an archive found *mid-walk* (not as the root) is
/// always searched in full depth regardless of `q.subfolders` - that setting
/// only ever limits how deep *real* folders are entered. With `subfolders`
/// off here, the root listing itself only yields its own top-level entries,
/// but `docs.zip`'s own members are still found at every depth, including
/// the nested `img\x.png`.
#[test]
fn subfolders_off_still_searches_a_mid_walk_archive_in_full_depth() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let (found, _) = run_collect(&query_archives(&root, "*", false, true));
    assert_eq!(
        shown(&found),
        vec![
            dir_text(&root.join("sub")),
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("c.log").display().to_string(),
            root.join("d.bin").display().to_string(),
            zip.display().to_string(),
            member_dir_shown(&zip, &["img"]),
            member_shown(&zip, &["readme.txt"]),
            member_shown(&zip, &["img", "x.png"]),
        ]
    );
}

/// Review MINOR (T255), the other half: when the archive itself *is* the
/// root (F50.13), `q.subfolders` applies inside it exactly like a real
/// folder root - with it off, only the archive's own top level is listed,
/// never the nested `img\x.png`.
#[test]
fn subfolders_off_limits_depth_when_the_archive_is_the_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let (found, _) = run_collect(&query_archives(&zip, "*", false, false));
    assert_eq!(
        shown(&found),
        vec![
            member_dir_shown(&zip, &["img"]),
            member_shown(&zip, &["readme.txt"]),
        ],
        "only the archive's own top level, no nested img\\x.png"
    );
}

/// F50.12's second example: mask `*.txt`, archives on - `docs.zip\
/// readme.txt` slots in where `docs.zip` itself would otherwise be, and 9
/// files are checked (7 ordinary files plus the 2 archive members).
#[test]
fn archives_on_txt_mask_example() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let (found, stats) = run_collect(&query_archives(&root, "*.txt", true, true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            member_shown(&zip, &["readme.txt"]),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.checked, 9);
}

/// F50.12's third example: Text `hello`, not case sensitive, archives on.
#[test]
fn archives_on_content_hello_example() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let mut q = query_archives(&root, "*", true, true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let (found, _) = run_collect(&q);
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            member_shown(&zip, &["readme.txt"]),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
}

/// The same tree, with a real `docs.7z` fixture instead of `docs.zip`
/// (identical members, same content).
fn build_docs_sevenz(path: &Path) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod};

    let mut sz = ArchiveWriter::create(path).expect("ArchiveWriter::create");
    sz.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::LZMA2)]);
    sz.push_archive_entry(
        ArchiveEntry::new_file("readme.txt"),
        Some(std::io::Cursor::new(b"Hello zip".to_vec())),
    )
    .expect("push readme.txt");
    sz.push_archive_entry(
        ArchiveEntry::new_file("img/x.png"),
        Some(std::io::Cursor::new(vec![1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10])),
    )
    .expect("push img/x.png");
    sz.finish().expect("finish");
}

#[test]
fn archives_on_txt_mask_example_with_7z() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    write_file(&root.join("a.txt"), b"Hello World\r\n");
    let mut b_txt = vec![0xFF, 0xFE];
    b_txt.extend(b"Ahoj svet".iter().flat_map(|&b| [b, 0]));
    write_file(&root.join("b.TXT"), &b_txt);
    write_file(
        &root.join("c.log"),
        &[0x9E, 0x6C, 0x74, 0xFD, 0x20, 0x6B, 0xF4, 0xF2],
    );
    write_file(&root.join("d.bin"), &[0x00, 0x4D, 0x5A, 0x90, 0x00, 0xFF]);
    let sevenz = root.join("docs.7z");
    build_docs_sevenz(&sevenz);
    write_file(&root.join("sub").join("e.txt"), b"hello again");
    write_file(&root.join("sub").join("deep").join("f.md"), b"nothing here");
    mkdir_all(&root.join("sub").join("Text"));

    let (found, stats) = run_collect(&query_archives(&root, "*.txt", true, true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            member_shown(&sevenz, &["readme.txt"]),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.checked, 9);
}

/// `archives` off: `docs.zip` is only a plain file, its members never
/// searched - no change from T254's own real-folder-only behaviour.
#[test]
fn archives_off_docs_zip_is_only_a_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, stats) = run_collect(&query_archives(&root, "*.zip", true, false));
    assert_eq!(
        shown(&found),
        vec![root.join("docs.zip").display().to_string()]
    );
    assert_eq!(stats.checked, 7);
}

/// A *Stored* (uncompressed) zip whose one member's raw bytes contain
/// `hello`: the member's own content matches, and - since Stored means the
/// member's literal bytes sit uncompressed inside the zip file itself - so
/// does the `.zip` file's own raw-bytes content check (F50.12's documented
/// edge: "a file is a file", even an archive one, per 5.27 and section 4's
/// "contains neither Hello nor hello" note for the *Deflate* fixture, which
/// does not apply to a Stored member).
#[test]
fn stored_zip_raw_bytes_also_match_the_zip_itself() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    mkdir_all(&root);
    let zip_path = root.join("pack.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("data.bin", options).expect("start_file");
        zip.write_all(b"say hello there").expect("write_all");
        zip.finish().expect("finish");
    }

    let mut q = query_archives(&root, "*", false, true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let (found, _) = run_collect(&q);
    assert_eq!(
        shown(&found),
        vec![
            zip_path.display().to_string(),
            member_shown(&zip_path, &["data.bin"]),
        ]
    );
}

/// Sets general-purpose bit 0 (encrypted) directly in a real zip's bytes -
/// `tests/archive.rs`'s own `patch_encrypted_flag` technique, since this
/// crate's chosen `zip` feature set (no `aes-crypto`) can't produce an
/// encrypted member any other way.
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

fn build_encrypted_zip(path: &Path) {
    {
        let file = std::fs::File::create(path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("secret.txt", options).expect("start_file");
        zip.write_all(b"hello secret").expect("write_all");
        zip.finish().expect("finish");
    }
    let mut bytes = std::fs::read(path).expect("read");
    patch_encrypted_flag(&mut bytes);
    std::fs::write(path, &bytes).expect("rewrite with the encrypted flag set");
}

/// An encrypted member's name still matches with content off, but counts as
/// unreadable (never a result) when content is on - no password is ever
/// asked for (F50.12).
#[test]
fn encrypted_member_name_matches_but_content_is_unreadable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    mkdir_all(&root);
    let zip_path = root.join("enc.zip");
    build_encrypted_zip(&zip_path);

    // Content off: the name still matches.
    let (found, stats) = run_collect(&query_archives(&root, "*.txt", false, true));
    assert_eq!(
        shown(&found),
        vec![member_shown(&zip_path, &["secret.txt"])]
    );
    assert_eq!(stats.unreadable, 0);

    // Content on: the member is unreadable, and never a result.
    let mut q = query_archives(&root, "*.txt", false, true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let (found2, stats2) = run_collect(&q);
    assert!(found2.is_empty(), "{found2:?}");
    assert_eq!(stats2.unreadable, 1);
}

/// A corrupt `.zip` (not even a valid archive) counts as unreadable; the
/// walk continues past it to the rest of the tree.
#[test]
fn corrupt_zip_counts_as_unreadable_and_the_walk_goes_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    mkdir_all(&root);
    write_file(&root.join("a.txt"), b"hello");
    write_file(&root.join("bad.zip"), b"not a real zip, just bytes");
    write_file(&root.join("z.txt"), b"world");

    let (found, stats) = run_collect(&query_archives(&root, "*", false, true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("bad.zip").display().to_string(),
            root.join("z.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.unreadable, 1);
}

/// A nested archive member (`inner.zip`, holding garbage bytes - never a
/// valid zip) matches by name but is never opened: if it were, that garbage
/// would fail to parse and bump `unreadable`, which this asserts never
/// happens.
#[test]
fn nested_archive_member_matched_by_name_never_opened() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    mkdir_all(&root);
    let outer_path = root.join("outer.zip");
    {
        let file = std::fs::File::create(&outer_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("inner.zip", options).expect("start_file");
        zip.write_all(b"not a real zip, just garbage bytes")
            .expect("write_all");
        zip.finish().expect("finish");
    }

    let (found, stats) = run_collect(&query_archives(&root, "*.zip", true, true));
    assert_eq!(
        shown(&found),
        vec![
            outer_path.display().to_string(),
            member_shown(&outer_path, &["inner.zip"]),
        ]
    );
    assert_eq!(stats.unreadable, 0, "inner.zip must never be opened");
}

/// `FoundItem::folder` for a nested member (`docs.zip\img\x.png`) is the
/// archive path of the member's own folder (`docs.zip\img`), built the same
/// safe way as a real folder's `dir_path` - never a hand-rolled join on the
/// member's name.
#[test]
fn found_item_folder_for_nested_member() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let (found, _) = run_collect(&query_archives(&root, "x.png", true, true));
    assert_eq!(found.len(), 1);
    let item = &found[0];
    assert_eq!(item.name, "x.png");
    assert!(!item.is_dir);
    assert_eq!(
        item.folder,
        PathBuf::from(format!("{}{SEP}img", zip.display()))
    );
}

/// The archive root (F50.13): `...\docs.zip` and `...\docs.zip\img` as
/// roots, with `archives` *off* in the form - F50.13 works whatever that
/// setting says.
#[test]
fn archive_root_whole_archive_and_subfolder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let whole = query_archives(&zip, "*", true, false);
    let (found, _) = run_collect(&whole);
    assert_eq!(
        shown(&found),
        vec![
            member_dir_shown(&zip, &["img"]),
            member_shown(&zip, &["readme.txt"]),
            member_shown(&zip, &["img", "x.png"]),
        ]
    );

    let img_root = zip.join("img");
    let sub = query_archives(&img_root, "*", true, false);
    let (found2, _) = run_collect(&sub);
    assert_eq!(shown(&found2), vec![member_shown(&zip, &["img", "x.png"])]);
}

/// Review MAJOR 2 (T255): the archive is found the same way F40 finds a
/// typed path - every `archive_candidates` entry is tried in order, a real
/// directory is skipped past (not given up on), and only a missing candidate
/// stops the search. A real folder literally named `x.zip` holds a real
/// archive `pack.zip`; the root points inside that nested archive
/// (`...\x.zip\pack.zip\docs`). The OLD code (which only ever tried the
/// *first* candidate, `x.zip` itself - a real directory, not a file) would
/// have given up right there with a spurious "Cannot open" failure; the
/// fixed code keeps going to the next, deeper candidate (`x.zip\pack.zip`,
/// which really is a file) and finds the archive.
#[test]
fn archive_found_past_a_real_directory_candidate_that_shares_its_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    let fake_archive_dir = root.join("x.zip");
    mkdir_all(&fake_archive_dir);

    let pack_path = fake_archive_dir.join("pack.zip");
    {
        let file = std::fs::File::create(&pack_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("docs/file1.txt", options)
            .expect("start_file");
        zip.write_all(b"hello docs").expect("write_all");
        zip.finish().expect("finish");
    }

    let find_root = fake_archive_dir.join("pack.zip").join("docs");
    let (found, _) = run_collect(&query_archives(&find_root, "*", true, false));
    assert_eq!(
        shown(&found),
        vec![member_shown(&pack_path, &["docs", "file1.txt"])],
        "the search must find pack.zip past the real-directory x.zip candidate"
    );
}

/// The archive root's two failure texts (F50.13, reusing F40's navigate
/// texts): a missing inner folder, and an inner path through a file instead
/// of a folder.
#[test]
fn archive_root_failures() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let missing = zip.join("nope");
    match run(
        &query_archives(&missing, "*", true, false),
        &AtomicBool::new(false),
        &mut |_| {},
    ) {
        Err(FindEnd::Failed(text)) => assert_eq!(
            text,
            format!("The directory \"{}\" does not exist.", missing.display())
        ),
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }

    let through_file = zip.join("readme.txt");
    match run(
        &query_archives(&through_file, "*", true, false),
        &AtomicBool::new(false),
        &mut |_| {},
    ) {
        Err(FindEnd::Failed(text)) => assert_eq!(
            text,
            format!("\"{}\" is not a directory.", through_file.display())
        ),
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

/// Review MAJOR 1 (T255): `root_shown` covers ALL of F50.13's failure texts,
/// not just the two plain-folder ones from T254 - the archive-root
/// NotFound/NotDir texts must use the as-typed `q.root_shown`, not the
/// resolved `q.root`, exactly like those two. Goes through
/// `FindForm::validate` (not a hand-built `FindQuery`) so `root_shown` is the
/// as-typed text while `root` is genuinely resolved through a `..` detour -
/// the same distinction `validate_dot_dot_resolution` exercises for a plain
/// folder root.
#[test]
fn archive_root_failures_use_root_shown_not_resolved_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);
    let zip = root.join("docs.zip");

    let typed_missing = format!(r"{}\..\docs.zip\nope", zip.display());
    let f = FindForm {
        root: typed_missing.clone(),
        ..FindForm::default()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, zip.join("nope"), "root must resolve the .. detour");
    assert_eq!(
        q.root_shown, typed_missing,
        "root_shown keeps the as-typed text"
    );
    match run(&q, &AtomicBool::new(false), &mut |_| {}) {
        Err(FindEnd::Failed(text)) => assert_eq!(
            text,
            format!("The directory \"{typed_missing}\" does not exist.")
        ),
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }

    let typed_through_file = format!(r"{}\..\docs.zip\readme.txt", zip.display());
    let f2 = FindForm {
        root: typed_through_file.clone(),
        ..FindForm::default()
    };
    let q2 = f2.validate().expect("should validate");
    assert_eq!(q2.root, zip.join("readme.txt"));
    assert_eq!(q2.root_shown, typed_through_file);
    match run(&q2, &AtomicBool::new(false), &mut |_| {}) {
        Err(FindEnd::Failed(text)) => assert_eq!(
            text,
            format!("\"{typed_through_file}\" is not a directory.")
        ),
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

/// Cancel during `extract_members` stops the search with whatever was found
/// before the cancel took effect.
#[test]
fn cancel_during_extract_members_stops_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    mkdir_all(&root);
    let zip_path = root.join("pack.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("one.txt", options).expect("start_file");
        zip.write_all(b"hello one").expect("write_all");
        zip.start_file("two.txt", options).expect("start_file");
        zip.write_all(b"hello two").expect("write_all");
        zip.finish().expect("finish");
    }

    let mut q = query_archives(&root, "*.txt", false, true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let cancel = AtomicBool::new(false);
    let found: Mutex<Vec<FoundItem>> = Mutex::new(Vec::new());
    let result = run(&q, &cancel, &mut |event| {
        if let WalkEvent::Found(item) = event {
            found.lock().expect("lock").push(item);
            cancel.store(true, Ordering::Relaxed);
        }
    });
    match result {
        Err(FindEnd::Stopped(stats)) => assert_eq!(stats.found, 1),
        other => panic!("expected Err(Stopped(..)), got {other:?}"),
    }
    assert_eq!(found.lock().expect("lock").len(), 1);
}

// ---------------------------------------------------------------------
// T255 final acceptance (tester): independent spot-checks with the
// tester's own fixtures, built from scratch rather than reusing
// `example_tree`/`build_docs_zip` - see the T255 task entry's own list
// plus the round-1 review's two MAJOR fixes.
// ---------------------------------------------------------------------

/// A small zip of the tester's own design, with one subfolder nested two
/// members deep: top-level `jan.csv` and `summary.txt` (which never
/// matches), plus `data/feb.csv` one level down (no explicit `data/`
/// directory entry - implied, like `build_docs_zip`'s own `img/`). Lives
/// inside a real folder alongside nothing else, so the only checked items
/// are the zip itself (as a real file) plus its three members.
fn build_reports_zip(path: &Path) {
    let file = std::fs::File::create(path).expect("create");
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("jan.csv", options).expect("start_file");
    zip.write_all(b"month,total\njan,1").expect("write_all");
    zip.start_file("summary.txt", options).expect("start_file");
    zip.write_all(b"not a csv").expect("write_all");
    zip.start_file("data/feb.csv", options).expect("start_file");
    zip.write_all(b"month,total\nfeb,2").expect("write_all");
    zip.finish().expect("finish");
}

/// Independent fixture (not `example_tree`): wildcard mask `*.csv` finds
/// both members of a fresh zip, including the one inside its own nested
/// subfolder, in F1.2's sorted/DFS order - `jan.csv` (the archive's own
/// top level) before `data\feb.csv` (entered after it, per "folders then
/// files, children before siblings"). `checked` counts every member seen:
/// `jan.csv`, `summary.txt` and `feb.csv`, plus the zip file itself in the
/// real-folder loop.
#[test]
fn tester_own_zip_fixture_wildcard_mask_finds_nested_member_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("spotcheck1");
    mkdir_all(&root);
    let zip = root.join("reports.zip");
    build_reports_zip(&zip);

    let (found, stats) = run_collect(&query_archives(&root, "*.csv", true, true));
    assert_eq!(
        shown(&found),
        vec![
            member_shown(&zip, &["jan.csv"]),
            member_shown(&zip, &["data", "feb.csv"]),
        ],
        "wildcard mask must find both members, nested one in DFS order"
    );
    assert_eq!(
        stats.checked, 4,
        "reports.zip + jan.csv + summary.txt + feb.csv"
    );
}

/// Independent fixture for the depth-rule distinction the round-1 review
/// turned up: a real folder (`realsub\realdeep`, two real levels) next to
/// an archive (`pack.zip`) whose own members are nested two levels deep
/// (`x\y\deep.dat`). With `subfolders` off:
/// - the real nested folder's file is never reached (real folders only go
///   one level deep when `subfolders` is off);
/// - the archive, found *mid-walk* while listing the root, is still
///   searched in full depth regardless - its deeply nested member is
///   still found.
#[test]
fn tester_own_fixture_mid_walk_archive_always_full_depth_even_when_real_subfolders_are_shallow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("spotcheck2");
    mkdir_all(&root);
    write_file(
        &root.join("realsub").join("realdeep").join("never_seen.dat"),
        b"should not be reached with subfolders off",
    );
    let zip = root.join("pack.zip");
    {
        let file = std::fs::File::create(&zip).expect("create");
        let mut zip_w = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip_w
            .start_file("x/y/deep.dat", options)
            .expect("start_file");
        zip_w
            .write_all(b"nested archive member")
            .expect("write_all");
        zip_w.finish().expect("finish");
    }

    let (found, _) = run_collect(&query_archives(&root, "*.dat", false, true));
    assert_eq!(
        shown(&found),
        vec![member_shown(&zip, &["x", "y", "deep.dat"])],
        "the real nested file must be skipped (subfolders off), but the \
         mid-walk archive's own nested member must still be found"
    );
}

/// The other half of the same distinction, with the tester's own fixture:
/// when that very same archive is used directly AS the search root,
/// `subfolders` off now limits ITS OWN internal folders too - the nested
/// `x\y\deep.dat` member is not reached, only `pack.zip`'s own top level
/// (`x\`, a bare directory match since mask is `*`).
#[test]
fn tester_own_fixture_archive_as_root_respects_subfolders_for_its_own_depth() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("spotcheck3");
    mkdir_all(&root);
    let zip = root.join("pack.zip");
    {
        let file = std::fs::File::create(&zip).expect("create");
        let mut zip_w = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip_w
            .start_file("x/y/deep.dat", options)
            .expect("start_file");
        zip_w
            .write_all(b"nested archive member")
            .expect("write_all");
        zip_w.finish().expect("finish");
    }

    let (found, _) = run_collect(&query_archives(&zip, "*", false, false));
    assert_eq!(
        shown(&found),
        vec![member_dir_shown(&zip, &["x"])],
        "archive-as-root must respect subfolders for its OWN internal depth"
    );
}

/// Independent spot-check of the archive-root failure texts (round-1
/// MAJOR 1): built directly as a `FindQuery` (no `FindForm::validate`
/// detour), with `root_shown` typed in a different case/spelling than the
/// resolved `root` it is paired with - Windows' case-insensitive
/// filesystem still resolves `root` to the real archive, but the failure
/// text must use the as-typed `root_shown`, never the resolved form.
#[test]
fn tester_own_spotcheck_archive_root_failure_uses_as_typed_text_not_resolved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("spotcheck4");
    mkdir_all(&root);
    let zip = root.join("Archive.ZIP");
    {
        let file = std::fs::File::create(&zip).expect("create");
        let mut zip_w = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip_w.start_file("real.txt", options).expect("start_file");
        zip_w.write_all(b"present").expect("write_all");
        zip_w.finish().expect("finish");
    }

    // `root` is the real, correctly-resolved path to the archive plus a
    // missing inner member; `root_shown` differs only in case/spelling
    // (lowercase extension, different inner spelling) - exactly the kind
    // of as-typed text a user might have entered, which Windows' own
    // case-insensitive filesystem still resolves to the very same file.
    let typed_shown = format!(r"{}\archive.zip\MISSING", root.display());
    let q = FindQuery {
        root: zip.join("MISSING"),
        root_shown: typed_shown.clone(),
        names: NameMatcher::new("*", false).expect("mask"),
        subfolders: true,
        archives: false,
        content: None,
        ansi: WINDOWS_1252,
    };
    match run(&q, &AtomicBool::new(false), &mut |_| {}) {
        Err(FindEnd::Failed(text)) => {
            assert_eq!(
                text,
                format!("The directory \"{typed_shown}\" does not exist."),
                "failure text must use the as-typed root_shown, not the resolved path"
            );
            assert!(
                !text.contains(&zip.display().to_string()),
                "must not contain the resolved path's own (differently-cased) spelling: {text:?}"
            );
        }
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

/// Independent confirmation that `archives: false` still treats a `.zip`
/// purely as an ordinary file (no regression from T254): a fresh,
/// differently-shaped fixture from `archives_off_docs_zip_is_only_a_file`,
/// with a mask that would match a member name if the archive were ever
/// opened, proving the members are never even looked at.
#[test]
fn tester_own_spotcheck_archives_false_is_an_ordinary_file_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("spotcheck5");
    mkdir_all(&root);
    let zip = root.join("bundle.zip");
    {
        let file = std::fs::File::create(&zip).expect("create");
        let mut zip_w = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip_w.start_file("bundle.zip", options).expect("start_file");
        zip_w
            .write_all(b"a member that happens to share the archive's own name")
            .expect("write_all");
        zip_w.finish().expect("finish");
    }
    write_file(&root.join("plain.txt"), b"ordinary");

    let (found, stats) = run_collect(&query_archives(&root, "bundle.zip", true, false));
    assert_eq!(
        shown(&found),
        vec![zip.display().to_string()],
        "only the archive file itself, never its member of the same name"
    );
    assert_eq!(
        stats.checked, 2,
        "bundle.zip + plain.txt only - member never counted"
    );
}

/// Independent confirmation that cancelling during `extract_members`
/// stops promptly: ten members, all matching a content needle, with the
/// cancel flag set as soon as the first is found. If extraction kept
/// going through the rest of the members instead of stopping promptly,
/// `found` would end up far larger than 1.
#[test]
fn tester_own_spotcheck_cancel_during_extract_members_is_prompt_with_many_members() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("spotcheck6");
    mkdir_all(&root);
    let zip = root.join("many.zip");
    {
        let file = std::fs::File::create(&zip).expect("create");
        let mut zip_w = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..10 {
            zip_w
                .start_file(format!("member{i:02}.txt"), options)
                .expect("start_file");
            zip_w
                .write_all(format!("hello member {i}").as_bytes())
                .expect("write_all");
        }
        zip_w.finish().expect("finish");
    }

    let mut q = query_archives(&root, "*.txt", false, true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let cancel = AtomicBool::new(false);
    let found: Mutex<Vec<FoundItem>> = Mutex::new(Vec::new());
    let result = run(&q, &cancel, &mut |event| {
        if let WalkEvent::Found(item) = event {
            found.lock().expect("lock").push(item);
            cancel.store(true, Ordering::Relaxed);
        }
    });
    match result {
        Err(FindEnd::Stopped(stats)) => assert_eq!(
            stats.found, 1,
            "must stop promptly after the first match, not drain all 10 members"
        ),
        other => panic!("expected Err(Stopped(..)), got {other:?}"),
    }
    assert_eq!(found.lock().expect("lock").len(), 1);
}

// ---------------------------------------------------------------------
// Windows-only: a directory junction is a candidate, never entered.
// ---------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn directory_junction_is_a_candidate_but_never_entered() {
    use std::process::Command;

    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let root = base.join("t");
    example_tree(&root);

    // The junction points at the root's own PARENT folder - the actual
    // upward/cyclic case that matters for an iterative walker (Q12): if it
    // were (wrongly) entered, the walker would re-discover `root` itself
    // through the link and could loop forever. `base` (the parent) holds a
    // marker file that must never show up as a result.
    write_file(&base.join("should_not_appear.txt"), b"nope");

    let link = root.join("link_to_parent");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(base)
        .status()
        .expect("mklink should run");
    assert!(status.success(), "mklink /J failed for {link:?}");

    let (found, _) = run_collect(&query(&root, "*", true));

    assert!(found.iter().any(|f| f.name == "link_to_parent" && f.is_dir));
    assert!(!found.iter().any(|f| f.name == "should_not_appear.txt"));
}

// ---------------------------------------------------------------------
// Windows-only: an access-denied subfolder counts as unreadable.
// ---------------------------------------------------------------------

#[cfg(windows)]
struct DenyReadGuard {
    path: PathBuf,
    username: String,
}

#[cfg(windows)]
impl DenyReadGuard {
    fn new(path: &Path) -> Self {
        use std::process::Command;

        let username = std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
        let status = Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg(format!("{username}:(RD)"))
            .status()
            .expect("run icacls /deny");
        assert!(
            status.success(),
            "icacls /deny failed for {}",
            path.display()
        );
        Self {
            path: path.to_path_buf(),
            username,
        }
    }
}

#[cfg(windows)]
impl Drop for DenyReadGuard {
    fn drop(&mut self) {
        use std::process::Command;

        let _ = Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.username)
            .status();
    }
}

#[cfg(windows)]
#[test]
fn access_denied_subfolder_counts_as_unreadable_and_the_walk_goes_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let locked = root.join("sub").join("deep");
    // Declared after `dir`, so it drops (restoring access) before `dir`
    // drops (recursively deleting the tree), even on panic.
    let _guard = DenyReadGuard::new(&locked);

    // F50.15's own worked example: mask `*.txt`, `deep` (the only folder
    // holding a `.md` file) denied. `a.txt`, `b.TXT` and `sub\e.txt` still
    // match - this demonstrates the walk actually continues past the denied
    // folder with the rest of the tree intact, not just that `f.md` itself
    // is never seen.
    let (found, stats) = run_collect(&query(&root, "*.txt", true));

    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.checked, 6);
    assert_eq!(stats.unreadable, 1);
}

// ---------------------------------------------------------------------
// Cancel.
// ---------------------------------------------------------------------

#[test]
fn cancel_after_first_found_stops_with_exactly_one_result() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let q = query(&root, "*", true);
    let cancel = AtomicBool::new(false);
    let found: Mutex<Vec<FoundItem>> = Mutex::new(Vec::new());
    let result = run(&q, &cancel, &mut |event| {
        if let WalkEvent::Found(item) = event {
            found.lock().expect("lock").push(item);
            cancel.store(true, Ordering::Relaxed);
        }
    });
    match result {
        Err(FindEnd::Stopped(stats)) => assert_eq!(stats.found, 1),
        other => panic!("expected Err(Stopped(..)), got {other:?}"),
    }
    assert_eq!(found.lock().expect("lock").len(), 1);
}

// ---------------------------------------------------------------------
// Root failures.
// ---------------------------------------------------------------------

#[test]
fn root_failure_missing_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("does_not_exist");
    let cancel = AtomicBool::new(false);
    match run(&query(&root, "*", true), &cancel, &mut |_| {}) {
        Err(FindEnd::Failed(text)) => assert!(
            text.starts_with(&format!("Cannot open \"{}\":", root.display())),
            "unexpected text: {text:?}"
        ),
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

#[test]
fn root_failure_plain_file_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("plain.txt");
    write_file(&root, b"just a file");
    let cancel = AtomicBool::new(false);
    match run(&query(&root, "*", true), &cancel, &mut |_| {}) {
        Err(FindEnd::Failed(text)) => {
            assert_eq!(text, format!("\"{}\" is not a folder.", root.display()));
        }
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

// ---------------------------------------------------------------------
// FindForm::validate (F50.5), every step's exact text, in order.
// ---------------------------------------------------------------------

fn form() -> FindForm {
    FindForm {
        root: r"C:\t".to_string(),
        ..FindForm::default()
    }
}

#[test]
fn validate_step1_bad_regex() {
    let f = FindForm {
        regex: true,
        mask: "[".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "The regular expression is not valid."
    );
}

#[test]
fn validate_step2_empty_root() {
    let f = FindForm {
        root: "   ".to_string(),
        ..form()
    };
    assert_eq!(f.validate().unwrap_err(), "Enter a folder to search in.");
}

#[test]
fn validate_step3_remote_url() {
    let f = FindForm {
        root: "sftp://h/x".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "Files on a remote server cannot be searched. Copy them to a local folder first (F5)."
    );
}

#[test]
fn validate_step4_bare_unc_server() {
    let f = FindForm {
        root: r"\\srv".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "\"\\\\srv\" lists the shares of a server and is not a folder. Open one of its shares first."
    );
}

#[test]
fn validate_step5_unc_parse_failure() {
    let f = FindForm {
        root: r"\\?\x".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "\"\\\\?\\x\" is not a supported network path."
    );
}

#[test]
fn validate_step6_not_absolute() {
    for root in ["docs", r"\x", "C:x"] {
        let f = FindForm {
            root: root.to_string(),
            ..form()
        };
        assert_eq!(
            f.validate().unwrap_err(),
            "Enter a full path to search in, for example C:\\Users.",
            "{root:?} should not be absolute"
        );
    }
}

#[test]
fn validate_step7_empty_needle_text_and_hex() {
    let f = FindForm {
        content_on: true,
        ..form()
    };
    assert_eq!(f.validate().unwrap_err(), "Enter the text to search for.");

    let f_hex = FindForm {
        content_on: true,
        hex: true,
        ..form()
    };
    assert_eq!(
        f_hex.validate().unwrap_err(),
        "Enter the bytes to search for."
    );
}

#[test]
fn validate_step8_invalid_hex() {
    let f = FindForm {
        content_on: true,
        hex: true,
        needle: "4G".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "Hex bytes must be pairs of hex digits, for example 4D 5A 90."
    );
}

#[test]
fn validate_two_errors_give_the_earlier_one() {
    let f = FindForm {
        regex: true,
        mask: "[".to_string(),
        root: String::new(),
        ..FindForm::default()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "The regular expression is not valid."
    );
}

#[test]
fn validate_dot_dot_resolution() {
    let f = FindForm {
        root: r"C:\t\..\t\".to_string(),
        ..form()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, PathBuf::from(r"C:\t"));
}

/// Regression test (T254 review): a root typed with a `..` detour resolves
/// to a clean `q.root`, but a bug once built every shown path and
/// `Entering` text from `q.root_shown` (the as-typed text, kept only for
/// F50.13's two failure texts) instead - so a valid root containing `..`
/// produced visibly wrong, unresolved result paths. Every shown/entering
/// text must come from the resolved root: no `..` segment, no stray `/`.
#[test]
fn validate_then_run_uses_the_resolved_root_for_every_shown_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let typed = format!(r"{}\t\..\t\", dir.path().display());
    let f = FindForm {
        root: typed,
        ..FindForm::default()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, root);
    // The bug this guards against: `root_shown` is the as-typed text, which
    // legitimately differs from the resolved root and must only ever feed
    // F50.13's failure texts, never a shown/entering path.
    assert_ne!(q.root_shown, root.display().to_string());

    let cancel = AtomicBool::new(false);
    let mut found = Vec::new();
    let mut entering = Vec::new();
    let stats = run(&q, &cancel, &mut |event| match event {
        WalkEvent::Found(item) => found.push(item),
        WalkEvent::Entering(text) => entering.push(text.to_string()),
        WalkEvent::Stats(_) => {}
    })
    .expect("walk should finish normally");
    assert!(stats.found > 0, "expected results on the example tree");

    for text in found
        .iter()
        .map(|f| f.shown.as_str())
        .chain(entering.iter().map(String::as_str))
    {
        assert!(
            !text.contains(".."),
            "must not contain a `..` segment: {text:?}"
        );
        assert!(!text.contains('/'), "must use `\\` only, no `/`: {text:?}");
    }
}

#[test]
fn validate_strips_one_pair_of_quotes() {
    let f = FindForm {
        root: "\"C:\\t\"".to_string(),
        ..form()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, PathBuf::from(r"C:\t"));
    assert_eq!(q.root_shown, r"C:\t");
}

#[test]
fn validate_empty_mask_means_star() {
    let f = FindForm {
        mask: "   ".to_string(),
        ..form()
    };
    let q = f.validate().expect("empty mask is not an error");
    assert!(q.names.is_match("anything.ext"));
}

// ---------------------------------------------------------------------
// status_text (F50.15).
// ---------------------------------------------------------------------

#[test]
fn status_text_examples() {
    assert_eq!(status_text(&FindStatus::Idle), (String::new(), None, false));

    let stats = FindStats {
        found: 1234,
        checked: 5000,
        unreadable: 0,
    };
    let running = FindStatus::Running {
        stats,
        current: r"C:\t\sub".to_string(),
        stopping: false,
    };
    assert_eq!(
        status_text(&running),
        (
            "Searching... 1,234 found, 5,000 files checked".to_string(),
            Some(r"C:\t\sub".to_string()),
            false
        )
    );

    let stopping = FindStatus::Running {
        stats,
        current: r"C:\t\sub".to_string(),
        stopping: true,
    };
    assert_eq!(status_text(&stopping).0, "Stopping...");

    let done = FindStats {
        found: 3,
        checked: 7,
        unreadable: 0,
    };
    assert_eq!(
        status_text(&FindStatus::Ended(FindEnd::Done(done))).0,
        "Done: 3 found, 7 files checked."
    );
    assert_eq!(
        status_text(&FindStatus::Ended(FindEnd::Stopped(done))).0,
        "Stopped: 3 found, 7 files checked."
    );

    let with_unreadable = FindStats {
        found: 2,
        checked: 6,
        unreadable: 1,
    };
    assert_eq!(
        status_text(&FindStatus::Ended(FindEnd::Done(with_unreadable))).0,
        "Done: 2 found, 6 files checked. 1 could not be read."
    );

    let (line, second, is_error) =
        status_text(&FindStatus::Ended(FindEnd::Failed("boom".to_string())));
    assert_eq!((line, second, is_error), ("boom".to_string(), None, true));

    let crashed = FindStats {
        found: 1,
        checked: 2,
        unreadable: 0,
    };
    let (line, _, is_error) = status_text(&FindStatus::Crashed(crashed));
    assert_eq!(
        line,
        "Stopped: 1 found, 2 files checked. The search ended unexpectedly."
    );
    assert!(is_error);
}
