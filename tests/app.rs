//! Integration tests for `app::AppState::dispatch` against real temp
//! directories, per docs/DESIGN.md T6 (F1.8-F1.10, F1.12). These are
//! `egui`-free: `Command` values are constructed directly rather than going
//! through `ui::keys::map_key`.

use std::fs::File;

use commander::app::{AppState, Dialog, Side};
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
