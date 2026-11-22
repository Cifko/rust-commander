//! Integration tests for `ops::mkdir::create_directory` against real temp
//! directories, per docs/DESIGN.md T9 (F2.2, F2.5, F2.6).

use std::fs::{self, File};

use commander::ops::mkdir::create_directory;
use commander::ops::OpError;

/// F2.2: a single-component name creates exactly that one directory under
/// `parent`, and the returned path is `parent/name`.
#[test]
fn simple_name_creates_one_directory_and_returns_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let created = create_directory(parent, "newdir").expect("create_directory");

    assert_eq!(created, parent.join("newdir"));
    assert!(parent.join("newdir").is_dir());
    // Nothing besides `newdir` appeared.
    let names: Vec<_> = fs::read_dir(parent)
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("newdir")]);
}

/// F2.5: a name with backslash separators, none of whose components exist
/// yet, creates every missing intermediate directory and returns the first
/// path component (`parent/a`), matching "the cursor goes to `[a]`".
/// Windows-only: off Windows `\` is an ordinary character, not a separator
/// (F23.12), so this exact input would create one directory literally named
/// `a\b\c` instead - the forward-slash sibling test right below already
/// covers the same "nested name, first component returned" behaviour on
/// every OS.
#[cfg(windows)]
#[test]
fn nested_backslash_name_creates_all_components_and_returns_the_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let created = create_directory(parent, "a\\b\\c").expect("create_directory");

    assert_eq!(created, parent.join("a"));
    assert!(parent.join("a").is_dir());
    assert!(parent.join("a").join("b").is_dir());
    assert!(parent.join("a").join("b").join("c").is_dir());
}

/// F2.5 (forward slash variant): `Path` normalizes `/` as a separator on
/// Windows too, so the same behaviour holds for a forward-slash name.
#[test]
fn nested_forward_slash_name_creates_all_components_and_returns_the_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let created = create_directory(parent, "a/b/c").expect("create_directory");

    assert_eq!(created, parent.join("a"));
    assert!(parent.join("a").join("b").join("c").is_dir());
}

/// F2.5 edge case: if the first component (`a`) already exists as a
/// directory but `b`/`c` do not, the missing components are still created,
/// and the return value is still `parent/a` - the only row that is actually
/// visible in `parent`'s own listing, and therefore the only sensible cursor
/// target (see the doc comment on `create_directory`).
#[test]
fn nested_name_with_existing_first_component_still_returns_first_component() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    fs::create_dir(parent.join("a")).expect("pre-create a");

    // Forward slash, not backslash: this scenario is about the "first
    // component already exists" edge case, not about which separator
    // spelling works, and `/` (unlike `\`, F23.12) is a separator on every
    // OS this builds for.
    let created = create_directory(parent, "a/b/c").expect("create_directory");

    assert_eq!(created, parent.join("a"));
    assert!(parent.join("a").join("b").is_dir());
    assert!(parent.join("a").join("b").join("c").is_dir());
}

/// F2.6: an already-existing directory at the target name is rejected with
/// `AlreadyExists`, and nothing else is touched.
#[test]
fn already_existing_directory_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    fs::create_dir(parent.join("existing")).expect("pre-create dir");

    let err = create_directory(parent, "existing").expect_err("must fail");
    assert_eq!(err.to_string(), "\"existing\" already exists");
    match err {
        OpError::AlreadyExists { name } => assert_eq!(name, "existing"),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }

    // Still exactly the one directory we pre-created; nothing new appeared.
    let names: Vec<_> = fs::read_dir(parent)
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("existing")]);
}

/// F2.6: an already-existing *file* at the target name is rejected the same
/// way as an existing directory, not silently accepted or turned into a
/// confusing IO error.
#[test]
fn already_existing_file_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    File::create(parent.join("existing.txt")).expect("pre-create file");

    let err = create_directory(parent, "existing.txt").expect_err("must fail");
    match err {
        OpError::AlreadyExists { name } => assert_eq!(name, "existing.txt"),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }

    // Still a plain file, not turned into a directory.
    assert!(parent.join("existing.txt").is_file());
}

/// F2.6: nothing is created at all when the target already exists - not
/// even missing intermediate components of a nested name.
#[test]
fn already_existing_nested_target_creates_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    fs::create_dir_all(parent.join("a").join("b").join("c")).expect("pre-create nested");

    // Forward slash, not backslash (F23.12): same reasoning as the sibling
    // "first component already exists" test above.
    let err = create_directory(parent, "a/b/c").expect_err("must fail");
    assert!(matches!(err, OpError::AlreadyExists { name } if name == "a/b/c"));
}

/// F2.6: other OS errors (here: a directory name containing a character
/// Windows rejects) surface as an `Io` error using the OS error text, and
/// nothing is created. Windows-only: `?` is one of Windows' reserved
/// filename characters (`< > : " / \ | ? *`), but an entirely ordinary one
/// on Unix filesystems - `a?b` there is just a valid directory name, so
/// `create_directory` would succeed, not fail, and there's no comparably
/// "OS rejects this character outright" case to substitute off Windows
/// (Unix filename rules only exclude `/` and the null byte, both already
/// covered by the separator/empty-name tests elsewhere in this file).
#[cfg(windows)]
#[test]
fn invalid_character_in_name_is_reported_as_io_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let err = create_directory(parent, "a?b").expect_err("must fail");
    match err {
        OpError::Io(source) => assert!(!source.to_string().is_empty()),
        other => panic!("expected Io, got {other:?}"),
    }
    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// F2.4-adjacent: `create_directory` itself is defensive about an empty or
/// whitespace-only name (the dialog is expected to disable OK for this, per
/// F2.4, but the function must not do anything surprising like creating
/// `parent` itself if it's ever called with one).
#[test]
fn empty_or_whitespace_name_is_rejected_without_creating_anything() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    for name in ["", "   "] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?}");
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// Security regression test: a name whose *first* component is `..` (or a
/// root/drive) must be rejected, and nothing created outside `parent`. This
/// covers the case that already worked before the fix for finding 1, kept
/// here alongside the "later component" cases below for completeness.
/// Windows-only (the `\` spelling specifically): off Windows `\` is an
/// ordinary character, not a separator (F23.12), so `"..\\evil"` there is
/// just a harmless, literal directory name, not a traversal attempt at all -
/// the `/`-only sibling test right below covers the real, OS-independent
/// security property (a `..` escape attempt is rejected) on every OS.
#[cfg(windows)]
#[test]
fn leading_parent_dir_component_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    let grandparent = parent.parent().expect("tempdir has a parent");
    let escape_marker = grandparent.join("evil");

    for name in ["..\\evil", "../evil"] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?} for {name:?}");
        assert!(!escape_marker.exists(), "escaped for {name:?}");
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// The same security property, off Windows: only the `/` spelling is
/// meaningful there (F23.12), but the property itself - a leading `..`
/// component is rejected, nothing created outside `parent` - must hold on
/// every OS.
#[cfg(not(windows))]
#[test]
fn leading_parent_dir_component_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    let grandparent = parent.parent().expect("tempdir has a parent");
    let escape_marker = grandparent.join("evil");

    let err = create_directory(parent, "../evil").expect_err("must fail");
    assert!(matches!(err, OpError::Io(_)), "got {err:?}");
    assert!(!escape_marker.exists(), "escaped");

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// Security regression test (finding 1): a `..` component *after* the first
/// segment must also be rejected - not just the first component - and no
/// directory may be created either under `parent` or outside it. Windows-
/// only (the `\` spelling specifically): see `leading_parent_dir_component_
/// is_rejected`'s doc comment for why - the `/`-only sibling test right
/// below covers the same, OS-independent property.
#[cfg(windows)]
#[test]
fn parent_dir_component_after_first_segment_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    let grandparent = parent.parent().expect("tempdir has a parent");
    let escape_marker = grandparent.join("evil");

    for name in ["a\\..\\..\\evil", "a/../../evil"] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?} for {name:?}");
        assert!(!escape_marker.exists(), "escaped for {name:?}");
        assert!(!parent.join("a").exists(), "created `a` for {name:?}");
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// The same security property, off Windows: only the `/` spelling applies.
#[cfg(not(windows))]
#[test]
fn parent_dir_component_after_first_segment_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    let grandparent = parent.parent().expect("tempdir has a parent");
    let escape_marker = grandparent.join("evil");

    let err = create_directory(parent, "a/../../evil").expect_err("must fail");
    assert!(matches!(err, OpError::Io(_)), "got {err:?}");
    assert!(!escape_marker.exists(), "escaped");
    assert!(!parent.join("a").exists(), "created `a`");

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// Security regression test (finding 1): `x\..\y` stays fully inside
/// `parent` after resolution, but must still be rejected up front - and must
/// not create `y` (or anything else) as a side effect of the rejection.
/// Windows-only (the `\` spelling specifically): see
/// `leading_parent_dir_component_is_rejected`'s doc comment for why - the
/// `/`-only sibling test right below covers the same, OS-independent
/// property.
#[cfg(windows)]
#[test]
fn parent_dir_component_that_stays_inside_parent_is_still_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    for name in ["x\\..\\y", "x/../y"] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?} for {name:?}");
        assert!(!parent.join("x").exists(), "created `x` for {name:?}");
        assert!(!parent.join("y").exists(), "created `y` for {name:?}");
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// The same security property, off Windows: only the `/` spelling applies.
#[cfg(not(windows))]
#[test]
fn parent_dir_component_that_stays_inside_parent_is_still_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let err = create_directory(parent, "x/../y").expect_err("must fail");
    assert!(matches!(err, OpError::Io(_)), "got {err:?}");
    assert!(!parent.join("x").exists(), "created `x`");
    assert!(!parent.join("y").exists(), "created `y`");

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// Security regression test: a rooted name (no drive letter) must be
/// rejected rather than being resolved against the current drive's root.
/// Windows-only (the `\` spelling specifically): off Windows `\` is an
/// ordinary character, not a separator (F23.12), so `"\\evil"` there is just
/// a harmless, literal (and, incidentally, *relative*) directory name, not a
/// rooted one at all - the `/`-only sibling test right below covers the
/// real, OS-independent property (an absolute name is rejected) on every OS.
#[cfg(windows)]
#[test]
fn rooted_name_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    for name in ["\\evil", "/evil"] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?} for {name:?}");
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// The same security property, off Windows: `/` is the only rooted spelling
/// there.
#[cfg(not(windows))]
#[test]
fn rooted_name_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let err = create_directory(parent, "/evil").expect_err("must fail");
    assert!(matches!(err, OpError::Io(_)), "got {err:?}");

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// Security regression test: a name carrying its own drive/prefix (with or
/// without a root, e.g. `C:\evil` vs the drive-relative `C:evil`) must be
/// rejected rather than silently creating a directory on that drive.
/// Windows-only: there is no drive-letter concept at all off Windows
/// (F23.12) - `Path::components()` never yields a `Component::Prefix` there,
/// so `"C:\\evil"`/`"C:evil"` are just two more ordinary (if unusual)
/// relative names, with nothing to reject.
#[cfg(windows)]
#[test]
fn drive_prefixed_name_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    let drive_marker = std::path::Path::new("C:\\evil");

    for name in ["C:\\evil", "C:evil"] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?} for {name:?}");
    }
    assert!(
        !drive_marker.exists(),
        "must not have created C:\\evil as a side effect of the test"
    );

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// Security regression test: a UNC path (`\\server\share\...`) must be
/// rejected too - its first component is a [`std::path::Component::Prefix`],
/// same as a drive letter. Windows-only: see `drive_prefixed_name_is_
/// rejected`'s doc comment - off Windows this is just an ordinary (if
/// unusual) relative name, since `\` is not a separator and there is no
/// `Prefix` component at all (F23.12).
#[cfg(windows)]
#[test]
fn unc_path_name_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let err = create_directory(parent, "\\\\server\\share\\x").expect_err("must fail");
    assert!(matches!(err, OpError::Io(_)), "got {err:?}");

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// F2.2/F2.4 boundary: leading/trailing whitespace around an otherwise-valid
/// name is trimmed (per the doc comment on `create_directory`), so `"
/// newdir "` succeeds and creates a directory named `newdir` - not `"
/// newdir "` with the spaces still attached, and not rejected outright.
#[test]
fn leading_and_trailing_whitespace_around_valid_name_is_trimmed_and_succeeds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    let created = create_directory(parent, "  newdir  ").expect("create_directory");

    assert_eq!(created, parent.join("newdir"));
    assert!(parent.join("newdir").is_dir());
    let names: Vec<_> = fs::read_dir(parent)
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("newdir")]);
}

/// F2.4-adjacent: a name that is just `.` (the current-directory component)
/// has no `Normal` component at all once whitespace is trimmed, so it must
/// be rejected the same way an empty name is - not silently resolve to
/// `parent` itself (which would be indistinguishable from "already exists"
/// on every call, and would never let the user create a directory literally
/// named `.`, which Windows doesn't support anyway).
#[test]
fn current_dir_name_is_rejected_without_creating_anything() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();

    for name in [".", "  .  "] {
        let err = create_directory(parent, name).expect_err("must fail");
        assert!(matches!(err, OpError::Io(_)), "got {err:?} for {name:?}");
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}

/// F2.6 edge case: a name whose single path component exceeds Windows'
/// per-component length limit (255 characters on NTFS, independent of the
/// registry-controlled long-path/MAX_PATH setting) must surface as a
/// well-formed `Io` error - not panic and not silently succeed - and must
/// not leave anything behind.
#[test]
fn overlong_name_component_is_reported_as_io_error_not_panic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path();
    let long_name = "a".repeat(300);

    let err = create_directory(parent, &long_name).expect_err("must fail");
    match err {
        OpError::Io(source) => assert!(!source.to_string().is_empty()),
        other => panic!("expected Io, got {other:?}"),
    }

    let names: Vec<_> = fs::read_dir(parent).expect("read_dir").collect();
    assert!(names.is_empty());
}
