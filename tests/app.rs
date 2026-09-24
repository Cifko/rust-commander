//! Integration tests for `app::AppState::dispatch` against real temp
//! directories, per docs/DESIGN.md T6 (F1.8-F1.10, F1.12). These are
//! `egui`-free: `Command` values are constructed directly rather than going
//! through `ui::keys::map_key`.

use std::fs::File;

use commander::app::{mkdir_ok_enabled, AppState, Dialog, Side};
use commander::command::Command;
use commander::panel::PanelState;

/// Builds an `AppState` whose left and right panels are two distinct,
/// non-empty temp directories, so cursor movement has more than one row to
/// move through and the two panels are trivially distinguishable.
fn two_panel_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in ["a.txt", "b.txt", "c.txt"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    for name in ["x.txt", "y.txt"] {
        File::create(right_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let state = AppState::new(left, right);
    (left_dir, right_dir, state)
}

#[test]
fn cursor_commands_move_only_the_active_panel() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    // Left is active (F1.1); left has 4 rows (`..`, a, b, c), right has 3.
    assert_eq!(state.active, Side::Left);

    state.dispatch(Command::CursorDown);
    assert_eq!(state.left.cursor, 1);
    assert_eq!(state.right.cursor, 0, "inactive panel must not move");

    state.dispatch(Command::End);
    assert_eq!(state.left.cursor, state.left.entries.len() - 1);
    assert_eq!(state.right.cursor, 0);

    state.dispatch(Command::CursorUp);
    assert_eq!(state.left.cursor, state.left.entries.len() - 2);
    assert_eq!(state.right.cursor, 0);

    state.dispatch(Command::Home);
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.right.cursor, 0);

    state.dispatch(Command::PageDown);
    assert_eq!(
        state.left.cursor,
        state.left.entries.len() - 1,
        "page size default is far larger than this tiny listing, so PageDown clamps at the end"
    );
    assert_eq!(state.right.cursor, 0);

    state.dispatch(Command::PageUp);
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.right.cursor, 0);
}

#[test]
fn cursor_commands_target_the_right_panel_once_active() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right);

    state.dispatch(Command::CursorDown);
    assert_eq!(state.right.cursor, 1);
    assert_eq!(state.left.cursor, 0, "inactive panel must not move");
}

#[test]
fn switch_panel_toggles_active_without_moving_either_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::CursorDown);
    state.dispatch(Command::CursorDown);
    assert_eq!(state.left.cursor, 2);

    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right);
    assert_eq!(
        state.left.cursor, 2,
        "left keeps its cursor when losing focus"
    );
    assert_eq!(state.right.cursor, 0);

    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Left);
    assert_eq!(
        state.left.cursor, 2,
        "left keeps its cursor when regaining focus"
    );
}

#[test]
fn enter_navigates_into_a_directory_and_go_up_returns() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    // Re-open so the listing includes the new `sub` directory.
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let sub_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "sub")
        .expect("sub listed");
    state.left.cursor = sub_idx;
    let right_path_before = state.right.path.clone();
    let right_cursor_before = state.right.cursor;

    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, left_dir.path().join("sub"));
    assert_eq!(state.left.cursor, 0);
    assert!(state.dialog.is_none());
    assert_eq!(
        state.right.path, right_path_before,
        "Enter on the active (left) panel must not touch the inactive (right) panel"
    );
    assert_eq!(state.right.cursor, right_cursor_before);

    state.dispatch(Command::GoUp);
    assert_eq!(state.left.path, left_dir.path());
    assert!(state.dialog.is_none());
    assert_eq!(
        state.left.entries[state.left.cursor].name, "sub",
        "cursor lands on the directory just left"
    );
    assert_eq!(
        state.right.path, right_path_before,
        "GoUp on the active (left) panel must not touch the inactive (right) panel"
    );
    assert_eq!(state.right.cursor, right_cursor_before);
}

#[test]
fn enter_on_a_file_does_nothing() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    let right_path_before = state.right.path.clone();
    let right_cursor_before = state.right.cursor;

    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, left_dir.path());
    assert_eq!(state.left.cursor, idx);
    assert!(state.dialog.is_none());
    assert_eq!(state.right.path, right_path_before);
    assert_eq!(state.right.cursor, right_cursor_before);
}

#[test]
fn go_up_at_a_drive_root_does_not_panic_or_open_an_error_dialog() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let root: std::path::PathBuf = state.left.path.components().take(2).collect();
    state.left = PanelState::open(root.clone()).expect("open drive root");
    let right_path_before = state.right.path.clone();
    let right_cursor_before = state.right.cursor;

    state.dispatch(Command::GoUp);
    assert_eq!(state.left.path, root);
    assert!(state.dialog.is_none());
    assert_eq!(state.right.path, right_path_before);
    assert_eq!(state.right.cursor, right_cursor_before);
}

#[test]
fn enter_on_a_directory_deleted_out_from_under_the_cursor_opens_an_error_dialog() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let sub_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "sub")
        .expect("sub listed");
    state.left.cursor = sub_idx;

    let left_path_before = state.left.path.clone();
    let left_cursor_before = state.left.cursor;
    let right_path_before = state.right.path.clone();
    let right_cursor_before = state.right.cursor;

    // Remove `sub` from disk after listing it, so `enter` fails (F1.11).
    std::fs::remove_dir(left_dir.path().join("sub")).expect("remove sub");

    state.dispatch(Command::Enter);

    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "a failed Enter must open an error dialog"
    );
    assert_eq!(
        state.left.path, left_path_before,
        "the panel must stay on its previous directory (F1.11)"
    );
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(
        state.right.path, right_path_before,
        "the inactive panel must not be touched"
    );
    assert_eq!(state.right.cursor, right_cursor_before);
}

#[test]
fn toggle_mark_does_not_move_the_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::CursorDown);
    let cursor_before = state.left.cursor;
    let name = state.left.entries[cursor_before].name.clone();

    state.dispatch(Command::ToggleMark);
    assert_eq!(
        state.left.cursor, cursor_before,
        "Space must not move the cursor"
    );
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap();
    assert!(state.left.is_marked(idx));
    assert_eq!(
        state.right.summary().marked_files,
        0,
        "marking in the active (left) panel must not mark anything in the inactive (right) panel"
    );
}

#[test]
fn toggle_mark_and_down_marks_then_moves_the_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    // Row 0 is `..`, which can never be marked (F1.12); start on row 1.
    state.dispatch(Command::CursorDown);
    let cursor_before = state.left.cursor;
    let name = state.left.entries[cursor_before].name.clone();

    state.dispatch(Command::ToggleMarkAndDown);
    assert_eq!(
        state.left.cursor,
        cursor_before + 1,
        "Insert must move the cursor down"
    );
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap();
    assert!(
        state.left.is_marked(idx),
        "the row that was marked is the one the cursor left"
    );
    assert_eq!(
        state.right.summary().marked_files,
        0,
        "marking in the active (left) panel must not mark anything in the inactive (right) panel"
    );
}

#[test]
fn operation_commands_are_no_op_stubs() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let left_cursor = state.left.cursor;
    let right_cursor = state.right.cursor;

    for cmd in [
        Command::MkDir,
        Command::Copy,
        Command::Move,
        Command::Delete,
    ] {
        state.dispatch(cmd);
    }

    assert_eq!(state.left.cursor, left_cursor);
    assert_eq!(state.right.cursor, right_cursor);
    assert!(state.dialog.is_none(), "T6 does not wire dialogs yet");
}

#[test]
fn dispatch_is_ignored_while_a_dialog_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    // Move off row 0 (`..`) first, so that a leaking `ToggleMark` would
    // actually mark something instead of being a no-op on `..` regardless of
    // the dialog-blocking logic (F1.12).
    state.dispatch(Command::CursorDown);
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let left_path_before = state.left.path.clone();
    let right_path_before = state.right.path.clone();
    let active_before = state.active;

    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });

    for cmd in [
        Command::CursorUp,
        Command::CursorDown,
        Command::PageUp,
        Command::PageDown,
        Command::Home,
        Command::End,
        Command::SwitchPanel,
        Command::Enter,
        Command::GoUp,
        Command::ToggleMark,
        Command::ToggleMarkAndDown,
        Command::MkDir,
        Command::Copy,
        Command::Move,
        Command::Delete,
    ] {
        state.dispatch(cmd);
    }

    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
    assert!(
        state.dialog.is_some(),
        "dispatch must not clear the dialog itself"
    );
    assert!(
        !state.left.is_marked(state.left.cursor),
        "a leaking ToggleMark/ToggleMarkAndDown must not mark the row while a dialog is open"
    );
    assert_eq!(
        state.left.path, left_path_before,
        "a leaking Enter/GoUp must not change the active panel's directory while a dialog is open"
    );
    assert_eq!(
        state.right.path, right_path_before,
        "the inactive panel must never be touched by a dispatch() call while a dialog is open"
    );
}

// ---- T7: mouse (Q3, F1.10, F1.12) ----

#[test]
fn click_row_moves_cursor_and_activates_the_clicked_panel() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left);

    state.click_row(Side::Right, 1);
    assert_eq!(state.active, Side::Right, "a click activates that panel");
    assert_eq!(state.right.cursor, 1);
    assert_eq!(
        state.left.cursor, 0,
        "clicking the other panel must not move this one's cursor"
    );
}

#[test]
fn click_row_on_the_already_active_panel_just_moves_the_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.click_row(Side::Left, 2);
    assert_eq!(state.active, Side::Left);
    assert_eq!(state.left.cursor, 2);
}

#[test]
fn click_row_clamps_to_the_last_row() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let last = state.left.entries.len() - 1;
    state.click_row(Side::Left, 9999);
    assert_eq!(state.left.cursor, last);
}

#[test]
fn click_row_on_an_empty_panel_is_a_safe_noop() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.entries.clear();
    state.left.cursor = 0;

    // Must not panic on the `entries.len() - 1` clamp below, and must still
    // activate the clicked panel even though there's nothing to move the
    // cursor to (mirrors `PanelState::move_cursor`'s empty-panel handling).
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right);
    state.click_row(Side::Left, 3);

    assert_eq!(
        state.active,
        Side::Left,
        "a click still activates the panel"
    );
    assert_eq!(state.left.cursor, 0, "cursor stays put on an empty panel");
}

#[test]
fn ctrl_click_row_toggles_mark_without_moving_cursor_or_changing_active_panel() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let cursor_before = state.left.cursor;

    // Ctrl+click on a row of the (still) inactive right panel.
    state.ctrl_click_row(Side::Right, 1);
    assert_eq!(
        state.active,
        Side::Left,
        "Ctrl+click must not activate the clicked panel"
    );
    assert_eq!(state.left.cursor, cursor_before);
    assert_eq!(state.right.cursor, 0, "Ctrl+click must not move the cursor");
    assert!(state.right.is_marked(1));

    state.ctrl_click_row(Side::Right, 1);
    assert!(!state.right.is_marked(1), "a second Ctrl+click unmarks it");
}

#[test]
fn ctrl_click_on_parent_row_is_a_noop() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let parent_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "..")
        .expect("no `..` at a non-root path");

    state.ctrl_click_row(Side::Left, parent_idx);
    assert!(!state.left.is_marked(parent_idx));
}

#[test]
fn ctrl_click_row_out_of_range_is_noop() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let cursor_before = state.left.cursor;
    let active_before = state.active;

    // Must not panic, and must leave everything else untouched (mirrors
    // `PanelState::toggle_mark_at`'s own out-of-range handling, exercised
    // here through the app-level Ctrl+click entry point).
    state.ctrl_click_row(Side::Left, 9999);

    assert_eq!(state.active, active_before);
    assert_eq!(state.left.cursor, cursor_before);
    assert_eq!(state.left.summary().marked_files, 0);
    assert_eq!(state.left.summary().marked_dirs, 0);
}

#[test]
fn double_click_on_a_directory_row_opens_it_like_enter() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let sub_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "sub")
        .expect("sub listed");

    state.double_click_row(Side::Left, sub_idx);
    assert_eq!(state.active, Side::Left);
    assert_eq!(state.left.path, left_dir.path().join("sub"));
    assert_eq!(state.left.cursor, 0);
    assert!(state.dialog.is_none());
}

#[test]
fn double_click_on_an_inactive_panel_activates_it_and_opens_the_directory() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    std::fs::create_dir(right_dir.path().join("sub")).expect("mkdir");
    state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen");
    let sub_idx = state
        .right
        .entries
        .iter()
        .position(|e| e.name == "sub")
        .expect("sub listed");

    state.double_click_row(Side::Right, sub_idx);
    assert_eq!(
        state.active,
        Side::Right,
        "double-click activates that panel too"
    );
    assert_eq!(state.right.path, right_dir.path().join("sub"));
}

#[test]
fn double_click_on_parent_row_goes_up_like_enter_or_backspace() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    let sub_state = PanelState::open(left_dir.path().join("sub")).expect("open sub");
    state.left = sub_state;
    let parent_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "..")
        .expect("`..` row present in a non-root directory");

    state.double_click_row(Side::Left, parent_idx);

    assert_eq!(state.active, Side::Left);
    assert_eq!(state.left.path, left_dir.path());
    assert_eq!(
        state.left.entries[state.left.cursor].name, "sub",
        "double-click on `..` goes up and lands the cursor on the directory just left, like Enter/Backspace"
    );
    assert!(state.dialog.is_none());
}

#[test]
fn double_click_on_a_file_does_nothing_but_still_moves_cursor_and_activates() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");

    let path_before = state.left.path.clone();
    state.double_click_row(Side::Left, idx);
    assert_eq!(state.left.path, path_before, "Enter on a file is a no-op");
    assert_eq!(state.left.cursor, idx);
    assert_eq!(state.active, Side::Left);
}

#[test]
fn double_click_into_an_unreadable_directory_opens_an_error_dialog() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let sub_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "sub")
        .expect("sub listed");

    // Remove `sub` from disk after listing it, so opening it fails (F1.11),
    // the same way keyboard Enter is tested above.
    std::fs::remove_dir(left_dir.path().join("sub")).expect("remove sub");

    state.double_click_row(Side::Left, sub_idx);
    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "a failed double-click open must show an error dialog, not panic or fail silently"
    );
    assert_eq!(
        state.left.path,
        left_dir.path(),
        "the panel must stay on its previous directory (F1.11)"
    );
}

#[test]
fn mouse_methods_are_ignored_while_a_dialog_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.click_row(Side::Right, 1);
    state.ctrl_click_row(Side::Left, 1);
    state.double_click_row(Side::Right, 0);

    assert_eq!(state.active, active_before);
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(!state.left.is_marked(1));
}

// ---- T8: drive combo (F1.15) ----

#[test]
fn select_drive_activates_the_panel_and_navigates_to_the_root() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left);
    assert_ne!(
        left_dir.path(),
        right_dir.path(),
        "the target must differ from the right panel's current path for this test to prove anything"
    );
    // Move the right panel's cursor off 0 before navigating, so that the
    // "cursor resets to 0 on navigation" assertion below would actually fail
    // if select_drive stopped resetting it.
    state.right.cursor = 1;

    let target = left_dir.path().to_path_buf();
    state.select_drive(Side::Right, target.clone());

    assert_eq!(
        state.active,
        Side::Right,
        "choosing a drive activates that panel"
    );
    assert_eq!(state.right.path, target);
    assert_eq!(state.right.cursor, 0);
    assert!(state.dialog.is_none());
}

#[test]
fn select_drive_does_not_touch_the_other_panel() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    assert_ne!(
        left_dir.path(),
        right_dir.path(),
        "the target must differ from the right panel's current path for this test to prove anything"
    );
    let left_path_before = state.left.path.clone();
    let left_cursor_before = state.left.cursor;
    state.right.cursor = 1;

    state.select_drive(Side::Right, left_dir.path().to_path_buf());

    assert_eq!(state.right.path, left_dir.path());
    assert_eq!(
        state.right.cursor, 0,
        "navigating the right panel resets its cursor"
    );
    assert_eq!(
        state.left.path, left_path_before,
        "selecting a drive on the other side must not touch this panel"
    );
    assert_eq!(state.left.cursor, left_cursor_before);
}

#[test]
fn select_drive_with_a_nonexistent_root_leaves_the_panel_unchanged_and_shows_an_error() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let path_before = state.left.path.clone();
    let cursor_before = state.left.cursor;

    let missing = path_before.join("this-does-not-exist-anywhere");
    state.select_drive(Side::Left, missing);

    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "a failed navigation must show an error dialog"
    );
    assert_eq!(
        state.left.path, path_before,
        "the panel must stay on its previous directory (F1.11)"
    );
    assert_eq!(state.left.cursor, cursor_before);
}

#[test]
fn select_drive_is_a_noop_while_a_dialog_is_open() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let left_path_before = state.left.path.clone();
    let right_path_before = state.right.path.clone();
    let active_before = state.active;
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });

    // Try to move the right panel to a different, perfectly valid directory
    // (the left panel's), to make sure a leaking call would actually be
    // observable.
    state.select_drive(Side::Right, left_dir.path().to_path_buf());

    assert_eq!(state.active, active_before);
    assert_eq!(state.left.path, left_path_before);
    assert_eq!(
        state.right.path, right_path_before,
        "select_drive must be ignored entirely while a dialog is open"
    );
}

#[test]
fn confirm_and_cancel_dialog_clear_it() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });
    state.confirm_dialog();
    assert!(state.dialog.is_none());

    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });
    state.cancel_dialog();
    assert!(state.dialog.is_none());
}

// ---- T10: dialog framework plumbing (F2.3, F2.4) ----

#[test]
fn confirm_dialog_on_mkdir_does_nothing_while_the_name_is_empty_or_blank() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    for text in ["", "   ", "\t"] {
        state.dialog = Some(Dialog::MkDir {
            text: text.to_string(),
            error: None,
        });
        state.confirm_dialog();
        assert!(
            state.dialog.is_some(),
            "an empty/whitespace-only name must leave OK/Enter a no-op (F2.4): {text:?}"
        );
    }
}

#[test]
fn confirm_dialog_on_mkdir_closes_the_dialog_once_the_name_is_usable() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: "  newdir  ".to_string(),
        error: None,
    });
    state.confirm_dialog();
    assert!(
        state.dialog.is_none(),
        "T10 only needs to close the dialog here; actually creating the \
         directory is T11's job"
    );
}

#[test]
fn cancel_dialog_on_mkdir_always_closes_even_with_an_error_shown() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: "x".to_string(),
        error: Some("\"x\" already exists".to_string()),
    });
    state.cancel_dialog();
    assert!(state.dialog.is_none(), "F2.3: Esc/Cancel always closes");
}

#[test]
fn confirm_dialog_on_mkdir_treats_unicode_whitespace_like_ascii_whitespace() {
    // NBSP (U+00A0) and em space (U+2003) both carry the Unicode White_Space
    // property, so `str::trim()` strips them same as ASCII whitespace -
    // F2.4's "whitespace-only" rule is not ASCII-only.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    for text in ["\u{00A0}", "\u{2003}", "\u{00A0}\u{2003}"] {
        state.dialog = Some(Dialog::MkDir {
            text: text.to_string(),
            error: None,
        });
        state.confirm_dialog();
        assert!(
            state.dialog.is_some(),
            "unicode whitespace-only text must leave OK/Enter a no-op (F2.4): {text:?}"
        );
    }
}

#[test]
fn confirm_dialog_on_mkdir_with_special_characters_only_is_usable() {
    // F2.4 only disables OK for empty/whitespace-only text; a name made up
    // entirely of punctuation/special characters is neither, so OK is
    // enabled here even though the OS might later reject it (F2.6, T11).
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: "???".to_string(),
        error: None,
    });
    state.confirm_dialog();
    assert!(
        state.dialog.is_none(),
        "a special-characters-only name is not empty/whitespace, so OK must be enabled"
    );
}

#[test]
fn confirm_dialog_on_mkdir_zero_width_space_is_not_considered_whitespace() {
    // Zero-width space (U+200B) does NOT carry the Unicode White_Space
    // property, so `str::trim()` leaves it in place and the text is
    // considered non-empty - documents the actual (not just visual) rule
    // F2.4 relies on via `mkdir_ok_enabled`/`str::trim`.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: "\u{200B}".to_string(),
        error: None,
    });
    state.confirm_dialog();
    assert!(
        state.dialog.is_none(),
        "zero-width space is not Unicode White_Space, so the name counts as usable"
    );
}

#[test]
fn confirm_dialog_on_error_closes_even_with_an_empty_message() {
    // Guards against the F2.4 empty/whitespace no-op rule accidentally
    // leaking from `Dialog::MkDir` into `Dialog::Error`'s confirm handling -
    // `Dialog::Error`'s only field is a message, not a name to validate, so
    // confirming it must always close it regardless of that message's
    // contents.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    for message in ["", "   "] {
        state.dialog = Some(Dialog::Error {
            message: message.to_string(),
        });
        state.confirm_dialog();
        assert!(
            state.dialog.is_none(),
            "Dialog::Error must always close on confirm, regardless of its \
             message text: {message:?}"
        );
    }
}

#[test]
fn cancel_dialog_on_error_always_closes() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });
    state.cancel_dialog();
    assert!(state.dialog.is_none());
}

#[test]
fn mkdir_ok_enabled_more_whitespace_and_special_character_edge_cases() {
    // Direct, isolated coverage of `mkdir_ok_enabled` beyond app.rs's own
    // ASCII-focused unit test: unicode whitespace, a zero-width space (which
    // is NOT Unicode White_Space and so is not trimmed), and names made up
    // entirely of non-whitespace special characters.
    assert!(
        !mkdir_ok_enabled("\u{00A0}"),
        "NBSP carries the Unicode White_Space property"
    );
    assert!(
        !mkdir_ok_enabled("\u{2003}"),
        "em space carries the Unicode White_Space property"
    );
    assert!(
        !mkdir_ok_enabled("\u{00A0}\u{2003}\u{3000}"),
        "an all-unicode-whitespace name is still whitespace-only"
    );
    assert!(
        mkdir_ok_enabled("\u{200B}"),
        "zero-width space is not Unicode White_Space, so trim() leaves it \
         and the name counts as non-empty"
    );
    assert!(
        mkdir_ok_enabled("???"),
        "punctuation-only names are non-empty/non-whitespace (OS-level \
         validity is F2.6/T11's job, not F2.4's)"
    );
    assert!(
        mkdir_ok_enabled(".."),
        "`..` is non-empty/non-whitespace text (whether it's a sensible \
         directory name is unrelated to F2.4's OK-enabled rule)"
    );
    assert!(
        mkdir_ok_enabled("a b"),
        "internal whitespace between non-whitespace characters keeps the \
         name usable"
    );
}
