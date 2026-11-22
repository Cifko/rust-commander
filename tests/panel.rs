//! Integration tests for `panel::PanelState` against real temp directories,
//! per docs/DESIGN.md T4 (F1.8, F1.10, F1.11, F1.16) and T5 (F1.12-F1.14).

use std::fs::File;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;

use commander::format::{format_status, PanelSummary};
use commander::fs::EntryKind;
use commander::panel::PanelState;

/// The root of whichever drive `path` lives on, e.g. `C:\` - or, off
/// Windows, the one filesystem root, `/` (F23.12, later pass T73).
/// `Path::ancestors` walks from `path` up to its root inclusive, so the last
/// ancestor is always the real root on every OS - the same approach
/// `PanelState::go_root`'s own `root_target` uses, and the one
/// `plan_up_and_plan_root_are_none_at_a_drive_root` below already used
/// directly (rather than this helper's old, Windows-only `take(2)` of the
/// first two path components, which only happened to work there because a
/// Windows root is always exactly `Prefix` + `RootDir`).
fn drive_root(path: &std::path::Path) -> PathBuf {
    path.ancestors().last().expect("a root").to_path_buf()
}

/// The first-level directory on `path`'s drive that `path` descends from,
/// e.g. `C:\Users` for `C:\Users\cifko\AppData\...`. Used by the `go_root`
/// tests below, which read this real, pre-existing ancestor directory (never
/// writing to it) alongside the tempdir tree (T33, F11.6).
fn first_level_dir(path: &std::path::Path) -> PathBuf {
    let root = drive_root(path);
    let mut rest = path
        .strip_prefix(&root)
        .expect("path must be under its own drive root")
        .components();
    let first = rest
        .next()
        .expect("a tempdir path has at least one component below the drive root");
    root.join(first)
}

#[test]
fn open_lists_the_directory_with_cursor_on_row_0() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");

    let panel = PanelState::open(root.to_path_buf()).expect("open");
    assert_eq!(panel.path, root);
    assert_eq!(panel.cursor, 0);
    assert!(panel.entries.iter().any(|e| e.name == "a.txt"));
}

/// F1.8: Up/Down-style movement clamps at the first/last row in both
/// directions, no wrap-around.
#[test]
fn move_cursor_clamps_at_both_ends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt"] {
        File::create(root.join(name)).expect("create file");
    }
    // Non-root, so entries are `..`, `a.txt`, `b.txt` -> 3 rows.
    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    assert_eq!(panel.entries.len(), 3);

    panel.move_cursor(-5);
    assert_eq!(panel.cursor, 0, "must clamp at the first row, no wrap");

    panel.move_cursor(100);
    assert_eq!(panel.cursor, 2, "must clamp at the last row, no wrap");

    panel.move_cursor(-1);
    assert_eq!(panel.cursor, 1);
    panel.move_cursor(1);
    assert_eq!(panel.cursor, 2);
}

/// F1.8: moving the cursor on a panel with no rows at all must not panic and
/// must leave the cursor at 0.
#[test]
fn move_cursor_on_empty_panel_is_a_safe_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    // Force a zero-row panel (not reachable through real_dir, which always
    // has at least `..` for a non-root path) to exercise the edge case.
    panel.entries.clear();
    panel.cursor = 0;

    panel.move_cursor(5);
    assert_eq!(panel.cursor, 0);
    panel.move_cursor(-5);
    assert_eq!(panel.cursor, 0);
}

/// F1.8: Home/End jump to the first/last row.
#[test]
fn cursor_home_and_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt", "c.txt"] {
        File::create(root.join(name)).expect("create file");
    }
    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    let last = panel.entries.len() - 1;

    panel.move_cursor(2);
    panel.cursor_end();
    assert_eq!(panel.cursor, last);

    panel.cursor_home();
    assert_eq!(panel.cursor, 0);
}

/// F1.10: Enter on a directory row opens it - cursor resets to row 0.
#[test]
fn enter_on_directory_opens_it_and_resets_cursor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");
    File::create(sub.join("inside.txt")).expect("create file");
    // A second directory entry so the initial cursor position (after Home)
    // is not already 0-and-`sub`, i.e. so entering `sub` really does move.
    std::fs::create_dir(root.join("zzz_other")).expect("create dir");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("sub");
    assert_ne!(panel.entries[panel.cursor].name, "..");

    panel.enter().expect("enter sub");
    assert_eq!(panel.path, sub);
    assert_eq!(panel.cursor, 0);
    assert!(panel.entries.iter().any(|e| e.name == "inside.txt"));
}

/// F1.10 / Q15: Enter on a file does nothing (no error, no state change).
#[test]
fn enter_on_file_is_a_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    let cursor_before = panel.cursor;

    panel.enter().expect("enter on file must not error");
    assert_eq!(panel.path, root);
    assert_eq!(panel.cursor, cursor_before);
}

/// F1.10: Enter on `..` goes to the parent, with the cursor landing on the
/// directory just left.
#[test]
fn enter_on_parent_row_goes_up_and_focuses_left_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");

    let mut panel = PanelState::open(sub.clone()).expect("open sub");
    assert_eq!(panel.entries[0].kind, EntryKind::Parent);
    assert_eq!(panel.cursor, 0);

    panel.enter().expect("enter on ..");
    assert_eq!(panel.path, root);
    assert_eq!(
        panel.entries[panel.cursor].name, "sub",
        "cursor should land on [sub], the directory just left"
    );
}

/// F1.10: `go_up` directly (e.g. Backspace) puts the cursor on the
/// directory just left, e.g. going up from `D:\x\sub` puts the cursor on
/// `[sub]` in `D:\x`.
#[test]
fn go_up_places_cursor_on_directory_just_left() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    // Other siblings so `sub`'s position isn't trivially index 0/only entry.
    std::fs::create_dir(root.join("aaa_before")).expect("create dir");
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");
    std::fs::create_dir(root.join("zzz_after")).expect("create dir");

    let mut panel = PanelState::open(sub.clone()).expect("open sub");
    panel.go_up().expect("go_up");

    assert_eq!(panel.path, root);
    assert_eq!(panel.entries[panel.cursor].name, "sub");
}

/// Root handling: `go_up` at a drive root is a no-op (no parent to go to).
#[test]
fn go_up_at_drive_root_is_a_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = drive_root(dir.path());

    let mut panel = PanelState::open(root.clone()).expect("open drive root");
    let cursor_before = panel.cursor;
    let entries_before = panel.entries.len();

    panel.go_up().expect("go_up at root must not error");
    assert_eq!(panel.path, root);
    assert_eq!(panel.cursor, cursor_before);
    assert_eq!(panel.entries.len(), entries_before);
}

/// `go_up` still lands the cursor on the directory just left when the
/// panel's path has different case than the on-disk name (Windows
/// filesystems are case-insensitive but case-preserving, so `root.join`
/// with the "wrong" case still resolves). Windows-only: this is a genuine
/// NTFS filesystem feature with no Unix equivalent - on ext4 and most other
/// Unix filesystems (case-sensitive by default, Q101), `root.join("SUB")`
/// simply does not exist when only `sub` does, so `PanelState::open` itself
/// would fail outright before `go_up` is ever reached. The part of this that
/// *is* cross-platform - landing on the directory just left by name,
/// regardless of case - is `focus_name_ignore_case`, already covered on
/// every OS by the exact-case `go_up` tests elsewhere in this file.
#[cfg(windows)]
#[test]
fn go_up_places_cursor_correctly_with_mismatched_case() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mismatched = root.join("SUB");
    let mut panel = PanelState::open(mismatched).expect("open SUB");
    panel.go_up().expect("go_up");

    assert_eq!(panel.path, root);
    assert_eq!(panel.entries[panel.cursor].name, "sub");
}

/// F1.10: if the directory just left has since been removed (so it no
/// longer appears at all, under any name, in the parent's freshly-read
/// listing), `go_up` still succeeds and simply leaves the cursor at row 0
/// (the position `change_dir` sets), instead of erroring or panicking while
/// looking for a row to focus. This exercises the "not found" branch of the
/// name lookup, which every other `go_up` test leaves untouched because the
/// child directory is still present after going up.
#[test]
fn go_up_falls_back_to_row_0_when_left_directory_is_gone_from_parent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");

    let mut panel = PanelState::open(sub.clone()).expect("open sub");

    // Remove `sub` itself before going up, so the parent's fresh listing no
    // longer contains it under any name.
    std::fs::remove_dir(&sub).expect("remove sub");

    panel.go_up().expect("go_up must still succeed");
    assert_eq!(panel.path, root);
    assert_eq!(panel.cursor, 0);
}

/// F11.6/T33: `go_root` from a subdirectory reaches the drive root, with the
/// cursor on row 0 and every mark cleared.
#[test]
fn go_root_from_subdirectory_lands_on_row_0_with_marks_cleared() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");
    File::create(sub.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(sub.clone()).expect("open sub");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    assert!(panel.is_marked(panel.cursor), "sanity: mark was set");

    panel.go_root().expect("go_root");

    assert_eq!(panel.path, drive_root(root));
    assert_eq!(panel.cursor, 0);
    assert!(
        (0..panel.entries.len()).all(|i| !panel.is_marked(i)),
        "no row should be marked after go_root"
    );
}

/// F11.6/T33: `go_root` from a directory that is a direct child of the
/// drive root (e.g. `C:\Users`) lands the cursor on that directory's own row
/// at the root, the same "directory just left" rule `go_up` uses. This reads
/// a real, pre-existing first-level directory of the host drive (never
/// writing to it) alongside the tempdir tree, per the task's allowance.
#[test]
fn go_root_from_first_level_directory_places_cursor_on_directory_just_left() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first_level = first_level_dir(dir.path());

    let mut panel = PanelState::open(first_level.clone()).expect("open first-level dir");
    panel.go_root().expect("go_root");

    assert_eq!(panel.path, drive_root(dir.path()));
    let expected_name = first_level
        .file_name()
        .expect("first-level dir has a name")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        panel.entries[panel.cursor].name, expected_name,
        "cursor should land on the directory just left"
    );
}

/// F11.2/F11.6: `go_root` at a drive root is a no-op (already at the root).
#[test]
fn go_root_at_drive_root_is_a_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = drive_root(dir.path());

    let mut panel = PanelState::open(root.clone()).expect("open drive root");
    assert!(
        panel.entries.len() > 1,
        "sanity: the drive root must have at least one real entry besides [..]"
    );
    panel.cursor = 1;
    panel.toggle_mark();
    assert!(panel.is_marked(1), "sanity: mark was set");
    let entries_before = panel.entries.len();

    panel.go_root().expect("go_root at root must not error");
    assert_eq!(panel.path, root);
    assert_eq!(
        panel.cursor, 1,
        "a true no-op must leave the cursor exactly where it was"
    );
    assert!(
        panel.is_marked(1),
        "a true no-op must not clear marks (unlike change_dir/go_up)"
    );
    assert_eq!(panel.entries.len(), entries_before);
}

/// `change_dir` navigates directly to an arbitrary path.
#[test]
fn change_dir_navigates_to_arbitrary_path() {
    let dir_a = tempfile::tempdir().expect("tempdir a");
    let dir_b = tempfile::tempdir().expect("tempdir b");
    File::create(dir_b.path().join("only_in_b.txt")).expect("create file");

    let mut panel = PanelState::open(dir_a.path().to_path_buf()).expect("open a");
    panel.change_dir(dir_b.path().to_path_buf()).expect("cd b");

    assert_eq!(panel.path, dir_b.path());
    assert!(panel.entries.iter().any(|e| e.name == "only_in_b.txt"));
    assert_eq!(panel.cursor, 0);
}

/// F1.16: refresh keeps the cursor on the same name if it still exists,
/// even though its row index changed.
#[test]
fn refresh_follows_cursor_by_name_across_index_shift() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("m.txt")).expect("create file");
    File::create(root.join("z.txt")).expect("create file");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("z.txt");
    assert_eq!(panel.entries[panel.cursor].name, "z.txt");

    // Add a file that sorts before "z.txt" but after "m.txt", shifting
    // z.txt's index up by one on refresh.
    File::create(root.join("n.txt")).expect("create file");
    panel.refresh().expect("refresh");

    assert_eq!(
        panel.entries[panel.cursor].name, "z.txt",
        "cursor should still be on z.txt by name, despite the index shift"
    );
}

/// F1.16: refresh falls back to the same index, clamped to the new list's
/// length, when the previously-focused name no longer exists.
#[test]
fn refresh_falls_back_to_clamped_index_when_name_is_gone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt", "c.txt"] {
        File::create(root.join(name)).expect("create file");
    }

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.cursor_end();
    let last_index = panel.cursor;
    assert_eq!(panel.entries[last_index].name, "c.txt");

    // Remove the cursor's item and everything after it, so the old index is
    // now out of range and must be clamped.
    std::fs::remove_file(root.join("c.txt")).expect("remove c.txt");
    panel.refresh().expect("refresh");

    assert_eq!(panel.cursor, panel.entries.len() - 1);
    assert_ne!(panel.entries[panel.cursor].name, "c.txt");
}

/// `focus_name` moves the cursor to the named row when present, and is a
/// no-op when it's not.
#[test]
fn focus_name_moves_cursor_or_is_noop_when_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("target.txt")).expect("create file");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.cursor_home();

    panel.focus_name("target.txt");
    assert_eq!(panel.entries[panel.cursor].name, "target.txt");

    let cursor_before = panel.cursor;
    panel.focus_name("does_not_exist.txt");
    assert_eq!(
        panel.cursor, cursor_before,
        "focus_name on an absent name must not move the cursor"
    );
}

/// F1.11: `change_dir` into a path that can't be read returns an error and
/// leaves the panel's path/entries/cursor exactly as they were.
#[test]
fn f1_11_change_dir_error_keeps_old_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    let path_before = panel.path.clone();
    let entries_before = panel.entries.clone();
    let cursor_before = panel.cursor;

    let missing = root.join("does_not_exist_at_all");
    let result = panel.change_dir(missing);

    assert!(result.is_err(), "expected an error for a missing path");
    assert_eq!(panel.path, path_before);
    assert_eq!(panel.entries, entries_before);
    assert_eq!(panel.cursor, cursor_before);
}

/// F1.11: `enter` on a directory that has since become unreadable (deleted
/// out from under the panel) reports the error and leaves the panel on its
/// previous directory.
#[test]
fn f1_11_enter_error_keeps_old_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("sub");
    let path_before = panel.path.clone();
    let cursor_before = panel.cursor;

    // Remove the directory the cursor points at before entering it.
    std::fs::remove_dir(&sub).expect("remove sub");
    let result = panel.enter();

    assert!(
        result.is_err(),
        "expected an error entering a gone directory"
    );
    assert_eq!(panel.path, path_before);
    assert_eq!(panel.cursor, cursor_before);
}

/// F1.11: `refresh` on a directory that's since been removed returns an
/// error and leaves the panel's old listing untouched.
#[test]
fn f1_11_refresh_error_keeps_old_state() {
    let outer = tempfile::tempdir().expect("tempdir");
    let sub = outer.path().join("sub");
    std::fs::create_dir(&sub).expect("create sub");
    File::create(sub.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(sub.clone()).expect("open sub");
    let entries_before = panel.entries.clone();
    let cursor_before = panel.cursor;

    std::fs::remove_dir_all(&sub).expect("remove sub");
    let result = panel.refresh();

    assert!(
        result.is_err(),
        "expected an error refreshing a gone directory"
    );
    assert_eq!(panel.path, sub);
    assert_eq!(panel.entries, entries_before);
    assert_eq!(panel.cursor, cursor_before);
}

/// A genuine Windows access-denied fixture for F1.11: denies "list folder /
/// read data" on `path` for the current user account via `icacls`, and
/// restores access when dropped (including on panic), so a failing
/// assertion never leaves a locked-down directory behind for `TempDir` to
/// fail to clean up.
///
/// This was verified by hand in this environment (a local, non-elevated
/// standard account under `BUILTIN\Administrators`): an explicit `(DENY)`
/// ACE for the account takes priority over the inherited Allow ACE, so
/// `std::fs::read_dir` genuinely fails with "Access is denied" / permission
/// denied, not just a "path does not exist" style error. If this ever runs
/// as `NT AUTHORITY\SYSTEM` or another account that bypasses ACL checks
/// (e.g. via `SeBackupPrivilege`), the deny will silently not take effect;
/// `new()` only asserts that `icacls` itself ran successfully, not that the
/// resulting directory is actually unreadable, since there's no portable way
/// to distinguish "denied" from "some other error" from Rust alone. The
/// tests below therefore also assert `.is_err()` on the operation itself,
/// which would fail loudly (not silently pass) if the deny had no effect.
#[cfg(windows)]
struct DenyReadGuard {
    path: PathBuf,
    username: String,
}

#[cfg(windows)]
impl DenyReadGuard {
    fn new(path: &Path) -> Self {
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
        // Best-effort: never panic in a Drop impl (this can run during an
        // unwind), but still try hard to restore access so the temp
        // directory behind `self.path` can be cleaned up.
        let _ = Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.username)
            .status();
    }
}

/// F1.11: `change_dir` into a directory that is genuinely access-denied (a
/// real `icacls` deny ACE, not just a missing path) returns an error and
/// leaves the panel's previous path/entries/cursor untouched.
#[cfg(windows)]
#[test]
fn f1_11_change_dir_into_real_access_denied_directory_keeps_old_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");
    let denied = root.join("denied");
    std::fs::create_dir(&denied).expect("create denied dir");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    let path_before = panel.path.clone();
    let entries_before = panel.entries.clone();
    let cursor_before = panel.cursor;

    // Guard is declared after `dir`, so it drops (restoring access) before
    // `dir` drops (recursively deleting the tree), even on panic.
    let _guard = DenyReadGuard::new(&denied);

    let result = panel.change_dir(denied.clone());

    assert!(
        result.is_err(),
        "expected an error entering a real access-denied directory"
    );
    assert_eq!(panel.path, path_before);
    assert_eq!(panel.entries, entries_before);
    assert_eq!(panel.cursor, cursor_before);
}

/// F1.11: `go_up` out of a directory whose *parent* has genuinely become
/// access-denied since the panel opened returns an error and leaves the
/// panel's path/entries/cursor untouched.
#[cfg(windows)]
#[test]
fn f1_11_go_up_when_parent_is_real_access_denied_keeps_old_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");
    File::create(sub.join("inside.txt")).expect("create file");

    let mut panel = PanelState::open(sub.clone()).expect("open sub");
    let path_before = panel.path.clone();
    let entries_before = panel.entries.clone();
    let cursor_before = panel.cursor;

    // Deny read/list access on the *parent* (root), then try to go up from
    // `sub` into it. Declared after `dir` so it drops (restoring access)
    // before `dir`'s own cleanup, even on panic.
    let _guard = DenyReadGuard::new(&root);

    let result = panel.go_up();

    assert!(
        result.is_err(),
        "expected an error going up into a real access-denied parent"
    );
    assert_eq!(panel.path, path_before);
    assert_eq!(panel.entries, entries_before);
    assert_eq!(panel.cursor, cursor_before);
}

// ---- T5: marking (F1.12-F1.14) ----

/// F1.12: `toggle_mark` marks the cursor row (a file) and does not move the
/// cursor. Toggling again unmarks it.
#[test]
fn toggle_mark_marks_file_without_moving_cursor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    let cursor_before = panel.cursor;

    panel.toggle_mark();
    assert_eq!(
        panel.cursor, cursor_before,
        "toggle_mark must not move cursor"
    );
    assert!(panel.is_marked(panel.cursor));

    panel.toggle_mark();
    assert_eq!(panel.cursor, cursor_before);
    assert!(!panel.is_marked(panel.cursor));
}

/// F1.12: `toggle_mark` also works on a directory row, and does not move the
/// cursor.
#[test]
fn toggle_mark_marks_directory_without_moving_cursor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("sub");
    let cursor_before = panel.cursor;

    panel.toggle_mark();
    assert_eq!(panel.cursor, cursor_before);
    assert!(panel.is_marked(panel.cursor));
}

/// F1.12: `..` can never be marked; toggling on it is a no-op.
#[test]
fn toggle_mark_on_parent_row_is_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");

    let mut panel = PanelState::open(sub).expect("open sub");
    assert_eq!(panel.entries[panel.cursor].kind, EntryKind::Parent);

    panel.toggle_mark();
    assert!(!panel.is_marked(panel.cursor));
    assert!(
        panel.targets().is_empty(),
        "no marks and cursor on `..` -> no target"
    );
}

/// F1.12/Q3: `toggle_mark_at` marks an arbitrary row (used by Ctrl+click)
/// without moving the cursor, and still refuses to mark `..`.
#[test]
fn toggle_mark_at_marks_given_row_without_moving_cursor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create a.txt");
    File::create(root.join("b.txt")).expect("create b.txt");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    let cursor_before = panel.cursor;
    let b_idx = panel
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    assert_ne!(
        b_idx, cursor_before,
        "test needs a row other than the cursor"
    );

    panel.toggle_mark_at(b_idx);
    assert_eq!(
        panel.cursor, cursor_before,
        "toggle_mark_at must not move cursor"
    );
    assert!(panel.is_marked(b_idx));
    assert!(!panel.is_marked(cursor_before));

    panel.toggle_mark_at(b_idx);
    assert!(!panel.is_marked(b_idx));
}

/// F1.12: `..` can never be marked via `toggle_mark_at` either.
#[test]
fn toggle_mark_at_parent_row_is_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");

    let mut panel = PanelState::open(sub).expect("open sub");
    let parent_idx = panel
        .entries
        .iter()
        .position(|e| e.kind == EntryKind::Parent)
        .expect("`..` row present");

    panel.toggle_mark_at(parent_idx);
    assert!(!panel.is_marked(parent_idx));
}

/// An out-of-range index is a no-op, not a panic.
#[test]
fn toggle_mark_at_out_of_range_is_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create a.txt");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.toggle_mark_at(9999);
    let summary = panel.summary();
    assert_eq!(summary.marked_files, 0);
    assert_eq!(summary.marked_dirs, 0);
}

/// `is_marked` reflects only the marked row, not others.
#[test]
fn is_marked_reflects_only_the_marked_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt"] {
        File::create(root.join(name)).expect("create file");
    }

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    let a_idx = panel.cursor;
    panel.toggle_mark();

    panel.focus_name("b.txt");
    let b_idx = panel.cursor;

    assert!(panel.is_marked(a_idx));
    assert!(!panel.is_marked(b_idx));
}

/// F1.13: with no marks, the target is the cursor item.
#[test]
fn targets_with_no_marks_is_cursor_item() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");

    assert_eq!(panel.targets(), vec![root.join("a.txt")]);
}

/// F1.13: with no marks, the target is the cursor item, even when that item
/// is a directory.
#[test]
fn targets_with_no_marks_is_cursor_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("sub");

    assert_eq!(panel.targets(), vec![root.join("sub")]);
}

/// F1.13: with marks, targets are all marked items (full paths), regardless
/// of where the cursor currently sits.
#[test]
fn targets_with_marks_is_all_marked_items() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt", "c.txt"] {
        File::create(root.join(name)).expect("create file");
    }

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    panel.focus_name("c.txt");
    panel.toggle_mark();
    // Cursor now on c.txt, but b.txt is unmarked and shouldn't be a target.
    panel.focus_name("b.txt");

    let mut targets = panel.targets();
    targets.sort();
    let mut expected = vec![root.join("a.txt"), root.join("c.txt")];
    expected.sort();
    assert_eq!(targets, expected);
}

/// F1.13: an empty panel (no rows at all) has no target.
#[test]
fn targets_on_empty_panel_is_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries.clear();
    panel.cursor = 0;

    assert!(panel.targets().is_empty());
}

/// F1.13: no marks and the cursor on `..` -> no target.
#[test]
fn targets_with_no_marks_and_cursor_on_parent_is_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");

    let panel = PanelState::open(sub).expect("open sub");
    assert_eq!(panel.cursor, 0);
    assert_eq!(panel.entries[0].kind, EntryKind::Parent);
    assert!(panel.targets().is_empty());
}

/// F1.14: `summary()` produces the exact counts behind DESIGN.md's first
/// F1.14 example (two files, none marked, two dirs) - cross-checked against
/// `format_status`, which is already tested against that string in
/// `tests`/`src/format.rs`.
#[test]
fn summary_matches_f1_14_example_no_marks_with_dirs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::write(root.join("a.txt"), vec![0u8; 2_334]).expect("write a.txt");
    std::fs::write(root.join("b.txt"), vec![0u8; 1_971]).expect("write b.txt");
    std::fs::create_dir(root.join("dir1")).expect("create dir1");
    std::fs::create_dir(root.join("dir2")).expect("create dir2");

    let panel = PanelState::open(root.to_path_buf()).expect("open");
    let summary = panel.summary();

    assert_eq!(
        summary,
        PanelSummary {
            marked_bytes: 0,
            total_bytes: 4_305,
            marked_files: 0,
            total_files: 2,
            marked_dirs: 0,
            total_dirs: 2,
        }
    );
    assert_eq!(
        format_status(&summary),
        "0 k / 4 k in 0 / 2 file(s), 0 / 2 dir(s)"
    );
}

/// F1.14: `summary()` produces the exact counts behind DESIGN.md's second
/// F1.14 example (three files, one marked, no dirs -> dir(s) part omitted).
#[test]
fn summary_matches_f1_14_example_marked_file_no_dirs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::write(root.join("a.txt"), vec![0u8; 141_117]).expect("write a.txt");
    std::fs::write(root.join("b.txt"), vec![0u8; 140_568]).expect("write b.txt");
    std::fs::write(root.join("c.txt"), vec![0u8; 93_413]).expect("write c.txt");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("b.txt");
    panel.toggle_mark();

    let summary = panel.summary();
    assert_eq!(
        summary,
        PanelSummary {
            marked_bytes: 140_568,
            total_bytes: 375_098,
            marked_files: 1,
            total_files: 3,
            marked_dirs: 0,
            total_dirs: 0,
        }
    );
    assert_eq!(format_status(&summary), "137 k / 366 k in 1 / 3 file(s)");
}

/// F1.14: a marked directory contributes 0 bytes to the marked total, but
/// still counts toward `marked_dirs` (Q9).
#[test]
fn summary_marked_directory_adds_zero_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::write(root.join("a.txt"), vec![0u8; 500]).expect("write a.txt");
    let sub = root.join("bigdir");
    std::fs::create_dir(&sub).expect("create bigdir");
    // Give the marked directory actual content, to make sure summary() does
    // *not* recurse into it (Q9: directories always show <DIR>, no
    // recursive size calc).
    std::fs::write(sub.join("inside.bin"), vec![0u8; 999_999]).expect("write inside.bin");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("bigdir");
    panel.toggle_mark();

    let summary = panel.summary();
    assert_eq!(summary.marked_bytes, 0);
    assert_eq!(summary.marked_dirs, 1);
    assert_eq!(summary.total_dirs, 1);
    assert_eq!(summary.total_files, 1);
    assert_eq!(summary.total_bytes, 500);
}

/// F1.14: `summary()` correctly accumulates a mix of marked files and marked
/// directories together in the same directory (not just one kind at a time
/// as in the other summary tests).
#[test]
fn summary_with_marked_files_and_marked_dirs_together() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::write(root.join("a.txt"), vec![0u8; 100]).expect("write a.txt");
    std::fs::write(root.join("b.txt"), vec![0u8; 250]).expect("write b.txt");
    std::fs::create_dir(root.join("dir1")).expect("create dir1");
    std::fs::create_dir(root.join("dir2")).expect("create dir2");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    panel.focus_name("dir1");
    panel.toggle_mark();

    let summary = panel.summary();
    assert_eq!(
        summary,
        PanelSummary {
            marked_bytes: 100,
            total_bytes: 350,
            marked_files: 1,
            total_files: 2,
            marked_dirs: 1,
            total_dirs: 2,
        },
        "marked file and marked dir together must each contribute to their \
         own counts, and the marked dir must add 0 bytes"
    );
}

/// F1.13: when marks exist, they win regardless of where the cursor sits -
/// including when the cursor is on a different, unmarked item (here, a
/// directory, while the marks are on files).
#[test]
fn targets_with_marks_ignores_cursor_on_unrelated_unmarked_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create a.txt");
    File::create(root.join("b.txt")).expect("create b.txt");
    std::fs::create_dir(root.join("unrelated_dir")).expect("create unrelated_dir");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    // Move the cursor to a wholly unmarked, unrelated directory row.
    panel.focus_name("unrelated_dir");
    assert!(!panel.is_marked(panel.cursor));

    assert_eq!(
        panel.targets(),
        vec![root.join("a.txt")],
        "targets must be the marked item, not the unmarked row the cursor is on"
    );
}

/// F43/T216 regression: `targets()`'s output - full paths, in shown order,
/// files and directories alike - must be unchanged by factoring its walk
/// into the `marked_entries()` helper `marked_files()` now also uses.
/// Marking in an order different from the shown (Name ascending) order
/// confirms the walk still follows `entries`, not the marks' own
/// (non-existent) order.
#[test]
fn targets_order_is_unchanged_by_the_marked_entries_refactor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create a.txt");
    File::create(root.join("c.txt")).expect("create c.txt");
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("c.txt");
    panel.toggle_mark();
    panel.focus_name("sub");
    panel.toggle_mark();
    panel.focus_name("a.txt");
    panel.toggle_mark();

    assert_eq!(
        panel.targets(),
        vec![root.join("sub"), root.join("a.txt"), root.join("c.txt")],
        "targets() must walk entries top to bottom (shown order), not marking order"
    );
}

/// F43 (Q244): `marked_files()` returns only the marked *files*, in the
/// panel's shown order at Name ascending - mirrors F43.5's own worked
/// example (marking `d.txt`, `b.txt`, `a.txt` in that order).
#[test]
fn marked_files_shown_order_at_name_ascending() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        File::create(root.join(name)).expect("create file");
    }
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("d.txt");
    panel.toggle_mark();
    panel.focus_name("b.txt");
    panel.toggle_mark();
    panel.focus_name("a.txt");
    panel.toggle_mark();

    assert_eq!(
        panel.marked_files(),
        vec![root.join("a.txt"), root.join("b.txt"), root.join("d.txt")],
        "marked_files() must follow shown order, not marking order"
    );
}

/// F43.1/F28.6: the same marks, after a sort reversal (Name descending),
/// pick the reverse order - the shown order, not the marks, drives
/// `marked_files()`.
#[test]
fn marked_files_shown_order_at_name_descending() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        File::create(root.join(name)).expect("create file");
    }
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("d.txt");
    panel.toggle_mark();
    panel.focus_name("b.txt");
    panel.toggle_mark();
    panel.focus_name("a.txt");
    panel.toggle_mark();
    panel.set_sort_order(t97_order(SortColumn::Name, SortDirection::Descending));

    assert_eq!(
        panel.marked_files(),
        vec![root.join("d.txt"), root.join("b.txt"), root.join("a.txt")],
        "the same marks after a sort reversal must pick the reverse order"
    );
}

/// F43.1/Q243: a marked directory is skipped by `marked_files()` - compare
/// only ever works on files - leaving just the marked file(s).
#[test]
fn marked_files_skips_a_marked_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create a.txt");
    File::create(root.join("c.txt")).expect("create c.txt");
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("sub");
    panel.toggle_mark();
    panel.focus_name("c.txt");
    panel.toggle_mark();

    assert_eq!(
        panel.marked_files(),
        vec![root.join("c.txt")],
        "a marked directory must be skipped, leaving only the marked file"
    );
}

/// "Marks cleared on directory change": `change_dir` clears marks.
#[test]
fn marks_cleared_on_change_dir() {
    let dir_a = tempfile::tempdir().expect("tempdir a");
    let dir_b = tempfile::tempdir().expect("tempdir b");
    File::create(dir_a.path().join("a.txt")).expect("create file");

    let mut panel = PanelState::open(dir_a.path().to_path_buf()).expect("open a");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    assert!(panel.is_marked(panel.cursor));

    panel.change_dir(dir_b.path().to_path_buf()).expect("cd b");

    // Directly assert there are no marked rows left, by checking every row.
    for idx in 0..panel.entries.len() {
        assert!(!panel.is_marked(idx));
    }
}

/// "Marks cleared on directory change": `enter` on a subdirectory clears
/// marks made in the directory just left.
#[test]
fn marks_cleared_on_enter_into_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("a.txt")).expect("create file");
    std::fs::create_dir(root.join("sub")).expect("create sub");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    assert!(panel.is_marked(panel.cursor));

    panel.focus_name("sub");
    panel.enter().expect("enter sub");

    for idx in 0..panel.entries.len() {
        assert!(!panel.is_marked(idx));
    }
}

/// "Marks cleared on directory change": `go_up` clears marks made in the
/// directory just left.
#[test]
fn marks_cleared_on_go_up() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).expect("create sub");
    File::create(sub.join("a.txt")).expect("create file");

    let mut panel = PanelState::open(sub).expect("open sub");
    panel.focus_name("a.txt");
    panel.toggle_mark();
    assert!(panel.is_marked(panel.cursor));

    panel.go_up().expect("go_up");

    for idx in 0..panel.entries.len() {
        assert!(!panel.is_marked(idx));
    }
}

/// "Marks pruned (not cleared) on refresh": a mark on a name that still
/// exists survives a refresh of the same directory, while a mark on a name
/// that vanished is dropped.
#[test]
fn marks_pruned_not_cleared_on_refresh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    File::create(root.join("keep.txt")).expect("create keep.txt");
    File::create(root.join("gone.txt")).expect("create gone.txt");

    let mut panel = PanelState::open(root.to_path_buf()).expect("open");
    panel.focus_name("keep.txt");
    panel.toggle_mark();
    panel.focus_name("gone.txt");
    panel.toggle_mark();
    assert!(panel.is_marked(panel.cursor));

    // Remove the externally-deleted file, then refresh the *same* directory.
    std::fs::remove_file(root.join("gone.txt")).expect("remove gone.txt");
    panel.refresh().expect("refresh");

    assert!(
        !panel.entries.iter().any(|e| e.name == "gone.txt"),
        "gone.txt should no longer be listed"
    );
    panel.focus_name("keep.txt");
    assert!(
        panel.is_marked(panel.cursor),
        "mark on keep.txt must survive refresh of the same directory"
    );

    // The dropped mark must not silently reappear via targets(): only
    // keep.txt should be a target now.
    assert_eq!(panel.targets(), vec![root.join("keep.txt")]);
}

// ---- T24: F7 sweep primitives (`set_mark_at`, `mark_and_move`) ----

/// Builds DESIGN.md F7.5's exact example fixture: rows `0:[..] 1:a 2:b 3:c
/// 4:d`, no marks. Used by every F7.5-example test below.
fn f7_example_panel() -> (tempfile::TempDir, PanelState) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["a", "b", "c", "d"] {
        File::create(root.join(name)).expect("create file");
    }
    let panel = PanelState::open(root.to_path_buf()).expect("open");
    assert_eq!(
        panel
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec!["..", "a", "b", "c", "d"],
        "sanity: fixture must match F7.5's row layout exactly"
    );
    (dir, panel)
}

/// `set_mark_at` **sets** (never toggles) a row's mark: setting the same
/// value twice in a row leaves it unchanged either way (F7's "Row r gets s.
/// ... It is never toggled").
#[test]
fn set_mark_at_sets_rather_than_toggles() {
    let (_dir, mut panel) = f7_example_panel();

    panel.set_mark_at(1, true);
    assert!(panel.is_marked(1));
    panel.set_mark_at(1, true);
    assert!(
        panel.is_marked(1),
        "setting true a second time must stay marked, not toggle off"
    );

    panel.set_mark_at(1, false);
    assert!(!panel.is_marked(1));
    panel.set_mark_at(1, false);
    assert!(
        !panel.is_marked(1),
        "setting false a second time must stay unmarked, not toggle on"
    );
}

/// `set_mark_at` on the `..` row is always a no-op (F7: "The `[..]` row is
/// always skipped: it never gets marked").
#[test]
fn set_mark_at_on_parent_row_is_noop() {
    let (_dir, mut panel) = f7_example_panel();
    panel.set_mark_at(0, true);
    assert!(!panel.is_marked(0));
}

/// `set_mark_at` on an out-of-range index is a no-op, not a panic.
#[test]
fn set_mark_at_out_of_range_is_noop() {
    let (_dir, mut panel) = f7_example_panel();
    panel.set_mark_at(9999, true);
}

/// F7.5, example 1: cursor 1, Shift+Down, Shift+Down in one sweep (`s =
/// true`, decided once outside `PanelState` and passed in unchanged for
/// every call in the sweep): `a`, `b` end up marked and the cursor is at 3.
#[test]
fn f7_5_example_1_two_shift_downs_mark_a_and_b() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 1;

    panel.mark_and_move(1, true);
    panel.mark_and_move(1, true);

    assert!(panel.is_marked(1), "a");
    assert!(panel.is_marked(2), "b");
    assert!(!panel.is_marked(3), "c must not be marked yet");
    assert!(!panel.is_marked(4), "d must not be marked yet");
    assert_eq!(panel.cursor, 3);
}

/// F7.5, example 2 (continues from example 1): releasing Shift and pressing
/// Shift+Up starts a *new* sweep on the now-unmarked cursor row (`c`), so
/// this new sweep's `s = true` too (a fresh sweep, computed the same way
/// example 1's was - `PanelState` itself has no sweep memory, so this is
/// just another `mark_and_move(_, true)` call). Result: `a`, `b`, `c`
/// marked, cursor at 2.
#[test]
fn f7_5_example_2_new_sweep_after_release_also_marks_c() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 1;
    panel.mark_and_move(1, true);
    panel.mark_and_move(1, true);
    assert_eq!(panel.cursor, 3);
    assert!(
        !panel.is_marked(3),
        "sanity: c starts this new sweep unmarked"
    );

    panel.mark_and_move(-1, true);

    assert!(panel.is_marked(1), "a");
    assert!(panel.is_marked(2), "b");
    assert!(panel.is_marked(3), "c");
    assert_eq!(panel.cursor, 2);
}

/// F7.5, example 3: cursor 1 with `a` and `c` already marked and `b`
/// unmarked; Shift+Down x3 in one sweep. `s = false` (decided outside
/// `PanelState` from `a` being marked at the start), so `a`, `b`, `c` all
/// end unmarked and the cursor is at 4.
#[test]
fn f7_5_example_3_three_shift_downs_unmark_when_the_start_row_was_marked() {
    let (_dir, mut panel) = f7_example_panel();
    panel.set_mark_at(1, true); // a
    panel.set_mark_at(3, true); // c
    panel.cursor = 1;

    panel.mark_and_move(1, false);
    panel.mark_and_move(1, false);
    panel.mark_and_move(1, false);

    assert!(!panel.is_marked(1), "a");
    assert!(!panel.is_marked(2), "b");
    assert!(!panel.is_marked(3), "c");
    assert_eq!(panel.cursor, 4);
}

/// F7.5, example 4: cursor 0 (on `..`), Shift+PageDown with `page = 2`. `s =
/// true` (the start row is `..`), `t = 2`. `a` is marked (`..` is skipped)
/// and the cursor is at 2; `b` (the destination) is not marked.
#[test]
fn f7_5_example_4_page_down_from_parent_row_skips_it_and_marks_a() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 0;

    panel.mark_and_move(2, true);

    assert!(!panel.is_marked(0), "`..` can never be marked");
    assert!(panel.is_marked(1), "a");
    assert!(!panel.is_marked(2), "b is the destination, excluded");
    assert_eq!(panel.cursor, 2);
}

/// F7.5, example 5: cursor 4, Shift+PageUp with `page = 2`. `s = true`, `t =
/// 2`. `c` and `d` are marked and the cursor is at 2.
#[test]
fn f7_5_example_5_page_up_marks_c_and_d() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 4;

    panel.mark_and_move(-2, true);

    assert!(!panel.is_marked(2), "b is the destination, excluded");
    assert!(panel.is_marked(3), "c");
    assert!(panel.is_marked(4), "d");
    assert_eq!(panel.cursor, 2);
}

/// F7.5, example 6: cursor 4 (the last row), Shift+Down twice in one sweep.
/// `d` is marked and stays marked (it does not flip back), and the cursor
/// stays at 4 both times (`t == c`, so `move_cursor`'s clamp would leave it
/// unchanged too).
#[test]
fn f7_5_example_6_shift_down_at_the_last_row_marks_d_and_the_cursor_stays() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 4;

    panel.mark_and_move(1, true);
    assert!(panel.is_marked(4));
    assert_eq!(panel.cursor, 4);

    panel.mark_and_move(1, true);
    assert!(
        panel.is_marked(4),
        "d must stay marked, not flip back, on the second Shift+Down"
    );
    assert_eq!(panel.cursor, 4);
}

/// Q24's resolution, direction-reversal case (not itself one of F7.5's
/// worked examples, since none of them reverse direction mid-sweep while
/// Shift stays held - `AppState`'s own tests cover the full sweep-state
/// story; this is the `PanelState`-level half of it): once `mark_and_move`
/// has set a row to `marked` for a sweep, reversing direction and passing
/// back over that same row with the *same* `marked` value (exactly what
/// `AppState::apply_select` always passes mid-sweep, since it never
/// re-derives `s`) must not flip it back - `set_mark_at` sets, it never
/// toggles.
#[test]
fn mark_and_move_reversal_does_not_unmark_rows_already_set_by_the_sweep() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 1;

    panel.mark_and_move(1, true); // marks a (row 1), cursor -> 2
    panel.mark_and_move(1, true); // marks b (row 2), cursor -> 3
    assert!(panel.is_marked(1) && panel.is_marked(2));

    // Reverse direction, still the same sweep value `s = true`.
    panel.mark_and_move(-1, true); // marks c (row 3), cursor -> 2
    panel.mark_and_move(-1, true); // re-marks b (row 2), cursor -> 1
    panel.mark_and_move(-1, true); // re-marks a (row 1), cursor -> 0

    assert!(
        panel.is_marked(1),
        "a must still be marked after the reversal passes back over it"
    );
    assert!(
        panel.is_marked(2),
        "b must still be marked after the reversal passes back over it"
    );
    assert!(
        panel.is_marked(3),
        "c gets marked by the reversal's own start-row rule (F7.2)"
    );
    assert_eq!(panel.cursor, 0);
}

/// F7.6: marks made via `mark_and_move` are the same marks `targets()`
/// (F1.13) and `summary()` (F1.14) already read - no special-casing needed,
/// since `mark_and_move` goes through `set_mark_at`, which uses the same
/// underlying mark set as `toggle_mark`/`toggle_mark_at`.
#[test]
fn mark_and_move_marks_are_reflected_in_targets_and_summary() {
    let (_dir, mut panel) = f7_example_panel();
    panel.cursor = 1;
    panel.mark_and_move(1, true); // marks a, cursor -> 2
    panel.mark_and_move(1, true); // marks b, cursor -> 3

    let mut targets = panel.targets();
    targets.sort();
    let mut expected = vec![panel.path.join("a"), panel.path.join("b")];
    expected.sort();
    assert_eq!(targets, expected);

    let summary = panel.summary();
    assert_eq!(summary.marked_files, 2);
    assert_eq!(summary.marked_dirs, 0);
}

/// `mark_and_move` on a panel with no rows at all must not panic and must
/// leave the cursor at 0 (mirrors `move_cursor_on_empty_panel_is_a_safe_noop`
/// above).
#[test]
fn mark_and_move_on_empty_panel_is_a_safe_noop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries.clear();
    panel.cursor = 0;

    panel.mark_and_move(1, true);
    assert_eq!(panel.cursor, 0);
    panel.mark_and_move(-1, true);
    assert_eq!(panel.cursor, 0);
}

// ---- F23.9 (T67): navigation plans, the floor and `apply_listing` ----------

/// The row index of `name` in `panel`, for cursor placement in the tests below.
fn row_of(panel: &PanelState, name: &str) -> usize {
    panel
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} is not listed"))
}

#[test]
fn plan_enter_on_a_directory_row_goes_into_it_on_top() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.cursor = row_of(&panel, "sub");

    let plan = panel.plan_enter();
    assert_eq!(
        plan,
        Some((dir.path().join("sub"), commander::panel::Landing::Top))
    );
}

#[test]
fn plan_enter_on_a_file_row_is_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    File::create(dir.path().join("a.txt")).expect("create file");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.cursor = row_of(&panel, "a.txt");

    assert_eq!(panel.plan_enter(), None);
}

#[test]
fn plan_enter_on_the_parent_row_goes_up_landing_on_the_folder_left() {
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).expect("mkdir");
    let panel = PanelState::open(sub.clone()).expect("open");
    assert_eq!(panel.entries[0].name, "..");

    assert_eq!(
        panel.plan_enter(),
        Some((dir.path().to_path_buf(), Landing::Focus("sub".to_string())))
    );
}

#[test]
fn plan_up_and_plan_root_are_none_at_a_drive_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().ancestors().last().expect("a root").to_path_buf();
    let panel = PanelState::open(root.clone()).expect("open the drive root");

    assert_eq!(panel.plan_up(), None);
    assert_eq!(panel.plan_root(), None);
}

#[test]
fn plan_root_goes_to_the_drive_root_on_top_unless_it_is_the_direct_parent() {
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    let root = drive_root(dir.path());
    let deep = dir.path().join("one").join("two");
    std::fs::create_dir_all(&deep).expect("mkdir -p");

    let panel = PanelState::open(deep).expect("open");
    assert_eq!(panel.plan_root(), Some((root.clone(), Landing::Top)));

    // A direct child of the drive root (e.g. `C:\Users`) lands focused on the
    // directory just left, the same rule `go_up`/`go_root` use. This reads a
    // real, pre-existing first-level directory of the host drive (never
    // writing to it), per `first_level_dir`'s doc comment above.
    let first_level = first_level_dir(dir.path());
    let panel = PanelState::open(first_level.clone()).expect("open first-level dir");
    let name = first_level
        .file_name()
        .expect("first-level dir has a name")
        .to_string_lossy()
        .into_owned();
    assert_eq!(panel.plan_root(), Some((root, Landing::Focus(name))));
}

#[test]
fn a_floor_stops_plan_up_and_is_where_plan_root_goes() {
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    let share = dir.path().join("share");
    let docs = share.join("docs");
    std::fs::create_dir_all(&docs).expect("mkdir -p");

    let mut panel = PanelState::open(share.clone()).expect("open the share root");
    panel.floor = Some(share.clone());
    // At the floor there is no parent to go to (F23.4).
    assert_eq!(panel.plan_up(), None);
    assert_eq!(panel.plan_root(), None);

    let mut panel = PanelState::open(docs.clone()).expect("open docs");
    panel.floor = Some(share.clone());
    assert_eq!(
        panel.plan_up(),
        Some((share.clone(), Landing::Focus("docs".to_string())))
    );
    assert_eq!(
        panel.plan_root(),
        Some((share.clone(), Landing::Focus("docs".to_string())))
    );

    let deeper = docs.join("2026");
    std::fs::create_dir(&deeper).expect("mkdir");
    let mut panel = PanelState::open(deeper).expect("open");
    panel.floor = Some(share.clone());
    assert_eq!(panel.plan_root(), Some((share, Landing::Top)));
}

#[test]
fn apply_listing_top_puts_the_cursor_on_row_0_and_clears_marks() {
    use commander::fs::read_dir;
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    File::create(dir.path().join("a.txt")).expect("create file");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.toggle_mark_at(row_of(&panel, "a.txt"));
    panel.cursor = row_of(&panel, "a.txt");

    let entries = read_dir(dir.path()).expect("read");
    panel.apply_listing(dir.path().to_path_buf(), entries, Landing::Top);
    assert_eq!(panel.cursor, 0);
    assert_eq!(panel.summary().marked_files, 0);
}

#[test]
fn apply_listing_focus_puts_the_cursor_on_the_named_row_and_clears_marks() {
    use commander::fs::read_dir;
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    File::create(dir.path().join("a.txt")).expect("create file");
    File::create(dir.path().join("B.txt")).expect("create file");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.toggle_mark_at(row_of(&panel, "a.txt"));

    let entries = read_dir(dir.path()).expect("read");
    panel.apply_listing(
        dir.path().to_path_buf(),
        entries,
        Landing::Focus("b.txt".to_string()),
    );
    assert_eq!(panel.entries[panel.cursor].name, "B.txt");
    assert_eq!(panel.summary().marked_files, 0);
}

#[test]
fn apply_listing_keep_follows_the_cursor_name_and_drops_only_vanished_marks() {
    use commander::fs::read_dir;
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["a.txt", "b.txt", "c.txt"] {
        File::create(dir.path().join(name)).expect("create file");
    }
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.toggle_mark_at(row_of(&panel, "a.txt"));
    panel.toggle_mark_at(row_of(&panel, "b.txt"));
    panel.cursor = row_of(&panel, "c.txt");

    // a.txt vanishes; the others stay.
    std::fs::remove_file(dir.path().join("a.txt")).expect("remove");
    let entries = read_dir(dir.path()).expect("read");
    panel.apply_listing(dir.path().to_path_buf(), entries, Landing::Keep);

    assert_eq!(panel.entries[panel.cursor].name, "c.txt");
    assert!(panel.is_marked(row_of(&panel, "b.txt")));
    assert_eq!(panel.summary().marked_files, 1);
}

#[test]
fn apply_listing_keep_clamps_the_index_when_the_cursor_name_is_gone() {
    use commander::fs::read_dir;
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["a.txt", "b.txt"] {
        File::create(dir.path().join(name)).expect("create file");
    }
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.cursor = row_of(&panel, "b.txt");

    std::fs::remove_file(dir.path().join("b.txt")).expect("remove");
    let entries = read_dir(dir.path()).expect("read");
    panel.apply_listing(dir.path().to_path_buf(), entries, Landing::Keep);

    // Only `..` and `a.txt` are left: the old index 2 clamps to the last row.
    assert_eq!(panel.cursor, panel.entries.len() - 1);
    assert_eq!(panel.entries[panel.cursor].name, "a.txt");
}

// ---- T97 (F28): the per-panel sort order ----------------------------------

use commander::fs::{Entry, SortColumn, SortDirection, SortOrder};
use std::time::{Duration, SystemTime};

fn t97_dir(name: &str, modified: Option<SystemTime>) -> Entry {
    Entry {
        name: name.to_string(),
        kind: EntryKind::Dir,
        size: 0,
        modified,
        hidden: false,
    }
}

fn t97_file(name: &str, size: u64, modified: Option<SystemTime>) -> Entry {
    Entry {
        name: name.to_string(),
        kind: EntryKind::File,
        size,
        modified,
        hidden: false,
    }
}

fn t97_parent() -> Entry {
    Entry {
        name: "..".to_string(),
        kind: EntryKind::Parent,
        size: 0,
        modified: None,
        hidden: false,
    }
}

fn t97_time(days_since_epoch: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(days_since_epoch * 86_400)
}

/// Rebuilds the exact F28.3 worked example (`fs/sort.rs`'s own
/// `f28_3_example`, kept in sync here since the unit tests module it lives
/// in is private to that crate): `[..]`, the directories `Alpha`/`beta`/
/// `Gamma` and the files `a.md`/`b.txt`/`C.TXT`/`README`/`d.md`, with the
/// exact modification times/sizes from the design table.
fn f28_3_example() -> Vec<Entry> {
    vec![
        t97_parent(),
        t97_dir("Alpha", Some(t97_time(3))),
        t97_dir("beta", Some(t97_time(1))),
        t97_dir("Gamma", Some(t97_time(2))),
        t97_file("a.md", 100, Some(t97_time(33))),
        t97_file("b.txt", 300, Some(t97_time(31))),
        t97_file("C.TXT", 200, Some(t97_time(32))),
        t97_file("README", 300, Some(t97_time(34))),
        t97_file("d.md", 100, Some(t97_time(31))),
    ]
}

fn t97_names(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

fn t97_order(column: SortColumn, direction: SortDirection) -> SortOrder {
    SortOrder { column, direction }
}

/// A newly opened panel is Name ascending (F28.1).
#[test]
fn a_new_panel_is_name_ascending() {
    let dir = tempfile::tempdir().expect("tempdir");
    let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    assert_eq!(
        panel.sort_order(),
        SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Ascending
        }
    );
}

/// `set_sort_order` on the F28.3 entries gives exactly the F28.3 table's row
/// for each of the eight orders.
#[test]
fn set_sort_order_matches_the_f28_3_table_for_every_order() {
    let cases: [(SortColumn, SortDirection, &[&str]); 8] = [
        (
            SortColumn::Name,
            SortDirection::Ascending,
            &[
                "..", "Alpha", "beta", "Gamma", "a.md", "b.txt", "C.TXT", "d.md", "README",
            ],
        ),
        (
            SortColumn::Name,
            SortDirection::Descending,
            &[
                "..", "Gamma", "beta", "Alpha", "README", "d.md", "C.TXT", "b.txt", "a.md",
            ],
        ),
        (
            SortColumn::Ext,
            SortDirection::Ascending,
            &[
                "..", "Alpha", "beta", "Gamma", "README", "a.md", "d.md", "b.txt", "C.TXT",
            ],
        ),
        (
            SortColumn::Ext,
            SortDirection::Descending,
            &[
                "..", "Gamma", "beta", "Alpha", "C.TXT", "b.txt", "d.md", "a.md", "README",
            ],
        ),
        (
            SortColumn::Date,
            SortDirection::Ascending,
            &[
                "..", "beta", "Gamma", "Alpha", "b.txt", "d.md", "C.TXT", "a.md", "README",
            ],
        ),
        (
            SortColumn::Date,
            SortDirection::Descending,
            &[
                "..", "Alpha", "Gamma", "beta", "README", "a.md", "C.TXT", "d.md", "b.txt",
            ],
        ),
        (
            SortColumn::Size,
            SortDirection::Ascending,
            &[
                "..", "Alpha", "beta", "Gamma", "a.md", "d.md", "C.TXT", "b.txt", "README",
            ],
        ),
        (
            SortColumn::Size,
            SortDirection::Descending,
            &[
                "..", "Gamma", "beta", "Alpha", "README", "b.txt", "C.TXT", "d.md", "a.md",
            ],
        ),
    ];

    let dir = tempfile::tempdir().expect("tempdir");
    for (column, direction, expected) in cases {
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.entries = f28_3_example();
        panel.set_sort_order(t97_order(column, direction));
        assert_eq!(
            t97_names(&panel.entries),
            *expected,
            "{column:?} {direction:?}"
        );
    }
}

/// F28.4: the cursor on `README` (row 8 under Name ascending) moves to row 4
/// under Name descending.
#[test]
fn set_sort_order_moves_the_cursor_with_its_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries = f28_3_example();
    panel.set_sort_order(t97_order(SortColumn::Name, SortDirection::Ascending));
    panel.cursor = row_of(&panel, "README");
    assert_eq!(panel.cursor, 8);

    panel.set_sort_order(t97_order(SortColumn::Name, SortDirection::Descending));
    assert_eq!(panel.cursor, 4);
    assert_eq!(panel.entries[panel.cursor].name, "README");
}

/// F28.4: the cursor on `[..]` stays on row 0 regardless of sort order.
#[test]
fn set_sort_order_keeps_the_cursor_on_parent_at_row_0() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries = f28_3_example();
    panel.cursor = 0;
    assert_eq!(panel.entries[panel.cursor].name, "..");

    for (column, direction) in [
        (SortColumn::Name, SortDirection::Descending),
        (SortColumn::Ext, SortDirection::Ascending),
        (SortColumn::Date, SortDirection::Descending),
        (SortColumn::Size, SortDirection::Ascending),
    ] {
        panel.set_sort_order(t97_order(column, direction));
        assert_eq!(panel.cursor, 0);
        assert_eq!(panel.entries[panel.cursor].name, "..");
    }
}

/// F28.4: with no entries at all, the cursor stays at 0 - no panic, no
/// out-of-bounds.
#[test]
fn set_sort_order_on_an_empty_panel_keeps_the_cursor_at_0() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries.clear();
    panel.cursor = 0;

    panel.set_sort_order(t97_order(SortColumn::Date, SortDirection::Descending));
    assert_eq!(panel.cursor, 0);
}

/// F28.4: marks on `b.txt` and `Gamma` survive every one of the eight
/// orders - `is_marked` is still true at their new row, and `summary()`
/// doesn't change, because marks are stored by name.
#[test]
fn set_sort_order_keeps_marks_on_the_same_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries = f28_3_example();
    panel.toggle_mark_at(row_of(&panel, "b.txt"));
    panel.toggle_mark_at(row_of(&panel, "Gamma"));
    let summary_before = panel.summary();

    for (column, direction) in [
        (SortColumn::Name, SortDirection::Ascending),
        (SortColumn::Name, SortDirection::Descending),
        (SortColumn::Ext, SortDirection::Ascending),
        (SortColumn::Ext, SortDirection::Descending),
        (SortColumn::Date, SortDirection::Ascending),
        (SortColumn::Date, SortDirection::Descending),
        (SortColumn::Size, SortDirection::Ascending),
        (SortColumn::Size, SortDirection::Descending),
    ] {
        panel.set_sort_order(t97_order(column, direction));
        assert!(
            panel.is_marked(row_of(&panel, "b.txt")),
            "{column:?} {direction:?}: b.txt should stay marked"
        );
        assert!(
            panel.is_marked(row_of(&panel, "Gamma")),
            "{column:?} {direction:?}: Gamma should stay marked"
        );
        let summary = panel.summary();
        assert_eq!(
            summary.marked_files, summary_before.marked_files,
            "{column:?} {direction:?}"
        );
        assert_eq!(
            summary.marked_dirs, summary_before.marked_dirs,
            "{column:?} {direction:?}"
        );
        assert_eq!(
            summary.marked_bytes, summary_before.marked_bytes,
            "{column:?} {direction:?}"
        );
    }
}

/// F28.5: `apply_listing` sorts its incoming entries with the panel's own
/// sort order regardless of the raw listing's input order. Fed the F28.3
/// entries in reversed order, at Date descending, the resulting rows are in
/// Date descending order, and the three `Landing` variants land per their
/// usual rules on the now-sorted rows.
#[test]
fn apply_listing_sorts_by_the_panels_order_regardless_of_input_order() {
    use commander::panel::Landing;

    let dir = tempfile::tempdir().expect("tempdir");

    // Landing::Focus("Gamma"): row 2 under Date descending (F28.3 table).
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.set_sort_order(t97_order(SortColumn::Date, SortDirection::Descending));
    let mut reversed = f28_3_example();
    reversed.reverse();
    panel.apply_listing(
        dir.path().to_path_buf(),
        reversed.clone(),
        Landing::Focus("Gamma".to_string()),
    );
    assert_eq!(
        t97_names(&panel.entries),
        vec!["..", "Alpha", "Gamma", "beta", "README", "a.md", "C.TXT", "d.md", "b.txt"]
    );
    assert_eq!(panel.cursor, 2);
    assert_eq!(panel.entries[panel.cursor].name, "Gamma");

    // Landing::Keep: the cursor stays on its name, following the reorder.
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.set_sort_order(t97_order(SortColumn::Date, SortDirection::Descending));
    panel.entries = vec![t97_dir("Gamma", Some(t97_time(2)))];
    panel.cursor = 0;
    panel.apply_listing(dir.path().to_path_buf(), reversed.clone(), Landing::Keep);
    assert_eq!(
        t97_names(&panel.entries),
        vec!["..", "Alpha", "Gamma", "beta", "README", "a.md", "C.TXT", "d.md", "b.txt"]
    );
    assert_eq!(panel.entries[panel.cursor].name, "Gamma");

    // Landing::Top: row 0.
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.set_sort_order(t97_order(SortColumn::Date, SortDirection::Descending));
    panel.apply_listing(dir.path().to_path_buf(), reversed, Landing::Top);
    assert_eq!(
        t97_names(&panel.entries),
        vec!["..", "Alpha", "Gamma", "beta", "README", "a.md", "C.TXT", "d.md", "b.txt"]
    );
    assert_eq!(panel.cursor, 0);
}

/// F28.5: real subdirectories `a`, `b` and `c` at Name descending list as
/// `[..]`, `c`, `b`, `a`; entering `a` and going back up keep Name
/// descending with the cursor on `a` at its row, and a refresh keeps the
/// order too.
#[test]
fn name_descending_survives_enter_go_up_and_refresh() {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c"] {
        std::fs::create_dir(dir.path().join(name)).expect("mkdir");
    }
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.set_sort_order(t97_order(SortColumn::Name, SortDirection::Descending));
    assert_eq!(t97_names(&panel.entries), vec!["..", "c", "b", "a"]);

    panel.cursor = row_of(&panel, "a");
    panel.enter().expect("enter a");
    assert_eq!(
        panel.sort_order(),
        t97_order(SortColumn::Name, SortDirection::Descending)
    );

    panel.go_up().expect("go up");
    assert_eq!(t97_names(&panel.entries), vec!["..", "c", "b", "a"]);
    assert_eq!(panel.cursor, 3);
    assert_eq!(panel.entries[panel.cursor].name, "a");
    assert_eq!(
        panel.sort_order(),
        t97_order(SortColumn::Name, SortDirection::Descending)
    );

    panel.refresh().expect("refresh");
    assert_eq!(t97_names(&panel.entries), vec!["..", "c", "b", "a"]);
    assert_eq!(
        panel.sort_order(),
        t97_order(SortColumn::Name, SortDirection::Descending)
    );
}

/// `set_sort_order` called twice with the *same* `SortOrder` value (as a
/// future caller might, e.g. a header click that happens to already be the
/// active column - Q141 keeps that out of the UI for now, but the method
/// itself must still behave) is a correct no-op: the rows, the cursor and
/// the marks are exactly as they were after the first call. This is not the
/// same case as F28.2's "pressing the same key again", which flips the
/// direction via `SortOrder::toggled` before ever reaching
/// `set_sort_order` - here the *identical* order is passed straight through.
#[test]
fn set_sort_order_with_the_same_order_twice_is_a_no_op() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.entries = f28_3_example();
    panel.toggle_mark_at(row_of(&panel, "b.txt"));

    let order = t97_order(SortColumn::Date, SortDirection::Descending);
    panel.set_sort_order(order);
    panel.cursor = row_of(&panel, "Gamma");
    let names_after_first: Vec<String> = t97_names(&panel.entries)
        .into_iter()
        .map(String::from)
        .collect();
    let cursor_after_first = panel.cursor;
    let summary_after_first = panel.summary();

    // Same order again: nothing should move.
    panel.set_sort_order(order);

    assert_eq!(panel.sort_order(), order);
    assert_eq!(
        t97_names(&panel.entries),
        names_after_first
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        panel.cursor, cursor_after_first,
        "the cursor must stay on Gamma, not reset to 0 or move"
    );
    assert_eq!(panel.entries[panel.cursor].name, "Gamma");
    assert!(panel.is_marked(row_of(&panel, "b.txt")));
    let summary_after_second = panel.summary();
    assert_eq!(
        summary_after_second.marked_files,
        summary_after_first.marked_files
    );
    assert_eq!(
        summary_after_second.marked_dirs,
        summary_after_first.marked_dirs
    );
    assert_eq!(
        summary_after_second.marked_bytes,
        summary_after_first.marked_bytes
    );
}
