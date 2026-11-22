//! Integration tests for `fs::listing` / `fs::entry` against real temp
//! directories, per docs/DESIGN.md T2 (F1.2, F1.3, F1.4).

use std::fs::File;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;

use commander::fs::{list_drives, read_dir, EntryKind, ListError};

/// Sets the Windows `hidden` attribute on `path` via the `attrib` tool
/// (there is no `std`-only way to set file attributes).
#[cfg(windows)]
fn set_hidden(path: &std::path::Path) {
    let status = Command::new("attrib")
        .arg("+h")
        .arg(path)
        .status()
        .expect("attrib should run");
    assert!(status.success(), "attrib +h failed for {path:?}");
}

/// F1.2: `[..]` first, then all directories, then all files; within each
/// group sorted by full name case-insensitively. Hidden items are shown.
/// This is the exact example from docs/DESIGN.md F1.2.
#[cfg(windows)]
#[test]
fn f1_2_sort_order_with_hidden_items() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    for name in ["b.txt", "a.md", ".gitignore", "C.log"] {
        File::create(root.join(name)).expect("create file");
    }
    for name in ["zeta", "Alpha"] {
        std::fs::create_dir(root.join(name)).expect("create dir");
    }
    let hidden_dir = root.join(".hidden");
    std::fs::create_dir(&hidden_dir).expect("create hidden dir");
    set_hidden(&hidden_dir);

    let entries = read_dir(root).expect("read_dir");
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();

    assert_eq!(
        names,
        vec![
            "..",
            ".hidden",
            "Alpha",
            "zeta",
            ".gitignore",
            "a.md",
            "b.txt",
            "C.log",
        ]
    );

    // `..` first and is a Parent row.
    assert_eq!(entries[0].kind, EntryKind::Parent);
    // Directories before files, hidden dir included and flagged hidden.
    assert_eq!(entries[1].kind, EntryKind::Dir);
    assert!(entries[1].hidden, "\".hidden\" should be flagged hidden");
    assert_eq!(entries[2].kind, EntryKind::Dir);
    assert!(!entries[2].hidden);
    assert_eq!(entries[3].kind, EntryKind::Dir);
    // Files after all directories.
    for file_entry in &entries[4..] {
        assert_eq!(file_entry.kind, EntryKind::File);
    }

    // Hidden-ness is the OS attribute, not the dot prefix: `.gitignore` has
    // no `+h` attribute set, so it must not be flagged hidden even though
    // its name starts with a dot.
    let gitignore = entries
        .iter()
        .find(|e| e.name == ".gitignore")
        .expect("missing .gitignore");
    assert!(
        !gitignore.hidden,
        "\".gitignore\" is dot-prefixed but not hidden"
    );

    // And the converse: a non-dot-prefixed name with `+h` set is hidden.
    let plain_hidden = root.join("plain_hidden.txt");
    File::create(&plain_hidden).expect("create plain_hidden.txt");
    set_hidden(&plain_hidden);
    let entries = read_dir(root).expect("read_dir");
    let plain_hidden_entry = entries
        .iter()
        .find(|e| e.name == "plain_hidden.txt")
        .expect("missing plain_hidden.txt");
    assert!(
        plain_hidden_entry.hidden,
        "\"plain_hidden.txt\" has the hidden attribute set"
    );
}

/// F1.3: a drive root such as `C:\` has no `[..]` row. The root itself is
/// found differently per OS (F23.12, later pass T73): on Windows, a drive
/// root is the first two path components (`Prefix` + `RootDir`) of any real
/// path - here, the temp dir's own drive, so the test doesn't depend on
/// which drive letter happens to be current. Off Windows there is only the
/// one root, `/`, which is already the first (and only) `RootDir` component
/// of any absolute path, so no derivation from a temp dir is needed at all.
#[cfg(windows)]
#[test]
fn f1_3_drive_root_has_no_parent_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The root of whichever drive the temp dir lives on, e.g. `C:\`.
    let root: PathBuf = dir.path().components().take(2).collect();

    let entries = read_dir(&root).expect("read_dir of drive root");
    assert!(
        entries.iter().all(|e| e.kind != EntryKind::Parent),
        "a drive root must not contain a `..` row, got: {:?}",
        entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
}

/// The same F1.3 rule off Windows: the filesystem root `/` has no `[..]`
/// row either.
#[cfg(unix)]
#[test]
fn f1_3_drive_root_has_no_parent_row() {
    let entries = read_dir(std::path::Path::new("/")).expect("read_dir of /");
    assert!(
        entries.iter().all(|e| e.kind != EntryKind::Parent),
        "/ must not contain a `..` row, got: {:?}",
        entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
}

/// F1.4, exercised through real files and `Entry::display_name`/`ext`
/// rather than `split_name_ext` in isolation. `split_name_ext` itself is
/// pure string logic with no OS dependency at all, so (unlike the trailing-
/// dot case just below, which is a genuine Windows path-normalization quirk)
/// this holds on every OS.
#[test]
fn f1_4_name_ext_split_via_real_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    for name in ["CLAUDE.md", "archive.tar.gz", ".gitignore", "README"] {
        File::create(root.join(name)).expect("create file");
    }
    // A directory with a dotted name must never be split (Q14).
    std::fs::create_dir(root.join("some.dir")).expect("create dir");

    let entries = read_dir(root).expect("read_dir");
    let by_name = |name: &str| {
        entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("missing entry {name}"))
    };

    assert_eq!(
        (
            by_name("CLAUDE.md").display_name(),
            by_name("CLAUDE.md").ext()
        ),
        ("CLAUDE", "md")
    );
    assert_eq!(
        (
            by_name("archive.tar.gz").display_name(),
            by_name("archive.tar.gz").ext()
        ),
        ("archive.tar", "gz")
    );
    assert_eq!(
        (
            by_name(".gitignore").display_name(),
            by_name(".gitignore").ext()
        ),
        (".gitignore", "")
    );
    assert_eq!(
        (by_name("README").display_name(), by_name("README").ext()),
        ("README", "")
    );

    let some_dir = by_name("some.dir");
    assert_eq!(some_dir.kind, EntryKind::Dir);
    assert_eq!(some_dir.display_name(), "some.dir");
    assert_eq!(some_dir.ext(), "");
}

/// F1.4's trailing-dot example (`"x."` stays whole, with an empty
/// extension), through a real file - Windows-only, since this needs the
/// extended-length (`\\?\`) prefix to even create such a file: Win32
/// silently strips a bare trailing dot from an ordinary path (`"x."` ->
/// `"x"`) otherwise. Off Windows a trailing dot is an ordinary character -
/// `std::fs::File::create` makes the literal file with no special handling
/// needed - so this case isn't a separate OS-dependent path at all there;
/// it's already covered by `split_name_ext`'s own cross-platform unit tests
/// in `src/fs/entry.rs`.
#[cfg(windows)]
#[test]
fn f1_4_windows_trailing_dot_name_via_the_extended_length_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let extended_root = format!(r"\\?\{}", root.display());
    File::create(format!("{extended_root}\\x.")).expect("create file with trailing dot");

    let entries = read_dir(root).expect("read_dir");
    let x_dot = entries
        .iter()
        .find(|e| e.name == "x.")
        .expect("missing entry x.");
    assert_eq!((x_dot.display_name(), x_dot.ext()), ("x.", ""));
}

/// Q12: a directory junction is listed as its target kind (`Dir`), not as a
/// `File`, and sorts with the directories. Junctions don't need admin
/// rights, unlike symlinks, so `mklink /J` is used here.
#[cfg(windows)]
#[test]
fn q12_directory_junction_lists_as_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    let target = root.join("target_dir");
    std::fs::create_dir(&target).expect("create target dir");
    File::create(target.join("inside.txt")).expect("create file in target");

    // A plain file in the root, so "the junction sorts before any file" is
    // an assertion that can actually fail (without this, `first_file_index`
    // degenerates to `entries.len()` and the assertion below is vacuous).
    File::create(root.join("a_file.txt")).expect("create plain file");

    let link = root.join("link_to_target");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .status()
        .expect("mklink should run");
    assert!(status.success(), "mklink /J failed for {link:?}");

    let entries = read_dir(root).expect("read_dir");
    let link_entry = entries
        .iter()
        .find(|e| e.name == "link_to_target")
        .expect("missing link_to_target");
    assert_eq!(
        link_entry.kind,
        EntryKind::Dir,
        "a directory junction must be listed as its target kind (Dir)"
    );

    // The junction must sort with the directories, before any plain file.
    let junction_index = entries
        .iter()
        .position(|e| e.name == "link_to_target")
        .unwrap();
    let first_file_index = entries
        .iter()
        .position(|e| e.kind == EntryKind::File)
        .unwrap();
    assert!(
        junction_index < first_file_index,
        "the junction should sort with the directories, before any file"
    );
}

/// F1.2: "system" items (the `FILE_ATTRIBUTE_SYSTEM` bit) are shown, same as
/// hidden ones - `read_dir` must not filter them out.
#[cfg(windows)]
#[test]
fn f1_2_system_items_are_shown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    let sys_file = root.join("sys.txt");
    File::create(&sys_file).expect("create file");
    let status = Command::new("attrib")
        .arg("+s")
        .arg(&sys_file)
        .status()
        .expect("attrib should run");
    assert!(status.success(), "attrib +s failed for {sys_file:?}");

    let entries = read_dir(root).expect("read_dir");
    assert!(
        entries.iter().any(|e| e.name == "sys.txt"),
        "a system-attribute file must still be listed, got: {:?}",
        entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
}

/// F1.2 (data correctness): `read_dir` populates a file's `size` and
/// `modified` from real filesystem metadata, not just its name/kind.
#[test]
fn read_dir_populates_size_and_modified_for_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    let content = b"hello world";
    std::fs::write(root.join("data.bin"), content).expect("write file");

    let entries = read_dir(root).expect("read_dir");
    let entry = entries
        .iter()
        .find(|e| e.name == "data.bin")
        .expect("missing data.bin");
    assert_eq!(entry.size, content.len() as u64);
    assert!(
        entry.modified.is_some(),
        "a real file must have a modification time"
    );

    // Directories always report a zero size (F1.5's `<DIR>` covers the
    // display, but the underlying `Entry::size` must be 0 too).
    std::fs::create_dir(root.join("subdir")).expect("create dir");
    let entries = read_dir(root).expect("read_dir");
    let dir_entry = entries
        .iter()
        .find(|e| e.name == "subdir")
        .expect("missing subdir");
    assert_eq!(dir_entry.size, 0);
}

/// A freshly created, non-root, empty directory lists only the `..` row
/// (F1.2/F1.3: `..` is present for non-root paths, and there is nothing
/// else to sort).
#[test]
fn read_dir_of_empty_non_root_directory_has_only_parent_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let empty = root.join("empty_subdir");
    std::fs::create_dir(&empty).expect("create empty dir");

    let entries = read_dir(&empty).expect("read_dir");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "..");
    assert_eq!(entries[0].kind, EntryKind::Parent);
}

/// `read_dir` on a path that does not exist returns a `ListError` carrying
/// the offending path, rather than panicking - this is what lets F1.11
/// (panel keeps its old directory, shows the error) be built on top later.
#[test]
fn read_dir_of_missing_directory_returns_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("does_not_exist");

    let result = read_dir(&missing);
    match result {
        Err(ListError::Io { path, .. }) => assert_eq!(path, missing),
        Ok(entries) => panic!("expected an error, got entries: {entries:?}"),
    }
}

/// `list_drives` (used by F1.15's drive selector) returns at least the
/// drive the test itself is running from, only existing roots in
/// `"<LETTER>:\\"` form, and no duplicates.
#[cfg(windows)]
#[test]
fn list_drives_includes_current_drive_and_only_existing_roots() {
    let drives = list_drives();
    assert!(!drives.is_empty(), "expected at least one local drive");

    for drive in &drives {
        assert!(drive.exists(), "{drive:?} should exist");
        assert!(drive.is_dir(), "{drive:?} should be a directory");
        let s = drive.to_string_lossy();
        assert_eq!(s.len(), 3, "expected \"<LETTER>:\\\\\", got {s:?}");
        assert!(s.as_bytes()[0].is_ascii_uppercase(), "got {s:?}");
        assert_eq!(&s[1..], ":\\", "got {s:?}");
    }

    let unique: std::collections::HashSet<&PathBuf> = drives.iter().collect();
    assert_eq!(
        unique.len(),
        drives.len(),
        "list_drives must not repeat a drive"
    );

    let cwd = std::env::current_dir().expect("current_dir");
    let cwd_root: PathBuf = cwd.components().take(2).collect();
    assert!(
        drives.contains(&cwd_root),
        "expected {cwd_root:?} (the current drive) among {drives:?}"
    );
}

/// F23.12 (later pass, T73): off Windows there are no drive letters, just
/// the one filesystem root, which `list_drives` always returns as its only
/// entry - a real, existing directory that is also the current folder's own
/// root (there is only ever one).
#[cfg(unix)]
#[test]
fn list_drives_is_exactly_the_filesystem_root_off_windows() {
    let drives = list_drives();
    assert_eq!(drives, vec![PathBuf::from("/")]);
    assert!(drives[0].exists());
    assert!(drives[0].is_dir());

    let cwd = std::env::current_dir().expect("current_dir");
    assert!(
        cwd.starts_with(&drives[0]),
        "every real path, including cwd, is under the one root"
    );
}
