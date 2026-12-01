//! Integration tests for `app::AppState::dispatch` against real temp
//! directories, per docs/DESIGN.md T6 (F1.8-F1.10, F1.12). These are
//! `egui`-free: `Command` values are constructed directly rather than going
//! through `ui::keys::map_key`.

use std::cell::RefCell;
use std::fs::File;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command as ProcessCommand;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use commander::app::{
    credentials_message, folder_error_message, mkdir_ok_enabled, not_a_folder_target_message,
    settings_load_error_message, transfer_ok_enabled, transfer_prompt, transfer_title, AppState,
    BookmarkMenu, CloseDecision, Dialog, JobMeta, PathEdit, QuickSearch, SearchStatus,
    SettingsDraft, SettingsTab, Side,
};
use commander::archive::temp::TempFiles;
use commander::archive::{
    copy_into_message, nested_message, read_only_message, COMPARE_IN_ARCHIVE_ERROR,
};
use commander::command::Command;
use commander::dnd::{DragError, DragOut};
use commander::findfiles::{FindEnd, FindStatus, FoundItem};
// T258 (F50.4): `AppState::find_move_cursor` itself takes `FindAction` (per
// DESIGN.md 5.27's own interface sketch) - a plain data enum, not a
// `ui::keys::map_*` *mapping call* (the thing this file's own doc comment
// above says to avoid), so importing just the enum here is consistent with
// every other `Command`-direct test in this file.
use commander::format::format_status;
use commander::fs::{EntryKind, SortColumn, SortDirection, SortOrder};
use commander::jobs::{ConflictChoice, JobEvent, JobId, JobOutcome, JobRun};
use commander::launch::{comspec, LaunchArgs, LaunchRequest, Launcher};
use commander::net::worker::NetFailure;
use commander::net::{
    no_shares_message, parse_unc, share_list_error_message, timeout_message, Credentials, Mount,
    NetBackend, NetError, ShareList, ShareName, UncTarget,
};
use commander::ops::delete::Trasher;
use commander::ops::OpKind;
use commander::panel::{DirSize, Landing, PanelState};
use commander::settings::{
    self, same_folder, DriveSelector, LoadOutcome, LocationOutcome, MatchMode, SettingsLocation,
};
use commander::shellmenu::{ContextTarget, MenuOutcome, MenuRequest, ShellMenuError};
use commander::theme::{CustomTheme, OsTheme, ThemeColors, ThemeSel, WARM_PAPER};
use commander::ui::keys::FindAction;
use commander::ui::panel_view::row_size_text;
use commander::ui::CommanderApp;
use commander::viewer::ViewMode;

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

/// F38.1 (T160): Enter on a file now opens it with its Windows file
/// association instead of doing nothing (Q15) - exactly the
/// `LaunchRequest::Associated` request for the file's full path and the
/// panel's folder - and the panel itself does not change (F38.6).
#[test]
fn enter_on_a_file_opens_it_with_its_file_association() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    let right_path_before = state.right.path.clone();
    let right_cursor_before = state.right.cursor;

    state.dispatch(Command::Enter);

    assert_eq!(
        requests.borrow().as_slice(),
        [LaunchRequest::Associated {
            file: left_dir.path().join("a.txt"),
            cwd: left_dir.path().to_path_buf(),
        }]
    );
    assert_eq!(state.left.path, left_dir.path());
    assert_eq!(state.left.cursor, idx);
    assert!(state.dialog.is_none());
    assert_eq!(state.right.path, right_path_before);
    assert_eq!(state.right.cursor, right_cursor_before);
}

/// F38.5 (T160): a cursor file deleted outside the app since the last
/// refresh gives the same F22.6 wording (`The file "<path>" does not
/// exist.`), and nothing is started.
#[test]
fn enter_on_a_deleted_file_shows_does_not_exist() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    std::fs::remove_file(left_dir.path().join("a.txt")).expect("delete a.txt");

    state.dispatch(Command::Enter);

    assert!(requests.borrow().is_empty(), "nothing is started");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The file \"{}\" does not exist.",
                left_dir.path().join("a.txt").display()
            ),
        })
    );
    assert_eq!(state.left.cursor, idx, "the panel does not change (F38.6)");
}

/// F38.2 (T160): Enter on a directory, on `[..]` and on an empty panel is
/// unchanged by F38 - none of the three is a file, so the launcher is never
/// asked to run anything.
#[test]
fn enter_on_a_directory_parent_or_empty_panel_is_unchanged_by_f38() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    // A directory: Enter still opens it (F1.10, unchanged).
    let sub_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "sub")
        .expect("sub listed");
    state.left.cursor = sub_idx;
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, left_dir.path().join("sub"));

    // `[..]`: Enter still goes to the parent.
    let parent_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "..")
        .expect("`..` row present");
    state.left.cursor = parent_idx;
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, left_dir.path());

    // An empty panel: nothing happens.
    state.left.entries.clear();
    state.left.cursor = 0;
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, left_dir.path());

    assert!(
        requests.borrow().is_empty(),
        "none of these three cases is a file, so the launcher must never be \
         asked to run anything"
    );
    assert_eq!(state.dialog, None);
}

/// F38.5 (T160): a refused start shows the launcher's own message in an
/// Error dialog, the same F22.6 wording-passthrough as F3/F4's own
/// `edit_launcher_error_shows_its_message`, and the panel does not change.
#[test]
fn enter_on_a_file_launcher_error_shows_its_message() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Err("boom".to_string()),
    });
    let path_before = state.left.path.clone();

    state.dispatch(Command::Enter);

    assert_eq!(requests.borrow().len(), 1, "the launch was attempted once");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "boom".to_string(),
        })
    );
    assert_eq!(state.left.path, path_before);
    assert_eq!(state.left.cursor, idx);
}

/// F38.1: unlike F4's F22.3 guard, Enter on a program file (`setup.exe`)
/// opens it unconditionally - no "is a program" error, exactly one
/// `Associated` request, and no dialog. This is what distinguishes F38 from
/// F3/F4 (Q190).
#[test]
fn enter_on_a_program_file_opens_it_with_no_f22_3_guard() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("setup.exe");

    state.dispatch(Command::Enter);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Associated {
            file: root.path().join("setup.exe"),
            cwd: root.path().to_path_buf(),
        }]
    );
    assert_eq!(
        state.dialog, None,
        "F38 has no F22.3 program-file guard, unlike F4"
    );
}

/// F38.2 (T160): Enter always acts on the cursor row, never the marked set -
/// marking `b.txt` and pressing Enter with the cursor on `a.txt` opens only
/// `a.txt`.
#[test]
fn enter_on_a_file_ignores_marks() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    state.left.cursor = b_idx;
    state.left.toggle_mark();
    assert!(state.left.is_marked(b_idx), "sanity: b.txt is marked");
    state.left.cursor = a_idx;
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    state.dispatch(Command::Enter);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Associated {
            file: left_dir.path().join("a.txt"),
            cwd: left_dir.path().to_path_buf(),
        }],
        "Enter must act on the cursor row (a.txt), not the marked b.txt"
    );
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

// `Command::MkDir` is wired up as of T11 (F2), `Command::Copy` as of T16
// (F3.1), `Command::Move` as of T18 (F4.1) and `Command::Delete` as of T20
// (F5.1) - see their own test sections for their behavior.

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
        // F11.3/T33: GoRoot is an ordinary command too, blocked by the same
        // top-of-dispatch dialog guard as GoUp/Enter.
        Command::GoRoot,
        Command::ToggleMark,
        Command::ToggleMarkAndDown,
        Command::MkDir,
        Command::Copy,
        Command::Move,
        Command::Delete,
        Command::OpenSettings,
        // F8.1/F8.11: quick-search commands are commands like any other, so
        // they must be blocked by the same top-of-`dispatch` dialog guard -
        // in particular `QuickSearchType` must not leak through and open a
        // search while a dialog is up.
        Command::QuickSearchType('c'),
        Command::QuickSearchBackspace,
        Command::QuickSearchNext,
        Command::QuickSearchPrev,
        Command::QuickSearchClose,
        // F44.1: ShowKeyHelp is an ordinary command too, blocked by the same
        // top-of-dispatch dialog guard.
        Command::ShowKeyHelp,
    ] {
        state.dispatch(cmd);
    }

    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
    assert!(
        state.search.is_none(),
        "a leaking QuickSearchType must not open a search while a dialog is open"
    );
    assert!(
        state.dialog.is_some(),
        "dispatch must not clear the dialog itself"
    );
    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "F6.1: while another dialog is open, OpenSettings must not replace it"
    );
    assert!(
        state.settings_window.is_none(),
        "F10.7: OpenSettings must not open the (non-modal) Settings window \
         either while a modal dialog is open"
    );
    assert!(
        !state.key_help_window,
        "F44.1: ShowKeyHelp must not open the (non-modal) Keyboard \
         shortcuts window either while a modal dialog is open"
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
fn ctrl_click_row_toggles_mark_without_moving_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let cursor_before = state.left.cursor;

    // Ctrl+click on a row of the (still) inactive right panel.
    state.ctrl_click_row(Side::Right, 1);
    assert_eq!(state.left.cursor, cursor_before);
    assert_eq!(state.right.cursor, 0, "Ctrl+click must not move the cursor");
    assert!(state.right.is_marked(1));

    state.ctrl_click_row(Side::Right, 1);
    assert!(!state.right.is_marked(1), "a second Ctrl+click unmarks it");
}

/// UX review finding 14 (T87): Ctrl+click on a row in the *inactive* panel
/// must make that panel active first, exactly like a plain click (F1.10),
/// not just mark the row while leaving the other panel's focus ring and
/// cursor highlight behind.
#[test]
fn ctrl_click_row_on_the_inactive_panel_activates_it_then_toggles_the_mark() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left, "sanity: left starts active");

    state.ctrl_click_row(Side::Right, 1);

    assert_eq!(
        state.active,
        Side::Right,
        "Ctrl+click on the inactive panel must activate it (F1.12/T87)"
    );
    assert!(state.right.is_marked(1));
}

/// The companion case: Ctrl+click on a row of the panel that is *already*
/// active must not perturb `active` (it was already that side) and must
/// still just toggle the mark, with no other side effect.
#[test]
fn ctrl_click_row_on_the_already_active_panel_just_toggles_the_mark() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left, "sanity: left starts active");
    let cursor_before = state.left.cursor;

    state.ctrl_click_row(Side::Left, 1);

    assert_eq!(state.active, Side::Left, "active panel is unchanged");
    assert_eq!(state.left.cursor, cursor_before, "cursor does not move");
    assert!(state.left.is_marked(1));
}

/// Companion to `click_row_on_an_empty_panel_is_a_safe_noop`: Ctrl+click on
/// the *inactive* panel must still activate it (F1.12/T87) even when that
/// panel has no rows to mark, and `toggle_mark_at`'s out-of-range guard must
/// keep the empty panel's mark set empty rather than panicking.
#[test]
fn ctrl_click_row_on_an_empty_inactive_panel_still_activates_it() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.right.entries.clear();
    assert_eq!(state.active, Side::Left, "sanity: left starts active");

    state.ctrl_click_row(Side::Right, 1);

    assert_eq!(
        state.active,
        Side::Right,
        "Ctrl+click on an empty inactive panel must still activate it"
    );
    assert_eq!(state.right.summary().marked_files, 0);
    assert_eq!(state.right.summary().marked_dirs, 0);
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

/// F38.4 (T160): double-click on a file also opens it with its Windows file
/// association - `double_click_row` calls the same `enter_row` keyboard
/// Enter does, with no separate code path - while still moving the cursor
/// and activating the panel like any other click, and leaving the panel's
/// folder unchanged (F38.6).
#[test]
fn double_click_on_a_file_opens_it_with_its_file_association() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    let path_before = state.left.path.clone();
    state.double_click_row(Side::Left, idx);

    assert_eq!(
        requests.borrow().as_slice(),
        [LaunchRequest::Associated {
            file: left_dir.path().join("a.txt"),
            cwd: left_dir.path().to_path_buf(),
        }]
    );
    assert_eq!(state.left.path, path_before, "the folder does not change");
    assert_eq!(state.left.cursor, idx);
    assert_eq!(state.active, Side::Left);
    assert!(state.dialog.is_none());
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
    // T246 (F47.5/F48.6): `click_background`/`shift_click_row` must not
    // change anything at all while a modal dialog is open, exactly like
    // every other mouse method above. Left is the active side here
    // (`active_before`), so these two calls are deliberately aimed where a
    // missing guard would actually show up: `click_background` targets the
    // *inactive* Right side (a missing guard would flip `active` to Right),
    // and `shift_click_row` targets the *active* Left side (a missing guard
    // would mark a range and move the cursor, rather than falling back to
    // `click_row`'s own already-guarded path).
    state.click_background(Side::Right);
    state.shift_click_row(Side::Left, 2);

    assert_eq!(state.active, active_before);
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(!state.left.is_marked(1));
    assert!(!state.left.is_marked(2));
    assert!(
        !state.right.is_marked(1),
        "a leaking shift_click_row must not mark anything while a dialog is open"
    );
}

// ---- T246 (F47, F48): click_background / shift_click_row ----

/// F48.8's fixture: the left panel active, showing rows `0:[..] 1:[docs]
/// 2:a.txt 3:b.jpg 4:c.JPG 5:d.png 6:e`, no marks. The right panel has a few
/// plain files too, for the tests that click its rows.
fn f48_example_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("docs")).expect("mkdir docs");
    for name in ["a.txt", "b.jpg", "c.JPG", "d.png", "e"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in ["p", "q", "r", "s"] {
        File::create(right_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let state = AppState::new(left, right);
    assert_eq!(
        state
            .left
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec!["..", "docs", "a.txt", "b.jpg", "c.JPG", "d.png", "e"],
        "sanity: fixture must match F48.8's row layout exactly"
    );
    (left_dir, right_dir, state)
}

/// F48.8, example 1: cursor 2 (`a.txt`), Shift+click `d.png` (5): rows
/// 2-5 are marked and the cursor is on 5.
#[test]
fn f48_8_example_1_shift_click_marks_a_forward_range_and_moves_the_cursor() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 2;

    state.shift_click_row(Side::Left, 5);

    for row in 2..=5 {
        assert!(state.left.is_marked(row), "row {row} must be marked");
    }
    assert!(!state.left.is_marked(0));
    assert!(!state.left.is_marked(1));
    assert!(!state.left.is_marked(6));
    assert_eq!(state.left.cursor, 5);
}

/// F48.8, example 2: cursor 5, Shift+click `[docs]` (1): rows 1-5 are
/// marked, `[docs]` included, and the cursor is on 1.
#[test]
fn f48_8_example_2_shift_click_marks_a_backward_range_including_a_directory() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 5;

    state.shift_click_row(Side::Left, 1);

    assert!(!state.left.is_marked(0), "`[..]` must never be marked");
    for row in 1..=5 {
        assert!(state.left.is_marked(row), "row {row} must be marked");
    }
    assert!(!state.left.is_marked(6));
    assert_eq!(state.left.cursor, 1);
}

/// F48.8, example 3: cursor 0 (`[..]`), Shift+click `a.txt` (2): `[docs]`
/// and `a.txt` are marked, and `[..]` is not.
#[test]
fn f48_8_example_3_shift_click_from_the_parent_row_skips_it() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 0;

    state.shift_click_row(Side::Left, 2);

    assert!(!state.left.is_marked(0), "`[..]` must never be marked");
    assert!(state.left.is_marked(1), "[docs]");
    assert!(state.left.is_marked(2), "a.txt");
    assert_eq!(state.left.cursor, 2);
}

/// F48.8, example 4: cursor 2 with `b.jpg` already marked, Shift+click
/// `c.JPG` (4): `a.txt`, `b.jpg`, `c.JPG` are marked. `b.jpg` stays marked
/// (never toggled, Q277).
#[test]
fn f48_8_example_4_shift_click_keeps_an_existing_mark_inside_the_range() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.toggle_mark_at(3); // b.jpg marked beforehand
    state.left.cursor = 2;

    state.shift_click_row(Side::Left, 4);

    assert!(state.left.is_marked(2), "a.txt");
    assert!(state.left.is_marked(3), "b.jpg stays marked");
    assert!(state.left.is_marked(4), "c.JPG");
    assert!(!state.left.is_marked(0));
    assert!(!state.left.is_marked(1));
    assert!(!state.left.is_marked(5));
    assert!(!state.left.is_marked(6));
    assert_eq!(state.left.cursor, 4);
}

/// F48.8, example 5: cursor 2 with `e` marked, Shift+click `b.jpg` (3):
/// `a.txt` and `b.jpg` are marked, and `e` (outside the range) stays
/// marked.
#[test]
fn f48_8_example_5_shift_click_keeps_an_existing_mark_outside_the_range() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.toggle_mark_at(6); // e marked beforehand
    state.left.cursor = 2;

    state.shift_click_row(Side::Left, 3);

    assert!(state.left.is_marked(2), "a.txt");
    assert!(state.left.is_marked(3), "b.jpg");
    assert!(state.left.is_marked(6), "e stays marked");
    assert!(!state.left.is_marked(0));
    assert!(!state.left.is_marked(1));
    assert!(!state.left.is_marked(4));
    assert!(!state.left.is_marked(5));
    assert_eq!(state.left.cursor, 3);
}

/// F48.8, example 6: cursor 2, Shift+click `d.png` (5), then Shift+click
/// `b.jpg` (3): the first click marks rows 2-5 and the cursor lands on 5;
/// the second click marks rows 3-5 (already marked) and the cursor lands on
/// 3 - nothing is ever unmarked, and row 2 (outside the second range) stays
/// marked (F48.2's "the anchor is always the cursor row at the moment of
/// the click").
#[test]
fn f48_8_example_6_a_second_shift_click_extends_from_the_new_anchor_and_unmarks_nothing() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 2;

    state.shift_click_row(Side::Left, 5);
    assert_eq!(state.left.cursor, 5);
    for row in 2..=5 {
        assert!(state.left.is_marked(row), "row {row} after the first click");
    }

    state.shift_click_row(Side::Left, 3);

    assert_eq!(state.left.cursor, 3);
    for row in 2..=5 {
        assert!(
            state.left.is_marked(row),
            "row {row} must still be marked after the second click"
        );
    }
    assert!(!state.left.is_marked(0));
    assert!(!state.left.is_marked(1));
    assert!(!state.left.is_marked(6));
}

/// F48.8, example 7: cursor 3, Shift+click `b.jpg` (3) - the cursor row
/// itself - marks only that row.
#[test]
fn f48_8_example_7_shift_click_on_the_cursor_row_itself_marks_only_that_row() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 3;

    state.shift_click_row(Side::Left, 3);

    assert!(state.left.is_marked(3));
    for row in [0, 1, 2, 4, 5, 6] {
        assert!(!state.left.is_marked(row), "row {row} must stay unmarked");
    }
    assert_eq!(state.left.cursor, 3);
}

/// F48.8, example 8 / F48.3: the right panel is inactive with its cursor on
/// row 1. Shift+click its row 4: the right panel becomes active, its
/// cursor is on 4, and nothing is marked in either panel.
#[test]
fn f48_8_example_8_shift_click_on_the_inactive_panel_acts_like_a_plain_click() {
    let (_left, _right, mut state) = f48_example_state();
    state.right.cursor = 1;
    let left_cursor_before = state.left.cursor;
    assert_eq!(state.active, Side::Left, "sanity: left starts active");

    state.shift_click_row(Side::Right, 4);

    assert_eq!(
        state.active,
        Side::Right,
        "F48.3: Shift+click on the inactive panel activates it"
    );
    assert_eq!(state.right.cursor, 4);
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(
        state.left.summary().marked_files + state.left.summary().marked_dirs,
        0
    );
    assert_eq!(
        state.right.summary().marked_files + state.right.summary().marked_dirs,
        0,
        "F48.3: no marks change on the panel being activated"
    );
}

/// F48.5: in a share list, Shift+click acts as a plain click - the panel
/// becomes active and the cursor moves, but nothing can be marked.
#[test]
fn shift_click_row_in_a_share_list_acts_as_a_plain_click() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let row = row_named(&net.state, Side::Left, "private");

    net.state.shift_click_row(Side::Left, row);

    assert_eq!(net.state.active, Side::Left);
    assert_eq!(net.state.left.cursor, row);
    assert_eq!(
        net.state.left.summary().marked_files + net.state.left.summary().marked_dirs,
        0,
        "F48.5: nothing can be marked in a share list"
    );
}

/// F48.1/F7.4: `shift_click_row` ends whatever Shift sweep is in progress,
/// so a `Select*` command right after it starts a fresh sweep instead of
/// reusing the ended one's `s` - the same proof `click_row_ends_the_shift_
/// sweep_so_the_next_select_recomputes_s` gives for a plain click.
#[test]
fn shift_click_row_ends_the_shift_sweep_so_the_next_select_recomputes_s() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown); // sweep: s = true; marks a, cursor -> 2
    assert!(state.left.is_marked(1));

    // Shift+click on the active panel's own cursor row (b, row 2): F48.1's
    // "r == c" case marks just that row, on top of ending the sweep.
    state.shift_click_row(Side::Left, 2);
    assert!(state.left.is_marked(2), "sanity: the shift-click marked b");

    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(2),
        "shift_click_row must have ended the sweep, so this SelectDown \
         recomputes s fresh (row 2 is now marked, so s = false) instead of \
         reusing the previous sweep's s = true"
    );
}

/// F48.1/F8.11: `shift_click_row` on the active panel closes an open quick
/// search, like every other mouse click.
#[test]
fn shift_click_row_closes_an_open_quick_search() {
    let (_left, _right, mut state) = f48_example_state();
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some(), "sanity: the search opened");

    state.shift_click_row(Side::Left, 5);

    assert!(
        state.search.is_none(),
        "F8.11: a Shift+click must close an open quick search"
    );
}

/// F47.2/F47.6: a click on the empty area of the *inactive* panel activates
/// it, and leaves both panels' cursors and marks exactly as they were.
#[test]
fn click_background_on_the_inactive_panel_activates_it_without_moving_cursor_or_marks() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 2;
    state.left.toggle_mark_at(2); // a.txt marked, as in F47.6's example
    state.right.cursor = 1;
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right, "sanity: right is now active");

    state.click_background(Side::Left);

    assert_eq!(
        state.active,
        Side::Left,
        "F47.2: the empty-area click activates that panel"
    );
    assert_eq!(state.left.cursor, 2, "F47.2: the cursor never moves");
    assert!(state.left.is_marked(2), "F47.2: marks never change");
    assert_eq!(
        state.right.cursor, 1,
        "the other panel's cursor is unchanged"
    );
    assert_eq!(
        state.right.summary().marked_files + state.right.summary().marked_dirs,
        0
    );
}

/// F47.4/F47.6: a click on the empty area of the panel that is already
/// active leaves it active, closes an open quick search, and changes
/// nothing else.
#[test]
fn click_background_on_the_already_active_panel_closes_the_quick_search_and_changes_nothing_else() {
    let (_left, _right, mut state) = f48_example_state();
    state.left.cursor = 2;
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some(), "sanity: the search opened");
    let cursor_before = state.left.cursor;

    state.click_background(Side::Left);

    assert_eq!(
        state.active,
        Side::Left,
        "F47.4: already active, stays active"
    );
    assert!(
        state.search.is_none(),
        "F8.11: the empty-area click closes an open quick search"
    );
    assert_eq!(
        state.left.cursor, cursor_before,
        "F47.2: the cursor never moves"
    );
    assert_eq!(
        state.left.summary().marked_files + state.left.summary().marked_dirs,
        0
    );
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

/// F18.5's "If a drive has disappeared when its button is clicked, ... the
/// list is read again": `select_drive`'s failure path calls
/// `AppState::refresh_drives`, so `state.drives` ends up holding a fresh
/// `list_drives()` probe, not whatever (possibly stale) value it held
/// before the failed navigation. `state.drives` is deliberately seeded with
/// an obviously-fake value first, so a real refresh is directly observable
/// (it must end up exactly matching a fresh `list_drives()` call) rather
/// than indistinguishable from "left untouched".
#[test]
fn select_drive_with_a_nonexistent_root_refreshes_the_cached_drive_list() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let path_before = state.left.path.clone();
    state.drives = vec![PathBuf::from(r"Z:\this-is-not-a-real-drive\")];

    let missing = path_before.join("this-does-not-exist-anywhere");
    state.select_drive(Side::Left, missing);

    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "sanity: a failed navigation must show an error dialog"
    );
    assert_eq!(
        state.drives,
        commander::fs::list_drives(),
        "a failed drive navigation should re-probe the drive list (F18.5), \
         not leave the stale seeded value in place"
    );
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
    // entirely of punctuation/special characters is neither, so
    // `mkdir_ok_enabled` lets confirm attempt it. `"???"` contains
    // characters Windows rejects in a file name, so - as of T11, which
    // actually calls `ops::mkdir::create_directory` - the attempt surfaces
    // as an OS error (F2.6) and the dialog stays open, rather than closing.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: "???".to_string(),
        error: None,
    });
    state.confirm_dialog();
    match &state.dialog {
        Some(Dialog::MkDir { text, error }) => {
            assert_eq!(text, "???");
            assert!(
                error.is_some(),
                "the OS must reject this name (F2.6), keeping the dialog open with an error"
            );
        }
        other => panic!("expected the dialog to stay open as Dialog::MkDir, got {other:?}"),
    }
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

// ---- T11: F7 -> Dialog::MkDir wiring (F2) ----

#[test]
fn mkdir_command_prefills_from_a_file_cursor_without_extension() {
    // F2.1: cursor on a file prefills the name minus its extension (the same
    // split `Entry::display_name` uses for the Name column, F1.4).
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::MkDir);

    match &state.dialog {
        Some(Dialog::MkDir { text, error }) => {
            assert_eq!(text, "a");
            assert!(error.is_none());
        }
        other => panic!("expected Dialog::MkDir, got {other:?}"),
    }
}

#[test]
fn mkdir_command_prefills_from_a_directory_cursor_with_the_full_name() {
    // F2.1/F1.4: directories are never split into name/ext, so a directory
    // whose name itself contains a dot is prefilled whole.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub.dir")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "sub.dir")
        .expect("sub.dir listed");
    state.left.cursor = idx;

    state.dispatch(Command::MkDir);

    match &state.dialog {
        Some(Dialog::MkDir { text, .. }) => assert_eq!(text, "sub.dir"),
        other => panic!("expected Dialog::MkDir, got {other:?}"),
    }
}

#[test]
fn mkdir_command_on_parent_row_leaves_text_empty() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().join("sub")).expect("open sub");
    let parent_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "..")
        .expect("`..` present in a non-root directory");
    state.left.cursor = parent_idx;

    state.dispatch(Command::MkDir);

    match &state.dialog {
        Some(Dialog::MkDir { text, error }) => {
            assert!(text.is_empty());
            assert!(error.is_none());
        }
        other => panic!("expected Dialog::MkDir, got {other:?}"),
    }
}

#[test]
fn mkdir_command_on_an_empty_panel_leaves_text_empty() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.entries.clear();
    state.left.cursor = 0;

    state.dispatch(Command::MkDir);

    match &state.dialog {
        Some(Dialog::MkDir { text, .. }) => assert!(text.is_empty()),
        other => panic!("expected Dialog::MkDir, got {other:?}"),
    }
}

#[test]
fn mkdir_confirm_creates_the_directory_closes_dialog_and_focuses_it() {
    // F2.2: Enter/OK with a simple name creates it on disk, closes the
    // dialog, refreshes the panel and puts the cursor on `[newdir]`.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "newdir".to_string();
    }

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert!(left_dir.path().join("newdir").is_dir());
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "newdir")
        .expect("newdir listed after refresh");
    assert_eq!(state.left.cursor, idx, "cursor lands on the new directory");
}

#[test]
fn mkdir_confirm_with_a_nested_name_creates_all_components_and_focuses_the_first() {
    // F2.5: a relative name with separators creates every missing
    // intermediate directory, and the cursor goes to `[a]`.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: "a\\b\\c".to_string(),
        error: None,
    });

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert!(left_dir.path().join("a").join("b").join("c").is_dir());
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a")
        .expect("[a] listed after refresh");
    assert_eq!(state.left.cursor, idx);
}

#[test]
fn mkdir_confirm_with_an_existing_name_shows_the_error_and_keeps_the_dialog_open() {
    // F2.6: an already-existing name is rejected, the dialog stays open with
    // the error message, and nothing new is created.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("existing")).expect("pre-create dir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    state.dialog = Some(Dialog::MkDir {
        text: "existing".to_string(),
        error: None,
    });

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::MkDir { text, error }) => {
            assert_eq!(text, "existing", "the user's typed text is kept as-is");
            assert_eq!(error.as_deref(), Some("\"existing\" already exists"));
        }
        other => panic!("expected the dialog to stay open as Dialog::MkDir, got {other:?}"),
    }
    // `existing` is still just the directory it was; nothing new was
    // created (F2.6: "nothing" besides the pre-existing entries from
    // `two_panel_state()`: a.txt, b.txt, c.txt).
    assert!(left_dir.path().join("existing").is_dir());
    let mut names: Vec<_> = std::fs::read_dir(left_dir.path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            std::ffi::OsString::from("a.txt"),
            std::ffi::OsString::from("b.txt"),
            std::ffi::OsString::from("c.txt"),
            std::ffi::OsString::from("existing"),
        ]
    );
}

#[test]
fn mkdir_confirm_refreshes_both_panels_when_they_show_the_same_directory() {
    // F2.7: the inactive panel also refreshes if it shows the same directory
    // as the one the new directory was created in.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.right =
        PanelState::open(left_dir.path().to_path_buf()).expect("open right on left's path");
    state.dialog = Some(Dialog::MkDir {
        text: "shared".to_string(),
        error: None,
    });

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert!(
        state.left.entries.iter().any(|e| e.name == "shared"),
        "active panel must reflect the new directory"
    );
    assert!(
        state.right.entries.iter().any(|e| e.name == "shared"),
        "inactive panel showing the same path must also reflect the new directory"
    );
}

#[test]
fn mkdir_cancel_creates_nothing() {
    // F2.3: Esc/Cancel closes the dialog without touching the file system.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "shouldnotexist".to_string();
    }

    state.cancel_dialog();

    assert!(state.dialog.is_none());
    assert!(!left_dir.path().join("shouldnotexist").exists());
}

#[test]
fn mkdir_confirm_with_the_right_panel_active_creates_there_and_leaves_left_untouched() {
    // Symmetry check: `confirm_dialog`'s F2.2/F2.7 handling goes through
    // `self.active`/`self.active_panel_mut()` rather than hard-coding the
    // left panel, so the exact same behaviour already covered above for the
    // (default-active) left panel must also hold with the right panel
    // active.
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right);

    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "newdir".to_string();
    }
    let left_entries_before: Vec<String> =
        state.left.entries.iter().map(|e| e.name.clone()).collect();

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert!(right_dir.path().join("newdir").is_dir());
    assert!(
        !left_dir.path().join("newdir").is_dir(),
        "the directory must be created in the active (right) panel's path, not the left one"
    );
    let idx = state
        .right
        .entries
        .iter()
        .position(|e| e.name == "newdir")
        .expect("newdir listed after refresh");
    assert_eq!(state.right.cursor, idx, "cursor lands on the new directory");
    let left_entries_after: Vec<String> =
        state.left.entries.iter().map(|e| e.name.clone()).collect();
    assert_eq!(
        left_entries_after, left_entries_before,
        "the inactive (left) panel's own directory has nothing new to reflect"
    );
}

#[test]
fn mkdir_confirm_drops_a_failed_inactive_panel_refresh_and_still_succeeds() {
    // `confirm_dialog`'s doc comment: "The other (inactive) panel's refresh
    // is best-effort and its error is dropped; only the active panel's
    // failure is surfaced". Force the *inactive* panel's own refresh to fail
    // (its directory is removed from disk after it was opened, so
    // `PanelState::refresh` hits a real `ListError::Io`) and confirm that
    // this neither opens an error dialog nor blocks the active panel's
    // mkdir/refresh/focus from completing normally (F2.2/F2.7).
    let (left_dir, right_dir, mut state) = two_panel_state();
    // Left is active (default). Blow away the right (inactive) panel's
    // directory out from under it; `state.right` still holds the stale
    // listing from `two_panel_state()`, exactly like the existing
    // "*_deleted_out_from_under_the_cursor_*" tests above do for `enter`.
    std::fs::remove_dir_all(right_dir.path()).expect("remove right dir");

    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "newdir".to_string();
    }

    state.confirm_dialog();

    assert!(
        state.dialog.is_none(),
        "a failed *inactive* panel refresh must not surface as Dialog::Error"
    );
    assert!(left_dir.path().join("newdir").is_dir());
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "newdir")
        .expect("newdir listed after refresh on the active panel");
    assert_eq!(
        state.left.cursor, idx,
        "the active panel still gets its cursor placed on the new directory \
         even though the inactive panel's own refresh failed"
    );
}

/// A genuine Windows access-denied fixture (mirrors `tests/panel.rs`'s
/// `DenyReadGuard`, duplicated here since integration test binaries don't
/// share code): denies "list folder / read data" on `path` for the current
/// user account via `icacls`, restoring access when dropped (including on
/// panic). Crucially, `(RD)` only denies *reading*/listing `path`'s
/// contents - it does not deny adding a new subdirectory inside it (that's
/// `FILE_ADD_SUBDIRECTORY`, a different access right) - so
/// `std::fs::create_dir_all(path.join("newdir"))` still succeeds while
/// `std::fs::read_dir(path)` (and therefore `PanelState::refresh`) fails.
/// That gap is exactly what lets the test below force the "create succeeded,
/// then the active panel's own `refresh()` failed" branch of
/// `AppState::confirm_dialog` with a real filesystem, instead of only
/// reading the code.
#[cfg(windows)]
struct DenyReadGuard {
    path: PathBuf,
    username: String,
}

#[cfg(windows)]
impl DenyReadGuard {
    fn new(path: &Path) -> Self {
        let username = std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
        let status = ProcessCommand::new("icacls")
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
        // Best-effort, never panics (this can run during an unwind): restore
        // access so the `TempDir` behind `self.path` can actually clean up.
        let _ = ProcessCommand::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.username)
            .status();
    }
}

/// F2.2/F2.6 boundary, and the T11-review fix's "active panel's own refresh
/// fails after a successful create" branch of `confirm_dialog`: `(RD)`-deny
/// the active panel's own directory *before* confirming, so
/// `create_directory` still succeeds (it only needs write/add-subdirectory
/// access) but the subsequent `self.active_panel_mut().refresh()` genuinely
/// fails with a real `ListError::Io`, exactly like the reviewed scenario
/// ("the directory was just created successfully, but then refresh() fails,
/// e.g. because the panel's own path became unreadable in between"). Asserts
/// the dialog becomes `Dialog::Error` (not silently dropped, unlike the
/// inactive-panel case above) and that the new directory really was created
/// on disk despite the panel's in-memory listing not reflecting it.
#[cfg(windows)]
#[test]
fn mkdir_confirm_shows_error_dialog_when_active_panel_refresh_fails_after_a_successful_create() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "newdir".to_string();
    }
    let left_entries_before = state.left.entries.clone();
    let left_cursor_before = state.left.cursor;

    // Guard is declared after `left_dir` so it drops (restoring access,
    // letting the temp dir actually delete) before `left_dir` drops, even on
    // panic/early return.
    let _guard = DenyReadGuard::new(left_dir.path());

    state.confirm_dialog();

    assert!(
        left_dir.path().join("newdir").is_dir(),
        "create_directory itself must still have succeeded: (RD) only denies \
         reading/listing the directory, not adding a subdirectory to it"
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            // Review fix-up (finding 4): `refresh_side`'s local branch must
            // map `ListError` the same way `navigate`'s local branch does
            // (F1.11's `Cannot open "<path>": <reason>`), not `ListError`'s
            // own `Display` (`cannot read "<path>": <reason>`).
            let expected_prefix = format!("Cannot open \"{}\": ", left_dir.path().display());
            assert!(
                message.starts_with(&expected_prefix),
                "expected the message to start with {expected_prefix:?}, got {message:?}"
            );
        }
        other => panic!(
            "expected the active panel's failed refresh to surface as \
             Dialog::Error, got {other:?}"
        ),
    }
    // The in-memory listing couldn't be updated (that's *why* the dialog
    // became an error), so it's still whatever it was before `confirm_dialog`
    // ran - `focus_name` on a stale listing that doesn't contain "newdir" is
    // a harmless no-op, not a panic or a bogus cursor position.
    assert_eq!(state.left.entries, left_entries_before);
    assert_eq!(state.left.cursor, left_cursor_before);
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

// ---- T16: F5 -> Dialog::Transfer{Copy} wiring (F3.1-F3.4) ----

#[test]
fn copy_command_with_no_target_is_a_noop() {
    // F1.13/F3.1: cursor starts on row 0 (`..`, since these are non-root
    // temp directories) with nothing marked, so there is no target and F5
    // does nothing at all.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.left.entries[state.left.cursor].name, "..");

    state.dispatch(Command::Copy);

    assert!(state.dialog.is_none());
}

#[test]
fn copy_command_on_an_empty_panel_is_a_noop() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.entries.clear();
    state.left.cursor = 0;

    state.dispatch(Command::Copy);

    assert!(state.dialog.is_none());
}

#[test]
fn copy_command_prefills_a_single_file_target_with_the_other_panels_path_and_the_file_name() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Copy);

    let expected_text = right_dir
        .path()
        .join("a.txt")
        .to_string_lossy()
        .into_owned();
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(sources, &vec![state.left.path.join("a.txt")]);
            assert_eq!(text, &expected_text);
            assert!(error.is_none());
            assert_eq!(
                transfer_prompt(*kind, sources),
                "Copy \"a.txt\" to",
                "F3.1: one item -> `Copy \"<name>\" to`"
            );
            assert_eq!(transfer_title(*kind), "Copy");
            assert!(transfer_ok_enabled(text), "a real path is a usable target");
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

#[test]
fn copy_command_prefills_a_single_directory_target_with_the_other_panels_path_and_a_trailing_backslash(
) {
    let (left_dir, right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("subdir")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "subdir")
        .expect("subdir listed");
    state.left.cursor = idx;

    state.dispatch(Command::Copy);

    let mut expected_text = right_dir.path().to_string_lossy().into_owned();
    if !expected_text.ends_with('\\') {
        expected_text.push('\\');
    }
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(sources, &vec![left_dir.path().join("subdir")]);
            assert_eq!(
                text, &expected_text,
                "a single directory target does not get its name appended, unlike a single file"
            );
            assert!(error.is_none());
            assert_eq!(
                transfer_prompt(*kind, sources),
                "Copy \"subdir\" to",
                "F3.1's one-item wording applies to a single directory too"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

#[test]
fn copy_command_prefills_several_marked_items_with_the_other_panels_path_and_a_trailing_backslash()
{
    let (left_dir, right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);

    state.dispatch(Command::Copy);

    let mut expected_text = right_dir.path().to_string_lossy().into_owned();
    if !expected_text.ends_with('\\') {
        expected_text.push('\\');
    }
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Copy);
            let mut expected_sources =
                vec![left_dir.path().join("a.txt"), left_dir.path().join("b.txt")];
            let mut actual_sources = sources.clone();
            expected_sources.sort();
            actual_sources.sort();
            assert_eq!(actual_sources, expected_sources);
            assert_eq!(
                text, &expected_text,
                "several marked items are prefilled the same as a single directory"
            );
            assert!(error.is_none());
            assert_eq!(
                transfer_prompt(*kind, sources),
                "Copy 2 item(s) to",
                "F3.1: several items -> `Copy <N> item(s) to`"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

#[test]
fn copy_dialog_cancel_creates_nothing() {
    // F3.2: Esc/Cancel closes the dialog and nothing is copied.
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    state.cancel_dialog();

    assert!(state.dialog.is_none());
    assert!(
        !right_dir.path().join("a.txt").exists(),
        "cancelling must not copy anything"
    );
    assert!(
        state.ops.queued.is_empty(),
        "cancelling must not submit a job"
    );
    assert!(state.ops.running.is_none());
}

#[test]
fn copy_confirm_with_a_valid_target_closes_the_dialog_and_submits_a_job() {
    // F3.3/F3.5: a target that resolves and validates closes the dialog and
    // hands the operation to `AppState::submit_job` at once - `ops.queued`
    // already reflects the new job synchronously, before the worker thread
    // has even had a chance to pick it up.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);
    let expected_source = left_dir.path().join("a.txt");
    match &state.dialog {
        Some(Dialog::Transfer { sources, text, .. }) => {
            assert_eq!(sources, &vec![expected_source.clone()]);
            assert!(
                text.starts_with(&right_dir.path().to_string_lossy().into_owned()),
                "sanity: prefill targets the other panel"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    state.confirm_dialog();

    assert!(state.dialog.is_none(), "a valid target closes the dialog");
    assert_eq!(
        state.ops.queued.len(),
        1,
        "confirming a valid Copy target submits exactly one job"
    );
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Copy);
    assert_eq!(state.ops.queued[0].1.item_count(), 1);
}

#[test]
fn copy_confirm_onto_itself_keeps_the_dialog_open_with_an_error_and_submits_no_job() {
    // F3.4: rejected with an error message before any work starts, and the
    // dialog stays open. Puts the right panel on the exact same directory as
    // the (active) left panel, so F3.1's single-file prefill
    // (`<other path>\<file name>`) resolves right back onto the source
    // file's own current path.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.right =
        PanelState::open(left_dir.path().to_path_buf()).expect("open right on left's path");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(
                text,
                &left_dir.path().join("a.txt").to_string_lossy().into_owned(),
                "the user's typed/prefilled text is kept as-is"
            );
            assert_eq!(error.as_deref(), Some("Cannot copy a file onto itself"));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
}

#[test]
fn copy_confirm_does_nothing_while_the_target_text_is_empty_or_blank() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "   ".to_string();
    }
    state.confirm_dialog();

    assert!(
        state.dialog.is_some(),
        "an empty/whitespace-only target leaves OK/Enter a no-op, mirroring F2.4"
    );
    assert!(state.ops.queued.is_empty());
}

#[test]
fn copy_confirm_with_missing_target_directory_for_several_sources_keeps_the_dialog_open_with_an_error(
) {
    // F3.3: "`T` does not exist and there are several sources ->
    // `Target directory does not exist`", and F3.4: rejected before any work
    // starts, with the dialog staying open.
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);

    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    let missing_target = right_dir
        .path()
        .join("does-not-exist")
        .to_string_lossy()
        .into_owned();
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = missing_target;
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { error, .. }) => {
            assert_eq!(error.as_deref(), Some("Target directory does not exist"));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
    assert!(
        !right_dir.path().join("does-not-exist").exists(),
        "nothing must be created before the error is shown"
    );
}

#[test]
fn copy_confirm_a_directory_into_its_own_subdirectory_keeps_the_dialog_open_with_an_error() {
    // F3.4: "a directory copied into itself or one of its own subdirectories
    // -> `Cannot copy a directory into itself`". Marks `dir1` (which
    // contains `dir1\sub`) as the sole source and targets `dir1\sub`
    // directly, so `resolve_destination` resolves it as an existing
    // directory (`IntoDir`) before `validate` rejects it.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let dir1 = left_dir.path().join("dir1");
    let sub = dir1.join("sub");
    std::fs::create_dir_all(&sub).expect("mkdir -p dir1/sub");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "dir1")
        .expect("dir1 listed");
    state.left.cursor = idx;

    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = sub.to_string_lossy().into_owned();
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, &sub.to_string_lossy().into_owned());
            assert_eq!(
                error.as_deref(),
                Some("Cannot copy a directory into itself")
            );
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
}

#[test]
fn copy_confirm_with_the_right_panel_active_resolves_a_relative_target_against_the_right_panels_path(
) {
    // Every other F3.3 test above leaves the left panel active and uses an
    // absolute prefill, so a bug that always resolved the target against the
    // left panel's path (instead of the *active* one, per F3.3: "made
    // absolute relative to the active panel path") would slip past them.
    // Here the right panel is active and marks its own two files as sources,
    // and the (relative) target text `sub\` only exists as a directory under
    // the *right* panel's path, not the left one's - so this only resolves
    // (and queues a job) if `confirm_dialog` really reads `base` from the
    // active (right) panel.
    let (left_dir, right_dir, mut state) = two_panel_state();
    std::fs::create_dir(right_dir.path().join("sub")).expect("mkdir right/sub");
    assert!(
        !left_dir.path().join("sub").exists(),
        "sanity: `sub` must not exist under the left (inactive) panel's path"
    );
    state.active = Side::Right;
    let x_idx = state
        .right
        .entries
        .iter()
        .position(|e| e.name == "x.txt")
        .expect("x.txt listed");
    let y_idx = state
        .right
        .entries
        .iter()
        .position(|e| e.name == "y.txt")
        .expect("y.txt listed");
    state.right.toggle_mark_at(x_idx);
    state.right.toggle_mark_at(y_idx);

    state.dispatch(Command::Copy);
    match &state.dialog {
        Some(Dialog::Transfer { sources, .. }) => {
            let mut expected_sources = vec![
                right_dir.path().join("x.txt"),
                right_dir.path().join("y.txt"),
            ];
            let mut actual_sources = sources.clone();
            expected_sources.sort();
            actual_sources.sort();
            assert_eq!(
                actual_sources, expected_sources,
                "sanity: sources come from the active (right) panel"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "sub\\".to_string();
    }

    state.confirm_dialog();

    assert!(
        state.dialog.is_none(),
        "a relative target resolved against the active (right) panel's path is valid, \
         so the dialog closes with no error"
    );
    assert_eq!(
        state.ops.queued.len(),
        1,
        "confirming the valid relative target submits exactly one job"
    );
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Copy);
    assert_eq!(state.ops.queued[0].1.item_count(), 2);
}

// ---- T18: F6 -> Dialog::Transfer{Move} wiring (F4.1, F4.2, F4.7) ----

/// Polls `state.jobs` and applies every event via `state.on_job_events`
/// until a finished-job summary shows up in `state.ops.finished`, or
/// `timeout` elapses (in which case this panics with a clear message).
/// `commander::jobs::JobQueue` runs the actual job on its own worker thread,
/// so this is the real end-to-end path (F4.3-F4.7), not a stubbed-out run.
fn wait_for_job_to_finish(state: &mut AppState, timeout: Duration) {
    let start = Instant::now();
    loop {
        let events = state.jobs.poll();
        let had_events = !events.is_empty();
        state.on_job_events(events);
        if state.ops.finished.is_some() {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for the job to finish"
        );
        if !had_events {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn move_command_with_no_target_is_a_noop() {
    // F1.13/F4.1: cursor starts on row 0 (`..`, since these are non-root
    // temp directories) with nothing marked, so there is no target and F6
    // does nothing at all.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.left.entries[state.left.cursor].name, "..");

    state.dispatch(Command::Move);

    assert!(state.dialog.is_none());
}

#[test]
fn move_command_on_an_empty_panel_is_a_noop() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.entries.clear();
    state.left.cursor = 0;

    state.dispatch(Command::Move);

    assert!(state.dialog.is_none());
}

#[test]
fn move_command_prefills_a_single_file_target_with_the_other_panels_path_and_the_file_name() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Move);

    let expected_text = right_dir
        .path()
        .join("a.txt")
        .to_string_lossy()
        .into_owned();
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Move);
            assert_eq!(sources, &vec![state.left.path.join("a.txt")]);
            assert_eq!(
                text, &expected_text,
                "F4.1's prefill rule is identical to F3.1's"
            );
            assert!(error.is_none());
            assert_eq!(
                transfer_prompt(*kind, sources),
                "Rename/Move \"a.txt\" to",
                "F4.1: one item -> `Rename/Move \"<name>\" to`"
            );
            assert_eq!(transfer_title(*kind), "Move");
            assert!(transfer_ok_enabled(text), "a real path is a usable target");
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

#[test]
fn move_command_prefills_a_single_directory_target_with_the_other_panels_path_and_a_trailing_backslash(
) {
    let (left_dir, right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("subdir")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "subdir")
        .expect("subdir listed");
    state.left.cursor = idx;

    state.dispatch(Command::Move);

    let mut expected_text = right_dir.path().to_string_lossy().into_owned();
    if !expected_text.ends_with('\\') {
        expected_text.push('\\');
    }
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Move);
            assert_eq!(sources, &vec![left_dir.path().join("subdir")]);
            assert_eq!(
                text, &expected_text,
                "a single directory target does not get its name appended, unlike a single file"
            );
            assert!(error.is_none());
            assert_eq!(
                transfer_prompt(*kind, sources),
                "Rename/Move \"subdir\" to",
                "F4.1's one-item wording applies to a single directory too"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

#[test]
fn move_command_prefills_several_marked_items_with_the_other_panels_path_and_a_trailing_backslash()
{
    let (left_dir, right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);

    state.dispatch(Command::Move);

    let mut expected_text = right_dir.path().to_string_lossy().into_owned();
    if !expected_text.ends_with('\\') {
        expected_text.push('\\');
    }
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Move);
            let mut expected_sources =
                vec![left_dir.path().join("a.txt"), left_dir.path().join("b.txt")];
            let mut actual_sources = sources.clone();
            expected_sources.sort();
            actual_sources.sort();
            assert_eq!(actual_sources, expected_sources);
            assert_eq!(
                text, &expected_text,
                "several marked items are prefilled the same as a single directory"
            );
            assert!(error.is_none());
            assert_eq!(
                transfer_prompt(*kind, sources),
                "Move 2 item(s) to",
                "F4.1: several items -> `Move <N> item(s) to`"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

#[test]
fn move_dialog_cancel_creates_nothing() {
    // F4.2: Esc or Cancel closes the dialog without changes.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Move);
    assert!(state.dialog.is_some());

    state.cancel_dialog();

    assert!(state.dialog.is_none());
    assert!(
        left_dir.path().join("a.txt").exists(),
        "cancelling must leave the source untouched"
    );
    assert!(
        !right_dir.path().join("a.txt").exists(),
        "cancelling must not move anything"
    );
    assert!(
        state.ops.queued.is_empty(),
        "cancelling must not submit a job"
    );
    assert!(state.ops.running.is_none());
}

#[test]
fn move_confirm_with_a_valid_target_closes_the_dialog_and_submits_a_move_job() {
    // F4.1/F4.7-adjacent: a target that resolves and validates closes the
    // dialog and hands the operation to `AppState::submit_job` at once, with
    // `OpKind::Move` (not `OpKind::Copy`) recorded so `ui/ops_strip.rs` shows
    // "Moving"/"Move N item(s)" (T15's `JobMeta`) - `ops.queued` already
    // reflects this synchronously, before the worker thread has even had a
    // chance to pick it up.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Move);
    let expected_source = left_dir.path().join("a.txt");
    match &state.dialog {
        Some(Dialog::Transfer { sources, text, .. }) => {
            assert_eq!(sources, &vec![expected_source.clone()]);
            assert!(
                text.starts_with(&right_dir.path().to_string_lossy().into_owned()),
                "sanity: prefill targets the other panel"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    state.confirm_dialog();

    assert!(state.dialog.is_none(), "a valid target closes the dialog");
    assert_eq!(
        state.ops.queued.len(),
        1,
        "confirming a valid Move target submits exactly one job"
    );
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Move);
    assert_eq!(state.ops.queued[0].1.item_count(), 1);
}

#[test]
fn move_confirm_onto_itself_keeps_the_dialog_open_with_move_wording_and_submits_no_job() {
    // F4.2: rejected with an error message before any work starts, and the
    // dialog stays open, using "move" wording (not "copy"'s). Puts the right
    // panel on the exact same directory as the (active) left panel, so
    // F4.1's single-file prefill (`<other path>\<file name>`) resolves right
    // back onto the source file's own current path.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.right =
        PanelState::open(left_dir.path().to_path_buf()).expect("open right on left's path");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Move);
    assert!(state.dialog.is_some());

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(
                text,
                &left_dir.path().join("a.txt").to_string_lossy().into_owned(),
                "the user's typed/prefilled text is kept as-is"
            );
            assert_eq!(error.as_deref(), Some("Cannot move a file onto itself"));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
    assert!(
        left_dir.path().join("a.txt").exists(),
        "nothing must have been touched"
    );
}

#[test]
fn move_confirm_onto_its_own_path_via_rename_is_rejected() {
    // F4.2: "Moving an item onto its own path is rejected with `Cannot move
    // a file onto itself`" - here the target field is edited to the exact
    // same path the source already has (a no-op rename attempt through the
    // target field, resolving via `Destination::As` rather than
    // `IntoDir`, unlike the test above). This is already covered at the
    // `ops::validate` unit-test level (T13:
    // `move_onto_own_path_via_rename_is_rejected`); this confirms the
    // `AppState`-level wiring surfaces the same rejection rather than
    // silently no-op-succeeding.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Move);
    assert!(state.dialog.is_some());

    let same_path = left_dir.path().join("a.txt").to_string_lossy().into_owned();
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = same_path.clone();
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, &same_path);
            assert_eq!(error.as_deref(), Some("Cannot move a file onto itself"));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
    assert!(
        left_dir.path().join("a.txt").exists(),
        "nothing must have been touched"
    );
}

#[test]
fn move_confirm_with_missing_target_directory_for_several_sources_keeps_the_dialog_open_with_an_error(
) {
    // F4.2 (shared with F3.3): "`T` does not exist and there are several
    // sources -> `Target directory does not exist`", rejected before any
    // work starts, with the dialog staying open.
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);

    state.dispatch(Command::Move);
    assert!(state.dialog.is_some());

    let missing_target = right_dir
        .path()
        .join("does-not-exist")
        .to_string_lossy()
        .into_owned();
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = missing_target;
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { error, .. }) => {
            assert_eq!(error.as_deref(), Some("Target directory does not exist"));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
    assert!(
        !right_dir.path().join("does-not-exist").exists(),
        "nothing must be created before the error is shown"
    );
}

#[test]
fn move_confirm_a_directory_into_its_own_subdirectory_keeps_the_dialog_open_with_an_error() {
    // F4.2: "Moving a directory into itself is rejected", using
    // "Cannot move a directory into itself" (not copy's wording). Marks
    // `dir1` (which contains `dir1\sub`) as the sole source and targets
    // `dir1\sub` directly, so `resolve_destination` resolves it as an
    // existing directory (`IntoDir`) before `validate` rejects it.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let dir1 = left_dir.path().join("dir1");
    let sub = dir1.join("sub");
    std::fs::create_dir_all(&sub).expect("mkdir -p dir1/sub");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "dir1")
        .expect("dir1 listed");
    state.left.cursor = idx;

    state.dispatch(Command::Move);
    assert!(state.dialog.is_some());

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = sub.to_string_lossy().into_owned();
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, &sub.to_string_lossy().into_owned());
            assert_eq!(
                error.as_deref(),
                Some("Cannot move a directory into itself")
            );
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "an invalid target must not submit a job"
    );
    assert!(state.ops.running.is_none());
}

#[test]
fn move_confirm_with_a_valid_target_actually_moves_the_file_and_both_panels_refresh() {
    // F4.7: after the job, both panels refresh - the moved item vanishes
    // from the source panel and appears in the destination panel. Runs the
    // real `commander::jobs::JobQueue` worker thread end to end (via
    // `ops::mv::move_job`, T17's real function - not the test-only
    // `move_job_with_fallback_forced`), rather than stubbing the job out, so
    // this also confirms `Command::Move`/`confirm_dialog` are wired to a
    // function that actually moves bytes, not just that they submit
    // *something*.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Move);
    match &state.dialog {
        Some(Dialog::Transfer { kind, .. }) => assert_eq!(*kind, OpKind::Move),
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    state.confirm_dialog();
    assert!(state.dialog.is_none());
    assert_eq!(state.ops.queued.len(), 1);
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Move);

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        !left_dir.path().join("a.txt").exists(),
        "F4.7: the moved item vanishes from the source panel"
    );
    assert!(
        right_dir.path().join("a.txt").exists(),
        "F4.7: the moved item appears in the destination panel"
    );
    assert!(
        state.left.entries.iter().all(|e| e.name != "a.txt"),
        "F1.16/F4.7: the source (left) panel refreshes and no longer lists a.txt"
    );
    assert!(
        state.right.entries.iter().any(|e| e.name == "a.txt"),
        "F1.16/F4.7: the destination (right) panel refreshes and now lists a.txt"
    );
    assert!(
        state.ops.running.is_none(),
        "the job must have finished, not still be running"
    );
    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded");
    assert_eq!(
        finished.kind,
        OpKind::Move,
        "the strip's finished summary carries OpKind::Move, not Copy, for \"Moving\"/\"Move \
         finished\" wording"
    );
    assert!(
        finished.outcome.errors.is_empty(),
        "a clean move must report no errors: {:?}",
        finished.outcome.errors
    );
    assert!(
        finished
            .outcome
            .completed
            .contains(&left_dir.path().join("a.txt")),
        "the source path is recorded as completed"
    );
}

#[test]
fn move_confirm_does_nothing_while_the_target_text_is_empty_or_blank() {
    // F4.2 (shared with F2.4/F3.4's "OK disabled"/no-op rule): confirming
    // with a blank target must not submit a job or close the dialog. Mirrors
    // `copy_confirm_does_nothing_while_the_target_text_is_empty_or_blank`
    // above but through `Command::Move`/`OpKind::Move`, since
    // `confirm_dialog`'s `transfer_ok_enabled` early-return runs before the
    // `kind` match and a regression there could in principle affect one
    // `OpKind` and not the other.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Move);

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "   ".to_string();
    }
    state.confirm_dialog();

    assert!(
        state.dialog.is_some(),
        "an empty/whitespace-only target leaves OK/Enter a no-op, mirroring F2.4"
    );
    assert!(state.ops.queued.is_empty());
}

#[test]
fn move_confirm_with_the_right_panel_active_resolves_a_relative_target_against_the_right_panels_path(
) {
    // F4.2 (shared with F3.3's "made absolute relative to the active panel
    // path"): mirrors
    // `copy_confirm_with_the_right_panel_active_resolves_a_relative_target_against_the_right_panels_path`
    // above but for `Command::Move`, so a regression that always resolved
    // the target against the left panel's path (instead of the *active*
    // one) would not slip past just because every other Move test above
    // leaves the left panel active.
    let (left_dir, right_dir, mut state) = two_panel_state();
    std::fs::create_dir(right_dir.path().join("sub")).expect("mkdir right/sub");
    assert!(
        !left_dir.path().join("sub").exists(),
        "sanity: `sub` must not exist under the left (inactive) panel's path"
    );
    state.active = Side::Right;
    let x_idx = state
        .right
        .entries
        .iter()
        .position(|e| e.name == "x.txt")
        .expect("x.txt listed");
    let y_idx = state
        .right
        .entries
        .iter()
        .position(|e| e.name == "y.txt")
        .expect("y.txt listed");
    state.right.toggle_mark_at(x_idx);
    state.right.toggle_mark_at(y_idx);

    state.dispatch(Command::Move);
    match &state.dialog {
        Some(Dialog::Transfer { kind, sources, .. }) => {
            assert_eq!(*kind, OpKind::Move);
            let mut expected_sources = vec![
                right_dir.path().join("x.txt"),
                right_dir.path().join("y.txt"),
            ];
            let mut actual_sources = sources.clone();
            expected_sources.sort();
            actual_sources.sort();
            assert_eq!(
                actual_sources, expected_sources,
                "sanity: sources come from the active (right) panel"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "sub\\".to_string();
    }

    state.confirm_dialog();

    assert!(
        state.dialog.is_none(),
        "a relative target resolved against the active (right) panel's path is valid, \
         so the dialog closes with no error"
    );
    assert_eq!(
        state.ops.queued.len(),
        1,
        "confirming the valid relative target submits exactly one job"
    );
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Move);
    assert_eq!(state.ops.queued[0].1.item_count(), 2);
}

// ---- T20: F8/Delete -> Dialog::ConfirmDelete wiring (F5.1, F5.2, F5.5) ----

/// A [`Trasher`] used only by this file's F5 tests: records every path
/// passed to `trash()` (in a shared `Arc<Mutex<Vec<PathBuf>>>>`, so the test
/// can read them back after `delete_job` - which takes ownership of the
/// `Box<dyn Trasher>` - has run on the worker thread) and then genuinely
/// removes it from disk (a file via `remove_file`, a directory recursively
/// via `remove_dir_all`), so a panel's real `refresh()` afterwards actually
/// reflects the deletion (F5.5) - all without ever touching the real Windows
/// Recycle Bin, per DESIGN.md's "Delete" rule ("Tests must never send
/// anything to the real Recycle Bin"). `commander::ops::delete::SystemTrash`
/// is never named anywhere in this file for that same reason.
///
/// This mirrors `tests/delete.rs`'s own `FakeTrasher`, but that one lives in
/// a separate integration-test binary (`tests/*.rs` files don't share code
/// with each other without a `tests/support/mod.rs`-style helper module,
/// which doesn't exist here), and only records paths - it never touches the
/// filesystem, since T19's tests only need to prove `trash()` was called
/// correctly, not that a panel listing changed. A local, lighter copy here
/// (that *does* touch a real tempdir, since that's exactly what this file's
/// F5.5 test needs to prove) is the cleanest fit for this file's existing
/// "drive `AppState` against real tempfile directories" style, rather than
/// reaching for a shared test-support crate for one small struct.
struct FakeTrasher {
    calls: FakeTrasherCalls,
    /// Paths this fake should fail for instead of actually removing (F5.4,
    /// used by [`fake_trasher_factory_failing_for`] below) - mirrors
    /// `tests/delete.rs`'s own `FakeTrasher::fail_for` field, kept empty
    /// (never failing) by [`fake_trasher_factory`] so every existing test
    /// using that factory is unaffected.
    fail_for: Vec<PathBuf>,
}

impl Trasher for FakeTrasher {
    fn trash(&self, path: &std::path::Path) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(path.to_path_buf());
        if self.fail_for.contains(&path.to_path_buf()) {
            // F5.4: a per-item failure leaves the item on disk, exactly like
            // a real locked-file `trash()` failure would.
            return Err(format!("simulated failure for {}", path.display()));
        }
        if path.is_dir() {
            std::fs::remove_dir_all(path).map_err(|e| e.to_string())
        } else {
            std::fs::remove_file(path).map_err(|e| e.to_string())
        }
    }
}

/// The paths [`FakeTrasher`] has recorded so far, shared between the
/// `state.trasher_factory` closure [`fake_trasher_factory`] builds (which
/// clones this into each `FakeTrasher` it constructs) and the test that
/// reads it back afterwards.
type FakeTrasherCalls = Arc<Mutex<Vec<PathBuf>>>;

/// Builds a `state.trasher_factory`-compatible closure backed by
/// [`FakeTrasher`], plus a shared handle to read back every path it was
/// asked to trash - the one thing each test actually needs to plug in and
/// then assert against, without repeating `FakeTrasher`'s own construction
/// at every call site.
fn fake_trasher_factory() -> (FakeTrasherCalls, Box<dyn Fn() -> Box<dyn Trasher>>) {
    fake_trasher_factory_failing_for(Vec::new())
}

/// Like [`fake_trasher_factory`], but the resulting [`FakeTrasher`] fails
/// (per F5.4, leaving the item on disk) for every path in `fail_for`
/// instead of removing it - used to prove that a real submitted delete job,
/// wired all the way through `AppState::confirm_dialog` (T20), still
/// finishes with the other items deleted and the failure recorded (F5.4
/// exercised through the same path as F5.5, not just at T19's lower
/// `ops::delete` level, which `tests/delete.rs` already covers).
fn fake_trasher_factory_failing_for(
    fail_for: Vec<PathBuf>,
) -> (FakeTrasherCalls, Box<dyn Fn() -> Box<dyn Trasher>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_for_factory = calls.clone();
    let factory: Box<dyn Fn() -> Box<dyn Trasher>> = Box::new(move || {
        Box::new(FakeTrasher {
            calls: calls_for_factory.clone(),
            fail_for: fail_for.clone(),
        }) as Box<dyn Trasher>
    });
    (calls, factory)
}

#[test]
fn delete_command_with_no_target_is_a_noop() {
    // F1.13/F5.1: cursor starts on row 0 (`..`), so there is no target and
    // F8/Delete does nothing at all.
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.left.entries[state.left.cursor].name, "..");

    state.dispatch(Command::Delete);

    assert!(state.dialog.is_none());
}

#[test]
fn delete_command_on_an_empty_panel_is_a_noop() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.entries.clear();
    state.left.cursor = 0;

    state.dispatch(Command::Delete);

    assert!(state.dialog.is_none());
}

#[test]
fn delete_command_opens_confirm_dialog_with_the_right_sources_and_wording_for_a_single_file() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Delete);

    match &state.dialog {
        Some(Dialog::ConfirmDelete {
            sources,
            message,
            permanent,
        }) => {
            assert_eq!(sources, &vec![left_dir.path().join("a.txt")]);
            assert_eq!(
                message,
                "Do you really want to move the selected file a.txt to the recycle bin?"
            );
            assert!(!permanent, "a local folder's delete must not be permanent");
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
}

#[test]
fn delete_command_opens_confirm_dialog_with_directory_wording_for_a_single_directory() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("subdir")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "subdir")
        .expect("subdir listed");
    state.left.cursor = idx;

    state.dispatch(Command::Delete);

    match &state.dialog {
        Some(Dialog::ConfirmDelete {
            sources,
            message,
            permanent,
        }) => {
            assert_eq!(sources, &vec![left_dir.path().join("subdir")]);
            assert_eq!(
                message,
                "Do you really want to move the selected directory subdir to the recycle bin?"
            );
            assert!(!permanent, "a local folder's delete must not be permanent");
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
}

#[test]
fn delete_command_opens_confirm_dialog_with_several_items_wording_for_marked_items() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);

    state.dispatch(Command::Delete);

    match &state.dialog {
        Some(Dialog::ConfirmDelete {
            sources,
            message,
            permanent,
        }) => {
            let mut expected = vec![left_dir.path().join("a.txt"), left_dir.path().join("b.txt")];
            let mut actual = sources.clone();
            expected.sort();
            actual.sort();
            assert_eq!(actual, expected);
            assert_eq!(
                message,
                "Do you really want to move the 2 selected items to the recycle bin?"
            );
            assert!(!permanent, "a local folder's delete must not be permanent");
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
}

#[test]
fn delete_dialog_cancel_or_esc_closes_without_deleting_anything() {
    // F5.2: No, Cancel or Esc closes the dialog and nothing is deleted -
    // `ui/dialogs.rs`'s `confirm_modal` already maps both No and Cancel to
    // `DialogOutcome::Cancel` (Q10: "No and Cancel act the same"), and
    // `ui/mod.rs` maps Esc to the same `AppState::cancel_dialog()` call this
    // test drives directly, so one call covers all three.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let (calls, factory) = fake_trasher_factory();
    state.trasher_factory = factory;
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Delete);
    assert!(state.dialog.is_some());

    state.cancel_dialog();

    assert!(state.dialog.is_none());
    assert!(
        left_dir.path().join("a.txt").exists(),
        "cancelling must not delete anything"
    );
    assert!(
        state.ops.queued.is_empty(),
        "cancelling must not submit a job"
    );
    assert!(state.ops.running.is_none());
    assert!(
        calls.lock().unwrap_or_else(|p| p.into_inner()).is_empty(),
        "the trasher must never have been called"
    );
}

#[test]
fn delete_confirm_with_a_single_file_deletes_it_and_both_panels_refresh() {
    // F5.5: after the job, both panels refresh; the deleted item is gone
    // from the source panel's listing. Runs the real
    // `commander::jobs::JobQueue` worker thread end to end (via
    // `ops::delete::delete_job`, T19's real function), through the fake
    // trasher injected via `state.trasher_factory` - never the real Recycle
    // Bin.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let (calls, factory) = fake_trasher_factory();
    state.trasher_factory = factory;
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Delete);
    match &state.dialog {
        Some(Dialog::ConfirmDelete { .. }) => {}
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }

    // Written after the panels were listed, so only a real refresh (F5.5)
    // picks it up - proves *both* panels actually refresh, not just that the
    // deleted item vanishes from the left one.
    std::fs::write(right_dir.path().join("new.txt"), b"z").expect("write new.txt");

    state.confirm_dialog();
    assert!(state.dialog.is_none());
    assert_eq!(state.ops.queued.len(), 1);
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Delete);

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        !left_dir.path().join("a.txt").exists(),
        "F5.5/F5.3: the item is genuinely gone from disk"
    );
    assert!(
        state.left.entries.iter().all(|e| e.name != "a.txt"),
        "F1.16/F5.5: the source panel refreshes and no longer lists a.txt"
    );
    assert!(
        state.right.entries.iter().any(|e| e.name == "new.txt"),
        "F5.5: the other panel also refreshes"
    );
    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded");
    assert_eq!(finished.kind, OpKind::Delete);
    assert!(
        finished.outcome.errors.is_empty(),
        "a clean delete must report no errors: {:?}",
        finished.outcome.errors
    );
    assert!(finished
        .outcome
        .completed
        .contains(&left_dir.path().join("a.txt")));
    assert_eq!(
        *calls.lock().unwrap_or_else(|p| p.into_inner()),
        vec![left_dir.path().join("a.txt")],
        "the fake trasher must have been called with exactly this source"
    );
}

#[test]
fn delete_confirm_with_a_directory_recursively_deletes_it_via_one_trasher_call() {
    // F5.3: "Each target (a file, or a directory with all its contents) goes
    // to the Windows Recycle Bin" - via a single `Trasher::trash` call for
    // the directory itself (T19), which this fake simulates with
    // `remove_dir_all`.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("subdir")).expect("mkdir");
    std::fs::write(left_dir.path().join("subdir").join("inside.txt"), b"x")
        .expect("write inside.txt");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "subdir")
        .expect("subdir listed");
    state.left.cursor = idx;

    let (calls, factory) = fake_trasher_factory();
    state.trasher_factory = factory;

    state.dispatch(Command::Delete);
    state.confirm_dialog();
    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        !left_dir.path().join("subdir").exists(),
        "the directory and its contents are gone"
    );
    assert!(state.left.entries.iter().all(|e| e.name != "subdir"));
    assert_eq!(
        *calls.lock().unwrap_or_else(|p| p.into_inner()),
        vec![left_dir.path().join("subdir")],
        "exactly one trasher call for the directory itself, not its contents"
    );
}

#[test]
fn delete_confirm_with_one_item_failing_still_deletes_the_others_and_records_the_failure() {
    // F5.4 exercised through the same T20 wiring F5.5 uses (not just at
    // T19's lower `ops::delete` level, which `tests/delete.rs` already
    // covers on its own): a delete job submitted via
    // `AppState::confirm_dialog` where one of several marked items' `trash()`
    // call fails must still finish, with the other items actually deleted
    // and both panels refreshed to match, and the failure recorded in
    // `state.ops.finished`.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let a_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    let c_idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "c.txt")
        .expect("c.txt listed");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(c_idx);

    let (calls, factory) = fake_trasher_factory_failing_for(vec![left_dir.path().join("b.txt")]);
    state.trasher_factory = factory;

    state.dispatch(Command::Delete);
    assert!(state.dialog.is_some());
    state.confirm_dialog();
    assert!(state.dialog.is_none());

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        !left_dir.path().join("a.txt").exists(),
        "a.txt must still be deleted despite b.txt's failure"
    );
    assert!(
        !left_dir.path().join("c.txt").exists(),
        "c.txt must still be deleted despite b.txt's failure"
    );
    assert!(
        left_dir.path().join("b.txt").exists(),
        "b.txt's trash() call failed, so it must remain on disk"
    );

    // F5.5: the panel refreshes to match - the two deleted items are gone
    // from the listing, but the one that failed is still there.
    assert!(state.left.entries.iter().all(|e| e.name != "a.txt"));
    assert!(state.left.entries.iter().all(|e| e.name != "c.txt"));
    assert!(state.left.entries.iter().any(|e| e.name == "b.txt"));

    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded");
    assert_eq!(finished.kind, OpKind::Delete);
    assert!(!finished.outcome.cancelled);
    let mut completed = finished.outcome.completed.clone();
    completed.sort();
    assert_eq!(
        completed,
        vec![left_dir.path().join("a.txt"), left_dir.path().join("c.txt")],
        "F5.4: the other items still complete despite one failing"
    );
    assert_eq!(
        finished.outcome.errors.len(),
        1,
        "exactly one per-item failure must be recorded: {:?}",
        finished.outcome.errors
    );
    let (err_path, err_message) = &finished.outcome.errors[0];
    assert_eq!(err_path, &left_dir.path().join("b.txt"));
    assert!(
        err_message.contains("b.txt"),
        "the per-item error should be reported like F3.10, i.e. identify the \
         failing item: {err_message:?}"
    );

    let mut recorded = calls.lock().unwrap_or_else(|p| p.into_inner()).clone();
    recorded.sort();
    assert_eq!(
        recorded,
        vec![
            left_dir.path().join("a.txt"),
            left_dir.path().join("b.txt"),
            left_dir.path().join("c.txt"),
        ],
        "every marked item, including the one that fails, is still attempted"
    );
}

#[test]
fn delete_confirm_with_the_default_trasher_factory_records_a_per_item_refusal_error() {
    // The reviewed safety fix (`AppState::new`'s `trasher_factory` defaults
    // to `NoTrasher`, never `SystemTrash`): this proves that refusal isn't
    // just a property of the bare factory function in isolation (see
    // `default_trasher_factory_refuses_instead_of_using_system_trash` in
    // `src/app.rs`'s own unit tests), but that a real delete job submitted
    // through `AppState::confirm_dialog` - without overriding
    // `state.trasher_factory` with a fake, exactly what a test author who
    // forgot to do so would end up with - fails loudly with a per-item
    // `JobOutcome` error instead of silently touching the real Recycle Bin,
    // and leaves the file on disk.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Delete);
    assert!(state.dialog.is_some());
    state.confirm_dialog();
    assert!(state.dialog.is_none());

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        left_dir.path().join("a.txt").exists(),
        "the default trasher_factory must refuse, never actually deleting anything"
    );
    assert!(
        state.left.entries.iter().any(|e| e.name == "a.txt"),
        "a.txt must still be listed after the refused job's F5.5 refresh"
    );

    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded even though every item failed");
    assert_eq!(finished.kind, OpKind::Delete);
    assert!(!finished.outcome.cancelled);
    assert!(
        finished.outcome.completed.is_empty(),
        "nothing should have completed: {:?}",
        finished.outcome.completed
    );
    assert_eq!(finished.outcome.errors.len(), 1);
    let (err_path, err_message) = &finished.outcome.errors[0];
    assert_eq!(err_path, &left_dir.path().join("a.txt"));
    assert_eq!(
        err_message, "no trasher configured",
        "must surface NoTrasher's own refusal message as the per-item error"
    );
}

// ---- T22 (F6): AppState::settings/settings_location, SettingsDraft,
// settings_window, Command::OpenSettings (T34: moved out of Dialog) ------

/// F6.3: `Command::OpenSettings` opens the Settings window
/// (`settings_window`) with a draft copy of the current settings; editing
/// the draft and then cancelling leaves `AppState::settings` (and the closed
/// window) exactly as they were.
#[test]
fn open_settings_opens_dialog_with_a_draft_and_cancel_leaves_settings_unchanged() {
    let (_left, _right, mut state) = two_panel_state();
    let original = state.settings.clone();
    assert_eq!(
        original.quick_search.mode,
        MatchMode::Prefix,
        "F6.10: the default mode is Prefix"
    );

    state.dispatch(Command::OpenSettings);
    match &state.settings_window {
        Some(draft) => assert_eq!(draft.settings, original),
        None => panic!("expected settings_window to be open"),
    }

    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.quick_search.mode = MatchMode::Regex;
    }

    state.cancel_settings();

    assert!(
        state.settings_window.is_none(),
        "Cancel must close the dialog"
    );
    assert_eq!(
        state.settings, original,
        "F6.3: after Cancel, the current settings must be exactly as they were \
         before the dialog opened"
    );
}

/// F10.2: the Settings window is not modal - while `settings_window` is
/// `Some`, the main window works exactly as it does when Settings is closed.
/// `Command::CursorDown` still moves the panel cursor, and `Command::MkDir`
/// still opens `Dialog::MkDir` (F7's `dispatch`-level dialog guard only ever
/// looks at `state.dialog`, never `settings_window`).
#[test]
fn f10_2_main_window_keeps_working_while_settings_window_is_open() {
    let (_left, _right, mut state) = two_panel_state();
    state.dispatch(Command::OpenSettings);
    assert!(state.settings_window.is_some());
    assert!(
        state.dialog.is_none(),
        "F10: opening Settings must not touch the modal dialog slot"
    );

    let cursor_before = state.left.cursor;
    state.dispatch(Command::CursorDown);
    assert_eq!(
        state.left.cursor,
        cursor_before + 1,
        "F10.2: the main window's panels keep taking keyboard input while \
         Settings is open"
    );

    state.dispatch(Command::MkDir);
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "F10.2: F7 (Create directory) still works while Settings is open"
    );
    assert!(
        state.settings_window.is_some(),
        "F10.2: opening a modal dialog in the main window must not close \
         the non-modal Settings window"
    );
}

/// F10.3: there is at most one Settings window. Opening Settings again while
/// it is open keeps its draft (unsaved edits) and asks the UI to bring it to
/// front via `settings_focus_request`, instead of replacing it with a fresh
/// draft.
#[test]
fn f10_3_opening_settings_again_keeps_the_draft_and_requests_focus() {
    let (_left, _right, mut state) = two_panel_state();
    state.dispatch(Command::OpenSettings);
    assert!(!state.settings_focus_request);

    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    let draft_before: Box<SettingsDraft> = match &state.settings_window {
        Some(draft) => draft.clone(),
        None => panic!("expected settings_window to be open"),
    };

    state.dispatch(Command::OpenSettings);

    match &state.settings_window {
        Some(draft) => assert_eq!(
            *draft, draft_before,
            "F10.3: a second OpenSettings must keep the previously-edited draft"
        ),
        None => panic!("expected settings_window to still be open"),
    }
    assert!(
        state.settings_focus_request,
        "F10.3: a second OpenSettings must set settings_focus_request"
    );
}

/// F6.11: "jobs keep running and the operations strip keeps updating (F3.5)"
/// while the Settings window is open - a real background job (submitted
/// *before* Settings was opened) still runs to completion and its progress
/// still folds into `state.ops` via `on_job_events` the same way it would
/// with no window open at all; `settings_window` staying open throughout
/// (finishing a job never touches it) is exactly what lets the window and
/// the job progress side by side.
#[test]
fn job_keeps_running_and_ops_strip_keeps_updating_while_settings_dialog_is_open() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    // Submit a real Copy job while no dialog is open (F6.11 only promises
    // jobs already running keep going - `dispatch` is otherwise a no-op
    // while any dialog, including Settings, is open).
    state.dispatch(Command::Copy);
    state.confirm_dialog();
    assert!(state.dialog.is_none(), "sanity: the Transfer dialog closed");
    assert_eq!(
        state.ops.queued.len(),
        1,
        "sanity: confirming Copy submitted exactly one job"
    );

    // Now open Settings. F6.1's "while another dialog is open, neither opens
    // Settings" doesn't apply here since no dialog was open.
    state.dispatch(Command::OpenSettings);
    assert!(
        state.settings_window.is_some(),
        "sanity: Settings opened with no other dialog in the way"
    );

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        state.settings_window.is_some(),
        "F6.11: the Settings dialog must still be open - a job finishing \
         must not touch it"
    );
    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("F6.11: the ops strip must still record the finished job");
    assert_eq!(finished.kind, OpKind::Copy);
    assert!(!finished.outcome.cancelled);
    assert_eq!(
        finished.outcome.completed,
        vec![left_dir.path().join("a.txt")]
    );
    assert!(
        right_dir.path().join("a.txt").exists(),
        "F6.11: the job must actually keep running (and complete the copy) \
         while Settings is open"
    );
}

/// F6.6: an invalid (unparsable) settings file at startup must produce the
/// exact F6.6 error wording. `main.rs` is the only place that actually calls
/// `settings::load_from` for real (DESIGN.md section 5.2 "Settings file"),
/// and its startup-loading sequence is inline in `fn main` rather than a
/// separately callable/testable helper, so this test cannot drive that
/// wiring end-to-end without either running the real (GUI-opening) binary or
/// restructuring `main.rs` - neither of which is a test-only change. What it
/// *can* do, and does, is pin down the two pieces `main.rs` combines:
/// `settings::load_from` actually classifying this file as `Invalid` with a
/// given reason, and `settings_load_error_message` turning `(path, reason)`
/// into the exact F6.6 wording `main.rs` puts in `Dialog::Error`. Full
/// end-to-end coverage of `main.rs`'s startup wiring is deferred until T31,
/// which factors that startup loading into a testable helper (per DESIGN.md
/// T31/T22) - that helper should be tested directly once it exists.
#[test]
fn invalid_settings_file_at_startup_produces_the_f6_6_error_dialog() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.toml");
    std::fs::write(&path, "quick_search.mode = \"bogus\"\n").expect("write invalid settings");

    let reason = match settings::load_from(&path) {
        LoadOutcome::Invalid { reason } => reason,
        other => panic!("expected Invalid, got {other:?}"),
    };
    let message = settings_load_error_message(&path, &reason);
    assert_eq!(
        message,
        format!(
            "Settings file \"{}\" could not be read ({reason}). Default settings are used; \
             the file will be overwritten when you save settings.",
            path.display()
        )
    );
}

/// F6.7: OK with a `settings_location` whose save fails (here: a directory
/// already sits at the settings file's path, so `save_to`'s rename step
/// fails - the same technique `tests/settings.rs`'s `save_to` failure tests
/// use) still applies the new settings for this session, and shows the
/// save-failure Error dialog instead of the (now-closed) Settings dialog.
#[test]
fn confirm_settings_applies_for_the_session_even_when_save_fails() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(settings_dir.path().join("settings.toml"))
        .expect("create a directory at the settings file's path");
    state.settings_location = Some(SettingsLocation::in_app_dir(
        settings_dir.path().to_path_buf(),
    ));

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.quick_search.mode = MatchMode::Substring;
    }

    state.confirm_settings();

    assert_eq!(
        state.settings.quick_search.mode,
        MatchMode::Substring,
        "F6.7: a save failure still applies the new settings for this session"
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => assert!(
            message.starts_with("Settings could not be saved: "),
            "unexpected message: {message:?}"
        ),
        other => panic!("expected the F6.7 Error dialog, got {other:?}"),
    }
}

/// F10.6: an error `confirm_settings` would otherwise show at once (F6.7's
/// save-failure wording) waits instead while a modal dialog (here
/// `Dialog::MkDir`, opened - per F10.2/F10.7 - while the Settings window is
/// still open) is occupying `dialog`, and only appears once that dialog is
/// closed. A second queued error (produced the same way, with
/// `settings_location` then cleared for a different, F6.9-worded failure)
/// appears right after the first, in the order the two OKs happened - not
/// replacing it and not appearing out of order.
#[test]
fn f10_6_settings_ok_errors_queue_behind_an_open_modal_dialog_and_appear_in_order() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(settings_dir.path().join("settings.toml"))
        .expect("create a directory at the settings file's path");
    state.settings_location = Some(SettingsLocation::in_app_dir(
        settings_dir.path().to_path_buf(),
    ));

    // Settings opens first (no modal dialog is open yet), then F7 (Create
    // directory) opens a modal dialog on top of it - F10.2/F10.7: the
    // Settings window never blocks a modal dialog from opening.
    state.dispatch(Command::OpenSettings);
    assert!(state.settings_window.is_some(), "sanity");
    state.dispatch(Command::MkDir);
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "sanity: F10.2 lets MkDir open while Settings is open"
    );

    // First OK: the save fails (F6.7 wording). Since `dialog` is occupied by
    // `Dialog::MkDir`, the error must queue instead of replacing it.
    state.confirm_settings();
    assert!(
        state.settings_window.is_none(),
        "confirm_settings always closes the Settings window, even on a \
         save failure"
    );
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "F10.6: the queued error must not replace the open MkDir dialog"
    );

    // Settings is reopened directly (dispatching OpenSettings would be
    // ignored per F10.7, since `Dialog::MkDir` is still open) and OK'd again
    // with no settings location at all this time, queuing a second,
    // differently-worded (F6.9) error behind the first.
    state.settings_window = Some(Box::new(SettingsDraft {
        settings: state.settings.clone(),
        selected: state.settings.theme.active_sel(),
        folder_text: String::new(),
        error: None,
        tab: SettingsTab::General,
    }));
    state.settings_location = None;
    state.confirm_settings();
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "F10.6: a second queued error must still not replace the open \
         MkDir dialog"
    );

    // Closing MkDir must open the oldest queued error (F6.7's save-failure
    // wording), not the second (F6.9) one.
    state.cancel_dialog();
    let first_message = match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert!(
                message.starts_with("Settings could not be saved: "),
                "unexpected first message: {message:?}"
            );
            message.clone()
        }
        other => panic!("expected the first queued Error dialog, got {other:?}"),
    };

    // Closing that error must open the second queued one right after, in
    // order - not leave `dialog` empty and not skip it.
    state.cancel_dialog();
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message, "Settings could not be saved: no settings file location is configured",
                "the second queued error must be the F6.9-worded one, distinct \
                 from the first"
            );
            assert_ne!(
                message, &first_message,
                "the two queued errors must be shown in order, not the same one twice"
            );
        }
        other => panic!("expected the second queued Error dialog, got {other:?}"),
    }

    // No more queued errors left.
    state.cancel_dialog();
    assert!(
        state.dialog.is_none(),
        "no further errors should be queued after the two"
    );
}

/// F10.6/5.4 "Errors from windows": "Whenever `confirm_dialog` or
/// `cancel_dialog` leaves `dialog == None`, the oldest pending error is
/// opened" names *both* entry points. The `f10_6_...` test above only drives
/// this through `cancel_dialog` (MkDir's Esc/Cancel path); this test drives
/// the other one, `confirm_dialog`, using `Dialog::Error`'s own OK arm
/// (`Some(Dialog::Error { .. }) => self.dialog = None`) so a currently-shown
/// error being dismissed with OK still reveals the next queued one
/// immediately after, in order - not just leaving `dialog` empty until
/// something else happens to touch it.
#[test]
fn f10_6_confirm_dialog_also_opens_the_next_pending_error() {
    let (_left, _right, mut state) = two_panel_state();

    // An `Error` dialog already occupies `dialog`, so `show_error` queues
    // both messages behind it rather than replacing it (5.4: "Otherwise it
    // pushes to pending_errors").
    state.dialog = Some(Dialog::Error {
        message: "first".to_string(),
    });
    state.show_error("second".to_string());
    state.show_error("third".to_string());
    assert!(
        matches!(&state.dialog, Some(Dialog::Error { message }) if message == "first"),
        "queuing behind an open dialog must not replace it"
    );

    // OK on "first" (confirm_dialog's `Dialog::Error` arm) must reveal
    // "second" at once, not leave `dialog` empty.
    state.confirm_dialog();
    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, "second"),
        other => panic!("expected confirm_dialog to open the next queued error, got {other:?}"),
    }

    // OK on "second" must reveal "third" next, still in order.
    state.confirm_dialog();
    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, "third"),
        other => panic!("expected confirm_dialog to open the last queued error, got {other:?}"),
    }

    // OK on "third" leaves nothing queued.
    state.confirm_dialog();
    assert!(
        state.dialog.is_none(),
        "no further errors should be queued after the three"
    );
}

/// F6.9: OK with no `settings_location` at all (F6.9: `AppState` built by
/// tests has no settings location, `APPDATA` unset in the real app) still
/// applies the new settings for this session and shows the exact F6.9/F6.7
/// error wording (`"no settings file location is configured"` as the
/// reason).
#[test]
fn confirm_settings_with_no_location_applies_for_the_session_and_shows_the_f6_9_error() {
    let (_left, _right, mut state) = two_panel_state();
    assert!(
        state.settings_location.is_none(),
        "AppState::new/new_with_repaint must leave settings_location at None"
    );

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.quick_search.mode = MatchMode::Regex;
    }

    state.confirm_settings();

    assert_eq!(
        state.settings.quick_search.mode,
        MatchMode::Regex,
        "F6.9: OK applies the settings even though there is nowhere to save"
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(
            message,
            "Settings could not be saved: no settings file location is configured"
        ),
        other => panic!("expected the F6.9 Error dialog, got {other:?}"),
    }
}

/// The plain success path (not on the acceptance-criteria list above, but
/// the base case the F6.7/F6.9 failure tests are contrasted against): OK
/// with a real, writable `settings_location` applies the draft, closes the
/// dialog with no error, and actually writes `settings.toml` to
/// `loc.file()`.
#[test]
fn confirm_settings_saves_to_the_configured_location_on_success() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.quick_search.mode = MatchMode::Substring;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful OK closes the dialog with no error"
    );
    assert_eq!(state.settings.quick_search.mode, MatchMode::Substring);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved, state.settings),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

// ---- T37 (F17, F18): the On close checkbox / Drive selector radios ------

/// F17.6: unticking the `General` tab's `On close` checkbox (default `true`,
/// so this sets `confirm_exit` to `false`) and pressing OK persists it to the
/// tempfile settings location.
#[test]
fn confirm_settings_after_unchecking_confirm_exit_persists_it() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        assert!(
            draft.settings.general.confirm_exit,
            "sanity: a fresh draft starts with confirm_exit true"
        );
        draft.settings.general.confirm_exit = false;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful OK closes the dialog with no error"
    );
    assert!(!state.settings.general.confirm_exit);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert!(!saved.general.confirm_exit),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F18.1: switching the `Panels` tab's `Drive selector` radios from the
/// default `Drop-down list` (`Combo`) to `Buttons` and pressing OK persists
/// it to the tempfile settings location.
#[test]
fn confirm_settings_after_selecting_buttons_drive_selector_persists_it() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        assert_eq!(
            draft.settings.panels.drive_selector,
            DriveSelector::Combo,
            "sanity: a fresh draft starts with the combo box"
        );
        draft.settings.panels.drive_selector = DriveSelector::Buttons;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful OK closes the dialog with no error"
    );
    assert_eq!(state.settings.panels.drive_selector, DriveSelector::Buttons);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => {
            assert_eq!(saved.panels.drive_selector, DriveSelector::Buttons)
        }
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

// ---- T65 (F21.7, F22.7): the Programs tab ------------------------------

/// F21.8/F22.7: OK after typing into each of the four `Programs` tab fields
/// writes that value to `[programs]` in the settings file, and it loads back.
#[test]
fn confirm_settings_after_editing_each_program_field_writes_programs() {
    type Field = fn(&mut settings::ProgramSettings) -> &mut String;
    let cases: [(&str, Field); 4] = [
        ("terminal", |p| &mut p.terminal),
        ("terminal_arguments", |p| &mut p.terminal_arguments),
        ("viewer", |p| &mut p.viewer),
        ("editor", |p| &mut p.editor),
    ];
    for (key, field) in cases {
        let (_left, _right, mut state) = two_panel_state();
        let settings_dir = tempfile::tempdir().expect("tempdir");
        let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
        state.settings_location = Some(loc.clone());

        state.dispatch(Command::OpenSettings);
        if let Some(draft) = state.settings_window.as_mut() {
            draft.tab = SettingsTab::Programs;
            *field(&mut draft.settings.programs) = "C:\\Tools\\x.exe".to_string();
        }
        state.confirm_settings();

        assert!(
            state.settings_window.is_none(),
            "a successful OK closes the dialog with no error ({key})"
        );
        let text = std::fs::read_to_string(loc.file()).expect("settings file written");
        assert!(
            text.contains("[programs]"),
            "missing [programs] for {key}: {text}"
        );
        assert!(
            text.contains(&format!("{key} = ")),
            "the {key} key should be written to [programs]: {text}"
        );
        match settings::load_from(&loc.file()) {
            LoadOutcome::Loaded(mut saved) => {
                assert_eq!(
                    field(&mut saved.programs).as_str(),
                    "C:\\Tools\\x.exe",
                    "{key} should load back"
                );
            }
            other => panic!("expected the settings file to load back, got {other:?}"),
        }
    }
}

/// F14.4 / Q76: the `Programs` tab adds no OK check, so an arbitrary program
/// string (one that names no real file) is accepted and saved.
#[test]
fn confirm_settings_accepts_a_program_that_does_not_exist() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.programs.terminal = "no-such-terminal.exe".to_string();
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "OK must close the window: nothing on the Programs tab is checked"
    );
    assert_eq!(
        state.settings.programs.terminal, "no-such-terminal.exe",
        "the program string is saved as typed"
    );
}

/// F6.3: Cancel on the `Programs` tab discards its edits - the settings file
/// is not written and `AppState::settings` keeps its defaults.
#[test]
fn cancel_on_programs_tab_writes_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Programs;
        draft.settings.programs.viewer = "view.exe".to_string();
    }
    state.cancel_settings();

    assert!(state.settings_window.is_none());
    assert_eq!(
        state.settings.programs,
        settings::ProgramSettings::default()
    );
    assert!(
        !loc.file().exists(),
        "Cancel must not write the settings file"
    );
}

/// F42.1: OK after checking the `Viewer (F3)` group's
/// `embed_external_viewers` checkbox writes it to `[programs]`, and it loads
/// back as `true`.
#[test]
fn confirm_settings_after_checking_embed_external_viewers_writes_it() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Programs;
        draft.settings.programs.embed_external_viewers = true;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful OK closes the dialog with no error"
    );
    assert!(state.settings.programs.embed_external_viewers);
    let text = std::fs::read_to_string(loc.file()).expect("settings file written");
    assert!(
        text.contains("embed_external_viewers = true"),
        "the embed_external_viewers key should be written to [programs]: {text}"
    );
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => {
            assert!(
                saved.programs.embed_external_viewers,
                "embed_external_viewers should load back as true"
            );
        }
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F6.3/F42.1: Cancel on the `Programs` tab discards an
/// `embed_external_viewers` edit too - `AppState::settings` keeps its
/// (unchecked) default, and reopening Settings shows that default again, not
/// the discarded edit.
#[test]
fn cancel_on_programs_tab_discards_embed_external_viewers_change() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Programs;
        draft.settings.programs.embed_external_viewers = true;
    }
    state.cancel_settings();

    assert!(state.settings_window.is_none());
    assert!(!state.settings.programs.embed_external_viewers);
    assert!(
        !loc.file().exists(),
        "Cancel must not write the settings file"
    );

    // Reopening Settings must start the draft from the still-unchecked
    // AppState::settings, not from the discarded edit.
    state.dispatch(Command::OpenSettings);
    match &state.settings_window {
        Some(draft) => assert!(
            !draft.settings.programs.embed_external_viewers,
            "reopening Settings should show the old (unchecked) value, not \
             the cancelled edit"
        ),
        None => panic!("expected settings_window to be open"),
    }
}

/// F14.3: Settings still opens on `General` after the `Programs` tab was
/// selected in a previous, cancelled session.
#[test]
fn settings_reopens_on_general_after_programs_was_selected() {
    let (_left, _right, mut state) = two_panel_state();
    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Programs;
    }
    state.cancel_settings();

    state.dispatch(Command::OpenSettings);
    match &state.settings_window {
        Some(draft) => assert_eq!(draft.tab, SettingsTab::General),
        None => panic!("expected settings_window to be open"),
    }
}

// ---- T76 (F24, 5.10): confirm_settings keeps the live bookmark list -----

/// 5.10 "Settings OK": a bookmark pushed directly into
/// `state.settings.bookmarks` while the Settings window is open (standing in
/// for what the not-yet-built F24 popup will do) survives `confirm_settings`:
/// it ends up in both `state.settings` and the written file.
#[test]
fn confirm_settings_keeps_a_bookmark_pushed_directly_into_live_settings() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    state
        .settings
        .bookmarks
        .paths
        .push(r"D:\Projects".to_string());
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful OK closes the dialog with no error"
    );
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![r"D:\Projects".to_string()]
    );
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => {
            assert_eq!(saved.bookmarks.paths, vec![r"D:\Projects".to_string()])
        }
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// The same scenario, but with the settings folder also changed on the same
/// OK (the F6.16-style "moved settings file" pattern): the bookmark ends up
/// in the MOVED file, not left behind in the old one.
#[test]
fn confirm_settings_keeps_a_bookmark_in_the_moved_settings_file() {
    let (_left, _right, _a, mut state) = f6_16_state();
    let t = tempfile::tempdir().expect("tempdir");
    let new_folder = t.path().join("sub");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
    }
    state
        .settings
        .bookmarks
        .paths
        .push(r"D:\Projects".to_string());
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful move closes the dialog"
    );
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![r"D:\Projects".to_string()]
    );
    match settings::load_from(&new_folder.join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => {
            assert_eq!(loaded.bookmarks.paths, vec![r"D:\Projects".to_string()])
        }
        other => panic!("expected the moved file to load back, got {other:?}"),
    }
}

/// Cancel (instead of confirm) leaves the bookmark list unchanged: a change
/// already made to the live `state.settings.bookmarks` is not reverted by
/// dropping the draft, and Cancel never writes the settings file at all.
#[test]
fn cancel_settings_leaves_bookmark_list_unchanged_in_memory_and_file() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    state
        .settings
        .bookmarks
        .paths
        .push(r"D:\Projects".to_string());
    state.cancel_settings();

    assert!(state.settings_window.is_none());
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![r"D:\Projects".to_string()],
        "Cancel must not revert a change already made to the live settings"
    );
    assert!(
        !loc.file().exists(),
        "Cancel must not write the settings file"
    );
}

// ---- T77 (F24): bookmark popup model, commands and keys -----------------

/// `path.display().to_string()` - the exact text a local path is stored/
/// shown as (F23.6/F24.7), for building the expected bookmark strings.
fn path_text(path: &Path) -> String {
    path.display().to_string()
}

/// Loads `loc`'s settings file back and returns its bookmark paths, panicking
/// if the file doesn't load.
fn load_bookmarks(loc: &SettingsLocation) -> Vec<String> {
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(settings) => settings.bookmarks.paths,
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F24.9's setup: a tempdir settings location; `L` (with subfolders `a` and
/// `b`) and `R`, two more tempdirs; the left panel in `L`, the right panel in
/// `R`, left active; and `L\a`/`R` already bookmarked in memory, in that
/// order (nothing has saved yet, so the file itself starts out empty/
/// missing). Returns `L`, `R` and the settings tempdir (so all three live
/// long enough), the location, and the state.
fn bookmark_state() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    SettingsLocation,
    AppState,
) {
    let l_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(l_dir.path().join("a")).expect("create L\\a");
    std::fs::create_dir(l_dir.path().join("b")).expect("create L\\b");
    let r_dir = tempfile::tempdir().expect("tempdir");
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());

    let left = PanelState::open(l_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(r_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.settings_location = Some(loc.clone());
    state.active = Side::Left;
    state
        .settings
        .bookmarks
        .paths
        .push(path_text(&l_dir.path().join("a")));
    state.settings.bookmarks.paths.push(path_text(r_dir.path()));
    (l_dir, r_dir, settings_dir, loc, state)
}

/// F24.9's full worked example, driven through `dispatch` alone (no
/// keyboard/UI involved - that's T78): opening the popup, Insert (twice, the
/// second a no-op duplicate), Ctrl+Up x3, Esc, then a second open/Down/Enter
/// and a third open/Delete/Enter. Each step checks `settings.toml`'s actual
/// content, not just the in-memory list, per the task's "each case also
/// checks the file" instruction.
#[test]
fn f24_9_worked_example() {
    let (l_dir, r_dir, _settings_dir, loc, mut state) = bookmark_state();
    let l = l_dir.path().to_path_buf();
    let l_a = l_dir.path().join("a");
    let r = r_dir.path().to_path_buf();

    // Ctrl+D: `L\a` is highlighted (`L` itself is not bookmarked).
    state.dispatch(Command::BookmarkMenu);
    assert_eq!(
        state.bookmark_menu,
        Some(BookmarkMenu {
            side: Side::Left,
            highlighted: 0,
            error: None,
            nav_generation: 0,
        })
    );
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&r)]
    );

    // Insert: `L` is appended and highlighted, and the file holds the three
    // paths in order.
    state.dispatch(Command::BookmarkAdd);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 2);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&r), path_text(&l)]
    );
    assert_eq!(load_bookmarks(&loc), state.settings.bookmarks.paths);

    // Insert again: nothing is added, `L` stays highlighted, and the file is
    // unchanged.
    let file_text_before = std::fs::read_to_string(loc.file()).expect("read settings.toml");
    state.dispatch(Command::BookmarkAdd);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 2);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&r), path_text(&l)]
    );
    assert_eq!(
        std::fs::read_to_string(loc.file()).expect("read settings.toml"),
        file_text_before,
        "a duplicate Insert must not save"
    );

    // Ctrl+Up, Ctrl+Up: the list is `L`, `L\a`, `R`, with `L` highlighted.
    state.dispatch(Command::BookmarkMoveUp);
    state.dispatch(Command::BookmarkMoveUp);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 0);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l), path_text(&l_a), path_text(&r)]
    );

    // Ctrl+Up again: nothing changes (already at the top).
    state.dispatch(Command::BookmarkMoveUp);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 0);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l), path_text(&l_a), path_text(&r)]
    );

    // Esc: the popup closes, and the file holds `L`, `L\a`, `R`.
    state.dispatch(Command::BookmarkClose);
    assert!(state.bookmark_menu.is_none());
    assert_eq!(
        load_bookmarks(&loc),
        vec![path_text(&l), path_text(&l_a), path_text(&r)]
    );

    // Ctrl+D (`L` is highlighted - the left panel is still in `L`), Down,
    // Enter: the left panel shows `L\a` with the cursor on row 0.
    state.dispatch(Command::BookmarkMenu);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 0);
    state.dispatch(Command::BookmarkDown);
    state.dispatch(Command::BookmarkJump);
    assert!(state.bookmark_menu.is_none());
    assert_eq!(state.left.path, l_a);
    assert_eq!(state.left.cursor, 0);

    // Ctrl+D (`L\a` is highlighted), Delete: the list is `L`, `R`, and `R`
    // is highlighted. Enter: the left panel shows `R`; the right panel is
    // still in `R` and is not active.
    state.dispatch(Command::BookmarkMenu);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 1);
    state.dispatch(Command::BookmarkRemove);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 1);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l), path_text(&r)]
    );
    assert_eq!(
        load_bookmarks(&loc),
        vec![path_text(&l), path_text(&r)],
        "the removed entry (`L\\a`) must be gone from the file, not just memory"
    );
    state.dispatch(Command::BookmarkJump);
    assert!(state.bookmark_menu.is_none());
    assert_eq!(state.left.path, r);
    assert_eq!(state.right.path, r);
    assert_eq!(state.active, Side::Left, "the right panel is not active");
}

/// F24.9's separate example: the left panel is moved to `L\a` with `cd`
/// typed in another letter case, and Ctrl+D still highlights `L\a`
/// (`same_folder`'s case-insensitive comparison, F24.2).
#[test]
fn opening_the_popup_highlights_a_bookmark_regardless_of_letter_case() {
    let (l_dir, _r_dir, _settings_dir, _loc, mut state) = bookmark_state();
    let l_a = l_dir.path().join("a");
    state.command_line = format!("cd {}", l_a.display().to_string().to_uppercase());

    state.run_command_line(state.active);
    assert!(
        same_folder(&state.left.path, &l_a),
        "sanity: the cd succeeded"
    );

    state.dispatch(Command::BookmarkMenu);

    assert_eq!(
        state.bookmark_menu.as_ref().unwrap().highlighted,
        0,
        "L\\a is highlighted even though the cd used another letter case"
    );
}

/// F24.9's separate example: `L\b` is bookmarked and then deleted outside
/// the app. Going to it shows the F12.8 "does not exist" error, the panel
/// stays where it was, and the bookmark is still in the list.
#[test]
fn jump_to_a_bookmark_whose_folder_was_deleted_shows_the_error_and_keeps_the_bookmark() {
    let (l_dir, _r_dir, _settings_dir, _loc, mut state) = bookmark_state();
    let l_b = l_dir.path().join("b");

    state.command_line = "cd b".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, l_b, "sanity: now in L\\b");

    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);
    assert!(
        state.settings.bookmarks.paths.contains(&path_text(&l_b)),
        "sanity: L\\b is bookmarked"
    );
    state.dispatch(Command::BookmarkClose);

    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, l_dir.path(), "sanity: back in L");

    std::fs::remove_dir(&l_b).expect("remove L\\b outside the app");

    state.dispatch(Command::BookmarkMenu);
    let index = state
        .settings
        .bookmarks
        .position(&path_text(&l_b))
        .expect("L\\b is still bookmarked");
    state.bookmark_menu.as_mut().unwrap().highlighted = index;
    state.dispatch(Command::BookmarkJump);

    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!("The directory \"{}\" does not exist.", l_b.display()),
        })
    );
    assert_eq!(
        state.left.path,
        l_dir.path(),
        "the panel stays where it was"
    );
    assert!(
        state.settings.bookmarks.paths.contains(&path_text(&l_b)),
        "the bookmark stays in the list"
    );
}

/// 5.10 "Dispatch": every `Bookmark*` command besides `BookmarkMenu` itself
/// is ignored while no popup is open - no change to the bookmark list and no
/// panel navigation.
#[test]
fn bookmark_commands_are_ignored_while_no_popup_is_open() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    let before = state.settings.bookmarks.paths.clone();
    let left_path_before = state.left.path.clone();

    for cmd in [
        Command::BookmarkUp,
        Command::BookmarkDown,
        Command::BookmarkHome,
        Command::BookmarkEnd,
        Command::BookmarkJump,
        Command::BookmarkClose,
        Command::BookmarkAdd,
        Command::BookmarkRemove,
        Command::BookmarkMoveUp,
        Command::BookmarkMoveDown,
    ] {
        state.dispatch(cmd);
    }

    assert!(state.bookmark_menu.is_none());
    assert_eq!(state.settings.bookmarks.paths, before);
    assert_eq!(state.left.path, left_path_before);
}

/// F24.3, with the popup actually open: BookmarkUp moves the highlight back
/// up, clamped at the top (no wrap-around), and BookmarkHome jumps straight
/// to the top from anywhere in the list. Neither saves anything (no list
/// mutation), so there's nothing to check in the file here.
#[test]
fn bookmark_up_and_home_move_the_highlight_with_the_popup_open() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::BookmarkMenu);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 0);

    state.dispatch(Command::BookmarkDown);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 1);

    state.dispatch(Command::BookmarkUp);
    assert_eq!(
        state.bookmark_menu.as_ref().unwrap().highlighted,
        0,
        "BookmarkUp moves the highlight back up"
    );

    state.dispatch(Command::BookmarkUp);
    assert_eq!(
        state.bookmark_menu.as_ref().unwrap().highlighted,
        0,
        "already at the top: BookmarkUp is a no-op"
    );

    state.dispatch(Command::BookmarkDown);
    state.dispatch(Command::BookmarkHome);
    assert_eq!(
        state.bookmark_menu.as_ref().unwrap().highlighted,
        0,
        "BookmarkHome jumps straight to the top"
    );
}

/// T122 (UX review finding 31): `BookmarkMenu::nav_generation` is bumped by
/// every `BookmarkUp`/`BookmarkDown`/`BookmarkHome`/`BookmarkEnd` dispatch
/// that finds the popup open, including the no-op case (already at that
/// edge of the list) - `ui/panel_view.rs::bookmark_menu_popup` relies on this
/// to re-scroll a manually-scrolled highlight back into view even when the
/// keypress itself moves nothing.
#[test]
fn bookmark_nav_generation_bumps_even_on_a_no_op_move_at_the_edge() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::BookmarkMenu);
    let gen0 = state.bookmark_menu.as_ref().unwrap().nav_generation;

    // Already at the top: BookmarkUp is a no-op on `highlighted`, but must
    // still bump `nav_generation`.
    state.dispatch(Command::BookmarkUp);
    let menu = state.bookmark_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, 0, "BookmarkUp is a no-op at the top");
    assert_ne!(
        menu.nav_generation, gen0,
        "BookmarkUp must still bump nav_generation even as a no-op"
    );
    let gen1 = menu.nav_generation;

    // BookmarkHome from the top is also a no-op on `highlighted`.
    state.dispatch(Command::BookmarkHome);
    let menu = state.bookmark_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, 0);
    assert_ne!(
        menu.nav_generation, gen1,
        "BookmarkHome must bump nav_generation even as a no-op"
    );

    // Jump to the last entry (a real move), then BookmarkEnd from there is
    // a no-op on `highlighted` but must still bump `nav_generation` - the
    // bottom-edge counterpart of the top-edge checks above (Finding 31
    // names "Down on the last" explicitly).
    state.dispatch(Command::BookmarkEnd);
    let last = state.settings.bookmarks.paths.len() - 1;
    let menu = state.bookmark_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, last, "End jumps to the last entry");
    let gen2 = menu.nav_generation;

    state.dispatch(Command::BookmarkEnd);
    let menu = state.bookmark_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, last, "End at the last entry is a no-op");
    assert_ne!(
        menu.nav_generation, gen2,
        "BookmarkEnd must bump nav_generation even as a no-op at the bottom"
    );
    let gen3 = menu.nav_generation;

    // BookmarkDown from the last entry is also a no-op on `highlighted`.
    state.dispatch(Command::BookmarkDown);
    let menu = state.bookmark_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, last, "Down at the bottom is a no-op");
    assert_ne!(
        menu.nav_generation, gen3,
        "BookmarkDown must bump nav_generation even as a no-op at the bottom"
    );

    // Closing (Ctrl+D again) and reopening starts a fresh session: a stale
    // generation left over from before must never leak into it.
    state.dispatch(Command::BookmarkMenu);
    assert!(state.bookmark_menu.is_none());
    state.dispatch(Command::BookmarkMenu);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().nav_generation, 0);
}

/// F24.6, with the popup actually open: Ctrl+Down on a middle entry swaps it
/// with its lower neighbour, moving the highlight along with it, and the
/// file reflects the new order; Ctrl+Down again, now on the last entry,
/// no-ops (no wrap-around) and leaves the file untouched.
#[test]
fn bookmark_move_down_swaps_with_the_next_entry_and_no_ops_at_the_bottom() {
    let (l_dir, r_dir, _settings_dir, loc, mut state) = bookmark_state();
    let l = l_dir.path().to_path_buf();
    let l_a = l_dir.path().join("a");
    let r = r_dir.path().to_path_buf();

    // Insert: the list is `L\a`, `R`, `L` (three entries, `L` highlighted).
    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&r), path_text(&l)]
    );

    // Highlight the middle entry (`R`) and move it down: it swaps with `L`,
    // and the highlight follows it to index 2.
    state.bookmark_menu.as_mut().unwrap().highlighted = 1;
    state.dispatch(Command::BookmarkMoveDown);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 2);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&l), path_text(&r)]
    );
    assert_eq!(load_bookmarks(&loc), state.settings.bookmarks.paths);

    // Already at the bottom (`R`, index 2): BookmarkMoveDown does nothing,
    // in memory or in the file.
    state.dispatch(Command::BookmarkMoveDown);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 2);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&l), path_text(&r)]
    );
    assert_eq!(load_bookmarks(&loc), state.settings.bookmarks.paths);
}

/// F24.1/F10.2: `BookmarkMenu` is ignored while a modal dialog
/// (`Dialog::MkDir`, standing in for "any modal dialog") is open.
#[test]
fn bookmark_menu_is_ignored_while_a_dialog_is_open() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.dispatch(Command::BookmarkMenu);

    assert!(state.bookmark_menu.is_none());
}

/// F24.1: opening the popup closes an open quick search first (mirroring
/// `drive_menu_closes_an_open_quick_search`).
#[test]
fn bookmark_menu_closes_an_open_quick_search() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some(), "sanity: the search should be open");

    state.dispatch(Command::BookmarkMenu);

    assert!(state.search.is_none(), "the open search is closed first");
    assert!(state.bookmark_menu.is_some());
}

/// F24.1: opening the popup ends a Shift sweep (mirroring
/// `drive_menu_ends_a_shift_sweep`).
#[test]
fn bookmark_menu_ends_a_shift_sweep() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    // A sweep with s = false: the start row (1) was marked, so SelectDown
    // unmarks it and moves on to row 2.
    state.left.cursor = 1;
    state.left.toggle_mark_at(1);
    state.dispatch(Command::SelectDown);
    assert!(!state.left.is_marked(1));

    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::SelectDown);

    assert!(
        state.left.is_marked(2),
        "the popup ended the sweep, so this SelectDown recomputes s (row 2 \
         is unmarked, so s = true) instead of reusing s = false"
    );
}

/// 5.10 "Dispatch": any command that isn't a `Bookmark*` one closes the open
/// popup first (mirroring `dispatching_another_command_while_the_menu_is_open_closes_it_first`).
#[test]
fn dispatching_cursor_down_while_the_bookmark_popup_is_open_closes_it_first() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::BookmarkMenu);
    assert!(state.bookmark_menu.is_some());

    state.dispatch(Command::CursorDown);

    assert!(state.bookmark_menu.is_none(), "the popup closes first");
    assert_eq!(state.left.cursor, 1, "then CursorDown runs as usual");
}

/// F24.1/5.10: `BookmarkMenu` closes an open drive menu first, so opening
/// the bookmark popup always leaves the drive menu closed.
#[test]
fn bookmark_menu_closes_an_open_drive_menu() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(
        state.drive_menu.is_some(),
        "sanity: the menu should be open"
    );

    state.dispatch(Command::BookmarkMenu);

    assert!(
        state.drive_menu.is_none(),
        "BookmarkMenu closes the open drive menu first"
    );
    assert!(state.bookmark_menu.is_some());
}

/// F24.1/5.10: `DriveMenu(Left)` closes an open bookmark popup first, so at
/// most one of the two is ever open.
#[test]
fn drive_menu_closes_an_open_bookmark_popup() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;
    state.dispatch(Command::BookmarkMenu);
    assert!(
        state.bookmark_menu.is_some(),
        "sanity: the popup should be open"
    );

    state.dispatch(Command::DriveMenu(Side::Left));

    assert!(
        state.bookmark_menu.is_none(),
        "DriveMenu(Left) closes the open bookmark popup first"
    );
    assert!(state.drive_menu.is_some());
}

/// F23.2/F24.8: `begin_path_edit` closes an open bookmark popup first
/// (mirroring `begin_path_edit_closes_an_open_drive_menu`).
#[test]
fn begin_path_edit_closes_an_open_bookmark_popup() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::BookmarkMenu);
    assert!(
        state.bookmark_menu.is_some(),
        "sanity: the popup should be open"
    );

    state.begin_path_edit(Side::Right);

    assert!(
        state.bookmark_menu.is_none(),
        "the open bookmark popup is closed first"
    );
}

/// 5.10 "jump_to_bookmark": ignored while a modal dialog is open - the popup
/// stays open (the dialog guard at the very top of `jump_to_bookmark`
/// returns before it ever takes the popup) and the panel does not move.
#[test]
fn jump_to_bookmark_does_nothing_while_a_dialog_is_open() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::BookmarkMenu);
    assert!(state.bookmark_menu.is_some(), "sanity");
    let left_path_before = state.left.path.clone();
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.jump_to_bookmark(0);

    assert!(
        state.bookmark_menu.is_some(),
        "the popup must stay open - the dialog guard returns first"
    );
    assert_eq!(state.left.path, left_path_before);
}

/// F24.4/F12.7: jumping to the bookmarked parent of the current folder lands
/// the cursor on the folder just left, the same landing rule `cd ..` uses
/// (`run_command_line_cd_dotdot_lands_cursor_on_the_directory_just_left`).
#[test]
fn jump_to_bookmark_at_the_parent_lands_on_the_folder_just_left() {
    let (root, _right_dir, mut state) = f12_state();
    state.settings.bookmarks.paths.push(path_text(root.path()));

    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkJump);

    assert!(state.bookmark_menu.is_none());
    assert_eq!(state.left.path, root.path());
    let cursor_name = &state.left.entries[state.left.cursor].name;
    assert_eq!(
        cursor_name, "proj",
        "F12.7's landing: the cursor lands on the directory just left"
    );
}

/// F24.7/F6.9/Q104: with no settings location, Insert still applies for this
/// session and the popup shows the save-failure line; a later successful
/// save (once a location is set) clears it.
#[test]
fn bookmark_add_with_no_settings_location_keeps_the_entry_and_shows_the_error_until_the_next_save()
{
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.settings_location = None;

    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);

    assert_eq!(
        state.settings.bookmarks.paths.last(),
        Some(&path_text(&state.left.path.clone())),
        "the add still applies in memory for this session"
    );
    assert_eq!(
        state.bookmark_menu.as_ref().and_then(|m| m.error.clone()),
        Some("Bookmarks could not be saved: no settings file location is configured".to_string())
    );

    // Setting a location and saving again (a move this time) clears the
    // error line.
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.dispatch(Command::BookmarkMoveUp);

    assert_eq!(
        state.bookmark_menu.as_ref().and_then(|m| m.error.clone()),
        None,
        "the next successful save clears the error line"
    );
    assert_eq!(
        load_bookmarks(&loc),
        state.settings.bookmarks.paths,
        "the entry kept in memory while there was no location is now in the file too"
    );
}

/// F24.9's example: Settings is opened, a bookmark is added through the
/// popup while it is open, and Settings OK is pressed - the bookmark is
/// still in the list and in the file (5.10 "Settings OK", T76's own
/// guarantee now reached through the popup's real commands instead of a
/// direct push).
#[test]
fn settings_ok_keeps_a_bookmark_added_through_the_popup_while_it_was_open() {
    let (_l, _r, _s, loc, mut state) = bookmark_state();

    state.dispatch(Command::OpenSettings);
    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);
    let added = state.settings.bookmarks.paths.clone();

    state.confirm_settings();

    assert_eq!(state.settings.bookmarks.paths, added);
    assert_eq!(load_bookmarks(&loc), added);
}

/// F24.9's example: with no bookmarks, Enter/Delete/Ctrl+Up all do nothing,
/// and the popup stays open.
#[test]
fn with_no_bookmarks_jump_remove_and_move_up_do_nothing() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.settings.bookmarks.paths.clear();

    state.dispatch(Command::BookmarkMenu);
    assert!(state.bookmark_menu.is_some());

    state.dispatch(Command::BookmarkJump);
    assert!(
        state.bookmark_menu.is_some(),
        "Enter with no bookmarks does nothing and the popup stays open"
    );
    state.dispatch(Command::BookmarkRemove);
    assert!(state.settings.bookmarks.paths.is_empty());
    state.dispatch(Command::BookmarkMoveUp);
    assert!(state.settings.bookmarks.paths.is_empty());
    assert!(state.bookmark_menu.is_some());
}

/// F24.9's UNC examples, with the F23.13 fake network backend: a bookmark to
/// a share not yet open connects in the background with the F23.3 status and
/// lands in the bookmarked subfolder; a bookmark to a share that refuses
/// access with no credentials opens `Connect to server` (the popup that
/// offered it already closed); and a bookmark to another share on the same
/// server, once credentials are accepted, reuses them with no dialog
/// (F23.5/F23.10).
#[test]
fn f24_9_unc_bookmarks_connect_show_credentials_and_reuse_session_credentials() {
    let mut net = net_rig(None, false);
    net.state.settings.bookmarks.paths = vec![
        r"\\srv\share\docs".to_string(),
        r"\\srv\private".to_string(),
        r"\\srv\other".to_string(),
    ];

    // `\\srv\share\docs`: the share is not open yet, so Enter connects in
    // the background with the F23.3 status, then lands in `docs`.
    net.state.dispatch(Command::BookmarkMenu);
    assert_eq!(net.state.bookmark_menu.as_ref().unwrap().highlighted, 0);
    net.state.dispatch(Command::BookmarkJump);
    assert!(
        net.state.bookmark_menu.is_none(),
        "the popup closes at once"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, share_root(&net).join("docs"));
    assert_eq!(net.state.dialog, None);

    // `\\srv\private`: refused without credentials, so `Connect to server`
    // opens.
    net.state.dispatch(Command::BookmarkMenu);
    assert_eq!(
        net.state.bookmark_menu.as_ref().unwrap().highlighted,
        0,
        "the panel is now in \\\\srv\\share\\docs, which is bookmark 0"
    );
    net.state.dispatch(Command::BookmarkDown);
    net.state.dispatch(Command::BookmarkJump);
    assert!(net.state.bookmark_menu.is_none());
    await_result(&mut net, 2);
    match &net.state.dialog {
        Some(Dialog::Credentials { target, .. }) => {
            assert_eq!(target, &UncTarget::Path(unc(r"\\srv\private")));
        }
        other => panic!("expected Dialog::Credentials, got {other:?}"),
    }

    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 3);
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, share_root(&net));

    // `\\srv\other`, on the same server: the session credentials just
    // accepted are reused, with no dialog.
    net.state.dispatch(Command::BookmarkMenu);
    net.state.dispatch(Command::BookmarkEnd);
    net.state.dispatch(Command::BookmarkJump);
    await_result(&mut net, 4);
    assert_eq!(
        net.state.dialog, None,
        "the session credentials for srv are reused"
    );
    assert_eq!(net.state.left.path, share_root(&net));

    assert_eq!(
        net.calls.lock().expect("calls").as_slice(),
        [
            ("share".to_string(), None),
            ("private".to_string(), None),
            ("private".to_string(), Some(bob_pw())),
            ("other".to_string(), Some(bob_pw())),
        ],
        "None for the first private attempt, bob/pw after OK, and reused for other"
    );
}

/// F24.9's example: in `\\srv\share\docs`, Ctrl+D, Insert stores the shown
/// UNC text `\\srv\share\docs`, not the fake's local tempdir path - in the
/// file as well as in memory, per the task's "each case also checks the
/// file" instruction.
#[test]
fn bookmark_add_in_a_share_stores_the_shown_unc_text_not_the_local_root() {
    let mut net = net_rig(None, false);
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    net.state.settings_location = Some(loc.clone());
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    net.state.left.cursor = row_named(&net.state, Side::Left, "docs");
    net.state.dispatch(Command::Enter);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root.join("docs"), "sanity");

    net.state.dispatch(Command::BookmarkMenu);
    net.state.dispatch(Command::BookmarkAdd);

    assert_eq!(
        net.state.settings.bookmarks.paths,
        vec![r"\\srv\share\docs".to_string()]
    );
    assert_eq!(load_bookmarks(&loc), vec![r"\\srv\share\docs".to_string()]);
}

/// F24.1: "Ctrl+D while the popup is open closes it" - opening it twice in a
/// row on the same active panel, with nothing else happening in between,
/// closes it rather than reopening a fresh one (which would look the same
/// here since the highlight is unchanged, but would matter if the bookmark
/// list changed underneath - `toggle_bookmark_menu` must take the "already
/// open" branch, not fall through to the "reopen" one).
#[test]
fn bookmark_menu_opened_twice_in_a_row_closes_on_the_second_press() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();

    state.dispatch(Command::BookmarkMenu);
    assert!(state.bookmark_menu.is_some(), "sanity: it opens");

    state.dispatch(Command::BookmarkMenu);

    assert!(state.bookmark_menu.is_none(), "the second press closes it");
}

/// F24.1/5.10 edge case: Ctrl+D while the popup is open always just closes
/// it (`toggle_bookmark_menu`'s very first check), even if `self.active`
/// changed to a different panel in between - which the ordinary dispatch
/// path can never produce (any other command closes the popup first, 5.10
/// "Dispatch"), but a direct caller (or a test) can. It must not reopen a
/// fresh popup on the new active side.
#[test]
fn bookmark_menu_toggle_always_closes_even_if_active_panel_changed_underneath_it() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::BookmarkMenu);
    assert_eq!(
        state.bookmark_menu.as_ref().map(|m| m.side),
        Some(Side::Left)
    );

    // Not reachable through ordinary dispatch: change the active panel
    // without going through a command that would have closed the popup.
    state.active = Side::Right;

    state.dispatch(Command::BookmarkMenu);

    assert!(
        state.bookmark_menu.is_none(),
        "Ctrl+D while the popup is open closes it, regardless of which \
         panel is active now"
    );
}

/// F24.5/Q101: `BookmarkAdd` highlights the *existing* entry's own index
/// when the panel's folder is already bookmarked, even if the popup was
/// highlighting a different row at the time - `position`'s match, not the
/// previously highlighted index, decides where the highlight lands, and
/// nothing is saved (consistent with T76's `BookmarkSettings::add`).
#[test]
fn bookmark_add_duplicate_highlights_its_own_index_not_the_previously_highlighted_row() {
    let (l_dir, r_dir, _settings_dir, loc, mut state) = bookmark_state();
    let l = l_dir.path().to_path_buf();
    let l_a = l_dir.path().join("a");
    let r = r_dir.path().to_path_buf();

    // Insert: `L` is appended (at index 2) and the file is saved.
    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&r), path_text(&l)]
    );
    let file_text_before = std::fs::read_to_string(loc.file()).expect("read settings.toml");

    // Move the highlight away from `L`'s own entry (index 2) to the first
    // one.
    state.dispatch(Command::BookmarkHome);
    assert_eq!(state.bookmark_menu.as_ref().unwrap().highlighted, 0);

    // Insert again: the panel is still in `L`, already bookmarked at index
    // 2, so nothing is added, the file is unchanged, and the highlight
    // moves to index 2 - not staying at the unrelated row 0 it was on.
    state.dispatch(Command::BookmarkAdd);

    assert_eq!(
        state.bookmark_menu.as_ref().unwrap().highlighted,
        2,
        "the highlight follows the existing entry's own index"
    );
    assert_eq!(
        state.settings.bookmarks.paths,
        vec![path_text(&l_a), path_text(&r), path_text(&l)],
        "no duplicate is added"
    );
    assert_eq!(
        std::fs::read_to_string(loc.file()).expect("read settings.toml"),
        file_text_before,
        "a duplicate Insert must not save"
    );
}

/// 5.10 "Dispatch": opening the bookmark popup closes an open quick search
/// *and* an open drive menu in the same dispatch call. The combination
/// (both open at once) is not reachable through ordinary dispatch - opening
/// the drive menu already closes any open search (F20's own convention) -
/// but setting `state.search` directly after opening the drive menu
/// exercises both closing rules together, confirming they do not interfere
/// with each other.
#[test]
fn bookmark_menu_closes_both_an_open_quick_search_and_an_open_drive_menu_at_once() {
    let (_l, _r, _s, _loc, mut state) = bookmark_state();
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(state.drive_menu.is_some(), "sanity: the drive menu is open");
    state.search = Some(QuickSearch {
        query: "a".to_string(),
        status: SearchStatus::Found,
    });

    state.dispatch(Command::BookmarkMenu);

    assert!(state.search.is_none(), "the quick search is closed");
    assert!(state.drive_menu.is_none(), "the drive menu is closed");
    assert!(
        state.bookmark_menu.is_some(),
        "the bookmark popup opens fresh"
    );
}

// ---- T28 (F9): theme.active written on OK (F9.13) ----------------------

/// F9.13: on a fresh state (no settings file yet), opening Settings and
/// confirming OK after changing only the quick-search mode (never touching
/// the theme combo) still writes `active = "System"` - `theme.active` is set
/// from the combo's current selection unconditionally, not only when the
/// selection changed.
#[test]
fn confirm_settings_after_changing_only_quick_search_writes_active_system() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        assert_eq!(
            draft.selected,
            ThemeSel::System,
            "sanity: a fresh state's active theme is System"
        );
        draft.settings.quick_search.mode = MatchMode::Substring;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: OK closed the dialog"
    );
    assert_eq!(state.settings.theme.active, "System");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.theme.active, "System"),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F9.13: selecting `Dark` in the combo and pressing OK writes
/// `active = "Dark"`.
#[test]
fn confirm_settings_after_selecting_dark_writes_active_dark() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.selected = ThemeSel::Builtin(1);
    }
    state.confirm_settings();

    assert_eq!(state.settings.theme.active, "Dark");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.theme.active, "Dark"),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F19/T49: selecting the third built-in, `Warm Paper` (`Builtin(2)`), in
/// the draft and pressing OK writes `active = "Warm Paper"`, and with that
/// active, `current_theme()` resolves to `WARM_PAPER` regardless of the OS
/// report (`Dark` or `Light`) - `Warm Paper` is never pinned to the OS the
/// way `System` is.
#[test]
fn confirm_settings_after_selecting_warm_paper_writes_active_warm_paper() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.selected = ThemeSel::Builtin(2);
    }
    state.confirm_settings();

    assert_eq!(state.settings.theme.active, "Warm Paper");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.theme.active, "Warm Paper"),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }

    state.os_theme = OsTheme::Dark;
    assert_eq!(state.current_theme(), WARM_PAPER);
    state.os_theme = OsTheme::Light;
    assert_eq!(state.current_theme(), WARM_PAPER);
}

/// F9.13's full example: after selecting `Dark` and confirming OK (writing
/// `active = "Dark"`), reopening Settings, selecting `System` and confirming
/// OK again writes `active = "System"` back.
#[test]
fn confirm_settings_selecting_system_after_dark_writes_active_system_again() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.selected = ThemeSel::Builtin(1);
    }
    state.confirm_settings();
    assert_eq!(state.settings.theme.active, "Dark");

    state.dispatch(Command::OpenSettings);
    match state.settings_window.as_ref() {
        Some(draft) => assert_eq!(
            draft.selected,
            ThemeSel::Builtin(1),
            "sanity: reopening Settings selects the now-active Dark theme"
        ),
        None => panic!("expected settings_window to be open"),
    }
    if let Some(draft) = state.settings_window.as_mut() {
        draft.selected = ThemeSel::System;
    }
    state.confirm_settings();

    assert_eq!(state.settings.theme.active, "System");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.theme.active, "System"),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F9.6: "On OK, names are trimmed". A custom theme named `"  Mine  "`,
/// selected in the draft, comes out of OK with both the saved theme's own
/// name and `settings.theme.active` trimmed to `"Mine"` - not the untrimmed
/// `"  Mine  "`.
#[test]
fn confirm_settings_trims_custom_theme_name_and_active_on_ok() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "  Mine  ".to_string(),
        colors: ThemeColors::default(),
    });

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.selected = ThemeSel::Custom(0);
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: OK closed the dialog"
    );
    assert_eq!(state.settings.theme.custom[0].name, "Mine");
    assert_eq!(state.settings.theme.active, "Mine");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => {
            assert_eq!(saved.theme.custom[0].name, "Mine");
            assert_eq!(saved.theme.active, "Mine");
        }
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// DESIGN.md 5.1: `AppState::os_theme` is "Unknown from `new()`" - nothing
/// sets it until T29's per-frame `ctx.system_theme()` feed exists, so a
/// freshly constructed state must not default to `Light`/`Dark`.
#[test]
fn app_state_os_theme_defaults_to_unknown() {
    let (_left, _right, state) = two_panel_state();
    assert_eq!(state.os_theme, OsTheme::Unknown);
}

/// F9.6 integration (5.2 "Settings dialog OK sequence" step 1): OK with a
/// custom theme name that clashes with a built-in name, case-insensitively,
/// sets the dialog's error line to the F9.6 message, leaves the dialog open,
/// and saves nothing at all - neither `state.settings` nor the settings file
/// change. This exercises `confirm_dialog`'s `validate_names` call itself
/// (the `ThemeSettings::validate_names` unit behaviour is covered in
/// `tests/theme.rs`).
#[test]
fn confirm_settings_with_a_clashing_theme_name_keeps_dialog_open_and_saves_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    let before = state.settings.clone();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.theme.custom[0].name = "system".to_string();
        draft.selected = ThemeSel::Custom(0);
    }
    state.confirm_settings();

    match state.settings_window.as_ref() {
        Some(draft) => {
            assert_eq!(
                draft.error.as_deref(),
                Some("A theme named \"system\" already exists"),
                "F9.6: the dialog's error line gets the message"
            );
        }
        None => panic!("expected the Settings window to stay open with a validation error"),
    }
    assert_eq!(
        state.settings, before,
        "F9.6: nothing is saved on a validation error"
    );
    assert!(
        !loc.file().exists(),
        "F9.6: OK must not write the settings file on a validation error"
    );
}

// ---- T30 (F9): Theme section UI-driven behaviour (New/Delete, F9.4/F9.7) --

/// F9.6: OK with two custom themes sharing a name (a duplicate, case-
/// differing name typed into the second one's name field) keeps the dialog
/// open with the F9.6 "already exists" message and saves nothing.
#[test]
fn confirm_settings_with_a_duplicate_custom_theme_name_keeps_dialog_open_and_saves_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    state.settings.theme.custom.push(CustomTheme {
        name: "Other".to_string(),
        colors: ThemeColors::default(),
    });
    let before = state.settings.clone();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        // The second theme's name field is typed to clash (case-
        // insensitively, F9.6) with the first one's.
        draft.settings.theme.custom[1].name = "mine".to_string();
        draft.selected = ThemeSel::Custom(1);
    }
    state.confirm_settings();

    match state.settings_window.as_ref() {
        Some(draft) => assert_eq!(
            draft.error.as_deref(),
            // `validate_names` reports the first clash it finds in
            // `self.custom`'s order - the first ("Mine") theme's own
            // (trimmed) name, not the second ("mine") one that was actually
            // just typed.
            Some("A theme named \"Mine\" already exists"),
            "F9.6: the dialog's error line gets the message"
        ),
        None => panic!("expected the Settings window to stay open with a validation error"),
    }
    assert_eq!(
        state.settings, before,
        "F9.6: nothing is saved on a validation error"
    );
    assert!(
        !loc.file().exists(),
        "F9.6: OK must not write the settings file on a validation error"
    );
}

/// F9.6: OK with a custom theme's name field left empty (or whitespace-only,
/// which trims to empty) keeps the dialog open with the "cannot be empty"
/// message and saves nothing.
#[test]
fn confirm_settings_with_an_empty_custom_theme_name_keeps_dialog_open_and_saves_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    let before = state.settings.clone();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.theme.custom[0].name = "   ".to_string();
        draft.selected = ThemeSel::Custom(0);
    }
    state.confirm_settings();

    match state.settings_window.as_ref() {
        Some(draft) => assert_eq!(
            draft.error.as_deref(),
            Some("Theme name cannot be empty"),
            "F9.6: the dialog's error line gets the message"
        ),
        None => panic!("expected the Settings window to stay open with a validation error"),
    }
    assert_eq!(
        state.settings, before,
        "F9.6: nothing is saved on a validation error"
    );
    assert!(
        !loc.file().exists(),
        "F9.6: OK must not write the settings file on a validation error"
    );
}

/// F9.6: OK with a custom theme renamed to exactly `System` (the built-in
/// name, not just a case-differing clash) keeps the dialog open with the
/// F9.6 message and saves nothing.
#[test]
fn confirm_settings_with_a_custom_theme_named_system_keeps_dialog_open_and_saves_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    let before = state.settings.clone();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.theme.custom[0].name = "System".to_string();
        draft.selected = ThemeSel::Custom(0);
    }
    state.confirm_settings();

    match state.settings_window.as_ref() {
        Some(draft) => assert_eq!(
            draft.error.as_deref(),
            Some("A theme named \"System\" already exists"),
            "F9.6: the dialog's error line gets the message"
        ),
        None => panic!("expected the Settings window to stay open with a validation error"),
    }
    assert_eq!(
        state.settings, before,
        "F9.6: nothing is saved on a validation error"
    );
    assert!(
        !loc.file().exists(),
        "F9.6: OK must not write the settings file on a validation error"
    );
}

/// OK with `draft.selected` set to a custom theme saves `theme.active` as
/// that theme's own name (not `"System"`) and writes it to the tempfile
/// settings location.
#[test]
fn confirm_settings_with_a_custom_theme_selected_saves_its_name_as_active() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.selected = ThemeSel::Custom(0);
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: OK closed the dialog"
    );
    assert_eq!(state.settings.theme.active, "Mine");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.theme.active, "Mine"),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F9.7: `Delete` of the selected custom theme (simulated the same way
/// `settings_view`'s Delete button calls it: `ThemeSettings::delete` on
/// `draft.selected`, with `draft.selected` following its return value) moves
/// the selection to `System`; OK then saves `active = "System"`, not the
/// deleted theme's name.
#[test]
fn confirm_settings_delete_of_selected_custom_theme_moves_selection_to_system_and_saves_it() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    state.settings.theme.active = "Mine".to_string();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        assert_eq!(
            draft.selected,
            ThemeSel::Custom(0),
            "sanity: Settings opens with the active custom theme selected"
        );
        draft.selected = draft.settings.theme.delete(draft.selected);
        assert_eq!(
            draft.selected,
            ThemeSel::System,
            "F9.7: Delete moves the selection to System"
        );
        assert!(
            draft.settings.theme.custom.is_empty(),
            "F9.7: Delete actually removes the custom theme from the draft"
        );
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: OK closed the dialog"
    );
    assert_eq!(state.settings.theme.active, "System");
    assert!(
        state.settings.theme.custom.is_empty(),
        "the deleted theme must not come back"
    );
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => {
            assert_eq!(saved.theme.active, "System");
            assert!(saved.theme.custom.is_empty());
        }
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F9.4: `New` (simulated the same way `settings_view`'s New button calls
/// it: `ThemeSettings::duplicate` on `draft.selected`, given `state.os_theme`,
/// with `draft.selected` following its return value) with `System` selected
/// and `os_theme = Dark` creates a custom theme named `"Dark copy"` holding
/// the `DARK` values, and selects it.
#[test]
fn confirm_settings_new_with_system_selected_and_os_dark_creates_and_selects_dark_copy() {
    let (_left, _right, mut state) = two_panel_state();
    state.os_theme = OsTheme::Dark;

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        assert_eq!(
            draft.selected,
            ThemeSel::System,
            "sanity: a fresh state's active theme is System"
        );
        draft.selected = draft
            .settings
            .theme
            .duplicate(draft.selected, state.os_theme);
    }

    match state.settings_window.as_ref() {
        Some(draft) => {
            assert_eq!(draft.selected, ThemeSel::Custom(0));
            assert_eq!(draft.settings.theme.custom[0].name, "Dark copy");
            assert_eq!(
                draft.settings.theme.custom[0].colors,
                commander::theme::DARK
            );
        }
        None => panic!("expected settings_window to be open"),
    }
}

/// F6.3: Cancel after New/Delete/an edit through the draft leaves
/// `AppState::settings` completely unchanged - the draft (and whatever
/// `New`/`Delete`/the name field/colour buttons did to it) is simply
/// dropped, never applied.
#[test]
fn cancel_settings_after_new_edit_and_delete_leaves_settings_unchanged() {
    let (_left, _right, mut state) = two_panel_state();
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    let before = state.settings.clone();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        // New: duplicates the active (System) theme.
        draft.selected = draft
            .settings
            .theme
            .duplicate(draft.selected, state.os_theme);
        // Edit: renames the new custom theme and tweaks a colour.
        if let ThemeSel::Custom(idx) = draft.selected {
            draft.settings.theme.custom[idx].name = "Edited".to_string();
            draft.settings.theme.custom[idx].colors.background =
                commander::theme::Rgb::new(1, 2, 3);
        }
        // Delete: removes the pre-existing "Mine" custom theme.
        draft.selected = draft.settings.theme.delete(ThemeSel::Custom(0));
    }
    state.cancel_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: Cancel closed the dialog"
    );
    assert_eq!(
        state.settings, before,
        "F6.3: Cancel must leave AppState::settings completely unchanged"
    );
}

// ---- T31 (F6.12-F6.16, Q22): the movable settings file -------------------

/// Builds an `AppState` with a real `settings_location` whose app folder
/// `A` (a fresh tempdir, kept alive as long as the returned `TempDir` is)
/// already holds `A\settings.toml` with mode `substring` - the exact fixture
/// F6.16's examples share ("`A` is the app folder ... and `A\settings.toml`
/// holds mode `substring`").
fn f6_16_state() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    AppState,
) {
    let (left_dir, right_dir, mut state) = two_panel_state();
    let a = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(a.path().to_path_buf());
    let seed = settings::Settings {
        quick_search: settings::QuickSearchSettings {
            mode: MatchMode::Substring,
        },
        ..Default::default()
    };
    settings::save_to(&loc.file(), &seed).expect("seed A\\settings.toml");
    state.settings = seed;
    state.settings_location = Some(loc);
    (left_dir, right_dir, a, state)
}

/// F6.16's first example: a folder that doesn't exist yet, `T\sub`, plus a
/// settings change, moves the file there, records it in the location file,
/// and deletes the old one - and a fresh startup load from `A` finds it
/// again at `T\sub`.
#[test]
fn f6_16_example_1_move_to_a_new_folder() {
    let (_left, _right, a, mut state) = f6_16_state();
    let t = tempfile::tempdir().expect("tempdir");
    let new_folder = t.path().join("sub");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful move closes the dialog"
    );
    assert_eq!(state.settings.quick_search.mode, MatchMode::Regex);
    let loc = state
        .settings_location
        .as_ref()
        .expect("settings_location must still be Some");
    assert!(same_folder(&loc.folder, &new_folder));
    match settings::load_from(&new_folder.join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.quick_search.mode, MatchMode::Regex),
        other => panic!("expected the new file to load back, got {other:?}"),
    }
    assert!(
        !a.path().join("settings.toml").exists(),
        "the old A\\settings.toml must be gone"
    );
    let recorded_folder = match settings::read_location_file(a.path()) {
        LocationOutcome::Custom(folder) => folder,
        other => panic!("expected a Custom location file, got {other:?}"),
    };
    assert!(same_folder(&recorded_folder, &new_folder));

    // "A fresh startup load with app folder A gives mode regex and settings
    // folder T\sub."
    let fresh_loc = SettingsLocation {
        app_dir: a.path().to_path_buf(),
        folder: recorded_folder,
    };
    assert!(same_folder(&fresh_loc.folder, &new_folder));
    match settings::load_from(&fresh_loc.file()) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.quick_search.mode, MatchMode::Regex),
        other => panic!("expected the fresh startup load to succeed, got {other:?}"),
    }
}

/// F6.16's second example, continuing from the first: an empty folder field
/// moves the file back to the app folder and removes both the folder's
/// `settings.toml` and the location file, but leaves the now-empty folder
/// itself in place.
#[test]
fn f6_16_example_2_empty_folder_moves_back_to_the_app_folder() {
    let (_left, _right, a, mut state) = f6_16_state();
    let t = tempfile::tempdir().expect("tempdir");
    let new_folder = t.path().join("sub");

    // First move to T\sub, mirroring example 1's end state.
    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.confirm_settings();
    assert!(
        state.settings_window.is_none(),
        "sanity: the first move succeeded"
    );

    // Then an empty folder field and OK.
    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = String::new();
    }
    state.confirm_settings();

    assert!(state.settings_window.is_none());
    let loc = state
        .settings_location
        .as_ref()
        .expect("settings_location must still be Some");
    assert!(same_folder(&loc.folder, a.path()));
    match settings::load_from(&a.path().join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.quick_search.mode, MatchMode::Regex),
        other => panic!("expected A\\settings.toml to hold the settings, got {other:?}"),
    }
    assert!(
        !new_folder.join("settings.toml").exists(),
        "T\\sub\\settings.toml must be gone"
    );
    assert_eq!(
        settings::read_location_file(a.path()),
        LocationOutcome::Default,
        "A\\location.toml must be gone"
    );
    assert!(new_folder.exists(), "the folder T\\sub itself remains");
}

/// F6.16's third example: a folder path with a file (not a directory) as one
/// of its ancestors can't be created, so the dialog stays open with the
/// F6.15 step 3 save-failure wording, and nothing changes - `A\settings.toml`
/// is byte-for-byte unchanged, there is no location file, and
/// `state.settings` is unchanged (including the quick-search mode edit made
/// alongside the folder edit).
#[test]
fn f6_16_example_3_unusable_folder_keeps_dialog_open_and_changes_nothing() {
    let (_left, _right, a, mut state) = f6_16_state();
    let original_settings = state.settings.clone();
    let original_bytes =
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml");
    let t = tempfile::tempdir().expect("tempdir");
    let a_file = t.path().join("afile");
    std::fs::write(&a_file, b"not a directory").expect("seed a file where a folder is expected");
    let new_folder = a_file.join("sub");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.confirm_settings();

    let expected_prefix = format!(
        "Settings could not be saved to \"{}\": ",
        new_folder.join("settings.toml").display()
    );
    match &state.settings_window {
        Some(draft) => assert!(
            draft
                .error
                .as_deref()
                .unwrap_or("")
                .starts_with(&expected_prefix),
            "unexpected error: {:?}",
            draft.error
        ),
        None => panic!("expected the Settings window to stay open with an error"),
    }
    assert_eq!(
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml after"),
        original_bytes,
        "A\\settings.toml must be byte-for-byte unchanged"
    );
    assert_eq!(
        settings::read_location_file(a.path()),
        LocationOutcome::Default,
        "no location file must have been written"
    );
    assert_eq!(
        state.settings, original_settings,
        "state.settings must be unchanged"
    );
}

/// F6.16's fourth example: `cfg` fails the F6.15 step 1 absolute-path check,
/// so the dialog stays open with the exact wording and nothing is written.
#[test]
fn f6_16_example_4_relative_folder_text_keeps_dialog_open_with_the_absolute_path_error() {
    let (_left, _right, a, mut state) = f6_16_state();
    let original_settings = state.settings.clone();
    let original_bytes =
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = "cfg".to_string();
    }
    state.confirm_settings();

    match &state.settings_window {
        Some(draft) => assert_eq!(
            draft.error.as_deref(),
            Some("Settings folder must be an absolute path on a drive, such as D:\\Settings")
        ),
        None => panic!("expected the Settings window to stay open with an error"),
    }
    assert_eq!(
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml after"),
        original_bytes
    );
    assert_eq!(
        settings::read_location_file(a.path()),
        LocationOutcome::Default
    );
    assert_eq!(state.settings, original_settings);
}

/// F6.16's fifth example: `T\settings.toml` already exists, so the dialog
/// stays open with the "already exists" wording and that file is unchanged.
#[test]
fn f6_16_example_5_existing_target_file_keeps_dialog_open_with_the_already_exists_error() {
    let (_left, _right, a, mut state) = f6_16_state();
    let original_settings = state.settings.clone();
    let original_bytes =
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml");
    let t = tempfile::tempdir().expect("tempdir");
    std::fs::write(t.path().join("settings.toml"), b"mode = \"already here\"\n")
        .expect("seed an existing target file");
    let target_bytes_before =
        std::fs::read(t.path().join("settings.toml")).expect("read target before");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = t.path().display().to_string();
    }
    state.confirm_settings();

    let expected = format!(
        "\"{}\" already exists. Choose another folder or remove that file.",
        t.path().join("settings.toml").display()
    );
    match &state.settings_window {
        Some(draft) => {
            assert_eq!(draft.error.as_deref(), Some(expected.as_str()))
        }
        None => panic!("expected the Settings window to stay open with an error"),
    }
    assert_eq!(
        std::fs::read(t.path().join("settings.toml")).expect("read target after"),
        target_bytes_before,
        "the existing target file must be byte-for-byte unchanged"
    );
    assert_eq!(
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml after"),
        original_bytes,
        "the old A\\settings.toml must also be unchanged"
    );
    assert_eq!(state.settings, original_settings);
}

/// F6.16's sixth example: `<A in upper case>\` counts as unchanged (F6.14),
/// so OK behaves like a normal save (F6.14, not F6.15) rather than a move -
/// no location file is written for the (still default) app folder.
#[test]
fn f6_16_example_6_uppercased_folder_text_counts_as_unchanged() {
    let (_left, _right, a, mut state) = f6_16_state();
    let uppercased = format!("{}\\", a.path().display().to_string().to_uppercase());

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = uppercased;
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "an unchanged folder is a normal save, not a move"
    );
    let loc = state
        .settings_location
        .as_ref()
        .expect("settings_location must still be Some");
    assert!(same_folder(&loc.folder, a.path()));
    match settings::load_from(&a.path().join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.quick_search.mode, MatchMode::Regex),
        other => panic!("expected A\\settings.toml to hold the settings, got {other:?}"),
    }
    assert_eq!(
        settings::read_location_file(a.path()),
        LocationOutcome::Default,
        "no location file for the (unchanged) app folder"
    );
}

/// F6.16's seventh example, and the general F6.3 Cancel rule applied to the
/// folder field specifically: editing the folder field and then Cancel
/// writes, moves and deletes nothing on disk, and leaves `state.settings`
/// and `state.settings_location` exactly as they were.
#[test]
fn f6_16_example_7_and_f6_3_cancel_after_editing_the_folder_changes_nothing_on_disk() {
    let (_left, _right, a, mut state) = f6_16_state();
    let original_settings = state.settings.clone();
    let original_bytes =
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml");
    let t = tempfile::tempdir().expect("tempdir");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = t.path().display().to_string();
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.cancel_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: Cancel closed the dialog"
    );
    assert_eq!(
        state.settings, original_settings,
        "F6.3: Cancel must leave AppState::settings completely unchanged"
    );
    let loc = state
        .settings_location
        .as_ref()
        .expect("settings_location must still be Some");
    assert!(
        same_folder(&loc.folder, a.path()),
        "F6.3: the settings folder is unchanged too"
    );
    assert_eq!(
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml after"),
        original_bytes
    );
    assert!(
        !t.path().join("settings.toml").exists(),
        "nothing must be written to T"
    );
    assert_eq!(
        settings::read_location_file(a.path()),
        LocationOutcome::Default,
        "no location file must have been created"
    );
}

// ---- Tester pass (T31 fix-up round): combinations the review's fix-up did
// not itself add tests for - `move_settings` failing partway through
// `confirm_dialog` (not just called directly), `sync_location_file` failing
// on its own on the F6.14 "unchanged folder" path, and a successful move
// whose old-file deletion fails (F6.15 step 6). ----------------------------

/// F6.15 steps 1-4/`confirm_dialog`: when `move_settings` itself fails (here,
/// step 4 - the location file can't be written because a directory sits at
/// `<app>\location.toml`, the same technique
/// `move_settings_rolls_back_the_new_file_when_the_location_file_cannot_be_written`
/// uses directly against `move_settings`), `confirm_dialog` must leave the
/// Settings dialog open with the error in its error line rather than losing
/// the change - not close it, not silently drop the edit. `state.settings`,
/// the old settings file and the (still-missing) location file must all be
/// exactly as they were before OK, matching F6.15's "an error in steps 1-4 ...
/// the dialog stays open ... the old file is never deleted".
#[test]
fn confirm_settings_keeps_dialog_open_when_move_settings_fails_at_the_location_file_step() {
    let (_left, _right, a, mut state) = f6_16_state();
    let original_settings = state.settings.clone();
    let original_bytes =
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml");
    let t = tempfile::tempdir().expect("tempdir");
    let new_folder = t.path().join("sub");
    // Block step 4's location-file write: a directory sits where
    // `location.toml` needs to be written.
    std::fs::create_dir(a.path().join(settings::LOCATION_FILE_NAME))
        .expect("create a directory at the location file's path");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.confirm_settings();

    let expected_prefix = format!(
        "The settings location could not be recorded in \"{}\": ",
        a.path().join(settings::LOCATION_FILE_NAME).display()
    );
    match &state.settings_window {
        Some(draft) => assert!(
            draft
                .error
                .as_deref()
                .unwrap_or("")
                .starts_with(&expected_prefix),
            "unexpected error: {:?}",
            draft.error
        ),
        None => panic!(
            "expected the Settings window to stay open with an error - a lost \
             edit here would be a silent data-loss regression"
        ),
    }
    assert_eq!(
        state.settings, original_settings,
        "state.settings must be unchanged after a failed move"
    );
    assert_eq!(
        std::fs::read(a.path().join("settings.toml")).expect("read A\\settings.toml after"),
        original_bytes,
        "the old settings file must be byte-for-byte unchanged"
    );
    assert!(
        !new_folder.join("settings.toml").exists(),
        "the new settings file must have been rolled back, not left behind"
    );
    let loc = state
        .settings_location
        .as_ref()
        .expect("settings_location must still be Some");
    assert!(
        same_folder(&loc.folder, a.path()),
        "the settings folder must still be the (unchanged) app folder"
    );
}

/// F6.15 step 6/`confirm_dialog`: a move that succeeds but whose old file
/// can't be deleted afterwards (here: the old file is locked open elsewhere -
/// the same `share_mode` technique `tests/move.rs`'s cancel-cleanup test
/// uses, opening it without `FILE_SHARE_DELETE` so `std::fs::remove_file`
/// fails with a sharing violation, standing in for another process/handle
/// holding the file) still "counts as done" - the dialog closes, the new
/// settings and settings folder are already in effect - and an Error dialog
/// reports the F6.15 step 6 wording separately, rather than that failure
/// silently rolling back the otherwise-successful move or getting lost.
#[cfg(windows)]
#[test]
fn confirm_settings_move_succeeds_but_reports_when_the_old_file_cannot_be_deleted() {
    let (_left, _right, a, mut state) = f6_16_state();
    let t = tempfile::tempdir().expect("tempdir");
    let new_folder = t.path().join("sub");
    let old_path = a.path().join("settings.toml");

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let locked_handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE) // no FILE_SHARE_DELETE
        .open(&old_path)
        .expect("open the old file to lock it against deletion");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.confirm_settings();

    // Unlock right away so this test's tempdir can clean itself up
    // afterwards regardless of the assertions below.
    drop(locked_handle);

    // The move itself already counts as done: the new settings and folder
    // are in effect even though an Error dialog (not the Settings dialog) is
    // now showing.
    assert_eq!(state.settings.quick_search.mode, MatchMode::Regex);
    let loc = state
        .settings_location
        .as_ref()
        .expect("settings_location must still be Some");
    assert!(same_folder(&loc.folder, &new_folder));
    match settings::load_from(&new_folder.join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.quick_search.mode, MatchMode::Regex),
        other => panic!("expected the new file to load back, got {other:?}"),
    }
    let expected_prefix = format!(
        "Settings were moved to \"{}\", but the old file \"{}\" could not be removed: ",
        new_folder.join("settings.toml").display(),
        old_path.display()
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => assert!(
            message.starts_with(&expected_prefix),
            "unexpected message: {message:?}"
        ),
        other => panic!("expected the F6.15 step 6 Error dialog, got {other:?}"),
    }
    assert!(
        old_path.exists(),
        "the undeletable old file must still exist, unchanged"
    );
}

/// F6.14/`confirm_dialog`'s "unchanged folder" path (step 2 of F6.14, not
/// F6.15): the settings folder is already a non-default custom folder and
/// stays exactly the same, so `move_settings` is never called - but bringing
/// the location file in line with it (`sync_location_file`) can still fail
/// on its own, independently of `save_to` (here: a directory sits at
/// `<app>\location.toml`, so writing it fails while saving the settings file
/// itself succeeds). This is the F6.7 rule ("A failure ... applies when the
/// settings folder is unchanged"): the new settings still apply for this
/// session, the dialog closes, and an Error dialog reports the failure -
/// distinct from `confirm_settings_applies_for_the_session_even_when_save_fails`,
/// which fails at the earlier `save_to` step instead.
#[test]
fn confirm_settings_unchanged_custom_folder_reports_when_only_sync_location_file_fails() {
    let (_left, _right, mut state) = two_panel_state();
    let app_dir = tempfile::tempdir().expect("tempdir");
    let custom_folder = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation {
        app_dir: app_dir.path().to_path_buf(),
        folder: custom_folder.path().to_path_buf(),
    };
    settings::save_to(&loc.file(), &settings::Settings::default())
        .expect("seed the current settings file in the custom folder");
    state.settings_location = Some(loc.clone());
    // Block the location-file write with a directory at its path - `save_to`
    // (writing `<custom folder>\settings.toml`) is unaffected by this.
    std::fs::create_dir(app_dir.path().join(settings::LOCATION_FILE_NAME))
        .expect("create a directory at the location file's path");

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        assert!(
            same_folder(
                std::path::Path::new(&draft.folder_text),
                custom_folder.path()
            ),
            "sanity: the folder field is prefilled with the current (unchanged) custom folder"
        );
        draft.settings.quick_search.mode = MatchMode::Substring;
    }
    state.confirm_settings();

    assert_eq!(
        state.settings.quick_search.mode,
        MatchMode::Substring,
        "F6.7: the new settings still apply for this session even though only \
         sync_location_file failed"
    );
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(loaded) => assert_eq!(
            loaded.quick_search.mode,
            MatchMode::Substring,
            "save_to itself must have actually succeeded and written the new value"
        ),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
    match &state.dialog {
        Some(Dialog::Error { message }) => assert!(
            message.starts_with("Settings could not be saved: "),
            "unexpected message: {message:?}"
        ),
        other => panic!("expected the F6.7 Error dialog, got {other:?}"),
    }
}

// ---- T24 (F7): Select* / shift-sweep integration ----

/// Builds an `AppState` whose active (left) panel matches DESIGN.md F7.5's
/// exact fixture: rows `0:[..] 1:a 2:b 3:c 4:d`, no marks - with
/// `page_rows` set to F7.5's own `page = 2`, so `Command::SelectPageUp`/
/// `SelectPageDown` reproduce the worked examples exactly.
fn f7_example_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c", "d"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.page_rows = 2;
    assert_eq!(
        state
            .left
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec!["..", "a", "b", "c", "d"],
        "sanity: fixture must match F7.5's row layout exactly"
    );
    (left_dir, right_dir, state)
}

/// F7.5, example 1: cursor 1, Shift+Down, Shift+Down (one sweep, since
/// nothing in between ends it): `a`, `b` marked, cursor 3.
#[test]
fn f7_5_example_1_two_select_down_in_one_sweep_marks_a_and_b() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;

    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectDown);

    assert!(state.left.is_marked(1), "a");
    assert!(state.left.is_marked(2), "b");
    assert!(!state.left.is_marked(3), "c must not be marked yet");
    assert!(!state.left.is_marked(4), "d must not be marked yet");
    assert_eq!(state.left.cursor, 3);
}

/// F7.5, example 2 (continues from example 1): releasing Shift
/// (`end_shift_sweep`) and then Shift+Up starts a *new* sweep on the
/// now-unmarked cursor row (`c`), so this sweep's `s = true` too. Result:
/// `a`, `b`, `c` marked, cursor at 2.
#[test]
fn f7_5_example_2_new_sweep_after_shift_release_also_marks_c() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectDown);
    assert_eq!(state.left.cursor, 3);
    assert!(
        !state.left.is_marked(3),
        "sanity: c starts this new sweep unmarked"
    );

    // Shift is released between the two key presses (mirrors
    // `ui/mod.rs::handle_keyboard`'s per-frame "Shift not held" check).
    state.end_shift_sweep();
    state.dispatch(Command::SelectUp);

    assert!(state.left.is_marked(1), "a");
    assert!(state.left.is_marked(2), "b");
    assert!(state.left.is_marked(3), "c");
    assert_eq!(state.left.cursor, 2);
}

/// F7.5, example 3: cursor 1 with `a` and `c` already marked and `b`
/// unmarked; Shift+Down x3 in one sweep. `s = false` (the start row, `a`,
/// was marked), so `a`, `b`, `c` all end unmarked and the cursor is at 4.
#[test]
fn f7_5_example_3_three_select_down_unmark_when_the_start_row_was_marked() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.toggle_mark_at(1); // a
    state.left.toggle_mark_at(3); // c
    state.left.cursor = 1;

    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectDown);

    assert!(!state.left.is_marked(1), "a");
    assert!(!state.left.is_marked(2), "b");
    assert!(!state.left.is_marked(3), "c");
    assert_eq!(state.left.cursor, 4);
}

/// F7.5, example 4: cursor 0 (on `..`), Shift+PageDown with `page = 2`.
/// `s = true` (the start row is `..`), `t = 2`. `a` is marked (`..` is
/// skipped) and the cursor is at 2; `b` (the destination) is not marked.
#[test]
fn f7_5_example_4_select_page_down_from_parent_row_skips_it_and_marks_a() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 0;

    state.dispatch(Command::SelectPageDown);

    assert!(!state.left.is_marked(0), "`..` can never be marked");
    assert!(state.left.is_marked(1), "a");
    assert!(!state.left.is_marked(2), "b is the destination, excluded");
    assert_eq!(state.left.cursor, 2);
}

/// F7.5, example 5: cursor 4, Shift+PageUp with `page = 2`. `s = true`,
/// `t = 2`. `c` and `d` are marked and the cursor is at 2.
#[test]
fn f7_5_example_5_select_page_up_marks_c_and_d() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 4;

    state.dispatch(Command::SelectPageUp);

    assert!(!state.left.is_marked(2), "b is the destination, excluded");
    assert!(state.left.is_marked(3), "c");
    assert!(state.left.is_marked(4), "d");
    assert_eq!(state.left.cursor, 2);
}

/// F7.5, example 6: cursor 4 (the last row), Shift+Down twice in one sweep.
/// `d` is marked and stays marked (it does not flip back), and the cursor
/// stays at 4 both times.
#[test]
fn f7_5_example_6_select_down_at_the_last_row_marks_d_and_the_cursor_stays() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 4;

    state.dispatch(Command::SelectDown);
    assert!(state.left.is_marked(4));
    assert_eq!(state.left.cursor, 4);

    state.dispatch(Command::SelectDown);
    assert!(
        state.left.is_marked(4),
        "d must stay marked, not flip back, on the second Shift+Down"
    );
    assert_eq!(state.left.cursor, 4);
}

/// Q24's resolution, direction-reversal case (not itself one of F7.5's
/// worked examples): reversing direction *without* releasing Shift (no
/// `end_shift_sweep` call in between, i.e. still the same sweep) must not
/// unmark the rows the sweep just marked - `s` stays whatever the sweep's
/// first key press fixed it to (F7.4), it is never re-derived from the
/// cursor's new row mid-sweep.
#[test]
fn reversing_direction_mid_sweep_does_not_unmark_rows_already_marked() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;

    state.dispatch(Command::SelectDown); // s = true; marks a, cursor -> 2
    state.dispatch(Command::SelectDown); // marks b, cursor -> 3
    assert!(state.left.is_marked(1) && state.left.is_marked(2));

    // Reverse direction - same sweep, same `s = true`.
    state.dispatch(Command::SelectUp); // marks c (F7.2's start-row rule), cursor -> 2
    state.dispatch(Command::SelectUp); // re-marks b, cursor -> 1
    state.dispatch(Command::SelectUp); // re-marks a, cursor -> 0

    assert!(
        state.left.is_marked(1),
        "a must stay marked after the reversal passes back over it"
    );
    assert!(
        state.left.is_marked(2),
        "b must stay marked after the reversal passes back over it"
    );
    assert!(
        state.left.is_marked(3),
        "c gets marked too, by the reversal's own start-row rule (F7.2)"
    );
    assert_eq!(state.left.cursor, 0);
}

/// Releasing Shift and then starting a new sweep - from the very same row
/// the previous sweep ended on - must decide a fresh `s` from that row's
/// *current* mark state, not remember the previous sweep's `s` (F7.4: "The
/// next sweep works out `s` again").
#[test]
fn releasing_shift_then_restarting_from_the_same_row_recomputes_s_fresh() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1; // a, unmarked

    state.dispatch(Command::SelectDown); // sweep 1: s = true (a was unmarked); marks a, cursor -> 2
    assert!(state.left.is_marked(1));
    assert_eq!(state.left.cursor, 2);

    // Release Shift (ends sweep 1's `s`), then move back onto `a` (now
    // marked) without Shift - a plain cursor command, which per F7.7 must
    // not itself touch any marks.
    state.end_shift_sweep();
    state.dispatch(Command::CursorUp);
    assert_eq!(state.left.cursor, 1);
    assert!(
        state.left.is_marked(1),
        "F7.7: plain CursorUp must not unmark a"
    );

    // A brand-new sweep starting from `a`, which is now marked: `s` must be
    // decided fresh as `!is_marked(a) == false`, not reused as `true` from
    // sweep 1.
    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(1),
        "a fresh sweep must recompute s = false (a is marked), not reuse sweep 1's s = true"
    );
    assert_eq!(state.left.cursor, 2);
}

/// F7.4: "If `c` is `[..]` or the panel is empty, `s = true`" - this is
/// `AppState::apply_select`'s own `panel.entries.get(panel.cursor)` lookup
/// falling through to its `_ => true` arm (an empty panel has no row for the
/// cursor to point at), a code path distinct from - and not exercised by -
/// `panel.rs`'s `mark_and_move_on_empty_panel_is_a_safe_noop`, which calls
/// `PanelState::mark_and_move` directly with an explicit `s` and so never
/// goes through `apply_select`'s own sweep-start decision at all. Must not
/// panic, and must leave the cursor at 0 with nothing marked.
#[test]
fn select_down_on_an_empty_panel_is_a_safe_noop_via_the_empty_panel_sweep_rule() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.entries.clear();
    state.left.cursor = 0;

    state.dispatch(Command::SelectDown);
    assert_eq!(state.left.cursor, 0);

    state.dispatch(Command::SelectPageDown);
    assert_eq!(state.left.cursor, 0);

    state.dispatch(Command::SelectUp);
    assert_eq!(state.left.cursor, 0);
}

/// F7.6: marks made by `Select*` commands are reflected immediately by
/// `targets()` (F1.13) and `summary()` (F1.14) - the same underlying mark
/// set Insert/Space/Ctrl+click already use, no special-casing needed.
#[test]
fn f7_6_select_commands_update_targets_and_summary_immediately() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectDown);

    let mut targets = state.left.targets();
    targets.sort();
    let mut expected = vec![state.left.path.join("a"), state.left.path.join("b")];
    expected.sort();
    assert_eq!(targets, expected);

    let summary = state.left.summary();
    assert_eq!(summary.marked_files, 2);
    assert_eq!(summary.marked_dirs, 0);
}

/// F7.7: Up/Down/PageUp/PageDown *without* Shift behave exactly as before
/// and never mark or unmark anything - a regression check that plain
/// navigation (F1.8) is completely unaffected by F7.
#[test]
fn f7_7_plain_cursor_commands_do_not_mark_anything() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;

    state.dispatch(Command::CursorDown);
    state.dispatch(Command::CursorDown);
    state.dispatch(Command::PageDown);
    state.dispatch(Command::PageUp);
    state.dispatch(Command::CursorUp);

    for idx in 0..state.left.entries.len() {
        assert!(
            !state.left.is_marked(idx),
            "plain navigation must never mark a row (row {idx})"
        );
    }
}

/// F7.8: `Select*` commands are complete no-ops while a dialog is open,
/// consistent with every other command (`dispatch`'s own "ignored while a
/// dialog is open" guard).
#[test]
fn f7_8_select_commands_are_ignored_while_a_dialog_is_open() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectPageDown);

    assert_eq!(
        state.left.cursor, 1,
        "cursor must not move while a dialog is open"
    );
    for idx in 0..state.left.entries.len() {
        assert!(!state.left.is_marked(idx));
    }
}

/// F7.8: only the *active* panel is ever affected by a `Select*` command -
/// the inactive panel's cursor and marks are untouched.
#[test]
fn select_commands_only_affect_the_active_panel() {
    let (_left, _right, mut state) = f7_example_state();
    let right_cursor_before = state.right.cursor;
    state.left.cursor = 1;

    state.dispatch(Command::SelectDown);

    assert_eq!(state.right.cursor, right_cursor_before);
    for idx in 0..state.right.entries.len() {
        assert!(!state.right.is_marked(idx));
    }
}

/// DESIGN.md section 5.2's dispatch-order rule: any command that isn't
/// itself a `Select*` ends the sweep - exercised here with `ToggleMark`
/// (Insert/Space's primitive) running "mid-sequence", between two
/// `SelectDown` calls that would otherwise be one sweep.
#[test]
fn a_non_select_command_ends_the_sweep_mid_sequence() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;

    state.dispatch(Command::SelectDown); // sweep: s = true; marks a, cursor -> 2
    assert!(state.left.is_marked(1));

    state.dispatch(Command::ToggleMark); // marks b (row 2, currently unmarked); cursor stays at 2
    assert!(
        state.left.is_marked(2),
        "sanity: ToggleMark actually marked b"
    );

    // A fresh sweep from row 2 (b), which ToggleMark just marked: s must be
    // decided fresh as `!is_marked(b) == false`, not reused from the first
    // sweep's `s = true`.
    state.dispatch(Command::SelectDown);
    assert!(
        !state.left.is_marked(2),
        "fresh sweep must recompute s = false (b is marked), not reuse the previous sweep's s = true"
    );
}

/// `click_row` (a mouse action on a panel, F7.4) ends the sweep, so a
/// `Select*` command right after it starts a fresh sweep instead of reusing
/// the ended one's `s`.
#[test]
fn click_row_ends_the_shift_sweep_so_the_next_select_recomputes_s() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown); // sweep: s = true; marks a, cursor -> 2
    assert!(state.left.is_marked(1));

    // A mouse click back onto the now-marked row 1.
    state.click_row(Side::Left, 1);
    assert_eq!(state.left.cursor, 1);

    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(1),
        "click_row must have ended the sweep, so this SelectDown recomputes \
         s fresh (row 1 is now marked, so s = false) instead of reusing the \
         previous sweep's s = true"
    );
}

/// `ctrl_click_row` (also a mouse action on a panel, F7.4) ends the sweep
/// too.
#[test]
fn ctrl_click_row_ends_the_shift_sweep_so_the_next_select_recomputes_s() {
    let (_left, _right, mut state) = f7_example_state();
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown); // sweep: s = true; marks a, cursor -> 2
    assert!(state.left.is_marked(1));

    // Ctrl+click on the cursor row (b, currently unmarked) marks it too
    // (F1.12), on top of ending the sweep.
    state.ctrl_click_row(Side::Left, 2);
    assert!(state.left.is_marked(2), "sanity: ctrl-click marked b");

    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(2),
        "ctrl_click_row must have ended the sweep, so this SelectDown \
         recomputes s fresh (row 2 is now marked, so s = false)"
    );
}

/// `double_click_row` (also a mouse action on a panel, F7.4) ends the sweep
/// too - even though double-clicking a file here only moves the cursor back
/// to it. A `RecordingLauncher` that always succeeds keeps F38's new
/// file-opening side effect from landing an Error dialog (the default
/// `NoLauncher` would refuse, and the dialog would then block the
/// `SelectDown` below), which is irrelevant to what this test checks.
#[test]
fn double_click_row_ends_the_shift_sweep_so_the_next_select_recomputes_s() {
    let (_left, _right, mut state) = f7_example_state();
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::new(RefCell::new(Vec::new())),
        result: Ok(()),
    });
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown); // sweep: s = true; marks a, cursor -> 2
    assert!(state.left.is_marked(1));

    state.double_click_row(Side::Left, 1); // a is a file: cursor moves back to it and F38 opens it (the installed `RecordingLauncher` absorbs that)
    assert_eq!(state.left.cursor, 1);

    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(1),
        "double_click_row must have ended the sweep, so this SelectDown \
         recomputes s fresh (row 1 is now marked, so s = false)"
    );
}

/// `select_drive` (also a mouse action on a panel, F7.4) ends the sweep
/// too.
///
/// This case needs a real drive root rather than a tempdir: `is_root`
/// (`src/fs/listing.rs`) is `path.parent().is_none()`, which is only ever
/// true for an actual drive root such as `C:\` - a tempdir always has a
/// parent, so it can never produce the "row 0 is a real entry, not `..`"
/// situation this test relies on. To avoid hardcoding `C:\` in particular
/// (and being flaky if that one drive happens to be unreadable in some
/// environment), this probes every existing local drive via the same
/// `list_drives` enumeration the real drive combo uses (F1.15) and uses the
/// first one that actually opens; it only needs *some* readable local
/// drive, which every Windows machine this app runs on has.
#[test]
fn select_drive_ends_the_shift_sweep_so_the_next_select_recomputes_s() {
    let (_left, _right, mut state) = f7_example_state();
    // A sweep whose `s` ends up `false` (the start row, `a`, was marked).
    state.left.toggle_mark_at(1);
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown); // s = false; unmarks a, cursor -> 2
    assert!(!state.left.is_marked(1));

    // Navigate to a drive root: its first row is a real entry (never
    // `..`, F1.3) and, being a freshly opened panel, unmarked - a correctly
    // recomputed fresh sweep must give `s = true` there.
    let root = commander::fs::list_drives()
        .into_iter()
        .find(|drive| PanelState::open(drive.clone()).is_ok())
        .expect("at least one local drive must be readable to run this test");
    state.select_drive(Side::Left, root.clone());
    assert_eq!(state.left.path, root);
    assert_eq!(state.left.cursor, 0);

    state.dispatch(Command::SelectDown);

    assert!(
        state.left.is_marked(0),
        "select_drive must have ended the sweep, so this SelectDown recomputes \
         s fresh (row 0 is unmarked, so s = true) instead of reusing the \
         previous sweep's s = false"
    );
}

// ---- T26 (F8): quick search ------------------------------------------

/// Builds an `AppState` whose active (left) panel matches DESIGN.md section
/// 4's F8 example listing exactly: rows `0:[..] 1:[.claude] 2:[docs]
/// 3:[reference] 4:CLAUDE.md 5:copy.png 6:SPEC.md`, cursor starting on row
/// 0. The right panel gets its own distinct, non-empty directory with its
/// cursor left on row 0 too, so F8.13 cases have something concrete (an
/// unrelated panel with its own listing) to assert stays completely
/// untouched by a search that only ever runs against the *active* panel.
fn f8_example_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in [".claude", "docs", "reference"] {
        std::fs::create_dir(left_dir.path().join(name)).expect("mkdir");
    }
    for name in ["CLAUDE.md", "copy.png", "SPEC.md"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    for name in ["x.txt", "y.txt"] {
        File::create(right_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let state = AppState::new(left, right);
    assert_eq!(
        state
            .left
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "..",
            ".claude",
            "docs",
            "reference",
            "CLAUDE.md",
            "copy.png",
            "SPEC.md",
        ],
        "sanity: fixture must match F8's example listing exactly"
    );
    (left_dir, right_dir, state)
}

/// F8.1/F8.5, example 1: typing `c` (mode Prefix, the default) opens the
/// search with query `c` and moves the cursor from row 0 to row 4
/// (`CLAUDE.md`) - `.claude`, `docs` and `reference` don't start with `c`.
#[test]
fn f8_5_example_1_type_c_opens_search_and_moves_to_claude_md() {
    let (_left, _right, mut state) = f8_example_state();

    state.dispatch(Command::QuickSearchType('c'));

    let search = state.search.as_ref().expect("typing must open the search");
    assert_eq!(search.query, "c");
    assert_eq!(search.status, SearchStatus::Found);
    assert_eq!(state.left.cursor, 4);
}

/// F8.5, example 2 (continues example 1): typing `o` (query becomes `co`)
/// re-runs the search; row 4 (`CLAUDE.md`) no longer matches (`claude.md`
/// doesn't start with `co`), so the cursor moves on to row 5 (`copy.png`).
#[test]
fn f8_5_example_2_more_typing_moves_to_copy_png() {
    let (_left, _right, mut state) = f8_example_state();
    state.dispatch(Command::QuickSearchType('c'));
    assert_eq!(state.left.cursor, 4);

    state.dispatch(Command::QuickSearchType('o'));

    assert_eq!(state.search.as_ref().unwrap().query, "co");
    assert_eq!(state.search.as_ref().unwrap().status, SearchStatus::Found);
    assert_eq!(state.left.cursor, 5);
}

/// F8.5, example 3 (continues example 2): Backspace removes the last
/// character (query becomes `c` again) and re-runs the search from the
/// cursor row, including it; row 5 (`copy.png`) still matches `c`, so the
/// cursor stays at 5.
#[test]
fn f8_5_example_3_backspace_keeps_cursor_since_row_still_matches() {
    let (_left, _right, mut state) = f8_example_state();
    state.dispatch(Command::QuickSearchType('c'));
    state.dispatch(Command::QuickSearchType('o'));
    assert_eq!(state.left.cursor, 5);

    state.dispatch(Command::QuickSearchBackspace);

    assert_eq!(state.search.as_ref().unwrap().query, "c");
    assert_eq!(state.search.as_ref().unwrap().status, SearchStatus::Found);
    assert_eq!(state.left.cursor, 5);
}

/// F8.5's Substring-mode example: typing `c`, `l`, `a` in Substring mode
/// lands on row 1 (`.claude`), which contains `cla` even though it doesn't
/// start with it.
#[test]
fn f8_5_substring_example_cla_lands_on_dot_claude() {
    let (_left, _right, mut state) = f8_example_state();
    state.settings.quick_search.mode = MatchMode::Substring;

    state.dispatch(Command::QuickSearchType('c'));
    state.dispatch(Command::QuickSearchType('l'));
    state.dispatch(Command::QuickSearchType('a'));

    assert_eq!(state.search.as_ref().unwrap().query, "cla");
    assert_eq!(state.search.as_ref().unwrap().status, SearchStatus::Found);
    assert_eq!(state.left.cursor, 1);
}

/// F8.5's Regex-mode example: typing `\.md$` in Regex mode lands on row 4
/// (`CLAUDE.md`), the first row (scanning forward from the starting
/// cursor, row 0) whose name ends in `.md`.
#[test]
fn f8_5_regex_example_md_suffix_lands_on_claude_md() {
    let (_left, _right, mut state) = f8_example_state();
    state.settings.quick_search.mode = MatchMode::Regex;

    for c in r"\.md$".chars() {
        state.dispatch(Command::QuickSearchType(c));
    }

    assert_eq!(state.search.as_ref().unwrap().query, r"\.md$");
    assert_eq!(state.search.as_ref().unwrap().status, SearchStatus::Found);
    assert_eq!(state.left.cursor, 4);
}

/// F8.6: no match leaves the cursor exactly where it was and keeps the
/// (now unmatched) query, reporting `SearchStatus::NoMatch`.
#[test]
fn f8_6_no_match_leaves_cursor_and_keeps_query() {
    let (_left, _right, mut state) = f8_example_state();

    state.dispatch(Command::QuickSearchType('z'));

    let search = state.search.as_ref().unwrap();
    assert_eq!(search.query, "z");
    assert_eq!(search.status, SearchStatus::NoMatch);
    assert_eq!(state.left.cursor, 0);
}

/// F8.6: "An empty panel always gives 'no match'."
#[test]
fn f8_6_empty_panel_always_gives_no_match() {
    let (_left, _right, mut state) = f8_example_state();
    state.left.entries.clear();

    state.dispatch(Command::QuickSearchType('a'));

    let search = state.search.as_ref().unwrap();
    assert_eq!(search.status, SearchStatus::NoMatch);
    assert_eq!(state.left.cursor, 0);
}

/// F8.6: an invalid regex (typing `[` alone) shows `InvalidPattern` instead
/// of running a search, and the cursor does not move; once the pattern
/// becomes valid again (`[a]`), matching resumes as normal.
#[test]
fn f8_6_invalid_regex_reports_invalid_pattern_then_recovers() {
    let (_left, _right, mut state) = f8_example_state();
    state.settings.quick_search.mode = MatchMode::Regex;

    state.dispatch(Command::QuickSearchType('['));
    let search = state.search.as_ref().unwrap();
    assert_eq!(search.query, "[");
    assert_eq!(search.status, SearchStatus::InvalidPattern);
    assert_eq!(
        state.left.cursor, 0,
        "cursor must not move on an invalid pattern"
    );

    state.dispatch(Command::QuickSearchType('a'));
    state.dispatch(Command::QuickSearchType(']'));

    let search = state.search.as_ref().unwrap();
    assert_eq!(search.query, "[a]");
    assert_eq!(search.status, SearchStatus::Found);
    assert_eq!(
        state.left.cursor, 1,
        "'[a]' matches any name containing 'a'; scanning forward from row 0 \
         the first is row 1, '.claude'"
    );
}

/// F8.6: an invalid regex typed as `(` alone also reports `InvalidPattern`
/// (a second, independent example of DESIGN.md's "for example while typing
/// `[` or `(`").
#[test]
fn f8_6_invalid_regex_open_paren_reports_invalid_pattern() {
    let (_left, _right, mut state) = f8_example_state();
    state.settings.quick_search.mode = MatchMode::Regex;

    state.dispatch(Command::QuickSearchType('('));

    let search = state.search.as_ref().unwrap();
    assert_eq!(search.query, "(");
    assert_eq!(search.status, SearchStatus::InvalidPattern);
    assert_eq!(state.left.cursor, 0);
}

/// F8.7's Prefix example: cursor on row 5 (`copy.png`, matching prefix
/// `c`), `QuickSearchNext` (Down) skips the cursor row itself and wraps,
/// landing on row 4 (`CLAUDE.md`) after passing through 6, 0, 1, 2, 3.
#[test]
fn f8_7_prefix_example_down_wraps_from_copy_png_to_claude_md() {
    let (_left, _right, mut state) = f8_example_state();
    state.left.cursor = 5;
    state.search = Some(QuickSearch {
        query: "c".to_string(),
        status: SearchStatus::Found,
    });

    state.dispatch(Command::QuickSearchNext);

    assert_eq!(state.left.cursor, 4);
}

/// F8.7's Regex example: cursor on row 4 (`CLAUDE.md`, matching `\.md$`),
/// Down goes to row 6 (`SPEC.md`), Down again wraps back to row 4, and Up
/// from there goes back to row 6.
#[test]
fn f8_7_regex_example_down_down_up_cycle_between_claude_md_and_spec_md() {
    let (_left, _right, mut state) = f8_example_state();
    state.settings.quick_search.mode = MatchMode::Regex;
    state.left.cursor = 4;
    state.search = Some(QuickSearch {
        query: r"\.md$".to_string(),
        status: SearchStatus::Found,
    });

    state.dispatch(Command::QuickSearchNext);
    assert_eq!(state.left.cursor, 6);

    state.dispatch(Command::QuickSearchNext);
    assert_eq!(state.left.cursor, 4, "must wrap back around to row 4");

    state.dispatch(Command::QuickSearchPrev);
    assert_eq!(state.left.cursor, 6);
}

/// F8.8: Backspace on an already-empty query does nothing at all - the
/// search stays open, the cursor does not move, and the panel never falls
/// through to `GoUp`/its parent directory (even though Backspace and
/// `GoUp` share a physical key once T27 wires the keyboard).
#[test]
fn f8_8_backspace_on_an_empty_query_does_not_go_up() {
    let (_left, _right, mut state) = f8_example_state();
    let path_before = state.left.path.clone();
    state.dispatch(Command::QuickSearchType('z')); // opens, no match, query "z"
    assert_eq!(state.search.as_ref().unwrap().query, "z");

    // First Backspace: query "z" -> "" (still runs, per F8.8's own text).
    state.dispatch(Command::QuickSearchBackspace);
    assert_eq!(state.search.as_ref().unwrap().query, "");
    assert_eq!(state.search.as_ref().unwrap().status, SearchStatus::Empty);
    assert_eq!(
        state.left.cursor, 0,
        "an empty query must never move the cursor"
    );

    // Second Backspace: the query is now already empty - a total no-op.
    state.dispatch(Command::QuickSearchBackspace);

    assert!(state.search.is_some(), "the search must stay open");
    assert_eq!(state.search.as_ref().unwrap().query, "");
    assert_eq!(state.left.cursor, 0);
    assert_eq!(
        state.left.path, path_before,
        "Backspace on an empty query must never navigate to the parent directory"
    );
}

/// F8.9: Esc (`QuickSearchClose`) closes the search. The cursor stays
/// exactly where the search left it (it does not go back to where the
/// search started), and marks are untouched.
#[test]
fn f8_9_esc_closes_search_and_leaves_cursor_and_marks_alone() {
    let (_left, _right, mut state) = f8_example_state();
    state.left.toggle_mark_at(2); // mark `docs`, unrelated to the search below
    state.dispatch(Command::QuickSearchType('c')); // moves the cursor to row 4

    assert_eq!(state.left.cursor, 4);
    state.dispatch(Command::QuickSearchClose);

    assert!(state.search.is_none());
    assert_eq!(
        state.left.cursor, 4,
        "the cursor stays where the search left it, not back to row 0"
    );
    assert!(state.left.is_marked(2), "Esc must not touch any marks");
}

/// F8.10: Enter closes the search and then does the normal Enter action on
/// the cursor row - opening a directory match (F1.10).
#[test]
fn f8_10_enter_closes_search_and_opens_a_directory_match() {
    let (_left, _right, mut state) = f8_example_state();
    let docs_path = state.left.path.join("docs");
    state.settings.quick_search.mode = MatchMode::Substring;
    for c in "doc".chars() {
        state.dispatch(Command::QuickSearchType(c));
    }
    assert_eq!(
        state.left.cursor, 2,
        "sanity: 'doc' must land on row 2, 'docs'"
    );

    state.dispatch(Command::Enter);

    assert!(
        state.search.is_none(),
        "Enter must close the search first (F8.10/F8.11)"
    );
    assert_eq!(
        state.left.path, docs_path,
        "Enter must then open the directory the search left the cursor on"
    );
    assert_eq!(
        state.left.cursor, 0,
        "opening a directory resets the cursor (F1.10)"
    );
}

/// F8.10: Enter on a file match closes the search first, then still does
/// not navigate (F38 now opens the file itself, but that is a separate
/// concern from the search-closing this test is about - a `RecordingLauncher`
/// that always succeeds keeps that side effect from landing an Error dialog,
/// which the default `NoLauncher` would do and which is irrelevant to what
/// this test checks).
#[test]
fn f8_10_enter_on_a_file_match_closes_search_but_does_not_navigate() {
    let (_left, _right, mut state) = f8_example_state();
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::new(RefCell::new(Vec::new())),
        result: Ok(()),
    });
    let path_before = state.left.path.clone();
    state.dispatch(Command::QuickSearchType('c')); // lands on row 4, CLAUDE.md (a file)
    assert_eq!(state.left.cursor, 4);

    state.dispatch(Command::Enter);

    assert!(state.search.is_none());
    assert_eq!(
        state.left.path, path_before,
        "Enter on a file must not navigate"
    );
    assert_eq!(state.left.cursor, 4, "the cursor stays on the file row");
    assert!(
        state.dialog.is_none(),
        "the successful launcher must not leave an Error dialog open"
    );
}

/// F8.11: Tab (`SwitchPanel`) closes an open search before running as
/// normal (switching the active panel).
#[test]
fn f8_11_tab_closes_search_before_switching_panels() {
    let (_left, _right, mut state) = f8_example_state();
    state.dispatch(Command::QuickSearchType('c'));
    assert!(state.search.is_some());
    assert_eq!(state.active, Side::Left);

    state.dispatch(Command::SwitchPanel);

    assert!(
        state.search.is_none(),
        "Tab must close the search before switching (F8.11)"
    );
    assert_eq!(state.active, Side::Right);
}

/// F8.11: "A mouse click, double-click, Ctrl+click or drive selection on
/// either panel also closes it first." Each of `click_row`, `ctrl_click_row`,
/// `double_click_row` and `select_drive` is exercised in turn here, each
/// against a freshly reopened search, so a regression in any single one of
/// them (e.g. someone dropping the `self.search = None` line from just one
/// handler) is caught independently of the others.
#[test]
fn f8_11_mouse_actions_close_an_open_search() {
    let (left_dir, _right, mut state) = f8_example_state();

    state.dispatch(Command::QuickSearchType('c'));
    assert!(state.search.is_some(), "sanity: the search opened");
    state.click_row(Side::Left, 2); // row 2 is `docs`
    assert!(
        state.search.is_none(),
        "a plain click must close the search (F8.11)"
    );

    state.dispatch(Command::QuickSearchType('c'));
    assert!(state.search.is_some(), "sanity: reopened before ctrl-click");
    state.ctrl_click_row(Side::Left, 2);
    assert!(
        state.search.is_none(),
        "a Ctrl+click must close the search (F8.11)"
    );

    state.dispatch(Command::QuickSearchType('c'));
    assert!(
        state.search.is_some(),
        "sanity: reopened before double-click"
    );
    state.double_click_row(Side::Left, 2); // `docs`: opens it, no error
    assert!(
        state.search.is_none(),
        "a double-click must close the search (F8.11)"
    );

    // Back in a fresh directory (double-click above navigated into `docs`),
    // reopen the search and check drive selection.
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
    state.dispatch(Command::QuickSearchType('c'));
    assert!(
        state.search.is_some(),
        "sanity: reopened before drive selection"
    );
    state.select_drive(Side::Left, left_dir.path().to_path_buf());
    assert!(
        state.search.is_none(),
        "drive selection must close the search (F8.11)"
    );
}

/// F8.11/F8.12: "Opening Settings closes any open search." `OpenSettings` is
/// dispatched like every other non-`QuickSearch*` command, through the same
/// `dispatch`-level rule the other F8.11 cases use, but it is worth its own
/// test since F8.12 calls it out by name.
#[test]
fn f8_11_open_settings_closes_an_open_search() {
    let (_left, _right, mut state) = f8_example_state();
    state.dispatch(Command::QuickSearchType('c'));
    assert!(state.search.is_some());

    state.dispatch(Command::OpenSettings);

    assert!(
        state.search.is_none(),
        "opening Settings must close the search first (F8.11, F8.12)"
    );
    assert!(state.settings_window.is_some());
}

/// F8.13: the search only ever moves the *active* panel's cursor, and it
/// never changes any marks (on the row it lands on, or anywhere else) or
/// touches the inactive panel's cursor.
#[test]
fn f8_13_search_never_touches_marks_or_the_inactive_panels_cursor() {
    let (_left, _right, mut state) = f8_example_state();
    state.left.toggle_mark_at(4); // mark CLAUDE.md, unrelated to the query below
    state.right.cursor = 1;

    state.dispatch(Command::QuickSearchType('c'));
    state.dispatch(Command::QuickSearchType('o')); // moves the cursor to row 5, copy.png

    assert_eq!(state.left.cursor, 5);
    assert_eq!(
        state.right.cursor, 1,
        "the inactive panel's cursor must never move because of a search"
    );
    assert!(
        state.left.is_marked(4),
        "a pre-existing mark must survive the search untouched"
    );
    assert!(
        !state.left.is_marked(5),
        "the search must never mark the row it lands the cursor on"
    );
}

/// F8.14: a panel refresh (as `AppState::on_job_events` performs for every
/// finished job, F3.11) leaves an open search untouched - it stays open with
/// the same query, and does not itself re-run the search. This drives a real
/// `Command::Delete` all the way through `AppState::confirm_dialog` and the
/// real `commander::jobs::JobQueue` worker thread (like the T20 delete tests
/// above), rather than calling `PanelState::refresh` directly, so it would
/// actually fail if someone added `self.search = None` to
/// `on_job_events`'s `JobEvent::Finished` handling.
///
/// The delete job is submitted *before* the search is opened (F8.11 would
/// otherwise close the search the moment `Command::Delete` itself is
/// dispatched - it is "any other command", not one of the `QuickSearch*`
/// ones). `AppState` only ever learns about a finished job's result when
/// something calls `state.jobs.poll()`/`on_job_events` (here, inside
/// `wait_for_job_to_finish`, called only after the search below is opened),
/// so there is no race: however fast the real worker thread finishes
/// deleting the file on disk, `state.left`/`state.search` cannot change
/// until this test says so.
///
/// The deleted item (`copy.png`, the search's current match at cursor row 5)
/// is chosen so that a live re-run of query `co` against the post-delete
/// listing would give a *different* outcome (`SearchStatus::NoMatch`, since
/// no remaining entry starts with `co`) than what is asserted below
/// (`SearchStatus::Found`, unchanged) - proving the status is genuinely
/// stale/cached rather than recomputed by the refresh.
#[test]
fn f8_14_a_panel_refresh_leaves_an_open_search_untouched() {
    let (left_dir, _right, mut state) = f8_example_state();
    let (_calls, factory) = fake_trasher_factory();
    state.trasher_factory = factory;

    // Put the cursor on copy.png (row 5) and submit its delete job *before*
    // any search is open, so `Command::Delete` doesn't trip F8.11's
    // close-the-search rule.
    state.left.cursor = 5;
    assert_eq!(state.left.entries[5].name, "copy.png", "sanity");
    state.dispatch(Command::Delete);
    match &state.dialog {
        Some(Dialog::ConfirmDelete { .. }) => {}
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
    state.confirm_dialog();
    assert!(state.dialog.is_none());

    // Only now open the search (the job may already be running in the
    // background, but `AppState` hasn't observed any of its events yet - see
    // this test's doc comment). copy.png is still listed at this point (no
    // refresh has happened), so this finds it exactly as F8.5's example 2
    // does.
    state.dispatch(Command::QuickSearchType('c'));
    state.dispatch(Command::QuickSearchType('o'));
    assert_eq!(state.left.cursor, 5, "sanity: cursor lands on copy.png");
    assert_eq!(state.search.as_ref().unwrap().query, "co");
    assert_eq!(state.search.as_ref().unwrap().status, SearchStatus::Found);

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        !left_dir.path().join("copy.png").exists(),
        "sanity: the real job actually deleted copy.png from disk"
    );
    assert!(
        state.left.entries.iter().all(|e| e.name != "copy.png"),
        "sanity: the panel refresh (F3.11/F1.16) picked up the deletion"
    );

    let search = state
        .search
        .as_ref()
        .expect("the search must stay open across the job's refresh (F8.14)");
    assert_eq!(
        search.query, "co",
        "the query must be untouched by the refresh"
    );
    assert_eq!(
        search.status,
        SearchStatus::Found,
        "F8.14: the search must not re-run on refresh, so the status stays \
         the stale `Found` from before the delete even though a live re-run \
         of `co` against the new listing (with copy.png gone) would give \
         NoMatch - proving on_job_events doesn't recompute it"
    );
    // F1.16: copy.png's index (5) is now clamped to the shrunk list, landing
    // on the entry that took its place (SPEC.md), *not* recomputed by
    // re-running the search.
    assert_eq!(
        state.left.entries[state.left.cursor].name, "SPEC.md",
        "sanity: F1.16's index-clamped-since-name-is-gone rule, not the \
         search, is what moved the cursor here"
    );
}

// ---- T36 (F14): Settings tabs --------------------------------------------

/// F14.3: "The window opens on `General` every time it opens" - a fresh
/// `Command::OpenSettings` always starts the draft on `SettingsTab::General`,
/// regardless of `state.settings`/`state.settings_window` before the call
/// (there is none here, this is the very first open).
#[test]
fn f14_3_opening_settings_starts_on_the_general_tab() {
    let (_left, _right, mut state) = two_panel_state();

    state.dispatch(Command::OpenSettings);

    let draft = state
        .settings_window
        .as_ref()
        .expect("OpenSettings should have opened the Settings window");
    assert_eq!(
        draft.tab,
        SettingsTab::General,
        "F14.3: a fresh Settings window must open on General"
    );
}

/// F14.3: "an already open window keeps its tab, F10.3". The existing F10.3
/// test (`f10_3_opening_settings_again_keeps_the_draft_and_requests_focus`)
/// compares the whole draft for equality before/after a second
/// `OpenSettings`, but never switches away from the default `General` tab
/// first, so it can't tell a bug that quietly resets `draft.tab` on a
/// second open apart from one that doesn't (both leave it on `General`).
/// This drives the same `Command::OpenSettings` path with `draft.tab`
/// already on `Panels` (a non-default tab) to confirm the tab itself - not
/// just the rest of the draft - survives a second open untouched.
#[test]
fn f14_3_second_open_of_settings_keeps_a_non_default_tab() {
    let (_left, _right, mut state) = two_panel_state();

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Panels;
    }

    state.dispatch(Command::OpenSettings);

    let draft = state
        .settings_window
        .as_ref()
        .expect("the Settings window must stay open on a second OpenSettings");
    assert_eq!(
        draft.tab,
        SettingsTab::Panels,
        "F14.3: an already open Settings window must keep its current tab, \
         not reset to General, when OpenSettings is dispatched again"
    );
    assert!(
        state.settings_focus_request,
        "sanity (F10.3): a second OpenSettings must still request focus"
    );
}

/// F14.3: "Edits made on any tab are kept while switching tabs. One OK
/// applies the edits of all tabs." An edit made while `draft.tab` is
/// `Panels` (the quick-search match mode) and a separate edit made while
/// `draft.tab` is `Theme` (the active theme selection) are both applied and
/// saved by a single OK - switching tabs in between loses neither.
#[test]
fn f14_3_edits_on_panels_and_theme_are_both_saved_by_a_single_ok() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);

    // Switch to Panels and make an edit there.
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Panels;
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    // Switch to Theme and make a separate edit there - unrelated to the
    // Panels edit above, and made after switching away from Panels.
    if let Some(draft) = state.settings_window.as_mut() {
        draft.tab = SettingsTab::Theme;
        draft.selected = ThemeSel::Builtin(1); // "Dark"
    }

    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "OK with no error must close the Settings window"
    );
    assert_eq!(
        state.settings.quick_search.mode,
        MatchMode::Regex,
        "the edit made on Panels must be saved"
    );
    assert_eq!(
        state.settings.theme.active, "Dark",
        "the edit made on Theme must also be saved by the same OK"
    );
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(
            saved, state.settings,
            "both edits must have been written to disk by the one OK"
        ),
        other => panic!("expected the saved settings.toml to load, got {other:?}"),
    }
}

/// F14.4: "Theme name errors ... switch to `Theme`." A duplicate custom
/// theme name error switches `draft.tab` to `Theme` even though the draft
/// was left on a different tab (`Panels`) when OK was clicked.
#[test]
fn f14_4_duplicate_theme_name_error_switches_the_tab_to_theme() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    state.settings_location = Some(SettingsLocation::in_app_dir(
        settings_dir.path().to_path_buf(),
    ));
    state.settings.theme.custom.push(CustomTheme {
        name: "Mine".to_string(),
        colors: ThemeColors::default(),
    });
    state.settings.theme.custom.push(CustomTheme {
        name: "Other".to_string(),
        colors: ThemeColors::default(),
    });

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.theme.custom[1].name = "mine".to_string();
        draft.selected = ThemeSel::Custom(1);
        // The user was on Panels, not Theme, when they clicked OK.
        draft.tab = SettingsTab::Panels;
    }
    state.confirm_settings();

    let draft = state
        .settings_window
        .as_ref()
        .expect("the Settings window must stay open on a validation error");
    assert_eq!(
        draft.tab,
        SettingsTab::Theme,
        "F14.4: a theme name error must switch the visible tab to Theme"
    );
    assert!(draft.error.is_some(), "sanity: the error line is set too");
}

/// F14.4: "Settings-folder errors (F6.15 steps 1-4) switch to `General`."
/// An invalid settings folder (`cfg`, which fails the F6.15 step 1
/// absolute-path check) switches `draft.tab` to `General` even though the
/// draft was left on a different tab (`Theme`) when OK was clicked.
#[test]
fn f14_4_invalid_settings_folder_error_switches_the_tab_to_general() {
    let (_left, _right, a, mut state) = f6_16_state();
    let _ = a;

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = "cfg".to_string();
        // The user was on Theme, not General, when they clicked OK.
        draft.tab = SettingsTab::Theme;
    }
    state.confirm_settings();

    let draft = state
        .settings_window
        .as_ref()
        .expect("the Settings window must stay open on a folder error");
    assert_eq!(
        draft.tab,
        SettingsTab::General,
        "F14.4: a settings-folder error must switch the visible tab to General"
    );
    assert_eq!(
        draft.error.as_deref(),
        Some("Settings folder must be an absolute path on a drive, such as D:\\Settings"),
        "sanity: the F6.16 example 4 wording is unchanged"
    );
}

// ---- T39: `JobMeta::sources`/`destination` (F15, 5.4 "Job metadata") -----

#[test]
fn copy_into_a_directory_records_sources_and_destination_as_the_dir() {
    // F3.3: a target that's an existing directory resolves to
    // `Destination::IntoDir(d)` - 5.4 "Job metadata" says that's recorded in
    // `JobMeta::destination` as `d` itself.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = right_dir.path().to_string_lossy().into_owned();
    }

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert_eq!(state.ops.queued.len(), 1);
    let meta = &state.ops.queued[0].1;
    assert_eq!(meta.kind, OpKind::Copy);
    assert_eq!(meta.sources, vec![left_dir.path().join("a.txt")]);
    assert_eq!(
        meta.destination.as_deref(),
        Some(right_dir.path()),
        "Destination::IntoDir(d) must be recorded as d"
    );
}

#[test]
fn copy_with_an_explicit_rename_records_destination_as_the_literal_target() {
    // F3.3: a target that doesn't exist yet (with exactly one source)
    // resolves to `Destination::As(p)` - 5.4 "Job metadata" says that's
    // recorded in `JobMeta::destination` as `p` itself.
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);
    let renamed = right_dir.path().join("renamed.txt");
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = renamed.to_string_lossy().into_owned();
    }

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert_eq!(state.ops.queued.len(), 1);
    let meta = &state.ops.queued[0].1;
    assert_eq!(meta.kind, OpKind::Copy);
    assert_eq!(meta.sources, vec![left_dir.path().join("a.txt")]);
    assert_eq!(
        meta.destination.as_deref(),
        Some(renamed.as_path()),
        "Destination::As(p) must be recorded as p"
    );
}

#[test]
fn move_confirm_records_sources_and_destination() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Move);
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = right_dir.path().to_string_lossy().into_owned();
    }

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert_eq!(state.ops.queued.len(), 1);
    let meta = &state.ops.queued[0].1;
    assert_eq!(meta.kind, OpKind::Move);
    assert_eq!(meta.sources, vec![left_dir.path().join("a.txt")]);
    assert_eq!(meta.destination.as_deref(), Some(right_dir.path()));
}

#[test]
fn delete_confirm_records_sources_with_no_destination() {
    // F16.2/5.4 "Job metadata": a delete has no destination - its target is
    // always the Recycle Bin, so `JobMeta::destination` is `None`.
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let (_calls, factory) = fake_trasher_factory();
    state.trasher_factory = factory;
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Delete);

    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert_eq!(state.ops.queued.len(), 1);
    let meta = &state.ops.queued[0].1;
    assert_eq!(meta.kind, OpKind::Delete);
    assert_eq!(meta.sources, vec![left_dir.path().join("a.txt")]);
    assert_eq!(meta.destination, None);
}

// ---- T40: Queue window (F16) ---------------------------------------------

/// Mirrors `app.rs`'s own private test helper of the same name: only `kind`
/// and how many source items there are matter for these tests, not the
/// actual paths.
fn job_meta(kind: OpKind, item_count: usize) -> JobMeta {
    JobMeta {
        kind,
        sources: (0..item_count)
            .map(|i| PathBuf::from(format!("src-{i}")))
            .collect(),
        destination: None,
    }
}

/// A job that does nothing and finishes at once, for the queued (never
/// actually run in these tests) jobs.
fn noop_run() -> Box<dyn FnOnce(&commander::jobs::JobContext) -> JobOutcome + Send> {
    Box::new(|_ctx| JobOutcome {
        cancelled: false,
        errors: Vec::new(),
        completed: Vec::new(),
    })
}

/// F16.3: with a job blocking (so guaranteed still running, not finished)
/// and three more queued behind it, `AppState::cancel_job` on the *second*
/// queued job's id - what the Queue window's `Remove` button calls (F16.3's
/// wording: "Remove cancels that job before it starts") - removes exactly
/// that one, leaving the other two (in their original order) and
/// `ops.queued.len()` at 2.
#[test]
fn cancel_job_on_the_second_queued_job_removes_exactly_that_one() {
    let (_left, _right, mut state) = two_panel_state();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let running_id = state.submit_job(
        job_meta(OpKind::Copy, 1),
        Box::new(move |_ctx| {
            let _ = gate_rx.recv();
            JobOutcome {
                cancelled: false,
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }),
    );
    let queued_a = state.submit_job(job_meta(OpKind::Copy, 1), noop_run());
    let queued_b = state.submit_job(job_meta(OpKind::Move, 2), noop_run());
    let queued_c = state.submit_job(job_meta(OpKind::Delete, 1), noop_run());

    // Wait until the blocking job has actually started, so the other three
    // are guaranteed to still be queued (not started) when cancel_job below
    // runs.
    let start = Instant::now();
    loop {
        let events = state.jobs.poll();
        let had_events = !events.is_empty();
        state.on_job_events(events);
        if state
            .ops
            .running
            .as_ref()
            .is_some_and(|r| r.id == running_id)
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for the blocking job to start"
        );
        if !had_events {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(state.ops.queued.len(), 3, "sanity: all three still queued");

    state.cancel_job(queued_b);

    assert_eq!(
        state.ops.queued.len(),
        2,
        "F16.3: removing one queued job must leave exactly the other two"
    );
    let remaining: Vec<_> = state.ops.queued.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        remaining,
        vec![queued_a, queued_c],
        "the untouched queued jobs must keep their original FIFO order"
    );

    // Let the blocking job finish so the worker thread isn't left hanging.
    let _ = gate_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.ops.running.is_some() && Instant::now() < deadline {
        let events = state.jobs.poll();
        state.on_job_events(events);
        if state.ops.running.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// F16.1: there is at most one Queue window. A second `open_queue_window`
/// call while it is already open keeps it open and asks the UI to bring it
/// to the front, mirroring `f10_3_opening_settings_again_keeps_the_draft_
/// and_requests_focus`'s check of `settings_focus_request`.
#[test]
fn open_queue_window_twice_sets_queue_focus_request() {
    let (_left, _right, mut state) = two_panel_state();
    assert!(!state.queue_window);
    assert!(!state.queue_focus_request);

    state.open_queue_window();
    assert!(state.queue_window, "the first call must open the window");
    assert!(
        !state.queue_focus_request,
        "the first call must not request focus - there was nothing to bring forward yet"
    );

    state.open_queue_window();
    assert!(state.queue_window, "the window must stay open");
    assert!(
        state.queue_focus_request,
        "F16.1: a second open_queue_window call must set queue_focus_request"
    );
}

/// F16.7: closing the Queue window only stops showing it - it never asks
/// for confirmation and never touches any job.
#[test]
fn close_queue_window_clears_the_flag_without_touching_jobs() {
    let (_left, _right, mut state) = two_panel_state();
    let queued = state.submit_job(job_meta(OpKind::Copy, 1), noop_run());
    state.open_queue_window();
    assert!(state.queue_window);

    state.close_queue_window();

    assert!(!state.queue_window);
    assert!(
        state.ops.queued.iter().any(|(id, _)| *id == queued),
        "closing the Queue window must not cancel or otherwise touch any job (F16.8)"
    );
}

/// F16.1: the Queue window is non-modal, the same way Settings is (F10.2) -
/// while `queue_window` is `true`, the main window works exactly as it does
/// while the Queue window is closed. `Command::CursorDown` still moves the
/// panel cursor, and `Command::MkDir` still opens `Dialog::MkDir`
/// (`dispatch`'s dialog guard only ever looks at `state.dialog`, never
/// `queue_window`), mirroring
/// `f10_2_main_window_keeps_working_while_settings_window_is_open`.
#[test]
fn f16_1_main_window_keeps_working_while_queue_window_is_open() {
    let (_left, _right, mut state) = two_panel_state();
    state.open_queue_window();
    assert!(state.queue_window);
    assert!(
        state.dialog.is_none(),
        "F16.1: opening the Queue window must not touch the modal dialog slot"
    );

    let cursor_before = state.left.cursor;
    state.dispatch(Command::CursorDown);
    assert_eq!(
        state.left.cursor,
        cursor_before + 1,
        "F16.1: the main window's panels keep taking keyboard input while \
         the Queue window is open"
    );

    state.dispatch(Command::MkDir);
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "F16.1: F7 (Create directory) still works while the Queue window is open"
    );
    assert!(
        state.queue_window,
        "F16.1: opening a modal dialog in the main window must not close \
         the non-modal Queue window"
    );
}

// ---- T41 (F17): close confirmation ---------------------------------------

/// A finished, error-free `JobOutcome`, for `JobEvent::Finished` events these
/// tests only need to fire, not inspect - mirroring `noop_run`'s own
/// zero-item outcome literal.
fn empty_outcome() -> JobOutcome {
    JobOutcome {
        cancelled: false,
        errors: Vec::new(),
        completed: Vec::new(),
    }
}

/// F17.1: "operation in progress" covers a job paused at a conflict prompt
/// (`ops.running` stays `Some` while it waits - only `Started`/`Finished`
/// ever touch it) as well as a job that is merely queued, with nothing
/// running yet at all - both must give F17.2's always-ask dialog
/// (`in_progress: true`), not F17.3's.
#[test]
fn f17_1_conflict_pending_or_a_queued_job_with_nothing_running_both_give_f17_2() {
    // A job paused at a conflict prompt.
    let (_left, _right, mut state) = two_panel_state();
    let id = state.submit_job(job_meta(OpKind::Copy, 1), noop_run());
    state.on_job_events(vec![
        JobEvent::Started(id),
        JobEvent::Conflict(id, PathBuf::from("x")),
    ]);
    assert!(state.ops.running.is_some(), "sanity: still running");
    assert!(state.ops.conflict.is_some(), "sanity: paused at a conflict");
    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    assert!(
        matches!(
            state.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: true,
                ..
            })
        ),
        "a job paused at a conflict prompt must count as in progress (F17.1), \
         got {:?}",
        state.dialog
    );

    // A queued job with nothing running yet.
    let (_left2, _right2, mut state2) = two_panel_state();
    state2.submit_job(job_meta(OpKind::Copy, 1), noop_run());
    assert!(state2.ops.running.is_none(), "sanity: nothing running yet");
    assert_eq!(state2.on_close_requested(), CloseDecision::Wait);
    assert!(
        matches!(
            state2.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: true,
                ..
            })
        ),
        "a queued (not yet started) job must also count as in progress \
         (F17.1), got {:?}",
        state2.dialog
    );
}

/// F17.8: "A close request while another modal dialog is open in the main
/// window cancels that dialog (as Esc would) and shows the confirmation
/// instead." `Dialog::MkDir` with text already typed into it is simply
/// replaced outright - no directory gets created, matching Esc's own "no
/// side effects" rule.
#[test]
fn f17_8_a_close_request_replaces_an_open_mkdir_dialog_with_no_side_effect() {
    let (_left, _right, mut state) = two_panel_state();
    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "newdir".to_string();
    }
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "sanity: MkDir is open with a name typed in"
    );

    assert_eq!(state.on_close_requested(), CloseDecision::Wait);

    assert!(
        matches!(
            state.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: false,
                dont_ask: false
            })
        ),
        "the close request must replace MkDir with F17.3's confirmation, \
         got {:?}",
        state.dialog
    );
    assert!(
        !state.left.path.join("newdir").exists(),
        "replacing MkDir must have no side effect - no directory created"
    );
}

/// F17.8's other half: "A close request while the confirmation is already
/// open changes nothing."
#[test]
fn f17_8_a_close_request_while_the_confirmation_is_already_open_changes_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    // Tick "Don't ask again" (F17.6) on the now-open dialog before the
    // second close request. Comparing two identical, still-default
    // `ConfirmExit` instances (as this test used to) would pass whether or
    // not the "already open" guard exists - a ticked checkbox is the one
    // piece of state a wrongly-let-through second call would visibly reset.
    match &mut state.dialog {
        Some(Dialog::ConfirmExit { dont_ask, .. }) => *dont_ask = true,
        other => panic!("expected F17.3's dialog to already be open, got {other:?}"),
    }
    let dialog_before = state.dialog.clone();

    assert_eq!(state.on_close_requested(), CloseDecision::Wait);

    assert_eq!(
        state.dialog, dialog_before,
        "a second close request while ConfirmExit is already open must not \
         touch it, including a ticked \"Don't ask again\""
    );
}

/// F17.9: "Whether an operation is in progress is decided when the close is
/// requested. If the job ends while F17.2's dialog is open, the dialog stays
/// as it is."
#[test]
fn f17_9_a_job_finishing_while_f17_2_is_open_leaves_the_dialog_unchanged() {
    let (_left, _right, mut state) = two_panel_state();
    let id = state.submit_job(job_meta(OpKind::Copy, 1), noop_run());
    state.on_job_events(vec![JobEvent::Started(id)]);

    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    assert!(matches!(
        state.dialog,
        Some(Dialog::ConfirmExit {
            in_progress: true,
            ..
        })
    ));

    // The job finishes while the dialog is still open.
    state.on_job_events(vec![JobEvent::Finished(id, empty_outcome())]);

    assert!(
        matches!(
            state.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: true,
                ..
            })
        ),
        "F17.9: the dialog must stay exactly as it was, even though nothing \
         is in progress any more, got {:?}",
        state.dialog
    );
}

/// F17.7: "If that save fails, the app still closes, and the question is
/// asked again next time. A settings-save failure never blocks the exit." A
/// regular file sitting exactly where the settings folder needs to be makes
/// `settings::save_to`'s own directory creation fail, the same
/// failure-injection idea `confirm_settings_applies_for_the_session_even_
/// when_save_fails` uses for a different step of the save.
#[test]
fn f17_7_a_settings_save_failure_never_blocks_the_close() {
    let (_left, _right, mut state) = two_panel_state();
    let outer = tempfile::tempdir().expect("tempdir");
    let blocked_folder = outer.path().join("settings_folder");
    std::fs::write(&blocked_folder, b"not a directory").expect("create blocking file");
    let loc = SettingsLocation::in_app_dir(blocked_folder.clone());
    state.settings_location = Some(loc.clone());

    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    if let Some(Dialog::ConfirmExit { dont_ask, .. }) = &mut state.dialog {
        *dont_ask = true;
    }

    state.confirm_dialog();

    // Prove the save genuinely failed, rather than just assuming it did
    // because `blocked_folder` is a file: `settings::save_to` needs to
    // create `blocked_folder` as a directory to hold `settings.toml`, and a
    // regular file already sitting at that exact path makes that creation
    // fail. If `save_to` had somehow succeeded anyway (e.g. this test's
    // failure injection stopped working after a refactor), `blocked_folder`
    // would no longer be a plain file, and `settings.toml` would exist under
    // it - so both must still hold for the "save genuinely failed" premise
    // below to mean anything.
    assert!(
        blocked_folder.is_file(),
        "sanity: the blocking file must still be a plain file, not \
         replaced by a directory"
    );
    assert!(
        !loc.file().exists(),
        "the save must have genuinely failed - no settings.toml should \
         exist under the blocked folder"
    );
    assert!(
        state.exit_approved,
        "F17.7: a settings-save failure must never block the exit"
    );
    assert!(
        state.dialog.is_none(),
        "the confirmation dialog must still close on Yes even though the \
         save behind it failed"
    );
}

/// F17.6: "Yes with `Don't ask again` ticked sets it to `false` and saves the
/// settings file ... before closing." "Ticking the checkbox and then
/// pressing No ... changes nothing." "Ticking the setting again in Settings
/// brings the question back" - mirrored here by the *next* close request
/// asking again, since nothing was saved or turned off.
#[test]
fn f17_6_dont_ask_again_ticked_then_no_saves_nothing_and_asks_again() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    assert!(state.settings.general.confirm_exit, "sanity: defaults on");

    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    if let Some(Dialog::ConfirmExit { dont_ask, .. }) = &mut state.dialog {
        *dont_ask = true;
    }

    state.cancel_dialog();

    assert!(state.dialog.is_none());
    assert!(!state.exit_approved, "No must not approve the close");
    assert!(
        state.settings.general.confirm_exit,
        "F17.6: ticking Don't ask again and then pressing No must change \
         nothing"
    );
    assert!(
        !loc.file().exists(),
        "F17.6: No must never save the settings file at all"
    );

    // "The next close request asks again."
    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    assert!(
        matches!(
            state.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: false,
                dont_ask: false
            })
        ),
        "the next close request must ask again, freshly unticked, got {:?}",
        state.dialog
    );
}

/// F17.11's four examples, in order, sharing one tempfile settings location
/// across the first two (a saved choice must survive into "the next
/// session"): (1) no jobs, default settings - a close request opens F17.3,
/// and Yes with `Don't ask again` ticked approves the close and saves
/// `confirm_exit = false` to disk; (2) a fresh session that loads that saved
/// file, with no jobs - a close request closes at once, with no dialog at
/// all (F17.4); (3) `confirm_exit = false` and one queued job - a close
/// request opens F17.2 instead; (4) No in either dialog leaves the app
/// running with nothing saved (F17.2's here; F17.6's own dedicated test
/// above covers F17.3's).
#[test]
fn f17_11_examples() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    assert!(state.settings.general.confirm_exit, "sanity: defaults on");

    // Example 1: no jobs and default settings.
    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    assert!(
        matches!(
            state.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: false,
                dont_ask: false
            })
        ),
        "no work in progress and the default setting must give F17.3's \
         dialog, unticked, got {:?}",
        state.dialog
    );
    if let Some(Dialog::ConfirmExit { dont_ask, .. }) = &mut state.dialog {
        *dont_ask = true;
    }
    state.confirm_dialog();
    assert!(state.dialog.is_none());
    assert!(state.exit_approved, "Yes must approve the close");
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert!(
            !saved.general.confirm_exit,
            "Yes with Don't ask again ticked must save confirm_exit = false"
        ),
        other => panic!("expected the settings file to have been saved, got {other:?}"),
    }

    // Example 2: "then a close request with no jobs closes at once" - a
    // fresh session that loads the file example 1 just saved.
    let (_left2, _right2, mut state2) = two_panel_state();
    state2.settings_location = Some(loc.clone());
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => state2.settings = saved,
        other => panic!("expected the saved settings file to load, got {other:?}"),
    }
    assert_eq!(
        state2.on_close_requested(),
        CloseDecision::Close,
        "F17.4: no work in progress and confirm_exit off must close at once"
    );
    assert!(
        state2.dialog.is_none(),
        "F17.4: no dialog at all, got {:?}",
        state2.dialog
    );
    assert!(state2.exit_approved);

    // Example 3: `confirm_exit = false`, but with one job queued - F17.1
    // always overrides the setting.
    let (_left3, _right3, mut state3) = two_panel_state();
    state3.settings_location = Some(loc.clone());
    state3.settings.general.confirm_exit = false;
    state3.submit_job(job_meta(OpKind::Copy, 1), noop_run());
    assert_eq!(state3.on_close_requested(), CloseDecision::Wait);
    assert!(
        matches!(
            state3.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: true,
                dont_ask: false
            })
        ),
        "a queued job must give F17.2's dialog even with confirm_exit off, \
         got {:?}",
        state3.dialog
    );

    // Example 4: No leaves the app running, and touches neither the queued
    // job nor `exit_approved` - nor, per F17.6, the settings file example 1
    // saved: snapshot its bytes (and mtime, belt-and-braces) beforehand, so
    // "nothing is saved" is actually checked against the file itself, not
    // just `exit_approved`/the queue.
    let bytes_before = std::fs::read(loc.file()).expect("example 1's saved file must still exist");
    let modified_before = std::fs::metadata(loc.file())
        .expect("example 1's saved file must still exist")
        .modified()
        .expect("mtime must be available");
    state3.cancel_dialog();
    assert!(state3.dialog.is_none());
    assert!(!state3.exit_approved, "No must not approve the close");
    assert_eq!(
        state3.ops.queued.len(),
        1,
        "No must not touch the still-queued job"
    );
    let bytes_after = std::fs::read(loc.file()).expect("the settings file must still exist");
    assert_eq!(
        bytes_before, bytes_after,
        "F17.11 example 4: No must save nothing at all - the settings \
         file's contents must be unchanged"
    );
    let modified_after = std::fs::metadata(loc.file())
        .expect("the settings file must still exist")
        .modified()
        .expect("mtime must be available");
    assert_eq!(
        modified_before, modified_after,
        "F17.11 example 4: No must not even rewrite the settings file with \
         identical contents"
    );
}

// ---- T43 (F12): AppState::run_command_line -----------------------------

/// Builds an `AppState` whose active (left) panel is `<root>/proj`,
/// containing the directory `src` and the file `a.txt` - the disk-based
/// shape of DESIGN.md's F12.9 worked example (`D:\Code\proj` itself may not
/// exist on the machine running the tests, so every example below is
/// re-created under a real tempdir instead). `root` must outlive `state`'s
/// use, so it's returned alongside it; the right panel is an unrelated,
/// unused temp directory returned the same way `two_panel_state` returns
/// both of its own.
fn f12_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let root = tempfile::tempdir().expect("tempdir");
    let proj = root.path().join("proj");
    std::fs::create_dir(&proj).expect("create proj");
    std::fs::create_dir(proj.join("src")).expect("create src");
    File::create(proj.join("a.txt")).expect("create a.txt");

    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(proj).expect("open proj");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let state = AppState::new(left, right);
    (root, right_dir, state)
}

/// F12.9's `cd src` example: the active panel navigates to `proj\src`, the
/// cursor lands on row 0 (F12.7's "otherwise it is on row 0"), and the field
/// is cleared.
#[test]
fn run_command_line_cd_relative_path_navigates_and_clears_the_field() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    state.command_line = "cd src".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, proj.join("src"));
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.command_line, "");
    assert!(state.dialog.is_none());
}

/// F12.9's `CD ..`/`cd..` example: the active panel goes to `proj`'s parent,
/// and the cursor lands on the directory just left (`proj`), per F12.7's
/// "if that is the parent of the current directory" rule (mirroring
/// `PanelState::go_up`'s own F1.10 landing).
#[test]
fn run_command_line_cd_dotdot_lands_cursor_on_the_directory_just_left() {
    let (root, _right_dir, mut state) = f12_state();
    state.command_line = "CD ..".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, root.path());
    let cursor_name = &state.left.entries[state.left.cursor].name;
    assert_eq!(cursor_name, "proj");
    assert_eq!(state.command_line, "");

    // `cd..` (no space) must behave exactly the same way.
    let (root2, _right_dir2, mut state2) = f12_state();
    state2.command_line = "cd..".to_string();
    state2.run_command_line(state2.active);
    assert_eq!(state2.left.path, root2.path());
    assert_eq!(state2.left.entries[state2.left.cursor].name, "proj");
}

/// F12.8's "nothing exists at the resolved path" case: the active panel
/// doesn't move, the field keeps its text, and the Error dialog gives the
/// exact resolved path.
#[test]
fn run_command_line_cd_missing_target_shows_does_not_exist_error() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    let path_before = state.left.path.clone();
    let cursor_before = state.left.cursor;
    state.command_line = "cd nosuch".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, path_before);
    assert_eq!(state.left.cursor, cursor_before);
    assert_eq!(state.command_line, "cd nosuch", "F12.8: the text stays");
    let expected = format!(
        "The directory \"{}\" does not exist.",
        proj.join("nosuch").display()
    );
    assert_eq!(state.dialog, Some(Dialog::Error { message: expected }));
}

/// F12.8's "it is a file" case.
#[test]
fn run_command_line_cd_onto_a_file_shows_not_a_directory_error() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    let path_before = state.left.path.clone();
    state.command_line = "cd a.txt".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, path_before);
    assert_eq!(state.command_line, "cd a.txt");
    let expected = format!("\"{}\" is not a directory.", proj.join("a.txt").display());
    assert_eq!(state.dialog, Some(Dialog::Error { message: expected }));
}

// ---- T63 (F21): the command line runs commands in the terminal ----------

/// A launcher that records every request and returns a scripted result. The
/// same shape as `tests/launch.rs`'s `Recording`: these tests never reach
/// `SystemLauncher`, so no program is started.
struct RecordingLauncher {
    requests: Rc<RefCell<Vec<LaunchRequest>>>,
    result: Result<(), String>,
}

impl Launcher for RecordingLauncher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        self.requests.borrow_mut().push(request.clone());
        self.result.clone()
    }
}

/// `f12_state` with a `RecordingLauncher` installed. The returned handle is
/// the list of requests the launcher has seen.
fn terminal_state(
    result: Result<(), String>,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    AppState,
    Rc<RefCell<Vec<LaunchRequest>>>,
) {
    let (root, right_dir, mut state) = f12_state();
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result,
    });
    (root, right_dir, state, requests)
}

/// F21.2, F21.3 and F21.9's `dir /b` example: one request for the default
/// terminal, `<ComSpec> /K dir /b`, in the active panel's folder. A successful
/// start clears the field and leaves both panels alone (F21.5).
#[test]
fn run_command_line_run_starts_one_terminal_request_and_clears_the_field() {
    let (root, _right_dir, mut state, requests) = terminal_state(Ok(()));
    let proj = root.path().join("proj");
    let left_path = state.left.path.clone();
    let right_path = state.right.path.clone();
    state.left.focus_name("src");
    state.left.toggle_mark();
    let left_cursor = state.left.cursor;
    let right_cursor = state.right.cursor;
    state.command_line = "dir /b".to_string();

    state.run_command_line(state.active);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir /b".to_string()),
            cwd: proj,
        }]
    );
    assert_eq!(state.command_line, "", "F21.5: the field is cleared");
    assert!(state.dialog.is_none());
    assert_eq!(state.left.path, left_path, "F21.5: panels not refreshed");
    assert_eq!(state.right.path, right_path);
    assert_eq!(state.left.cursor, left_cursor);
    assert_eq!(state.right.cursor, right_cursor);
    assert!(state.left.is_marked(left_cursor), "marks are left alone");
    assert!(state.search.is_none());
}

/// T149 (UX review Finding 48): `run_command_line` takes `side` as a
/// parameter rather than reading `self.active` internally. This drives the
/// Run branch with `side` set to the panel that is *not* active and checks
/// the launch request's `cwd` is that other panel's folder, proving the
/// terminal-launch path genuinely uses the passed `side` rather than
/// silently falling back to `self.active` somewhere.
#[test]
fn run_command_line_run_uses_the_passed_side_not_self_active() {
    let (_root, right_dir, mut state, requests) = terminal_state(Ok(()));
    assert_eq!(state.active, Side::Left, "sanity: left starts active");
    state.command_line = "dir /b".to_string();

    state.run_command_line(Side::Right);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir /b".to_string()),
            cwd: right_dir.path().to_path_buf(),
        }],
        "the inactive (right) panel's folder must be used, not the active \
         (left) one"
    );
    assert_eq!(state.command_line, "");
    assert_eq!(
        state.active,
        Side::Left,
        "passing side must not activate it"
    );
}

/// F21.9's examples that start a command, each with its exact `Raw` argument
/// text after `/K`: the field is trimmed (`  git status  `), metacharacters
/// reach the terminal as typed (`dir & pause`), and `cdx` is not a `cd`.
#[test]
fn run_command_line_f21_9_examples_give_the_expected_terminal_arguments() {
    let cases = [
        ("dir /b", "/K dir /b"),
        ("  git status  ", "/K git status"),
        ("dir & pause", "/K dir & pause"),
        ("cdx", "/K cdx"),
        ("notepad a.txt", "/K notepad a.txt"),
    ];
    for (typed, expected_args) in cases {
        let (root, _right_dir, mut state, requests) = terminal_state(Ok(()));
        let proj = root.path().join("proj");
        state.command_line = typed.to_string();

        state.run_command_line(state.active);

        assert_eq!(
            *requests.borrow(),
            vec![LaunchRequest::Program {
                program: comspec(),
                args: LaunchArgs::Raw(expected_args.to_string()),
                cwd: proj,
            }],
            "typed {typed:?}"
        );
        assert_eq!(state.command_line, "", "typed {typed:?}: field cleared");
    }
}

/// F21.4: a custom terminal runs its own program with the `Arguments:`
/// setting, `{command}` replaced verbatim (the `pwsh.exe` example), and the
/// program text trimmed with one pair of quotes removed (the `term.exe` one).
#[test]
fn run_command_line_custom_terminal_setting_is_used() {
    let (root, _right_dir, mut state, requests) = terminal_state(Ok(()));
    let proj = root.path().join("proj");
    state.settings.programs.terminal = "pwsh.exe".to_string();
    state.settings.programs.terminal_arguments = "-NoExit -Command {command}".to_string();
    state.command_line = "Get-ChildItem".to_string();

    state.run_command_line(state.active);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: PathBuf::from("pwsh.exe"),
            args: LaunchArgs::Raw("-NoExit -Command Get-ChildItem".to_string()),
            cwd: proj.clone(),
        }]
    );

    state.settings.programs.terminal = r#"  "C:\Tools\term.exe"  "#.to_string();
    state.settings.programs.terminal_arguments = "-e".to_string();
    state.command_line = "dir /b".to_string();

    state.run_command_line(state.active);

    assert_eq!(
        requests.borrow()[1],
        LaunchRequest::Program {
            program: PathBuf::from(r"C:\Tools\term.exe"),
            args: LaunchArgs::Raw("-e dir /b".to_string()),
            cwd: proj,
        }
    );
}

/// F21.1: `cd` forms are handled by F12 and never reach the launcher, even
/// when the path does not exist (the `cd nosuch` error keeps the text).
#[test]
fn run_command_line_cd_forms_never_reach_the_launcher() {
    // Each form on a fresh state: `cd` navigates, so the next form would
    // otherwise start from a different folder.
    for typed in ["cd src", "CD ..", "cd /d src", "cd"] {
        let (_root, _right_dir, mut state, requests) = terminal_state(Ok(()));
        state.command_line = typed.to_string();

        state.run_command_line(state.active);

        assert!(requests.borrow().is_empty(), "{typed:?} must not launch");
    }

    let (_root, _right_dir, mut state, requests) = terminal_state(Ok(()));
    state.command_line = "cd nosuch".to_string();
    state.run_command_line(state.active);
    assert!(requests.borrow().is_empty(), "a failing cd starts nothing");
    assert_eq!(state.command_line, "cd nosuch", "F12.8: the text stays");
    assert!(matches!(state.dialog, Some(Dialog::Error { .. })));
}

/// F21.1: an empty or whitespace-only line starts nothing and does not clear
/// the field (F12.4).
#[test]
fn run_command_line_empty_line_starts_nothing() {
    let (_root, _right_dir, mut state, requests) = terminal_state(Ok(()));
    state.command_line = "   ".to_string();

    state.run_command_line(state.active);

    assert!(requests.borrow().is_empty());
    assert_eq!(state.command_line, "   ");
    assert!(state.dialog.is_none());
}

/// F21.6: a launcher error shows its message in an Error dialog, and the
/// text stays in the field.
#[test]
fn run_command_line_launcher_error_shows_dialog_and_keeps_the_text() {
    let (_root, _right_dir, mut state, requests) =
        terminal_state(Err("Cannot start \"cmd.exe\": not found".to_string()));
    state.command_line = "dir /b".to_string();

    state.run_command_line(state.active);

    assert_eq!(requests.borrow().len(), 1, "the launch was attempted once");
    assert_eq!(state.command_line, "dir /b");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "Cannot start \"cmd.exe\": not found".to_string()
        })
    );
}

/// F21.5 with F12.7: a successful start closes an open quick search.
#[test]
fn run_command_line_run_success_closes_an_open_search() {
    let (_root, _right_dir, mut state, _requests) = terminal_state(Ok(()));
    state.search = Some(QuickSearch {
        query: "s".to_string(),
        status: SearchStatus::Found,
    });
    state.command_line = "dir /b".to_string();

    state.run_command_line(state.active);

    assert!(state.search.is_none(), "an open search must close");
}

/// F12.5's "`cd` alone: does nothing, and the field is cleared" - distinct
/// from the empty/whitespace-only case below, which does *not* clear the
/// field.
#[test]
fn run_command_line_bare_cd_clears_the_field_and_does_nothing_else() {
    let (_root, _right_dir, mut state) = f12_state();
    let path_before = state.left.path.clone();
    state.command_line = "  cd  ".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, path_before);
    assert_eq!(state.command_line, "");
    assert!(state.dialog.is_none());
}

/// F12.4's "Enter on an empty or whitespace-only field ... does nothing
/// else" - unlike bare `cd` above, the field's (whitespace) text is left
/// exactly as it was.
#[test]
fn run_command_line_whitespace_only_text_does_nothing_and_keeps_the_text() {
    let (_root, _right_dir, mut state) = f12_state();
    let path_before = state.left.path.clone();
    state.command_line = "   ".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, path_before);
    assert_eq!(state.command_line, "   ");
    assert!(state.dialog.is_none());
}

/// F12.7: a successful `cd` clears marks and closes an open quick search,
/// not just the field and the panel's own directory.
#[test]
fn run_command_line_success_clears_marks_and_closes_an_open_search() {
    let (_root, _right_dir, mut state) = f12_state();
    state.left.focus_name("src"); // row 0 is `..`, so move onto a real entry first.
    state.left.toggle_mark();
    assert!(state.left.is_marked(state.left.cursor), "sanity: marked");
    state.search = Some(QuickSearch {
        query: "s".to_string(),
        status: SearchStatus::Found,
    });
    state.command_line = "cd src".to_string();

    state.run_command_line(state.active);

    assert!(
        (0..state.left.entries.len()).all(|i| !state.left.is_marked(i)),
        "F12.7: marks must be cleared"
    );
    assert!(state.search.is_none(), "F12.7: an open search must close");
}

/// F12.8's "exists but cannot be read" case (F1.11): a genuine Windows
/// access-denied target (real `icacls` deny, not just a missing path) exists
/// and is a directory, so `run_command_line`'s own existence/is-a-directory
/// check passes, but the subsequent `change_dir` still fails - giving the
/// `Cannot open "<path>": <reason>` message rather than either of the other
/// two F12.8 messages.
#[cfg(windows)]
#[test]
fn run_command_line_cd_into_a_real_access_denied_directory_shows_cannot_open_error() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    let locked = proj.join("locked");
    std::fs::create_dir(&locked).expect("create locked dir");
    let path_before = state.left.path.clone();

    // Guard is declared after `root` so it drops (restoring access) before
    // `root` drops, even on panic/early return.
    let _guard = DenyReadGuard::new(&locked);

    state.command_line = "cd locked".to_string();
    state.run_command_line(state.active);

    assert_eq!(state.left.path, path_before);
    assert_eq!(state.command_line, "cd locked");
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            let expected_prefix = format!("Cannot open \"{}\": ", locked.display());
            assert!(
                message.starts_with(&expected_prefix),
                "expected the message to start with {expected_prefix:?}, got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// F12.9's `cd "C:\Program Files"` example: a quoted absolute path with a
/// space in it, resolved against a real directory (also named `Program
/// Files`, the same way DESIGN.md's own example does) created directly under
/// the tempdir tree, not `proj`.
#[test]
fn run_command_line_cd_quoted_absolute_path_with_a_space_navigates() {
    let (root, _right_dir, mut state) = f12_state();
    let target = root.path().join("Program Files");
    std::fs::create_dir(&target).expect("create Program Files");
    state.command_line = format!("cd \"{}\"", target.display());

    state.run_command_line(state.active);

    assert_eq!(state.left.path, target);
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.command_line, "");
    assert!(state.dialog.is_none());
}

/// F12.9's `cd C:/Program Files` example: the `/` separator form of an
/// absolute path (no quotes needed - `cmdline::parse` keeps the whole
/// trimmed remainder as one argument, embedded space and all).
#[test]
fn run_command_line_cd_absolute_path_with_forward_slashes_navigates() {
    let (root, _right_dir, mut state) = f12_state();
    let target = root.path().join("Program Files");
    std::fs::create_dir(&target).expect("create Program Files");
    let with_forward_slashes = target.display().to_string().replace('\\', "/");
    state.command_line = format!("cd {with_forward_slashes}");

    state.run_command_line(state.active);

    assert_eq!(state.left.path, target);
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.command_line, "");
    assert!(state.dialog.is_none());
}

/// F12.9's `cd /d C:\Program Files` example: the `/d` switch, accepted and
/// ignored, in front of an absolute path.
#[test]
fn run_command_line_cd_d_switch_with_absolute_path_navigates() {
    let (root, _right_dir, mut state) = f12_state();
    let src = root.path().join("proj").join("src");
    state.command_line = format!("cd /d {}", src.display());

    state.run_command_line(state.active);

    assert_eq!(state.left.path, src);
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.command_line, "");
    assert!(state.dialog.is_none());
}

/// F12.9's `cd \` example, from a panel whose current directory is a direct
/// child of the real drive root (not just of the tempdir tree) - this is the
/// one case where `\` alone (the active panel's drive root, F12.6) is also
/// the *parent* of the current directory, so it must land on the directory
/// just left (F12.7, `go_up`-equivalent landing), not row 0. Reads the real
/// drive root and one of its existing children (the tempdir's own ancestor,
/// guaranteed to exist since the tempdir itself lives under it) but never
/// writes to either, the same allowance `ui/mod.rs`'s own `go_root`-adjacent
/// tests use.
#[test]
fn run_command_line_cd_backslash_from_a_direct_child_of_the_drive_root_lands_on_the_directory_just_left(
) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let drive_root: PathBuf = left_dir.path().components().take(2).collect();
    let child_of_root: PathBuf = left_dir.path().components().take(3).collect();
    let left = PanelState::open(child_of_root.clone()).expect("open child of drive root");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.command_line = "cd \\".to_string();

    state.run_command_line(state.active);

    assert_eq!(state.left.path, drive_root);
    let expected_name = child_of_root
        .file_name()
        .and_then(|n| n.to_str())
        .expect("child_of_root has a file name");
    let cursor_name = &state.left.entries[state.left.cursor].name;
    assert_eq!(cursor_name, expected_name);
    assert_eq!(state.command_line, "");
}

/// F12.9's `cd ..\..\..\..` example, "`..` at a root stays at the root"
/// (F12.6): unlike DESIGN.md's own two-level `D:\Code\proj` example, a
/// tempdir's real absolute path can be nested arbitrarily deep below the
/// real drive root, so this uses enough `..` segments to overshoot the
/// *entire* real path (not a hard-coded 4) to reliably land on the real
/// drive root regardless of how deep the test machine's temp folder is
/// nested, with no F12.8 error along the way.
#[test]
fn run_command_line_cd_dotdot_past_the_root_lands_on_the_drive_root_without_erroring() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    let drive_root: PathBuf = proj.components().take(2).collect();
    let up_levels = proj.components().count() + 5;
    let arg = vec![".."; up_levels].join("\\");
    state.command_line = format!("cd {arg}");

    state.run_command_line(state.active);

    assert_eq!(state.left.path, drive_root);
    assert_eq!(state.command_line, "");
    assert!(state.dialog.is_none());
}

/// F12.7: `current.parent() == Some(target)`'s job is deciding whether a
/// `cd` lands with the cursor re-focused on the directory just left (via
/// `PanelState::focus_name_ignore_case`) rather than on row 0 (plain
/// `change_dir`) - that comparison must be case-insensitive like every
/// other same-folder comparison in this codebase (`settings::same_folder`,
/// T31), since Windows paths are. `cd D:\code` from `D:\Code\proj` really is
/// a request to go to the parent even though the typed text differs from
/// the real directory's case byte-for-byte. This also checks F12.6's typed
/// case is kept on the resolved path itself, not just used for the landing
/// decision.
#[test]
fn run_command_line_cd_to_the_parent_with_different_letter_case_keeps_typed_case_and_focuses_child()
{
    let (root, _right_dir, mut state) = f12_state();
    let differently_cased_parent = root.path().to_string_lossy().to_uppercase();
    assert!(
        same_folder(std::path::Path::new(&differently_cased_parent), root.path()),
        "sanity: the differently-cased text must still name the same folder"
    );
    state.command_line = format!("cd {differently_cased_parent}");

    state.run_command_line(state.active);

    assert_eq!(
        state.left.path,
        std::path::Path::new(&differently_cased_parent),
        "the resolved path must keep the letter case the user typed (F12.6), \
         not the real on-disk case"
    );
    let cursor_name = &state.left.entries[state.left.cursor].name;
    assert_eq!(
        cursor_name, "proj",
        "cursor must still land on the directory just left, matching go_up's landing"
    );
    assert_eq!(state.command_line, "");
}

/// F12.7/F12.6 regression: `cd PROJ` (typed uppercase) first navigates into
/// a directory whose real on-disk name is lower-case `proj`, keeping the
/// user-typed case on `left.path` per F12.6; `cd ..` right after that must
/// still land the cursor back on `proj`, not row 0/`..`. The sibling
/// directories `aaa` and `zzz` make sure this can't pass by accident (e.g.
/// by a coincidental row-0-happens-to-be-right placement): only a real
/// exact-then-case-insensitive lookup (`PanelState::focus_name_ignore_case`,
/// shared with `PanelState::go_up`) finds `proj` starting from the
/// differently-cased `left_name` ("PROJ") the `cd ..` handling derives from
/// `left.path`.
#[test]
fn run_command_line_cd_dotdot_after_cd_with_different_case_focuses_child_case_insensitively() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(root.path().join("aaa")).expect("create aaa");
    std::fs::create_dir(root.path().join("proj")).expect("create proj");
    std::fs::create_dir(root.path().join("zzz")).expect("create zzz");

    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(root.path().to_path_buf()).expect("open root");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);

    state.command_line = "cd PROJ".to_string();
    state.run_command_line(state.active);
    assert_eq!(
        state.left.path.file_name().and_then(|n| n.to_str()),
        Some("PROJ"),
        "sanity: the panel's path keeps the user-typed case (F12.6)"
    );

    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);

    assert_eq!(state.left.path, root.path());
    let cursor_name = &state.left.entries[state.left.cursor].name;
    assert_eq!(
        cursor_name, "proj",
        "cursor must land on the real, differently-cased child 'proj', not row 0/'..'"
    );
}

// ---- T100 (F30): command-line history storage and recording -------------

/// `f12_state` with `settings_location` pointing at a real tempdir, so
/// `run_command_line`'s recording actually saves a file each test can read
/// back with [`load_history`].
fn history_state() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    SettingsLocation,
    AppState,
) {
    let (root, right_dir, mut state) = f12_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    (root, right_dir, settings_dir, loc, state)
}

/// The `commands` list the settings file at `loc` actually holds (oldest
/// first) - panics if the file can't be loaded, the same shape as the
/// bookmark tests' `load_bookmarks`.
fn load_history(loc: &SettingsLocation) -> Vec<String> {
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(settings) => settings.command_history.commands,
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F30.1/F30.2: a successful `cd`, a failing `cd` (the F12.8 error), bare
/// `cd`, and a terminal command - both a launcher success and a launcher
/// failure (F21.6) - are each recorded, newest last, in both
/// `state.settings` and the file.
#[test]
fn run_command_line_records_cd_and_terminal_commands_successes_and_failures() {
    let (_root, _right_dir, _settings_dir, loc, mut state) = history_state();

    state.command_line = "cd src".to_string();
    state.run_command_line(state.active);
    assert_eq!(
        state.settings.command_history.commands,
        vec!["cd src".to_string()]
    );
    assert_eq!(load_history(&loc), state.settings.command_history.commands);

    state.command_line = "cd nosuch".to_string();
    state.run_command_line(state.active);
    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "sanity: F12.8 error"
    );
    assert_eq!(
        state.settings.command_history.commands,
        vec!["cd src".to_string(), "cd nosuch".to_string()]
    );
    assert_eq!(load_history(&loc), state.settings.command_history.commands);
    state.dialog = None;

    state.command_line = "  cd  ".to_string();
    state.run_command_line(state.active);
    assert_eq!(
        state.settings.command_history.commands,
        vec![
            "cd src".to_string(),
            "cd nosuch".to_string(),
            "cd".to_string(),
        ]
    );
    assert_eq!(load_history(&loc), state.settings.command_history.commands);

    // A terminal command whose launcher succeeds.
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    state.command_line = "dir /b".to_string();
    state.run_command_line(state.active);
    assert_eq!(
        state.settings.command_history.commands,
        vec![
            "cd src".to_string(),
            "cd nosuch".to_string(),
            "cd".to_string(),
            "dir /b".to_string(),
        ]
    );
    assert_eq!(load_history(&loc), state.settings.command_history.commands);

    // A terminal command whose launcher fails (F21.6) is recorded too - the
    // text is recorded before the command is handled (F30.1).
    state.launcher = Box::new(RecordingLauncher {
        requests,
        result: Err("Cannot start \"cmd.exe\": not found".to_string()),
    });
    state.command_line = "git status".to_string();
    state.run_command_line(state.active);
    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "sanity: F21.6 error"
    );
    assert_eq!(
        state.settings.command_history.commands,
        vec![
            "cd src".to_string(),
            "cd nosuch".to_string(),
            "cd".to_string(),
            "dir /b".to_string(),
            "git status".to_string(),
        ]
    );
    assert_eq!(load_history(&loc), state.settings.command_history.commands);
}

/// F30.1: Enter on an empty or whitespace-only field records nothing, and
/// (F30.2) never writes a settings file at all.
#[test]
fn run_command_line_empty_or_whitespace_only_records_nothing_and_writes_no_file() {
    let (_root, _right_dir, _settings_dir, loc, mut state) = history_state();

    state.command_line = String::new();
    state.run_command_line(state.active);
    assert_eq!(
        state.settings.command_history.commands,
        Vec::<String>::new()
    );
    assert!(
        !loc.file().exists(),
        "an empty line must not write a settings file"
    );

    state.command_line = "   ".to_string();
    state.run_command_line(state.active);
    assert_eq!(
        state.settings.command_history.commands,
        Vec::<String>::new()
    );
    assert!(
        !loc.file().exists(),
        "a whitespace-only line must not write a settings file"
    );
}

/// F30.1's "no duplicates" rule, driven through `run_command_line`: after
/// `dir /b` then `git status`, submitting `  dir /b  ` (trimmed first) moves
/// it to the newest position instead of appending a duplicate, leaving
/// `git status`, `dir /b`.
#[test]
fn run_command_line_resubmitting_a_trimmed_duplicate_moves_it_to_the_newest_position() {
    let (_root, _right_dir, _settings_dir, loc, mut state) = history_state();
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests,
        result: Ok(()),
    });

    state.command_line = "dir /b".to_string();
    state.run_command_line(state.active);
    state.command_line = "git status".to_string();
    state.run_command_line(state.active);
    state.command_line = "  dir /b  ".to_string();
    state.run_command_line(state.active);

    assert_eq!(
        state.settings.command_history.commands,
        vec!["git status".to_string(), "dir /b".to_string()]
    );
    assert_eq!(load_history(&loc), state.settings.command_history.commands);
}

/// `run_command_line` while a dialog is open (the existing guard at its top)
/// records nothing - no change to `state.settings` and no file written.
#[test]
fn run_command_line_while_a_dialog_is_open_records_nothing() {
    let (_root, _right_dir, _settings_dir, loc, mut state) = history_state();
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });
    state.command_line = "dir /b".to_string();

    state.run_command_line(state.active);

    assert_eq!(
        state.settings.command_history.commands,
        Vec::<String>::new()
    );
    assert!(!loc.file().exists());
}

/// F30.2's "a failed save is silent" (Q151), the no-location case (F6.9):
/// the command is still recorded in `state.settings` for this session, no
/// Error dialog opens, and the command is still handled as usual.
#[test]
fn run_command_line_with_no_settings_location_records_in_memory_only_and_still_handles_the_command()
{
    let (root, _right_dir, mut state) = f12_state();
    assert!(
        state.settings_location.is_none(),
        "sanity: no settings_location configured"
    );
    state.command_line = "cd src".to_string();

    state.run_command_line(state.active);

    assert_eq!(
        state.settings.command_history.commands,
        vec!["cd src".to_string()]
    );
    assert_eq!(state.left.path, root.path().join("proj").join("src"));
    assert_eq!(state.command_line, "", "the cd is still handled");
    assert!(
        state.dialog.is_none(),
        "a failed save must never open a dialog (Q151)"
    );
}

/// F30.2's "a failed save is silent" (Q151), a genuine I/O-failure case
/// rather than the no-location one above: `settings_location` is `Some`,
/// but a regular file already sits exactly where `save_to` needs to create
/// a directory (the same failure-injection idea
/// `f17_7_a_settings_save_failure_never_blocks_the_close` uses). The command
/// is still recorded in `state.settings` for this session, no Error dialog
/// opens, no settings file is written, and the command is still handled.
#[test]
fn run_command_line_with_a_blocked_settings_folder_records_in_memory_only_and_stays_silent() {
    let (root, _right_dir, mut state) = f12_state();
    let outer = tempfile::tempdir().expect("tempdir");
    let blocked_folder = outer.path().join("settings_folder");
    std::fs::write(&blocked_folder, b"not a directory").expect("create blocking file");
    let loc = SettingsLocation::in_app_dir(blocked_folder.clone());
    state.settings_location = Some(loc.clone());

    state.command_line = "cd src".to_string();
    state.run_command_line(state.active);

    assert!(
        blocked_folder.is_file(),
        "sanity: the blocking file must still be a plain file, not \
         replaced by a directory"
    );
    assert!(
        !loc.file().exists(),
        "the save must have genuinely failed - no settings.toml should \
         exist under the blocked folder"
    );
    assert_eq!(
        state.settings.command_history.commands,
        vec!["cd src".to_string()],
        "the entry is still in the history for this session"
    );
    assert_eq!(state.left.path, root.path().join("proj").join("src"));
    assert_eq!(state.command_line, "", "the cd is still handled");
    assert!(
        state.dialog.is_none(),
        "a failed save must never open a dialog (Q151), even when the \
         failure comes from a real I/O error rather than a missing location"
    );
}

/// 5.17 "Settings OK": a command recorded while the Settings window was
/// open is kept by OK, both in `state.settings` and in the saved file - the
/// draft (which never shows history controls) cannot undo it.
#[test]
fn settings_ok_keeps_a_command_recorded_through_the_command_line_while_it_was_open() {
    let (_left, _right, a, mut state) = f6_16_state();

    state.dispatch(Command::OpenSettings);
    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);
    let recorded = state.settings.command_history.commands.clone();
    assert_eq!(recorded, vec!["cd ..".to_string()]);

    state.confirm_settings();

    assert_eq!(state.settings.command_history.commands, recorded);
    match settings::load_from(&a.path().join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.command_history.commands, recorded),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// The same, when OK also moves the settings folder (F6.15/F6.16): the
/// recorded command is in the moved file, not left behind in the old one.
#[test]
fn settings_ok_with_a_changed_folder_keeps_a_recorded_command_in_the_moved_file() {
    let (_left, _right, _a, mut state) = f6_16_state();
    let t = tempfile::tempdir().expect("tempdir");
    let new_folder = t.path().join("sub");

    state.dispatch(Command::OpenSettings);
    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);
    let recorded = state.settings.command_history.commands.clone();
    assert_eq!(recorded, vec!["cd ..".to_string()]);

    if let Some(draft) = state.settings_window.as_mut() {
        draft.folder_text = new_folder.display().to_string();
    }
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "sanity: the move succeeded"
    );
    assert_eq!(state.settings.command_history.commands, recorded);
    match settings::load_from(&new_folder.join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.command_history.commands, recorded),
        other => panic!("expected the moved file to load back, got {other:?}"),
    }
}

/// 5.17 "Settings OK": Cancel changes nothing - a command recorded before
/// opening the window is still there afterwards, unaffected by anything
/// done to the draft in between.
#[test]
fn cancel_settings_leaves_a_recorded_command_in_the_history_unchanged() {
    let (_left, _right, a, mut state) = f6_16_state();
    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);
    let recorded = state.settings.command_history.commands.clone();
    assert_eq!(recorded, vec!["cd ..".to_string()]);

    state.dispatch(Command::OpenSettings);
    if let Some(draft) = state.settings_window.as_mut() {
        draft.settings.quick_search.mode = MatchMode::Regex;
    }
    state.cancel_settings();

    assert_eq!(
        state.settings.command_history.commands, recorded,
        "Cancel changes nothing"
    );
    match settings::load_from(&a.path().join("settings.toml")) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.command_history.commands, recorded),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

// ---- T101 (F30): history popup model, commands and keys -----------------

/// DESIGN.md's F30 "example history", oldest to newest: `cd D:\Projects`,
/// `git status`, `dir /b`, `git log --oneline`, `notepad todo.txt`.
fn example_history() -> Vec<String> {
    vec![
        "cd D:\\Projects".to_string(),
        "git status".to_string(),
        "dir /b".to_string(),
        "git log --oneline".to_string(),
        "notepad todo.txt".to_string(),
    ]
}

/// `two_panel_state` with `settings.command_history.commands` set to the
/// F30 example history. Unlike T100's `history_state`, the model/dispatch
/// side of F30 (T101) never saves anything to disk, so this needs no real
/// `settings_location`.
fn history_menu_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.settings.command_history.commands = example_history();
    (left_dir, right_dir, state)
}

/// F30.3: with the field empty, every entry matches, and the newest
/// (`notepad todo.txt`, index 4) is highlighted; the popup's `query` starts
/// out as the (empty) field text, and opening it asks the UI to focus and
/// re-cursor the field.
#[test]
fn history_menu_opens_with_the_newest_match_and_requests_focus() {
    let (_l, _r, mut state) = history_menu_state();

    state.dispatch(Command::HistoryMenu);

    let menu = state.history_menu.as_ref().expect("the popup should open");
    assert_eq!(menu.highlighted, Some(4));
    assert_eq!(menu.query, "");
    assert!(state.command_line_focus_request);
}

/// F30.6: `HistoryOlder`/`HistoryNewer` move within `history_matches()` -
/// with every entry matching, that's just the raw index.
#[test]
fn history_older_and_newer_move_within_the_matches() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(4));

    state.dispatch(Command::HistoryOlder);
    state.dispatch(Command::HistoryOlder);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(2));

    state.dispatch(Command::HistoryNewer);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(3));
}

/// F30.6: "They stop at the oldest and the newest entry (no wrap-around)."
#[test]
fn history_older_and_newer_stop_at_the_oldest_and_newest_entry() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);

    state.history_menu.as_mut().unwrap().highlighted = Some(0);
    state.dispatch(Command::HistoryOlder);
    assert_eq!(
        state.history_menu.as_ref().unwrap().highlighted,
        Some(0),
        "already at the oldest match: HistoryOlder is a no-op"
    );

    state.history_menu.as_mut().unwrap().highlighted = Some(4);
    state.dispatch(Command::HistoryNewer);
    assert_eq!(
        state.history_menu.as_ref().unwrap().highlighted,
        Some(4),
        "already at the newest match: HistoryNewer is a no-op"
    );
}

/// T122 (UX review finding 31): `HistoryMenu::nav_generation` is bumped by
/// every `HistoryOlder`/`HistoryNewer` dispatch that finds the popup open,
/// including the no-op case (already at the oldest/newest match) -
/// `ui/command_line.rs::history_popup` relies on this to re-scroll a
/// manually-scrolled highlight back into view even when the keypress itself
/// moves nothing.
#[test]
fn history_nav_generation_bumps_even_on_a_no_op_move_at_the_edge() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    let gen0 = state.history_menu.as_ref().unwrap().nav_generation;
    assert_eq!(gen0, 0, "a freshly opened popup starts at generation 0");

    // Already at the newest match (index 4, where the popup opens):
    // HistoryNewer is a no-op on `highlighted`, but must still bump
    // `nav_generation`.
    state.dispatch(Command::HistoryNewer);
    let menu = state.history_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, Some(4), "HistoryNewer is a no-op here");
    assert_ne!(
        menu.nav_generation, gen0,
        "HistoryNewer must still bump nav_generation even as a no-op"
    );
    let gen1 = menu.nav_generation;

    // Move to the oldest match, then HistoryOlder is a no-op there too, and
    // must still bump the generation again.
    state.history_menu.as_mut().unwrap().highlighted = Some(0);
    state.dispatch(Command::HistoryOlder);
    let menu = state.history_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, Some(0));
    assert_ne!(
        menu.nav_generation, gen1,
        "HistoryOlder must bump nav_generation even as a no-op"
    );

    // The commands are ignored while no popup is open - nothing to bump.
    state.dispatch(Command::HistoryClose);
    state.dispatch(Command::HistoryOlder);
    assert!(state.history_menu.is_none());
}

/// F30.7: chooses the highlighted entry, closing the popup, putting its
/// text into the field, and requesting focus - without running it (no
/// launcher call) or touching the history itself.
#[test]
fn history_choose_closes_the_popup_puts_the_entry_in_the_field_and_runs_nothing() {
    let (_l, _r, mut state) = history_menu_state();
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    let history_before = state.settings.command_history.commands.clone();

    state.dispatch(Command::HistoryMenu);
    state.history_menu.as_mut().unwrap().highlighted = Some(3);

    state.dispatch(Command::HistoryChoose);

    assert!(state.history_menu.is_none(), "the popup closes");
    assert_eq!(state.command_line, "git log --oneline");
    assert!(state.command_line_focus_request);
    assert!(
        requests.borrow().is_empty(),
        "choosing never launches anything"
    );
    assert_eq!(
        state.settings.command_history.commands, history_before,
        "choosing never touches the history itself"
    );
}

/// F30.7/5.17 "Dispatch": `command_line_focus_request` is set by
/// `choose_history` itself, a second code path independent of
/// `HistoryMenu`'s own request (the flag is also set when the popup
/// *opens*). Clearing the flag right after opening, before choosing, rules
/// out the assertion merely observing leftover state from the `HistoryMenu`
/// dispatch above it.
#[test]
fn history_choose_sets_the_focus_request_independently_of_history_menu_opening() {
    let (_l, _r, mut state) = history_menu_state();

    state.dispatch(Command::HistoryMenu);
    state.history_menu.as_mut().unwrap().highlighted = Some(3);
    state.command_line_focus_request = false;

    state.dispatch(Command::HistoryChoose);

    assert!(
        state.command_line_focus_request,
        "choose_history must set the flag itself, not rely on HistoryMenu's \
         earlier request"
    );
}

/// F30.5: typing filters the list and re-highlights the newest match, and
/// `HistoryChoose`/`HistoryOlder`/`HistoryNewer` all do nothing once
/// nothing matches - the popup stays open.
#[test]
fn history_menu_filter_and_moves_follow_the_example_history() {
    let (_l, _r, mut state) = history_menu_state();

    state.command_line = "git".to_string();
    state.dispatch(Command::HistoryMenu);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(3));

    state.dispatch(Command::HistoryOlder);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(1));
    state.dispatch(Command::HistoryOlder);
    assert_eq!(
        state.history_menu.as_ref().unwrap().highlighted,
        Some(1),
        "already at the oldest match: no-op"
    );

    state.command_line = "git s".to_string();
    state.sync_history_filter();
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(1));

    state.command_line = "zz".to_string();
    state.sync_history_filter();
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, None);

    state.dispatch(Command::HistoryChoose);
    assert!(
        state.history_menu.is_some(),
        "nothing highlighted: the popup stays open"
    );
    assert_eq!(state.command_line, "zz");

    state.dispatch(Command::HistoryOlder);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, None);
    state.dispatch(Command::HistoryNewer);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, None);
}

/// F30.5: `sync_history_filter` re-highlights to the *newest* match of the
/// new filter, not the oldest and not whatever was highlighted before -
/// this needs several matches whose newest differs from the stale
/// highlight to actually distinguish the three. With the field empty,
/// every entry matches and the newest (index 4) is highlighted; two
/// `HistoryOlder` presses move that down to index 2 ("dir /b"), which
/// matches neither "git status" (1) nor "git log --oneline" (3). Filtering
/// to "git" then must highlight index 3, the newest of `{1, 3}` - index 1
/// (the oldest of the two, and `history_matches("git").first()`) would
/// mean `sync_history_filter` picked the oldest match instead of the
/// newest, and index 2 (unchanged) would mean it kept the stale highlight.
#[test]
fn sync_history_filter_rehighlights_to_the_newest_match_of_the_new_filter() {
    let (_l, _r, mut state) = history_menu_state();

    state.dispatch(Command::HistoryMenu);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(4));
    state.dispatch(Command::HistoryOlder);
    state.dispatch(Command::HistoryOlder);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, Some(2));

    state.command_line = "git".to_string();
    state.sync_history_filter();
    assert_eq!(
        state.history_menu.as_ref().unwrap().highlighted,
        Some(3),
        "must be the newest git match (3), not the oldest (1) or the stale highlight (2)"
    );
}

/// F30.4/F30.3: "It opens even when the history is empty." Nothing is
/// highlighted, and `HistoryChoose` does nothing (the popup stays open).
#[test]
fn history_menu_with_an_empty_history_opens_with_nothing_highlighted() {
    let (_l, _r, mut state) = two_panel_state();
    assert!(state.settings.command_history.commands.is_empty());

    state.dispatch(Command::HistoryMenu);
    assert_eq!(state.history_menu.as_ref().unwrap().highlighted, None);

    state.dispatch(Command::HistoryChoose);
    assert!(state.history_menu.is_some(), "the popup stays open");
    assert_eq!(state.command_line, "");
}

/// 5.17 "Dispatch": the four `History*` commands other than `HistoryMenu`
/// are ignored while no popup is open.
#[test]
fn history_commands_other_than_menu_are_ignored_while_no_popup_is_open() {
    let (_l, _r, mut state) = history_menu_state();
    let command_line_before = state.command_line.clone();

    for cmd in [
        Command::HistoryOlder,
        Command::HistoryNewer,
        Command::HistoryChoose,
        Command::HistoryClose,
    ] {
        state.dispatch(cmd);
    }

    assert!(state.history_menu.is_none());
    assert_eq!(state.command_line, command_line_before);
}

/// F30.3: "Ignored while it is already open" - a second `HistoryMenu`
/// changes nothing about the popup already open.
#[test]
fn history_menu_while_already_open_changes_nothing() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    state.history_menu.as_mut().unwrap().highlighted = Some(2);
    let menu_before = state.history_menu.clone();

    state.dispatch(Command::HistoryMenu);

    assert_eq!(state.history_menu, menu_before);
}

/// F30.3/F10.2: `HistoryMenu` is ignored while a modal dialog
/// (`Dialog::MkDir`, standing in for "any modal dialog") is open.
#[test]
fn history_menu_is_ignored_while_a_dialog_is_open() {
    let (_l, _r, mut state) = history_menu_state();
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.dispatch(Command::HistoryMenu);

    assert!(state.history_menu.is_none());
}

/// F30.3: "Like any other command ... closes an open quick search first."
#[test]
fn history_menu_closes_an_open_quick_search() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some(), "sanity: the search should be open");

    state.dispatch(Command::HistoryMenu);

    assert!(state.search.is_none(), "the open search is closed first");
    assert!(state.history_menu.is_some());
}

/// F30.3: "the key ends a Shift sweep (F7.4)".
#[test]
fn history_menu_ends_a_shift_sweep() {
    let (_l, _r, mut state) = history_menu_state();
    // A sweep with s = false: the start row (1) was marked, so SelectDown
    // unmarks it and moves on to row 2.
    state.left.cursor = 1;
    state.left.toggle_mark_at(1);
    state.dispatch(Command::SelectDown);
    assert!(!state.left.is_marked(1));

    state.dispatch(Command::HistoryMenu);
    state.dispatch(Command::SelectDown);

    assert!(
        state.left.is_marked(2),
        "the popup ended the sweep, so this SelectDown recomputes s (row 2 \
         is unmarked, so s = true) instead of reusing s = false"
    );
}

/// 5.17 "Dispatch": any command that isn't a `History*` one closes the open
/// popup first (mirroring the drive menu's/bookmark popup's own version of
/// this rule).
#[test]
fn dispatching_cursor_down_while_the_history_popup_is_open_closes_it_first() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    assert!(state.history_menu.is_some());

    state.dispatch(Command::CursorDown);

    assert!(state.history_menu.is_none(), "the popup closes first");
    assert_eq!(state.left.cursor, 1, "then CursorDown runs as usual");
}

/// 5.17 "Dispatch": `DriveMenu(Left)` and `BookmarkMenu` each close an open
/// history popup first, so at most one of the three is ever open.
#[test]
fn drive_menu_and_bookmark_menu_close_an_open_history_popup() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;

    state.dispatch(Command::HistoryMenu);
    assert!(
        state.history_menu.is_some(),
        "sanity: the popup should be open"
    );
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(
        state.history_menu.is_none(),
        "DriveMenu(Left) closes the open history popup first"
    );
    assert!(state.drive_menu.is_some());

    state.drive_menu = None;
    state.dispatch(Command::HistoryMenu);
    assert!(
        state.history_menu.is_some(),
        "sanity: the popup should be open"
    );
    state.dispatch(Command::BookmarkMenu);
    assert!(
        state.history_menu.is_none(),
        "BookmarkMenu closes the open history popup first"
    );
    assert!(state.bookmark_menu.is_some());
}

/// 5.17 "Dispatch": `HistoryMenu` closes an open drive menu and an open
/// bookmark popup, the symmetric half of the rule above.
#[test]
fn history_menu_closes_an_open_drive_menu_and_bookmark_popup() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(
        state.drive_menu.is_some(),
        "sanity: the menu should be open"
    );

    state.dispatch(Command::HistoryMenu);

    assert!(
        state.drive_menu.is_none(),
        "HistoryMenu closes the open drive menu first"
    );
    assert!(state.history_menu.is_some());

    state.history_menu = None;
    state.dispatch(Command::BookmarkMenu);
    assert!(
        state.bookmark_menu.is_some(),
        "sanity: the popup should be open"
    );

    state.dispatch(Command::HistoryMenu);

    assert!(
        state.bookmark_menu.is_none(),
        "HistoryMenu closes the open bookmark popup first"
    );
    assert!(state.history_menu.is_some());
}

/// F23.2/F30.8: `begin_path_edit` closes an open history popup first.
#[test]
fn begin_path_edit_closes_an_open_history_popup() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    assert!(
        state.history_menu.is_some(),
        "sanity: the popup should be open"
    );

    state.begin_path_edit(Side::Right);

    assert!(
        state.history_menu.is_none(),
        "the open history popup is closed first"
    );
}

/// F30.8: `run_command_line` closes an open history popup first too (a
/// direct caller could run it while the popup is open).
#[test]
fn run_command_line_closes_an_open_history_popup() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    assert!(
        state.history_menu.is_some(),
        "sanity: the popup should be open"
    );
    state.command_line = String::new();

    state.run_command_line(state.active);

    assert!(state.history_menu.is_none());
}

/// `choose_history`'s own dialog guard (defensive, for direct callers/tests
/// - the keyboard can never reach it while a dialog is open).
#[test]
fn choose_history_does_nothing_while_a_dialog_is_open() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.choose_history(3);

    assert!(
        state.history_menu.is_some(),
        "the popup stays open while a dialog is open"
    );
    assert_eq!(state.command_line, "");
}

/// `choose_history` with an index out of range of `commands`: the popup
/// still closes (it is taken first), but nothing else changes.
#[test]
fn choose_history_out_of_range_only_closes_the_popup() {
    let (_l, _r, mut state) = history_menu_state();
    state.dispatch(Command::HistoryMenu);
    // Reset the flag `HistoryMenu` itself just set, so the assertion below
    // observes only what `choose_history` does.
    state.command_line_focus_request = false;

    state.choose_history(99);

    assert!(state.history_menu.is_none(), "the popup still closes");
    assert_eq!(state.command_line, "", "no change to the field otherwise");
    assert!(!state.command_line_focus_request);
}

// ---- T60 (F20): drive menu model ---------------------------------------

thread_local! {
    /// The fake drive list `fake_list_drives` returns. `set_fake_drives`
    /// resets both this and `FAKE_DRIVE_CALLS` in every test that uses them,
    /// which is what keeps tests independent of each other.
    static FAKE_DRIVES: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// How many times `fake_list_drives` has been called on this thread.
    static FAKE_DRIVE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `AppState::list_drives_fn`'s stand-in: counts the call and returns the
/// list installed by `set_fake_drives`.
fn fake_list_drives() -> Vec<PathBuf> {
    FAKE_DRIVE_CALLS.with(|calls| calls.set(calls.get() + 1));
    FAKE_DRIVES.with(|drives| drives.borrow().clone())
}

fn set_fake_drives(list: Vec<PathBuf>) {
    FAKE_DRIVES.with(|drives| *drives.borrow_mut() = list);
    FAKE_DRIVE_CALLS.with(|calls| calls.set(0));
}

fn fake_drive_calls() -> usize {
    FAKE_DRIVE_CALLS.with(std::cell::Cell::get)
}

/// The uppercase drive letter of a Windows path such as `C:\Temp\x`.
fn letter_of(path: &Path) -> char {
    path.to_str()
        .and_then(|text| text.chars().next())
        .expect("a Windows path with a drive letter")
        .to_ascii_uppercase()
}

/// The drive root (`C:\`) of `path`, the way `PanelState` names a panel's drive.
fn root_of(path: &Path) -> PathBuf {
    path.ancestors()
        .last()
        .expect("a path has at least one ancestor")
        .to_path_buf()
}

/// A drive root that does not exist, with a letter other than `avoid`, so
/// choosing it always fails (F1.11) and never clashes with the tempdir's own
/// letter.
fn missing_drive_root(avoid: char) -> PathBuf {
    (b'D'..=b'Z')
        .rev()
        .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
        .find(|root| !root.exists() && letter_of(root) != avoid)
        .expect("some drive letter must be free for this test")
}

/// `two_panel_state` with the fake drive list `[left tempdir root, a missing
/// root]` installed, the right panel active, and the left panel at its
/// tempdir root. Returns the missing root too.
fn drive_menu_state() -> (tempfile::TempDir, tempfile::TempDir, AppState, PathBuf) {
    let (left_dir, right_dir, mut state) = two_panel_state();
    let missing = missing_drive_root(letter_of(left_dir.path()));
    set_fake_drives(vec![root_of(left_dir.path()), missing.clone()]);
    state.list_drives_fn = fake_list_drives;
    state.active = Side::Right;
    (left_dir, right_dir, state, missing)
}

/// Moves the left panel into a subfolder `sub` of its tempdir (which has two
/// files), so that choosing the tempdir root is a real change.
fn put_left_in_subfolder(state: &mut AppState, left_dir: &tempfile::TempDir) -> PathBuf {
    let sub = left_dir.path().join("sub");
    std::fs::create_dir(&sub).expect("create subfolder");
    File::create(sub.join("x.txt")).expect("create file");
    File::create(sub.join("y.txt")).expect("create file");
    state.left = PanelState::open(sub.clone()).expect("open subfolder");
    sub
}

#[test]
fn drive_menu_opens_highlighting_the_current_drive_without_moving_anything() {
    let (left_dir, _right_dir, mut state, missing) = drive_menu_state();
    let root = root_of(left_dir.path());
    set_fake_drives(vec![missing.clone(), root.clone()]);

    state.dispatch(Command::DriveMenu(Side::Left));

    assert_eq!(
        state.drive_menu,
        Some(commander::app::DriveMenu {
            side: Side::Left,
            drives: vec![missing, root],
            highlighted: 1,
            labels: vec![None, None],
            nav_generation: 0,
        }),
        "the entry for the panel's current drive is highlighted"
    );
    assert_eq!(state.active, Side::Right, "opening changes nothing else");
    assert_eq!(state.left.path, left_dir.path());
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.right.cursor, 0);
    assert_eq!(fake_drive_calls(), 1, "opening reads the drive list once");
}

#[test]
fn drive_menu_highlights_the_first_entry_when_the_current_drive_is_not_listed() {
    let (_left_dir, _right_dir, mut state, missing) = drive_menu_state();
    // The left panel is on its tempdir's drive, which this list does not
    // contain, so the highlight falls back to the first (and only) entry.
    set_fake_drives(vec![missing]);

    state.dispatch(Command::DriveMenu(Side::Left));

    assert_eq!(state.drive_menu.map(|menu| menu.highlighted), Some(0));
}

#[test]
fn drive_menu_up_stops_at_the_first_entry_and_esc_changes_nothing() {
    let (left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.dispatch(Command::DriveMenu(Side::Left));
    state.dispatch(Command::DriveMenuDown);
    assert_eq!(state.drive_menu.as_ref().map(|m| m.highlighted), Some(1));

    state.dispatch(Command::DriveMenuUp);
    state.dispatch(Command::DriveMenuUp);
    state.dispatch(Command::DriveMenuUp);
    assert_eq!(
        state.drive_menu.as_ref().map(|m| m.highlighted),
        Some(0),
        "Up stops at the first entry instead of wrapping"
    );

    state.dispatch(Command::DriveMenuClose);
    assert!(state.drive_menu.is_none());
    assert_eq!(state.left.path, left_dir.path());
    assert_eq!(state.active, Side::Right);
}

/// T122 (UX review finding 31): `DriveMenu::nav_generation` is bumped by
/// every `DriveMenuUp`/`DriveMenuDown`/`DriveMenuHome`/`DriveMenuEnd`
/// dispatch that finds the menu open, including the no-op case (already at
/// that edge of `drives`) - `ui/panel_view.rs::drive_menu_popup` relies on
/// this to re-scroll a manually-scrolled highlight back into view even when
/// the keypress itself moves nothing.
#[test]
fn drive_menu_nav_generation_bumps_even_on_a_no_op_move_at_the_edge() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.dispatch(Command::DriveMenu(Side::Left));
    let gen0 = state.drive_menu.as_ref().unwrap().nav_generation;
    assert_eq!(gen0, 0, "a freshly opened menu starts at generation 0");

    // Already at the first entry: DriveMenuUp is a no-op on `highlighted`,
    // but must still bump `nav_generation`.
    state.dispatch(Command::DriveMenuUp);
    let menu = state.drive_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, 0, "DriveMenuUp is a no-op at the top");
    assert_ne!(
        menu.nav_generation, gen0,
        "DriveMenuUp must still bump nav_generation even as a no-op"
    );
    let gen1 = menu.nav_generation;

    // DriveMenuHome from the top is also a no-op on `highlighted`.
    state.dispatch(Command::DriveMenuHome);
    let menu = state.drive_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, 0);
    assert_ne!(
        menu.nav_generation, gen1,
        "DriveMenuHome must bump nav_generation even as a no-op"
    );

    // Jump to the last entry (a real move), then DriveMenuEnd from there is
    // a no-op on `highlighted` but must still bump `nav_generation` - the
    // bottom-edge counterpart of the top-edge checks above (Finding 31
    // names "Down on the last" explicitly).
    state.dispatch(Command::DriveMenuEnd);
    let last = state.drive_menu.as_ref().unwrap().drives.len() - 1;
    let menu = state.drive_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, last, "End jumps to the last entry");
    let gen2 = menu.nav_generation;

    state.dispatch(Command::DriveMenuEnd);
    let menu = state.drive_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, last, "End at the last entry is a no-op");
    assert_ne!(
        menu.nav_generation, gen2,
        "DriveMenuEnd must bump nav_generation even as a no-op at the bottom"
    );
    let gen3 = menu.nav_generation;

    // DriveMenuDown from the last entry is also a no-op on `highlighted`.
    state.dispatch(Command::DriveMenuDown);
    let menu = state.drive_menu.as_ref().unwrap();
    assert_eq!(menu.highlighted, last, "Down at the bottom is a no-op");
    assert_ne!(
        menu.nav_generation, gen3,
        "DriveMenuDown must bump nav_generation even as a no-op at the bottom"
    );

    // Keys ignored while no menu is open never touch any generation at all
    // (there is nothing to bump).
    state.dispatch(Command::DriveMenuClose);
    state.dispatch(Command::DriveMenuUp);
    assert!(state.drive_menu.is_none());
}

#[test]
fn drive_menu_down_stops_at_the_last_entry_and_home_end_jump() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.dispatch(Command::DriveMenu(Side::Left));

    state.dispatch(Command::DriveMenuEnd);
    state.dispatch(Command::DriveMenuDown);
    assert_eq!(state.drive_menu.as_ref().map(|m| m.highlighted), Some(1));

    state.dispatch(Command::DriveMenuHome);
    assert_eq!(state.drive_menu.as_ref().map(|m| m.highlighted), Some(0));
}

#[test]
fn drive_menu_keys_are_ignored_while_no_menu_is_open() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();

    state.dispatch(Command::DriveMenuDown);
    state.dispatch(Command::DriveMenuChoose);
    state.dispatch(Command::DriveMenuLetter('A'));
    state.dispatch(Command::DriveMenuClose);

    assert!(state.drive_menu.is_none());
    assert_eq!(state.active, Side::Right);
    assert_eq!(state.right.cursor, 0);
    assert_eq!(fake_drive_calls(), 0, "none of them reads the drive list");
}

#[test]
fn drive_menu_letter_chooses_its_drive_and_an_unlisted_letter_keeps_the_menu_open() {
    let (left_dir, _right_dir, mut state, missing) = drive_menu_state();
    let sub = put_left_in_subfolder(&mut state, &left_dir);
    assert_eq!(state.left.path, sub);

    // A letter that is not in the fake list at all (the missing root is
    // listed, so its letter would choose it).
    let unlisted = (b'D'..=b'Z')
        .map(|letter| letter as char)
        .find(|c| *c != letter_of(left_dir.path()) && *c != letter_of(&missing))
        .expect("some letter is unlisted");
    state.dispatch(Command::DriveMenu(Side::Left));
    state.dispatch(Command::DriveMenuLetter(unlisted));
    assert!(
        state.drive_menu.is_some(),
        "an unlisted letter does nothing, and the menu stays open"
    );
    assert_eq!(state.left.path, sub);

    // The tempdir root's letter is listed (first entry), so it chooses it.
    // Lowercase works too: matching is case-insensitive.
    let letter = letter_of(left_dir.path()).to_ascii_lowercase();
    state.dispatch(Command::DriveMenuLetter(letter));
    assert!(state.drive_menu.is_none());
    assert_eq!(state.left.path, root_of(left_dir.path()));
    assert_eq!(state.left.cursor, 0);
    assert_eq!(state.active, Side::Left);
}

#[test]
fn drive_menu_same_side_key_toggles_and_other_side_key_moves_it() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();

    state.dispatch(Command::DriveMenu(Side::Left));
    assert_eq!(state.drive_menu.as_ref().map(|m| m.side), Some(Side::Left));

    state.dispatch(Command::DriveMenu(Side::Right));
    assert_eq!(
        state.drive_menu.as_ref().map(|m| m.side),
        Some(Side::Right),
        "the other side's key moves the menu"
    );
    assert_eq!(
        state.active,
        Side::Right,
        "moving the menu changes no panel"
    );

    state.dispatch(Command::DriveMenu(Side::Right));
    assert!(
        state.drive_menu.is_none(),
        "the menu's own panel's key closes it"
    );

    state.dispatch(Command::DriveMenu(Side::Left));
    assert_eq!(state.drive_menu.as_ref().map(|m| m.side), Some(Side::Left));
}

#[test]
fn choosing_the_tempdir_root_activates_the_panel_and_resets_cursor_and_marks() {
    let (left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    let sub = put_left_in_subfolder(&mut state, &left_dir);
    state.left.cursor = 1;
    state.left.toggle_mark_at(1);
    assert!(state.left.is_marked(1));

    state.dispatch(Command::DriveMenu(Side::Left));
    // The tempdir root is the first entry, so it is highlighted (the sub
    // folder's own drive root is not listed).
    state.dispatch(Command::DriveMenuChoose);

    assert!(state.drive_menu.is_none());
    assert!(state.dialog.is_none());
    assert_eq!(state.active, Side::Left, "the chosen panel becomes active");
    assert_eq!(state.left.path, root_of(left_dir.path()));
    assert_ne!(state.left.path, sub);
    assert_eq!(state.left.cursor, 0);
    assert!(
        (0..state.left.entries.len()).all(|i| !state.left.is_marked(i)),
        "the marks are cleared by the navigation"
    );
}

#[test]
fn choosing_the_root_the_panel_is_already_at_changes_nothing() {
    let (left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.left = PanelState::open(root_of(left_dir.path())).expect("open root");
    state.left.cursor = 2;
    state.left.toggle_mark_at(1);

    state.dispatch(Command::DriveMenu(Side::Left));
    state.dispatch(Command::DriveMenuChoose);

    assert!(state.drive_menu.is_none(), "only the menu closes");
    assert_eq!(state.left.path, root_of(left_dir.path()));
    assert_eq!(state.left.cursor, 2);
    assert!(state.left.is_marked(1));
    assert_eq!(state.active, Side::Right);
}

#[test]
fn choosing_a_missing_drive_shows_an_error_leaves_the_panel_and_rereads_the_list() {
    let (left_dir, _right_dir, mut state, missing) = drive_menu_state();
    let sub = put_left_in_subfolder(&mut state, &left_dir);

    state.dispatch(Command::DriveMenu(Side::Left));
    let calls_after_open = fake_drive_calls();
    state.dispatch(Command::DriveMenuLetter(letter_of(&missing)));

    assert!(state.drive_menu.is_none(), "choosing closes the menu");
    assert!(
        matches!(state.dialog, Some(Dialog::Error { .. })),
        "the F1.11 error is shown"
    );
    assert_eq!(state.left.path, sub, "the panel stays where it was");
    assert_eq!(
        fake_drive_calls(),
        calls_after_open + 1,
        "the failed choice re-reads the drive list (F18.5)"
    );
}

#[test]
fn drive_menu_closes_an_open_quick_search() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some());

    state.dispatch(Command::DriveMenu(Side::Left));

    assert!(state.search.is_none(), "the open search is closed first");
    assert!(state.drive_menu.is_some());
}

#[test]
fn drive_menu_ends_a_shift_sweep() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;
    // A sweep with s = false: the start row (1) was marked, so SelectDown
    // unmarks it and moves on to row 2.
    state.left.cursor = 1;
    state.left.toggle_mark_at(1);
    state.dispatch(Command::SelectDown);
    assert!(!state.left.is_marked(1));

    state.dispatch(Command::DriveMenu(Side::Left));
    state.dispatch(Command::SelectDown);

    assert!(
        state.left.is_marked(2),
        "the menu ended the sweep, so this SelectDown recomputes s (row 2 is \
         unmarked, so s = true) instead of reusing s = false"
    );
}

#[test]
fn drive_menu_is_ignored_while_a_dialog_is_open() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.dispatch(Command::DriveMenu(Side::Left));

    assert!(state.drive_menu.is_none());
    assert_eq!(fake_drive_calls(), 0, "no drive list is read either");
}

#[test]
fn drive_menu_does_not_open_when_no_drives_are_found() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    set_fake_drives(Vec::new());

    state.dispatch(Command::DriveMenu(Side::Left));

    assert!(state.drive_menu.is_none());
    assert_eq!(fake_drive_calls(), 1, "the list was read, and it was empty");
}

#[test]
fn an_empty_drive_list_closes_a_menu_open_on_the_other_side() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(state.drive_menu.is_some());
    set_fake_drives(Vec::new());

    state.dispatch(Command::DriveMenu(Side::Right));

    assert!(
        state.drive_menu.is_none(),
        "the left menu must not stay open with its old list"
    );
}

#[test]
fn dispatching_another_command_while_the_menu_is_open_closes_it_first() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.active = Side::Left;
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(state.drive_menu.is_some());

    state.dispatch(Command::CursorDown);

    assert!(state.drive_menu.is_none(), "the menu closes first");
    assert_eq!(state.left.cursor, 1, "then CursorDown runs as usual");
}

// ---- T108 (F31): volume labels in the drive menu ---------------------------

/// F31.9's own four-drive example: `C:\` -> `Windows`, `D:\` -> empty (no
/// label after cleaning), `E:\` -> `  Backup  ` (cleaned to `Backup`), `F:\`
/// blocks on `gate` until released, then answers `Win11`. Every call is
/// recorded in `calls`, before any blocking, regardless of which drive it is
/// for.
fn f31_volume_lookup(
    calls: Arc<Mutex<Vec<PathBuf>>>,
    gate: Arc<(Mutex<bool>, Condvar)>,
) -> commander::fs::volume::LabelLookup {
    Arc::new(move |root: &Path| {
        calls.lock().expect("calls").push(root.to_path_buf());
        let text = root.to_str().unwrap_or("").to_ascii_uppercase();
        if text == "F:\\" {
            let (is_open, condvar) = &*gate;
            let mut open = is_open.lock().expect("gate");
            while !*open {
                open = condvar.wait(open).expect("gate wait");
            }
        }
        match text.as_str() {
            "C:\\" => Some("Windows".to_string()),
            "D:\\" => Some(String::new()),
            "E:\\" => Some("  Backup  ".to_string()),
            "F:\\" => Some("Win11".to_string()),
            _ => None,
        }
    })
}

/// [`f31_state`]'s return type: the state itself, both tempdirs (kept alive
/// for as long as the state needs real, existing panel paths), the fake
/// lookup's call log and F:\'s gate.
type F31State = (
    AppState,
    tempfile::TempDir,
    tempfile::TempDir,
    Arc<Mutex<Vec<PathBuf>>>,
    Arc<(Mutex<bool>, Condvar)>,
);

/// An `AppState` with two distinct tempdir panels, the fake drive list
/// `C:\ D:\ E:\ F:\` (F31.9) and [`f31_volume_lookup`] installed. Returns the
/// call log and F:\'s gate too.
fn f31_state() -> F31State {
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.list_drives_fn = fake_list_drives;
    set_fake_drives(vec![
        PathBuf::from(r"C:\"),
        PathBuf::from(r"D:\"),
        PathBuf::from(r"E:\"),
        PathBuf::from(r"F:\"),
    ]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    state.set_volume_label_lookup(f31_volume_lookup(calls.clone(), gate.clone()));
    (state, left_dir, right_dir, calls, gate)
}

/// Calls `state.poll_volume_labels()` in a loop until `pred` is true, or
/// panics once `deadline` has passed - never a fixed sleep (the F25/F26 test
/// seam's own approach).
fn poll_volume_labels_until(
    state: &mut AppState,
    deadline: Duration,
    mut pred: impl FnMut(&AppState) -> bool,
) {
    let start = Instant::now();
    loop {
        state.poll_volume_labels();
        if pred(state) {
            return;
        }
        if start.elapsed() > deadline {
            panic!("condition not met within {deadline:?}");
        }
        std::thread::yield_now();
    }
}

/// Waits (with `deadline`, never a fixed sleep) until `calls` holds at least
/// `target` entries, then returns its length - as a plain `usize`, read while
/// the lock is held and released immediately, so a later failing `assert_eq`
/// on that value can never panic while the `Mutex` is still locked (which
/// would otherwise poison it for every other lookup thread still using it).
fn wait_for_calls(calls: &Arc<Mutex<Vec<PathBuf>>>, target: usize, deadline: Duration) -> usize {
    let start = Instant::now();
    loop {
        let len = calls.lock().expect("calls").len();
        if len >= target {
            return len;
        }
        if start.elapsed() > deadline {
            panic!("expected at least {target} calls, got {len} within {deadline:?}");
        }
        std::thread::yield_now();
    }
}

/// [`f31_state`]'s own setup, but with a counting `repaint` installed
/// directly via the public `AppState::volume_labels` field (not
/// `set_volume_label_lookup`'s real one), so a test can wait until a
/// specific number of answers have genuinely landed before acting -
/// `repaint` only fires once an answer is actually sent (`VolumeLabels::
/// refresh`'s spawned thread calls it only after `tx.send` succeeds), so
/// counting it is a reliable proxy for "this many drives have answered",
/// unlike checking any one specific drive's label (`D:`'s own answer is
/// always `None`, so its label can never tell "D: has answered" apart
/// from "D: has not been asked yet").
fn f31_state_with_repaint_count() -> (F31State, Arc<AtomicUsize>) {
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.list_drives_fn = fake_list_drives;
    set_fake_drives(vec![
        PathBuf::from(r"C:\"),
        PathBuf::from(r"D:\"),
        PathBuf::from(r"E:\"),
        PathBuf::from(r"F:\"),
    ]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    state.volume_labels = commander::fs::volume::VolumeLabels::new(
        f31_volume_lookup(calls.clone(), gate.clone()),
        repaint,
    );
    ((state, left_dir, right_dir, calls, gate), count)
}

/// Waits (with `deadline`, never a fixed sleep) until `count` reaches at
/// least `target` - the same approach `wait_for_calls` is for the call log,
/// here for a repaint counter instead.
fn wait_until_repaint_count(count: &Arc<AtomicUsize>, target: usize, deadline: Duration) {
    let start = Instant::now();
    while count.load(Ordering::SeqCst) < target {
        if start.elapsed() > deadline {
            panic!(
                "count only reached {} of {target} within {deadline:?}",
                count.load(Ordering::SeqCst)
            );
        }
        std::thread::yield_now();
    }
}

#[test]
fn drive_menu_labels_fill_in_as_answers_arrive_while_one_drive_stays_pending() {
    let (mut state, _left_dir, _right_dir, calls, _gate) = f31_state();
    let before = calls.lock().expect("calls").len();
    assert_eq!(before, 0, "the lookup has not been called before Alt+F1");

    state.dispatch(Command::DriveMenu(Side::Left));
    let menu = state.drive_menu.as_ref().expect("menu open");
    assert_eq!(menu.labels.len(), menu.drives.len());

    // Every one of the four lookups is called (F's call happens too - it
    // just blocks before answering), then C and E answer.
    let after = wait_for_calls(&calls, 4, Duration::from_secs(5));
    poll_volume_labels_until(&mut state, Duration::from_secs(5), |state| {
        let menu = state.drive_menu.as_ref().expect("menu open");
        menu.labels[0].is_some() && menu.labels[2].is_some()
    });

    let menu = state.drive_menu.as_ref().expect("menu open");
    assert_eq!(
        menu.labels,
        vec![
            Some("Windows".to_string()),
            None,
            Some("Backup".to_string()),
            None,
        ],
        "F: is still pending, so it stays at None"
    );
    assert_eq!(after, 4);
}

#[test]
fn drive_menu_close_and_reopen_shows_earlier_labels_at_once_and_call_count_matches_f31_9() {
    let ((mut state, _left_dir, _right_dir, calls, _gate), repaint_count) =
        f31_state_with_repaint_count();

    state.dispatch(Command::DriveMenu(Side::Left));
    let after_first_open = wait_for_calls(&calls, 4, Duration::from_secs(5));
    assert_eq!(after_first_open, 4);
    // Wait until C, D and E have all genuinely sent their answers (3
    // repaints - F stays blocked and never repaints) before closing and
    // reopening the menu: checking specific drives' labels instead could
    // race against D:'s own in-flight call, since D:'s answer is `None`
    // either way, before it has answered and after.
    wait_until_repaint_count(&repaint_count, 3, Duration::from_secs(5));
    state.poll_volume_labels();

    state.dispatch(Command::DriveMenuClose);
    assert!(state.drive_menu.is_none());

    state.dispatch(Command::DriveMenu(Side::Left));
    let menu = state.drive_menu.as_ref().expect("the menu reopens at once");
    assert_eq!(
        menu.labels,
        vec![
            Some("Windows".to_string()),
            None,
            Some("Backup".to_string()),
            None,
        ],
        "the earlier labels are in `labels` at once, with no polling"
    );

    // F31.9: "That is 7 calls in all" - C, D and E asked again, F not. The
    // second `refresh` already happened (synchronously) inside the dispatch
    // above; only the background threads' own calls still need polling.
    let deadline = Instant::now() + Duration::from_secs(5);
    let after_reopen = loop {
        let len = calls.lock().expect("calls").len();
        if len >= after_first_open + 3 {
            break len;
        }
        state.poll_volume_labels();
        if Instant::now() > deadline {
            panic!(
                "expected {} calls total, got {len} within the deadline",
                after_first_open + 3
            );
        }
        std::thread::yield_now();
    };
    assert_eq!(
        after_reopen,
        after_first_open + 3,
        "C, D and E asked again; F: is not"
    );
}

#[test]
fn drive_menu_moving_to_the_other_panel_refreshes_the_labels_again() {
    let ((mut state, _left_dir, _right_dir, calls, _gate), repaint_count) =
        f31_state_with_repaint_count();

    state.dispatch(Command::DriveMenu(Side::Left));
    let after_left = wait_for_calls(&calls, 4, Duration::from_secs(5));
    assert_eq!(after_left, 4);
    // Wait until C, D and E have all genuinely sent their answers (3
    // repaints) before moving the menu to the other panel - see the
    // close-and-reopen test above for why checking specific drives'
    // labels instead would race.
    wait_until_repaint_count(&repaint_count, 3, Duration::from_secs(5));
    state.poll_volume_labels();

    state.dispatch(Command::DriveMenu(Side::Right));
    assert_eq!(
        state.drive_menu.as_ref().map(|menu| menu.side),
        Some(Side::Right),
        "the menu moved to the right panel"
    );

    // C:, D: and E: are asked again (F: is still pending from the first
    // open, so it is not) - exactly 3 more calls, not just "at least 3".
    let after_right = wait_for_calls(&calls, after_left + 3, Duration::from_secs(5));
    assert_eq!(
        after_right,
        after_left + 3,
        "C, D and E asked again; F: is not"
    );
}

#[test]
fn drive_menu_letter_still_matches_by_letter_only_not_by_label() {
    let (mut state, _left_dir, _right_dir, _calls, _gate) = f31_state();

    state.dispatch(Command::DriveMenu(Side::Left));
    poll_volume_labels_until(&mut state, Duration::from_secs(5), |state| {
        state.drive_menu.as_ref().expect("menu open").labels[0].is_some()
    });
    let c_label = state.drive_menu.as_ref().expect("menu open").labels[0].clone();
    assert_eq!(
        c_label,
        Some("Windows".to_string()),
        "C: is listed with its Windows label"
    );
    let highlighted_before = state.drive_menu.as_ref().expect("menu open").highlighted;

    // F31.7: there is no W: drive, so `W` must do nothing - it must not
    // match C:'s label text either.
    state.dispatch(Command::DriveMenuLetter('W'));

    assert!(state.drive_menu.is_some(), "the menu stays open");
    let highlighted_after = state.drive_menu.as_ref().expect("menu open").highlighted;
    assert_eq!(
        highlighted_after, highlighted_before,
        "nothing else changed"
    );
    assert_eq!(state.active, Side::Left, "no drive was chosen");
}

#[test]
fn drive_menu_with_no_lookup_installed_has_all_none_labels_and_calls_nothing() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.list_drives_fn = fake_list_drives;
    set_fake_drives(vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")]);
    assert!(!state.volume_labels.is_enabled());

    state.dispatch(Command::DriveMenu(Side::Left));

    let menu = state.drive_menu.as_ref().expect("menu open");
    assert_eq!(menu.labels, vec![None, None]);

    for _ in 0..5 {
        state.poll_volume_labels();
    }
    assert_eq!(
        state.drive_menu.as_ref().expect("menu open").labels,
        vec![None, None],
        "with no lookup installed, nothing ever arrives"
    );
}

// ---- T64 (F22): F3 views and F4 edits the cursor's file --------------------

/// F22.8's folder: `[sub]`, `a.txt`, `b.txt` and `setup.exe` in a tempdir (the
/// left panel, active), a right panel of its own, and a `RecordingLauncher`
/// whose start result is `result`. The returned handle is the list of requests
/// the launcher has seen. The tempdir is returned so it lives as long as the
/// test needs it.
fn view_state(
    result: Result<(), String>,
) -> (tempfile::TempDir, AppState, Rc<RefCell<Vec<LaunchRequest>>>) {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(root.path().join("sub")).expect("create sub");
    for name in ["a.txt", "b.txt", "setup.exe"] {
        File::create(root.path().join(name)).expect("create file");
    }
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(root.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result,
    });
    (root, state, requests)
}

/// The row index of `name` in the left panel, for `double_click_row` and marks.
fn left_row(state: &AppState, name: &str) -> usize {
    state
        .left
        .entries
        .iter()
        .position(|entry| entry.name == name)
        .expect("the name is listed")
}

/// F36.1 (T131): cursor on `a.txt`, with the default (empty) `Viewer`
/// setting, F3 opens the built-in viewer on it instead of its association -
/// one more `Viewer` for the right path, starting in `Text` mode, no
/// launcher request and no dialog.
#[test]
fn view_on_a_file_opens_the_built_in_viewer() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");

    state.dispatch(Command::View);

    assert!(
        requests.borrow().is_empty(),
        "the built-in viewer never asks the launcher to run anything"
    );
    assert_eq!(state.dialog, None);
    assert_eq!(state.viewers.len(), 1);
    assert_eq!(state.viewers[0].path, root.path().join("a.txt"));
    assert_eq!(state.viewers[0].mode, ViewMode::Text);
}

/// F22.4/F22.8: F4 with the `editor` setting `notepad.exe` starts it with the
/// file's full path, quoted, in the panel's folder.
#[test]
fn edit_with_an_editor_setting_starts_the_program_with_the_file() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.settings.programs.editor = "notepad.exe".to_string();
    state.left.focus_name("a.txt");

    state.dispatch(Command::Edit);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: PathBuf::from("notepad.exe"),
            args: LaunchArgs::File(root.path().join("a.txt")),
            cwd: root.path().to_path_buf(),
        }]
    );
}

/// F4 with the default `editor` setting uses the file association, the same as
/// F3 does (Q78).
#[test]
fn edit_with_the_default_setting_uses_the_association() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");

    state.dispatch(Command::Edit);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Associated {
            file: root.path().join("a.txt"),
            cwd: root.path().to_path_buf(),
        }]
    );
}

/// F22.1/Q77: marks are ignored - `b.txt` marked and the cursor on `a.txt`
/// opens `a.txt` only, in the built-in viewer (F36.1, T131).
#[test]
fn view_ignores_marks_and_uses_the_cursor_file() {
    let (root, mut state, requests) = view_state(Ok(()));
    let b = left_row(&state, "b.txt");
    state.left.toggle_mark_at(b);
    state.left.focus_name("a.txt");

    state.dispatch(Command::View);

    assert!(requests.borrow().is_empty());
    assert_eq!(state.viewers.len(), 1);
    assert_eq!(state.viewers[0].path, root.path().join("a.txt"));
}

/// F22.1: a directory, `[..]` or an empty panel does nothing, and shows no
/// error, for both keys.
#[test]
fn view_and_edit_on_a_directory_parent_or_empty_panel_do_nothing() {
    let (_root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("sub");
    state.dispatch(Command::View);
    state.dispatch(Command::Edit);

    state.left.cursor = 0; // `[..]` in a subfolder
    assert_eq!(
        state.left.entries[0].kind,
        EntryKind::Parent,
        "sanity: row 0 is `[..]`"
    );
    state.dispatch(Command::View);
    state.dispatch(Command::Edit);

    assert!(requests.borrow().is_empty(), "nothing is started");
    assert_eq!(state.dialog, None, "no error is shown");
    assert!(state.viewers.is_empty(), "no viewer opens");

    let empty = tempfile::tempdir().expect("tempdir");
    let (_root2, mut empty_state, empty_requests) = view_state(Ok(()));
    empty_state.left = PanelState::open(empty.path().to_path_buf()).expect("open empty");
    // `read_dir` lists `[..]` even in an empty folder, so drop it to get a
    // panel with no entries at all, which is the case this half is about.
    empty_state.left.entries.clear();
    empty_state.left.cursor = 0;
    assert!(
        empty_state.left.entries.is_empty(),
        "sanity: the panel has no entries"
    );
    empty_state.dispatch(Command::View);
    empty_state.dispatch(Command::Edit);

    assert!(empty_requests.borrow().is_empty());
    assert_eq!(empty_state.dialog, None);
    assert!(empty_state.viewers.is_empty(), "no viewer opens");
}

/// F22.6: a cursor file deleted outside the app gives the "does not exist"
/// error, and nothing is started.
#[test]
fn view_on_a_deleted_file_shows_does_not_exist() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    std::fs::remove_file(root.path().join("a.txt")).expect("delete a.txt");

    state.dispatch(Command::View);

    assert!(requests.borrow().is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The file \"{}\" does not exist.",
                root.path().join("a.txt").display()
            ),
        })
    );
    assert!(state.viewers.is_empty());
}

/// F36.1 (T131): with the default (empty) `Viewer` setting, F3 on
/// `setup.exe` opens it in the built-in viewer and shows no error - the
/// F22.3 program-file check never applies to the built-in viewer, since it
/// never runs anything.
#[test]
fn view_on_a_program_file_with_default_settings_opens_the_built_in_viewer() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("setup.exe");

    state.dispatch(Command::View);

    assert!(requests.borrow().is_empty(), "nothing is started");
    assert_eq!(state.dialog, None, "no F22.3 error for the built-in viewer");
    assert_eq!(state.viewers.len(), 1);
    assert_eq!(state.viewers[0].path, root.path().join("setup.exe"));
}

/// F22.3: the F4 wording, with the default `editor` setting.
#[test]
fn edit_on_a_program_file_with_default_settings_shows_the_f4_error() {
    let (_root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("setup.exe");

    state.dispatch(Command::Edit);

    assert!(requests.borrow().is_empty(), "nothing is started");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "\"setup.exe\" is a program and F4 does not run programs. To edit it, set an editor program in Settings > Programs.".to_string(),
        })
    );
}

/// F22.3: a custom viewer gets every file, programs included (F22.8's
/// `notepad.exe "D:\x\setup.exe"`).
#[test]
fn view_with_a_custom_viewer_gets_a_program_file() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.settings.programs.viewer = "notepad.exe".to_string();
    state.left.focus_name("setup.exe");

    state.dispatch(Command::View);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: PathBuf::from("notepad.exe"),
            args: LaunchArgs::File(root.path().join("setup.exe")),
            cwd: root.path().to_path_buf(),
        }]
    );
    assert_eq!(state.dialog, None);
}

/// F22.8: the viewer typed with its quotes, `"C:\Program Files\View\v.exe"`,
/// is started as `C:\Program Files\View\v.exe`.
#[test]
fn view_with_a_quoted_viewer_strips_one_pair_of_quotes() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.settings.programs.viewer = "\"C:\\Program Files\\View\\v.exe\"".to_string();
    state.left.focus_name("a.txt");

    state.dispatch(Command::View);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: PathBuf::from(r"C:\Program Files\View\v.exe"),
            args: LaunchArgs::File(root.path().join("a.txt")),
            cwd: root.path().to_path_buf(),
        }]
    );
}

/// F36.2 (T131): with `Viewer` = `notepad.exe`, F3 starts it exactly as
/// F22.4/F22.8 do, and no built-in viewer window opens.
#[test]
fn view_with_notepad_viewer_setting_launches_it_and_opens_no_viewer() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.settings.programs.viewer = "notepad.exe".to_string();
    state.left.focus_name("a.txt");

    state.dispatch(Command::View);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: PathBuf::from("notepad.exe"),
            args: LaunchArgs::File(root.path().join("a.txt")),
            cwd: root.path().to_path_buf(),
        }]
    );
    assert!(state.viewers.is_empty());
}

/// F36.1: `launch::program_text` treats a `Viewer` setting of only
/// whitespace, or of just `""`, as empty the same way a truly empty setting
/// is - both open the built-in viewer, same as the default.
#[test]
fn whitespace_or_empty_quotes_viewer_setting_opens_the_built_in_viewer() {
    for setting in ["  ", "\"\""] {
        let (root, mut state, requests) = view_state(Ok(()));
        state.settings.programs.viewer = setting.to_string();
        state.left.focus_name("a.txt");

        state.dispatch(Command::View);

        assert!(
            requests.borrow().is_empty(),
            "setting {setting:?} must not launch anything"
        );
        assert_eq!(state.viewers.len(), 1, "setting {setting:?}");
        assert_eq!(state.viewers[0].path, root.path().join("a.txt"));
    }
}

/// F36.4: "Any number of viewers can be open at once, several on the same
/// file included" - F3 twice opens two independent viewers, each with its
/// own never-reused id.
#[test]
fn view_twice_gives_two_viewers_with_different_ids() {
    let (_root, mut state, _requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");

    state.dispatch(Command::View);
    state.dispatch(Command::View);

    assert_eq!(state.viewers.len(), 2);
    assert_ne!(state.viewers[0].id, state.viewers[1].id);
}

/// `AppState::close_viewer` removes exactly the viewer with that id, leaving
/// every other open viewer untouched (F36.4).
#[test]
fn close_viewer_removes_exactly_one() {
    let (_root, mut state, _requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    state.dispatch(Command::View);
    state.dispatch(Command::View);
    assert_eq!(state.viewers.len(), 2);
    let first_id = state.viewers[0].id;
    let second_id = state.viewers[1].id;

    state.close_viewer(first_id);

    assert_eq!(state.viewers.len(), 1);
    assert_eq!(state.viewers[0].id, second_id);
}

/// `AppState::close_viewer` removes the `Viewer` whose `id` matches,
/// wherever it sits in `viewers`, not whichever one happens to be at some
/// fixed position - closing the *middle* one of three leaves the first and
/// third (in that order), which an id-agnostic, position/index-based removal
/// (e.g. always removing index 0, or removing by treating `id` as an index)
/// would get wrong (F36.4: "closes only that window ... the other viewers
/// ... [are not changed]").
#[test]
fn close_viewer_removes_the_matching_id_not_a_fixed_position() {
    let (_root, mut state, _requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    state.dispatch(Command::View);
    state.dispatch(Command::View);
    state.dispatch(Command::View);
    assert_eq!(state.viewers.len(), 3, "sanity: three viewers are open");
    let first_id = state.viewers[0].id;
    let middle_id = state.viewers[1].id;
    let third_id = state.viewers[2].id;

    state.close_viewer(middle_id);

    assert_eq!(state.viewers.len(), 2);
    assert_eq!(
        state.viewers.iter().map(|v| v.id).collect::<Vec<_>>(),
        vec![first_id, third_id],
        "the first and third viewers must survive, in their original order"
    );
}

/// F36.4 "Closing the main window (after F17, which does not count viewers)
/// closes every viewer": an open viewer must not make
/// `AppState::has_work_in_progress` true, so it never earns F17.2's
/// always-ask dialog and never blocks `on_close_requested` from closing at
/// once when there is no other work in progress and `confirm_exit` is off -
/// the open viewer itself is left exactly as it was (closing it is the
/// caller's job, done by simply not redrawing it on a later frame, not by
/// this call).
#[test]
fn open_viewer_does_not_block_or_count_as_work_in_progress_on_close() {
    let (_root, mut state, _requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    state.dispatch(Command::View);
    assert_eq!(state.viewers.len(), 1, "sanity: one viewer is open");
    state.settings.general.confirm_exit = false;

    assert!(
        !state.has_work_in_progress(),
        "an open viewer must not count as work in progress"
    );
    assert_eq!(
        state.on_close_requested(),
        CloseDecision::Close,
        "an open viewer must not block closing the main window"
    );
    assert_eq!(
        state.dialog, None,
        "no F17.2/F17.3 dialog should appear because of the open viewer"
    );
    assert_eq!(
        state.viewers.len(),
        1,
        "on_close_requested itself does not touch the viewers list"
    );
}

/// F36.3 (T131): a file that exists but can't be opened for reading (held
/// open elsewhere with no shared read access) gives `Cannot open "<path>":
/// <reason>`, and opens no viewer.
#[cfg(windows)]
#[test]
fn view_on_a_file_locked_against_reading_shows_the_cannot_open_error() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    let path = root.path().join("a.txt");
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .expect("lock the file with no shared access");

    state.dispatch(Command::View);

    assert!(requests.borrow().is_empty());
    assert!(state.viewers.is_empty());
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert!(
                message.starts_with(&format!("Cannot open \"{}\": ", path.display())),
                "got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// F22.6: a refused start shows the launcher's message in an Error dialog,
/// and the panel does not change. Driven through F4/`Edit` rather than F3
/// (as before T131): with the default (empty) `Editor`/`Viewer` settings,
/// F4 still goes through the launcher's file association exactly as before
/// (F36 only changes F3's own default), while F3 now opens the built-in
/// viewer instead and never reaches the launcher at all.
#[test]
fn edit_launcher_error_shows_its_message() {
    let (_root, mut state, requests) =
        view_state(Err("Cannot start \"x.exe\": missing".to_string()));
    state.left.focus_name("a.txt");
    let path_before = state.left.path.clone();
    let cursor_before = state.left.cursor;

    state.dispatch(Command::Edit);

    assert_eq!(requests.borrow().len(), 1, "the launch was attempted once");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "Cannot start \"x.exe\": missing".to_string(),
        })
    );
    assert_eq!(state.left.path, path_before);
    assert_eq!(state.left.cursor, cursor_before);
}

/// F22.6/F36.2 (T131): with `Viewer` set to an external program, F3 still
/// reaches the launcher (instead of the built-in viewer), and a refused
/// start shows the launcher's message in an Error dialog, opens no viewer,
/// and leaves the panel unchanged.
#[test]
fn view_with_a_viewer_program_launcher_error_shows_its_message() {
    let (_root, mut state, requests) =
        view_state(Err("Cannot start \"x.exe\": missing".to_string()));
    state.settings.programs.viewer = "notepad.exe".to_string();
    state.left.focus_name("a.txt");
    let path_before = state.left.path.clone();
    let cursor_before = state.left.cursor;

    state.dispatch(Command::View);

    assert_eq!(requests.borrow().len(), 1, "the launch was attempted once");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "Cannot start \"x.exe\": missing".to_string(),
        })
    );
    assert!(state.viewers.is_empty());
    assert_eq!(state.left.path, path_before);
    assert_eq!(state.left.cursor, cursor_before);
}

/// F22.1: F3 closes an open quick search first, and then opens the file - in
/// the built-in viewer, with the default (empty) `Viewer` setting (F36.1,
/// T131).
#[test]
fn view_closes_an_open_quick_search_and_opens_the_file() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    state.search = Some(QuickSearch {
        query: "a".to_string(),
        status: SearchStatus::Found,
    });

    state.dispatch(Command::View);

    assert!(state.search.is_none(), "the search must close");
    assert!(requests.borrow().is_empty());
    assert_eq!(state.viewers.len(), 1);
    assert_eq!(state.viewers[0].path, root.path().join("a.txt"));
}

/// F22.1: F3 ends a Shift sweep. While a sweep runs, its `s` stays fixed. Here
/// `a.txt` starts unmarked, so the sweep has `s = true` and marks it. F3 then
/// lands on `b.txt`, which is marked by hand. A sweep still running would keep
/// `b.txt` marked on the next Shift+Down; a fresh sweep works `s` out from
/// `b.txt`'s mark (true, so false here) and unmarks it.
#[test]
fn view_ends_a_shift_sweep() {
    let (_root, mut state, _requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    state.dispatch(Command::SelectDown);
    let b = left_row(&state, "b.txt");
    assert_eq!(state.left.cursor, b);

    state.dispatch(Command::View);
    state.left.toggle_mark_at(b);
    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(b),
        "a fresh sweep recomputes s from b.txt's mark and unmarks it"
    );
}

/// F22.1: a dialog is open, so F3 and F4 are ignored and nothing starts.
#[test]
fn view_and_edit_are_ignored_while_a_dialog_is_open() {
    let (_root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    let dialog = Dialog::MkDir {
        text: "new".to_string(),
        error: None,
    };
    state.dialog = Some(dialog.clone());

    state.dispatch(Command::View);
    state.dispatch(Command::Edit);

    assert!(requests.borrow().is_empty());
    assert_eq!(state.dialog, Some(dialog));
    assert!(
        state.viewers.is_empty(),
        "F36.1: F3 while a dialog is open must not open the built-in viewer either"
    );
}

/// F38.1/F38.4 (T160): Enter and double-click on a file both now open it
/// with its Windows file association (Q15) - this supersedes F22.1's old
/// "Enter and double-click on a file do nothing".
#[test]
fn enter_and_double_click_on_a_file_both_open_it() {
    let (root, mut state, requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    let path = root.path().join("a.txt");
    let cwd = root.path().to_path_buf();

    state.dispatch(Command::Enter);
    let row = left_row(&state, "a.txt");
    state.double_click_row(Side::Left, row);

    assert_eq!(
        requests.borrow().as_slice(),
        [
            LaunchRequest::Associated {
                file: path.clone(),
                cwd: cwd.clone(),
            },
            LaunchRequest::Associated { file: path, cwd },
        ],
        "Enter and the double-click must each open the file once"
    );
    assert_eq!(state.dialog, None);
}

// ---- F23.3, F23.8, F23.9 (T67): background reads ----------------------------
//
// The fake backend (Q95) maps `\\srv\share` to a tempdir that holds `docs\2026\`
// and `a.txt`. It never touches a real server. A gate, when given, holds every
// connect until the test drops the sender. It also maps `\\srv\private` and
// `\\srv\other` to the same tempdir, but only once given the user name `bob`
// and the password `pw` (F23.13's credentials example, T68) - any other
// attempt (including the first, with no credentials at all) is refused with
// `NetError::AccessDenied`.

/// The share `\\srv\share`.
fn srv_share() -> ShareName {
    ShareName {
        server: "srv".to_string(),
        share: "share".to_string(),
    }
}

/// The share `\\srv\private` (F23.13: needs `bob`/`pw`).
fn private_share() -> ShareName {
    ShareName {
        server: "srv".to_string(),
        share: "private".to_string(),
    }
}

/// The share `\\srv\other` (F23.13: needs `bob`/`pw`, same server as
/// [`private_share`], so a session credential accepted for one is reused for
/// the other without asking again).
fn other_share() -> ShareName {
    ShareName {
        server: "srv".to_string(),
        share: "other".to_string(),
    }
}

/// `bob`/`pw`, the one credential [`FakeNet`] accepts for [`private_share`]/
/// [`other_share`].
fn bob_pw() -> Credentials {
    Credentials {
        user: "bob".to_string(),
        password: "pw".to_string(),
    }
}

/// Parses UNC text the test writes out, failing the test if it is rejected.
fn unc(text: &str) -> commander::net::UncPath {
    parse_unc(text).unwrap_or_else(|e| panic!("{text} should parse: {e}"))
}

/// The fake backend (Q95): `\\srv\share` maps to `root` unconditionally;
/// `\\srv\private` and `\\srv\other` map to it too, but only for `bob`/`pw`
/// (F23.13, T68) - any other share (and any other attempt at those two) is
/// refused. `\\locked\data` maps to `locked_root`, also only for `bob`/`pw`
/// (F23.14, T80). `owned` is what the mounts it hands out say (F23.10).
/// `calls` records every `connect`, in order, as `(share name, credentials
/// tried)`, so a test can check exactly which credentials the fake saw and
/// when (T68: "the fake records `None` credentials for the first attempt,
/// and the typed ones after OK"). `share_calls` does the same for
/// `list_shares` (F23.14, 5.11 "Test seam"), by server name.
///
/// `list_shares` (F23.14) is scripted per server, ignoring case: `srv` lists
/// `share`, `private`, `Music`, `ADMIN$`, `C$` and `IPC$` with no
/// credentials; `locked` lists `data` and `Music`, but only for `bob`/`pw`,
/// and its `Ok` carries an owned `\\locked\IPC$` session mount; `nosrv`
/// reports `Unreachable`; `empty` lists only `IPC$`; `conflict` reports
/// `CredentialConflict` (F23.8's Windows error 1219 text); any other server
/// reports `NoShare`. `gate` (shared with `connect`'s own use of it) blocks
/// `list_shares` the same way it blocks `connect`.
struct FakeNet {
    root: PathBuf,
    /// `\\locked\data`'s folder (F23.14).
    locked_root: PathBuf,
    owned: bool,
    gate: Option<Mutex<Receiver<()>>>,
    calls: ConnectCalls,
    share_calls: ShareCalls,
    /// Every `disconnect` call the fake has seen, by share name, in order
    /// (F23.10/T72: `disconnect_all`'s "only owned mounts" rule).
    disconnects: DisconnectCalls,
    /// When set, `disconnect` blocks for this long before it returns and
    /// records the call - T72's "a fake whose `disconnect` blocks still lets
    /// `disconnect_all` return within the budget plus 200 ms".
    disconnect_delay: Option<Duration>,
}

/// One `connect` call the fake backend recorded: the share name, and the
/// credentials it was given (if any).
type ConnectCalls = Arc<Mutex<Vec<(String, Option<Credentials>)>>>;

/// One `list_shares` call the fake backend recorded: the server name, and
/// the credentials it was given (if any).
type ShareCalls = Arc<Mutex<Vec<(String, Option<Credentials>)>>>;

/// The share names `FakeNet::disconnect` has been called with, in order.
type DisconnectCalls = Arc<Mutex<Vec<String>>>;

impl NetBackend for FakeNet {
    fn connect(&self, share: &ShareName, creds: Option<&Credentials>) -> Result<Mount, NetError> {
        self.calls
            .lock()
            .expect("calls")
            .push((share.share.clone(), creds.cloned()));
        if let Some(gate) = &self.gate {
            // Waits until the test drops the sender (a disconnect ends the wait too).
            let _ = gate.lock().expect("gate").recv();
        }
        if *share == srv_share() {
            return Ok(Mount {
                share: share.clone(),
                local_root: self.root.clone(),
                owned: self.owned,
            });
        }
        if *share == private_share() || *share == other_share() {
            return match creds {
                Some(creds) if *creds == bob_pw() => Ok(Mount {
                    share: share.clone(),
                    local_root: self.root.clone(),
                    owned: self.owned,
                }),
                _ => Err(NetError::AccessDenied(String::new())),
            };
        }
        if share.server.eq_ignore_ascii_case("locked") && share.share.eq_ignore_ascii_case("data") {
            return match creds {
                Some(creds) if *creds == bob_pw() => Ok(Mount {
                    share: share.clone(),
                    local_root: self.locked_root.clone(),
                    owned: self.owned,
                }),
                _ => Err(NetError::AccessDenied(String::new())),
            };
        }
        Err(NetError::NoShare)
    }

    fn disconnect(&self, mount: &Mount) {
        if let Some(delay) = self.disconnect_delay {
            std::thread::sleep(delay);
        }
        self.disconnects
            .lock()
            .expect("disconnects")
            .push(mount.share.share.clone());
    }

    fn list_shares(
        &self,
        server: &str,
        creds: Option<&Credentials>,
    ) -> Result<ShareList, NetError> {
        self.share_calls
            .lock()
            .expect("share_calls")
            .push((server.to_string(), creds.cloned()));
        if let Some(gate) = &self.gate {
            let _ = gate.lock().expect("gate").recv();
        }
        match server.to_ascii_lowercase().as_str() {
            "srv" => Ok(ShareList {
                names: ["share", "private", "Music", "ADMIN$", "C$", "IPC$"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                session: None,
            }),
            "locked" => match creds {
                Some(creds) if *creds == bob_pw() => Ok(ShareList {
                    names: vec!["data".to_string(), "Music".to_string()],
                    session: Some(Mount {
                        share: ShareName {
                            server: "locked".to_string(),
                            share: "IPC$".to_string(),
                        },
                        local_root: PathBuf::from(r"\\locked\IPC$\"),
                        owned: true,
                    }),
                }),
                _ => Err(NetError::AccessDenied(String::new())),
            },
            "nosrv" => Err(NetError::Unreachable(
                "The network path was not found.".to_string(),
            )),
            "empty" => Ok(ShareList {
                names: vec!["IPC$".to_string()],
                session: None,
            }),
            "conflict" => Err(NetError::CredentialConflict),
            _ => Err(NetError::NoShare),
        }
    }
}

/// An `AppState` with the fake backend, a share tree in `share`, a `\\locked\
/// data` tree in `locked` (F23.14, holding `x.txt`), the left panel in
/// `local` (holding `b.txt`), a count of every repaint request, every
/// `connect` the fake has seen so far (T68), every `list_shares` call
/// (T80), and every `disconnect` (T72).
///
/// `repaints` is only for a test that genuinely needs "has *anything* at
/// all happened yet" (the gated-release tests below, via `wait_for_results`,
/// which see its own doc comment for why it's a *relative* wait, not an
/// absolute repaint count, since F51.3). `await_result` instead waits on
/// `state.results_applied()`, which only counts an actual applied
/// background result, never a connect-log line.
struct Net {
    share: tempfile::TempDir,
    locked: tempfile::TempDir,
    local: tempfile::TempDir,
    state: AppState,
    repaints: Arc<AtomicUsize>,
    calls: ConnectCalls,
    share_calls: ShareCalls,
    disconnects: DisconnectCalls,
}

fn net_rig(gate: Option<Receiver<()>>, owned: bool) -> Net {
    let share = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(share.path().join("docs").join("2026")).expect("mkdir -p");
    std::fs::write(share.path().join("a.txt"), b"hello").expect("write a.txt");
    let locked = tempfile::tempdir().expect("tempdir");
    std::fs::write(locked.path().join("x.txt"), b"z").expect("write x.txt");
    let local = tempfile::tempdir().expect("tempdir");
    std::fs::write(local.path().join("b.txt"), b"x").expect("write b.txt");

    let calls = Arc::new(Mutex::new(Vec::new()));
    let share_calls = Arc::new(Mutex::new(Vec::new()));
    let disconnects = Arc::new(Mutex::new(Vec::new()));
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let left = PanelState::open(local.path().to_path_buf()).expect("open left");
    let right = PanelState::open(local.path().to_path_buf()).expect("open right");
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    state.net_backend = Arc::new(FakeNet {
        root: share.path().to_path_buf(),
        locked_root: locked.path().to_path_buf(),
        owned,
        gate: gate.map(Mutex::new),
        calls: calls.clone(),
        share_calls: share_calls.clone(),
        disconnects: disconnects.clone(),
        disconnect_delay: None,
    });
    Net {
        share,
        locked,
        local,
        state,
        repaints,
        calls,
        share_calls,
        disconnects,
    }
}

/// Puts `\\srv\share` in the mounts, as if it had been opened already.
fn mount_share(net: &mut Net) {
    let root = net.share.path().to_path_buf();
    net.state.mounts.add(Mount {
        share: srv_share(),
        local_root: root,
        owned: false,
    });
}

/// The share's root folder on disk.
fn share_root(net: &Net) -> PathBuf {
    net.share.path().to_path_buf()
}

/// Puts `share` in the mounts directly, with `owned: false` and no session
/// credentials recorded - as `mount_share` does for `\\srv\share`, but for
/// any `ShareName`, as if Windows already had a connection to it (F23.15/
/// T94's "open without session credentials" examples: `\\locked\Music`, a
/// share of `nosrv`, a share of `empty`, `\\srv\C$`). The returned `TempDir`
/// *is* the mount's `local_root` and must be kept alive by the caller for as
/// long as the mount is used: each call gets its own tempdir, since
/// `Mounts::containing` cannot tell two mounts with the same `local_root`
/// apart (5.14 "Test seam").
fn mount_share_directly(net: &mut Net, share: ShareName) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    net.state.mounts.add(Mount {
        share,
        local_root: dir.path().to_path_buf(),
        owned: false,
    });
    dir
}

/// Waits (with a deadline, never a fixed sleep) until `net.state` has
/// actually popped and applied `count` background results in total
/// (`AppState::results_applied`), calling `poll_net` on every spin so a
/// result sitting in a channel is picked up as soon as it arrives.
///
/// F51.3 note (why this isn't a plain repaint-counter wait any more): a
/// connecting job's `ConnectReporter::line` also calls repaint for every
/// connect log line it sends (there can be several per connect, all before
/// its own final result), so `net.repaints` alone can no longer tell "one
/// more log line" apart from "the request's own final result" the way it
/// could when every worker called repaint exactly once. `results_applied`
/// only counts an actual `NetResult`/`ArchiveResult`/`RemoteResult` popped
/// off its channel, so waiting on it (while repeatedly draining via
/// `poll_net`) has none of that ambiguity.
///
/// This always drains with `poll_net`, unconditionally - unlike
/// [`wait_for_results`] below, it is never meant to observe "a result is
/// waiting, but a dialog is open so it is not applied yet" (F23.9); every
/// caller here wants the result applied as soon as it is available.
fn await_result(net: &mut Net, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while net.state.results_applied() < count as u64 {
        assert!(
            Instant::now() < deadline,
            "the worker did not send result {count}"
        );
        net.state.poll_net(Instant::now());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits (with a deadline, never a fixed sleep) until `net.repaints`
/// reaches at least `target` - *without* calling `poll_net` at all, unlike
/// [`await_result`] above. For the handful of tests that deliberately want
/// to observe a result sitting in its channel, still unapplied, because a
/// dialog is open (F23.9) - `await_result`'s own unconditional `poll_net`
/// would apply it the moment it arrived, defeating the point.
///
/// `target` must be computed *relative* to `net.repaints`'s own value right
/// before the wait (`net.repaints.load(Ordering::SeqCst) + 1`, the
/// `tests/remote.rs::await_next` pattern), not a bare literal: F51.3's
/// connect-log lines mean a connecting job's own worker can already have
/// called repaint one or more times earlier in the test (e.g. once per log
/// line, before it ever blocks on a test gate), so an absolute target
/// chosen without accounting for that can already be satisfied before the
/// event this call actually wants to wait for. Every caller here waits for
/// exactly one more repaint - the worker's own final send, once a held gate
/// is released - never for a mid-connect log line (none of the jobs these
/// callers use ever logs one after the point they gate on).
fn wait_for_results(net: &Net, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while net.repaints.load(Ordering::SeqCst) < target {
        assert!(
            Instant::now() < deadline,
            "the worker did not send result {target}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The entry names of one panel, in listing order.
fn names_of(state: &AppState, side: Side) -> Vec<String> {
    let panel = match side {
        Side::Left => &state.left,
        Side::Right => &state.right,
    };
    panel.entries.iter().map(|e| e.name.clone()).collect()
}

/// The row index of `name` in one panel.
fn row_named(state: &AppState, side: Side, name: &str) -> usize {
    let panel = match side {
        Side::Left => &state.left,
        Side::Right => &state.right,
    };
    panel
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} is not listed"))
}

/// A job that does nothing, submitted only to obtain a real `JobId`.
fn empty_job(state: &mut AppState) -> JobId {
    let run: JobRun = Box::new(|_ctx| JobOutcome {
        cancelled: false,
        errors: Vec::new(),
        completed: Vec::new(),
    });
    state.submit_job(
        JobMeta {
            kind: OpKind::Copy,
            sources: Vec::new(),
            destination: None,
        },
        run,
    )
}

#[test]
fn a_navigation_into_a_share_reads_in_the_background_and_sets_the_floor() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    let local = net.local.path().to_path_buf();

    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("the navigation starts");
    // The panel keeps its old folder and shows the F23.3 status meanwhile.
    assert_eq!(net.state.left.path, local);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Reading \\srv\share\...")
    );

    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.left.floor, Some(root));
    // The share root now has a `[..]` row too (T173/Finding 61, reversing
    // Q131): Enter/double-click/Ctrl+PageDown on it go up to the server's
    // share list, exactly like Backspace/Ctrl+PageUp already do (F23.15).
    assert_eq!(names_of(&net.state, Side::Left), ["..", "docs", "a.txt"]);
    assert_eq!(net.state.pending_status(Side::Left), None);
}

#[test]
fn inside_a_share_go_root_stays_at_the_root_and_enter_reads_a_folder_in_the_background() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    // At the share root, Ctrl+\ still does nothing (F23.4, F23.15 unchanged);
    // `GoUp` there is covered separately (F23.15, T94).
    net.state.dispatch(Command::GoRoot);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.pending_status(Side::Left), None);
    assert_eq!(net.state.left.floor, Some(root.clone()));

    // Enter on `docs` starts the read; the panel stays put until it lands.
    net.state.left.cursor = row_named(&net.state, Side::Left, "docs");
    net.state.dispatch(Command::Enter);
    assert_eq!(net.state.left.path, root);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Reading \\srv\share\docs...")
    );
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root.join("docs"));
    assert_eq!(names_of(&net.state, Side::Left), ["..", "2026"]);

    // Going up lands on `docs`, and the floor still holds.
    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 3);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "docs");
}

#[test]
fn a_blocked_read_keeps_the_old_listing_and_the_panel_stays_usable() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    let local = net.local.path().to_path_buf();

    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );
    net.state.poll_net(Instant::now());
    assert_eq!(
        net.state.left.path, local,
        "the old folder stays while blocked"
    );
    assert!(net.state.pending_status(Side::Left).is_some());

    // The cursor moves and the active panel switches while the read is pending.
    net.state.dispatch(Command::CursorDown);
    assert_eq!(net.state.left.cursor, 1);
    net.state.dispatch(Command::SwitchPanel);
    assert_eq!(net.state.active, Side::Right);

    drop(gate_tx);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, share_root(&net).join("docs"));
}

#[test]
fn a_frame_is_drawn_while_a_network_read_is_blocked() {
    // The frames run on their own thread, so a frame that waited for the
    // blocked connect would never report back and the test would fail.
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<Option<String>>();
    let frames = std::thread::spawn(move || {
        let mut net = net_rig(Some(gate_rx), false);
        net.state
            .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
        let ctx = egui::Context::default();
        let mut app = CommanderApp::new(net.state);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| app.frame(ui));
            out.textures_delta.clear();
        }
        let status = app.state.pending_status(Side::Left).map(str::to_string);
        let _ = done_tx.send(status);
    });

    let status = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the frames returned while the connect is still blocked");
    assert_eq!(status.as_deref(), Some(r"Connecting to \\srv\share..."));
    drop(gate_tx);
    frames.join().expect("the frame thread finishes");
}

#[test]
fn a_newer_navigation_replaces_the_older_pending_read() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    mount_share(&mut net);
    let root = share_root(&net);

    // The older request: a connect that is held back.
    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    // The newer one: a listing of the share root, which is not gated.
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, root);

    // Releasing the older connect lands its result, which is then ignored.
    drop(gate_tx);
    await_result(&mut net, 2);
    assert_eq!(
        net.state.left.path, root,
        "the first request's folder was not applied"
    );
    assert_eq!(names_of(&net.state, Side::Left), ["..", "docs", "a.txt"]);
}

#[test]
fn a_timeout_with_an_injected_clock_shows_the_timeout_and_a_later_result_is_ignored() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    let local = net.local.path().to_path_buf();

    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    // Not yet: the clock passed in is only a moment after the start.
    net.state.poll_net(Instant::now());
    assert_eq!(net.state.dialog, None);
    // A clock 21 seconds on is past NET_TIMEOUT (20 s): the timeout error.
    net.state.poll_net(Instant::now() + Duration::from_secs(21));
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#"The server "srv" did not respond within 20 seconds."#.to_string(),
        })
    );
    assert_eq!(net.state.pending_status(Side::Left), None);

    // The late result arrives after the error is closed, and is ignored.
    net.state.cancel_dialog();
    drop(gate_tx);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, local);
    assert_eq!(net.state.dialog, None);
}

#[test]
fn a_timeout_with_a_short_real_clock_shows_the_timeout_error() {
    // A 50 ms timeout behind the same seam (`net_timeout`), with the real clock.
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    net.state.net_timeout = Duration::from_millis(50);

    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    let until = net
        .state
        .net_repaint_after(Instant::now())
        .expect("a read is pending");
    assert!(until <= Duration::from_millis(50));

    let deadline = Instant::now() + Duration::from_secs(10);
    while net.state.dialog.is_none() {
        assert!(Instant::now() < deadline, "the timeout never fired");
        std::thread::sleep(Duration::from_millis(1));
        net.state.poll_net(Instant::now());
    }
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: timeout_message("srv"),
        })
    );
    drop(gate_tx);
}

#[test]
fn results_wait_while_a_dialog_is_open() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    let local = net.local.path().to_path_buf();
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    wait_for_results(&net, 1);

    net.state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });
    net.state.poll_net(Instant::now());
    assert_eq!(
        net.state.left.path, local,
        "nothing is applied under a dialog"
    );
    assert!(net.state.pending_status(Side::Left).is_some());

    net.state.cancel_dialog();
    net.state.poll_net(Instant::now());
    assert_eq!(net.state.left.path, root);
}

#[test]
fn the_cd_text_is_cleared_when_the_request_starts() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.command_line = "cd docs".to_string();
    net.state.run_command_line(net.state.active);
    // Cleared at once, while the read is still pending.
    assert!(net.state.command_line.is_empty());
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Reading \\srv\share\docs...")
    );
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root.join("docs"));
    assert_eq!(net.state.dialog, None);
}

#[test]
fn a_missing_folder_in_a_share_gives_the_f23_8_not_found_error() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    let local = net.local.path().to_path_buf();
    net.state
        .navigate(Side::Left, root.join("nosuch"), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#"The directory "\\srv\share\nosuch" does not exist."#.to_string(),
        })
    );
    assert_eq!(net.state.left.path, local);
}

#[test]
fn a_file_in_a_share_gives_the_f23_8_not_a_directory_error() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.join("a.txt"), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#""\\srv\share\a.txt" is not a directory."#.to_string(),
        })
    );
}

#[test]
fn a_stale_result_still_adds_its_owned_mount() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), true);
    let local = net.local.path().to_path_buf();

    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    // A local navigation drops the pending connect.
    net.state
        .navigate(Side::Left, local.clone(), Landing::Top)
        .expect("a local folder is read at once");
    assert!(net.state.mounts.by_share(&srv_share()).is_none());

    drop(gate_tx);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, local);
    let mount = net
        .state
        .mounts
        .by_share(&srv_share())
        .expect("the stale connect's mount is kept (F23.10)");
    assert!(mount.owned);
}

#[test]
fn a_local_navigation_is_still_synchronous() {
    let mut net = net_rig(None, false);
    let sub = net.local.path().join("sub");
    std::fs::create_dir(&sub).expect("mkdir");

    net.state
        .navigate(Side::Left, sub.clone(), Landing::Top)
        .expect("a local folder is read at once");
    assert_eq!(net.state.left.path, sub);
    assert_eq!(net.state.left.floor, None);
    assert_eq!(net.state.pending_status(Side::Left), None);
    assert_eq!(net.state.net_repaint_after(Instant::now()), None);
}

#[test]
fn a_job_finishing_refreshes_a_network_panel_in_the_background_and_keeps_marks() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    let docs = row_named(&net.state, Side::Left, "docs");
    net.state.left.toggle_mark_at(docs);

    // A file appears in the share after the listing was read.
    std::fs::write(root.join("new.txt"), b"n").expect("write new.txt");

    let id = empty_job(&mut net.state);
    net.state.on_job_events(vec![JobEvent::Finished(
        id,
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        },
    )]);
    // The refresh is silent: no status, and nothing changes until it lands.
    assert_eq!(net.state.pending_status(Side::Left), None);

    let deadline = Instant::now() + Duration::from_secs(10);
    while !names_of(&net.state, Side::Left).contains(&"new.txt".to_string()) {
        assert!(Instant::now() < deadline, "the refresh never landed");
        std::thread::sleep(Duration::from_millis(1));
        net.state.poll_net(Instant::now());
    }
    assert!(net
        .state
        .left
        .is_marked(row_named(&net.state, Side::Left, "docs")));
    assert_eq!(net.state.dialog, None);
}

#[test]
fn a_refresh_is_not_started_while_a_navigation_is_pending_in_that_panel() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    // A gated connect is now pending in the share panel.
    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    let id = empty_job(&mut net.state);
    net.state.on_job_events(vec![JobEvent::Finished(
        id,
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        },
    )]);
    // The refresh did not replace the pending connect.
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );

    // Waits on the connect actually landing, not on the shared repaint
    // counter: `empty_job` runs a real job on `JobQueue`'s own worker
    // thread, whose Started/Finished events call the same shared `repaint`
    // (by design, 5.9 "app.rs additions"), so counting repaints here would
    // race with that unrelated job instead of the gated connect.
    drop(gate_tx);
    let deadline = Instant::now() + Duration::from_secs(10);
    while net.state.left.path != root.join("docs") {
        assert!(Instant::now() < deadline, "the connect never landed");
        std::thread::sleep(Duration::from_millis(1));
        net.state.poll_net(Instant::now());
    }
}

#[test]
fn the_folder_error_texts_match_f23_8() {
    let share = srv_share();
    let shown = r"\\srv\share\docs";
    assert_eq!(
        folder_error_message(&NetFailure::NotFound, shown, &share),
        r#"The directory "\\srv\share\docs" does not exist."#
    );
    assert_eq!(
        folder_error_message(&NetFailure::NotDir, r"\\srv\share\a.txt", &share),
        r#""\\srv\share\a.txt" is not a directory."#
    );
    assert_eq!(
        folder_error_message(&NetFailure::Read("Access is denied.".into()), shown, &share),
        r#"Cannot open "\\srv\share\docs": Access is denied."#
    );
    assert_eq!(
        folder_error_message(&NetFailure::Read(String::new()), shown, &share),
        r#"Cannot open "\\srv\share\docs""#
    );
    // A share-level refusal at the root names the root, as F23.8 does.
    assert_eq!(
        folder_error_message(
            &NetFailure::Net(NetError::AccessDenied("Access is denied.".into())),
            r"\\srv\share\",
            &share
        ),
        r#"Cannot open "\\srv\share\": Access is denied."#
    );
    let disabled = "Network shares are disabled in this build (no network backend configured).";
    assert_eq!(
        folder_error_message(
            &NetFailure::Net(NetError::Other(disabled.into())),
            r"\\srv\share\",
            &share
        ),
        format!(r#"Cannot open "\\srv\share\": {disabled}"#)
    );
    let nosuch = ShareName {
        server: "srv".to_string(),
        share: "nosuch".to_string(),
    };
    assert_eq!(
        folder_error_message(&NetFailure::Net(NetError::NoShare), shown, &nosuch),
        r#"The share "\\srv\nosuch" does not exist."#
    );
    assert_eq!(
        folder_error_message(
            &NetFailure::Net(NetError::Unreachable("timed out".into())),
            shown,
            &share
        ),
        r#"Cannot reach the server "srv": timed out"#
    );
}

#[test]
fn a_local_cd_while_a_network_read_is_pending_drops_the_stale_result() {
    // Reproduces the pre-T68 situation where `cd` to a local path still goes
    // through `run_command_line`'s own `change_dir` branch, not `navigate`
    // (T68 is the one that routes every `cd` through `navigate`). Even so,
    // this local `cd` must drop the panel's pending network read, or a late
    // result for the share could later jump the panel back into it.
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    let local = net.local.path().to_path_buf();
    let other = local.join("other");
    std::fs::create_dir(&other).expect("mkdir");

    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    assert!(net.state.pending_status(Side::Left).is_some());

    net.state.command_line = format!("cd {}", other.display());
    net.state.run_command_line(net.state.active);
    assert_eq!(net.state.left.path, other);
    assert_eq!(
        net.state.pending_status(Side::Left),
        None,
        "the local cd must drop the pending connect"
    );

    // Releasing the gate lets the share connect finish, but its result is
    // for an id this panel no longer waits on, so it must not be applied.
    drop(gate_tx);
    await_result(&mut net, 1);
    assert_eq!(
        net.state.left.path, other,
        "the stale network result was not applied"
    );
}

#[test]
fn net_repaint_after_returns_none_while_a_dialog_is_open() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    net.state.net_timeout = Duration::from_millis(1);
    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);

    // Well past the (shortened) timeout: with no dialog open, a real
    // duration (not `None`) means `poll_net` still wants to be woken, so the
    // F23.8 timeout error can be shown without any input.
    let later = Instant::now() + Duration::from_secs(1);
    assert!(
        net.state.net_repaint_after(later).is_some(),
        "sanity: expired and no dialog open"
    );

    // While a dialog is open, `poll_net` returns at once and leaves every
    // pending read alone (F23.9), even one that is already past its
    // timeout, so forcing a repaint until the dialog closes would only
    // spin the UI thread in a busy redraw loop for no effect.
    net.state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });
    assert_eq!(net.state.net_repaint_after(later), None);

    // Closing the dialog goes back to a real duration.
    net.state.cancel_dialog();
    assert!(net.state.net_repaint_after(later).is_some());

    drop(gate_tx);
}

#[test]
fn a_second_silent_refresh_supersedes_the_first_with_its_own_focus() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    // F1.16's job-finish refresh starts a silent background read with no
    // focus (`refresh_side(Side::Left, None)`).
    let id = empty_job(&mut net.state);
    net.state.on_job_events(vec![JobEvent::Finished(
        id,
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        },
    )]);
    assert_eq!(net.state.pending_status(Side::Left), None, "still silent");

    // F2.7's mkdir refresh starts a second silent read on the very same
    // panel, with its own focus, before the first one is applied. It must
    // supersede the first (drop its request, so its late result is
    // ignored), not be blocked by it - only a *navigation* pending there
    // should block a new refresh (F23.9).
    net.state.dialog = Some(Dialog::MkDir {
        text: "newdir".to_string(),
        error: None,
    });
    net.state.confirm_dialog();
    assert_eq!(net.state.dialog, None, "mkdir on a real folder succeeds");

    // The directory is created before the second refresh starts, so only a
    // read that actually started after it (the second one, if it was not
    // dropped by the bug) lists it and can land the cursor on it.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        net.state.poll_net(Instant::now());
        let landed = names_of(&net.state, Side::Left).contains(&"newdir".to_string())
            && net.state.left.entries[net.state.left.cursor].name == "newdir";
        if landed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the second refresh's own focus never landed on the cursor"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

// ---- F23.1-F23.5 (T68): typed UNC paths and the credentials dialog -------

/// F23.13's first example, and the T42/T67 "Network paths are not
/// supported" error's replacement: `cd \\srv\share` reaches
/// `AppState::navigate` through `open_typed_path`, not an immediate `cmdline`
/// rejection. The field clears and the panel stays put as the connect
/// starts; once it lands, the share's root is shown with its `[..]` row
/// (T173/Finding 61) first, and the cursor still lands on row 0.
#[test]
fn cd_into_a_share_opens_it_via_open_typed_path_not_the_old_unsupported_error() {
    let mut net = net_rig(None, false);
    let root = share_root(&net);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv\share".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(
        net.state.command_line, "",
        "F23.3: cleared as the request starts"
    );
    assert_eq!(
        net.state.left.path, local,
        "the panel stays put while connecting"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );
    assert_eq!(net.state.dialog, None);

    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, root);
    assert_eq!(names_of(&net.state, Side::Left), ["..", "docs", "a.txt"]);
    assert_eq!(net.state.left.cursor, 0);
    assert_eq!(net.state.dialog, None);
}

/// F23.13's second example (updated by F23.15/T94, and by T173/Finding 61
/// for the `[..]` row): `cd docs` descends with a `[..]` row; Backspace
/// (`Command::GoUp`) returns to the share root, landing the cursor on `docs`
/// (F12.7); `cd ..` there still leaves the panel's *path* at the root (Q130,
/// F23.4's "`cd ..` stays there") - via `open_typed_path`'s
/// `cmdline::is_relative_cd_arg` floor-clamp, since the fake's mount-folder
/// `local_root` (standing in for a later macOS/Linux mount, 5.9 "Test seam")
/// gives `resolve_cd_target` no anchor of its own that would otherwise stop
/// there - though since `cd_landing`'s `is_parent` check does not hold for a
/// clamped target, this re-reads the root with `Landing::Top`, so the cursor
/// now lands on the root's own `[..]` row (row 0) rather than staying on
/// `docs`; and a second Backspace at the root now goes up again, to the
/// server's share list (F23.15), landing on the share just left.
#[test]
fn cd_docs_up_and_cd_dotdot_stay_in_the_share_then_up_lists_the_shares() {
    let mut net = net_rig(None, false);
    let root = share_root(&net);
    net.state.command_line = r"cd \\srv\share".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    net.state.command_line = "cd docs".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root.join("docs"));
    assert_eq!(names_of(&net.state, Side::Left), ["..", "2026"]);

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 3);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "docs");

    net.state.command_line = "cd ..".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 4);
    assert_eq!(net.state.left.path, root);
    assert_eq!(
        net.state.left.entries[net.state.left.cursor].name, "..",
        "T173/Finding 61: `cd ..`'s own re-read lands on the share root's \
         new `[..]` row (`Landing::Top`), not back on `docs`"
    );
    assert_eq!(net.state.dialog, None);

    // Backspace again at the share root now goes up to the server's share
    // list (F23.15, T94), exactly as `cd \\srv` does.
    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.left.path, root,
        "the panel keeps its folder meanwhile"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    await_result(&mut net, 5);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "share");
}

/// Review fix-up (T256, MINOR 1): a *relative* `cd` from a panel already
/// showing a UNC path with no recorded mount (`mounts.containing` finds
/// nothing for it, only `is_network`'s literal `\\`-prefix check does) never
/// reaches `looks_like_unc`'s own branch (the typed text is `..`, not a UNC
/// path) - it is `cmdline::resolve_cd_target` that produces the UNC target,
/// which then falls into `AppState::open_path_with_landing`'s unmounted-UNC
/// branch: it connects first, with no credentials, via `start_open`, exactly
/// as typing `cd \\srv\share` itself would (`AppState::open_unc`), rather
/// than handing `navigate` something unmounted.
#[test]
fn cd_dotdot_from_an_unmounted_unc_path_connects_via_start_open() {
    let mut net = net_rig(None, false);
    let root = share_root(&net);
    net.state.left.path = PathBuf::from(r"\\srv\share\docs");

    net.state.command_line = "cd ..".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );

    await_result(&mut net, 1);
    assert_eq!(
        net.calls.lock().expect("calls").as_slice(),
        [("share".to_string(), None)],
        "no mount recorded: connects fresh with no credentials, as \
         `open_unc` does for an unmounted share"
    );
    assert_eq!(net.state.left.path, root);
    assert_eq!(
        net.state.left.entries[net.state.left.cursor].name, "docs",
        "cd_landing's own rule: the folder left behind"
    );
    assert_eq!(net.state.dialog, None);
}

/// `cd \\?\C:\x` gives the F23.1 not-supported error - unchanged by F23.14 -
/// and never calls the fake backend (`net::parse_unc_target` rejects it
/// before any `navigate`/`start_open`/`start_share_list` call). `cd \\srv`
/// (a bare server, no share) no longer errors since F23.14/T80: see the
/// share-list tests below, which replace this test's old `\\srv` case.
#[test]
fn cd_to_an_unsupported_unc_form_never_calls_the_fake() {
    let mut net = net_rig(None, false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\?\C:\x".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#""\\?\C:\x" is not a supported network path."#.to_string(),
        })
    );
    assert_eq!(net.state.left.path, local);

    assert!(
        net.calls.lock().expect("calls").is_empty(),
        "the fake must never be contacted for a rejected UNC form"
    );
    assert!(
        net.share_calls.lock().expect("share_calls").is_empty(),
        "list_shares must never be contacted for a rejected UNC form"
    );
}

/// F23.14's `srv` share-list example in full (F23.13's own `cd \\srv`
/// walkthrough, now that it lists shares instead of erroring): the status
/// line while connecting, the header/drive-combo path, the rows (sorted,
/// `$`/`IPC$` shares dropped), the cursor on row 0, `floor` and the F1.14
/// status line. `cd \\SRV\` (another panel, upper-case and trailing `\`)
/// gives the same list, proving the server name is matched ignoring case
/// and the trailing separator is accepted.
#[test]
fn cd_to_a_bare_server_lists_its_shares() {
    let mut net = net_rig(None, false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );
    assert_eq!(
        net.state.left.path, local,
        "the old folder stays while connecting"
    );

    await_result(&mut net, 1);

    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(net.state.left.cursor, 0);
    assert_eq!(net.state.dialog, None);
    assert_eq!(
        net.share_calls.lock().expect("share_calls").as_slice(),
        [("srv".to_string(), None)]
    );
    assert_eq!(
        format_status(&net.state.left.summary()),
        "0 k / 0 k in 0 / 0 file(s), 0 / 3 dir(s)"
    );
    assert_eq!(net.state.left.summary().marked_files, 0);
    assert_eq!(
        net.state.left.summary().marked_dirs,
        0,
        "nothing is marked after the share list loads"
    );

    // `cd \\SRV\`, on the right panel: the server name is matched ignoring
    // case, and the trailing `\` is accepted - same three rows.
    net.state.active = Side::Right;
    net.state.command_line = r"cd \\SRV\".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(net.state.right.path, PathBuf::from(r"\\SRV"));
    assert_eq!(
        names_of(&net.state, Side::Right),
        ["Music", "private", "share"]
    );
}

/// F23.14's `\\locked` example: the Credentials dialog's own text, a wrong
/// password reopening it with the F23.5 error line, and the accepted
/// credentials both showing the share list and being reused (with no
/// dialog) when `\\locked\data` is opened afterwards.
#[test]
fn locked_server_share_list_asks_for_credentials_and_reuses_them_for_its_shares() {
    let mut net = net_rig(None, false);

    net.state.command_line = r"cd \\locked".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    let Some(Dialog::Credentials {
        side,
        target,
        user,
        password,
        error,
    }) = &net.state.dialog
    else {
        panic!("expected Dialog::Credentials, got {:?}", net.state.dialog);
    };
    assert_eq!(*side, Side::Left);
    assert_eq!(target, &UncTarget::Server("locked".to_string()));
    assert_eq!(user.as_str(), "");
    assert!(error.is_none());
    assert_eq!(
        credentials_message(target),
        "The server \"\\\\locked\" refused to list its shares. Enter a user \
         name and password for the server \"locked\"."
    );
    let _ = password;

    // Wrong password: OK retries, the fake refuses again, and the dialog
    // reopens with the user name kept, an empty password, and the F23.5
    // error line.
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "bad".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 2);
    let Some(Dialog::Credentials {
        user,
        password,
        error,
        ..
    }) = &net.state.dialog
    else {
        panic!(
            "expected Dialog::Credentials again, got {:?}",
            net.state.dialog
        );
    };
    assert_eq!(user.as_str(), "bob");
    assert_eq!(password.as_str(), "");
    assert_eq!(
        error.as_deref(),
        Some("The user name or password was not accepted")
    );

    // The right password: OK retries again and the share list is shown.
    if let Some(Dialog::Credentials { password, .. }) = &mut net.state.dialog {
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 3);
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\locked"));
    assert_eq!(names_of(&net.state, Side::Left), ["data", "Music"]);
    let mount = net
        .state
        .mounts
        .by_share(&ShareName {
            server: "locked".to_string(),
            share: "IPC$".to_string(),
        })
        .expect("the listing's session mount is recorded");
    assert!(
        mount.owned,
        "a listing's credentialed session mount is owned"
    );

    // `\\locked\data` then opens with no dialog at all: the session
    // credentials accepted for the share list are reused (F23.5/F23.10).
    net.state.command_line = r"cd \\locked\data".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 4);
    assert_eq!(
        net.state.dialog, None,
        "no dialog: the session credentials are reused"
    );
    assert_eq!(net.state.left.path, net.locked.path());
    // T173/Finding 61: a fresh `Open` connect's share root also gets a
    // `[..]` row now, same as a `List` of an already-open one.
    assert_eq!(names_of(&net.state, Side::Left), ["..", "x.txt"]);

    let calls = net.calls.lock().expect("calls").clone();
    assert_eq!(
        calls,
        vec![("data".to_string(), Some(bob_pw()))],
        "the fake's connect received bob/pw for \\\\locked\\data"
    );
}

/// F23.14's error examples: `nosrv` (unreachable), `empty` (no shares to
/// show), and a scripted `CredentialConflict` (the F23.8 Windows error 1219
/// text, reached through `share_list_error_message` exactly as a share
/// connect's own 1219 case is). Each leaves the panel where it was.
#[test]
fn share_list_errors_leave_the_panel_unchanged() {
    let mut net = net_rig(None, false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\nosrv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#"Cannot reach the server "nosrv": The network path was not found."#
                .to_string(),
        })
    );
    assert_eq!(net.state.left.path, local);

    net.state.dialog = None;
    net.state.command_line = r"cd \\empty".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: no_shares_message("empty"),
        })
    );
    assert_eq!(net.state.left.path, local);

    net.state.dialog = None;
    net.state.command_line = r"cd \\conflict".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 3);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: share_list_error_message(&NetError::CredentialConflict, "conflict"),
        })
    );
    assert_eq!(net.state.left.path, local);
}

/// F23.14's blocked-listing example: while `Connecting to \\srv...` is
/// shown, the panel stays usable (Tab/Down/F7 all still work), and after
/// the (shortened, in tests) timeout the F23.8 timeout error is shown and
/// the late result is ignored.
#[test]
fn a_blocked_share_list_keeps_the_panel_usable_then_times_out() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    net.state.net_timeout = Duration::from_millis(50);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    net.state.dispatch(Command::CursorDown);
    assert_eq!(
        net.state.left.cursor, 1,
        "the panel is still usable while blocked"
    );
    net.state.dispatch(Command::SwitchPanel);
    assert_eq!(net.state.active, Side::Right);
    net.state.active = Side::Left;
    net.state.dispatch(Command::MkDir);
    assert!(matches!(net.state.dialog, Some(Dialog::MkDir { .. })));
    net.state.cancel_dialog();

    let deadline = Instant::now() + Duration::from_secs(10);
    while net.state.dialog.is_none() {
        assert!(Instant::now() < deadline, "the timeout never fired");
        std::thread::sleep(Duration::from_millis(1));
        net.state.poll_net(Instant::now());
    }
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: timeout_message("srv"),
        })
    );
    assert_eq!(net.state.left.path, local);

    // The late result, once released, changes nothing. F51.3: `cd \\srv`'s
    // own `Shares` job already logged its "Listing the shares of..." line
    // (and so already called repaint) before it ever blocked on the gate,
    // so the target has to be relative to `net.repaints`'s value right
    // now, not a bare `1` - see `wait_for_results`'s own doc comment.
    let target = net.repaints.load(Ordering::SeqCst) + 1;
    drop(gate_tx);
    net.state.cancel_dialog();
    wait_for_results(&net, target);
    net.state.poll_net(Instant::now());
    assert_eq!(net.state.left.path, local);
    assert_eq!(net.state.dialog, None);
}

/// F23.14's landing rule: `cd \\srv` from inside one of the server's own
/// shares - even a subfolder of one, not just its root - lands the cursor on
/// that share's row (`mounts.containing` resolving the subfolder back to its
/// share); from a local folder it lands on row 0 (the default).
#[test]
fn cd_to_a_bare_server_lands_on_the_share_just_left() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let docs = share_root(&net).join("docs");

    net.state
        .navigate(Side::Left, docs, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(
        net.state.left.entries[net.state.left.cursor].name, "share",
        "cd \\\\srv from \\\\srv\\share\\docs lands on [share]"
    );

    // From the share list, go to a local folder, then back to the server:
    // a local folder is not any of the server's shares, so this lands on
    // row 0.
    let local = net.local.path().to_path_buf();
    net.state
        .navigate(Side::Left, local, Landing::Top)
        .expect("local navigation is synchronous");
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 3);
    assert_eq!(net.state.left.cursor, 0);
}

/// F23.14/F23.10: the owned `\\locked\IPC$` session mount a listing with
/// credentials returns always ends up in `mounts` (so `disconnect_all`
/// closes it at exit) - including when its result arrives after a newer
/// navigation has already superseded it (F23.9's "every result's mount is
/// recorded, also a stale one's").
#[test]
fn a_share_lists_session_mount_is_recorded_even_when_the_result_is_stale() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);

    net.state.command_line = r"cd \\locked".to_string();
    net.state.run_command_line(net.state.active);
    // Releases exactly the first (unauthenticated) attempt - the gate stays
    // up for the credentialed retry started below.
    gate_tx.send(()).expect("release the first attempt");
    await_result(&mut net, 1);
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();

    // A newer navigation on the same panel supersedes the still-blocked
    // listing before it ever lands.
    let local = net.local.path().to_path_buf();
    net.state
        .navigate(Side::Left, local.clone(), Landing::Top)
        .expect("local navigation is synchronous");

    drop(gate_tx);
    await_result(&mut net, 2);

    assert_eq!(
        net.state.left.path, local,
        "the stale listing must not move the panel"
    );
    let mount = net
        .state
        .mounts
        .by_share(&ShareName {
            server: "locked".to_string(),
            share: "IPC$".to_string(),
        })
        .expect("the session mount is recorded even though the result was stale");
    assert!(
        mount.owned,
        "a listing's credentialed session mount is owned"
    );
}

/// F23.14 "Opening"/"Working in the share list": typed text with a drive
/// prefix (`D:` or `D:\...`) is *not* resolved relative to the server - it
/// leaves the share list like any other navigation (5.11 "Typed text"'s new
/// step only fires when `drive_letter` is `None`). Reusing the local tempdir
/// (a real drive-letter path) proves this lands there and clears `floor`,
/// and that `join_server`/`list_shares` are never consulted for it.
#[test]
fn typing_a_drive_letter_path_in_a_share_list_leaves_it() {
    let mut net = net_rig(None, false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    let share_calls_before = net.share_calls.lock().expect("share_calls").len();

    net.state
        .open_typed_path(Side::Left, &local.to_string_lossy())
        .expect("a drive-letter path must resolve locally, not via the server");

    assert_eq!(net.state.left.path, local);
    assert_eq!(
        net.state.left.floor, None,
        "leaving the share list for a local folder clears floor"
    );
    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        share_calls_before,
        "a drive-letter path must never call list_shares again"
    );
}

/// F23.14 "Working in the share list": a full UNC path typed while a share
/// list is showing is recognized as UNC *before* the share-list relative-text
/// step ever runs (`open_typed_path`'s `looks_like_unc` check comes first),
/// so it opens that path directly - it is never folded onto the share list's
/// own server via `join_server` (which would otherwise read it as the
/// relative text `\\srv\share`, relative to `srv`, and build nonsense like
/// `\\srv\srv\share`).
#[test]
fn typing_a_full_unc_path_in_a_share_list_opens_it_directly() {
    let mut net = net_rig(None, false);

    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let share_calls_before = net.share_calls.lock().expect("share_calls").len();

    net.state.command_line = r"cd \\srv\share".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);

    assert_eq!(net.state.left.path, share_root(&net));
    assert_eq!(
        net.state.left.floor,
        Some(share_root(&net)),
        "the share's own root is still its floor (F23.4), unlike the server's \
         share-list path"
    );
    assert_eq!(
        net.calls.lock().expect("calls").as_slice(),
        [("share".to_string(), None)],
        "the fake's connect received the share name as typed, not a \
         server-relative one"
    );
    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        share_calls_before,
        "a full UNC path must never call list_shares again"
    );
}

/// F23.14 "Opening": empty or whitespace-only typed text does nothing at all
/// while a share list is showing, exactly as it already does for an ordinary
/// `cd` (`open_typed_path`'s own `trimmed.is_empty()` guard, which runs
/// before the share-list relative-text step) - no navigation, no dialog, and
/// neither `connect` nor `list_shares` is ever consulted.
#[test]
fn empty_or_whitespace_text_in_a_share_list_does_nothing() {
    let mut net = net_rig(None, false);

    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let share_calls_before = net.share_calls.lock().expect("share_calls").len();

    for text in ["", "   ", "\t "] {
        net.state
            .open_typed_path(Side::Left, text)
            .expect("empty/whitespace text must do nothing, not error");
    }

    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(net.state.dialog, None);
    assert!(net.calls.lock().expect("calls").is_empty());
    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        share_calls_before,
        "empty/whitespace text must never call list_shares again"
    );
}

/// F23.13: the fake has no `\\srv\nosuch` share - `cd` to it gives the F23.8
/// "does not exist" error for the share itself.
#[test]
fn cd_to_a_share_the_fake_does_not_know_gives_the_share_does_not_exist_error() {
    let mut net = net_rig(None, false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv\nosuch".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#"The share "\\srv\nosuch" does not exist."#.to_string(),
        })
    );
    assert_eq!(net.state.left.path, local);
}

/// F23.13: `cd \\srv\share\nosuch` (a missing folder in an already-open
/// share) gives the F23.8 "directory does not exist" error, and
/// `cd \\srv\share\a.txt` (a file) gives the "is not a directory" error -
/// both reached through `open_typed_path`'s already-open-share branch
/// (`mounts.by_share`), not a fresh `Open` job.
#[test]
fn cd_to_a_missing_folder_or_a_file_in_an_open_share_gives_the_f23_8_errors() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv\share\nosuch".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#"The directory "\\srv\share\nosuch" does not exist."#.to_string(),
        })
    );
    assert_eq!(net.state.left.path, local);

    net.state.dialog = None;
    net.state.command_line = r"cd \\srv\share\a.txt".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#""\\srv\share\a.txt" is not a directory."#.to_string(),
        })
    );
    assert_eq!(net.state.left.path, local);
}

/// Review fix-up (finding 3): `open_typed_path` must remove only *one* pair
/// of surrounding quotes overall (F12.6/F23.1), not two - it used to strip a
/// pair itself and then hand the already-stripped text to
/// `net::looks_like_unc`/`net::parse_unc`, which each strip another pair of
/// their own. With two pairs typed (`cd ""\\srv\share""`), the old double
/// strip fully unquoted the text to a clean `\\srv\share`, so it was wrongly
/// recognized as the already-open share and navigated there. With only one
/// pair actually removed (this fix), one quote is left on each side, which
/// is no longer a UNC path at all (`looks_like_unc` sees a leading `"`, not
/// a backslash) - so this must fall through to the ordinary local-path
/// branch instead, never call the fake backend, and leave the panel where
/// it was.
#[test]
fn cd_with_doubled_quotes_around_a_unc_path_strips_only_one_pair() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let local = net.local.path().to_path_buf();

    net.state.command_line = "cd \"\"\\\\srv\\share\"\"".to_string();
    net.state.run_command_line(net.state.active);

    assert!(
        net.calls.lock().expect("lock").is_empty(),
        "a leftover quote must stop this from being recognized as the open \
         share at all, so the fake backend is never even consulted"
    );
    assert_eq!(
        net.state.left.path, local,
        "the panel must not have navigated into \\\\srv\\share"
    );
    assert!(
        matches!(net.state.dialog, Some(Dialog::Error { .. })),
        "expected a local-path Error dialog (the leftover-quote text does \
         not resolve to a real directory), got {:?}",
        net.state.dialog
    );
}

/// Review fix-up (finding 3), the non-UNC case: `cd ""x""` must resolve
/// exactly like a single `cmdline::resolve_cd_target` call on the raw,
/// doubly-quoted text would (one pair of quotes removed, leaving a literal
/// `"x"` component) - not like two stripping passes, which would wrongly
/// collapse it all the way down to a clean `x`.
#[test]
fn cd_with_doubled_quotes_around_a_plain_name_strips_only_one_pair() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    // A literal `"` is not a legal Windows filename character, so this
    // resolved target - a single strip leaves a literal `"x"` component -
    // fails at the OS level (`ERROR_INVALID_NAME`) rather than with a
    // "does not exist" error; either way it is the quoted path that must be
    // named in the error, never a double-stripped, unquoted `x`.
    let expected_target = proj.join("\"x\"");
    let expected_prefix = format!("Cannot open \"{}\": ", expected_target.display());

    state.command_line = "cd \"\"x\"\"".to_string();
    state.run_command_line(state.active);

    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert!(
                message.starts_with(&expected_prefix),
                "a single strip must leave a literal \"x\" component (not a \
                 double-stripped, unquoted `x`): expected the message to \
                 start with {expected_prefix:?}, got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert_eq!(state.left.path, proj, "the panel must not have navigated");
}

/// T68's own test list: "a cd with a blocked fake clears the field at
/// once" - the field and the panel both behave exactly as a `navigate`-
/// driven `Open` already does (T67), now reached through `cd`/
/// `open_typed_path`.
#[test]
fn cd_into_a_share_with_a_blocked_fake_clears_the_field_at_once() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv\share".to_string();
    net.state.run_command_line(net.state.active);

    assert_eq!(net.state.command_line, "");
    assert_eq!(
        net.state.left.path, local,
        "the old folder stays while blocked"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );

    drop(gate_tx);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, share_root(&net));
}

/// F23.13's credentials example in full: `cd \\srv\private` opens
/// `Dialog::Credentials` with an empty user name; OK with `bob`/`bad`
/// reopens it with `bob` kept, an empty password and the F23.5 error line;
/// OK with `bob`/`pw` opens the share; and `cd \\srv\other` (same server)
/// then opens with no dialog at all, reusing the session's credentials
/// (Q86/Q87). The fake's recorded `connect` calls confirm exactly which
/// credentials it saw, and when (`None` for the very first attempt).
#[test]
fn credentials_dialog_retries_then_succeeds_and_is_reused_for_another_share_on_the_same_server() {
    let mut net = net_rig(None, false);
    let root = share_root(&net);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv\private".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    let Some(Dialog::Credentials {
        side,
        target,
        user,
        password,
        error,
    }) = &net.state.dialog
    else {
        panic!("expected Dialog::Credentials, got {:?}", net.state.dialog);
    };
    assert_eq!(*side, Side::Left);
    assert_eq!(target, &UncTarget::Path(unc(r"\\srv\private")));
    assert_eq!(user.as_str(), "");
    assert_eq!(password.as_str(), "");
    assert!(error.is_none());
    assert_eq!(net.state.left.path, local, "the panel stays put");

    // Wrong password: OK retries, the fake refuses again, and the dialog
    // reopens with the user name kept, an empty password, and the error line.
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "bad".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 2);
    let Some(Dialog::Credentials {
        user,
        password,
        error,
        ..
    }) = &net.state.dialog
    else {
        panic!(
            "expected Dialog::Credentials again, got {:?}",
            net.state.dialog
        );
    };
    assert_eq!(user.as_str(), "bob");
    assert_eq!(password.as_str(), "");
    assert_eq!(
        error.as_deref(),
        Some("The user name or password was not accepted")
    );

    // The right password: OK retries again and the share opens.
    if let Some(Dialog::Credentials { password, .. }) = &mut net.state.dialog {
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 3);
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, root);

    // `\\srv\other` is on the same server: it opens with the session
    // credentials, without asking again (Q86).
    net.state.command_line = r"cd \\srv\other".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 4);
    assert_eq!(
        net.state.dialog, None,
        "no dialog: the session credentials are reused"
    );
    assert_eq!(net.state.left.path, root);

    let calls = net.calls.lock().expect("calls").clone();
    assert_eq!(
        calls,
        vec![
            ("private".to_string(), None),
            (
                "private".to_string(),
                Some(Credentials {
                    user: "bob".to_string(),
                    password: "bad".to_string(),
                })
            ),
            ("private".to_string(), Some(bob_pw())),
            ("other".to_string(), Some(bob_pw())),
        ],
        "None for the first attempt, the typed credentials after each OK (T68)"
    );

    // Q87: never logged/formatted with the password visible.
    assert!(!format!("{:?}", bob_pw()).contains("pw"));
}

/// F23.5: Cancel in the Credentials dialog closes it with no error at all,
/// and the panel is exactly where it was before the `cd`.
#[test]
fn cancel_in_the_credentials_dialog_leaves_the_panel_unchanged_with_no_error() {
    let mut net = net_rig(None, false);
    let local = net.local.path().to_path_buf();

    net.state.command_line = r"cd \\srv\private".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert!(matches!(net.state.dialog, Some(Dialog::Credentials { .. })));

    net.state.cancel_dialog();

    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, local);
}

/// T68's own test list: "`Debug` of an open `Dialog::Credentials` does not
/// contain the password" (F23.5/Q87) - `Dialog`'s hand-written `Debug`
/// (`app.rs`) redacts it exactly like [`Credentials`]'s own.
#[test]
fn debug_of_an_open_credentials_dialog_does_not_contain_the_password() {
    let dialog = Dialog::Credentials {
        side: Side::Left,
        target: UncTarget::Path(unc(r"\\srv\private")),
        user: "bob".to_string(),
        password: "super-secret".to_string(),
        error: None,
    };
    let text = format!("{dialog:?}");
    assert!(!text.contains("super-secret"), "got {text:?}");
    assert!(
        text.contains("bob"),
        "the user name is not sensitive and should still show, got {text:?}"
    );
}

/// F23.5's last rule (Q86): a refusal *inside* an already-open share (as
/// opposed to one being opened) is a plain F1.11/F12.8 error, never the
/// Credentials dialog. Tested with a real permission-denied subfolder
/// (`DenyReadGuard`, the same real-filesystem technique
/// `run_command_line_cd_into_a_real_access_denied_directory_shows_cannot_open_error`
/// already uses for a local folder) rather than a scripted `NetError`,
/// since the worker's `List` job has no classifier yet that would turn a
/// real OS error into `NetError::AccessDenied` in this pass (only the real
/// Windows backend does, T72).
///
/// Review fix-up: despite what an earlier version of this comment claimed,
/// this does *not* prove `poll_net`'s Credentials branch is keyed on
/// `pending.unc`/`connected` rather than on which `NetFailure` came back -
/// `DenyReadGuard`'s real OS denial surfaces here as `NetFailure::Read`
/// (nothing classifies it into `NetFailure::Net(AccessDenied(_))` in this
/// pass), which never matches that branch's pattern regardless of
/// `pending.unc`. What this test actually shows is the real-filesystem,
/// integration-level case: a real permission-denied folder inside an
/// already-open share gives the ordinary error, not a dialog. The keying
/// on `pending.unc`/`connected` itself is proven at the unit level instead,
/// by `app.rs`'s own `poll_net_access_denied_on_a_list_never_opens_credentials_dialog`
/// and `poll_net_credentials_dialog_requires_both_an_open_and_a_failed_connect`,
/// which can build a `NetFailure::Net(AccessDenied(_))` `NetResult` by hand
/// (private access `tests/app.rs` doesn't have) to actually reach that
/// match arm.
#[cfg(windows)]
#[test]
fn a_real_access_denied_subfolder_inside_an_open_share_gives_the_cannot_open_error_not_a_dialog() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    let locked = root.join("docs");
    let _guard = DenyReadGuard::new(&locked);

    net.state.command_line = r"cd \\srv\share\docs".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    match &net.state.dialog {
        Some(Dialog::Error { message }) => {
            let expected_prefix = r#"Cannot open "\\srv\share\docs": "#;
            assert!(
                message.starts_with(expected_prefix),
                "expected the message to start with {expected_prefix:?}, got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert_eq!(net.state.left.path, net.local.path());
}

// ---- T81 (F23): working in a share list -----------------------------------

/// F23.14 "Working in the share list" (T81): Enter on a share-list row opens
/// that share exactly as typing its UNC path would (F23.3-F23.5), through
/// `enter_row`/`open_unc` - Ctrl+PageDown sends the identical `Command::Enter`,
/// so this also covers it.
#[test]
fn enter_on_a_share_list_row_opens_that_share() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    net.state.left.cursor = row_named(&net.state, Side::Left, "share");

    net.state.dispatch(Command::Enter);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );
    assert_eq!(
        net.state.left.path,
        PathBuf::from(r"\\srv"),
        "the panel keeps the share list until the open lands"
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, share_root(&net));
    assert_eq!(net.state.left.floor, Some(share_root(&net)));
    assert!(names_of(&net.state, Side::Left).contains(&"docs".to_string()));
}

/// Same as above, but through a double-click (`double_click_row`) instead of
/// the keyboard.
#[test]
fn double_click_on_a_share_list_row_opens_that_share() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let row = row_named(&net.state, Side::Left, "share");

    net.state.double_click_row(Side::Left, row);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, share_root(&net));
    assert_eq!(net.state.left.floor, Some(share_root(&net)));
}

/// Sanity check: `enter_row` reads only the cursor row and its `EntryKind`,
/// never `is_marked` - a marked share-list row (unreachable through the UI,
/// since the dispatch guards above never let a share-list row get marked in
/// the first place) still opens exactly like an unmarked one. This forces
/// the mark directly through `PanelState::set_mark_at`, bypassing
/// `dispatch`'s guards entirely, precisely to check `enter_row` itself has
/// no implicit dependence on "nothing is ever marked here" holding true.
#[test]
fn enter_on_a_share_list_row_opens_that_share_even_if_the_row_is_marked() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let row = row_named(&net.state, Side::Left, "share");
    net.state.left.cursor = row;
    net.state.left.set_mark_at(row, true);
    assert!(
        net.state.left.is_marked(row),
        "the mark must actually be set for this sanity check to mean anything"
    );

    net.state.dispatch(Command::Enter);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, share_root(&net));
    assert_eq!(net.state.left.floor, Some(share_root(&net)));
}

/// F23.14 "Working in the share list" / "Enter": "A share that is already
/// open is shown at once (F23.4)" - with `\\srv\share` already mounted,
/// Enter on its row in the share list goes straight to `open_unc`'s
/// already-mounted branch (`navigate`): the status is F23.3's "already
/// open" wording, `Reading \\srv\share...`, never `Connecting to
/// \\srv\share...` (no reconnect, no credentials round trip), and it lands
/// on the share's own listing without the share list ever being asked for
/// again.
#[test]
fn enter_on_a_share_list_row_for_an_already_open_share_shows_it_at_once() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let share_calls_before = net.share_calls.lock().expect("share_calls").len();
    net.state.left.cursor = row_named(&net.state, Side::Left, "share");

    net.state.dispatch(Command::Enter);

    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Reading \\srv\share\...")
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, share_root(&net));
    assert_eq!(net.state.left.floor, Some(share_root(&net)));
    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        share_calls_before,
        "the already-mounted share must not call list_shares again"
    );
}

/// F23.14 "Working in the share list" (T81): marking, `MkDir`, `Copy`,
/// `Move`, `Delete`, `View` and `Edit` do nothing at all while the active
/// panel shows a share list - no dialog, no error, and neither the listing,
/// the cursor nor any mark changes.
#[test]
fn commands_that_do_nothing_in_a_share_list() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    let commands = [
        Command::ToggleMark,
        Command::ToggleMarkAndDown,
        Command::SelectUp,
        Command::SelectDown,
        Command::SelectPageUp,
        Command::SelectPageDown,
        Command::MkDir,
        Command::Copy,
        Command::Move,
        Command::Delete,
        Command::View,
        Command::Edit,
    ];
    for cmd in commands {
        let names_before = names_of(&net.state, Side::Left);
        let cursor_before = net.state.left.cursor;

        net.state.dispatch(cmd);

        assert_eq!(net.state.dialog, None, "{cmd:?} must not open a dialog");
        assert_eq!(
            names_of(&net.state, Side::Left),
            names_before,
            "{cmd:?} must not change the listing"
        );
        assert_eq!(
            net.state.left.cursor, cursor_before,
            "{cmd:?} must not move the cursor"
        );
        assert_eq!(
            net.state.left.summary().marked_files + net.state.left.summary().marked_dirs,
            0,
            "{cmd:?} must not mark anything"
        );
        assert!(
            net.state.viewers.is_empty(),
            "{cmd:?} must not open a viewer"
        );
    }
}

/// F23.14 "Working in the share list" (T81): Ctrl+click does nothing either -
/// no mark, no dialog.
#[test]
fn ctrl_click_on_a_share_list_row_does_nothing() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let row = row_named(&net.state, Side::Left, "private");

    net.state.ctrl_click_row(Side::Left, row);

    assert_eq!(
        net.state.left.summary().marked_files + net.state.left.summary().marked_dirs,
        0
    );
    assert_eq!(net.state.dialog, None);
}

/// F1.12/T87 "Ctrl+click activates the clicked panel": even on a share-list
/// row, where F23.14 makes the click mark nothing and open no dialog,
/// `self.active = side` must still happen - proving the activation runs
/// before `ctrl_click_row`'s share-list early return, not after it.
#[test]
fn ctrl_click_on_a_share_list_row_still_activates_the_panel() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    net.state.dispatch(Command::SwitchPanel);
    assert_eq!(net.state.active, Side::Right, "setup: right must be active");
    let row = row_named(&net.state, Side::Left, "private");
    let cursor_before = net.state.left.cursor;

    net.state.ctrl_click_row(Side::Left, row);

    assert_eq!(
        net.state.active,
        Side::Left,
        "Ctrl+click must activate the clicked panel even in a share list"
    );
    assert_eq!(
        net.state.left.summary().marked_files + net.state.left.summary().marked_dirs,
        0,
        "Ctrl+click must still mark nothing in a share list"
    );
    assert_eq!(net.state.dialog, None);
    assert_eq!(
        net.state.left.cursor, cursor_before,
        "Ctrl+click must not move the cursor in a share list"
    );
}

/// Review fix-up (T81 code review finding 4): a Ctrl+click in a share list
/// still closes an open quick search first (F8.11: "A mouse click,
/// double-click, Ctrl+click or drive selection on either panel also closes
/// it first"), exactly like `click_row`/`select_drive` already do, even
/// though the click itself goes on to do nothing else there (no mark, no
/// dialog) - `ctrl_click_row`'s share-list early return must run *after*
/// `end_shift_sweep`/`self.search = None`, not before.
#[test]
fn ctrl_click_on_a_share_list_row_still_closes_an_open_quick_search_first() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let row = row_named(&net.state, Side::Left, "private");

    net.state.dispatch(Command::QuickSearchType('p'));
    assert!(
        net.state.search.is_some(),
        "quick search should be open before the Ctrl+click"
    );
    let cursor_before = net.state.left.cursor;

    net.state.ctrl_click_row(Side::Left, row);

    assert!(
        net.state.search.is_none(),
        "Ctrl+click must close the open quick search even in a share list"
    );
    assert_eq!(
        net.state.left.summary().marked_files + net.state.left.summary().marked_dirs,
        0,
        "Ctrl+click must still mark nothing in a share list"
    );
    assert_eq!(net.state.dialog, None);
    assert_eq!(
        net.state.left.cursor, cursor_before,
        "Ctrl+click must not move the cursor in a share list"
    );
}

/// F23.14 "Working in the share list": `cd share\docs`, typed while a share
/// list is showing, is resolved relative to the server (`join_server`) into
/// `cd \\srv\share\docs`, which then opens through the ordinary (not yet
/// open) UNC path, landing on `docs`'s own listing.
#[test]
fn cd_relative_text_in_a_share_list_resolves_against_the_server() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    net.state.command_line = r"cd share\docs".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);

    assert_eq!(net.state.left.path, share_root(&net).join("docs"));
    assert_eq!(names_of(&net.state, Side::Left), ["..", "2026"]);
}

/// F23.14 "Working in the share list" / 5.11's "Guards" note ("`GoUp` and
/// `GoRoot` already do nothing through `floor`"): Backspace/Ctrl+PageUp
/// (both map to `Command::GoUp`, `src/ui/keys.rs`) and Ctrl+\
/// (`Command::GoRoot`) do nothing at a share list - there is no dedicated
/// share-list guard for either, they rely entirely on `plan_up`/`plan_root`
/// returning `None` once `floor` equals `path` (2.24's note that this relies
/// on `floor` rather than `Path::parent()`). `cd ..` and `cd .` reach the
/// same no-op through `join_server`'s own "`..`/`.` stop at the server"
/// rule, so the command line still clears (a successful no-op, like F12.5's
/// bare `cd`), but nothing else about the panel changes and `list_shares` is
/// never called again by any of the four.
#[test]
fn cd_dotdot_in_a_share_list_does_nothing() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let share_calls_before = net.share_calls.lock().expect("share_calls").len();
    let cursor_before = net.state.left.cursor;

    net.state.dispatch(Command::GoUp);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "GoUp");
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")), "GoUp");
    assert_eq!(net.state.left.cursor, cursor_before, "GoUp");
    assert_eq!(net.state.dialog, None, "GoUp");
    assert_eq!(net.state.pending_status(Side::Left), None, "GoUp");

    net.state.dispatch(Command::GoRoot);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "GoRoot");
    assert_eq!(
        net.state.left.floor,
        Some(PathBuf::from(r"\\srv")),
        "GoRoot"
    );
    assert_eq!(net.state.left.cursor, cursor_before, "GoRoot");
    assert_eq!(net.state.dialog, None, "GoRoot");
    assert_eq!(net.state.pending_status(Side::Left), None, "GoRoot");

    net.state.command_line = "cd ..".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "cd ..");
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")), "cd ..");
    assert_eq!(net.state.command_line, "", "cd ..");
    assert_eq!(net.state.dialog, None, "cd ..");
    assert_eq!(net.state.pending_status(Side::Left), None, "cd ..");
    assert_eq!(net.state.left.cursor, cursor_before, "cd ..");

    net.state.command_line = "cd .".to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "cd .");
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")), "cd .");
    assert_eq!(net.state.command_line, "", "cd .");
    assert_eq!(net.state.dialog, None, "cd .");
    assert_eq!(net.state.pending_status(Side::Left), None, "cd .");
    assert_eq!(net.state.left.cursor, cursor_before, "cd .");

    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        share_calls_before,
        "none of GoUp, GoRoot, `cd ..` or `cd .` must ever call list_shares again"
    );
}

/// F23.14 "Working in the share list": quick search (F8-style, a typed
/// letter) moves the cursor among the share rows exactly as it does in a
/// folder - the F23.14 example's "Alt+P: the cursor moves to `[private]`".
#[test]
fn quick_search_in_a_share_list_moves_the_cursor_among_share_rows() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.cursor, 0, "starts on row 0 ([Music])");

    net.state.dispatch(Command::QuickSearchType('p'));

    assert_eq!(
        net.state.left.cursor,
        row_named(&net.state, Side::Left, "private"),
        "a quick search for 'p' should move the cursor to [private]"
    );
}

/// F23.14 "F5/F6 into a share list": F5 and F6, with a cursor item in the
/// *active* (local) panel while the *inactive* panel shows a share list,
/// show the exact F23.14 error text instead of opening `Dialog::Transfer`.
#[test]
fn copy_and_move_toward_a_share_list_in_the_other_panel_show_the_not_a_folder_error() {
    let mut net = net_rig(None, false);
    net.state.active = Side::Right;
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    net.state.active = Side::Left;
    net.state.left.cursor = row_named(&net.state, Side::Left, "b.txt");

    for cmd in [Command::Copy, Command::Move] {
        net.state.dispatch(cmd);
        assert_eq!(
            net.state.dialog,
            Some(Dialog::Error {
                message: not_a_folder_target_message(r"\\srv"),
            }),
            "{cmd:?} toward a share list must show the F23.14 error, not open Dialog::Transfer"
        );
        net.state.dialog = None;
    }
}

/// F23.6/F23.14 regression check: typing a bare server (`\\srv`) into the
/// Copy/Move target field itself (as opposed to the *other panel* being a
/// share list, tested above) still gives `parse_unc`'s own F23.1
/// "share name is missing" text and keeps the dialog open - unchanged by
/// T81, since `map_transfer_target` goes through `parse_unc`, not
/// `parse_unc_target`.
#[test]
fn copy_target_text_of_a_bare_server_keeps_the_dialog_open_with_the_share_missing_error() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Right, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);
    net.state.left.cursor = row_named(&net.state, Side::Left, "b.txt");

    net.state.dispatch(Command::Copy);
    assert!(
        matches!(net.state.dialog, Some(Dialog::Transfer { .. })),
        "expected Dialog::Transfer, got {:?}",
        net.state.dialog
    );
    if let Some(Dialog::Transfer { text, .. }) = &mut net.state.dialog {
        *text = r"\\srv".to_string();
    }

    net.state.confirm_dialog();

    match &net.state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, r"\\srv");
            assert_eq!(
                error.as_deref(),
                Some(r"Type a share name after the server, for example \\srv\share.")
            );
        }
        other => panic!("expected Dialog::Transfer to stay open, got {other:?}"),
    }
}

/// F23.14 "F21's working folder": a command typed in the command line while
/// the active panel shows a share list starts in the Windows folder
/// (`SystemRoot`, or `C:\Windows` when that is not set) - `\\srv` is not a
/// real folder, so the recording launcher must never see it as `cwd`.
#[test]
fn f21_working_folder_is_the_windows_folder_for_a_share_list() {
    let mut net = net_rig(None, false);
    let requests = Rc::new(RefCell::new(Vec::new()));
    net.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);

    net.state.command_line = "dir".to_string();
    net.state.run_command_line(net.state.active);

    let expected_cwd = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir".to_string()),
            cwd: expected_cwd,
        }],
        "the Windows folder must be used as cwd, not \\\\srv"
    );
    assert_eq!(
        net.state.command_line, "",
        "a successful start clears the field"
    );
}

/// F23.14 "Refresh": a share list is never re-read (no `list_shares` call,
/// no pending status, no listing change) after a file operation finishes -
/// `refresh_side` returns at once for a share-list side.
#[test]
fn a_share_list_is_never_re_read_after_a_job() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let share_calls_before = net.share_calls.lock().expect("share_calls").len();
    let names_before = names_of(&net.state, Side::Left);

    let id = empty_job(&mut net.state);
    net.state.on_job_events(vec![JobEvent::Finished(
        id,
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        },
    )]);

    assert_eq!(
        net.state.pending_status(Side::Left),
        None,
        "no background re-read was started for the share-list side"
    );
    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        share_calls_before,
        "a share list must never be re-read (list_shares) after a job"
    );
    assert_eq!(names_of(&net.state, Side::Left), names_before);
}

/// F23.14's "Opening" step, reached directly through `open_typed_path`
/// rather than the command line - the same call F24.4's bookmark Enter uses
/// (a bookmarked `\\srv` lists the shares again, 5.11 "Typed text").
#[test]
fn open_typed_path_for_a_bare_server_works_directly_like_a_bookmark() {
    let mut net = net_rig(None, false);

    net.state
        .open_typed_path(Side::Left, r"\\srv")
        .expect("a bare server name must be accepted");
    await_result(&mut net, 1);

    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
}

/// T78 gap check: a bookmark pointing at a share list's own root (`\\srv`,
/// no share name, F23.14) round-trips through Insert and Enter exactly as
/// an ordinary folder bookmark does. `display_path` falls back to
/// `path.display()` for `\\srv` (no mount's `local_root` contains it, since
/// the IPC$ session mount's own root is `\\srv\IPC$`), so Insert stores the
/// bare server text, and Jump (`open_typed_path`) takes the same
/// `UncTarget::Server` branch `open_typed_path_for_a_bare_server_works_
/// directly_like_a_bookmark` above exercises directly - this test drives it
/// through the actual `BookmarkAdd`/`BookmarkJump` commands instead.
#[test]
fn bookmark_on_a_share_list_root_round_trips_through_insert_and_jump() {
    let mut net = net_rig(None, false);
    net.state
        .open_typed_path(Side::Left, r"\\srv")
        .expect("a bare server name must be accepted");
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "sanity");

    net.state.dispatch(Command::BookmarkMenu);
    net.state.dispatch(Command::BookmarkAdd);
    assert_eq!(
        net.state.settings.bookmarks.paths,
        vec![r"\\srv".to_string()],
        "Insert stores the bare server text, not the IPC$ session's local root"
    );
    net.state.dispatch(Command::BookmarkClose);

    // Move away, then jump back via the bookmark.
    let local = net.local.path().to_path_buf();
    net.state
        .navigate(Side::Left, local, Landing::Top)
        .expect("navigate away");
    assert_ne!(net.state.left.path, PathBuf::from(r"\\srv"), "sanity");

    net.state.dispatch(Command::BookmarkMenu);
    net.state.dispatch(Command::BookmarkJump);
    assert!(
        net.state.bookmark_menu.is_none(),
        "the popup closes on jump"
    );
    await_result(&mut net, 2);

    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"],
        "the share list is listed again, exactly as typing \\\\srv would"
    );
}

// ---- T94 (F23.15): going up from a share root ----------------------------

/// F23.15's basic example: `Command::GoUp` (Backspace/Ctrl+PageUp) at a
/// share root lists the server's shares exactly as `cd \\srv` does - the
/// `Connecting to \\srv...` status while the panel keeps the share root,
/// and after the result the share list with the cursor on the share just
/// left, nothing marked, and exactly one `list_shares` call with no
/// credentials.
#[test]
fn go_up_at_a_share_root_lists_the_servers_shares() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.left.path, root,
        "the panel keeps its folder meanwhile"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "share");
    assert_eq!(net.state.left.summary().marked_files, 0);
    assert_eq!(net.state.left.summary().marked_dirs, 0, "nothing is marked");
    assert_eq!(
        net.share_calls.lock().expect("share_calls").as_slice(),
        [("srv".to_string(), None)]
    );
}

/// F23.15's "the command line's text and focus are never changed": `GoUp`
/// at a share root leaves `command_line` exactly as it was, both while the
/// request is pending and after the share list lands.
#[test]
fn go_up_at_a_share_root_keeps_the_command_lines_text() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    net.state.command_line = "abc".to_string();

    net.state.dispatch(Command::GoUp);
    assert_eq!(net.state.command_line, "abc", "while connecting");

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.command_line, "abc", "after the share list lands");
}

/// F23.15's "in a folder inside a share... Backspace and Ctrl+PageUp go to
/// the parent folder": from `docs`, the first `GoUp` only reads the share
/// root (no `list_shares` call); only a second `GoUp`, now at the root,
/// lists the server's shares.
#[test]
fn go_up_from_inside_a_share_only_goes_up_one_level_then_lists_the_shares_next_time() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.join("docs"), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "docs");
    assert!(
        net.share_calls.lock().expect("share_calls").is_empty(),
        "going up inside a share never lists its server's shares"
    );

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 3);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "share");
    assert_eq!(
        net.share_calls.lock().expect("share_calls").as_slice(),
        [("srv".to_string(), None)]
    );
}

/// F23.15's "Unchanged": at a share root, `GoRoot` (Ctrl+\) is a
/// synchronous no-op (`plan_root` is also `None` there), and `cd ..` still
/// just stays at the root (F23.4) - neither ever calls `list_shares`.
#[test]
fn go_root_and_cd_dotdot_at_a_share_root_start_no_list_and_stay_put() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoRoot);
    assert_eq!(net.state.left.path, root, "GoRoot");
    assert_eq!(net.state.pending_status(Side::Left), None, "GoRoot");

    net.state.command_line = "cd ..".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root, "cd ..");
    assert_eq!(net.state.left.floor, Some(root), "cd ..");
    assert_eq!(net.state.dialog, None);

    assert!(
        net.share_calls.lock().expect("share_calls").is_empty(),
        "GoRoot and cd .. never list the shares at a share root"
    );
}

/// F23.15's "in a share list... they still do nothing": once `GoUp` has
/// listed the shares, a further `GoUp` or `GoRoot` there changes nothing
/// and never calls `list_shares` again.
#[test]
fn go_up_and_go_root_in_the_share_list_reached_by_go_up_still_do_nothing() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    let calls_before = net.share_calls.lock().expect("share_calls").len();
    let cursor_before = net.state.left.cursor;

    net.state.dispatch(Command::GoUp);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "GoUp");
    assert_eq!(net.state.left.cursor, cursor_before, "GoUp");
    assert_eq!(net.state.pending_status(Side::Left), None, "GoUp");

    net.state.dispatch(Command::GoRoot);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"), "GoRoot");
    assert_eq!(net.state.left.cursor, cursor_before, "GoRoot");
    assert_eq!(net.state.pending_status(Side::Left), None, "GoRoot");

    assert_eq!(
        net.share_calls.lock().expect("share_calls").len(),
        calls_before,
        "nothing above the share list is ever listed again"
    );
}

/// F23.15's "the server is written as in the share's path": `cd \\SRV\share`
/// (upper-case) opens that way, and `GoUp` from its root lists `\\SRV`
/// (case kept) with the cursor on `share`.
#[test]
fn go_up_lands_on_the_share_regardless_of_the_servers_letter_case() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\SRV\share".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, share_root(&net), "sanity");

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\SRV"));
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "share");
}

/// F23.15's `\\locked` example continued: after the credentials prompt is
/// accepted for the share list, entering `data` and then pressing `GoUp`
/// reuses those session credentials with no dialog, and the fake's last
/// `list_shares` call carries them.
#[test]
fn go_up_reuses_session_credentials_after_an_initial_locked_auth() {
    let mut net = net_rig(None, false);

    net.state.command_line = r"cd \\locked".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 2);
    assert_eq!(net.state.dialog, None);

    net.state.left.cursor = row_named(&net.state, Side::Left, "data");
    net.state.dispatch(Command::Enter);
    await_result(&mut net, 3);
    assert_eq!(net.state.left.path, net.locked.path());

    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.dialog, None,
        "the session credentials are reused without asking"
    );
    await_result(&mut net, 4);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\locked"));
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "data");

    let calls = net.share_calls.lock().expect("share_calls").clone();
    assert_eq!(
        calls.last(),
        Some(&("locked".to_string(), Some(bob_pw()))),
        "GoUp's own list_shares call reuses this session's credentials for locked"
    );
}

/// F23.15's `\\locked\Music` example (Q134's retry-landing case): a share
/// that is already mounted with no session credentials recorded. `GoUp`
/// there opens `Connect to server` with F23.14's text; Cancel leaves the
/// panel unchanged with no error; a wrong password reopens the dialog with
/// the user name kept, an empty password and the error line; the right
/// password shows the share list with the cursor on `Music` - the share
/// just left - not row 0.
#[test]
fn go_up_at_an_already_mounted_share_without_session_credentials_asks_then_lands_on_it() {
    let mut net = net_rig(None, false);
    let music = mount_share_directly(
        &mut net,
        ShareName {
            server: "locked".to_string(),
            share: "Music".to_string(),
        },
    );
    let music_root = music.path().to_path_buf();
    net.state
        .navigate(Side::Left, music_root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, music_root, "sanity");
    assert_eq!(net.state.left.floor, Some(music_root.clone()), "sanity");

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 2);
    let Some(Dialog::Credentials {
        side,
        target,
        user,
        error,
        ..
    }) = &net.state.dialog
    else {
        panic!("expected Dialog::Credentials, got {:?}", net.state.dialog);
    };
    assert_eq!(*side, Side::Left);
    assert_eq!(target, &UncTarget::Server("locked".to_string()));
    assert_eq!(user.as_str(), "");
    assert!(error.is_none());
    assert_eq!(
        credentials_message(target),
        "The server \"\\\\locked\" refused to list its shares. Enter a user \
         name and password for the server \"locked\"."
    );

    // Cancel: the panel is still at the share root, with no dialog and no error.
    net.state.cancel_dialog();
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, music_root);

    // Backspace again, then a wrong password: the dialog reopens with the
    // user name kept, an empty password and the F23.5 error line.
    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 3);
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "bad".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 4);
    let Some(Dialog::Credentials {
        user,
        password,
        error,
        ..
    }) = &net.state.dialog
    else {
        panic!(
            "expected Dialog::Credentials again, got {:?}",
            net.state.dialog
        );
    };
    assert_eq!(user.as_str(), "bob");
    assert_eq!(password.as_str(), "");
    assert_eq!(
        error.as_deref(),
        Some("The user name or password was not accepted")
    );

    // The right password: this is the Q134 retry-landing check - the
    // cursor lands on `Music`, the share just left, not row 0.
    if let Some(Dialog::Credentials { password, .. }) = &mut net.state.dialog {
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 5);
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\locked"));
    assert_eq!(names_of(&net.state, Side::Left), ["data", "Music"]);
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "Music");
}

/// F23.15's `nosrv`/`empty` error examples, each for a share that is open
/// without session credentials: the panel stays at that share's root, with
/// `floor` unchanged, and the matching F23.14 error text.
#[test]
fn go_up_errors_for_nosrv_and_empty_leave_the_panel_at_the_share_root() {
    let mut net = net_rig(None, false);

    let nosrv = mount_share_directly(
        &mut net,
        ShareName {
            server: "nosrv".to_string(),
            share: "data".to_string(),
        },
    );
    let nosrv_root = nosrv.path().to_path_buf();
    net.state
        .navigate(Side::Left, nosrv_root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 2);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: r#"Cannot reach the server "nosrv": The network path was not found."#
                .to_string(),
        })
    );
    assert_eq!(net.state.left.path, nosrv_root);
    assert_eq!(net.state.left.floor, Some(nosrv_root));

    net.state.dialog = None;

    let empty = mount_share_directly(
        &mut net,
        ShareName {
            server: "empty".to_string(),
            share: "data".to_string(),
        },
    );
    let empty_root = empty.path().to_path_buf();
    net.state
        .navigate(Side::Left, empty_root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 3);

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 4);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: no_shares_message("empty"),
        })
    );
    assert_eq!(net.state.left.path, empty_root);
    assert_eq!(net.state.left.floor, Some(empty_root));
}

/// F23.15's `\\srv\C$` example: a hidden share that `list_shares` never
/// reports lands on row 0, since `apply_listing`'s `focus_name_ignore_case`
/// cannot find it among the listed rows.
#[test]
fn go_up_from_a_hidden_dollar_share_lands_on_row_0() {
    let mut net = net_rig(None, false);
    let dollar = mount_share_directly(
        &mut net,
        ShareName {
            server: "srv".to_string(),
            share: "C$".to_string(),
        },
    );
    let root = dollar.path().to_path_buf();
    net.state
        .navigate(Side::Left, root, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(
        net.state.left.cursor, 0,
        "C$ is not listed, so this lands on row 0"
    );
}

/// F23.15's blocked-listing example: `GoUp` shows `Connecting to \\srv...`
/// and the panel stays usable (Down/Tab still work) while blocked; after
/// the (shortened, in tests) timeout the F23.8 timeout error is shown and
/// the panel is still at the share root; the late result, once released,
/// changes nothing.
#[test]
fn a_blocked_go_up_keeps_the_panel_usable_then_times_out_and_ignores_the_late_result() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    net.state.net_timeout = Duration::from_millis(50);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    net.state.dispatch(Command::CursorDown);
    assert_eq!(
        net.state.left.cursor, 1,
        "the panel is still usable while blocked"
    );
    net.state.dispatch(Command::SwitchPanel);
    assert_eq!(net.state.active, Side::Right);
    net.state.active = Side::Left;

    let deadline = Instant::now() + Duration::from_secs(10);
    while net.state.dialog.is_none() {
        assert!(Instant::now() < deadline, "the timeout never fired");
        std::thread::sleep(Duration::from_millis(1));
        net.state.poll_net(Instant::now());
    }
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: timeout_message("srv"),
        })
    );
    assert_eq!(net.state.left.path, root);

    // F51.3: `GoUp`'s own `Shares` job already logged its own line before
    // blocking on the gate, same reasoning as `a_blocked_share_list_keeps_
    // the_panel_usable_then_times_out` above - the target has to be
    // relative to `net.repaints`'s value right now.
    let target = net.repaints.load(Ordering::SeqCst) + 1;
    drop(gate_tx);
    net.state.cancel_dialog();
    wait_for_results(&net, target);
    net.state.poll_net(Instant::now());
    assert_eq!(net.state.left.path, root, "the late result is ignored");
    assert_eq!(net.state.dialog, None);
}

/// F23.15's superseding example word-for-word: "`GoUp`, then `cd <L>` before
/// the result" - at a share root, then a local navigation of the same
/// panel typed on the command line before the share list lands. The stale
/// result must not move the panel, and it stays at `L` afterwards.
#[test]
fn go_up_then_a_local_navigation_before_the_result_supersedes_it() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    let local = net.local.path().to_path_buf();
    net.state.command_line = format!("cd \"{}\"", local.display());
    net.state.run_command_line(net.state.active);
    assert_eq!(net.state.left.path, local, "cd <L> is synchronous locally");
    assert_eq!(net.state.pending_status(Side::Left), None);

    await_result(&mut net, 2);
    assert_eq!(
        net.state.left.path, local,
        "the stale share list must not move the panel"
    );
}

/// F23.15's "An ordinary command" rule: `GoUp` closes an open quick search
/// first (F8.11/F11.3), then still starts the share list normally.
#[test]
fn go_up_closes_an_open_quick_search_first() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dispatch(Command::QuickSearchType('m'));
    assert!(net.state.search.is_some(), "sanity: the search opened");

    net.state.dispatch(Command::GoUp);
    assert!(
        net.state.search.is_none(),
        "GoUp closes the search first (F11.3)"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
}

/// F23.15's "it is ignored while a modal dialog is open": with `Dialog::MkDir`
/// open, `GoUp` at a share root does nothing at all - no `list_shares` call,
/// the panel stays put, and the dialog stays open.
#[test]
fn go_up_does_nothing_while_a_modal_dialog_is_open() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });
    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.left.path, root,
        "GoUp does nothing while a dialog is open"
    );
    assert_eq!(net.state.pending_status(Side::Left), None);
    assert!(
        net.share_calls.lock().expect("share_calls").is_empty(),
        "no list_shares call starts while a dialog is open"
    );
    assert!(matches!(net.state.dialog, Some(Dialog::MkDir { .. })));
}

/// Gap beyond T94's own test list: with session credentials already stored
/// for *two different* servers (`locked`, from a list retry, and `srv`,
/// from opening `\\srv\private`, with the right panel acting on `srv` right
/// in between), `GoUp` from the left panel's `\\locked\data` root still
/// resolves to `locked` - `share_root_server`'s server-name extraction and
/// the session-credentials lookup both key off the *current* panel's own
/// share, never the other, more recently touched, server. No dialog
/// reopens (the stored `locked` credentials are reused), and the recorded
/// `list_shares` call names `locked`, not `srv`.
#[test]
fn go_up_uses_the_current_shares_own_server_even_with_another_servers_credentials_in_play() {
    let mut net = net_rig(None, false);

    net.state.command_line = r"cd \\locked".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 2);
    assert_eq!(net.state.dialog, None, "sanity: locked's list is in");

    net.state.left.cursor = row_named(&net.state, Side::Left, "data");
    net.state.dispatch(Command::Enter);
    await_result(&mut net, 3);
    assert_eq!(net.state.left.path, net.locked.path(), "sanity");

    // In between, the *right* panel opens a share of a different server
    // that also needs credentials, storing its own session entry for `srv`.
    net.state.active = Side::Right;
    net.state.command_line = r"cd \\srv\private".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 4);
    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 5);
    assert_eq!(net.state.dialog, None, "sanity: srv's private share is in");

    // Back on the left panel, still at `\\locked\data`'s root: `GoUp` must
    // resolve to `locked`, not `srv` (the server most recently acted on).
    net.state.active = Side::Left;
    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.dialog, None,
        "locked's own stored session credentials are reused without asking"
    );
    await_result(&mut net, 6);
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\locked"));
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "data");

    let calls = net.share_calls.lock().expect("share_calls").clone();
    assert_eq!(
        calls.last().map(|(server, _)| server.as_str()),
        Some("locked"),
        "GoUp's list_shares call must name the current share's own server"
    );
}

/// Gap beyond T94's own test list: a share root reached via a bookmark jump
/// (F24, `jump_to_bookmark` -> `open_typed_path`, exactly `cd \\srv\share`'s
/// own path) behaves identically to one reached by typing - `GoUp` there
/// also lists the server's shares with the cursor on the share just left.
/// This confirms F23.15 does not special-case how the panel got into the
/// share.
#[test]
fn go_up_after_reaching_a_share_root_via_a_bookmark_lists_the_servers_shares() {
    let mut net = net_rig(None, false);
    net.state.settings.bookmarks.paths = vec![r"\\srv\share".to_string()];

    net.state.dispatch(Command::BookmarkMenu);
    net.state.dispatch(Command::BookmarkJump);
    await_result(&mut net, 1);
    assert_eq!(
        net.state.left.path,
        share_root(&net),
        "sanity: the jump landed"
    );
    assert_eq!(
        net.state.left.floor,
        Some(share_root(&net)),
        "sanity: it is a share root"
    );

    net.state.dispatch(Command::GoUp);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(
        net.state.left.entries[net.state.left.cursor].name, "share",
        "same landing as if the share had been reached by typing"
    );
}

// ---- T173 (F23, Finding 61): a `[..]` row at a share root -----------------
//
// Reverses Q131: a share root now lists a `[..]` row first, like every other
// folder (F1.3's `is_root` exception stays only for a drive root). Enter,
// double-click and Ctrl+PageDown on that row fall back to the same
// `share_root_server`/`open_server` path `Command::GoUp`'s dispatch arm
// already uses for Backspace/Ctrl+PageUp (F23.15, T94), so the credentials
// dialog, error and landing coverage above already applies unchanged; these
// tests only need to prove the three new ways to activate that row reach the
// same place.

/// The share root's row list starts with `[..]`, both for an already-open
/// share read via `navigate` and for a fresh connect via `start_open`
/// (`cd_into_a_share_opens_it_via_open_typed_path_not_the_old_unsupported_error`
/// above covers the latter).
#[test]
fn share_root_lists_a_parent_row_first() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root, Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    assert_eq!(
        names_of(&net.state, Side::Left),
        ["..", "docs", "a.txt"],
        "T173/Finding 61: a share root now gets a `[..]` row, first"
    );
}

/// Enter on the share root's `[..]` row (`Command::Enter`, also reached by
/// Ctrl+PageDown, F11.6) lists the server's shares exactly like `GoUp`'s own
/// basic example (`go_up_at_a_share_root_lists_the_servers_shares` above):
/// the `Connecting to \\srv...` status while the panel keeps the share root,
/// then the share list with the cursor on the share just left, nothing
/// marked, and exactly one `list_shares` call with no credentials.
#[test]
fn enter_on_the_share_roots_parent_row_lists_the_servers_shares() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    net.state.left.cursor = row_named(&net.state, Side::Left, "..");

    net.state.dispatch(Command::Enter);
    assert_eq!(
        net.state.left.path, root,
        "the panel keeps its folder meanwhile"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(net.state.left.floor, Some(PathBuf::from(r"\\srv")));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "share");
    assert_eq!(net.state.left.summary().marked_files, 0);
    assert_eq!(net.state.left.summary().marked_dirs, 0, "nothing is marked");
    assert_eq!(
        net.share_calls.lock().expect("share_calls").as_slice(),
        [("srv".to_string(), None)]
    );
}

/// A double-click on the share root's `[..]` row (`double_click_row`, row 0)
/// gives the exact same result as the keyboard Enter test above.
#[test]
fn double_click_on_the_share_roots_parent_row_lists_the_servers_shares() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    assert_eq!(
        net.state.left.entries[0].name, "..",
        "sanity: `[..]` is row 0"
    );

    net.state.double_click_row(Side::Left, 0);
    assert_eq!(net.state.active, Side::Left, "a click also activates it");
    assert_eq!(
        net.state.left.path, root,
        "the panel keeps its folder meanwhile"
    );
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv...")
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\srv"));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    assert_eq!(net.state.left.entries[net.state.left.cursor].name, "share");
}

/// Enter on the `[..]` row of an already-mounted share with no session
/// credentials recorded asks for them exactly like `GoUp` does
/// (`go_up_at_an_already_mounted_share_without_session_credentials_asks_then_lands_on_it`
/// above): `Connect to server` opens with F23.14's text, and the accepted
/// password lands the share list with the cursor on the share just left
/// (Q134's retry-landing rule), not row 0.
#[test]
fn enter_on_the_share_roots_parent_row_asks_for_credentials_then_lands_on_it() {
    let mut net = net_rig(None, false);
    let music = mount_share_directly(
        &mut net,
        ShareName {
            server: "locked".to_string(),
            share: "Music".to_string(),
        },
    );
    let music_root = music.path().to_path_buf();
    net.state
        .navigate(Side::Left, music_root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    net.state.left.cursor = row_named(&net.state, Side::Left, "..");

    net.state.dispatch(Command::Enter);
    await_result(&mut net, 2);
    let Some(Dialog::Credentials { side, target, .. }) = &net.state.dialog else {
        panic!("expected Dialog::Credentials, got {:?}", net.state.dialog);
    };
    assert_eq!(*side, Side::Left);
    assert_eq!(target, &UncTarget::Server("locked".to_string()));

    if let Some(Dialog::Credentials { user, password, .. }) = &mut net.state.dialog {
        *user = "bob".to_string();
        *password = "pw".to_string();
    }
    net.state.confirm_dialog();
    await_result(&mut net, 3);
    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.left.path, PathBuf::from(r"\\locked"));
    assert_eq!(names_of(&net.state, Side::Left), ["data", "Music"]);
    assert_eq!(
        net.state.left.entries[net.state.left.cursor].name, "Music",
        "Q134: lands on the share just left, not row 0"
    );
}

/// `cd ..`/`cd .`/Ctrl+\ at a share root are unchanged by the new `[..]` row
/// (Q130, F11.6) - `go_root_and_cd_dotdot_at_a_share_root_start_no_list_and_stay_put`
/// above already covers this directly; this only confirms the row's presence
/// does not make `plan_up`/`plan_root` see a parent that floor-clamping must
/// still rule out.
#[test]
fn cd_dot_at_a_share_root_also_stays_put_with_the_new_parent_row_present() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);

    net.state.command_line = "cd .".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.left.floor, Some(root));
    assert!(
        net.share_calls.lock().expect("share_calls").is_empty(),
        "cd . never lists the shares at a share root"
    );
}

/// Tester-added, independent of the `cd ..`-via-command-line coverage above
/// (`go_root_and_cd_dotdot_at_a_share_root_start_no_list_and_stay_put`): the
/// *path field* (`begin_path_edit`/`confirm_path_edit`, F23.2), typing `..`
/// directly rather than going through `command_line`/`run_command_line` at
/// all, must still stay at the share root (Q130) now that the root has a
/// `[..]` row (T173/Finding 61) - the row's mere presence must not make the
/// path field's own `..` resolution (`cmdline::resolve_cd_target` + the
/// `floor`-clamp in `open_typed_path`) walk up to the share list.
#[test]
fn path_field_dotdot_at_a_share_root_also_stays_put() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    assert_eq!(
        net.state.left.entries[0].name, "..",
        "sanity: the share root's new [..] row is present"
    );

    net.state.begin_path_edit(Side::Left);
    net.state.path_edit.as_mut().expect("path edit open").text = "..".to_string();
    net.state.confirm_path_edit();

    assert_eq!(net.state.path_edit, None, "the field closes either way");
    assert_eq!(net.state.left.path, root, "the path field's .. stays put");
    assert_eq!(net.state.left.floor, Some(root));
    assert_eq!(net.state.dialog, None, "no error dialog");
    assert!(
        net.share_calls.lock().expect("share_calls").is_empty(),
        "the path field's .. must never list the shares at a share root"
    );
}

// ---- T69 (F23): copy, move, delete and view in shares --------------------
//
// The engines themselves (ops::copy, ops::mv, ops::delete) are not rebuilt
// here: a share is just a mount's local folder (`net_rig`'s fake maps
// `\\srv\share` to a real tempdir, per 5.9 "Test seam"), so plain `std::fs`
// already works on it. These tests confirm the plumbing around those
// engines - `transfer_prefill`'s UNC prefill, the Transfer dialog's UNC
// target mapping, F23.7's permanent delete, and F3/F4's real local path -
// genuinely reaches a share correctly, and that purely local flows are
// unaffected (Q94, 5.9 "Copy engine"/"Display"/"Delete").

/// Waits (with a deadline, never a fixed sleep) until `condition` is true,
/// calling `poll_net` on every attempt - the pattern
/// `a_job_finishing_refreshes_a_network_panel_in_the_background_and_keeps_marks`
/// above already uses for a job's F1.16/F2.7 silent network re-read landing.
fn wait_for_net_condition(
    net: &mut Net,
    timeout: Duration,
    mut condition: impl FnMut(&AppState) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        net.state.poll_net(Instant::now());
        if condition(&net.state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the network refresh never landed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// F23.13's copy example: with the right panel at the open share's root and
/// the left panel's `b.txt` as the single source, F5's prefill is the UNC
/// path `\\srv\share\b.txt` (5.9 "Display": `transfer_prefill` on the
/// *shown* path, via the cursor entry's `EntryKind`, not `is_file()`).
#[test]
fn copy_prefill_for_a_single_file_into_an_open_share_is_its_unc_path() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Right, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    let idx = row_named(&net.state, Side::Left, "b.txt");
    net.state.left.cursor = idx;

    net.state.dispatch(Command::Copy);

    match &net.state.dialog {
        Some(Dialog::Transfer { text, .. }) => assert_eq!(text, r"\\srv\share\b.txt"),
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

/// The same prefill rule for several sources (or a single directory): just
/// the share root, with its one trailing separator (not doubled).
#[test]
fn copy_prefill_for_several_sources_into_an_open_share_is_just_the_share_root() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Right, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    std::fs::write(net.local.path().join("c.txt"), b"c").expect("write c.txt");
    net.state.left = PanelState::open(net.local.path().to_path_buf()).expect("reopen left");
    let a = row_named(&net.state, Side::Left, "b.txt");
    let b = row_named(&net.state, Side::Left, "c.txt");
    net.state.left.toggle_mark_at(a);
    net.state.left.toggle_mark_at(b);

    net.state.dispatch(Command::Copy);

    match &net.state.dialog {
        Some(Dialog::Transfer { text, .. }) => assert_eq!(text, r"\\srv\share\"),
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

/// F23.13's copy example, run to completion: F5 on `b.txt` in the local
/// panel, targeting the open share (confirmed with the UNC prefill
/// unchanged). After the real job runs on the worker thread, the share's
/// tempdir holds `b.txt` with the same bytes and modification time, and the
/// share panel's own background re-read lists it (F1.16).
#[test]
fn copy_confirm_into_an_open_share_copies_the_real_file_and_the_share_panel_lists_it() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Right, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    let idx = row_named(&net.state, Side::Left, "b.txt");
    net.state.left.cursor = idx;
    let src_bytes = std::fs::read(net.local.path().join("b.txt")).expect("read b.txt");
    let src_mtime = std::fs::metadata(net.local.path().join("b.txt"))
        .expect("metadata")
        .modified()
        .expect("mtime");

    net.state.dispatch(Command::Copy);
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Transfer {
            kind: OpKind::Copy,
            sources: vec![net.local.path().join("b.txt")],
            text: r"\\srv\share\b.txt".to_string(),
            error: None,
            checking: None,
            source_remote: None,
        })
    );

    net.state.confirm_dialog();
    assert!(net.state.dialog.is_none());

    wait_for_job_to_finish(&mut net.state, Duration::from_secs(10));

    let dst = root.join("b.txt");
    assert!(dst.exists(), "the file must now exist in the share");
    assert_eq!(std::fs::read(&dst).expect("read dst"), src_bytes);
    assert_eq!(
        std::fs::metadata(&dst)
            .expect("dst metadata")
            .modified()
            .expect("mtime"),
        src_mtime
    );

    wait_for_net_condition(&mut net, Duration::from_secs(10), |state| {
        names_of(state, Side::Right).contains(&"b.txt".to_string())
    });
}

/// A move from the local panel into an open share: the real move job (which
/// may take the fast rename path or the copy+remove fallback, depending on
/// whether the two tempdirs happen to share a volume - either way the
/// result must be identical) leaves nothing behind in the source folder.
#[test]
fn move_from_local_into_an_open_share_leaves_nothing_in_the_source() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Right, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    let idx = row_named(&net.state, Side::Left, "b.txt");
    net.state.left.cursor = idx;
    let src_bytes = std::fs::read(net.local.path().join("b.txt")).expect("read b.txt");
    let src_path = net.local.path().join("b.txt");

    net.state.dispatch(Command::Move);
    match &net.state.dialog {
        Some(Dialog::Transfer {
            kind: OpKind::Move,
            text,
            ..
        }) => assert_eq!(text, r"\\srv\share\b.txt"),
        other => panic!("expected Dialog::Transfer{{Move}}, got {other:?}"),
    }

    net.state.confirm_dialog();
    assert!(net.state.dialog.is_none());

    wait_for_job_to_finish(&mut net.state, Duration::from_secs(10));

    let dst = root.join("b.txt");
    assert!(dst.exists(), "the file must now exist in the share");
    assert_eq!(std::fs::read(&dst).expect("read dst"), src_bytes);
    assert!(
        !src_path.exists(),
        "a move from L into the share must leave nothing in L"
    );
}

/// 5.9 "Display": UNC text in the Transfer target field naming a share that
/// is not open gives the F23.6 "is not open" message and leaves the dialog
/// open, the same "stay open" pattern as a `resolve_destination` failure.
#[test]
fn transfer_target_naming_a_share_that_is_not_open_keeps_the_dialog_open_with_its_own_error() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);
    match &mut state.dialog {
        Some(Dialog::Transfer { text, .. }) => *text = r"\\srv\share\".to_string(),
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer {
            error: Some(message),
            ..
        }) => {
            assert_eq!(
                message,
                r#"The share "\\srv\share" is not open. Open it in a panel first."#
            );
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// F23.13's delete example: F8/Delete in the share gives the F23.7
/// permanent-delete wording (never F5.1's recycle-bin wording) for a single
/// file, a single directory and several items alike, and Yes genuinely
/// removes the file for good without ever calling the trasher (there is no
/// Recycle Bin on a network folder, Q89).
#[test]
fn delete_in_an_open_share_uses_permanent_wording_for_every_shape_and_never_calls_the_trasher() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    let (calls, factory) = fake_trasher_factory();
    net.state.trasher_factory = factory;

    let docs_idx = row_named(&net.state, Side::Left, "docs");
    let file_idx = row_named(&net.state, Side::Left, "a.txt");

    // Several items.
    net.state.left.toggle_mark_at(docs_idx);
    net.state.left.toggle_mark_at(file_idx);
    net.state.dispatch(Command::Delete);
    match &net.state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(*permanent);
            assert_eq!(
                message,
                "Do you really want to permanently delete the 2 selected items? \
Files in a network folder cannot be moved to the recycle bin."
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
    net.state.cancel_dialog();
    net.state.left.toggle_mark_at(docs_idx);
    net.state.left.toggle_mark_at(file_idx);

    // A single directory.
    net.state.left.cursor = docs_idx;
    net.state.dispatch(Command::Delete);
    match &net.state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(*permanent);
            assert_eq!(
                message,
                "Do you really want to permanently delete the selected directory docs? \
Files in a network folder cannot be moved to the recycle bin."
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
    net.state.cancel_dialog();

    // F23.13's own example: F8 on `a.txt`, with its permanent-delete
    // wording, actually removed for good and the trasher never called.
    net.state.left.cursor = file_idx;
    net.state.dispatch(Command::Delete);
    match &net.state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(*permanent);
            assert_eq!(
                message,
                "Do you really want to permanently delete the selected file a.txt? \
Files in a network folder cannot be moved to the recycle bin."
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }

    net.state.confirm_dialog();
    assert!(net.state.dialog.is_none());

    wait_for_job_to_finish(&mut net.state, Duration::from_secs(10));

    assert!(!root.join("a.txt").exists(), "a.txt must be gone for good");
    assert!(
        calls.lock().unwrap_or_else(|p| p.into_inner()).is_empty(),
        "a permanent delete must never call the trasher"
    );
}

/// F23.7/Q89: a read-only file in a share is still removed for good (the
/// read-only attribute is cleared first, as Explorer does), not skipped
/// with a permission error.
#[test]
fn a_read_only_file_in_a_share_is_still_permanently_deleted() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    let file = root.join("readonly.txt");
    std::fs::write(&file, b"ro").expect("write readonly.txt");
    let mut perms = std::fs::metadata(&file).expect("metadata").permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&file, perms).expect("set readonly");

    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    let idx = row_named(&net.state, Side::Left, "readonly.txt");
    net.state.left.cursor = idx;
    net.state.dispatch(Command::Delete);
    net.state.confirm_dialog();
    assert!(net.state.dialog.is_none());

    wait_for_job_to_finish(&mut net.state, Duration::from_secs(10));

    assert!(
        !file.exists(),
        "a read-only file in a share must still be deleted for good"
    );
}

/// F23.13's F3 example, updated for F36.1 (T131): F3 on `a.txt` in the share
/// opens the built-in viewer on the file's real local path (the mount's
/// tempdir, standing in for the UNC root in this pass's test seam) - never a
/// UNC path and never the share's displayed path - and the launcher never
/// sees anything.
#[test]
fn f3_on_a_file_in_a_share_opens_the_built_in_viewer_on_the_real_mount_local_path() {
    let mut net = net_rig(None, false);
    mount_share(&mut net);
    let root = share_root(&net);
    net.state
        .navigate(Side::Left, root.clone(), Landing::Top)
        .expect("the share root read starts");
    await_result(&mut net, 1);

    let requests = Rc::new(RefCell::new(Vec::new()));
    net.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    let idx = row_named(&net.state, Side::Left, "a.txt");
    net.state.left.cursor = idx;
    net.state.dispatch(Command::View);

    assert!(
        requests.borrow().is_empty(),
        "the launcher must never be asked to run anything"
    );
    assert_eq!(net.state.viewers.len(), 1);
    assert_eq!(net.state.viewers[0].path, root.join("a.txt"));
}

// ---- T72 (F23.10): `disconnect_all` -----------------------------------------

/// F23.13's exit example: "Approving the close: the fake's `disconnect` is
/// called once for each share the fake reported as owned, and never for the
/// others." `net_rig(.., true)` makes the fake's own `srv_share` mount owned;
/// a second mount is added directly, unowned, for a share the fake never saw
/// (mirroring `mount_share`'s technique) so both sides of the rule are
/// exercised in one test.
#[test]
fn disconnect_all_disconnects_only_owned_mounts() {
    let mut net = net_rig(None, true);
    net.state
        .start_open(Side::Left, unc(r"\\srv\share"), None, Landing::Top);
    await_result(&mut net, 1);
    let mount = net
        .state
        .mounts
        .by_share(&srv_share())
        .expect("the connect succeeded");
    assert!(mount.owned, "net_rig(.., true) hands out owned mounts");

    let other_root = tempfile::tempdir().expect("tempdir");
    net.state.mounts.add(Mount {
        share: other_share(),
        local_root: other_root.path().to_path_buf(),
        owned: false,
    });

    net.state.disconnect_all(Duration::from_secs(2));

    assert_eq!(
        *net.disconnects.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["share".to_string()],
        "only the owned mount must be disconnected"
    );
    assert!(
        net.state.mounts.by_share(&srv_share()).is_none(),
        "the owned mount must be gone after disconnect_all"
    );
    assert!(
        net.state.mounts.by_share(&other_share()).is_some(),
        "an unowned mount must not be touched"
    );
}

/// T72: "A fake whose `disconnect` blocks still lets `disconnect_all` return
/// within the budget plus 200 ms." The swapped-in fake's `disconnect` sleeps
/// far longer than the budget; `disconnect_all` must still return promptly
/// (it only waits on a channel with `recv_timeout`, never on the thread
/// itself, 5.9 "Exit").
#[test]
fn disconnect_all_returns_within_the_budget_even_when_disconnect_blocks() {
    let mut net = net_rig(None, true);
    net.state
        .start_open(Side::Left, unc(r"\\srv\share"), None, Landing::Top);
    await_result(&mut net, 1);
    assert!(net.state.mounts.by_share(&srv_share()).is_some());

    net.state.net_backend = Arc::new(FakeNet {
        root: share_root(&net),
        locked_root: net.locked.path().to_path_buf(),
        owned: true,
        gate: None,
        calls: Arc::new(Mutex::new(Vec::new())),
        share_calls: Arc::new(Mutex::new(Vec::new())),
        disconnects: Arc::new(Mutex::new(Vec::new())),
        disconnect_delay: Some(Duration::from_secs(2)),
    });

    let budget = Duration::from_millis(200);
    let start = Instant::now();
    net.state.disconnect_all(budget);
    let elapsed = start.elapsed();

    assert!(
        elapsed < budget + Duration::from_millis(200),
        "disconnect_all must return within the budget plus 200ms even when \
         disconnect blocks, took {elapsed:?}"
    );
}

/// F23.10/Q87: `disconnect_all` clears `session_credentials`, so a share that
/// needed credentials before asks again (an empty, un-prefilled dialog)
/// after the app's own mounts are gone - rather than reconnecting silently
/// with the credentials from before. Reuses the `bob`/`pw` dance from
/// `credentials_dialog_retries_then_succeeds_and_is_reused_for_another_share_on_the_same_server`.
#[test]
fn disconnect_all_clears_session_credentials() {
    let mut net = net_rig(None, true);

    net.state.command_line = r"cd \\srv\private".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    match &mut net.state.dialog {
        Some(Dialog::Credentials { user, password, .. }) => {
            *user = "bob".to_string();
            *password = "pw".to_string();
        }
        other => panic!("expected Dialog::Credentials, got {other:?}"),
    }
    net.state.confirm_dialog();
    await_result(&mut net, 2);
    assert_eq!(net.state.dialog, None, "the share should have opened");

    net.state.disconnect_all(Duration::from_secs(2));

    net.state.command_line = r"cd \\srv\private".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 3);
    match &net.state.dialog {
        Some(Dialog::Credentials {
            user,
            password,
            error,
            ..
        }) => {
            assert_eq!(
                user.as_str(),
                "",
                "session credentials must be gone after disconnect_all"
            );
            assert_eq!(password.as_str(), "");
            assert!(error.is_none(), "nothing was tried yet on this attempt");
        }
        other => panic!("expected Dialog::Credentials again, got {other:?}"),
    }
}

/// Finding 1 of T72's review round (5.9 "Exit"/F23.10, F17.4): the "nothing
/// to ask, close at once" fast path - `confirm_exit` off, nothing running -
/// must call `disconnect_all` too, exactly like the F17/F17.3 dialog's own
/// Yes button does. This drives the real close-handling call site in
/// `ui/mod.rs` via `CommanderApp::frame` with a genuine root-viewport close
/// request, rather than calling `AppState::disconnect_all` directly (which
/// `disconnect_all_disconnects_only_owned_mounts` above already covers) -
/// the bug this guards against was in the *wiring* (`exit_approved_before`
/// read too late to tell the F17.4 branch apart from "already approved"),
/// not in `disconnect_all` itself.
#[test]
fn f17_4_close_path_disconnects_owned_mounts_through_the_real_ui_wiring() {
    let mut net = net_rig(None, true);
    net.state
        .start_open(Side::Left, unc(r"\\srv\share"), None, Landing::Top);
    await_result(&mut net, 1);
    assert!(
        net.state.mounts.by_share(&srv_share()).is_some(),
        "sanity: the owned mount is connected"
    );
    net.state.settings.general.confirm_exit = false;
    let disconnects = net.disconnects.clone();

    let ctx = egui::Context::default();
    let mut app = CommanderApp::new(net.state);
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .expect("the default RawInput always has a root viewport entry")
        .events
        .push(egui::ViewportEvent::Close);

    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();

    assert!(
        app.state.exit_approved,
        "sanity: F17.4 (nothing running, confirm_exit off) must approve the \
         exit at once"
    );
    assert_eq!(
        *disconnects.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["share".to_string()],
        "the F17.4 close path must disconnect the owned mount through \
         ui/mod.rs's real close-handling wiring, not just a direct \
         AppState::disconnect_all call"
    );
}

/// MINOR (T115 review round): `CommanderApp::handle_close_while_minimized`
/// (`App::logic`) and `CommanderApp::frame`'s own close handling (`App::ui`)
/// are not mutually exclusive - eframe calls `App::logic` immediately before
/// `App::ui` within the very same pass (`EpiIntegration::update`), and does
/// so even while the root viewport is not visible if a child viewport (the
/// Settings or Queue window) keeps the pass alive. This reproduces exactly
/// that: both close-handling call sites run, in order, against one
/// `RawInput` reporting the root as minimized with a close request, for the
/// F17.4 fast path (`confirm_exit` off, nothing running). Each call site
/// snapshots `exit_approved` as `approved_at_frame_start` right before
/// calling `on_close_requested`, so whichever call runs second can tell the
/// first one already approved the exit this pass; `disconnect_all` is also
/// idempotent on its own (it no-ops once there's nothing left to disconnect).
/// Together those are what keep the fake's `disconnect` to exactly once per
/// owned mount, not twice - `on_close_requested`'s own guards play no part
/// in that (see `AppState::on_close_requested`'s doc comment).
#[test]
fn handle_close_while_minimized_and_frame_in_the_same_pass_disconnect_only_once() {
    let mut net = net_rig(None, true);
    net.state
        .start_open(Side::Left, unc(r"\\srv\share"), None, Landing::Top);
    await_result(&mut net, 1);
    assert!(
        net.state.mounts.by_share(&srv_share()).is_some(),
        "sanity: the owned mount is connected"
    );
    net.state.settings.general.confirm_exit = false;
    let disconnects = net.disconnects.clone();

    let ctx = egui::Context::default();
    let mut app = CommanderApp::new(net.state);
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    input.viewports.insert(
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            events: vec![egui::ViewportEvent::Close],
            minimized: Some(true),
            ..Default::default()
        },
    );

    let mut out = ctx.run_ui(input, |ui| {
        // Mirrors `EpiIntegration::update`'s own call order exactly:
        // `App::logic` immediately followed by `App::ui`, in one pass.
        app.handle_close_while_minimized(ui.ctx());
        app.frame(ui);
    });
    out.textures_delta.clear();

    assert!(
        app.state.exit_approved,
        "sanity: F17.4 (nothing running, confirm_exit off) must approve the \
         exit at once"
    );
    assert_eq!(
        *disconnects.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["share".to_string()],
        "the approved_at_frame_start snapshot plus disconnect_all's own \
         idempotency must keep this to one disconnect per owned mount, not \
         one per call site"
    );
    let root_commands = out
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|vp| vp.commands.clone())
        .unwrap_or_default();
    assert!(
        !root_commands.contains(&egui::ViewportCommand::Close),
        "neither call site sends an explicit Close for a close request \
         that is just being let through - eframe's own default handling \
         closes the window once this pass ends, got {root_commands:?}"
    );
}

/// MAJOR (T115 second review round, Finding 24): `on_close_requested`'s
/// own doc comment and `handle_close_while_minimized`'s both name the
/// "a `Dialog::ConfirmExit` is already open" guard as what keeps a
/// same-pass double call (`handle_close_while_minimized` immediately
/// followed by `frame`'s own close handling, exactly as T115 makes
/// possible) from being a second, redundant dialog swap - not, as an
/// earlier version of this doc comment wrongly claimed, a second
/// `disconnect_all` (`on_close_requested` never calls that at all). This
/// test exercises exactly that: with `confirm_exit` at its default
/// (`true`) and nothing running, F17.3's dialog is already open *and* has
/// "Don't ask again" (F17.6) ticked - as if the user ticked it on an
/// earlier frame - before a close request arrives that both call sites see
/// in the very same pass. Without the guard, *either* call (not only the
/// second) would `replace_dialog` a brand-new, default `ConfirmExit`
/// instance over the one already open, silently discarding the tick and
/// breaking F17.8's "a close request while the confirmation is already
/// open changes nothing". The test this replaced only ever compared two
/// identical, still-default `ConfirmExit` instances, so it passed whether
/// or not the guard existed - mutation-tested by deleting the guard and
/// confirming the whole suite, including that test, stayed green.
#[test]
fn handle_close_while_minimized_and_frame_in_the_same_pass_leave_an_already_ticked_confirm_exit_untouched(
) {
    let left = PanelState::open(std::env::temp_dir()).expect("open left");
    let right = PanelState::open(std::env::temp_dir()).expect("open right");
    let mut state = AppState::new(left, right);
    assert!(
        state.settings.general.confirm_exit,
        "sanity: confirm_exit defaults to true (F17.6)"
    );

    // Open F17.3's dialog exactly as an earlier, ordinary close request
    // already would, then simulate the user ticking "Don't ask again" on
    // it - the state this guard must protect.
    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    match &mut state.dialog {
        Some(Dialog::ConfirmExit { dont_ask, .. }) => *dont_ask = true,
        other => panic!("expected F17.3's dialog to already be open, got {other:?}"),
    }

    let ctx = egui::Context::default();
    let mut app = CommanderApp::new(state);
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    input.viewports.insert(
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            events: vec![egui::ViewportEvent::Close],
            minimized: Some(true),
            ..Default::default()
        },
    );

    let mut out = ctx.run_ui(input, |ui| {
        // Mirrors `EpiIntegration::update`'s own call order exactly:
        // `App::logic` immediately followed by `App::ui`, in one pass -
        // both see the very same close request.
        app.handle_close_while_minimized(ui.ctx());
        app.frame(ui);
    });
    out.textures_delta.clear();

    assert!(
        matches!(
            app.state.dialog,
            Some(Dialog::ConfirmExit {
                in_progress: false,
                dont_ask: true
            })
        ),
        "neither call site may touch an already-open ConfirmExit dialog - \
         the ticked checkbox must survive both calls in this pass, got {:?}",
        app.state.dialog
    );
    assert!(
        !app.state.exit_approved,
        "the exit must still wait for a real answer"
    );
    let root_commands = out
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|vp| vp.commands.clone())
        .unwrap_or_default();
    assert!(
        root_commands.contains(&egui::ViewportCommand::CancelClose),
        "both call sites must cancel this close while F17.3 is still \
         waiting for an answer, got {root_commands:?}"
    );
    assert!(
        !root_commands.contains(&egui::ViewportCommand::Close),
        "no close should be let through while F17.3 still needs answering, \
         got {root_commands:?}"
    );
}

/// MAJOR (T112 review round, both the code reviewer and the ux-reviewer
/// independently): the Finding 9/T112 fix's `has_live_text_field` check
/// originally only matched `Dialog::MkDir`/`Dialog::Transfer`, missing
/// `Dialog::Credentials` - which also has two live text fields (`user`/
/// `password`) `AppState::confirm_dialog` reads directly. Typing a password
/// character-by-character and landing the last character and Enter in the
/// same input batch - exactly what a password manager's auto-type-then-
/// submit does - used to drop that last character, submitting the retry
/// with a truncated, wrong password and surfacing a false "the user name or
/// password was not accepted" error for what was actually a correct one.
/// Reproduced end to end through a real `CommanderApp::frame` call, the same
/// way `tests/transfer_dialog_enter_race.rs` does for `Dialog::Transfer`.
#[test]
fn credentials_dialog_defers_enter_in_the_same_batch_as_the_final_password_character() {
    let mut net = net_rig(None, false);

    // A first, wrong attempt (bob/bad) so the dialog reopens with the user
    // name kept, an empty password and the F23.5 error line - focus then
    // starts in Password (F23.5: "otherwise in Password"), so there is
    // nothing left to set up before typing the real password.
    net.state.command_line = r"cd \\srv\private".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    match &mut net.state.dialog {
        Some(Dialog::Credentials { user, password, .. }) => {
            *user = "bob".to_string();
            *password = "bad".to_string();
        }
        other => panic!("expected Dialog::Credentials, got {other:?}"),
    }
    net.state.confirm_dialog();
    await_result(&mut net, 2);
    match &net.state.dialog {
        Some(Dialog::Credentials {
            user,
            password,
            error,
            ..
        }) => {
            assert_eq!(user, "bob");
            assert_eq!(password, "");
            assert!(
                error.is_some(),
                "sanity: the wrong password should have set the F23.5 error"
            );
        }
        other => panic!("expected Dialog::Credentials again, got {other:?}"),
    }

    let ctx = egui::Context::default();
    let mut app = CommanderApp::new(net.state);
    let windowed_input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };

    // Frame 1: settle egui's first-ever-open sizing pass (see `ui/
    // dialogs.rs::text_input_modal`'s own doc comment) so the Password field
    // (focused by default here since `user` is non-empty, F23.5) is actually
    // focused and visible from frame 2 onward.
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();

    // Frame 2: type the password's first character.
    let mut raw_input = windowed_input();
    raw_input.events = vec![egui::Event::Text("p".to_string())];
    let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
    out.textures_delta.clear();
    match &app.state.dialog {
        Some(Dialog::Credentials { password, .. }) => {
            assert_eq!(
                password, "p",
                "sanity: frame 2 alone should have applied its own \
                 Event::Text character"
            );
        }
        other => panic!("expected Dialog::Credentials, got {other:?}"),
    }

    // Frame 3: the final character and Enter arrive together, in the same
    // RawInput - what a password manager's auto-type-then-submit (or a very
    // fast typist hitting Enter right after the last keystroke) looks like
    // from egui's perspective. With the fix, this Enter is deferred
    // (`AppState::pending_dialog_enter`) rather than resolved against the
    // pre-character `password`.
    let mut raw_input = windowed_input();
    raw_input.events = vec![
        egui::Event::Text("w".to_string()),
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
    out.textures_delta.clear();
    match &app.state.dialog {
        Some(Dialog::Credentials { password, .. }) => {
            assert_eq!(
                password, "pw",
                "the combined Text+Enter frame must still let this frame's \
                 TextEdit apply the final character before the deferred \
                 Enter resolves"
            );
        }
        other => panic!(
            "the combined Text+Enter frame must defer Enter rather than \
             resolve it against the stale, pre-character password - \
             expected the dialog still open as Dialog::Credentials, got \
             {other:?}"
        ),
    }

    // Frame 4: idle (no new input). The deferred Enter resolves here,
    // against the now-complete password, closing the dialog and submitting
    // the retry - `confirm_dialog`'s `Dialog::Credentials` arm closes the
    // dialog unconditionally once OK is enabled, before the retry's own
    // result is known.
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();
    assert!(
        app.state.dialog.is_none(),
        "the deferred Enter should have confirmed and closed the dialog"
    );

    // Wait for the retried connect's result (the 3rd overall: the initial
    // attempt, the bob/bad retry, and now this one) and apply it - checked
    // on the fake backend's own recorded call, not just "the dialog stayed
    // closed", so a truncated "p" that happened to also get refused
    // wouldn't be mistaken for success. `net.state` has already been moved
    // into `app` above, so this reaches `app.state.results_applied()`/
    // `poll_net` directly rather than through `wait_for_results(&mut net,
    // ..)`, which would need `net` itself, not just `app`.
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.state.results_applied() < 3 {
        assert!(
            Instant::now() < deadline,
            "the worker did not send the retry's result"
        );
        app.state.poll_net(Instant::now());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        app.state.dialog.is_none(),
        "the retried connect with the full, correctly-spelled password \
         should have succeeded, not reopened Dialog::Credentials with \
         another error"
    );
    assert_eq!(
        net.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last()
            .expect("a connect call was recorded")
            .clone(),
        (
            "private".to_string(),
            Some(Credentials {
                user: "bob".to_string(),
                password: "pw".to_string()
            })
        ),
        "the retried connect should have used the full password \"pw\", not \
         a truncated \"p\" (the dropped-last-character bug this test \
         guards against)"
    );
}

/// Regression check (no change to F5 for local folders, Q89): a local
/// delete still goes through `trasher_factory`'s fake, never
/// `PermanentDelete`, and keeps F5.1's recycle-bin wording.
#[test]
fn local_delete_still_uses_the_trasher_with_the_f5_1_text() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let (calls, factory) = fake_trasher_factory();
    state.trasher_factory = factory;
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;

    state.dispatch(Command::Delete);
    match &state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(!permanent, "a local folder's delete must not be permanent");
            assert_eq!(
                message,
                "Do you really want to move the selected file a.txt to the recycle bin?"
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }

    state.confirm_dialog();
    assert!(state.dialog.is_none());

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        !left_dir.path().join("a.txt").exists(),
        "the file must be gone"
    );
    assert_eq!(
        *calls.lock().unwrap_or_else(|p| p.into_inner()),
        vec![left_dir.path().join("a.txt")],
        "a local delete must still go through the trasher"
    );
}

// ---- T71 (F23): the editable path header --------------------------------

/// `begin_path_edit` makes `side`'s panel active (the same "a mouse action
/// on a panel activates it" rule every other click already follows) and
/// pre-fills the field with that panel's display path (F23.6).
#[test]
fn begin_path_edit_makes_the_panel_active_and_prefills_the_display_path() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left, "sanity: left starts active");

    state.begin_path_edit(Side::Right);

    assert_eq!(state.active, Side::Right);
    assert_eq!(
        state.path_edit,
        Some(PathEdit {
            side: Side::Right,
            text: right_dir.path().display().to_string(),
            focus_pending: true,
            enter_pending: false,
        })
    );
}

/// `begin_path_edit` is ignored while a dialog is open - a dialog already
/// blocks every other input the same way.
#[test]
fn begin_path_edit_is_ignored_while_a_dialog_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    state.begin_path_edit(Side::Right);

    assert_eq!(state.active, Side::Left, "the active panel must not change");
    assert_eq!(state.path_edit, None);
}

/// Post-T71 review finding 1: `begin_path_edit` closes an open quick search
/// first - F23.2's "Opening it closes an open quick search, the drive menu
/// ..., and ends a Shift sweep", the same side effect `click_row`/
/// `select_drive` (F8.11) already have for their own mouse actions.
#[test]
fn begin_path_edit_closes_an_open_quick_search() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.active = Side::Left;
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some(), "sanity: the search should be open");

    state.begin_path_edit(Side::Left);

    assert!(state.search.is_none(), "the open search is closed first");
}

/// Post-T71 review finding 1: `begin_path_edit` closes an open drive menu
/// first (F23.2).
#[test]
fn begin_path_edit_closes_an_open_drive_menu() {
    let (_left_dir, _right_dir, mut state, _missing) = drive_menu_state();
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(
        state.drive_menu.is_some(),
        "sanity: the menu should be open"
    );

    state.begin_path_edit(Side::Right);

    assert!(
        state.drive_menu.is_none(),
        "the open drive menu is closed first"
    );
}

/// Post-T71 review finding 1: `begin_path_edit` ends a Shift sweep (F23.2),
/// the same "SelectDown after the sweep ended recomputes s" check
/// `drive_menu_ends_a_shift_sweep` already uses for the drive menu's own
/// equivalent rule.
#[test]
fn begin_path_edit_ends_a_shift_sweep() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.active = Side::Left;
    // A sweep with s = false: the start row (1) was marked, so SelectDown
    // unmarks it and moves on to row 2.
    state.left.cursor = 1;
    state.left.toggle_mark_at(1);
    state.dispatch(Command::SelectDown);
    assert!(!state.left.is_marked(1));

    state.begin_path_edit(Side::Left);
    state.dispatch(Command::SelectDown);

    assert!(
        state.left.is_marked(2),
        "begin_path_edit ended the sweep, so this SelectDown recomputes s \
         (row 2 is unmarked, so s = true) instead of reusing s = false"
    );
}

/// `confirm_path_edit` with a relative subfolder works exactly like
/// `cd <subfolder>` (F12.9's `cd src` example, reused by `f12_state`).
#[test]
fn confirm_path_edit_with_a_relative_subfolder_navigates_like_cd() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    state.path_edit = Some(PathEdit {
        side: Side::Left,
        text: "src".to_string(),
        focus_pending: false,
        enter_pending: false,
    });

    state.confirm_path_edit();

    assert_eq!(state.left.path, proj.join("src"));
    assert_eq!(state.left.cursor, 0, "F12.7: row 0 otherwise");
    assert_eq!(state.path_edit, None, "the field closes either way");
    assert!(state.dialog.is_none());
}

/// `confirm_path_edit` with `..` works exactly like `cd ..` (F12.9's
/// example): the cursor lands on the directory just left.
#[test]
fn confirm_path_edit_with_dotdot_navigates_like_cd() {
    let (root, _right_dir, mut state) = f12_state();
    state.path_edit = Some(PathEdit {
        side: Side::Left,
        text: "..".to_string(),
        focus_pending: false,
        enter_pending: false,
    });

    state.confirm_path_edit();

    assert_eq!(state.left.path, root.path());
    let cursor_name = &state.left.entries[state.left.cursor].name;
    assert_eq!(cursor_name, "proj");
    assert_eq!(state.path_edit, None);
}

/// `confirm_path_edit` with an absolute local path navigates straight there,
/// exactly like `cd <absolute path>`.
#[test]
fn confirm_path_edit_with_an_absolute_local_path_navigates_like_cd() {
    let (root, _right_dir, mut state) = f12_state();
    let target = root.path().join("proj").join("src");
    state.path_edit = Some(PathEdit {
        side: Side::Left,
        text: target.display().to_string(),
        focus_pending: false,
        enter_pending: false,
    });

    state.confirm_path_edit();

    assert_eq!(state.left.path, target);
    assert_eq!(state.path_edit, None);
}

/// `confirm_path_edit` with a UNC path naming a share that isn't open yet
/// (`\\srv\share`, the fake backend's `FakeNet`) starts the same background
/// `Open` job `cd \\srv\share` would (F23.1/F23.3): the field closes at
/// once (the connect is async), and the panel lands at the share's root once
/// the result arrives.
#[test]
fn confirm_path_edit_with_an_unmounted_unc_share_opens_it_like_cd() {
    let mut net = net_rig(None, false);
    let root = share_root(&net);
    net.state.path_edit = Some(PathEdit {
        side: Side::Left,
        text: r"\\srv\share".to_string(),
        focus_pending: false,
        enter_pending: false,
    });

    net.state.confirm_path_edit();

    assert_eq!(
        net.state.path_edit, None,
        "the field closes at once, while the connect is still pending"
    );
    await_result(&mut net, 1);
    assert_eq!(net.state.left.path, root);
    assert_eq!(net.state.dialog, None);
}

/// F12.8's "nothing exists at the resolved path" case, through
/// `confirm_path_edit` instead of `run_command_line`: the field closes
/// either way, no navigation happens, and the F12.8 `Error` dialog opens
/// with the resolved path.
#[test]
fn confirm_path_edit_with_a_missing_target_closes_the_edit_and_shows_the_error() {
    let (root, _right_dir, mut state) = f12_state();
    let proj = root.path().join("proj");
    let path_before = state.left.path.clone();
    state.path_edit = Some(PathEdit {
        side: Side::Left,
        text: "nosuch".to_string(),
        focus_pending: false,
        enter_pending: false,
    });

    state.confirm_path_edit();

    assert_eq!(state.path_edit, None, "the field closes either way");
    assert_eq!(state.left.path, path_before, "no navigation on an error");
    let expected = format!(
        "The directory \"{}\" does not exist.",
        proj.join("nosuch").display()
    );
    assert_eq!(state.dialog, Some(Dialog::Error { message: expected }));
}

/// F23.2's "Empty text only closes it": text that trims to nothing just
/// closes the field, with no navigation and no error.
#[test]
fn confirm_path_edit_with_empty_text_only_closes_it() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let path_before = state.left.path.clone();
    state.path_edit = Some(PathEdit {
        side: Side::Left,
        text: "   ".to_string(),
        focus_pending: false,
        enter_pending: false,
    });

    state.confirm_path_edit();

    assert_eq!(state.path_edit, None);
    assert_eq!(state.left.path, path_before);
    assert!(state.dialog.is_none());
}

// ---- T97 (F28): `Command::SortBy` dispatch ----

/// F28.2's exact example sequence, driven through `Command::SortBy` on the
/// active (left) panel, while the inactive (right) panel stays at its own,
/// unaffected Name ascending throughout. After `SwitchPanel`, `SortBy(Date)`
/// changes only the (now-active) right panel, leaving the left panel's
/// order untouched.
#[test]
fn sort_by_follows_f28_2_example_sequence_on_the_active_panel_only() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let right_order_before = state.right.sort_order();
    assert_eq!(state.left.sort_order(), SortOrder::default());

    state.dispatch(Command::SortBy(SortColumn::Name));
    assert_eq!(
        state.left.sort_order(),
        SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Descending
        }
    );
    assert_eq!(state.right.sort_order(), right_order_before);

    state.dispatch(Command::SortBy(SortColumn::Name));
    assert_eq!(state.left.sort_order(), SortOrder::default());
    assert_eq!(state.right.sort_order(), right_order_before);

    state.dispatch(Command::SortBy(SortColumn::Date));
    assert_eq!(
        state.left.sort_order(),
        SortOrder {
            column: SortColumn::Date,
            direction: SortDirection::Ascending
        }
    );
    assert_eq!(state.right.sort_order(), right_order_before);

    state.dispatch(Command::SortBy(SortColumn::Date));
    assert_eq!(
        state.left.sort_order(),
        SortOrder {
            column: SortColumn::Date,
            direction: SortDirection::Descending
        }
    );
    assert_eq!(state.right.sort_order(), right_order_before);

    state.dispatch(Command::SortBy(SortColumn::Size));
    assert_eq!(
        state.left.sort_order(),
        SortOrder {
            column: SortColumn::Size,
            direction: SortDirection::Ascending
        }
    );
    assert_eq!(state.right.sort_order(), right_order_before);

    // The last Date direction (descending) is not remembered: switching back
    // to Date starts ascending again.
    state.dispatch(Command::SortBy(SortColumn::Date));
    assert_eq!(
        state.left.sort_order(),
        SortOrder {
            column: SortColumn::Date,
            direction: SortDirection::Ascending
        }
    );
    assert_eq!(
        state.right.sort_order(),
        right_order_before,
        "the right panel must stay untouched through the entire sequence"
    );

    // After SwitchPanel, SortBy changes only the now-active right panel.
    let left_order_before = state.left.sort_order();
    state.dispatch(Command::SwitchPanel);
    state.dispatch(Command::SortBy(SortColumn::Date));
    assert_eq!(
        state.right.sort_order(),
        SortOrder {
            column: SortColumn::Date,
            direction: SortDirection::Ascending
        }
    );
    assert_eq!(
        state.left.sort_order(),
        left_order_before,
        "the left panel must not change once it is inactive"
    );
}

/// 5.16 "Dispatch": `SortBy` is a command like any other, so it closes an
/// open quick search first (F8.11), mirroring
/// `bookmark_menu_closes_an_open_quick_search`.
#[test]
fn sort_by_closes_an_open_quick_search() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::QuickSearchType('a'));
    assert!(state.search.is_some(), "sanity: the search should be open");

    state.dispatch(Command::SortBy(SortColumn::Name));

    assert!(state.search.is_none(), "the open search is closed first");
}

/// 5.16 "Dispatch": `SortBy` ends an active Shift sweep, mirroring
/// `a_non_select_command_ends_the_sweep_mid_sequence`.
#[test]
fn sort_by_ends_a_shift_sweep() {
    let (_left, _right, mut state) = f7_example_state();
    // A sweep with s = false: the start row (1, `a`) was marked, so
    // SelectDown unmarks it and moves on to row 2 (`b`).
    state.left.cursor = 1;
    state.left.toggle_mark_at(1);
    state.dispatch(Command::SelectDown);
    assert!(!state.left.is_marked(1));

    state.dispatch(Command::SortBy(SortColumn::Name));

    // Name descending reorders the rows to `..`, `d`, `c`, `b`, `a`; the
    // cursor follows `b` to its new row.
    state.dispatch(Command::SelectDown);

    assert!(
        state.left.is_marked(3),
        "SortBy ended the sweep, so this SelectDown recomputes s (row 3 is \
         `b`, unmarked, so s = true) instead of reusing s = false"
    );
}

/// 5.16 "Dispatch": `SortBy` does nothing at all while a modal dialog
/// (`Dialog::MkDir`, used as the representative case, like
/// `dispatch_is_ignored_while_a_dialog_is_open` does for other commands) is
/// open - no panel order changes, and the dialog stays open.
#[test]
fn sort_by_does_nothing_while_a_dialog_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });
    let left_order_before = state.left.sort_order();
    let right_order_before = state.right.sort_order();

    state.dispatch(Command::SortBy(SortColumn::Date));

    assert_eq!(state.left.sort_order(), left_order_before);
    assert_eq!(state.right.sort_order(), right_order_before);
    assert!(
        matches!(state.dialog, Some(Dialog::MkDir { .. })),
        "the dialog must stay open"
    );
}

/// 5.16 "Dispatch": `SortBy` is a pure, in-memory panel reorder - neither
/// panel's `path`, nor `command_line`, nor `settings` change.
#[test]
fn sort_by_changes_only_the_panel_order_nothing_else() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.command_line = "some text".to_string();
    let left_path_before = state.left.path.clone();
    let right_path_before = state.right.path.clone();
    let command_line_before = state.command_line.clone();
    let settings_before = state.settings.clone();

    state.dispatch(Command::SortBy(SortColumn::Size));
    state.dispatch(Command::SortBy(SortColumn::Date));

    assert_eq!(state.left.path, left_path_before);
    assert_eq!(state.right.path, right_path_before);
    assert_eq!(state.command_line, command_line_before);
    assert_eq!(state.settings, settings_before);
}

/// F28.5's F7 example: directories `a` and `c` at Name descending; creating
/// `b` via F7/MkDir (confirmed) lands it at its sorted row, not appended at
/// the end - rows `[..]`, `c`, `b`, `a`, cursor on `b` at row 2.
#[test]
fn sort_by_then_mkdir_lands_the_new_directory_at_its_sorted_row() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("a")).expect("mkdir a");
    std::fs::create_dir(left_dir.path().join("c")).expect("mkdir c");
    state.left.refresh().expect("refresh");

    state.dispatch(Command::SortBy(SortColumn::Name)); // Name ascending -> descending
    assert_eq!(
        state
            .left
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec!["..", "c", "a", "c.txt", "b.txt", "a.txt"],
        "sanity: Name descending puts directories before files"
    );

    state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut state.dialog {
        *text = "b".to_string();
    }
    state.confirm_dialog();

    assert!(state.dialog.is_none());
    assert!(left_dir.path().join("b").is_dir());
    assert_eq!(
        state
            .left
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::Dir)
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec!["c", "b", "a"]
    );
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b")
        .expect("b listed after refresh");
    assert_eq!(idx, 2, "b lands at its sorted row, not appended at the end");
    assert_eq!(state.left.cursor, idx, "cursor lands on the new directory");
}

/// 5.16 "Dispatch": `SortBy` is *not* added to `is_blocked_in_share_list`
/// (unlike `ToggleMark`, `MkDir`, `Copy`, etc., covered by
/// `commands_that_do_nothing_in_a_share_list`), so it still reorders the
/// rows while the active panel shows a real share list (F23.14) - F28.2's
/// own "it works in a share list too" rule, at the dispatch level (the key
/// mapping itself is T98).
#[test]
fn sort_by_reorders_a_share_list_instead_of_being_blocked() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"],
        "sanity: Name ascending, per cd_to_a_bare_server_lists_its_shares"
    );
    let floor_before = net.state.left.floor.clone();
    let path_before = net.state.left.path.clone();

    net.state.dispatch(Command::SortBy(SortColumn::Name));

    assert_eq!(
        net.state.left.sort_order(),
        SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Descending
        },
        "SortBy must actually run, not be swallowed by the share-list guard"
    );
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["share", "private", "Music"]
    );
    assert_eq!(net.state.left.floor, floor_before, "floor is untouched");
    assert_eq!(net.state.left.path, path_before, "path is untouched");
    assert_eq!(net.state.dialog, None);

    // Every column gives name order in a share list, since share rows have
    // no extension, date or size (F28.2's last bullet): switching to the
    // (different) Ext column gives Ext ascending, every row ties on the
    // (empty) ext key, and the tie-break is name ascending - the same
    // result as plain Name ascending.
    net.state.dispatch(Command::SortBy(SortColumn::Ext));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
}

/// 5.16 "Dispatch": `SortBy` never touches pending network state - a pure,
/// synchronous, in-memory reorder of whatever the panel already shows
/// (`set_sort_order`/`apply_listing`'s "one sort point per panel", 5.16).
/// Sorting the active panel *while* its background read is still blocked on
/// `connect` ("Connecting to ..." is shown) takes effect immediately, and
/// once the read's result finally arrives, `apply_listing` picks up that
/// (by-then-current) order - not the one in effect when the read started,
/// and not the default - so nothing about the race is lost or overwritten.
#[test]
fn sort_by_while_a_read_is_pending_is_picked_up_by_its_eventual_apply_listing() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let mut net = net_rig(Some(gate_rx), false);
    // `docs` already has a `2026` subdirectory (`net_rig`); add two files so
    // Name ascending and descending actually differ once the read lands.
    std::fs::write(net.share.path().join("docs").join("a.txt"), b"a").expect("write a.txt");
    std::fs::write(net.share.path().join("docs").join("b.txt"), b"b").expect("write b.txt");

    net.state
        .start_open(Side::Left, unc(r"\\srv\share\docs"), None, Landing::Top);
    assert!(
        net.state.pending_status(Side::Left).is_some(),
        "sanity: the connect is gated, so the read is still pending"
    );
    assert_eq!(net.state.left.sort_order(), SortOrder::default());

    // Sort the (still-local) panel while the read is blocked.
    net.state.dispatch(Command::SortBy(SortColumn::Name));
    assert_eq!(
        net.state.left.sort_order(),
        SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Descending
        },
        "SortBy takes effect immediately, even with a read pending"
    );
    assert!(
        net.state.pending_status(Side::Left).is_some(),
        "SortBy must not disturb the pending read"
    );

    drop(gate_tx);
    await_result(&mut net, 1);

    assert_eq!(net.state.left.path, share_root(&net).join("docs"));
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["..", "2026", "b.txt", "a.txt"],
        "the listing that arrived after SortBy is sorted by the order set \
         while it was pending, not the default order in effect when the \
         read started"
    );
    assert_eq!(
        net.state.left.sort_order(),
        SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Descending
        }
    );
}

// ---- T110 (F33): AppState::save_window_settings / confirm_settings -------

/// An example `WindowSettings`, matching F33.9's first headless example.
fn window_settings_example() -> settings::WindowSettings {
    settings::WindowSettings {
        x: Some(1000),
        y: Some(100),
        width: Some(1264),
        height: Some(800),
        dpi: Some(96),
        maximized: false,
    }
}

/// F33.2: a changed `[window]` value writes the whole settings file, with
/// the new value readable back.
#[test]
fn save_window_settings_with_a_changed_value_writes_the_file() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    assert!(!loc.file().exists(), "sanity: no file yet");

    let window = window_settings_example();
    state.save_window_settings(window);

    assert_eq!(state.settings.window, window);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.window, window),
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// F33.2: "The file is written only if a `[window]` value differs from what
/// was loaded at startup" - saving a value equal to `self.settings.window`
/// (here, both still at the default) writes nothing; the file stays absent.
#[test]
fn save_window_settings_with_an_equal_value_writes_nothing() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.save_window_settings(settings::WindowSettings::default());

    assert!(
        !loc.file().exists(),
        "an unchanged [window] value must not write a settings file"
    );
}

/// F33.2/F6.9: with no settings location at all, a changed value still
/// applies for this session but writes nothing and opens no dialog (the
/// same silent-failure rule F30's `save_history` already follows).
#[test]
fn save_window_settings_with_no_location_writes_nothing_and_opens_no_dialog() {
    let (_left, _right, mut state) = two_panel_state();
    assert!(state.settings_location.is_none(), "sanity");

    let window = window_settings_example();
    state.save_window_settings(window);

    assert_eq!(state.settings.window, window);
    assert!(
        state.dialog.is_none(),
        "F33.2 is silent even with no location (F6.9)"
    );
}

/// F33.2/F17.7: a save that fails - here, because the settings *folder*
/// itself is a plain file, so `save_to`'s `create_dir_all` fails - still
/// applies for this session and stays silent (no dialog), the same as the
/// no-location case above.
#[test]
fn save_window_settings_with_the_folder_path_taken_by_a_file_fails_silently() {
    let (_left, _right, mut state) = two_panel_state();
    let container = tempfile::tempdir().expect("tempdir");
    let folder_path = container.path().join("settings_folder");
    std::fs::write(&folder_path, b"not a directory").expect("create a file at the folder path");
    state.settings_location = Some(SettingsLocation {
        app_dir: folder_path.clone(),
        folder: folder_path,
    });

    let window = window_settings_example();
    state.save_window_settings(window);

    assert_eq!(
        state.settings.window, window,
        "still applies for this session even though the save failed"
    );
    assert!(
        state.dialog.is_none(),
        "F33.2 is silent on a save failure too (F17.7/Q151)"
    );
}

/// F33.2 "Settings OK": a window-geometry value saved via
/// `save_window_settings` survives a later `confirm_settings` (OpenSettings
/// then OK, with no change to the draft) - the live `[window]` replaces the
/// draft's stale copy, the same way bookmarks and the command history
/// already do, so OK can never undo it.
#[test]
fn confirm_settings_keeps_the_window_saved_by_save_window_settings() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    // Opened first, so the draft's `window` snapshot is taken from the OLD
    // (default) `[window]` value - matching the bookmark/history tests
    // above, and the only way this test can actually fail if `confirm_settings`
    // stopped copying the live `window` value back onto `new`.
    state.dispatch(Command::OpenSettings);

    let window = window_settings_example();
    state.save_window_settings(window);

    state.confirm_settings();

    assert_eq!(state.settings.window, window);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(loaded) => assert_eq!(loaded.window, window),
        other => panic!("expected Loaded, got {other:?}"),
    }
}

// ---- T232 (F45.12): confirm_settings keeps the live pack level -----------

/// F45.12 "Settings OK": a level written directly into `state.settings.pack`
/// while the Settings window is open (standing in for what the not-yet-built
/// `save_pack_level` will do on the Pack dialog's OK, T235) survives
/// `confirm_settings` - the same way bookmarks, the command history and the
/// window geometry already do, so Settings OK can never undo a level stored
/// while the window was open.
#[test]
fn confirm_settings_keeps_the_live_pack_level() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    // Opened first, so the draft's `pack` snapshot is taken from the OLD
    // (default) `[pack]` value - the only way this test can actually fail if
    // `confirm_settings` stopped copying the live `pack` value back onto
    // `new`.
    state.dispatch(Command::OpenSettings);
    state.settings.pack.level = 3;
    state.confirm_settings();

    assert!(
        state.settings_window.is_none(),
        "a successful OK closes the dialog with no error"
    );
    assert_eq!(state.settings.pack.level, 3);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.pack.level, 3),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// Tester follow-up to T232/F45.12: the live value `confirm_settings` keeps
/// can itself be out of the dialog's `0..=9` range (e.g. a `location.toml`
/// scenario aside, this can't happen from the Pack dialog's own Up/Down
/// stepping today, but `confirm_settings` must not special-case the value -
/// it just copies `self.settings.pack` onto `new.pack` verbatim). Confirms
/// that the raw out-of-range value round-trips unchanged (not silently
/// clamped to 6 on the way through `confirm_settings`/`save_to`), while
/// `effective_level()` still maps it to the default, exactly as a file
/// hand-edited to the same value would (`pack_level_out_of_range_gives_
/// effective_level_six` in `tests/settings.rs`).
#[test]
fn confirm_settings_keeps_an_out_of_range_live_pack_level_unclamped() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    state.settings.pack.level = 42;
    state.confirm_settings();

    assert!(state.settings_window.is_none());
    assert_eq!(state.settings.pack.level, 42);
    assert_eq!(state.settings.pack.effective_level(), 6);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => {
            assert_eq!(saved.pack.level, 42);
            assert_eq!(saved.pack.effective_level(), 6);
        }
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// Tester follow-up to T232/F45.12: confirming the Settings window twice in
/// a row, with the live `pack.level` changed differently each time, must
/// persist the SECOND value - not revert to the first confirm's value, and
/// not revert to the default. This is the scenario that would catch a
/// `confirm_settings` that only copied the live value once (e.g. from a
/// stale snapshot taken when the window first opened) rather than reading
/// `self.settings.pack` fresh on every OK.
#[test]
fn confirm_settings_twice_in_a_row_keeps_the_second_live_pack_level() {
    let (_left, _right, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());

    state.dispatch(Command::OpenSettings);
    state.settings.pack.level = 3;
    state.confirm_settings();
    assert!(state.settings_window.is_none());
    assert_eq!(state.settings.pack.level, 3);

    state.dispatch(Command::OpenSettings);
    state.settings.pack.level = 9;
    state.confirm_settings();
    assert!(state.settings_window.is_none());
    assert_eq!(
        state.settings.pack.level, 9,
        "the second confirm's live value must win, not the first"
    );
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.pack.level, 9),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// T112 final-gate spot check (tester, not a UX review finding): 5.18
/// "Keyboard" step 3's `has_live_text_field` check is `false` for
/// `Dialog::Error` (no live, typed-into field - only a message), so a plain
/// Enter with no same-batch Tab/arrow/text-edit before it must still resolve
/// at once, in the very same frame it arrives on, exactly as it did before
/// T112's deferral mechanism existed - never held back by a spurious one-
/// frame delay just because an `Error` dialog happens to be open. Exercised
/// through a real `CommanderApp::frame` call (not `AppState::dispatch`), the
/// same way the Finding 9/21 regression tests above do, so this covers the
/// actual `ui/mod.rs::handle_keyboard` wiring, not just `AppState::
/// confirm_dialog` in isolation.
#[test]
fn enter_on_an_error_dialog_with_no_live_text_field_resolves_in_the_same_frame() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::Error {
        message: "something went wrong".to_string(),
    });
    let ctx = egui::Context::default();
    let mut app = CommanderApp::new(state);
    let windowed_input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };

    // Frame 1: settle the modal's first-ever-open sizing pass, same as the
    // other real-frame dialog tests in this file.
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();
    assert!(
        app.state.dialog.is_some(),
        "sanity: the Error dialog should still be open after the sizing pass"
    );

    // Frame 2: a plain Enter, with nothing else in the same batch - must
    // close the dialog in this very frame, not one frame later.
    let mut raw_input = windowed_input();
    raw_input.events = vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }];
    let out = ctx.run_ui(raw_input, |ui| app.frame(ui));

    assert!(
        app.state.dialog.is_none(),
        "a plain Enter on Dialog::Error (no live text field, F32/5.18's \
         has_live_text_field is false for it) must resolve immediately, \
         with no spurious one-frame defer - if this is still Some, T112's \
         deferral mechanism has started firing for a dialog it was never \
         meant to touch"
    );
    let root = out
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .expect("the root viewport always has an entry in viewport_output");
    assert!(
        !root.commands.contains(&egui::ViewportCommand::Close),
        "closing an Error dialog's OK must not also close the main window"
    );
}

// F37 (T155): `Command::Compare` (Shift+F2) and `AppState::open_compare`/
// `close_compare`.

/// Two distinct temp directories, each with two files, left cursor on
/// `a.txt` and right cursor on `x.txt` - the ordinary "both cursors on a
/// file" case `open_compare`'s F37.2 checks all pass for.
fn compare_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("sub")).expect("create sub");
    for name in ["a.txt", "b.txt"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    for name in ["x.txt", "y.txt"] {
        File::create(right_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.left.focus_name("a.txt");
    state.right.focus_name("x.txt");
    (left_dir, right_dir, state)
}

/// F37.1: Shift+F2 opens one compare window, with the left panel's cursor
/// file in the left pane and the right panel's in the right pane, starting
/// in `Text` mode.
#[test]
fn compare_opens_a_window_on_both_panels_cursor_files() {
    let (left_dir, right_dir, mut state) = compare_state();

    state.dispatch(Command::Compare);

    assert_eq!(state.dialog, None);
    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("a.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("x.txt"));
    assert_eq!(state.compares[0].mode, ViewMode::Text);
}

/// F37.1/Q180: "The left panel's file is always in the left pane, whichever
/// panel is active" - with the right panel active, Shift+F2 still puts the
/// left panel's file in `left_path`.
#[test]
fn compare_puts_the_left_panels_file_in_the_left_pane_even_when_the_right_panel_is_active() {
    let (left_dir, right_dir, mut state) = compare_state();
    state.dispatch(Command::SwitchPanel);
    assert_eq!(
        state.active,
        Side::Right,
        "sanity: the right panel is active"
    );

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("a.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("x.txt"));
}

/// F37.1: "Any number of compare windows can be open at once ... Shift+F2
/// twice gives two windows" - each with its own never-reused id.
#[test]
fn compare_twice_gives_two_compares_with_distinct_ids() {
    let (_left_dir, _right_dir, mut state) = compare_state();

    state.dispatch(Command::Compare);
    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 2);
    assert_ne!(state.compares[0].id, state.compares[1].id);
}

/// `AppState::close_compare` removes the `Compare` whose `id` matches,
/// wherever it sits in `compares`, not whichever one happens to be at some
/// fixed position - mirrors `close_viewer_removes_the_matching_id_not_a_
/// fixed_position`.
#[test]
fn closing_the_middle_compare_of_three_removes_only_it() {
    let (_left_dir, _right_dir, mut state) = compare_state();
    state.dispatch(Command::Compare);
    state.dispatch(Command::Compare);
    state.dispatch(Command::Compare);
    assert_eq!(state.compares.len(), 3, "sanity: three compares are open");
    let first_id = state.compares[0].id;
    let middle_id = state.compares[1].id;
    let third_id = state.compares[2].id;

    state.close_compare(middle_id);

    assert_eq!(
        state.compares.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![first_id, third_id],
        "the first and third compares must survive, in their original order"
    );
}

/// 5.8 "Dispatch"'s top-of-`dispatch` dialog guard applies to `Command::
/// Compare` like any other command: with a dialog already open, it does
/// nothing at all.
#[test]
fn compare_while_a_dialog_is_open_does_nothing() {
    let (_left_dir, _right_dir, mut state) = compare_state();
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "boom".to_string(),
        })
    );
}

/// F37.2: the cursor message when the left panel's cursor is on `[..]` -
/// checked before any file-system check, so a valid file on the right does
/// not matter.
#[test]
fn compare_with_left_cursor_on_parent_shows_the_cursor_message() {
    let (_left_dir, _right_dir, mut state) = compare_state();
    state.left.cursor = 0;
    assert_eq!(
        state.left.entries[0].kind,
        EntryKind::Parent,
        "sanity: row 0 is `[..]`"
    );

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F37.2: the cursor message when the right panel's cursor is on a
/// directory.
#[test]
fn compare_with_right_cursor_on_a_directory_shows_the_cursor_message() {
    let (_left_dir, right_dir, mut state) = compare_state();
    std::fs::create_dir(right_dir.path().join("sub")).expect("create sub");
    state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");
    state.right.focus_name("sub");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F37.2: an empty panel (no entries at all, not even `[..]`) on either
/// side gives the same cursor message.
#[test]
fn compare_with_an_empty_right_panel_shows_the_cursor_message() {
    let (_left_dir, _right_dir, mut state) = compare_state();
    state.right.entries.clear();
    state.right.cursor = 0;

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F37.2's own worked example: "Left on `a.txt` (deleted outside the app)
/// and right on a directory also gives the first message, because the
/// right panel's kind check comes before any file-system check." - proves
/// the check order is kinds-then-existence, not interleaved per side.
#[test]
fn compare_example_left_deleted_and_right_a_directory_gives_the_cursor_message() {
    let (left_dir, right_dir, mut state) = compare_state();
    std::fs::remove_file(left_dir.path().join("a.txt")).expect("delete a.txt");
    std::fs::create_dir(right_dir.path().join("sub")).expect("create sub");
    state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");
    state.right.focus_name("sub");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F37.2: a left cursor file deleted outside the app gives F22.6's "does not
/// exist" message naming the left path, once both panels' kinds already
/// pass.
#[test]
fn compare_with_a_deleted_left_file_shows_does_not_exist_for_the_left_path() {
    let (left_dir, _right_dir, mut state) = compare_state();
    std::fs::remove_file(left_dir.path().join("a.txt")).expect("delete a.txt");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The file \"{}\" does not exist.",
                left_dir.path().join("a.txt").display()
            ),
        })
    );
}

/// F37.2's own ordering rule ("Order of checks: first both panels' kinds,
/// then left exists, right exists, ..."): with *both* cursor files deleted
/// outside the app, the left path's "does not exist" message wins - proving
/// the left-exists check genuinely runs (and reports) before the
/// right-exists check, not just that each is individually reachable when
/// the other side is untouched (which `compare_with_a_deleted_left_file_
/// shows_does_not_exist_for_the_left_path` and `compare_with_a_deleted_
/// right_file_shows_does_not_exist_for_the_right_path` each only show on
/// their own).
#[test]
fn compare_with_both_files_deleted_shows_does_not_exist_for_the_left_path() {
    let (left_dir, right_dir, mut state) = compare_state();
    std::fs::remove_file(left_dir.path().join("a.txt")).expect("delete a.txt");
    std::fs::remove_file(right_dir.path().join("x.txt")).expect("delete x.txt");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The file \"{}\" does not exist.",
                left_dir.path().join("a.txt").display()
            ),
        }),
        "the left path's message must win when both files are missing"
    );
}

/// F37.2: the right path's own "does not exist" message, checked only once
/// the left path is confirmed to exist.
#[test]
fn compare_with_a_deleted_right_file_shows_does_not_exist_for_the_right_path() {
    let (_left_dir, right_dir, mut state) = compare_state();
    std::fs::remove_file(right_dir.path().join("x.txt")).expect("delete x.txt");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The file \"{}\" does not exist.",
                right_dir.path().join("x.txt").display()
            ),
        })
    );
}

/// F37.2/F36.3: a left file that exists but can't be opened for reading
/// (held open elsewhere with no shared read access) gives `Cannot open
/// "<path>": <reason>`, and opens no compare window.
#[cfg(windows)]
#[test]
fn compare_with_a_left_file_locked_against_reading_shows_the_cannot_open_error() {
    let (left_dir, _right_dir, mut state) = compare_state();
    let path = left_dir.path().join("a.txt");
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .expect("lock the file with no shared access");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert!(
                message.starts_with(&format!("Cannot open \"{}\": ", path.display())),
                "got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// F37.2/F36.3: the same, for the right path - checked (and so opened, by
/// `Compare::open`) only after the left path has already opened fine.
#[cfg(windows)]
#[test]
fn compare_with_a_right_file_locked_against_reading_shows_the_cannot_open_error() {
    let (_left_dir, right_dir, mut state) = compare_state();
    let path = right_dir.path().join("x.txt");
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .expect("lock the file with no shared access");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert!(
                message.starts_with(&format!("Cannot open \"{}\": ", path.display())),
                "got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// F37.2: "either panel shows a server's share list (F23.14)" gives the
/// cursor message - checked on the left panel here, with a normal file
/// cursor on the right.
#[test]
fn compare_with_a_share_list_on_the_left_panel_shows_the_cursor_message() {
    let mut net = net_rig(None, false);
    net.state.right.focus_name("b.txt");
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert!(
        !net.state.left.entries.is_empty(),
        "sanity: the share list has at least one row"
    );

    net.state.dispatch(Command::Compare);

    assert!(net.state.compares.is_empty());
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F37.2: the same, with the share list on the right panel instead - proves
/// the check is not only ever applied to the active panel (Q180).
#[test]
fn compare_with_a_share_list_on_the_right_panel_shows_the_cursor_message() {
    let mut net = net_rig(None, false);
    net.state.left.focus_name("b.txt");
    net.state.dispatch(Command::SwitchPanel);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(
        net.state.active,
        Side::Right,
        "sanity: the right panel is active"
    );

    net.state.dispatch(Command::Compare);

    assert!(net.state.compares.is_empty());
    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F37.3 "Closing the main window (after F17, which counts neither viewers
/// nor compare windows) closes every compare window without asking":
/// mirrors `open_viewer_does_not_block_or_count_as_work_in_progress_on_
/// close` exactly - an open compare window must not make `AppState::
/// has_work_in_progress` true, so it never blocks `on_close_requested` from
/// closing at once, and `on_close_requested` itself does not touch the
/// `compares` list (closing each compare window, like each viewer window, is
/// the real OS window's own teardown when the main window - and so the
/// whole process - actually goes away, Q174's own "nothing in them can be
/// lost"; there is nothing for `AppState` itself to clear).
#[test]
fn open_compare_does_not_block_or_count_as_work_in_progress_on_close() {
    let (_left_dir, _right_dir, mut state) = compare_state();
    state.dispatch(Command::Compare);
    assert_eq!(state.compares.len(), 1, "sanity: one compare is open");
    state.settings.general.confirm_exit = false;

    assert!(
        !state.has_work_in_progress(),
        "an open compare window must not count as work in progress"
    );
    assert_eq!(
        state.on_close_requested(),
        CloseDecision::Close,
        "an open compare window must not block closing the main window"
    );
    assert_eq!(
        state.dialog, None,
        "no F17.2/F17.3 dialog should appear because of the open compare window"
    );
    assert_eq!(
        state.compares.len(),
        1,
        "on_close_requested itself does not touch the compares list"
    );
}

// ---- T216 (F43): Shift+F2 compares the active panel's first two marked
// files, falling back to F37's cursor mode with 0 or 1 marked. -----------

/// F43.5's own fixture: the left panel active, showing a temp dir at Name
/// ascending holding `[sub]`, `a.txt`, `b.txt`, `c.txt`, `d.txt`; the right
/// panel showing a second temp dir holding `x.txt`, `y.txt`, `z.txt`, cursor
/// on `x.txt`.
fn compare_state_f43() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("sub")).expect("create sub");
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    for name in ["x.txt", "y.txt", "z.txt"] {
        File::create(right_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.right.focus_name("x.txt");
    (left_dir, right_dir, state)
}

/// F43.5's first example: with nothing marked, Shift+F2 still compares the
/// left panel's cursor file against the right panel's cursor file, exactly
/// as F37.1 did before F43.
#[test]
fn f43_example_no_marks_compares_cursor_files_as_before() {
    let (left_dir, right_dir, mut state) = compare_state_f43();
    state.left.focus_name("c.txt");

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("c.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("x.txt"));
}

/// F43.5's second example: `b.txt` and `d.txt` marked (shown order), left
/// cursor elsewhere - marked mode compares `b.txt` (left pane) against
/// `d.txt` (right pane), and both marks survive the compare.
#[test]
fn f43_example_two_marks_compares_the_first_two_in_shown_order() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    state.left.focus_name("a.txt");
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("b.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("d.txt"));
    assert!(state.left.is_marked(b_idx), "b.txt must stay marked");
    assert!(state.left.is_marked(d_idx), "d.txt must stay marked");
}

/// F43.5's third example: marking `d.txt`, `b.txt` and `a.txt` in that
/// order (Q244: marks have no order of their own, only `BTreeSet<String>`
/// membership) still compares `a.txt` with `b.txt` - the first two in the
/// panel's *shown* order - and leaves `d.txt` out entirely.
#[test]
fn f43_example_three_marks_use_shown_order_not_marking_order() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    let d_idx = row_named(&state, Side::Left, "d.txt");
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let a_idx = row_named(&state, Side::Left, "a.txt");
    state.left.toggle_mark_at(d_idx);
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(a_idx);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("a.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("b.txt"));
}

/// F43.5's fourth example: the same three marks (`d.txt`, `b.txt`, `a.txt`)
/// after a sort reversal (Ctrl+F3, Name descending) pick the *reverse*
/// pair - `d.txt` against `b.txt` - because the shown order itself
/// reversed, proving F43.1's "sort order matters only through the shown
/// order" rule (F28.6).
#[test]
fn f43_example_three_marks_after_sort_reversal_pick_the_reverse_pair() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    let d_idx = row_named(&state, Side::Left, "d.txt");
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let a_idx = row_named(&state, Side::Left, "a.txt");
    state.left.toggle_mark_at(d_idx);
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(a_idx);
    state.left.set_sort_order(SortOrder {
        column: SortColumn::Name,
        direction: SortDirection::Descending,
    });

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("d.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("b.txt"));
}

/// F43.5's fifth example/Q245: `[sub]` and `c.txt` marked is only *one*
/// marked file (directories are skipped, Q243), so Shift+F2 falls back to
/// cursor mode - here the left cursor is on `a.txt`, so it compares `a.txt`
/// against the right panel's cursor file, not `c.txt`.
#[test]
fn f43_example_one_marked_file_falls_back_to_cursor_mode() {
    let (left_dir, right_dir, mut state) = compare_state_f43();
    let sub_idx = row_named(&state, Side::Left, "sub");
    let c_idx = row_named(&state, Side::Left, "c.txt");
    state.left.toggle_mark_at(sub_idx);
    state.left.toggle_mark_at(c_idx);
    state.left.focus_name("a.txt");

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("a.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("x.txt"));
}

/// F43.5's sixth example: the same `[sub]`/`c.txt` marks (one marked file,
/// so cursor mode), but with the left cursor itself on `[sub]` - cursor mode
/// then shows F37.2's cursor message, and `[sub]` being marked changes
/// nothing (F43.1 never reaches `Command::Compare`'s marked branch).
#[test]
fn f43_example_one_marked_file_with_cursor_on_non_file_falls_back_and_shows_cursor_message() {
    let (_left_dir, _right_dir, mut state) = compare_state_f43();
    let sub_idx = row_named(&state, Side::Left, "sub");
    let c_idx = row_named(&state, Side::Left, "c.txt");
    state.left.toggle_mark_at(sub_idx);
    state.left.toggle_mark_at(c_idx);
    state.left.cursor = sub_idx;

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        })
    );
}

/// F43.5's seventh example: only `c.txt` marked (one marked file, so cursor
/// mode) with the left cursor on `a.txt` - compares `a.txt` against the
/// right panel's cursor file, and the mark on `c.txt` is untouched.
#[test]
fn f43_example_one_marked_file_stays_marked_after_cursor_mode_compare() {
    let (left_dir, right_dir, mut state) = compare_state_f43();
    let c_idx = row_named(&state, Side::Left, "c.txt");
    state.left.toggle_mark_at(c_idx);
    state.left.focus_name("a.txt");

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("a.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("x.txt"));
    assert!(state.left.is_marked(c_idx), "the c.txt mark must stay");
}

/// F43.5's eighth example/Q243: `b.txt` and `d.txt` marked in the **right**
/// (inactive) panel, nothing marked in the active left panel - cursor mode,
/// because only the active panel's marks ever count.
#[test]
fn f43_example_inactive_panels_marks_are_never_considered() {
    let (left_dir, right_dir, mut state) = compare_state_f43();
    state.left.focus_name("a.txt");
    let y_idx = row_named(&state, Side::Right, "y.txt");
    let z_idx = row_named(&state, Side::Right, "z.txt");
    state.right.toggle_mark_at(y_idx);
    state.right.toggle_mark_at(z_idx);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("a.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("x.txt"));
}

/// F43.5's ninth example: the right panel active with `y.txt`/`z.txt`
/// marked, and the left panel's cursor still on `[..]` (its default, never
/// moved) - marked mode compares `y.txt` (left pane) against `z.txt` (right
/// pane); the left panel's own cursor plays no part.
#[test]
fn f43_example_right_panel_active_with_two_marks_ignores_lefts_parent_cursor() {
    let (_left_dir, right_dir, mut state) = compare_state_f43();
    state.dispatch(Command::SwitchPanel);
    assert_eq!(
        state.active,
        Side::Right,
        "sanity: the right panel is active"
    );
    let y_idx = row_named(&state, Side::Right, "y.txt");
    let z_idx = row_named(&state, Side::Right, "z.txt");
    state.right.toggle_mark_at(y_idx);
    state.right.toggle_mark_at(z_idx);
    assert_eq!(
        state.left.entries[state.left.cursor].kind,
        EntryKind::Parent,
        "sanity: the left cursor is still on [..]"
    );

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, right_dir.path().join("y.txt"));
    assert_eq!(state.compares[0].right_path, right_dir.path().join("z.txt"));
}

/// F43.5's tenth example: `b.txt` and `d.txt` marked, `d.txt` deleted
/// outside the app since the last refresh - `M[1]`'s own F22.6 "does not
/// exist" message, naming `d.txt`'s path, and no compare window.
#[test]
fn f43_example_marked_file_deleted_before_compare_gives_does_not_exist() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);
    std::fs::remove_file(left_dir.path().join("d.txt")).expect("delete d.txt");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The file \"{}\" does not exist.",
                left_dir.path().join("d.txt").display()
            ),
        })
    );
}

/// F43.5's eleventh example: cursor on `b.txt`, nothing marked; Shift+Down
/// twice marks `b.txt` and `c.txt` (F7) and leaves the cursor on `d.txt`;
/// Shift+F2 (here, `Command::Compare` dispatched with those same marks
/// still in place, mirroring "F2 while Shift is still held") then compares
/// `b.txt` against `c.txt`.
#[test]
fn f43_example_shift_sweep_then_f2_compares_the_swept_pair() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    state.left.focus_name("b.txt");

    state.dispatch(Command::SelectDown);
    state.dispatch(Command::SelectDown);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("b.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("c.txt"));
}

/// F43.5's twelfth example/F43.2 step 1: inside `pack.zip\docs` (F40) with
/// `a.txt` and `b.md` marked - the active panel's archive refusal
/// (`COMPARE_IN_ARCHIVE_ERROR`) wins in marked mode too, before any
/// existence check on the (never real) member paths, and opens no window.
#[test]
fn f43_example_inside_archive_with_two_marks_gives_archive_error() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"), "sanity");
    let a_idx = row_named(&state, Side::Left, "a.txt");
    let b_idx = row_named(&state, Side::Left, "b.md");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);

    state.dispatch(Command::Compare);

    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_IN_ARCHIVE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(state.compares.is_empty());
}

/// F43.2/F36.3: in marked mode, a first marked file that exists but can't
/// be opened for reading gives `Cannot open "<path>": <reason>` - checked,
/// and so opened, before the second (mirrors `compare_with_a_left_file_
/// locked_against_reading_shows_the_cannot_open_error` for cursor mode).
#[cfg(windows)]
#[test]
fn f43_marked_mode_reports_an_unreadable_first_marked_file_before_the_second() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);
    let b_path = left_dir.path().join("b.txt");
    let d_path = left_dir.path().join("d.txt");
    let _b_locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&b_path)
        .expect("lock the file with no shared access");
    let _d_locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&d_path)
        .expect("lock the file with no shared access");

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty());
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert!(
                message.starts_with(&format!("Cannot open \"{}\": ", b_path.display())),
                "got {message:?}"
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// F43.3: marks, both cursors and `active` are all unchanged after a
/// *successful* marked-mode compare - compare is not a file operation, so
/// F1.16's "clear marks on success" never applies here.
#[test]
fn f43_marks_cursors_and_active_are_unchanged_after_a_successful_marked_compare() {
    let (_left_dir, _right_dir, mut state) = compare_state_f43();
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);
    state.left.focus_name("a.txt");
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1, "sanity: the compare opened");
    assert!(state.left.is_marked(b_idx));
    assert!(state.left.is_marked(d_idx));
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
}

/// F43.3, the error-path counterpart: marks, both cursors and `active` are
/// also unchanged after a *failed* marked-mode compare (here, `d.txt`
/// deleted).
#[test]
fn f43_marks_cursors_and_active_are_unchanged_after_a_failed_marked_compare() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);
    std::fs::remove_file(left_dir.path().join("d.txt")).expect("delete d.txt");
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty(), "sanity: the compare failed");
    assert!(state.left.is_marked(b_idx));
    assert!(state.left.is_marked(d_idx));
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
}

/// F43.1/F43.2: in marked mode the inactive panel is never read - here its
/// cursor sits on `[..]`, which would trip F37.2's cursor message in cursor
/// mode, but marked mode never looks at it.
#[test]
fn marked_mode_never_reads_the_inactive_panels_cursor_on_parent() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    state.right.cursor = 0;
    assert_eq!(
        state.right.entries[0].kind,
        EntryKind::Parent,
        "sanity: the right cursor is on [..]"
    );
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("b.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("d.txt"));
}

/// The same, with the inactive panel's listing entirely empty (not even
/// `[..]`) instead - another F37.2 cursor-mode failure that marked mode
/// never reaches.
#[test]
fn marked_mode_never_reads_the_inactive_panels_empty_listing() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    state.right.entries.clear();
    state.right.cursor = 0;
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("b.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("d.txt"));
}

/// The same, with the inactive panel showing a server's share list (F23.14)
/// instead - the strongest F37.2 cursor-mode failure, also never reached in
/// marked mode.
#[test]
fn marked_mode_never_reads_the_inactive_panels_share_list() {
    let mut net = net_rig(None, false);
    std::fs::write(net.local.path().join("c.txt"), b"c").expect("write c.txt");
    net.state.left = PanelState::open(net.local.path().to_path_buf()).expect("reopen left");
    let b_idx = row_named(&net.state, Side::Left, "b.txt");
    let c_idx = row_named(&net.state, Side::Left, "c.txt");
    net.state.left.toggle_mark_at(b_idx);
    net.state.left.toggle_mark_at(c_idx);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(Side::Right);
    await_result(&mut net, 1);
    assert!(
        !net.state.right.entries.is_empty(),
        "sanity: the right panel now shows a share list"
    );
    assert_eq!(
        net.state.active,
        Side::Left,
        "sanity: the left panel stays active"
    );

    net.state.dispatch(Command::Compare);

    assert_eq!(net.state.dialog, None);
    assert_eq!(net.state.compares.len(), 1);
    assert_eq!(
        net.state.compares[0].left_path,
        net.local.path().join("b.txt")
    );
    assert_eq!(
        net.state.compares[0].right_path,
        net.local.path().join("c.txt")
    );
}

// ---- Tester-added independent acceptance pass for T216/F43 ---------------
//
// Fresh scenarios (own fixtures, not `compare_state_f43`/F43.5's worked
// example) re-checking docs/DESIGN.md's F43.1-F43.6 against the already
// reviewed T216 diff.

/// F43.1/Q244: exactly two marks, marked in the *reverse* of the panel's
/// shown order, still put the higher-shown file in the left pane - marking
/// order never matters, only shown order.
#[test]
fn exactly_two_marks_in_reverse_marking_order_still_put_the_higher_shown_file_left() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in [
        "file1.txt",
        "file2.txt",
        "file3.txt",
        "file4.txt",
        "file5.txt",
        "file6.txt",
    ] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    File::create(right_dir.path().join("other.txt")).expect("create file");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.right.focus_name("other.txt");
    // Mark file5 first, then file2 - the reverse of their shown order.
    let f5_idx = row_named(&state, Side::Left, "file5.txt");
    let f2_idx = row_named(&state, Side::Left, "file2.txt");
    state.left.toggle_mark_at(f5_idx);
    state.left.toggle_mark_at(f2_idx);

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(
        state.compares[0].left_path,
        left_dir.path().join("file2.txt")
    );
    assert_eq!(
        state.compares[0].right_path,
        left_dir.path().join("file5.txt")
    );
}

/// F43.1/Q243/Q244: four marked files interleaved with unmarked rows, plus a
/// marked directory thrown in, compare only the first two files in shown
/// order - every later mark, and the marked directory, are ignored.
#[test]
fn four_or_more_marks_interleaved_with_unmarked_rows_use_only_the_first_two() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("zdir")).expect("create dir");
    for name in ["f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt", "f6.txt"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    File::create(right_dir.path().join("other.txt")).expect("create file");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.right.focus_name("other.txt");
    // Mark the directory and f1, f3, f5, f6 - f2 and f4 stay unmarked, so
    // the marked rows are not contiguous on screen.
    for name in ["zdir", "f1.txt", "f3.txt", "f5.txt", "f6.txt"] {
        let idx = row_named(&state, Side::Left, name);
        state.left.toggle_mark_at(idx);
    }

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(state.compares[0].left_path, left_dir.path().join("f1.txt"));
    assert_eq!(state.compares[0].right_path, left_dir.path().join("f3.txt"));
}

/// F43.1/Q245: zero marks anywhere falls back to exactly F37's original
/// cursor-file compare - a fixture with only one file per side, so there is
/// nothing else a bug could pick.
#[test]
fn zero_marks_falls_back_to_plain_cursor_compare() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    File::create(left_dir.path().join("only_left.txt")).expect("create file");
    File::create(right_dir.path().join("only_right.txt")).expect("create file");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.left.focus_name("only_left.txt");
    state.right.focus_name("only_right.txt");

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(
        state.compares[0].left_path,
        left_dir.path().join("only_left.txt")
    );
    assert_eq!(
        state.compares[0].right_path,
        right_dir.path().join("only_right.txt")
    );
}

/// F43.1/Q245: exactly one marked file also falls back to cursor mode, with
/// the mark and the cursor on two different files - the mark must stay
/// untouched and unused.
#[test]
fn exactly_one_mark_falls_back_to_cursor_compare_and_keeps_the_mark() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    File::create(left_dir.path().join("cursor_here.txt")).expect("create file");
    File::create(left_dir.path().join("marked_here.txt")).expect("create file");
    File::create(right_dir.path().join("right_cursor.txt")).expect("create file");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.right.focus_name("right_cursor.txt");
    let marked_idx = row_named(&state, Side::Left, "marked_here.txt");
    state.left.toggle_mark_at(marked_idx);
    state.left.focus_name("cursor_here.txt");

    state.dispatch(Command::Compare);

    assert_eq!(state.compares.len(), 1);
    assert_eq!(
        state.compares[0].left_path,
        left_dir.path().join("cursor_here.txt")
    );
    assert_eq!(
        state.compares[0].right_path,
        right_dir.path().join("right_cursor.txt")
    );
    assert!(state.left.is_marked(marked_idx), "the lone mark must stay");
}

/// Q243: two files marked in the INACTIVE panel only, with the active
/// panel's cursor on a directory (not a file) - if marked mode ever read
/// the inactive panel's marks it would succeed; instead cursor mode must
/// run and hit F37.2's message, proving the inactive panel's marks are
/// never consulted. Also checks F43.3's error-path guarantee: marks, both
/// cursors and `active` stay unchanged.
#[test]
fn marks_in_the_inactive_panel_never_promote_to_marked_mode() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("subdir")).expect("create dir");
    File::create(right_dir.path().join("r1.txt")).expect("create file");
    File::create(right_dir.path().join("r2.txt")).expect("create file");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.left.focus_name("subdir");
    let r1_idx = row_named(&state, Side::Right, "r1.txt");
    let r2_idx = row_named(&state, Side::Right, "r2.txt");
    state.right.toggle_mark_at(r1_idx);
    state.right.toggle_mark_at(r2_idx);
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty(), "marked mode must not have run");
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: "To compare, put the cursor on a file in both panels.".to_string(),
        }),
        "cursor mode must run and hit F37.2, not a successful marked-mode compare"
    );
    assert!(state.right.is_marked(r1_idx));
    assert!(state.right.is_marked(r2_idx));
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
}

/// F43.2/F43.3: marks, both cursors and `active` are unchanged after the
/// *archive* error specifically - the existing suite's own "unchanged after
/// a failed compare" test uses a deleted file, not an archive refusal, so
/// this covers a case it does not.
#[test]
fn marks_cursors_and_active_are_unchanged_after_an_archive_refusal() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"), "sanity");
    let a_idx = row_named(&state, Side::Left, "a.txt");
    let b_idx = row_named(&state, Side::Left, "b.md");
    state.left.toggle_mark_at(a_idx);
    state.left.toggle_mark_at(b_idx);
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty(), "sanity: the compare was refused");
    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_IN_ARCHIVE_ERROR),
        other => panic!("expected the archive refusal, got {other:?}"),
    }
    assert!(state.left.is_marked(a_idx));
    assert!(state.left.is_marked(b_idx));
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
}

/// F43.2/F43.3 (Windows-only): marks, both cursors and `active` are also
/// unchanged after the "cannot open for reading" error - the existing
/// suite's own unreadable-file test does not check this.
#[cfg(windows)]
#[test]
fn marks_cursors_and_active_are_unchanged_after_an_unreadable_file_error() {
    let (left_dir, _right_dir, mut state) = compare_state_f43();
    let b_idx = row_named(&state, Side::Left, "b.txt");
    let d_idx = row_named(&state, Side::Left, "d.txt");
    state.left.toggle_mark_at(b_idx);
    state.left.toggle_mark_at(d_idx);
    let b_path = left_dir.path().join("b.txt");
    let _b_locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&b_path)
        .expect("lock the file with no shared access");
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.dispatch(Command::Compare);

    assert!(state.compares.is_empty(), "sanity: the compare failed");
    assert!(state.left.is_marked(b_idx));
    assert!(state.left.is_marked(d_idx));
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(state.active, active_before);
}

/// F43.2's stated error order: the active panel is simultaneously inside an
/// archive *and* its two highest marked files' own (virtual) paths are not
/// real files on disk - every archive member path fails that existence
/// check, so the two conditions always coincide for marked files inside an
/// archive. The archive refusal (step 1) must still win over the existence
/// check (steps 3/4): the dialog must be the archive message, never "does
/// not exist".
#[test]
fn archive_refusal_wins_over_a_simultaneous_missing_file_condition() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = left_dir.path().join("two.zip");
    {
        let file = File::create(&zip_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("one.txt", opts).expect("start_file");
        zip.write_all(b"1").expect("write_all");
        zip.start_file("two.txt", opts).expect("start_file");
        zip.write_all(b"2").expect("write_all");
        zip.finish().expect("finish");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    enter_archive(&mut state, &count, "two.zip");
    let one_idx = row_named(&state, Side::Left, "one.txt");
    let two_idx = row_named(&state, Side::Left, "two.txt");
    state.left.toggle_mark_at(one_idx);
    state.left.toggle_mark_at(two_idx);

    // Sanity: the "missing file" condition genuinely also holds here - the
    // marked member's own `child_path` is not a real file on disk, so
    // without the archive check this would otherwise hit the "does not
    // exist" branch instead.
    let member_path = state.left.child_path("one.txt");
    assert!(
        !member_path.is_file(),
        "sanity: the archive member path must not be a real file"
    );

    state.dispatch(Command::Compare);

    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_IN_ARCHIVE_ERROR),
        other => panic!("expected the archive refusal, got {other:?}"),
    }
    assert!(state.compares.is_empty());
}

// ---- T217 (F44): Command::ShowKeyHelp, its state, and plain F1 -----------

/// F44.1: dispatching `ShowKeyHelp` opens the Keyboard shortcuts window.
#[test]
fn show_key_help_opens_the_window() {
    let (_left, _right, mut state) = two_panel_state();
    assert!(!state.key_help_window, "sanity");

    state.dispatch(Command::ShowKeyHelp);

    assert!(state.key_help_window);
    assert!(!state.key_help_focus_request);
}

/// F44.1: there is at most one Keyboard shortcuts window. Dispatching
/// `ShowKeyHelp` again while it is open keeps it open and asks the UI to
/// bring it to the front via `key_help_focus_request`, mirroring F10.3's
/// "already open -> focus request" rule for Settings.
#[test]
fn show_key_help_again_keeps_one_window_and_requests_focus() {
    let (_left, _right, mut state) = two_panel_state();
    state.dispatch(Command::ShowKeyHelp);
    assert!(state.key_help_window);
    assert!(!state.key_help_focus_request);

    state.dispatch(Command::ShowKeyHelp);

    assert!(
        state.key_help_window,
        "a second ShowKeyHelp must keep exactly one window open"
    );
    assert!(
        state.key_help_focus_request,
        "F44.1: a second ShowKeyHelp must set key_help_focus_request"
    );
}

/// F44.1 (5.23 "Dispatch (F44)"): `ShowKeyHelp` goes through the normal
/// dispatch preamble, so it closes an open quick search first, like every
/// other non-`QuickSearch*` command (F8.11).
#[test]
fn show_key_help_closes_an_open_quick_search() {
    let (_left, _right, mut state) = f8_example_state();
    state.dispatch(Command::QuickSearchType('c'));
    assert!(state.search.is_some(), "sanity");

    state.dispatch(Command::ShowKeyHelp);

    assert!(
        state.search.is_none(),
        "F44.1: opening the Keyboard shortcuts window must close an open \
         quick search first (F8.11)"
    );
    assert!(state.key_help_window);
}

/// F44.1: `ShowKeyHelp`'s dispatch arm never reads or writes `command_line` -
/// with the field focused and text typed in it, dispatching it leaves the
/// text untouched (egui focus itself is `ui/mod.rs`'s job, not dispatch's,
/// so there is nothing to check here beyond the text).
#[test]
fn show_key_help_leaves_command_line_text_untouched() {
    let (_left, _right, mut state) = two_panel_state();
    state.command_line = "dir".to_string();

    state.dispatch(Command::ShowKeyHelp);

    assert_eq!(state.command_line, "dir");
    assert!(state.key_help_window);
}

/// Independent acceptance check (not one of the programmer's/reviewers' own
/// T217 tests above): F44.1's "like every other command, it ends a Shift
/// sweep (F7.4)" bullet, specifically for `ShowKeyHelp`. Exactly mirrors
/// `view_ends_a_shift_sweep`'s own method with `ShowKeyHelp` in place of
/// `View`: `a.txt` starts unmarked, so the sweep has `s = true` and marks
/// it (not the landing row `b.txt` - `PanelState::mark_and_move`'s own
/// exclusive range only marks the row(s) passed over). `ShowKeyHelp` then
/// ends the sweep; `b.txt` is marked by hand; a sweep still running would
/// keep `b.txt` marked on the next Shift+Down, but a fresh sweep recomputes
/// `s` from `b.txt`'s mark (`true`, so `s = false` here) and unmarks it.
#[test]
fn show_key_help_ends_a_shift_sweep() {
    let (_root, mut state, _requests) = view_state(Ok(()));
    state.left.focus_name("a.txt");
    state.dispatch(Command::SelectDown);
    let b = left_row(&state, "b.txt");
    assert_eq!(state.left.cursor, b);

    state.dispatch(Command::ShowKeyHelp);
    state.left.toggle_mark_at(b);
    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(b),
        "a fresh sweep recomputes s from b.txt's mark and unmarks it - a sweep still \
         running from before ShowKeyHelp would have kept it marked instead"
    );
}

/// Independent acceptance check: 5.23 "Dispatch (F44)" says `ShowKeyHelp`
/// "goes through the normal dispatch preamble", the same preamble that
/// closes any open drive menu/bookmark popup/history popup for every
/// non-popup command (5.8/5.10/5.17) - checked here directly against
/// `AppState::dispatch` for all three popups, one at a time. The keyboard
/// itself never actually sends `ShowKeyHelp` while a popup is open (Q247;
/// see `ui/mod.rs::key_help_acceptance_tests`'s own `f1_does_nothing_with_
/// the_drive_menu_open_alone`/`..._bookmark_popup_..`/`..._history_popup_..`
/// for that side of it), but a direct dispatch is still guaranteed to tidy
/// up a popup left open by some other means.
#[test]
fn show_key_help_closes_any_open_popup_via_dispatch() {
    let (_left, _right, mut state) = two_panel_state();

    state.drive_menu = Some(commander::app::DriveMenu {
        side: Side::Left,
        drives: Vec::new(),
        highlighted: 0,
        labels: Vec::new(),
        nav_generation: 0,
    });
    state.dispatch(Command::ShowKeyHelp);
    assert!(
        state.drive_menu.is_none(),
        "ShowKeyHelp must close an open drive menu, like every other non-DriveMenu* command"
    );
    assert!(state.key_help_window);

    state.key_help_window = false;
    state.bookmark_menu = Some(BookmarkMenu {
        side: Side::Left,
        highlighted: 0,
        error: None,
        nav_generation: 0,
    });
    state.dispatch(Command::ShowKeyHelp);
    assert!(
        state.bookmark_menu.is_none(),
        "ShowKeyHelp must close an open bookmark popup, like every other non-Bookmark* command"
    );
    assert!(state.key_help_window);

    state.key_help_window = false;
    state.history_menu = Some(commander::app::HistoryMenu {
        highlighted: None,
        query: String::new(),
        nav_generation: 0,
    });
    state.dispatch(Command::ShowKeyHelp);
    assert!(
        state.history_menu.is_none(),
        "ShowKeyHelp must close an open history popup, like every other non-History* command"
    );
    assert!(state.key_help_window);
}

// ---- T219 (F44): the approved-exit path closes the Keyboard shortcuts
// window, per 5.23's explicit instruction for this window specifically
// (Queue's and Settings' own windows are left untouched by the same path) --

/// 5.23 "The window (F44.3-F44.7)": `on_close_requested` finding nothing to
/// ask about at all (F17.4 - no work in progress, `confirm_exit` off) closes
/// the Keyboard shortcuts window too, not just the main one.
#[test]
fn on_close_requested_with_nothing_to_ask_closes_the_key_help_window() {
    let (_left, _right, mut state) = two_panel_state();
    state.settings.general.confirm_exit = false;
    state.key_help_window = true;

    assert_eq!(state.on_close_requested(), CloseDecision::Close);

    assert!(
        !state.key_help_window,
        "the approved-exit path must close the Keyboard shortcuts window too"
    );
}

/// Same, via `Dialog::ConfirmExit`'s own Yes button (`confirm_dialog`,
/// F17.2/F17.3 step 3) rather than `on_close_requested` approving the exit
/// directly.
#[test]
fn confirm_exit_yes_closes_the_key_help_window() {
    let (_left, _right, mut state) = two_panel_state();
    state.key_help_window = true;
    assert_eq!(state.on_close_requested(), CloseDecision::Wait);
    assert!(
        matches!(state.dialog, Some(Dialog::ConfirmExit { .. })),
        "sanity: the confirmation is open, got {:?}",
        state.dialog
    );

    state.confirm_dialog();

    assert!(state.exit_approved, "sanity: Yes approves the exit");
    assert!(
        !state.key_help_window,
        "ConfirmExit's Yes must close the Keyboard shortcuts window too"
    );
}

// ---- T174 (F39): the egui-free core of drag-and-drop, app-level wiring ---

/// F39.3: a drop lands on the panel that was *not* active, which that drop
/// must activate (exactly as a click would), and the dialog it opens must
/// show that panel's own folder as the target - not the one that was active
/// before the drop.
#[test]
fn drop_on_the_inactive_panel_activates_it_and_opens_the_copy_dialog() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left, "sanity: left starts active");
    let source_dir = tempfile::tempdir().expect("tempdir");
    let source = source_dir.path().join("x.txt");
    File::create(&source).expect("create file");

    state.drop_files(Side::Right, vec![source.clone()]);

    assert_eq!(
        state.active,
        Side::Right,
        "F39.3: the dropped-on panel becomes active"
    );
    match &state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            ..
        }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(sources, &vec![source]);
            assert_eq!(text, &format!("{}\\", right_dir.path().display()));
            assert_eq!(error, &None);
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

/// F39.3's "From here everything is F3": OK on the dialog a drop opened
/// actually copies the real files into the target folder through the
/// existing Copy job machinery (`wait_for_job_to_finish` runs the real
/// `commander::jobs::JobQueue` worker thread), and the dropped-from
/// directory's files still exist afterward - a drop never moves anything
/// (F39.3's "A drop never moves anything, whatever keys are held").
#[test]
fn drop_confirm_copies_the_real_files_and_leaves_the_sources_in_place() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let source_dir = tempfile::tempdir().expect("tempdir");
    let source = source_dir.path().join("drag.txt");
    std::fs::write(&source, b"dragged").expect("write file");

    state.drop_files(Side::Right, vec![source.clone()]);
    assert!(state.dialog.is_some());

    state.confirm_dialog();
    assert!(
        state.dialog.is_none(),
        "a valid drop target closes the dialog"
    );
    assert_eq!(state.ops.queued.len(), 1);
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Copy);

    wait_for_job_to_finish(&mut state, Duration::from_secs(5));

    assert!(
        right_dir.path().join("drag.txt").exists(),
        "the dropped file is copied into the target folder"
    );
    assert!(
        source.exists(),
        "F39.3: a drop never moves anything - the source must still exist"
    );
}

/// F39.4: "a modal dialog is open in the main window... The drop is not kept
/// for later" - a drop while some other dialog is already open changes
/// nothing at all: the open dialog, the active side and the marks all stay
/// exactly as they were.
#[test]
fn drop_while_a_dialog_is_already_open_changes_nothing() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::MkDir);
    let dialog_before = state.dialog.clone();
    assert!(matches!(dialog_before, Some(Dialog::MkDir { .. })));

    let source_dir = tempfile::tempdir().expect("tempdir");
    let source = source_dir.path().join("x.txt");
    File::create(&source).expect("create file");

    state.drop_files(Side::Right, vec![source]);

    assert_eq!(
        state.dialog, dialog_before,
        "a drop while a dialog is open must not touch it"
    );
    assert_eq!(
        state.active,
        Side::Left,
        "a discarded drop must not activate the other panel either"
    );
}

/// F39.5: "A folder dropped into itself or one of its subfolders: F3.4's
/// `Cannot copy a directory into itself` appears in the dialog, and the
/// dialog stays open" - the same existing `ops::validate` error F3 already
/// has, not a new one, reached through exactly the same `confirm_dialog`
/// path a plain F5 Copy uses.
#[test]
fn folder_dropped_into_its_own_subfolder_gives_the_existing_f3_4_error() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let base = tempfile::tempdir().expect("tempdir");
    let sub = base.path().join("sub");
    let nested = sub.join("nested");
    std::fs::create_dir_all(&nested).expect("mkdir -p sub/nested");
    state.right = PanelState::open(nested.clone()).expect("open right on nested");

    state.drop_files(Side::Right, vec![sub]);
    assert!(state.dialog.is_some());

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Transfer { error, .. }) => {
            assert_eq!(
                error.as_deref(),
                Some("Cannot copy a directory into itself")
            );
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
}

/// F39.7's "Dragging the unmarked `z.txt` drags only `z.txt`, and `x.txt`
/// and `y.txt` stay marked" - at the `AppState` level: `start_drag_out` on
/// an unmarked row must not touch any other row's mark.
#[test]
fn start_drag_out_on_an_unmarked_row_leaves_other_marks_untouched() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let a = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    let b = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "b.txt")
        .expect("b.txt listed");
    let c = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "c.txt")
        .expect("c.txt listed");
    state.left.toggle_mark_at(a);
    state.left.toggle_mark_at(b);
    assert!(!state.left.is_marked(c), "sanity: c.txt starts unmarked");

    state.start_drag_out(Side::Left, c);

    assert!(state.left.is_marked(a), "a.txt must stay marked");
    assert!(state.left.is_marked(b), "b.txt must stay marked");
    assert!(!state.left.is_marked(c));
    assert_eq!(
        state.left.cursor, c,
        "F39.6: the cursor moves to the pressed row"
    );
    match &state.pending_drag_out {
        Some(DragOut { names, .. }) => assert_eq!(names, &vec!["c.txt".to_string()]),
        other => panic!("expected pending_drag_out to be Some, got {other:?}"),
    }
}

/// Closes a T174 review MINOR: no test asserted F39.3's "The cursor and the
/// marks of both panels do not change" on a drop. Both panels start with
/// their cursor away from row 0 and some rows marked; after a drop on the
/// inactive (right) panel, only `state.active` may have changed - every
/// cursor and every mark, on both sides, must come back byte-for-byte the
/// same. (Mutation-tested: temporarily changing `AppState::drop_files`, in
/// `src/app.rs`, from `self.activate_panel(side)` to `self.click_row(side,
/// 0)` moves the right panel's cursor from `y_row` to `0` and fails the
/// cursor assertion below with a clean, non-tautological message - restored
/// afterward, not left in the tree.)
#[test]
fn drop_does_not_move_either_panels_cursor_or_change_either_panels_marks() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let a_row = row_named(&state, Side::Left, "a.txt");
    let b_row = row_named(&state, Side::Left, "b.txt");
    let c_row = row_named(&state, Side::Left, "c.txt");
    let x_row = row_named(&state, Side::Right, "x.txt");
    let y_row = row_named(&state, Side::Right, "y.txt");

    state.left.cursor = b_row;
    state.left.toggle_mark_at(a_row);
    state.left.toggle_mark_at(c_row);
    state.right.cursor = y_row;
    state.right.toggle_mark_at(x_row);
    assert_eq!(state.active, Side::Left, "sanity: left starts active");
    assert_ne!(
        state.right.cursor, 0,
        "sanity: right's cursor is away from row 0"
    );

    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let left_marks_before: Vec<bool> = (0..state.left.entries.len())
        .map(|i| state.left.is_marked(i))
        .collect();
    let right_marks_before: Vec<bool> = (0..state.right.entries.len())
        .map(|i| state.right.is_marked(i))
        .collect();

    let source_dir = tempfile::tempdir().expect("tempdir");
    let source = source_dir.path().join("dropped.txt");
    File::create(&source).expect("create file");

    state.drop_files(Side::Right, vec![source]);

    assert_eq!(
        state.active,
        Side::Right,
        "the dropped-on panel still becomes active (F39.3)"
    );
    assert!(
        state.dialog.is_some(),
        "sanity: the drop still opened the Copy dialog"
    );
    assert_eq!(
        state.left.cursor, left_cursor_before,
        "F39.3: the inactive panel's cursor must not move"
    );
    assert_eq!(
        state.right.cursor, right_cursor_before,
        "F39.3: the dropped-on panel's own cursor must not move either"
    );
    let left_marks_after: Vec<bool> = (0..state.left.entries.len())
        .map(|i| state.left.is_marked(i))
        .collect();
    let right_marks_after: Vec<bool> = (0..state.right.entries.len())
        .map(|i| state.right.is_marked(i))
        .collect();
    assert_eq!(
        left_marks_after, left_marks_before,
        "F39.3: the left panel's marks must not change"
    );
    assert_eq!(
        right_marks_after, right_marks_before,
        "F39.3: the right panel's marks must not change"
    );
}

/// Closes a T174 review MINOR: `drag_out_failed` had no test of F39.9's
/// exact error text. Spelled out literally (not built with the same
/// `format!` template `drag_out_failed` itself uses), so a template typo in
/// the implementation could not cancel out against the test.
#[test]
fn drag_out_failed_shows_f39_9_exact_wording() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();

    state.drag_out_failed(DragError {
        path: PathBuf::from(r"D:\a\x.txt"),
        reason: "Access is denied.".to_string(),
    });

    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(message, r#"Cannot drag "D:\a\x.txt": Access is denied."#);
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// Closes a T174 review MINOR: no app-level test of `drop_files` on a
/// share-list panel (F23.14). Built the same way the existing F23.14 tests
/// build one (`net_rig` + `cd \\srv`). F39.5's last sentence, "The panel
/// still becomes active", holds even though the drop itself is refused -
/// proven here by switching the active side away first.
#[test]
fn drop_on_a_share_list_panel_shows_the_f39_5_error_and_still_activates_it() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    assert_eq!(
        net.state.left.path,
        PathBuf::from(r"\\srv"),
        "sanity: the left panel now shows srv's share list"
    );
    net.state.dispatch(Command::SwitchPanel);
    assert_eq!(net.state.active, Side::Right, "sanity: right is now active");

    let source_dir = tempfile::tempdir().expect("tempdir");
    let source = source_dir.path().join("x.txt");
    File::create(&source).expect("create file");

    net.state.drop_files(Side::Left, vec![source]);

    assert_eq!(
        net.state.active,
        Side::Left,
        "F39.5: the panel still becomes active even though the drop is refused"
    );
    match &net.state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                r#"Cannot copy into the share list of "\\srv". Open one of its shares first."#
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// F39.1's "the target folder is the folder the panel shows now. That is
/// also true while a navigation of that panel is still pending" (F23.9,
/// the F24.5 rule) - exercised through a pending *share open*, a different
/// angle than the plain share-list case above: the left panel has already
/// started opening `\\srv\share` (`Command::Enter`'s background job is
/// still in flight) but, per `enter_on_a_share_list_row_opens_that_share`'s
/// own comment, "keeps the share list until the open lands". A drop that
/// lands in that window must use what is still shown (the share list, so
/// F39.5's error) rather than, say, blocking on the pending open or
/// guessing at the share's eventual folder.
#[test]
fn drop_during_a_pending_share_open_still_targets_the_still_shown_share_list() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    net.state.left.cursor = row_named(&net.state, Side::Left, "share");
    net.state.dispatch(Command::Enter);
    assert_eq!(
        net.state.left.path,
        PathBuf::from(r"\\srv"),
        "sanity: the open is still pending, the panel still shows the share list"
    );

    let source_dir = tempfile::tempdir().expect("tempdir");
    let source = source_dir.path().join("x.txt");
    File::create(&source).expect("create file");
    net.state.drop_files(Side::Left, vec![source]);

    match &net.state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                r#"Cannot copy into the share list of "\\srv". Open one of its shares first."#
            );
        }
        other => panic!("expected Dialog::Error (still the share list), got {other:?}"),
    }

    // Let the pending open land so it cannot leak a late worker result
    // into a later test - `poll_net` only drains `net_rx` while no dialog
    // is open (F23.9), so the still-open Error dialog above is closed
    // first.
    net.state.cancel_dialog();
    await_result(&mut net, 2);
}

// ---- T184 (F40): navigation wiring ----------------------------------------
//
// Zip fixtures are built with the `zip` crate's own writer in a tempdir,
// never taken from `reference/` (CLAUDE.md, DESIGN.md 5.20 "Testing") - the
// same rule `tests/archive.rs`'s own `build_worked_example` follows; this is
// a separate test binary, so that helper can't be reused directly and is
// rebuilt here instead.

use std::io::Write as _;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// F40's own worked example (DESIGN.md 5.20's table): `readme.txt` (120
/// bytes), an explicit `docs/` directory entry, `docs/a.txt` (2,048),
/// `docs/b.md` (300), `docs/img/logo.png` (5,000, no explicit `docs/img/`
/// entry) and `tools/run.bat` (40, no explicit `tools/` entry).
fn build_f40_example_zip(path: &Path) {
    let file = File::create(path).expect("create");
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("readme.txt", opts).expect("start_file");
    zip.write_all(&[b'r'; 120]).expect("write_all");
    zip.add_directory("docs", opts).expect("add_directory");
    zip.start_file("docs/a.txt", opts).expect("start_file");
    zip.write_all(&[b'a'; 2_048]).expect("write_all");
    zip.start_file("docs/b.md", opts).expect("start_file");
    zip.write_all(&[b'b'; 300]).expect("write_all");
    zip.start_file("docs/img/logo.png", opts)
        .expect("start_file");
    zip.write_all(&[b'c'; 5_000]).expect("write_all");
    zip.start_file("tools/run.bat", opts).expect("start_file");
    zip.write_all(&[b'd'; 40]).expect("write_all");
    zip.finish().expect("finish");
}

/// A left/right panel pair like `two_panel_state`, but with a repaint
/// counter wired in (`AppState::new_with_repaint`) so a test can wait for an
/// archive worker's result the same way `await_result`/
/// `wait_until_repaint_count` already wait for a network one - T184's own
/// background read shares the very same `repaint` plumbing. The left panel
/// starts in a fresh tempdir holding `pack.zip` (F40's worked example);
/// `two_panel_state`'s own two/three-file dirs are not needed here.
fn archive_rig() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    AppState,
    Arc<AtomicUsize>,
    PathBuf,
) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = left_dir.path().join("pack.zip");
    build_f40_example_zip(&zip_path);
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    (left_dir, right_dir, state, count, zip_path)
}

/// Drives `state`'s left panel into the row named `name` (an archive file)
/// and waits for its background read to land - the common first step of
/// most of the tests below. `count` must be the repaint counter
/// `archive_rig` returned (or an equivalent one), already at 0 uses so far.
fn enter_archive(state: &mut AppState, count: &Arc<AtomicUsize>, name: &str) {
    state.left.cursor = row_named(state, Side::Left, name);
    state.dispatch(Command::Enter);
    wait_until_repaint_count(count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());
}

/// F40.2: Enter on `pack.zip` leaves the panel showing its old listing at
/// first, with `pending_status` reading `Reading <shown pack.zip>...`; after
/// `poll_net` it shows F40.3's root rows, the cursor on row 0, and the panel
/// is now `archive: Some`.
#[test]
fn enter_on_pack_zip_reads_in_the_background_then_shows_f40_3s_root() {
    let (left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    let holding = left_dir.path().to_path_buf();

    state.left.cursor = row_named(&state, Side::Left, "pack.zip");
    state.dispatch(Command::Enter);

    assert_eq!(
        state.left.path, holding,
        "the panel keeps its old listing while the archive is read (F40.2)"
    );
    assert_eq!(
        state.pending_status(Side::Left),
        Some(format!("Reading {}...", zip_path.display()).as_str())
    );

    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(state.left.path, zip_path);
    assert_eq!(
        names_of(&state, Side::Left),
        ["..", "docs", "tools", "readme.txt"]
    );
    assert_eq!(state.left.cursor, 0);
    assert!(state.left.archive.is_some());
    assert_eq!(state.pending_status(Side::Left), None);
}

/// F40.4/F40.5: Enter on `[docs]`, then Backspace (`GoUp`), then Enter on
/// `[..]` at the root, returns to the real folder that holds the archive,
/// with the cursor on `pack.zip`'s own row, and `archive` back to `None`.
#[test]
fn entering_docs_then_backspace_then_dotdot_at_root_returns_to_the_holding_folder() {
    let (left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    let holding = left_dir.path().to_path_buf();
    enter_archive(&mut state, &count, "pack.zip");

    state.left.cursor = row_named(&state, Side::Left, "docs");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, zip_path.join("docs"));

    state.dispatch(Command::GoUp);
    assert_eq!(state.left.path, zip_path);
    assert_eq!(state.left.entries[state.left.cursor].name, "docs");

    state.left.cursor = row_named(&state, Side::Left, "..");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, holding);
    assert_eq!(state.left.entries[state.left.cursor].name, "pack.zip");
    assert!(state.left.archive.is_none());
}

/// F40.4: `cd img`, `cd ..` and `cd DOCS` (case-insensitive) move around
/// inside the archive instantly (no `Reading` status, since it is already in
/// memory), and the panel shows the archive's own spelling of the matched
/// name. Ctrl+\\ goes to the real drive root, not the archive's own root
/// (Q206).
#[test]
fn cd_commands_and_ctrl_backslash_behave_as_f40_4_inside_a_local_archive() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");

    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));
    assert_eq!(state.pending_status(Side::Left), None, "instant, no read");

    state.command_line = "cd img".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs").join("img"));

    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));
    assert_eq!(
        state.left.entries[state.left.cursor].name, "img",
        "lands on the folder just left"
    );

    state.command_line = "cd ..".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path);
    assert_eq!(state.left.entries[state.left.cursor].name, "docs");

    state.command_line = "cd DOCS".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));
    assert_eq!(
        state.display_path(&state.left.path),
        format!(r"{}\docs", zip_path.display()),
        "the archive's own spelling is shown, not the typed case"
    );

    state.dispatch(Command::GoRoot);
    let drive_root = zip_path
        .ancestors()
        .last()
        .expect("a drive root")
        .to_path_buf();
    assert_eq!(state.left.path, drive_root);
    assert!(state.left.archive.is_none());
}

/// F40.6: a typed `cd "<tmp>\pack.zip\docs"` from a totally different
/// starting folder opens that folder in the background; `cd <tmp>\pack.zip`
/// (no trailing path) opens the archive's root with the cursor on row 0; and
/// a typed `...\nope`/`...\readme.txt` give F40.6's exact error texts,
/// resolved synchronously since the panel is already inside that archive.
#[test]
fn typed_cd_into_and_to_the_archive_root_and_f40_6_error_texts() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    let other_dir = tempfile::tempdir().expect("tempdir");
    state
        .navigate(Side::Left, other_dir.path().to_path_buf(), Landing::Top)
        .expect("nav to the other starting folder");

    state.command_line = format!(r#"cd "{}\docs""#, zip_path.display());
    state.run_command_line(state.active);
    assert_eq!(
        state.pending_status(Side::Left),
        Some(format!("Reading {}...", zip_path.display()).as_str())
    );
    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());
    assert_eq!(state.left.path, zip_path.join("docs"));

    // The archive is already open (from the `cd .../docs` above), so this
    // resolves synchronously through `navigate`'s "inside an open archive"
    // step - no new background read, hence no further repaint to wait for.
    // `target` (the root) is `current`'s parent, so `cd_landing` (F12.7,
    // unchanged by T184) lands the cursor on `docs`, the folder just left,
    // not row 0.
    state.command_line = format!("cd {}", zip_path.display());
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path);
    assert_eq!(state.left.entries[state.left.cursor].name, "docs");

    state.command_line = format!(r#"cd "{}\nope""#, zip_path.display());
    state.run_command_line(state.active);
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "The directory \"{}\\nope\" does not exist.",
                zip_path.display()
            ),
        })
    );
    state.dialog = None;

    state.command_line = format!(r#"cd "{}\readme.txt""#, zip_path.display());
    state.run_command_line(state.active);
    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!("\"{}\\readme.txt\" is not a directory.", zip_path.display()),
        })
    );
}

/// F40.1: a real directory literally named `x.zip` still opens as an
/// ordinary directory, never misdetected as an archive.
#[test]
fn a_real_directory_named_x_zip_still_opens_as_an_ordinary_directory() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let fake = left_dir.path().join("x.zip");
    std::fs::create_dir(&fake).expect("mkdir");
    std::fs::write(fake.join("inside.txt"), b"hi").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );

    state.left.cursor = row_named(&state, Side::Left, "x.zip");
    state.dispatch(Command::Enter);
    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(state.left.path, fake);
    assert!(
        state.left.archive.is_none(),
        "a real directory must never be misdetected as an archive"
    );
    assert_eq!(names_of(&state, Side::Left), ["..", "inside.txt"]);
}

/// F40.12: a damaged `x.zip` gives the Error dialog with its exact text, and
/// the panel stays exactly where it was (F1.11).
#[test]
fn a_damaged_zip_gives_the_f40_12_dialog_and_leaves_the_panel_unchanged() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let bad = left_dir.path().join("x.zip");
    std::fs::write(&bad, b"not a zip at all").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let holding = left_dir.path().to_path_buf();

    state.left.cursor = row_named(&state, Side::Left, "x.zip");
    state.dispatch(Command::Enter);
    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "Cannot open \"{}\": the file is not a valid ZIP archive, or it is damaged",
                bad.display()
            ),
        })
    );
    assert_eq!(
        state.left.path, holding,
        "the panel stays exactly where it was"
    );
    assert!(state.left.archive.is_none());
}

/// F23.9's own "late result is dropped" rule, reused for an archive read: a
/// new navigation started while `Reading ...` is still pending drops it, and
/// its late result (once the worker does finish) is ignored.
#[test]
fn a_navigation_while_an_archive_read_is_pending_drops_the_late_result() {
    let (left_dir, _right_dir, mut state, count, _zip_path) = archive_rig();
    let sub = left_dir.path().join("sub");
    std::fs::create_dir(&sub).expect("mkdir sub");

    state.left.cursor = row_named(&state, Side::Left, "pack.zip");
    state.dispatch(Command::Enter);
    assert!(state.pending_status(Side::Left).is_some());

    state
        .navigate(Side::Left, sub.clone(), Landing::Top)
        .expect("a local navigation while the archive read is pending");
    assert_eq!(state.left.path, sub);
    assert_eq!(state.pending_status(Side::Left), None);

    // Let the archive worker finish and send its now-stale result.
    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(
        state.left.path, sub,
        "the late result must be ignored, not applied"
    );
    assert!(state.left.archive.is_none());
}

/// F40.15: a 20,000-member Zip shows `Reading ...` in the status line before
/// `poll_net` completes, proving this goes through the background worker and
/// not a synchronous block on the UI thread.
#[test]
fn a_twenty_thousand_member_zip_shows_reading_before_poll_net_completes() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = left_dir.path().join("big.zip");
    {
        let file = File::create(&zip_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..20_000u32 {
            zip.start_file(format!("f{i:05}.txt"), opts)
                .expect("start_file");
            zip.write_all(b"x").expect("write_all");
        }
        zip.finish().expect("finish");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );

    state.left.cursor = row_named(&state, Side::Left, "big.zip");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, left_dir.path().to_path_buf());
    assert!(
        state
            .pending_status(Side::Left)
            .is_some_and(|s| s.starts_with("Reading ")),
        "status must already read Reading ... before the worker thread finishes"
    );

    wait_until_repaint_count(&count, 1, Duration::from_secs(20));
    state.poll_net(Instant::now());

    assert_eq!(state.left.entries.len(), 20_001, "20,000 members + [..]");
    assert!(state.left.archive.is_some());
}

/// F40.16/Q209: the refresh a finished job triggers (F1.16/F3.11) keeps the
/// cursor and never re-reads the archive file - deleting it from disk after
/// entering, then triggering a refresh, leaves the in-memory listing intact.
#[test]
fn a_job_finishing_refreshes_an_archive_panel_without_rereading_the_deleted_file() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "tools");

    std::fs::remove_file(&zip_path).expect("remove pack.zip");

    let id = empty_job(&mut state);
    state.on_job_events(vec![JobEvent::Finished(
        id,
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        },
    )]);

    assert_eq!(
        names_of(&state, Side::Left),
        ["..", "docs", "tools", "readme.txt"],
        "still the in-memory listing, even though the file is gone"
    );
    assert_eq!(state.left.entries[state.left.cursor].name, "tools");
    assert!(state.left.archive.is_some());
}

/// F40.14: an archive reached through a fake share mount (the existing
/// `mount_share_directly` seam, F23's own) is shown with the full UNC-style
/// display path, and Ctrl+\\ from inside it goes to the share's own root,
/// not the drive root.
#[test]
fn an_archive_under_a_fake_share_shows_the_unc_path_and_ctrl_backslash_goes_to_the_share_root() {
    let mut net = net_rig(None, false);
    let share_dir = mount_share_directly(&mut net, srv_share());
    let share_root = share_dir.path().to_path_buf();
    let zip_path = share_root.join("pack.zip");
    build_f40_example_zip(&zip_path);

    net.state
        .navigate(Side::Left, zip_path.clone(), Landing::Top)
        .expect("starts");
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Reading \\srv\share\pack.zip...")
    );
    await_result(&mut net, 1);

    assert_eq!(net.state.left.path, zip_path);
    assert_eq!(net.state.left.floor, Some(share_root.clone()));
    assert!(net.state.left.archive.is_some());

    net.state.left.cursor = row_named(&net.state, Side::Left, "docs");
    net.state.dispatch(Command::Enter);
    assert_eq!(
        net.state.display_path(&net.state.left.path),
        r"\\srv\share\pack.zip\docs"
    );

    // The share's own root is itself "network" (it is exactly the mount's
    // `local_root`), so this is a background `NetJob::List`, not a
    // synchronous step - same as any other share-root navigation (F23.9).
    net.state.dispatch(Command::GoRoot);
    await_result(&mut net, 2);
    assert_eq!(
        net.state.left.path, share_root,
        "Ctrl+\\ goes to the share's own root (F23.4), not the archive's own root (Q206)"
    );
}

/// Q215: a pending `Open` (share connect) whose listing then fails with
/// `NotFound`/`NotDir`, but which is really an archive path, retries via
/// `navigate` instead of showing the plain F23.8 error - this covers typing
/// `cd \\srv\share\pack.zip\docs` for a share that was not open yet.
#[test]
fn q215_a_pending_open_that_is_really_an_archive_path_retries_instead_of_erroring() {
    let mut net = net_rig(None, false);
    let root = share_root(&net);
    let zip_path = root.join("pack.zip");
    build_f40_example_zip(&zip_path);

    net.state.command_line = r#"cd "\\srv\share\pack.zip\docs""#.to_string();
    net.state.run_command_line(net.state.active);
    assert_eq!(
        net.state.pending_status(Side::Left),
        Some(r"Connecting to \\srv\share...")
    );

    // The `Open` lands (connected, but its own folder-level listing is
    // `NotFound`, since `pack.zip` is a file) - `poll_net` retries it as an
    // archive path instead of showing an error.
    await_result(&mut net, 1);
    assert_eq!(
        net.state.dialog, None,
        "no error dialog - it retried instead"
    );
    assert!(
        net.state.pending_status(Side::Left).is_some(),
        "the retry itself is a second pending read (the archive open)"
    );

    await_result(&mut net, 2);
    assert_eq!(net.state.left.path, zip_path.join("docs"));
    assert_eq!(net.state.left.floor, Some(root));
    assert!(net.state.left.archive.is_some());
}

/// F40.6: the display path used for the command-line prompt
/// (`ui/mod.rs`'s own `self.state.display_path(&self.state.active_panel()
/// .path)`), the path field's prefill (`begin_path_edit`) and the bookmark
/// Insert text (F24.5, `Command::BookmarkAdd`) all route through
/// `AppState::display_path`, and all show the trailing `\` at the archive's
/// own root the same way a share root already gets one.
#[test]
fn the_display_path_is_used_for_the_path_field_prefill_and_the_bookmark_insert_text() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");

    let root_text = format!("{}\\", zip_path.display());
    assert_eq!(
        state.display_path(&state.left.path),
        root_text,
        "F40.6: the archive's own root is shown with a trailing \\"
    );

    state.begin_path_edit(Side::Left);
    assert_eq!(
        state.path_edit.as_ref().map(|edit| edit.text.clone()),
        Some(root_text.clone())
    );
    state.path_edit = None;

    let settings_dir = tempfile::tempdir().expect("tempdir");
    state.settings_location = Some(SettingsLocation::in_app_dir(
        settings_dir.path().to_path_buf(),
    ));
    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);
    assert!(state.settings.bookmarks.paths.contains(&root_text));
}

/// F34: Ctrl+Shift+C's copied-path text is correct for a file inside an
/// archive - `PanelState::child_path(&entry.name)`'s own `.display()`
/// already gives the right text, since it builds on `panel.path` itself,
/// the archive's own virtual path (see `Command::CopyCurrentPath`). The
/// drive-prefixed-name cases below cover why this goes through `child_path`
/// rather than a bare `Path::join` (T184 review round 2 MAJOR).
#[test]
fn ctrl_shift_c_copies_the_correct_path_for_a_file_inside_an_archive() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");

    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    state.dispatch(Command::CopyCurrentPath);

    assert_eq!(
        state.pending_clipboard_text,
        Some(format!("{}\\readme.txt", zip_path.display()))
    );
}

/// F35: `Command::SyncPanelPath` carries an archive location from the
/// (inactive) source panel over to the destination panel - `navigate`'s own
/// synchronous "inside an open archive" step applies on the destination
/// side too, since the check is "either panel's" archive, not just the one
/// being navigated.
#[test]
fn f35_sync_carries_an_archive_location_to_the_other_panel() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "docs");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, zip_path.join("docs"));

    // The right panel is active; Left (the source) is not, so `SyncPanelPath`
    // uses its own current path directly rather than its cursor.
    state.active = Side::Right;
    state.dispatch(Command::SyncPanelPath(Side::Right));

    assert_eq!(state.right.path, zip_path.join("docs"));
    assert!(state.right.archive.is_some());
    assert_eq!(
        names_of(&state, Side::Right),
        ["..", "img", "a.txt", "b.md"]
    );
}

// ---- T184 code review round 2, MAJOR: a drive-prefixed member name must
// never escape the archive through `Path::join`'s Windows quirk ----------
//
// `Path::new(base).join("C:calc.exe")` (or any other bare `<letter>:<rest>`
// part) discards `base` entirely and returns the drive-relative
// `C:calc.exe`/`C:evil` on its own - a real, ambient path that resolves
// against the *process's* current directory on that drive, not against
// anything under the archive. `split_member_name` (archive/mod.rs) only
// drops a member whose first *path part* is a bare two-character `C:` (from
// a name like `C:/x`); a single-part name with no separator at all, like
// `C:calc.exe`, is not caught by that guard - it is still listed (with
// `name_ok: false`, since `:` fails the general Windows-char check), for
// browsing, exactly as F40.11 intends. These tests reproduce the reviewer's
// exact finding against that listed-but-unsafe name.

/// A fixture with two drive-prefixed members: `C:calc.exe`, a top-level
/// *file*, and `C:evil/inside.txt`, which (F40.11's implied-folder rule)
/// gives a top-level *folder* named `C:evil` holding one file.
fn build_drive_prefix_zip(path: &Path) {
    let file = File::create(path).expect("create");
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("C:calc.exe", opts).expect("start_file");
    zip.write_all(&[b'x'; 16]).expect("write_all");
    zip.start_file("C:evil/inside.txt", opts)
        .expect("start_file");
    zip.write_all(&[b'y'; 8]).expect("write_all");
    zip.finish().expect("finish");
}

/// Like `archive_rig`, but the left panel's tempdir holds `pack.zip` built
/// by `build_drive_prefix_zip` instead of F40's worked example.
fn drive_prefix_rig() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    AppState,
    Arc<AtomicUsize>,
    PathBuf,
) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = left_dir.path().join("pack.zip");
    build_drive_prefix_zip(&zip_path);
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    (left_dir, right_dir, state, count, zip_path)
}

/// MAJOR, part (a): Enter on `C:calc.exe` (a non-archive file inside an
/// archive) must never reach `open_entered_file` - that is the exact
/// fall-through the review found, which (before this fix) built
/// `panel.path.join("C:calc.exe")`, discarding the archive's own path and
/// silently targeting a real, drive-relative `C:calc.exe` on the actual
/// filesystem. The sanity check below rules out this test accidentally
/// passing "by luck" because no such file exists for real; the dialog
/// assertion below it does not actually depend on that luck either way (the
/// old code gave a dialog quoting the bare `C:calc.exe` path if the file did
/// not exist for real, or silently attempted a real launch if it did) - the
/// fixed code gives neither.
#[test]
fn entering_a_drive_prefixed_member_file_never_touches_a_real_path() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = drive_prefix_rig();
    enter_archive(&mut state, &count, "pack.zip");

    // Sanity (per the review): the test process's own current directory
    // must not coincidentally hold a real file named exactly `calc.exe`,
    // or this test's intent (never touching a real path at all) would be
    // harder to tell apart from "touched a real path that happened not to
    // exist".
    let cwd = std::env::current_dir().expect("current_dir");
    assert!(
        !cwd.join("calc.exe").is_file(),
        "test precondition: the process's own cwd must not really contain calc.exe"
    );

    state.left.cursor = row_named(&state, Side::Left, "C:calc.exe");
    state.dispatch(Command::Enter);

    assert_eq!(
        state.dialog, None,
        "no dialog at all - the fixed code returns before building any path"
    );
    assert_eq!(state.left.path, zip_path, "the panel must stay put");
    assert!(state.left.archive.is_some());
}

/// MAJOR, part (b): Enter on `C:evil` (a drive-prefixed *folder* member)
/// must navigate within the archive to its own listing, never out to a real
/// folder on the real filesystem - `plan_enter`'s `Dir` arm now builds the
/// child path through `archive_path` (text), so a mid-path `C:evil` becomes
/// a plain `Normal` component instead of something `Path::join` can
/// misinterpret as a fresh drive-relative root.
#[test]
fn entering_a_drive_prefixed_member_folder_stays_inside_the_archive() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = drive_prefix_rig();
    enter_archive(&mut state, &count, "pack.zip");

    // Sanity: a real `C:evil` folder relative to the test process's own cwd
    // must not coincidentally exist either.
    let cwd = std::env::current_dir().expect("current_dir");
    assert!(
        !cwd.join("evil").is_dir(),
        "test precondition: the process's own cwd must not really contain an evil dir"
    );

    state.left.cursor = row_named(&state, Side::Left, "C:evil");
    state.dispatch(Command::Enter);

    assert_eq!(state.dialog, None);
    assert_eq!(
        state.left.path,
        // Built the same way `archive_path` builds it, as text - unlike
        // `zip_path.join("C:evil")`, which would hit this exact same
        // `Path::join` quirk in the test's own expected value.
        PathBuf::from(format!("{}\\C:evil", zip_path.display())),
        "navigation must stay under the archive's own file, in the \
         archive's own spelling - never escape to a real drive-relative path"
    );
    assert!(state.left.archive.is_some());
    assert_eq!(names_of(&state, Side::Left), ["..", "inside.txt"]);
}

/// MAJOR, part (b) again: Ctrl+Shift+C on either drive-prefixed row copies
/// the safe archive-internal display text, never a real drive-relative
/// path. `Command::CopyCurrentPath`'s `Dir`/`File` arm now goes through
/// `PanelState::child_path` too.
#[test]
fn ctrl_shift_c_on_drive_prefixed_rows_copies_the_archive_internal_path() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = drive_prefix_rig();
    enter_archive(&mut state, &count, "pack.zip");

    state.left.cursor = row_named(&state, Side::Left, "C:calc.exe");
    state.dispatch(Command::CopyCurrentPath);
    assert_eq!(
        state.pending_clipboard_text,
        Some(format!("{}\\C:calc.exe", zip_path.display()))
    );

    state.left.cursor = row_named(&state, Side::Left, "C:evil");
    state.dispatch(Command::CopyCurrentPath);
    assert_eq!(
        state.pending_clipboard_text,
        Some(format!("{}\\C:evil", zip_path.display()))
    );
}

/// MINOR: Ctrl+Shift+C on `[..]` one level inside an archive (here, `docs`,
/// going back up to the archive's own root) must carry F40.6's trailing
/// `\`, the same way the panel's own `path` would show it - `plan_up`'s
/// `Path::parent()` does not add it on its own.
#[test]
fn ctrl_shift_c_on_dotdot_one_level_inside_an_archive_has_the_trailing_backslash() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "docs");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, zip_path.join("docs"));

    state.left.cursor = row_named(&state, Side::Left, "..");
    state.dispatch(Command::CopyCurrentPath);

    assert_eq!(
        state.pending_clipboard_text,
        Some(format!("{}\\", zip_path.display())),
        "F40.6: the archive's own root carries a trailing backslash, even \
         when reached from `[..]` rather than from `path` itself"
    );
}

// ---- T184 code review round 2, MINOR: the F23.9 timeout exemption for
// `PendingKind::Archive` had no test coverage ----------------------------

/// F23.9/Q209: an `Archive` pending must never time out, however stale
/// `now` is, and must never reach `PendingKind::server()`'s own
/// `unreachable!()` - and `net_repaint_after` must not schedule a repaint
/// off it either, since there is nothing to time out against.
#[test]
fn archive_pending_is_exempt_from_the_f23_9_timeout_and_net_repaint_after() {
    let (_left_dir, _right_dir, mut state, _count, zip_path) = archive_rig();

    state.left.cursor = row_named(&state, Side::Left, "pack.zip");
    state.dispatch(Command::Enter);
    let expected_status = format!("Reading {}...", zip_path.display());
    assert_eq!(
        state.pending_status(Side::Left),
        Some(expected_status.as_str()),
        "the archive read must still be pending right after Enter"
    );

    // Q209: an Archive pending alone must never force an early repaint
    // scheduled against `net_timeout`.
    assert_eq!(
        state.net_repaint_after(Instant::now()),
        None,
        "net_repaint_after must skip a pending Archive read"
    );

    // Far past any ordinary network timeout, and before the worker's own
    // result has had any realistic chance to land.
    let far_future = Instant::now() + state.net_timeout * 10;
    state.poll_net(far_future);

    assert_eq!(
        state.dialog, None,
        "no timeout error, and no panic in PendingKind::server()"
    );
    assert_eq!(
        state.pending_status(Side::Left),
        Some(expected_status.as_str()),
        "the pending archive read must still be in place, not cancelled/timed out"
    );
}

// ---- Tester's own adversarial pass (independent of both review rounds) ---
//
// Specifically hunting for one more instance of the "drive-prefixed archive
// member name escapes via `Path::join`" bug class (already found and fixed
// three times over: T180's planning, T183's extraction, and T184's own
// navigation/drag-out above), through call sites the two review rounds'
// own regression tests did not yet exercise end-to-end.

/// F35, with a drive-prefixed folder: the gap the previous round's
/// `f35_sync_carries_an_archive_location_to_the_other_panel` left open - that
/// test deliberately exercised `SyncPanelPath`'s *other* branch (the active
/// panel is not the source, so the source's already-applied `path` is
/// copied directly). This one makes the active panel the source instead, so
/// `SyncPanelPath`'s own call to `PanelState::plan_enter` - not a plain
/// `Enter` keypress - is what resolves the drive-prefixed cursor row, through
/// `plan_enter`'s `Dir` arm and `child_path`/`archive_path`. The review only
/// traced this by code reading; this proves it end-to-end.
#[test]
fn f35_sync_carries_a_drive_prefixed_archive_location_safely() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = drive_prefix_rig();
    enter_archive(&mut state, &count, "pack.zip");

    // Sanity (per the review's own drive-prefix tests): no real "evil"
    // folder relative to the test process's own cwd.
    let cwd = std::env::current_dir().expect("current_dir");
    assert!(
        !cwd.join("evil").is_dir(),
        "test precondition: the process's own cwd must not really contain an evil dir"
    );

    // The cursor sits on the drive-prefixed `Dir` row, not yet entered -
    // `SyncPanelPath`'s own `plan_enter` call is what must resolve it.
    state.left.cursor = row_named(&state, Side::Left, "C:evil");
    assert_eq!(state.active, Side::Left, "Left (the source) must be active");

    state.dispatch(Command::SyncPanelPath(Side::Right));

    assert_eq!(state.dialog, None);
    assert_eq!(
        state.right.path,
        PathBuf::from(format!("{}\\C:evil", zip_path.display())),
        "the synced path must stay under the archive's own file, in the \
         archive's own spelling - never a real, drive-relative escape"
    );
    assert!(state.right.archive.is_some());
    assert_eq!(names_of(&state, Side::Right), ["..", "inside.txt"]);
    assert!(
        !cwd.join("evil").is_dir(),
        "still no real evil dir after the sync"
    );
}

/// F24, with a drive-prefixed folder: a bookmark added while the panel sits
/// inside a drive-prefixed archive folder, then used later - after leaving
/// the archive entirely - to navigate back to it. Exercises the *other*
/// direction from the drive-prefix tests above: text built from
/// `display_path`/`child_path` going back out through `open_typed_path`'s
/// `resolve_cd_target` and `archive_candidates`/`ArchiveJob::Open`, not back
/// in through `plan_enter` - a different call path the review traced only
/// for the add side, not this round trip.
#[test]
fn bookmark_added_on_a_drive_prefixed_row_navigates_back_to_it_later() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = drive_prefix_rig();
    enter_archive(&mut state, &count, "pack.zip");

    state.left.cursor = row_named(&state, Side::Left, "C:evil");
    state.dispatch(Command::Enter);
    let bookmarked_path = PathBuf::from(format!("{}\\C:evil", zip_path.display()));
    assert_eq!(state.left.path, bookmarked_path);
    assert!(state.left.archive.is_some());

    let settings_dir = tempfile::tempdir().expect("tempdir");
    state.settings_location = Some(SettingsLocation::in_app_dir(
        settings_dir.path().to_path_buf(),
    ));
    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkAdd);
    let bookmark_text = format!("{}\\C:evil", zip_path.display());
    assert!(state.settings.bookmarks.paths.contains(&bookmark_text));

    // Leave the archive entirely (F40.5): up to the archive's own root, then
    // up again to the real folder that holds it.
    state.dispatch(Command::GoUp);
    assert!(state.left.archive.is_some(), "still inside, at the root");
    state.dispatch(Command::GoUp);
    assert!(
        state.left.archive.is_none(),
        "fully left the archive, back on the real holding folder"
    );

    // Sanity: still no real "evil" folder anywhere real this test could
    // have touched.
    let cwd = std::env::current_dir().expect("current_dir");
    assert!(!cwd.join("evil").is_dir());

    let before = count.load(Ordering::SeqCst);
    state.dispatch(Command::BookmarkMenu);
    state.dispatch(Command::BookmarkJump);
    wait_until_repaint_count(&count, before + 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(
        state.dialog, None,
        "the bookmarked archive-internal path must resolve cleanly"
    );
    assert_eq!(
        state.left.path, bookmarked_path,
        "back inside the archive, at the same drive-prefixed folder - never \
         a real, drive-relative escape"
    );
    assert!(state.left.archive.is_some());
    assert_eq!(names_of(&state, Side::Left), ["..", "inside.txt"]);
    assert!(
        !cwd.join("evil").is_dir(),
        "still no real evil dir afterwards"
    );
}

/// The drive-selector command (`AppState::select_drive`, what the drive
/// combo/buttons - `ui/panel_view.rs`'s `drive_selected` - actually calls,
/// distinct from Ctrl+\\/`cd \\`'s `GoRoot`, which the existing
/// `cd_commands_and_ctrl_backslash_behave_as_f40_4_inside_a_local_archive`
/// test already covers) must leave an archive panel cleanly: `target` here
/// is a real drive root handed in directly, never built by joining any
/// archive member name, so there is nothing for the escape bug to find -
/// this pins that down with a regression test rather than leaving it as an
/// untested assumption.
#[test]
fn drive_selector_leaves_an_archive_panel_cleanly() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "docs");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, zip_path.join("docs"));

    let drive_root = zip_path
        .ancestors()
        .last()
        .expect("a drive root")
        .to_path_buf();
    state.select_drive(Side::Right, drive_root.clone());

    assert_eq!(state.dialog, None);
    assert_eq!(state.right.path, drive_root);
    assert!(
        state.right.archive.is_none(),
        "F40.5: a drive selection leaves the archive"
    );
    assert_eq!(
        state.active,
        Side::Right,
        "select_drive activates the chosen side, like a click (Q3)"
    );
    // The other panel, still inside the archive, is untouched.
    assert_eq!(state.left.path, zip_path.join("docs"));
    assert!(state.left.archive.is_some());
}

/// `PanelState::child_path` outside an archive (`archive: None`) must behave
/// exactly like a bare `Path::join` - the refactor (T184) touched many call
/// sites to add the archive branch, and this pins down that the common,
/// non-archive case is byte-for-byte unchanged, including for a name that
/// would trip the `Path::join` drive-prefix quirk if it were ever joined -
/// `child_path` only special-cases that name *inside* an archive (where the
/// name came from an untrusted member list); outside one, reproducing
/// `Path::join`'s own quirks exactly is correct, not a new bug.
#[test]
fn child_path_outside_an_archive_matches_plain_path_join() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"x").expect("write");
    let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    assert!(panel.archive.is_none());

    for name in ["a.txt", "sub", "C:evil", "weird name.txt", ".."] {
        assert_eq!(
            panel.child_path(name),
            panel.path.join(name),
            "outside an archive, child_path must be exactly Path::join for {name:?}"
        );
    }
}

/// Installs a fresh tempdir `TempFiles` root on `state` (T186, 5.20
/// "Temporary files"), for test isolation - the real default
/// (`archive::temp::session_dir()`) would otherwise write into the real OS
/// temp directory under `%TEMP%\Commander\<pid>`. Returns the `TempDir` so
/// its own `Drop` cleans up afterwards.
fn install_test_temp_files(state: &mut AppState) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("tempdir");
    state.temp_files = TempFiles::new(root.path().to_path_buf());
    root
}

/// F38.2/F1.10/T186 (F40.8): Enter always acts on the cursor row, but never
/// moves the cursor by itself (only a mouse click does, before Enter/
/// double-click runs - see `double_click_row`, which calls `click_row`
/// first). This replaces the old T184-review stopgap test (a clean no-op,
/// ahead of T186's real `UnpackFor::Open`) now that Enter on a member
/// starts a real Unpack: the panel/cursor/listing still do not change while
/// it is pending (same shape as the old no-op proved), and once it
/// completes, F38's own `open_entered_file` opens the temporary file's
/// association - sending the fake launcher an `Associated` request naming
/// the real temporary file, never the virtual archive path (the drive-
/// escape risk T184's review found if this ever fell through to a bare
/// `panel.path.join(name)`).
#[test]
fn enter_on_a_member_file_starts_an_unpack_then_opens_its_association() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let _temp_root = install_test_temp_files(&mut state);
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    let row = row_named(&state, Side::Left, "readme.txt");
    state.left.cursor = row;
    let before_path = state.left.path.clone();
    let before_entries = state.left.entries.clone();

    state.dispatch(Command::Enter);

    assert_eq!(
        state.pending_status(Side::Left),
        Some("Unpacking readme.txt...")
    );
    assert_eq!(
        state.left.cursor, row,
        "Enter never moves the cursor on its own, only a preceding click does"
    );
    assert_eq!(
        state.left.path, before_path,
        "the panel's listing does not change"
    );
    assert_eq!(state.left.entries, before_entries);
    assert!(state.left.archive.is_some());

    wait_until_repaint_count(&count, 2, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(state.dialog, None);
    assert_eq!(state.pending_status(Side::Left), None);
    let seen = requests.borrow();
    assert_eq!(seen.len(), 1, "exactly one launch request: {seen:?}");
    match &seen[0] {
        LaunchRequest::Associated { file, cwd } => {
            assert_ne!(
                file,
                &zip_path.join("readme.txt"),
                "must be the real temporary file, never the virtual archive path"
            );
            assert_eq!(
                std::fs::read(file).expect("read the temp file"),
                vec![b'r'; 120]
            );
            assert_eq!(Some(cwd.as_path()), file.parent());
        }
        other => panic!("expected an Associated request, got {other:?}"),
    }
}

/// F3/F22.4/T186 (F40.8): with a `Viewer` program explicitly set, F3 on a
/// member starts an Unpack whose success sends the fake launcher a
/// `Program` request naming the real temporary file's path (F22.4), not the
/// virtual archive path - the exact same request shape an ordinary file's
/// F3 already sends with a custom viewer (`view_with_a_custom_viewer_gets_
/// a_program_file`), just fed the temporary file instead of a real one.
#[test]
fn view_with_a_viewer_program_set_sends_the_launcher_the_temp_files_path() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let _temp_root = install_test_temp_files(&mut state);
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    state.settings.programs.viewer = "notepad.exe".to_string();

    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    state.dispatch(Command::View);
    assert_eq!(
        state.pending_status(Side::Left),
        Some("Unpacking readme.txt...")
    );

    wait_until_repaint_count(&count, 2, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(state.dialog, None);
    assert_eq!(
        state.viewers.len(),
        0,
        "the built-in viewer never opens too"
    );
    let seen = requests.borrow();
    assert_eq!(seen.len(), 1, "exactly one launch request: {seen:?}");
    match &seen[0] {
        LaunchRequest::Program {
            program,
            args: LaunchArgs::File(file),
            cwd,
        } => {
            assert_eq!(program, &PathBuf::from("notepad.exe"));
            assert_ne!(
                file,
                &zip_path.join("readme.txt"),
                "must be the real temporary file, never the virtual archive path"
            );
            assert_eq!(
                std::fs::read(file).expect("read the temp file"),
                vec![b'r'; 120]
            );
            assert_eq!(Some(cwd.as_path()), file.parent());
        }
        other => panic!("expected a Program request, got {other:?}"),
    }
}

/// F40.8/5.20 "Unpack": starting a new navigation of the same panel while an
/// Unpack is still pending for it cancels that Unpack cleanly - the
/// cancel-on-drop guard (`UnpackCancelGuard`) fires the instant `navigate`
/// drops the panel's old pending entry (its own unconditional `self.
/// net_pending[..] = None` at the very top, same as every other kind of
/// pending read it supersedes). No viewer ever opens (even once the worker
/// thread's own late result arrives and is drained): its id no longer
/// matches the panel's new pending slot, so `apply_archive_result`'s own id
/// check drops it, exactly like a stale `List`/`Open`/`Archive` result
/// already does today.
#[test]
fn a_new_navigation_while_an_unpack_is_pending_cancels_it_with_no_viewer_opening() {
    let (left_dir, _right_dir, mut state, count, _zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let _temp_root = install_test_temp_files(&mut state);

    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    state.dispatch(Command::View);
    assert_eq!(
        state.pending_status(Side::Left),
        Some("Unpacking readme.txt...")
    );

    // Supersedes the pending Unpack read before it can ever be applied -
    // `navigate`'s own unconditional drop of the old pending entry, the
    // same mechanism every other kind of pending read already relies on.
    state.dispatch(Command::GoUp);
    assert_eq!(
        state.left.path,
        left_dir.path().to_path_buf(),
        "GoUp from the archive's own root returns to the real holding folder"
    );
    assert!(state.left.archive.is_none());
    assert_eq!(
        state.pending_status(Side::Left),
        None,
        "the pending slot now belongs to (or is clear after) the new navigation, \
         not the superseded Unpack"
    );

    // Let the superseded worker's own late result land and be drained,
    // proving it is silently dropped rather than ever opening a viewer.
    wait_until_repaint_count(&count, 2, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(
        state.viewers.len(),
        0,
        "no viewer ever opens for a cancelled Unpack"
    );
    assert_eq!(state.dialog, None);
}

/// F40.8/F40.12: an encrypted member gives the exact F40.12 wording through
/// this new Unpack path, flowing end to end rather than reimplemented - the
/// same text `tests/archive.rs`'s own `unpack_member` tests already pin at
/// the lower level, now observed through `dispatch`/`poll_net`.
#[test]
fn view_on_an_encrypted_member_shows_f40_12s_exact_text() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = left_dir.path().join("secret.zip");
    {
        let file = File::create(&zip_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("secret.txt", opts).expect("start_file");
        zip.write_all(&[b's'; 16]).expect("write_all");
        zip.finish().expect("finish");
    }
    {
        // Direct byte-patching (general-purpose bit 0, both headers) -
        // mirrors `tests/archive.rs`'s own `patch_encrypted_flag` (Q210:
        // this crate's `zip` feature set has no `aes-crypto` writer).
        const LOCAL_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
        const CENTRAL_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
        let mut bytes = std::fs::read(&zip_path).expect("read");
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
        std::fs::write(&zip_path, &bytes).expect("rewrite with the encrypted flag set");
    }

    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let _temp_root = install_test_temp_files(&mut state);

    enter_archive(&mut state, &count, "secret.zip");
    state.left.cursor = row_named(&state, Side::Left, "secret.txt");
    state.dispatch(Command::View);
    assert_eq!(
        state.pending_status(Side::Left),
        Some("Unpacking secret.txt...")
    );

    wait_until_repaint_count(&count, 2, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: format!(
                "Cannot open \"{}\": the file is encrypted. Encrypted archives are not supported",
                zip_path.join("secret.txt").display()
            ),
        })
    );
    assert_eq!(state.viewers.len(), 0, "no viewer opens on a failed unpack");
}

/// F40.8/5.20 "Unpack": a rapid sequence of View presses on *different*
/// member files in the same panel, none of them waited out before the
/// next - not just one navigation superseding one Unpack
/// (`a_new_navigation_while_an_unpack_is_pending_cancels_it_with_no_viewer_
/// opening` above only tries that single-supersession shape). Only the
/// *last* press's Unpack (the second `a.txt` press, after an intervening
/// `b.md` press) may ever end up with a viewer open; no intermediate
/// attempt's result - even the first `a.txt` attempt, which shares its
/// member's own leaf name with the winning one - must ever flash one open,
/// and `TempFiles::alloc` must hand out a genuinely fresh path to every one
/// of the three attempts (checked here by reading the counter's own
/// progress via two bracketing `alloc` probe calls - `state.temp_files` is
/// a public `AppState` field precisely so a test can do this), not reuse
/// the first `a.txt` attempt's path for the winning third one just because
/// they share a name.
#[test]
fn a_rapid_sequence_of_views_on_different_members_only_lets_the_last_one_win() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let _temp_root = install_test_temp_files(&mut state);

    // Into `docs`, synchronously (F40's own "already inside an open
    // archive" navigate rule) - no extra wait needed.
    state.left.cursor = row_named(&state, Side::Left, "docs");
    state.dispatch(Command::Enter);
    assert_eq!(state.left.path, zip_path.join("docs"), "sanity");

    let probe_before = state.temp_files.alloc("zzz_probe_before.bin");
    let n_before: u64 = probe_before
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .and_then(|n| n.parse().ok())
        .expect("alloc's own `<root>\\<n>\\<name>` shape must parse");

    let baseline = count.load(Ordering::SeqCst);

    // Attempt 1: View on `a.txt`.
    state.left.cursor = row_named(&state, Side::Left, "a.txt");
    state.dispatch(Command::View);
    assert_eq!(
        state.viewers.len(),
        0,
        "no viewer opens synchronously from dispatch alone"
    );

    // Attempt 2, immediately, on a *different* member (`b.md`) in the same
    // panel - supersedes attempt 1 before it could ever be applied.
    state.left.cursor = row_named(&state, Side::Left, "b.md");
    state.dispatch(Command::View);
    assert_eq!(state.viewers.len(), 0);

    // Attempt 3, immediately, back on `a.txt` - the same leaf name as
    // attempt 1, but it must get its own fresh temporary path, and this is
    // the one that must actually win.
    state.left.cursor = row_named(&state, Side::Left, "a.txt");
    state.dispatch(Command::View);
    assert_eq!(state.viewers.len(), 0);

    // All three attempts' background jobs have had their own chance to run
    // and repaint by now (whether any of the first two ever got that far on
    // their own worker thread or were cancelled first) - draining the
    // channel below must still apply only the one matching the current
    // pending id (attempt 3's).
    wait_until_repaint_count(&count, baseline + 3, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(
        state.viewers.len(),
        1,
        "exactly one viewer ever opens, for the last (winning) attempt only"
    );
    assert_eq!(
        std::fs::read(&state.viewers[0].path).expect("read the temp file"),
        vec![b'a'; 2_048],
        "the winning viewer's bytes must be a.txt's own (not b.md's, and not a stale \
         a.txt attempt's)"
    );
    assert_eq!(
        state.viewers[0].shown_path,
        zip_path.join("docs").join("a.txt")
    );
    assert_eq!(state.dialog, None);

    let probe_after = state.temp_files.alloc("zzz_probe_after.bin");
    let n_after: u64 = probe_after
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .and_then(|n| n.parse().ok())
        .expect("alloc's own `<root>\\<n>\\<name>` shape must parse");
    assert!(
        n_after - n_before >= 4,
        "the counter must have advanced by at least one per View press (3) plus this \
         closing probe itself (1): before={n_before} after={n_after} - a smaller gap would \
         mean two attempts were handed the very same numbered path"
    );
}

/// F40.8/Q178: `open_internal_viewer_shown`'s own `Err` branch - `Viewer::
/// open_shown` failing for a reason distinct from the Unpack itself having
/// failed (its doc comment calls this "practically unreachable, since
/// `file` was just written successfully", but never structurally
/// impossible: nothing stops something else - a locked-file security
/// scanner, a concurrent cleanup, disk pressure - from touching the
/// temporary file in the brief window between a successful Unpack and this
/// call). Deterministically forced here by deleting the already-fully-
/// written temporary file ourselves, on the test's own single thread, after
/// `wait_until_repaint_count` has already observed the worker's completion
/// (so the file is known to exist, fully written) but before `poll_net`
/// ever applies that result - no real race with any other thread. Must show
/// `Cannot open "<the member's own archive path>": <reason>`, the same
/// F40.8 wording shape every other Unpack-related failure already uses,
/// never the (meaningless to the user) temporary path, and open no viewer.
#[test]
fn open_shown_failing_after_a_successful_unpack_shows_the_f40_8_error_not_a_viewer() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let temp_root = install_test_temp_files(&mut state);

    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    state.dispatch(Command::View);
    assert_eq!(
        state.pending_status(Side::Left),
        Some("Unpacking readme.txt...")
    );

    wait_until_repaint_count(&count, 2, Duration::from_secs(10));

    // The worker thread has already finished and sent its result by now
    // (the very invariant `wait_until_repaint_count` + `poll_net` already
    // relies on everywhere else in this suite) - the temp file exists,
    // fully written. Delete it ourselves before `poll_net` ever applies
    // that result, forcing `Viewer::open_shown`'s own `FileSource::open`
    // to fail for a reason that has nothing to do with the Unpack itself.
    let dest = temp_root.path().join("0").join("readme.txt");
    assert!(dest.is_file(), "sanity: the temp file must exist by now");
    std::fs::remove_file(&dest).expect("remove the freshly-written temp file");

    state.poll_net(Instant::now());

    assert_eq!(
        state.viewers.len(),
        0,
        "no viewer ever opens when open_shown itself fails"
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            let expected_prefix = format!(
                "Cannot open \"{}\": ",
                zip_path.join("readme.txt").display()
            );
            assert!(
                message.starts_with(&expected_prefix),
                "expected a message starting with {expected_prefix:?}, got {message:?}"
            );
        }
        other => panic!("expected an Error dialog, got {other:?}"),
    }
}

/// F40.8/F40.11/Q178: a member whose own name, while perfectly `name_ok`
/// (F40.11 only bans a handful of ASCII punctuation characters, control
/// characters and the reserved device names - never non-ASCII text, spaces
/// or extra dots), is an unusual shape to become first a temporary file
/// name (`TempFiles::alloc`) and then a viewer window's title
/// (`viewer_title`/`shown_path`) - end to end through View, for several
/// such names in turn: non-ASCII (accented Latin, a CJK ideograph and an
/// emoji, so the bytes are genuinely multi-byte UTF-8, not just
/// Latin-1-in-disguise), and a name with both embedded spaces and several
/// dots. Each closes its own panel's Unpack and opens a correctly titled,
/// correctly contentful viewer before the next name is tried, so the
/// members never interact with each other.
#[test]
fn view_handles_unusual_but_valid_member_names_end_to_end() {
    for (member_name, bytes) in [
        (
            "café \u{2615} \u{6f22}\u{5b57}.txt",
            b"unicode bytes".as_slice(),
        ),
        (
            "my notes v1.2.3 (final draft).txt",
            b"dotted and spaced".as_slice(),
        ),
    ] {
        let left_dir = tempfile::tempdir().expect("tempdir");
        let right_dir = tempfile::tempdir().expect("tempdir");
        let zip_path = left_dir.path().join("pack.zip");
        {
            let file = File::create(&zip_path).expect("create");
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file(member_name, opts).expect("start_file");
            zip.write_all(bytes).expect("write_all");
            zip.finish().expect("finish");
        }
        let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
        let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        let mut state = AppState::new_with_repaint(
            left,
            right,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let _temp_root = install_test_temp_files(&mut state);

        enter_archive(&mut state, &count, "pack.zip");
        assert_eq!(
            names_of(&state, Side::Left),
            ["..", member_name],
            "sanity: {member_name:?} must be listed under its own exact spelling"
        );
        state.left.cursor = row_named(&state, Side::Left, member_name);
        state.dispatch(Command::View);
        assert_eq!(
            state.pending_status(Side::Left),
            Some(format!("Unpacking {member_name}...").as_str())
        );

        wait_until_repaint_count(&count, 2, Duration::from_secs(10));
        state.poll_net(Instant::now());

        assert_eq!(state.dialog, None, "{member_name:?} must unpack cleanly");
        assert_eq!(state.viewers.len(), 1, "{member_name:?}: viewer must open");
        assert_eq!(
            std::fs::read(&state.viewers[0].path).expect("read the temp file"),
            bytes,
            "{member_name:?}: the temp file's own bytes must be exact"
        );
        assert_eq!(
            state.viewers[0].path.file_name().and_then(|n| n.to_str()),
            Some(member_name),
            "{member_name:?}: the temp file's own leaf name must be preserved exactly"
        );
        assert_eq!(
            state.viewers[0].shown_path,
            zip_path.join(member_name),
            "{member_name:?}: the title path must be the member's own archive path"
        );
    }
}

/// F40.5/F40.16: entering the same archive again reads it again from disk -
/// the gap the existing refresh test
/// (`a_job_finishing_refreshes_an_archive_panel_without_rereading_the_deleted_file`)
/// left open: that one proves a *refresh* does not reread, but nothing
/// proved the opposite claim, that actually *leaving and re-entering* does
/// reread. Here the archive file on disk gains an extra member between the
/// first Enter and the second one; only a genuine re-read would show it.
#[test]
fn entering_the_same_archive_again_after_leaving_rereads_it_from_disk() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    assert!(
        !names_of(&state, Side::Left).contains(&"extra.txt".to_string()),
        "not present yet"
    );

    // Leave the archive entirely (F40.5), back to the real holding folder.
    state.dispatch(Command::GoUp);
    assert!(state.left.archive.is_none());
    assert_eq!(state.left.entries[state.left.cursor].name, "pack.zip");

    // Rewrite the archive on disk with one extra top-level member.
    {
        let file = File::create(&zip_path).expect("recreate pack.zip");
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("readme.txt", opts).expect("start_file");
        zip.write_all(&[b'r'; 120]).expect("write_all");
        zip.start_file("extra.txt", opts).expect("start_file");
        zip.write_all(&[b'e'; 7]).expect("write_all");
        zip.finish().expect("finish");
    }

    let before = count.load(Ordering::SeqCst);
    state.dispatch(Command::Enter);
    wait_until_repaint_count(&count, before + 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(state.dialog, None);
    assert!(state.left.archive.is_some());
    assert_eq!(
        names_of(&state, Side::Left),
        ["..", "extra.txt", "readme.txt"],
        "F40.16: the new on-disk content shows up, so this was a genuine \
         re-read, not a cached listing from the first Enter"
    );
}

// ---- T185 (F40): Operations wiring (F40.7, F40.9, F40.10's compare rule,
// F40.13; 5.20 "Dispatch guards", "`confirm_dialog`") ----------------------

/// A snapshot of an archive file's own bytes and modification time (5.20
/// "What must never happen") - mirroring `tests/archive.rs`'s own
/// `archive_snapshot`/`assert_archive_unchanged` (a separate test binary, so
/// rebuilt here rather than shared). Every test below takes one of these
/// before driving `dispatch`/`confirm_dialog`, and confirms via
/// `assert_archive_unchanged` afterward that none of this task's wiring ever
/// opened the archive file for writing.
fn archive_snapshot(path: &Path) -> (Vec<u8>, std::time::SystemTime) {
    let bytes = std::fs::read(path).expect("read archive for snapshot");
    let modified = std::fs::metadata(path)
        .expect("metadata for snapshot")
        .modified()
        .expect("modified for snapshot");
    (bytes, modified)
}

fn assert_archive_unchanged(path: &Path, snapshot: &(Vec<u8>, std::time::SystemTime)) {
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

/// Marks the row named `name` in `side`'s panel (F1.13): makes `side` active,
/// puts the cursor on that row, then dispatches `Command::ToggleMark` - the
/// same "set the cursor, then dispatch" shape every other test in this file
/// already uses, just packaged for the multi-mark F40.7 example below.
fn mark_row(state: &mut AppState, side: Side, name: &str) {
    state.active = side;
    let idx = row_named(state, side, name);
    match side {
        Side::Left => state.left.cursor = idx,
        Side::Right => state.right.cursor = idx,
    }
    state.dispatch(Command::ToggleMark);
}

/// Polls `state.jobs` and applies every event via `state.on_job_events`
/// until a conflict prompt shows up in `state.ops.conflict`, or `timeout`
/// elapses (in which case this panics) - `wait_for_job_to_finish`'s own
/// pattern, stopping one event earlier.
fn wait_for_conflict_prompt(state: &mut AppState, timeout: Duration) {
    let start = Instant::now();
    loop {
        let events = state.jobs.poll();
        let had_events = !events.is_empty();
        state.on_job_events(events);
        if state.ops.conflict.is_some() {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for the conflict prompt"
        );
        if !had_events {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// F40.7's first worked example: in `docs`, mark `a.txt` and `[img]` and
/// press F5. The real `dispatch(Command::Copy)` -> `confirm_dialog` -> job
/// pipeline (not `extract::extract_job` called directly, which
/// `tests/archive.rs` already covers) must extract `a.txt` (2,048 bytes) and
/// `img\logo.png` (5,000 bytes) into the chosen destination, clear both
/// marks (F1.16) and refresh both panels.
#[test]
fn f40_7_example_one_copy_dispatch_confirm_dialog_and_job_end_to_end() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));

    mark_row(&mut state, Side::Left, "a.txt");
    mark_row(&mut state, Side::Left, "img");

    let out_dir = right_dir.path().join("out");
    std::fs::create_dir_all(&out_dir).expect("create out dir");

    state.dispatch(Command::Copy);
    match &state.dialog {
        Some(Dialog::Transfer { kind, sources, .. }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(sources.len(), 2, "F1.13: both marked rows are targets");
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = out_dir.to_string_lossy().into_owned();
    }

    state.confirm_dialog();
    assert_eq!(state.dialog, None);
    assert_eq!(state.ops.queued.len(), 1);
    assert_eq!(state.ops.queued[0].1.kind, OpKind::Copy);
    assert_eq!(state.ops.queued[0].1.item_count(), 2);

    wait_for_job_to_finish(&mut state, Duration::from_secs(10));

    assert!(state.ops.running.is_none());
    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded");
    assert_eq!(finished.kind, OpKind::Copy);
    assert!(
        finished.outcome.errors.is_empty(),
        "{:?}",
        finished.outcome.errors
    );
    assert_eq!(finished.outcome.completed.len(), 2);

    assert_eq!(
        std::fs::read(out_dir.join("a.txt")).expect("a.txt extracted"),
        vec![b'a'; 2_048]
    );
    assert_eq!(
        std::fs::read(out_dir.join("img").join("logo.png")).expect("img/logo.png extracted"),
        vec![b'c'; 5_000]
    );

    // F1.16: both marks are cleared.
    assert!(!state.left.is_marked(row_named(&state, Side::Left, "a.txt")));
    assert!(!state.left.is_marked(row_named(&state, Side::Left, "img")));

    // F3.11: both panels refresh - the left (source) panel still shows
    // `docs` unchanged, and the right (destination) panel now lists the new
    // `out` folder.
    assert_eq!(state.left.path, zip_path.join("docs"));
    assert!(names_of(&state, Side::Left).contains(&"a.txt".to_string()));
    assert!(names_of(&state, Side::Right).contains(&"out".to_string()));

    assert_archive_unchanged(&zip_path, &before);
}

/// F40.7's second worked example: F5 on `readme.txt` alone, with the target
/// field changed to `<dest>\notes.txt`, creates that file (copy-as, not
/// into a folder).
#[test]
fn f40_7_example_two_f5_on_a_single_file_with_a_renamed_target() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "readme.txt");

    state.dispatch(Command::Copy);
    match &state.dialog {
        Some(Dialog::Transfer { kind, sources, .. }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(sources.len(), 1);
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    let target = right_dir.path().join("notes.txt");
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = target.to_string_lossy().into_owned();
    }
    state.confirm_dialog();
    assert_eq!(state.dialog, None);

    wait_for_job_to_finish(&mut state, Duration::from_secs(10));
    assert!(state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded")
        .outcome
        .errors
        .is_empty());
    assert_eq!(
        std::fs::read(&target).expect("notes.txt created"),
        vec![b'r'; 120]
    );

    assert_archive_unchanged(&zip_path, &before);
}

/// 5.20 "`confirm_dialog`": the queued job's own `JobMeta` (what the Queue
/// window reads, F16) shows the archive's own source path and the real
/// destination path chosen in the dialog - the same `JobMeta` shape as any
/// other Copy job (`Started` just moves this same value into
/// `ops.running.meta`, so checking it here at submit time covers both).
#[test]
fn the_queued_jobs_metadata_shows_the_archives_own_source_and_destination_paths() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    state.dispatch(Command::Copy);

    let out_dir = right_dir.path().to_path_buf();
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = out_dir.to_string_lossy().into_owned();
    }
    state.confirm_dialog();
    assert_eq!(state.dialog, None);

    assert_eq!(state.ops.queued.len(), 1);
    let meta = &state.ops.queued[0].1;
    assert_eq!(meta.kind, OpKind::Copy);
    assert_eq!(meta.sources, vec![zip_path.join("readme.txt")]);
    assert_eq!(meta.destination, Some(out_dir));

    wait_for_job_to_finish(&mut state, Duration::from_secs(10));
    assert!(state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded")
        .outcome
        .errors
        .is_empty());

    assert_archive_unchanged(&zip_path, &before);
}

/// F3.8's conflict prompt, reached through an archive-sourced Copy: the
/// prompt surfaces in `ops.conflict` exactly as a normal Copy job's does
/// (the same strip UI reads it, unchanged by this task), and answering it
/// resolves the job normally.
#[test]
fn a_conflict_during_an_archive_sourced_copy_shows_the_prompt_in_the_strip() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    state.dispatch(Command::Copy);

    let out_dir = right_dir.path().to_path_buf();
    let conflict_path = out_dir.join("readme.txt");
    std::fs::write(&conflict_path, b"old content").expect("pre-create a conflicting file");

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = out_dir.to_string_lossy().into_owned();
    }
    state.confirm_dialog();
    assert_eq!(state.dialog, None);

    wait_for_conflict_prompt(&mut state, Duration::from_secs(10));
    let conflict = state
        .ops
        .conflict
        .as_ref()
        .expect("a conflict must be pending");
    assert_eq!(conflict.dest, conflict_path);
    let id = state
        .ops
        .running
        .as_ref()
        .expect("the job must still be running")
        .id;

    state.answer_conflict(id, ConflictChoice::Overwrite);

    wait_for_job_to_finish(&mut state, Duration::from_secs(10));
    assert!(state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded")
        .outcome
        .errors
        .is_empty());
    assert_eq!(
        std::fs::read(&conflict_path).expect("overwritten"),
        vec![b'r'; 120]
    );

    assert_archive_unchanged(&zip_path, &before);
}

/// F40.9: F4 (Edit), F7 (MkDir), F6 (Move) and F8/Delete all show
/// `read_only_message`'s exact text while the active panel is inside an
/// archive, and change nothing at all - no job, no dialog of a different
/// kind.
#[test]
fn f4_f6_f7_f8_in_an_archive_panel_show_read_only_message_and_change_nothing() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let before = archive_snapshot(&zip_path);
    let expected = read_only_message(&state.display_path(&zip_path));

    for cmd in [
        Command::Edit,
        Command::MkDir,
        Command::Move,
        Command::Delete,
    ] {
        state.left.cursor = row_named(&state, Side::Left, "readme.txt");
        state.dialog = None;
        state.dispatch(cmd);
        match &state.dialog {
            Some(Dialog::Error { message }) => {
                assert_eq!(message, &expected, "wrong message for {cmd:?}")
            }
            other => panic!("expected Dialog::Error for {cmd:?}, got {other:?}"),
        }
    }

    assert!(state.ops.queued.is_empty());
    assert!(state.ops.running.is_none());
    assert!(state.left.archive.is_some());
    assert_archive_unchanged(&zip_path, &before);
}

/// F40.9: F5 and F6 from a real (source) panel show `copy_into_message`
/// (with the right Copy/Move wording) when the *other* panel is inside an
/// archive.
#[test]
fn f5_and_f6_from_a_real_panel_into_an_archive_panel_show_copy_into_message() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");

    std::fs::write(right_dir.path().join("note.txt"), b"hi").expect("create note.txt");
    state
        .navigate(Side::Right, right_dir.path().to_path_buf(), Landing::Top)
        .expect("reread the right panel");
    state.right.cursor = row_named(&state, Side::Right, "note.txt");
    state.active = Side::Right;

    // F40.6: the archive's own root carries a trailing `\` in `panel.path`
    // itself, so the shown location (the *other* panel's own path, per
    // F40.9) must too - not `zip_path` on its own.
    let expected_shown = state.display_path(&state.left.path);

    state.dispatch(Command::Copy);
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(message, &copy_into_message(OpKind::Copy, &expected_shown))
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    state.dialog = None;

    state.dispatch(Command::Move);
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(message, &copy_into_message(OpKind::Move, &expected_shown))
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }

    assert!(state.ops.queued.is_empty());
    assert_archive_unchanged(&zip_path, &before);
}

/// F40.9: a Copy/Move target typed in the dialog that points inside an
/// archive is refused the same way, inside the dialog, which stays open
/// (the F3.4 pattern) - here, an absolute `<tmp>\pack.zip\docs\` typed while
/// the active (source) panel is a real, unrelated folder, and neither panel
/// currently has that archive open (the refusal comes from the
/// `archive_candidates`/stat check, not `archive_target`).
#[test]
fn typed_absolute_target_reaching_into_an_unopened_archive_gives_the_in_dialog_error() {
    let (left_dir, right_dir, mut state, _count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    std::fs::write(right_dir.path().join("note.txt"), b"hi").expect("create note.txt");
    state
        .navigate(Side::Right, right_dir.path().to_path_buf(), Landing::Top)
        .expect("reread the right panel");
    state.right.cursor = row_named(&state, Side::Right, "note.txt");
    state.active = Side::Right;
    assert!(state.left.archive.is_none(), "sanity: not open on the left");
    assert!(
        state.right.archive.is_none(),
        "sanity: not open on the right"
    );

    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    let target_text = format!("{}\\docs\\", zip_path.display());
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = target_text.clone();
    }
    state.confirm_dialog();

    let expected = copy_into_message(OpKind::Copy, &state.display_path(&zip_path.join("docs")));
    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, &target_text, "the dialog keeps the typed text");
            assert_eq!(error.as_deref(), Some(expected.as_str()));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
    assert!(state.left.archive.is_none());
    assert!(state.right.archive.is_none());

    assert_archive_unchanged(&zip_path, &before);
    drop(left_dir);
}

/// F40.9: a relative target (`sub\`) typed while the *active* panel is
/// itself inside the archive also gives the in-dialog error - here via
/// `archive_target`, since the archive is already open in that panel.
#[test]
fn typed_relative_target_into_the_active_archive_panel_gives_the_in_dialog_error() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));

    state.left.cursor = row_named(&state, Side::Left, "a.txt");
    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "sub\\".to_string();
    }
    state.confirm_dialog();

    let expected = copy_into_message(
        OpKind::Copy,
        &state.display_path(&zip_path.join("docs").join("sub")),
    );
    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, "sub\\");
            assert_eq!(error.as_deref(), Some(expected.as_str()));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
    assert!(state.left.archive.is_some());

    assert_archive_unchanged(&zip_path, &before);
}

/// F40.9, adversarial gap found during T185's own test pass: a typed target
/// that resolves to *exactly* the open archive's own root (`ix.file`
/// itself, zero `relative_parts`) must still be refused through
/// `archive_target` - unlike the T185 review round 2 MAJOR fix's carve-out
/// in `archive_candidates` (a target that *is* exactly an **unopened**
/// archive file, with no remaining parts, falls through to an ordinary
/// F3.8 same-named-file conflict instead of this refusal). The two
/// functions are deliberately asymmetric here: a panel is actively
/// browsing this exact file right now, so writing onto its own path is
/// refused unconditionally, even though the identical zero-remaining-parts
/// shape would be allowed through if no panel had it open. No existing
/// test typed a target that normalizes to `ix.file` with an empty
/// remaining-parts list (the BLOCKER-fix tests above all leave at least one
/// member segment, e.g. `C:evil` or `docs\sub`), so this exercises
/// `archive_target`'s own zero-length branch directly.
#[test]
fn typed_target_resolving_to_the_open_archives_own_root_is_refused_even_with_no_remaining_parts() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));

    state.left.cursor = row_named(&state, Side::Left, "a.txt");
    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());

    // `docs\..` normalizes lexically to `zip_path` itself - the archive's
    // own root, not any member inside it.
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "..".to_string();
    }
    state.confirm_dialog();

    // F40.6: the archive's own root, shown with `ix.file`'s own trailing
    // `\` convention (`archive_path(&ix.file, &[])`'s own text, since the
    // remaining-parts list here is empty) - not the bare `zip_path` text.
    let shown_root = PathBuf::from(format!("{}\\", zip_path.display()));
    let expected = copy_into_message(OpKind::Copy, &state.display_path(&shown_root));
    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, "..");
            assert_eq!(error.as_deref(), Some(expected.as_str()));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty(), "nothing must ever be queued");
    assert!(state.left.archive.is_some());

    assert_archive_unchanged(&zip_path, &before);
}

/// Combines two of the review rounds' escape-bug dimensions in one input, as
/// an adversarial check that the fixed, text-based path building
/// (`archive_path`/`normalize_lexically`/`archive_candidates`, all rewritten
/// for the T185 BLOCKER) still composes correctly when stacked: the archive
/// itself is reached through a fake UNC share mount (`mount_share_directly`,
/// F23's seam - a real caller could be any share-hosted archive, not just a
/// local one), *and* the member being copied sits inside a drive-prefixed
/// folder member (`C:evil`, `drive_prefix_rig`'s own fixture) one level
/// inside that archive. Typing `.` as the target (resolving to `C:evil`
/// itself, the F40.9 refusal) must still give the in-dialog refusal with the
/// correct UNC-displayed path, queue no job, and never touch the real
/// filesystem - exactly like `drive_prefixed_folder_target_never_escapes_the_archive_via_normalize_lexically`
/// below, but with a share-hosted `base` instead of a local one.
#[test]
fn drive_prefixed_member_target_under_a_share_hosted_archive_still_cannot_escape() {
    let mut net = net_rig(None, false);
    let share_dir = mount_share_directly(&mut net, srv_share());
    let share_root = share_dir.path().to_path_buf();
    let zip_path = share_root.join("pack.zip");
    build_drive_prefix_zip(&zip_path);
    let before = archive_snapshot(&zip_path);

    net.state
        .navigate(Side::Left, zip_path.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    assert!(net.state.left.archive.is_some());

    net.state.left.cursor = row_named(&net.state, Side::Left, "C:evil");
    net.state.dispatch(Command::Enter);
    let evil_path = PathBuf::from(format!("{}\\C:evil", zip_path.display()));
    assert_eq!(net.state.left.path, evil_path);
    assert!(net.state.left.archive.is_some());

    let cwd = std::env::current_dir().expect("current_dir");
    assert!(
        !cwd.join("evil").exists(),
        "test precondition: the process's own cwd must not really contain evil"
    );

    net.state.left.cursor = row_named(&net.state, Side::Left, "inside.txt");
    net.state.dispatch(Command::Copy);
    assert!(net.state.dialog.is_some());
    if let Some(Dialog::Transfer { text, .. }) = &mut net.state.dialog {
        *text = ".".to_string();
    }
    net.state.confirm_dialog();

    let expected = copy_into_message(OpKind::Copy, &net.state.display_path(&evil_path));
    match &net.state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, ".");
            assert_eq!(error.as_deref(), Some(expected.as_str()));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(
        net.state.ops.queued.is_empty(),
        "nothing must ever be queued"
    );
    assert!(
        !cwd.join("evil").exists(),
        "no real file/dir must appear in cwd after typing ."
    );

    assert_archive_unchanged(&zip_path, &before);
}

// ---- T185 code review round 2, BLOCKER: a fifth real instance of the
// "drive-prefixed archive member name escapes via `Path::join`" bug class,
// this time in `ops::normalize_lexically` itself (reachable from a typed
// Copy/Move target, not just navigation) -------------------------------

/// Reproduces the reviewer's exact finding: from the drive-prefixed folder
/// `C:evil` (`drive_prefix_rig`), F5 on the member inside it, with a typed
/// target of `sub\` or `.`. Before the fix, `normalize_lexically`'s own
/// `out.push(other.as_os_str())` collapsed both of these to a drive-relative
/// path unrelated to the archive (`C:evil\sub`/`C:evil`) - `sub\` gave the
/// wrong `TargetDirMissing` error instead of F40.9's refusal, and `.` passed
/// every check, resolved to `Destination::As("C:evil")`, and `extract_job`
/// ran it to completion, writing a real file at the test process's own cwd
/// (`cwd\evil`, since `Path::new("C:evil").parent()` is `C:`, the process's
/// own current directory on that drive). Both typed targets must now give
/// the in-dialog `copy_into_message` refusal, queue no job, and never touch
/// the real filesystem at all - checked before *and* after each attempt, not
/// just cleaned up afterward.
#[test]
fn drive_prefixed_folder_target_never_escapes_the_archive_via_normalize_lexically() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = drive_prefix_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "C:evil");
    state.dispatch(Command::Enter);
    let evil_path = PathBuf::from(format!("{}\\C:evil", zip_path.display()));
    assert_eq!(state.left.path, evil_path);
    assert!(state.left.archive.is_some());
    assert_eq!(names_of(&state, Side::Left), ["..", "inside.txt"]);

    let cwd = std::env::current_dir().expect("current_dir");
    assert!(
        !cwd.join("evil").exists(),
        "test precondition: the process's own cwd must not really contain evil"
    );

    state.left.cursor = row_named(&state, Side::Left, "inside.txt");

    // Typing `sub\` must give the F40.9 refusal, not the wrong
    // `TargetDirMissing` text.
    state.dispatch(Command::Copy);
    assert!(state.dialog.is_some());
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = "sub\\".to_string();
    }
    state.confirm_dialog();
    let expected_sub = copy_into_message(
        OpKind::Copy,
        &state.display_path(&PathBuf::from(format!("{}\\sub", evil_path.display()))),
    );
    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, "sub\\");
            assert_eq!(error.as_deref(), Some(expected_sub.as_str()));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty(), "nothing must ever be queued");
    assert!(
        !cwd.join("evil").exists(),
        "no real file/dir must appear in cwd after typing sub\\"
    );

    // Typing `.` must also give the F40.9 refusal (the archive's own
    // `C:evil` folder itself), never resolve to a real, drive-relative
    // `Destination::As` and never run an extract job.
    if let Some(Dialog::Transfer { text, .. }) = &mut state.dialog {
        *text = ".".to_string();
    }
    state.confirm_dialog();
    let expected_dot = copy_into_message(OpKind::Copy, &state.display_path(&evil_path));
    match &state.dialog {
        Some(Dialog::Transfer { text, error, .. }) => {
            assert_eq!(text, ".");
            assert_eq!(error.as_deref(), Some(expected_dot.as_str()));
        }
        other => panic!("expected the dialog to stay open as Dialog::Transfer, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty(), "nothing must ever be queued");
    assert!(
        !cwd.join("evil").exists(),
        "no real file/dir must appear in cwd after typing ."
    );

    assert_archive_unchanged(&zip_path, &before);
}

// ---- T185 code review round 2, MAJOR: copying a real `.zip`/`.7z` file
// onto an already-existing same-named one is an ordinary F3.8 conflict, not
// an F40.9 refusal -----------------------------------------------------

/// Reproduces the reviewer's exact finding: F5 of `pack.zip` (a plain file,
/// no archive ever opened on either panel) onto a destination folder that
/// already holds a `pack.zip` of its own. `confirm_dialog`'s
/// `archive_candidates` check must only refuse a candidate with a
/// **non-empty** remaining-parts list - here, the target path *is* exactly
/// one of its own candidates with zero remaining parts (it names the archive
/// file itself, not anything inside it), so this must fall through to the
/// normal `resolve_destination`/`validate` path and reach F3.8's usual
/// Overwrite/Skip conflict prompt, never `copy_into_message`'s refusal.
#[test]
fn copying_a_zip_onto_a_same_named_zip_reaches_the_normal_f3_8_conflict_prompt() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("pack.zip"), b"source bytes").expect("write source");
    std::fs::write(right_dir.path().join("pack.zip"), b"old bytes").expect("write existing");

    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new_with_repaint(left, right, Arc::new(|| {}));

    state.left.cursor = row_named(&state, Side::Left, "pack.zip");
    state.dispatch(Command::Copy);

    let expected_target = right_dir.path().join("pack.zip");
    match &state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            assert_eq!(
                text,
                &expected_target.to_string_lossy().into_owned(),
                "F3.1 prefill: the full destination path, including the same file name"
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    state.confirm_dialog();
    assert_eq!(
        state.dialog, None,
        "no in-dialog refusal - the dialog must close and a real job start"
    );
    assert_eq!(
        state.ops.queued.len(),
        1,
        "a real job must be queued, not refused"
    );

    wait_for_conflict_prompt(&mut state, Duration::from_secs(10));
    let conflict = state
        .ops
        .conflict
        .as_ref()
        .expect("a conflict must be pending");
    assert_eq!(conflict.dest, expected_target);
    let id = state
        .ops
        .running
        .as_ref()
        .expect("the job must still be running")
        .id;

    state.answer_conflict(id, ConflictChoice::Overwrite);
    wait_for_job_to_finish(&mut state, Duration::from_secs(10));
    assert!(state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded")
        .outcome
        .errors
        .is_empty());
    assert_eq!(
        std::fs::read(&expected_target).expect("overwritten"),
        b"source bytes"
    );
}

/// F40.10: Shift+F2 with the cursor on a member file in the left panel (a
/// real file in the right) gives `COMPARE_IN_ARCHIVE_ERROR`'s exact text,
/// and opens no compare window.
#[test]
fn shift_f2_with_the_left_cursor_on_a_member_file_gives_compare_in_archive_error() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "readme.txt");

    std::fs::write(right_dir.path().join("note.txt"), b"hi").expect("create note.txt");
    state
        .navigate(Side::Right, right_dir.path().to_path_buf(), Landing::Top)
        .expect("reread the right panel");
    state.right.cursor = row_named(&state, Side::Right, "note.txt");

    state.dispatch(Command::Compare);

    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_IN_ARCHIVE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(state.compares.is_empty());

    assert_archive_unchanged(&zip_path, &before);
}

/// F40.10, the symmetric case: the archive is open on the *right* panel
/// instead, proving the check really is "either side", not just the left.
#[test]
fn shift_f2_with_the_right_cursor_on_a_member_file_gives_compare_in_archive_error() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = right_dir.path().join("pack.zip");
    build_f40_example_zip(&zip_path);
    std::fs::write(left_dir.path().join("note.txt"), b"hi").expect("create note.txt");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let before = archive_snapshot(&zip_path);

    state.right.cursor = row_named(&state, Side::Right, "pack.zip");
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right);
    state.dispatch(Command::Enter);
    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());
    assert!(state.right.archive.is_some());
    state.right.cursor = row_named(&state, Side::Right, "readme.txt");

    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Left);
    state.left.cursor = row_named(&state, Side::Left, "note.txt");

    state.dispatch(Command::Compare);

    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_IN_ARCHIVE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(state.compares.is_empty());

    assert_archive_unchanged(&zip_path, &before);
}

/// F40.13, from T185's own angle (T184's own tests cover `enter_row`'s
/// archive branch at the unit level, but not through a real
/// `dispatch(Command::Enter)` on a top-level nested-archive member): Enter
/// on `inner.zip` inside an archive still gives F40.13's text, and the
/// outer archive is unaffected.
#[test]
fn enter_on_inner_zip_inside_an_archive_gives_f40_13s_nested_message() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let zip_path = left_dir.path().join("pack.zip");
    {
        let file = File::create(&zip_path).expect("create");
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("inner.zip", opts).expect("start_file");
        zip.write_all(&[b'z'; 16]).expect("write_all");
        zip.finish().expect("finish");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.left.cursor = row_named(&state, Side::Left, "inner.zip");

    state.dispatch(Command::Enter);

    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, &nested_message("inner.zip")),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(
        state.left.archive.is_some(),
        "still inside the outer archive"
    );

    assert_archive_unchanged(&zip_path, &before);
}

// ---- T187 (F40, F39): Drag-and-drop rules for archive panels (F40.10,
// Q216) ----------------------------------------------------------------

/// F40.10/Q216: a drop on a panel showing a folder inside an archive shows
/// `copy_into_message(Copy, <shown path>)` as an Error - mirroring
/// `drop_on_a_share_list_panel_shows_the_f39_5_error_and_still_activates_it`
/// above, the panel still becomes active even though the drop is refused
/// (F39.5's "always wins" pattern, reused here per F40.10's own text), shown
/// here by switching the active side away first. No job is ever queued, and
/// the archive file's own bytes/modification time are unchanged afterward.
///
/// Review MINOR (T187, non-blocking): the message is also checked against
/// the literal `Cannot copy into "...": the archive is read-only.` template,
/// spelled out here rather than only through `copy_into_message` itself (the
/// same way `drag_out_failed_shows_f39_9_exact_wording` above pins F39.9's
/// own wording independently of its message helper) - so a future accidental
/// wording change inside `copy_into_message` would be caught by this
/// end-to-end test too, not just silently "still matching itself".
#[test]
fn drop_on_an_archive_panel_shows_copy_into_message_and_still_activates_it() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right, "sanity: right is now active");

    let source = right_dir.path().join("x.txt");
    File::create(&source).expect("create file");

    let expected_shown = state.display_path(&state.left.path);
    state.drop_files(Side::Left, vec![source]);

    assert_eq!(
        state.active,
        Side::Left,
        "F40.10/F39.5: the panel still becomes active even though the drop is refused"
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(message, &copy_into_message(OpKind::Copy, &expected_shown));
            assert_eq!(
                message,
                &format!("Cannot copy into \"{expected_shown}\": the archive is read-only.")
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
    assert_archive_unchanged(&zip_path, &before);
}

/// F40.10/F40.14/Q216 combined (mirroring
/// `an_archive_under_a_fake_share_shows_the_unc_path_and_ctrl_backslash_goes_to_the_share_root`'s
/// own fake-share seam): a drop on a panel inside an archive that itself
/// lives in an open share shows `copy_into_message`'s Error with the full
/// `\\srv\share\pack.zip\docs`-style UNC shown path, not the share's local
/// backing folder - proving `drop_files`'s new archive guard reads the
/// *displayed* path (`self.display_path`), which already combines both
/// dimensions, rather than the panel's raw (locally-backed) `path`.
#[test]
fn drop_on_an_archive_panel_inside_a_share_shows_the_unc_shown_path() {
    let mut net = net_rig(None, false);
    let share_dir = mount_share_directly(&mut net, srv_share());
    let share_root = share_dir.path().to_path_buf();
    let zip_path = share_root.join("pack.zip");
    build_f40_example_zip(&zip_path);
    let before = archive_snapshot(&zip_path);

    net.state
        .navigate(Side::Left, zip_path.clone(), Landing::Top)
        .expect("starts");
    await_result(&mut net, 1);
    assert!(
        net.state.left.archive.is_some(),
        "sanity: now in the archive"
    );

    net.state.left.cursor = row_named(&net.state, Side::Left, "docs");
    net.state.dispatch(Command::Enter);
    assert_eq!(
        net.state.display_path(&net.state.left.path),
        r"\\srv\share\pack.zip\docs",
        "sanity: the panel now shows the UNC-style path inside the archive"
    );

    net.state.dispatch(Command::SwitchPanel);
    assert_eq!(net.state.active, Side::Right, "sanity: right is now active");

    let local = tempfile::tempdir().expect("tempdir");
    let source = local.path().join("x.txt");
    File::create(&source).expect("create file");

    net.state.drop_files(Side::Left, vec![source]);

    assert_eq!(
        net.state.active,
        Side::Left,
        "F40.10/F39.5: the panel still becomes active even though the drop is refused"
    );
    match &net.state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                r#"Cannot copy into "\\srv\share\pack.zip\docs": the archive is read-only."#
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(net.state.ops.queued.is_empty());
    assert_archive_unchanged(&zip_path, &before);
}

/// F40.10/Q216: a drop of several paths at once (two files and a folder)
/// onto a panel inside an archive is refused as a whole, exactly like the
/// single-file case above - no partial processing: no job is queued, no
/// dialog other than the one Error appears, and the archive is untouched.
/// The archive guard in `drop_files` runs before `paths` is ever inspected
/// per-item, so this holds regardless of how many paths were dropped or
/// what they are.
#[test]
fn drop_of_several_paths_at_once_on_an_archive_panel_is_refused_as_a_whole() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.dispatch(Command::SwitchPanel);
    assert_eq!(state.active, Side::Right, "sanity: right is now active");

    let file_one = right_dir.path().join("one.txt");
    let file_two = right_dir.path().join("two.txt");
    let sub_folder = right_dir.path().join("sub");
    File::create(&file_one).expect("create one.txt");
    File::create(&file_two).expect("create two.txt");
    std::fs::create_dir(&sub_folder).expect("mkdir sub");

    let expected_shown = state.display_path(&state.left.path);
    state.drop_files(Side::Left, vec![file_one, sub_folder, file_two]);

    assert_eq!(
        state.active,
        Side::Left,
        "F40.10/F39.5: the panel still becomes active even though the drop is refused"
    );
    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                &format!("Cannot copy into \"{expected_shown}\": the archive is read-only.")
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(
        state.ops.queued.is_empty(),
        "no job must be queued for any of the dropped paths"
    );
    assert_archive_unchanged(&zip_path, &before);
}

/// F40.10/Q216: "archive refusal always wins", the same precedent F39.5's
/// share-list check already set (`dnd::tests::
/// share_list_error_wins_even_when_every_dropped_path_is_already_in_the_
/// folder`) - a drop on an archive panel still shows `copy_into_message`'s
/// Error even when every dropped path's parent already equals the panel's
/// own shown folder (the F39.4 "dropping files back where they came from"
/// case). It must not fall through to `plan_drop`'s own `Ignore`: the
/// archive guard in `drop_files` is checked, and returns, before `plan_drop`
/// is even called.
#[test]
fn drop_on_an_archive_panel_still_refuses_even_when_the_dropped_paths_parent_is_the_same_folder() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);

    enter_archive(&mut state, &count, "pack.zip");
    state.command_line = "cd docs".to_string();
    state.run_command_line(state.active);
    assert_eq!(state.left.path, zip_path.join("docs"));

    // The dropped path's parent is exactly the panel's own shown folder.
    let source = zip_path.join("docs").join("a.txt");

    let expected_shown = state.display_path(&state.left.path);
    state.drop_files(Side::Left, vec![source]);

    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(message, &copy_into_message(OpKind::Copy, &expected_shown))
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
    assert_archive_unchanged(&zip_path, &before);
}

// ---- T233 (F45.9): OpKind::Pack through the real top-level render path --

/// Walks a painted frame's shapes collecting every `Shape::Text` galley's
/// text, the same way `ui/ops_strip.rs`'s own private `collect_texts` test
/// helper does - duplicated here since that helper is private to its
/// module and this is a separate integration-test crate.
fn collect_painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text_shape) => out.push(text_shape.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    shapes
        .iter()
        .flat_map(|clipped| {
            let mut out = Vec::new();
            walk(&clipped.shape, &mut out);
            out
        })
        .collect()
}

/// Independent end-to-end-ish check (tester's own, beyond what T233's
/// programmer/reviewer tests already cover at the module level): a real
/// `OpKind::Pack` job, submitted directly through `AppState::submit_job`
/// exactly as `jobs::JobQueue`/`ops.queued` expect it (bypassing
/// `Dialog::Transfer`, which is never built with `OpKind::Pack`, F45.9's
/// own design note), is picked up by the real job-polling loop and painted
/// by the real top-level `CommanderApp::frame` -> `ui/mod.rs` ->
/// `ui/ops_strip.rs::show` wiring, not by calling `operation_verb`/`show`
/// directly. This is one level more "real" than `ops_strip.rs`'s and
/// `queue_view.rs`'s own new T233 tests (which build an `OpsStripState`/
/// `RunningJob` by hand and call `show`/the Queue window's render helper
/// directly): here nothing about the strip's state is constructed by hand
/// at all - `ops.running` only gets populated because `CommanderApp::frame`
/// itself calls `self.state.jobs.poll()`/`on_job_events` every pass, the
/// same as it would for a real Copy/Move/Delete job.
#[test]
fn pack_job_submitted_directly_is_painted_as_packing_through_the_real_app_frame() {
    let (_left, _right, state) = two_panel_state();
    let mut app = CommanderApp::new(state);

    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let running_id = app.state.submit_job(
        job_meta(OpKind::Pack, 3),
        Box::new(move |_ctx| {
            let _ = gate_rx.recv();
            JobOutcome {
                cancelled: false,
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }),
    );

    // Wait until the real job-queue worker thread has actually started the
    // job (polled the same way `ui/mod.rs`'s own equivalent tests do), so
    // it's guaranteed to still be running - not queued, not finished - by
    // the time the frame below is rendered.
    let start = Instant::now();
    while app.state.ops.running.is_none() {
        let events = app.state.jobs.poll();
        app.state.on_job_events(events);
        if app.state.ops.running.is_some() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for the Pack job to start"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        app.state.ops.running.as_ref().map(|r| r.id),
        Some(running_id),
        "sanity: the running job must be the Pack job just submitted"
    );
    assert_eq!(
        app.state.ops.running.as_ref().unwrap().meta.kind,
        OpKind::Pack
    );

    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();

    let texts = collect_painted_texts(&out.shapes);
    // F45.9: "Packing starting..." (no progress report has arrived yet,
    // since the job thread is blocked on the gate) and the unaffected
    // `Queue: 0` button (no *other* job queued behind this one) must both
    // come from the real strip render, through the real app frame, not
    // from calling `operation_verb`/`show` in isolation.
    for expected in ["Packing", "starting...", "Queue: 0"] {
        assert!(
            texts.iter().any(|t| t == expected),
            "expected {expected:?} among the real app frame's painted texts, got {texts:?}"
        );
    }
    // F45.9's running verb is specifically "Packing", never Copy/Move/
    // Delete's own verbs - pins that the real dispatch picked the right
    // label function's Pack arm, not some other arm by coincidence.
    assert!(
        !texts
            .iter()
            .any(|t| t == "Copying" || t == "Moving" || t == "Deleting"),
        "must not show any other operation's verb for a Pack job, got {texts:?}"
    );

    // Let the blocking job finish so the worker thread isn't left hanging,
    // mirroring every other gated-job test in this file.
    let _ = gate_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.state.ops.running.is_some() && Instant::now() < deadline {
        let events = app.state.jobs.poll();
        app.state.on_job_events(events);
        if app.state.ops.running.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

// ---- T235 (F45): `Command::Pack`'s dispatch (F45.1/F45.2), `Dialog::Pack`'s
// confirm (F45.5/F45.12) and the job's F45.11 refresh/marks, all driven
// through `AppState::dispatch`/`confirm_dialog`/`cancel_dialog` directly -
// `Alt+F5` is not mapped to `Command::Pack` until T236, so every test below
// builds the command by hand, exactly as this file's header doc comment
// already does for every other `Command`. ----

/// F45.2 step 1 (the dispatch preamble's existing `is_blocked_in_share_list`
/// guard, F23.14/T81): while the active panel shows a share list, Alt+F5
/// does nothing at all - no dialog, no error, no change to the listing,
/// cursor or marks.
#[test]
fn pack_f45_2_step1_share_list_active_panel_does_nothing() {
    let mut net = net_rig(None, false);
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    let names_before = names_of(&net.state, Side::Left);
    let cursor_before = net.state.left.cursor;

    net.state.dispatch(Command::Pack);

    assert_eq!(net.state.dialog, None, "F45.2 step 1 must be silent");
    assert_eq!(names_of(&net.state, Side::Left), names_before);
    assert_eq!(net.state.left.cursor, cursor_before);
    assert!(net.state.ops.queued.is_empty());
}

/// F45.2 step 2 (the dispatch preamble's existing `is_blocked_in_archive`
/// guard, F40.9/T185): while the active panel is inside an archive, Alt+F5
/// shows F40.9's exact read-only text and changes nothing.
#[test]
fn pack_f45_2_step2_active_panel_in_archive_shows_read_only_message() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let before = archive_snapshot(&zip_path);
    state.left.cursor = row_named(&state, Side::Left, "readme.txt");
    let expected = read_only_message(&state.display_path(&zip_path));

    state.dispatch(Command::Pack);

    assert_eq!(state.dialog, Some(Dialog::Error { message: expected }));
    assert!(state.ops.queued.is_empty());
    assert_archive_unchanged(&zip_path, &before);
}

/// F45.2 step 3/F45.1: no marks and the cursor on `[..]`, or an empty panel,
/// both mean no target - Alt+F5 does nothing at all.
#[test]
fn pack_f45_2_step3_no_target_does_nothing() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert_eq!(state.left.cursor, 0, "sanity: cursor starts on [..]");

    state.dispatch(Command::Pack);
    assert_eq!(state.dialog, None);
    assert!(state.ops.queued.is_empty());

    let empty_dir = tempfile::tempdir().expect("tempdir");
    let empty_panel = PanelState::open(empty_dir.path().to_path_buf()).expect("open empty");
    state.left = empty_panel;
    assert_eq!(
        state.left.entries.len(),
        1,
        "sanity: an empty panel still lists [..]"
    );

    state.dispatch(Command::Pack);
    assert_eq!(state.dialog, None);
    assert!(state.ops.queued.is_empty());
}

// F45.2 steps 4 and 7 (the active/inactive panel being a *remote* panel) are
// tested against a real, connected remote panel in `tests/remote.rs`
// (`f45_2_step4_active_panel_remote_shows_the_pack_remote_source_error`/
// `f45_2_step7_inactive_panel_remote_shows_the_pack_into_remote_message`),
// through the existing `rig()`/`connected()` F41 test seam, rather than
// here: `PanelState::remote` tagged directly onto an otherwise-local panel
// (as this file's other `two_panel_state`-based tests do for every other
// field) would never exercise the real `sftp://...` shown path these two
// refusals' own messages depend on.

/// F45.2 step 5: a share list in the *inactive* panel, with a real target in
/// the active one, shows F23.14's existing "is not a folder" text - mirrors
/// `copy_and_move_toward_a_share_list_in_the_other_panel_show_the_not_a_folder_error`
/// exactly, with `Command::Pack` instead of `Copy`/`Move`.
#[test]
fn pack_f45_2_step5_inactive_panel_share_list_shows_the_not_a_folder_error() {
    let mut net = net_rig(None, false);
    net.state.active = Side::Right;
    net.state.command_line = r"cd \\srv".to_string();
    net.state.run_command_line(net.state.active);
    await_result(&mut net, 1);
    net.state.active = Side::Left;
    net.state.left.cursor = row_named(&net.state, Side::Left, "b.txt");

    net.state.dispatch(Command::Pack);

    assert_eq!(
        net.state.dialog,
        Some(Dialog::Error {
            message: not_a_folder_target_message(r"\\srv"),
        })
    );
    assert!(net.state.ops.queued.is_empty());
}

/// F45.2 step 6: the inactive panel being inside an archive shows F40.9's
/// `copy_into_message` wording with the `pack` verb - mirrors
/// `f5_and_f6_from_a_real_panel_into_an_archive_panel_show_copy_into_message`
/// exactly, with `Command::Pack`/`OpKind::Pack` instead of `Copy`/`Move`.
#[test]
fn pack_f45_2_step6_inactive_panel_in_archive_shows_copy_into_message() {
    let (_left_dir, right_dir, mut state, count, zip_path) = archive_rig();
    let before = archive_snapshot(&zip_path);
    enter_archive(&mut state, &count, "pack.zip");

    std::fs::write(right_dir.path().join("note.txt"), b"hi").expect("create note.txt");
    state
        .navigate(Side::Right, right_dir.path().to_path_buf(), Landing::Top)
        .expect("reread the right panel");
    state.right.cursor = row_named(&state, Side::Right, "note.txt");
    state.active = Side::Right;

    let expected_shown = state.display_path(&state.left.path);

    state.dispatch(Command::Pack);

    assert_eq!(
        state.dialog,
        Some(Dialog::Error {
            message: copy_into_message(OpKind::Pack, &expected_shown),
        })
    );
    assert!(state.ops.queued.is_empty());
    assert_archive_unchanged(&zip_path, &before);
}

/// F45.2 step 6 (otherwise)/F45.3: a single target opens `Dialog::Pack` with
/// `sources`/`folder`/`folder_shown` from the active/inactive panels, `name`
/// from Q250's single-target rule, and `level` from the *current*
/// `settings.pack` (not necessarily the default) - `effective_level`'s own
/// round trip.
#[test]
fn pack_dispatch_opens_the_dialog_with_the_expected_fields_for_a_single_target() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.left.focus_name("a.txt");
    state.settings.pack.level = 9;

    state.dispatch(Command::Pack);

    let expected_folder_shown = state.display_path(right_dir.path());
    match &state.dialog {
        Some(Dialog::Pack {
            sources,
            folder,
            folder_shown,
            name,
            level,
            error,
        }) => {
            assert_eq!(sources, &vec![left_dir.path().join("a.txt")]);
            assert_eq!(folder, &right_dir.path().to_path_buf());
            assert_eq!(folder_shown, &expected_folder_shown);
            assert_eq!(name, "a.zip", "Q250: a file's name without its extension");
            assert_eq!(*level, 9, "F45.12: the remembered level, not the default");
            assert_eq!(*error, None);
        }
        other => panic!("expected Dialog::Pack, got {other:?}"),
    }
}

/// F45.3/Q250: several targets default to the active panel's own folder
/// name, and the level defaults to the settings' own default (6) when
/// nothing has been remembered yet.
#[test]
fn pack_dispatch_opens_the_dialog_with_the_active_folder_name_for_several_targets() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    mark_row(&mut state, Side::Left, "a.txt");
    mark_row(&mut state, Side::Left, "b.txt");

    state.dispatch(Command::Pack);

    let expected_name = format!(
        "{}.zip",
        left_dir
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
    );
    match &state.dialog {
        Some(Dialog::Pack {
            sources,
            name,
            level,
            ..
        }) => {
            // The boundary case of "more than one": exactly two targets, not
            // one (Q250's `single` branch) and not three or more - proves
            // `default_archive_name`'s "several" branch is reached right at
            // the boundary, and that `sources` itself holds both full paths,
            // in the panel's shown order (F1.13), not just a count that
            // happens to match.
            assert_eq!(
                sources,
                &vec![left_dir.path().join("a.txt"), left_dir.path().join("b.txt")],
                "exactly two marked targets, in shown order"
            );
            assert_eq!(name, &expected_name);
            assert_eq!(*level, 6, "the crate's documented Deflate default");
        }
        other => panic!("expected Dialog::Pack, got {other:?}"),
    }
}

/// F45.5 check 1: a name with a `\` or `/` keeps the dialog open with the
/// exact "type a file name only" text.
#[test]
fn pack_confirm_rejects_a_name_with_a_separator_and_keeps_the_dialog_open() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    state.left.focus_name("a.txt");
    state.dispatch(Command::Pack);
    if let Some(Dialog::Pack { name, .. }) = &mut state.dialog {
        *name = r"sub\backup".to_string();
    }

    state.confirm_dialog();

    let expected_shown = state.display_path(right_dir.path());
    match &state.dialog {
        Some(Dialog::Pack { error, .. }) => {
            assert_eq!(
                error.as_deref(),
                Some(
                    format!(
                        "Type a file name only. The zip file is always created in {expected_shown}."
                    )
                    .as_str()
                )
            );
        }
        other => panic!("expected Dialog::Pack to stay open, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
}

/// F45.5 check 2: an invalid character keeps the dialog open with the fixed
/// character-list text (no folder name in it).
#[test]
fn pack_confirm_rejects_a_name_with_an_invalid_character() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.left.focus_name("a.txt");
    state.dispatch(Command::Pack);
    if let Some(Dialog::Pack { name, .. }) = &mut state.dialog {
        *name = "a?b".to_string();
    }

    state.confirm_dialog();

    match &state.dialog {
        Some(Dialog::Pack { error, .. }) => {
            assert_eq!(
                error.as_deref(),
                Some("A file name cannot contain any of these characters: < > : \" | ? *")
            );
        }
        other => panic!("expected Dialog::Pack to stay open, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
}

/// F45.5 check 3: the captured target folder having been removed since the
/// dialog opened keeps the dialog open with the "does not exist" text.
#[test]
fn pack_confirm_rejects_a_name_when_the_target_folder_is_gone() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    state.left.focus_name("a.txt");
    state.dispatch(Command::Pack);
    std::fs::remove_dir_all(right_dir.path()).expect("remove the target folder");

    state.confirm_dialog();

    let expected_shown = state.display_path(right_dir.path());
    match &state.dialog {
        Some(Dialog::Pack { error, .. }) => {
            assert_eq!(
                error.as_deref(),
                Some(format!("The folder \"{expected_shown}\" does not exist.").as_str())
            );
        }
        other => panic!("expected Dialog::Pack to stay open, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
}

/// F45.5 check 4: a target that already exists as a folder keeps the dialog
/// open with the "already exists ... and is a folder" text - the prefilled
/// default name (`a.zip`) is used as-is, with no edit needed.
#[test]
fn pack_confirm_rejects_a_name_that_already_exists_as_a_folder() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    state.left.focus_name("a.txt");
    state.dispatch(Command::Pack);
    std::fs::create_dir_all(right_dir.path().join("a.zip")).expect("create blocking folder");

    state.confirm_dialog();

    let expected_shown = state.display_path(right_dir.path());
    match &state.dialog {
        Some(Dialog::Pack { error, .. }) => {
            assert_eq!(
                error.as_deref(),
                Some(
                    format!(r#""a.zip" already exists in {expected_shown} and is a folder."#)
                        .as_str()
                )
            );
        }
        other => panic!("expected Dialog::Pack to stay open, got {other:?}"),
    }
    assert!(state.ops.queued.is_empty());
}

/// F45.5/F45.12: a valid OK closes the dialog, queues exactly one job with
/// the expected `JobMeta`, and - since the level changed from the default -
/// saves `[pack] level` to the configured tempdir settings location at once.
#[test]
fn pack_confirm_queues_one_job_and_saves_the_level_when_it_changed() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.left.focus_name("a.txt");

    state.dispatch(Command::Pack);
    if let Some(Dialog::Pack { level, .. }) = &mut state.dialog {
        *level = 9;
    }

    state.confirm_dialog();

    assert_eq!(state.dialog, None);
    assert_eq!(state.ops.queued.len(), 1);
    let (_, meta) = &state.ops.queued[0];
    assert_eq!(meta.kind, OpKind::Pack);
    assert_eq!(meta.sources, vec![left_dir.path().join("a.txt")]);
    assert_eq!(meta.destination, Some(right_dir.path().join("a.zip")));
    assert_eq!(state.settings.pack.level, 9);
    match settings::load_from(&loc.file()) {
        LoadOutcome::Loaded(saved) => assert_eq!(saved.pack.level, 9),
        other => panic!("expected the settings file to load back, got {other:?}"),
    }
}

/// F45.12: OK with the level left exactly as it was loaded (the default, 6)
/// must not write anything to disk at all, even with a configured settings
/// location.
#[test]
fn pack_confirm_does_not_save_the_level_when_it_is_unchanged() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.left.focus_name("a.txt");
    assert_eq!(state.settings.pack.level, 6, "sanity: the default level");

    state.dispatch(Command::Pack);
    state.confirm_dialog();

    assert_eq!(state.dialog, None);
    assert_eq!(state.ops.queued.len(), 1);
    assert!(
        !loc.file().exists(),
        "an unchanged level must not be written to disk (F45.12)"
    );
}

/// F45.12/F6.9: no settings location at all means a changed level still
/// applies for the rest of the session, with no save attempted and - Q151's
/// precedent - no Error dialog either.
#[test]
fn pack_confirm_with_no_settings_location_applies_the_level_and_stays_silent() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    assert!(
        state.settings_location.is_none(),
        "sanity: no settings location configured"
    );
    state.left.focus_name("a.txt");

    state.dispatch(Command::Pack);
    if let Some(Dialog::Pack { level, .. }) = &mut state.dialog {
        *level = 3;
    }

    state.confirm_dialog();

    assert_eq!(
        state.dialog, None,
        "a successful confirm must close the dialog with no Error dialog, \
         even with no settings location to save to"
    );
    assert_eq!(state.ops.queued.len(), 1);
    assert_eq!(
        state.settings.pack.level, 3,
        "the level still applies for the rest of the session"
    );
}

/// F45.4/F45.12: Cancel never stores the level, even after it was changed in
/// the (still open) dialog.
#[test]
fn pack_cancel_saves_nothing() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let settings_dir = tempfile::tempdir().expect("tempdir");
    let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
    state.settings_location = Some(loc.clone());
    state.left.focus_name("a.txt");

    state.dispatch(Command::Pack);
    if let Some(Dialog::Pack { level, .. }) = &mut state.dialog {
        *level = 9;
    }

    state.cancel_dialog();

    assert_eq!(state.dialog, None);
    assert_eq!(
        state.settings.pack.level, 6,
        "Cancel never stores the level (F45.12)"
    );
    assert!(state.ops.queued.is_empty());
    assert!(!loc.file().exists());
}

/// F45.11: once the real job finishes cleanly, both panels refresh, the new
/// zip file is listed, and the packed source's mark is cleared.
#[test]
fn pack_job_finish_refreshes_both_panels_lists_the_new_file_and_clears_the_mark() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    mark_row(&mut state, Side::Left, "a.txt");

    state.dispatch(Command::Pack);
    assert!(matches!(state.dialog, Some(Dialog::Pack { .. })));

    state.confirm_dialog();
    assert_eq!(state.dialog, None);
    assert_eq!(state.ops.queued.len(), 1);

    wait_for_job_to_finish(&mut state, Duration::from_secs(10));

    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded");
    assert_eq!(finished.kind, OpKind::Pack);
    assert!(
        finished.outcome.errors.is_empty(),
        "{:?}",
        finished.outcome.errors
    );
    assert_eq!(
        finished.outcome.completed,
        vec![left_dir.path().join("a.txt")]
    );

    assert!(right_dir.path().join("a.zip").is_file());
    assert!(names_of(&state, Side::Right).contains(&"a.zip".to_string()));

    assert!(!state.left.is_marked(row_named(&state, Side::Left, "a.txt")));
}

/// F45.10/F45.11: a per-item error (a source locked against reading) leaves
/// that source marked afterward, while a source packed without error under
/// the same job still has its mark cleared - F45.11's "only the sources that
/// were packed without any error under them" rule, both ways in one job.
#[cfg(windows)]
#[test]
fn pack_job_finish_with_a_per_item_error_keeps_only_that_source_marked() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let locked_path = left_dir.path().join("a.txt");
    mark_row(&mut state, Side::Left, "a.txt");
    mark_row(&mut state, Side::Left, "b.txt");

    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&locked_path)
        .expect("lock a.txt with no shared read access");

    state.dispatch(Command::Pack);
    let expected_name = format!(
        "{}.zip",
        left_dir
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
    );
    state.confirm_dialog();
    assert_eq!(state.dialog, None);
    assert_eq!(state.ops.queued.len(), 1);

    wait_for_job_to_finish(&mut state, Duration::from_secs(10));

    let finished = state
        .ops
        .finished
        .as_ref()
        .expect("a finished summary must be recorded");
    assert_eq!(finished.kind, OpKind::Pack);
    assert_eq!(
        finished.outcome.errors.len(),
        1,
        "{:?}",
        finished.outcome.errors
    );
    assert_eq!(finished.outcome.errors[0].0, locked_path);
    assert_eq!(
        finished.outcome.completed,
        vec![left_dir.path().join("b.txt")]
    );

    drop(_locked);

    assert!(
        state.left.is_marked(row_named(&state, Side::Left, "a.txt")),
        "a source with an error under it stays marked (F45.11)"
    );
    assert!(
        !state.left.is_marked(row_named(&state, Side::Left, "b.txt")),
        "a source packed without error has its mark cleared (F45.11)"
    );
    assert!(names_of(&state, Side::Right).contains(&expected_name));
}

// ---- T235 independent verification (beyond the two review rounds) --------
//
// Whether Alt+F5 itself still gives `None` in `ui::keys::map_key` (the
// "no other UI entry point is wired yet" half of this check) is covered as
// a `map_key` unit test right next to its existing Alt-key table, in
// `src/ui/keys.rs` (`alt_f5_does_not_map_to_pack_yet`) - not here, since
// this file doesn't otherwise import `map_key`/`Key`/`Modifiers` and every
// other `map_key` assertion already lives there. A read through `src/` for
// any other `Dialog::Pack { .. }` construction site (`app.rs`'s own
// `Command::Pack` dispatch arm is the only one) and any other `show`/dialog
// wiring confirms there is no second path to it either.

/// Independent verification: `confirm_dialog`'s `Dialog::Pack` arm is reached
/// through `AppState::dispatch`'s own top-of-function guard
/// (`if self.dialog.is_some() { return; }`), the same guard every other
/// command goes through - so a second `dispatch(Command::Pack)` while a
/// `Dialog::Pack` is already open is a plain no-op, not a `replace_dialog`
/// call with fresh fields. The first dialog's exact fields (including its
/// `sources`) survive untouched.
#[test]
fn pack_dispatch_while_a_pack_dialog_is_already_open_does_nothing() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.left.focus_name("a.txt");
    state.dispatch(Command::Pack);
    let first = match &state.dialog {
        Some(Dialog::Pack { .. }) => state.dialog.clone(),
        other => panic!("expected Dialog::Pack, got {other:?}"),
    };

    // Change what the active panel would build a *second* `Dialog::Pack`
    // from, so a replace (if it happened) would be observably different
    // from the first dialog.
    mark_row(&mut state, Side::Left, "b.txt");
    state.dispatch(Command::Pack);

    assert_eq!(
        state.dialog, first,
        "a second Command::Pack while Dialog::Pack is open must change \
         nothing at all - AppState::dispatch's own guard returns before \
         Command::Pack's arm (or replace_dialog) ever runs"
    );
    match &state.dialog {
        Some(Dialog::Pack { sources, .. }) => {
            assert_eq!(
                sources,
                &vec![left_dir.path().join("a.txt")],
                "still the first dialog's sources, not a fresh snapshot \
                 that would include the newly-marked b.txt"
            );
        }
        other => panic!("expected Dialog::Pack, got {other:?}"),
    }
}

/// Independent verification (F45.12/F6.9's "a failed save ... is silent"):
/// the already-tested "no settings location at all" case isn't the only way
/// a save can fail. A settings-folder path that is blocked by a regular file
/// sitting exactly where `settings::save_to` needs to create a directory -
/// the same failure-injection idea `f17_7_a_settings_save_failure_never_
/// blocks_the_close` uses - makes the save genuinely fail for an unrelated
/// OS reason, and `save_pack_level` must still be silent: no panic, no Error
/// dialog, the level still applies for the session, and the Pack job itself
/// still queues.
#[test]
fn pack_confirm_with_an_unwritable_settings_folder_stays_silent_and_still_queues_the_job() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let outer = tempfile::tempdir().expect("tempdir");
    let blocked_folder = outer.path().join("settings_folder");
    std::fs::write(&blocked_folder, b"not a directory").expect("create blocking file");
    let loc = SettingsLocation::in_app_dir(blocked_folder.clone());
    state.settings_location = Some(loc.clone());
    state.left.focus_name("a.txt");

    state.dispatch(Command::Pack);
    if let Some(Dialog::Pack { level, .. }) = &mut state.dialog {
        *level = 9;
    }

    state.confirm_dialog();

    // Prove the save genuinely failed for the OS reason this test injects,
    // not just that nothing was written because of some other bug.
    assert!(
        blocked_folder.is_file(),
        "sanity: the blocking file must still be a plain file"
    );
    assert!(
        !loc.file().exists(),
        "the save must have genuinely failed - no settings.toml should \
         exist under the blocked folder"
    );
    assert_eq!(
        state.dialog, None,
        "a save failure must never keep the dialog open or show an Error \
         dialog (Q151's precedent)"
    );
    assert_eq!(
        state.settings.pack.level, 9,
        "the level still applies for the rest of the session even though \
         the save failed"
    );
    assert_eq!(
        state.ops.queued.len(),
        1,
        "the Pack job must still queue even though the level save failed"
    );
}

/// Independent verification (F45.5's doc comment: "`name` is intentionally
/// *not* re-read against the inactive panel's current path"): `sources` is
/// captured once, in the dialog, when `Command::Pack` is dispatched.
/// Marks on the active panel changing afterward - the only way this could
/// happen is a direct call to `PanelState::toggle_mark`, since `AppState::
/// dispatch`'s own guard (proved above) blocks every normal command path
/// while a modal dialog is open - must never leak into the sources the job
/// actually runs with: `submit_job`'s `JobMeta::sources` must be exactly
/// what the dialog showed when it was confirmed, same paths, same order.
#[test]
fn pack_confirm_submits_the_sources_captured_at_dialog_open_even_if_marks_change_mid_dialog() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    mark_row(&mut state, Side::Left, "a.txt");
    mark_row(&mut state, Side::Left, "b.txt");

    state.dispatch(Command::Pack);
    let dialog_sources = match &state.dialog {
        Some(Dialog::Pack { sources, .. }) => sources.clone(),
        other => panic!("expected Dialog::Pack, got {other:?}"),
    };
    assert_eq!(
        dialog_sources,
        vec![left_dir.path().join("a.txt"), left_dir.path().join("b.txt")]
    );

    // Simulate marks changing while the dialog is open - unreachable through
    // any normal command while a modal dialog is up, but reachable by
    // calling `PanelState::toggle_mark` directly, exactly as `mark_row`'s own
    // helper does under the hood, just without going through `dispatch`'s
    // guard.
    state.left.cursor = row_named(&state, Side::Left, "a.txt");
    state.left.toggle_mark(); // unmarks a.txt
    state.left.cursor = row_named(&state, Side::Left, "c.txt");
    state.left.toggle_mark(); // marks c.txt instead
    assert!(
        !state.left.is_marked(row_named(&state, Side::Left, "a.txt")),
        "sanity: a.txt is now unmarked"
    );
    assert!(
        state.left.is_marked(row_named(&state, Side::Left, "c.txt")),
        "sanity: c.txt is now marked instead"
    );

    state.confirm_dialog();

    assert_eq!(state.dialog, None);
    assert_eq!(state.ops.queued.len(), 1);
    let (_, meta) = &state.ops.queued[0];
    assert_eq!(meta.kind, OpKind::Pack);
    assert_eq!(
        meta.sources, dialog_sources,
        "JobMeta::sources must be exactly what the dialog showed when \
         confirmed (a.txt, b.txt), never re-snapshotted against the marks \
         that changed mid-dialog (which would have given b.txt, c.txt)"
    );
    let expected_name = format!(
        "{}.zip",
        left_dir
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
    );
    assert_eq!(meta.destination, Some(right_dir.path().join(expected_name)));
}

// ---- T241 (F46): AppState::context_click/context_menu_finished/
// context_menu_failed/main_window_focus_regained ---------------------------

/// F46.2/F46.10's ordered steps, on an unmarked row of the panel that was
/// *not* active: the panel becomes active, the cursor moves to the clicked
/// row, marks on both panels are untouched, an open quick search closes, a
/// running Shift sweep ends, and `pending_context_menu` holds F46.3's
/// request with the right `folder`, `folder_shown`, `extended` and
/// `client_pos`.
#[test]
fn context_click_row_unmarked_is_f46_2_plus_builds_the_request() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    assert_eq!(state.active, Side::Left, "sanity: left starts active");
    let a_row = row_named(&state, Side::Left, "a.txt");

    // A running Shift sweep on the (still active) left panel.
    state.left.cursor = a_row;
    state.dispatch(Command::SelectDown);
    assert!(state.left.is_marked(a_row), "sanity: sweep marked a.txt");

    // An open quick search (always about the active panel, F8) - set
    // directly rather than through `dispatch(QuickSearchType)`, which would
    // itself have already ended the sweep above (5.2's dispatch-order rule),
    // leaving nothing for `context_click` itself to prove it ends.
    state.search = Some(QuickSearch {
        query: "a".to_string(),
        status: SearchStatus::Found,
    });
    assert!(state.search.is_some(), "sanity: the search is open");

    let a_marked_before = state.left.is_marked(a_row);
    let y_row = row_named(&state, Side::Right, "y.txt");
    assert!(
        state.pending_context_menu.is_none(),
        "sanity: nothing pending before the click"
    );

    state.context_click(Side::Right, ContextTarget::Row(y_row), true, (12.0, 34.0));

    assert_eq!(
        state.active,
        Side::Right,
        "F46.2: a right-click activates the clicked panel like a plain click"
    );
    assert_eq!(state.right.cursor, y_row, "F46.2: the cursor moves to it");
    assert!(
        state.search.is_none(),
        "F46.2: a mouse action on a panel closes the quick search"
    );
    assert_eq!(
        state.left.is_marked(a_row),
        a_marked_before,
        "F46.2: marks never change from a right-click"
    );
    assert!(!state.right.is_marked(y_row), "sanity: y.txt is unmarked");

    // The sweep must have ended: a fresh SelectDown on the left panel
    // recomputes `s` instead of reusing the one the sweep above started
    // with (the same proof `click_row_ends_the_shift_sweep_so_the_next_
    // select_recomputes_s` uses).
    state.active = Side::Left;
    state.left.cursor = a_row;
    state.dispatch(Command::SelectDown);
    assert!(
        !state.left.is_marked(a_row),
        "F46.2: context_click must have ended the Shift sweep, so this \
         SelectDown recomputes s fresh (row a_row is marked, so s = false)"
    );

    match &state.pending_context_menu {
        Some(req) => {
            assert_eq!(req.side, Side::Right);
            assert_eq!(req.folder, right_dir.path());
            assert_eq!(req.folder_shown, state.display_path(right_dir.path()));
            assert_eq!(
                req.names,
                vec!["y.txt".to_string()],
                "F46.3: just the clicked row"
            );
            assert!(!req.single_dir);
            assert!(req.extended, "Shift was held at the right-click");
            assert_eq!(req.client_pos, (12.0, 34.0));
        }
        other => panic!("expected pending_context_menu to be Some, got {other:?}"),
    }
}

/// F46.3/Q264's ordering rule, re-proved through `context_click` itself with
/// four marked rows rather than two. T240's own tests already pin
/// `menu_items`'s "clicked row first, then the rest in shown order" rule
/// directly, and a two-element example cannot tell "the clicked row moved to
/// front" apart from "the list was simply reversed" - exactly the ambiguity
/// T240's own review called out for `menu_items`. This proves
/// `AppState::context_click` hands `menu_items`'s result through unchanged
/// (no reordering or truncation introduced at this layer), with the clicked
/// row (`s.txt`) the *last* row in shown order, not the first.
#[test]
fn context_click_on_a_marked_row_last_in_shown_order_passes_menu_items_order_through_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["p.txt", "q.txt", "r.txt", "s.txt"] {
        File::create(dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    assert_eq!(
        names_of(&state, Side::Left),
        ["..", "p.txt", "q.txt", "r.txt", "s.txt"],
        "sanity: shown order"
    );
    for name in ["p.txt", "q.txt", "r.txt", "s.txt"] {
        let idx = row_named(&state, Side::Left, name);
        state.left.toggle_mark_at(idx);
    }
    let s_row = row_named(&state, Side::Left, "s.txt");
    assert_eq!(
        s_row,
        state.left.entries.len() - 1,
        "sanity: s.txt is the last row in shown order"
    );

    state.context_click(Side::Left, ContextTarget::Row(s_row), false, (0.0, 0.0));

    match &state.pending_context_menu {
        Some(req) => assert_eq!(
            req.names,
            vec![
                "s.txt".to_string(),
                "p.txt".to_string(),
                "q.txt".to_string(),
                "r.txt".to_string()
            ],
            "the clicked row (last in shown order) goes first, then the rest in \
             shown order, unchanged by AppState::context_click"
        ),
        other => panic!("expected pending_context_menu to be Some, got {other:?}"),
    }
}

/// Two right-clicks in a row, before anything consumes `pending_context_
/// menu` (nothing does yet - that is a later task): the second
/// `context_click` call must replace the pending request outright, not
/// merge with, leave stale alongside, or get dropped under, the first one.
#[test]
fn context_click_twice_before_anything_consumes_it_replaces_the_pending_request() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    let x_row = row_named(&state, Side::Right, "x.txt");
    let y_row = row_named(&state, Side::Right, "y.txt");

    state.context_click(Side::Right, ContextTarget::Row(x_row), false, (1.0, 2.0));
    match &state.pending_context_menu {
        Some(req) => assert_eq!(
            req.names,
            vec!["x.txt".to_string()],
            "sanity: the first click"
        ),
        other => {
            panic!("expected pending_context_menu to be Some after the first click, got {other:?}")
        }
    }

    state.context_click(Side::Right, ContextTarget::Row(y_row), true, (3.0, 4.0));

    match &state.pending_context_menu {
        Some(req) => {
            assert_eq!(
                req.names,
                vec!["y.txt".to_string()],
                "the second click's request must win outright, with no trace of the first"
            );
            assert!(
                req.extended,
                "the second click's own `extended` flag, not the first's"
            );
            assert_eq!(
                req.client_pos,
                (3.0, 4.0),
                "the second click's own client_pos"
            );
            assert_eq!(req.folder, right_dir.path());
        }
        other => {
            panic!("expected pending_context_menu to be Some after the second click, got {other:?}")
        }
    }
    assert_eq!(
        state.right.cursor, y_row,
        "the cursor follows the second click, not the first"
    );
}

/// F46.3's example: marking `x.txt` and `y.txt`, then right-clicking the
/// marked `y.txt`, gives the request `["y.txt", "x.txt"]` - the clicked row
/// first, the rest in the panel's shown order. The marks stay untouched.
#[test]
fn context_click_on_a_marked_row_puts_the_clicked_row_first() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let x_row = row_named(&state, Side::Right, "x.txt");
    let y_row = row_named(&state, Side::Right, "y.txt");
    state.right.toggle_mark_at(x_row);
    state.right.toggle_mark_at(y_row);
    assert!(
        state.pending_context_menu.is_none(),
        "sanity: nothing pending before the click"
    );

    state.context_click(Side::Right, ContextTarget::Row(y_row), false, (0.0, 0.0));

    assert!(state.right.is_marked(x_row));
    assert!(state.right.is_marked(y_row));
    match &state.pending_context_menu {
        Some(req) => assert_eq!(
            req.names,
            vec!["y.txt".to_string(), "x.txt".to_string()],
            "F46.3: the clicked row goes first, then the rest in shown order"
        ),
        other => panic!("expected pending_context_menu to be Some, got {other:?}"),
    }
}

/// F46.1/F46.4: a right-click on the panel's empty area (`Background`)
/// activates the panel like any click but, unlike a row, does not move the
/// cursor, and the request's `names` is empty (the background menu).
#[test]
fn context_click_background_does_not_move_the_cursor_and_gives_an_empty_request() {
    let (_left_dir, right_dir, mut state) = two_panel_state();
    state.right.cursor = 1;

    state.context_click(Side::Right, ContextTarget::Background, false, (5.0, 6.0));

    assert_eq!(state.active, Side::Right);
    assert_eq!(
        state.right.cursor, 1,
        "F46.2: the empty area never moves the cursor"
    );
    match &state.pending_context_menu {
        Some(req) => {
            assert!(req.names.is_empty());
            assert!(!req.single_dir);
            assert_eq!(req.folder, right_dir.path());
        }
        other => panic!("expected pending_context_menu to be Some, got {other:?}"),
    }
}

/// Q265: right-clicking `[..]` moves the cursor there (like any row) but
/// still gives the background menu of the panel's own folder (empty
/// `names`), not the parent's.
#[test]
fn context_click_on_dot_dot_moves_the_cursor_and_gives_a_background_request() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().join("sub")).expect("open sub");
    let parent_idx = row_named(&state, Side::Left, "..");

    state.context_click(
        Side::Left,
        ContextTarget::Row(parent_idx),
        false,
        (0.0, 0.0),
    );

    assert_eq!(state.left.cursor, parent_idx);
    match &state.pending_context_menu {
        Some(req) => {
            assert!(req.names.is_empty());
            assert_eq!(
                req.folder,
                left_dir.path().join("sub"),
                "Q265: the background menu is for the panel's own folder, not the parent"
            );
        }
        other => panic!("expected pending_context_menu to be Some, got {other:?}"),
    }
}

/// F46.10: a modal dialog already open means nothing happens at all, not
/// even F46.2's activate/cursor-move.
#[test]
fn context_click_while_a_dialog_is_open_changes_nothing() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::Error {
        message: "boom".to_string(),
    });
    let left_cursor_before = state.left.cursor;
    let right_cursor_before = state.right.cursor;
    let active_before = state.active;

    state.context_click(Side::Right, ContextTarget::Row(1), false, (0.0, 0.0));
    state.context_click(Side::Right, ContextTarget::Background, false, (0.0, 0.0));

    assert_eq!(state.active, active_before);
    assert_eq!(state.left.cursor, left_cursor_before);
    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(state.pending_context_menu.is_none());
}

/// Q274: the drive menu, the bookmark popup, the history popup or the path
/// field in edit mode all suppress a context-click entirely - no request,
/// and no F46.2 cursor move either (their own click-outside handling is
/// untouched).
#[test]
fn context_click_is_a_noop_while_the_drive_menu_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::DriveMenu(Side::Left));
    assert!(state.drive_menu.is_some(), "sanity");
    let right_cursor_before = state.right.cursor;

    state.context_click(Side::Right, ContextTarget::Row(1), false, (0.0, 0.0));

    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(state.pending_context_menu.is_none());
    assert!(state.drive_menu.is_some(), "the popup itself is untouched");
}

#[test]
fn context_click_is_a_noop_while_the_bookmark_menu_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::BookmarkMenu);
    assert!(state.bookmark_menu.is_some(), "sanity");
    let right_cursor_before = state.right.cursor;

    state.context_click(Side::Right, ContextTarget::Row(1), false, (0.0, 0.0));

    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(state.pending_context_menu.is_none());
    assert!(state.bookmark_menu.is_some());
}

#[test]
fn context_click_is_a_noop_while_the_history_menu_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::HistoryMenu);
    assert!(state.history_menu.is_some(), "sanity");
    let right_cursor_before = state.right.cursor;

    state.context_click(Side::Right, ContextTarget::Row(1), false, (0.0, 0.0));

    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(state.pending_context_menu.is_none());
    assert!(state.history_menu.is_some());
}

#[test]
fn context_click_is_a_noop_while_the_path_field_is_in_edit_mode() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.begin_path_edit(Side::Left);
    assert!(state.path_edit.is_some(), "sanity");
    let right_cursor_before = state.right.cursor;

    state.context_click(Side::Right, ContextTarget::Row(1), false, (0.0, 0.0));

    assert_eq!(state.right.cursor, right_cursor_before);
    assert!(state.pending_context_menu.is_none());
    assert!(state.path_edit.is_some());
}

/// F46.10: inside an archive panel, F46.2 (activate + cursor move) still
/// happens, but no request is made - an archive member has no Windows path
/// the shell can parse.
#[test]
fn context_click_in_an_archive_panel_does_f46_2_but_makes_no_request() {
    let (_left_dir, _right_dir, mut state, count, _zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    assert!(state.left.archive.is_some(), "sanity");
    let row = row_named(&state, Side::Left, "readme.txt");
    let cursor_before = state.left.cursor;
    assert_ne!(
        cursor_before, row,
        "sanity: the cursor must actually move for the assertion below to prove F46.2 ran"
    );

    state.context_click(Side::Left, ContextTarget::Row(row), false, (0.0, 0.0));

    assert_eq!(state.left.cursor, row, "F46.2 still happens");
    assert!(state.pending_context_menu.is_none());
}

/// F46.10: a share list (F23.14) gets F46.2 but no request either - a
/// share's menu (map a drive, disconnect) is outside F23's scope.
#[test]
fn context_click_on_a_share_list_does_f46_2_but_makes_no_request() {
    let mut net = net_rig(None, false);
    net.state
        .open_typed_path(Side::Left, r"\\srv")
        .expect("a bare server name must be accepted");
    await_result(&mut net, 1);
    assert_eq!(
        names_of(&net.state, Side::Left),
        ["Music", "private", "share"]
    );
    let row = row_named(&net.state, Side::Left, "share");
    let cursor_before = net.state.left.cursor;
    assert_ne!(
        cursor_before, row,
        "sanity: the cursor must actually move for the assertion below to prove F46.2 ran"
    );

    net.state
        .context_click(Side::Left, ContextTarget::Row(row), false, (0.0, 0.0));

    assert_eq!(net.state.left.cursor, row, "F46.2 still happens");
    assert!(net.state.pending_context_menu.is_none());
}

/// F46.8: as soon as `Invoked` is reported, both panels (here, both showing
/// the same folder) are re-read at once, marks are kept, and the refresh
/// happens exactly once more, the next time `main_window_focus_regained` is
/// called - never again after that until another entry runs.
#[test]
fn context_menu_finished_invoked_refreshes_both_panels_then_focus_regained_refreshes_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("keep.txt"), b"keep").expect("write keep.txt");
    let left = PanelState::open(dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    let keep_idx = row_named(&state, Side::Left, "keep.txt");
    state.left.toggle_mark_at(keep_idx);
    assert!(state.left.is_marked(keep_idx), "sanity");

    let req = MenuRequest {
        side: Side::Left,
        folder: dir.path().to_path_buf(),
        folder_shown: state.display_path(dir.path()),
        names: Vec::new(),
        single_dir: false,
        extended: false,
        client_pos: (0.0, 0.0),
    };

    std::fs::write(dir.path().join("one.txt"), b"1").expect("write one.txt");
    state.context_menu_finished(&req, MenuOutcome::Invoked);

    assert!(
        names_of(&state, Side::Left).contains(&"one.txt".to_string()),
        "F46.8: the left panel is re-read at once"
    );
    assert!(
        names_of(&state, Side::Right).contains(&"one.txt".to_string()),
        "F46.8: both panels are re-read when both show the folder"
    );
    assert!(
        state
            .left
            .is_marked(row_named(&state, Side::Left, "keep.txt")),
        "F46.8: no mark is cleared, unlike after one of this app's own jobs"
    );

    // One more re-read is still owed, the next time the window regains
    // focus - a file created before that call must appear.
    std::fs::write(dir.path().join("two.txt"), b"2").expect("write two.txt");
    state.main_window_focus_regained();
    assert!(
        names_of(&state, Side::Left).contains(&"two.txt".to_string()),
        "the first focus-regained call still owes one re-read"
    );

    // That was the one re-read `Invoked` owed; a second focus-regained call
    // must do nothing, so a file created before it must not appear.
    std::fs::write(dir.path().join("three.txt"), b"3").expect("write three.txt");
    state.main_window_focus_regained();
    assert!(
        !names_of(&state, Side::Left).contains(&"three.txt".to_string()),
        "a second focus-regained call must not refresh again"
    );
}

/// F46.7: `Dismissed` does nothing at all - no refresh, so a file created in
/// the meantime must not appear.
#[test]
fn context_menu_finished_dismissed_does_not_refresh() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let req = MenuRequest {
        side: Side::Left,
        folder: state.left.path.clone(),
        folder_shown: state.display_path(&state.left.path.clone()),
        names: Vec::new(),
        single_dir: false,
        extended: false,
        client_pos: (0.0, 0.0),
    };
    let new_file = state.left.path.join("new.txt");
    std::fs::write(&new_file, b"new").expect("write new.txt");

    state.context_menu_finished(&req, MenuOutcome::Dismissed);

    assert!(
        !names_of(&state, Side::Left).contains(&"new.txt".to_string()),
        "Dismissed must not refresh the panel"
    );
}

/// F46.9: `OpenFolder` on a `single_dir` request opens that folder in the
/// panel, exactly as `double_click_row`/Enter would.
#[test]
fn context_menu_finished_open_folder_opens_it_in_the_panel() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let req = MenuRequest {
        side: Side::Left,
        folder: left_dir.path().to_path_buf(),
        folder_shown: state.display_path(left_dir.path()),
        names: vec!["sub".to_string()],
        single_dir: true,
        extended: false,
        client_pos: (0.0, 0.0),
    };

    state.context_menu_finished(&req, MenuOutcome::OpenFolder);

    assert_eq!(state.left.path, left_dir.path().join("sub"));
}

/// F46.10's "the panel moved to another folder... between the right-click
/// and the moment the menu would appear" rule, checked again here at
/// `context_menu_finished` time: the panel navigated elsewhere before the
/// outcome came back, so `OpenFolder` must do nothing.
#[test]
fn context_menu_finished_open_folder_does_nothing_after_the_panel_navigated_elsewhere() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    let req = MenuRequest {
        side: Side::Left,
        folder: left_dir.path().to_path_buf(),
        folder_shown: state.display_path(left_dir.path()),
        names: vec!["sub".to_string()],
        single_dir: true,
        extended: false,
        client_pos: (0.0, 0.0),
    };
    // The panel moved to a different folder in the meantime.
    state.left = PanelState::open(right_dir.path().to_path_buf()).expect("open elsewhere");

    state.context_menu_finished(&req, MenuOutcome::OpenFolder);

    assert_eq!(
        state.left.path,
        right_dir.path(),
        "OpenFolder must do nothing once the panel is no longer at req.folder"
    );
}

/// The companion case: the panel is still at `req.folder`, but `sub` was
/// renamed away (or removed) in the meantime, so it is no longer among the
/// panel's current entries - `OpenFolder` must do nothing rather than panic
/// or open something else.
#[test]
fn context_menu_finished_open_folder_does_nothing_after_the_name_is_renamed_away() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen");
    let req = MenuRequest {
        side: Side::Left,
        folder: left_dir.path().to_path_buf(),
        folder_shown: state.display_path(left_dir.path()),
        names: vec!["sub".to_string()],
        single_dir: true,
        extended: false,
        client_pos: (0.0, 0.0),
    };
    // `sub` is renamed away and the panel is refreshed, as if that had
    // happened between the right-click and now - the panel is still at
    // `req.folder`, but its current entries no longer include "sub".
    std::fs::rename(left_dir.path().join("sub"), left_dir.path().join("sub2")).expect("rename");
    state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen after rename");
    let path_before = state.left.path.clone();
    let cursor_before = state.left.cursor;

    state.context_menu_finished(&req, MenuOutcome::OpenFolder);

    assert_eq!(state.left.path, path_before, "nothing must happen");
    assert_eq!(state.left.cursor, cursor_before);
}

/// F46.11's exact wording, spelled out literally like `drag_out_failed_
/// shows_f39_9_exact_wording` does for F39.9, so a template typo in the
/// implementation could not cancel out against the test.
#[test]
fn context_menu_failed_shows_f46_11_exact_wording() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();

    state.context_menu_failed(ShellMenuError {
        path: r"D:\a\x.txt".to_string(),
        reason: "Access is denied.".to_string(),
    });

    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                r#"Cannot show the context menu for "D:\a\x.txt": Access is denied."#
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

// ---- T249 (F49): the `AppState` side of Num+/Num- - `Command::MarkGroup`/
// `Command::UnmarkGroup`'s dispatch (F49.2, F49.6's share-list/archive
// treatment), `Dialog::MarkGroup`'s confirm (F49.6, F49.7) and cancel. The
// keys themselves (Num+/Num-) are not mapped until T250, so every test below
// builds the `Command` by hand and drives the dialog directly
// (`state.dialog`/`confirm_dialog`/`cancel_dialog`), exactly as this file's
// header doc comment already does for every other `Command`. ----

/// F49.8's fixture: the left panel active, showing rows `0:[..] 1:[docs]
/// 2:a.txt 3:b.jpg 4:c.JPG 5:d.png 6:e 7:photo[1].jpg`, the cursor on row 2,
/// no marks.
fn f49_example_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("docs")).expect("mkdir docs");
    for name in ["a.txt", "b.jpg", "c.JPG", "d.png", "e", "photo[1].jpg"] {
        File::create(left_dir.path().join(name)).expect("create file");
    }
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in ["p", "q"] {
        File::create(right_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.left.cursor = 2;
    assert_eq!(
        state
            .left
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "..",
            "docs",
            "a.txt",
            "b.jpg",
            "c.JPG",
            "d.png",
            "e",
            "photo[1].jpg"
        ],
        "sanity: fixture must match F49.8's row layout exactly"
    );
    (left_dir, right_dir, state)
}

/// F49.7: before any OK, `Command::MarkGroup` opens the dialog prefilled
/// with `*.*`, selected (the selection itself is UI, T250's job - this only
/// checks the text).
#[test]
fn mark_group_opens_with_the_default_prefill_before_any_ok() {
    let (_left, _right, mut state) = f49_example_state();

    state.dispatch(Command::MarkGroup);

    match &state.dialog {
        Some(Dialog::MarkGroup { mark, text }) => {
            assert!(*mark, "Num+ opens the Mark dialog");
            assert_eq!(text, "*.*");
        }
        other => panic!("expected Dialog::MarkGroup, got {other:?}"),
    }
}

/// F49.7: the same default prefill, shared by `Command::UnmarkGroup`.
#[test]
fn unmark_group_opens_with_the_same_default_prefill() {
    let (_left, _right, mut state) = f49_example_state();

    state.dispatch(Command::UnmarkGroup);

    match &state.dialog {
        Some(Dialog::MarkGroup { mark, text }) => {
            assert!(!*mark, "Num- opens the Unmark dialog");
            assert_eq!(text, "*.*");
        }
        other => panic!("expected Dialog::MarkGroup, got {other:?}"),
    }
}

/// F49.8, example 1: Num+, typing `*.jpg` and confirming marks `b.jpg`,
/// `c.JPG` and `photo[1].jpg`, leaves everything else (including both
/// cursors) unchanged, and closes the dialog.
#[test]
fn f49_8_example_1_mark_by_extension_is_case_insensitive() {
    let (_left, _right, mut state) = f49_example_state();
    let right_cursor_before = state.right.cursor;

    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.jpg".to_string();
    }
    state.confirm_dialog();

    assert!(state.dialog.is_none());
    for row in [0, 1, 2, 5, 6] {
        assert!(!state.left.is_marked(row), "row {row} must stay unmarked");
    }
    assert!(state.left.is_marked(3), "b.jpg");
    assert!(state.left.is_marked(4), "c.JPG, matched case-insensitively");
    assert!(state.left.is_marked(7), "photo[1].jpg");
    assert_eq!(state.left.cursor, 2, "the cursor never moves");
    assert_eq!(state.right.cursor, right_cursor_before);
    assert_eq!(
        state.right.summary().marked_files + state.right.summary().marked_dirs,
        0,
        "the inactive panel's marks are never touched"
    );
}

/// F49.8, example 2: `*.jpg;*.png` adds `d.png` to the previous example's
/// set.
#[test]
fn f49_8_example_2_two_masks_joined_by_semicolon() {
    let (_left, _right, mut state) = f49_example_state();

    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.jpg;*.png".to_string();
    }
    state.confirm_dialog();

    for row in [3, 4, 5, 7] {
        assert!(state.left.is_marked(row), "row {row} must be marked");
    }
    for row in [0, 1, 2, 6] {
        assert!(!state.left.is_marked(row), "row {row} must stay unmarked");
    }
}

/// F49.8, example 3: the same four, with stray whitespace and an empty
/// middle part (` *.png ; ; *.JPG `).
#[test]
fn f49_8_example_3_masks_with_whitespace_and_an_empty_part() {
    let (_left, _right, mut state) = f49_example_state();

    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = " *.png ; ; *.JPG ".to_string();
    }
    state.confirm_dialog();

    for row in [3, 4, 5, 7] {
        assert!(state.left.is_marked(row), "row {row} must be marked");
    }
    for row in [0, 1, 2, 6] {
        assert!(!state.left.is_marked(row), "row {row} must stay unmarked");
    }
}

/// F49.8, example 4: `*.*` (and, separately, `*`) marks every file,
/// including the extension-less `e`, but never `[docs]` or `[..]`.
#[test]
fn f49_8_example_4_star_dot_star_and_bare_star_mark_every_file_but_not_docs() {
    for mask in ["*.*", "*"] {
        let (_left, _right, mut state) = f49_example_state();

        state.dispatch(Command::MarkGroup);
        if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
            *text = mask.to_string();
        }
        state.confirm_dialog();

        for row in [2, 3, 4, 5, 6, 7] {
            assert!(
                state.left.is_marked(row),
                "mask {mask:?}: row {row} must be marked"
            );
        }
        assert!(!state.left.is_marked(0), "[..] is never marked");
        assert!(
            !state.left.is_marked(1),
            "mask {mask:?}: [docs] is never marked"
        );
    }
}

/// F49.8, example 5: `?.txt` matches only `a.txt`; `photo[1].jpg` (the
/// brackets are literal) matches only itself; `docs` matches nothing (a
/// folder is never considered, even though its name matches literally).
#[test]
fn f49_8_example_5_question_mark_literal_brackets_and_a_folder_name_mask() {
    for (mask, expect_marked, note) in [
        ("?.txt", vec![2], "?.txt matches only a.txt"),
        (
            "photo[1].jpg",
            vec![7],
            "the literal brackets match only themselves",
        ),
        ("docs", vec![], "docs never matches the folder [docs]"),
    ] {
        let (_left, _right, mut state) = f49_example_state();

        state.dispatch(Command::MarkGroup);
        if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
            *text = mask.to_string();
        }
        state.confirm_dialog();

        for row in 0..state.left.entries.len() {
            let should = expect_marked.contains(&row);
            assert_eq!(state.left.is_marked(row), should, "{note}: row {row}");
        }
    }
}

/// F49.8, example 6: after `*.jpg;*.png` was marked by Num+, Num- opens
/// prefilled with that exact text (F49.7's "the last OK'd text", shared
/// across commands); confirming `*.jpg` unmarks `b.jpg`/`c.JPG`/
/// `photo[1].jpg` but leaves `d.png` marked.
#[test]
fn f49_8_example_6_unmark_prefill_is_the_previous_oks_text_and_unmarks_only_the_new_mask() {
    let (_left, _right, mut state) = f49_example_state();
    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.jpg;*.png".to_string();
    }
    state.confirm_dialog();
    assert!(state.left.is_marked(5), "sanity: d.png got marked");

    state.dispatch(Command::UnmarkGroup);
    match &state.dialog {
        Some(Dialog::MarkGroup { mark, text }) => {
            assert!(!*mark);
            assert_eq!(
                text, "*.jpg;*.png",
                "F49.7: prefilled with the last OK'd text"
            );
        }
        other => panic!("expected Dialog::MarkGroup, got {other:?}"),
    }
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.jpg".to_string();
    }
    state.confirm_dialog();

    assert!(state.dialog.is_none());
    for row in [3, 4, 7] {
        assert!(!state.left.is_marked(row), "row {row} must be unmarked");
    }
    assert!(state.left.is_marked(5), "d.png stays marked");
}

/// F49.8, example 7: a folder marked by something else (Insert, F1.12) is
/// never touched by `*.*`'s Unmark, even though every file loses its mark.
#[test]
fn f49_8_example_7_unmark_star_dot_star_leaves_a_folder_mark_from_insert_untouched() {
    let (_left, _right, mut state) = f49_example_state();
    state.left.toggle_mark_at(1); // [docs], as if Insert had marked it
    state.left.toggle_mark_at(3); // b.jpg
    assert!(state.left.is_marked(1));
    assert!(state.left.is_marked(3));

    state.dispatch(Command::UnmarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.*".to_string();
    }
    state.confirm_dialog();

    assert!(
        state.left.is_marked(1),
        "F49.6: folders are never marked or unmarked by F49"
    );
    assert!(!state.left.is_marked(3), "every file lost its mark");
}

/// F49.8, example 8 / F49.4: an emptied field, or one that is only `;`,
/// leaves OK disabled - `confirm_dialog` must do nothing at all and leave
/// the dialog open.
#[test]
fn confirm_dialog_with_no_mask_left_leaves_the_dialog_open_and_changes_nothing() {
    for text in ["", "   ", ";", " ; ; "] {
        let (_left, _right, mut state) = f49_example_state();
        state.dispatch(Command::MarkGroup);
        if let Some(Dialog::MarkGroup { text: t, .. }) = &mut state.dialog {
            *t = text.to_string();
        }
        let last_mask_before = state.last_group_mask.clone();

        state.confirm_dialog();

        assert!(
            state.dialog.is_some(),
            "text {text:?}: OK must be a no-op while no mask is left"
        );
        for row in 0..state.left.entries.len() {
            assert!(!state.left.is_marked(row), "text {text:?}: row {row}");
        }
        assert_eq!(state.last_group_mask, last_mask_before);
    }
}

/// F49.8, example 9 / F49.4's Esc rule: Esc (`cancel_dialog`) after typing
/// `*.jpg` marks nothing and leaves `last_group_mask` alone, so the next
/// Num+ shows `*.*` again.
#[test]
fn f49_8_example_9_cancel_marks_nothing_and_does_not_change_the_remembered_mask() {
    let (_left, _right, mut state) = f49_example_state();
    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.jpg".to_string();
    }

    state.cancel_dialog();

    assert!(state.dialog.is_none());
    for row in 0..state.left.entries.len() {
        assert!(!state.left.is_marked(row), "row {row} must stay unmarked");
    }
    assert_eq!(
        state.last_group_mask, "*.*",
        "F49.7/F49.8: Cancel must not change the remembered mask"
    );

    state.dispatch(Command::MarkGroup);
    match &state.dialog {
        Some(Dialog::MarkGroup { text, .. }) => assert_eq!(text, "*.*"),
        other => panic!("expected Dialog::MarkGroup, got {other:?}"),
    }
}

/// F49.2: in a share list, neither `Command::MarkGroup` nor
/// `Command::UnmarkGroup` opens a dialog, and nothing else changes - the
/// same `is_blocked_in_share_list` guard F49.2 names explicitly.
#[test]
fn mark_and_unmark_group_do_nothing_in_a_share_list() {
    for cmd in [Command::MarkGroup, Command::UnmarkGroup] {
        let mut net = net_rig(None, false);
        net.state.command_line = r"cd \\srv".to_string();
        net.state.run_command_line(net.state.active);
        await_result(&mut net, 1);
        let names_before = names_of(&net.state, Side::Left);
        let cursor_before = net.state.left.cursor;

        net.state.dispatch(cmd);

        assert_eq!(net.state.dialog, None, "{cmd:?}: F49.2 must be silent");
        assert_eq!(names_of(&net.state, Side::Left), names_before);
        assert_eq!(net.state.left.cursor, cursor_before);
    }
}

/// F49.2/F40: archive panels are *not* refused - marking works there as
/// with Insert. Entering `pack.zip` and marking `*.txt` marks `readme.txt`.
#[test]
fn mark_group_works_inside_an_archive_panel() {
    let (_left_dir, _right_dir, mut state, count, _zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    assert_eq!(
        names_of(&state, Side::Left),
        ["..", "docs", "tools", "readme.txt"]
    );

    state.dispatch(Command::MarkGroup);
    assert!(
        state.dialog.is_some(),
        "F49.2: archive panels are not refused"
    );
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.txt".to_string();
    }
    state.confirm_dialog();

    assert!(state.dialog.is_none());
    let readme_row = row_named(&state, Side::Left, "readme.txt");
    assert!(state.left.is_marked(readme_row));
    for name in ["docs", "tools"] {
        let row = row_named(&state, Side::Left, name);
        assert!(!state.left.is_marked(row), "{name} must stay unmarked");
    }
}

/// F7.4: like every other command, `Command::MarkGroup`/`Command::
/// UnmarkGroup` end a Shift sweep in progress, so a `Select*` right after
/// recomputes `s` fresh instead of reusing the ended sweep's one.
#[test]
fn mark_group_ends_a_shift_sweep_in_progress() {
    let (_left, _right, mut state) = f49_example_state();
    state.left.cursor = 1;
    state.dispatch(Command::SelectDown); // sweep: s = true; marks [docs] (row 1), cursor -> 2
    assert!(state.left.is_marked(1));
    assert_eq!(state.left.cursor, 2, "sanity: cursor is now on a.txt");

    // Marks the cursor row (a.txt, row 2) through MarkGroup, so the next
    // SelectDown's fresh `s` (computed from that now-marked row) differs
    // from the first sweep's stale `s = true` - if `dispatch(MarkGroup)`
    // failed to end the sweep, the stale `s = true` would be reused and
    // row 2 would stay marked; a fresh recompute instead gives `s = false`
    // and unmarks it.
    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "a.txt".to_string();
    }
    state.confirm_dialog();
    assert!(state.left.is_marked(2), "sanity: MarkGroup marked a.txt");

    state.dispatch(Command::SelectDown);

    assert!(
        !state.left.is_marked(2),
        "MarkGroup must have ended the sweep, so this SelectDown recomputes \
         s fresh (row 2 is now marked, so s = false) instead of reusing the \
         previous sweep's s = true"
    );
}

/// F49.6's "in both panels": marking the active (left) panel never touches
/// the inactive (right) panel's own marks, even when a right-panel row's
/// name would also match the mask.
#[test]
fn mark_group_never_touches_the_inactive_panels_marks() {
    let (_left, right_dir, mut state) = f49_example_state();
    // Give the right panel a same-named jpg so a leaking implementation
    // that read/wrote the wrong panel would actually show up.
    File::create(right_dir.path().join("z.jpg")).expect("create file");
    state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");

    state.dispatch(Command::MarkGroup);
    if let Some(Dialog::MarkGroup { text, .. }) = &mut state.dialog {
        *text = "*.jpg".to_string();
    }
    state.confirm_dialog();

    assert_eq!(
        state.right.summary().marked_files + state.right.summary().marked_dirs,
        0,
        "the inactive panel's marks must never change"
    );
}

// T256 (F50): `Command::FindFiles`'s dispatch arm (`AppState::open_find`),
// `close_find`/`find_start`/`poll_find`/`find_go_to`, and `open_path_with_
// landing` (the `open_typed_path` refactor - that function's own, unrelated
// tests above are unchanged and still pass, confirming the refactor kept its
// behaviour).

/// Opens the Find Files window (`Command::FindFiles`) and replaces its
/// results list directly - the common first step of most `find_go_to` tests
/// below, which only care about navigating an already-populated list, not
/// about running a real search to populate it (`find_start`/`poll_find`'s
/// own tests cover that).
fn open_find_with_results(state: &mut AppState, results: Vec<FoundItem>) {
    state.dispatch(Command::FindFiles);
    state.find.as_mut().expect("find should be open").results = results;
}

#[test]
fn dispatch_find_files_opens_the_window_with_f50_3s_defaults_and_the_local_root() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::FindFiles);

    let find = state.find.as_ref().expect("find should open");
    assert_eq!(find.form.mask, "*");
    assert!(!find.form.regex);
    assert_eq!(find.form.root, state.display_path(left_dir.path()));
    assert!(find.form.subfolders);
    assert!(!find.form.archives);
    assert!(!find.form.content_on);
    assert_eq!(find.form.needle, "");
    assert!(!find.form.hex);
    assert!(!find.form.case_sensitive);
    assert!(find.focus_mask);
    assert_eq!(find.status, FindStatus::Idle);
    assert!(find.results.is_empty());
    assert!(find.job.is_none());
    assert!(find.error.is_none());
}

/// F50.3: the root is the active panel's shown folder *at open time*, which
/// for an archive panel is the archive's own shown path.
#[test]
fn dispatch_find_files_root_is_the_active_archive_panels_shown_path() {
    let (_left_dir, _right_dir, mut state, count, _zip_path) = archive_rig();
    enter_archive(&mut state, &count, "pack.zip");
    let expected_root = state.display_path(&state.left.path);

    state.dispatch(Command::FindFiles);

    assert_eq!(
        state.find.expect("find should open").form.root,
        expected_root
    );
}

/// F50.3: a share list's own root (`\\srv`), exactly as F50.3's own example
/// ("`\\srv` in a share list") shows.
#[test]
fn dispatch_find_files_root_is_the_share_lists_own_path() {
    let mut net = net_rig(None, false);
    net.state
        .open_typed_path(Side::Left, r"\\srv")
        .expect("a bare server name must be accepted");
    await_result(&mut net, 1);

    net.state.dispatch(Command::FindFiles);

    assert_eq!(
        net.state.find.expect("find should open").form.root,
        r"\\srv"
    );
}

/// Q290: a second `dispatch(FindFiles)` while the window is already open
/// only sets `find_focus_request` - the form, results and root are left
/// exactly as they were, even though the active panel has since changed.
#[test]
fn dispatch_find_files_twice_only_sets_the_focus_request() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.dispatch(Command::FindFiles);
    {
        let find = state.find.as_mut().expect("find should open");
        find.form.mask = "*.rs".to_string();
        find.results.push(FoundItem {
            folder: left_dir.path().to_path_buf(),
            name: "a.txt".to_string(),
            is_dir: false,
            shown: "a.txt".to_string(),
        });
    }
    assert!(
        !state.find_focus_request,
        "sanity: not set by the first open"
    );
    let root_before = state.find.as_ref().unwrap().form.root.clone();

    state.active = Side::Right;
    state.dispatch(Command::FindFiles);

    assert!(state.find_focus_request);
    let find = state.find.as_ref().expect("find stays open");
    assert_eq!(find.form.mask, "*.rs");
    assert_eq!(find.results.len(), 1);
    assert_eq!(
        find.form.root, root_before,
        "the root must not be refilled from the now-active right panel"
    );
    let _ = right_dir;
}

/// `dispatch` is ignored entirely while a dialog is open (the same guard
/// every other command gets).
#[test]
fn dispatch_find_files_does_nothing_while_a_dialog_is_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dialog = Some(Dialog::Error {
        message: "x".to_string(),
    });

    state.dispatch(Command::FindFiles);

    assert!(state.find.is_none());
}

/// F50.3's session memory: `close_find` then `open_find` keeps every field
/// except `root`, which is always refilled from the active panel.
#[test]
fn close_find_then_open_find_keeps_the_form_except_the_root() {
    let (left_dir, right_dir, mut state) = two_panel_state();
    state.dispatch(Command::FindFiles);
    {
        let find = state.find.as_mut().unwrap();
        find.form.mask = "*.rs".to_string();
        find.form.regex = true;
        find.form.subfolders = false;
        find.form.archives = true;
        find.form.content_on = true;
        find.form.needle = "needle".to_string();
        find.form.hex = true;
        find.form.case_sensitive = true;
    }
    state.close_find();
    assert!(state.find.is_none());

    // Move the active panel elsewhere so the root would differ from before
    // if it were remembered instead of refilled.
    state
        .navigate(Side::Left, right_dir.path().to_path_buf(), Landing::Top)
        .expect("navigate");
    state.dispatch(Command::FindFiles);

    let find = state.find.as_ref().expect("find should reopen");
    assert_eq!(find.form.mask, "*.rs");
    assert!(find.form.regex);
    assert!(!find.form.subfolders);
    assert!(find.form.archives);
    assert!(find.form.content_on);
    assert_eq!(find.form.needle, "needle");
    assert!(find.form.hex);
    assert!(find.form.case_sensitive);
    assert_eq!(find.form.root, state.display_path(right_dir.path()));
    assert_ne!(find.form.root, state.display_path(left_dir.path()));
}

/// F50.5: an invalid form (here, an empty root) sets the inline error and
/// starts nothing.
#[test]
fn find_start_with_an_invalid_form_sets_the_error_and_starts_nothing() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::FindFiles);
    state.find.as_mut().unwrap().form.root = String::new();

    state.find_start();

    let find = state.find.as_ref().unwrap();
    assert_eq!(find.error.as_deref(), Some("Enter a folder to search in."));
    assert!(find.job.is_none());
    assert_eq!(find.status, FindStatus::Idle);
}

/// F50.5: a valid form clears the old error/results/cursor and starts the
/// search on its own thread.
#[test]
fn find_start_with_a_valid_form_clears_old_results_and_starts_a_job() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.dispatch(Command::FindFiles);
    {
        let find = state.find.as_mut().unwrap();
        find.error = Some("stale error".to_string());
        find.results.push(FoundItem {
            folder: left_dir.path().to_path_buf(),
            name: "stale".to_string(),
            is_dir: false,
            shown: "stale".to_string(),
        });
        find.cursor = Some(0);
    }

    state.find_start();

    let find = state.find.as_ref().unwrap();
    assert!(find.error.is_none());
    assert!(find.results.is_empty());
    assert!(find.cursor.is_none());
    assert!(find.job.is_some());
    assert!(matches!(find.status, FindStatus::Running { .. }));
}

/// `poll_find`, looped until `Ended`, gives the same results T254's own
/// `*.txt` example does (F50.6): `a.txt`, `b.TXT`, then `sub\e.txt`.
#[test]
fn find_start_and_poll_find_loop_match_t254s_star_txt_example() {
    let dir = tempfile::tempdir().expect("tempdir");
    File::create(dir.path().join("a.txt")).expect("create a.txt");
    File::create(dir.path().join("b.TXT")).expect("create b.TXT");
    File::create(dir.path().join("c.log")).expect("create c.log");
    std::fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
    File::create(dir.path().join("sub").join("e.txt")).expect("create e.txt");

    let left = PanelState::open(dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.dispatch(Command::FindFiles);
    state.find.as_mut().unwrap().form.mask = "*.txt".to_string();

    state.find_start();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        state.poll_find();
        if matches!(state.find.as_ref().unwrap().status, FindStatus::Ended(_)) {
            break;
        }
        assert!(Instant::now() < deadline, "search never finished");
        std::thread::sleep(Duration::from_millis(5));
    }

    let find = state.find.as_ref().unwrap();
    let names: Vec<String> = find.results.iter().map(|i| i.name.clone()).collect();
    assert_eq!(names, vec!["a.txt", "b.TXT", "e.txt"]);
    match &find.status {
        FindStatus::Ended(FindEnd::Done(stats)) => {
            assert_eq!(stats.found, 3);
        }
        other => panic!("expected Ended(Done(..)), got {other:?}"),
    }
}

/// F50.16: Go to on a local file leaves the active panel in its folder,
/// cursor on its name, clears marks (`Landing::Focus`), sets
/// `main_focus_request`, and leaves `find` open.
#[test]
fn find_go_to_on_a_local_file_moves_the_active_panel_there() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir sub");
    File::create(left_dir.path().join("sub").join("e.txt")).expect("create e.txt");

    state.active = Side::Right;
    state.right.set_mark_at(0, true);
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: left_dir.path().join("sub"),
            name: "e.txt".to_string(),
            is_dir: false,
            shown: "sub\\e.txt".to_string(),
        }],
    );

    state.find_go_to(0);

    assert!(state.main_focus_request);
    assert_eq!(state.right.path, left_dir.path().join("sub"));
    assert_eq!(state.right.entries[state.right.cursor].name, "e.txt");
    assert_eq!(
        state.right.summary().marked_files + state.right.summary().marked_dirs,
        0,
        "Landing::Focus clears marks (F1.10)"
    );
    assert!(state.find.is_some(), "the Find Files window stays open");
}

/// F50.16: Go to on an archive member opens the archive in the background
/// (F40.2) when it is not already open, then lands the cursor once the
/// background read completes.
#[test]
fn find_go_to_on_an_archive_member_opens_it_in_the_background_then_lands_the_cursor() {
    let (_left_dir, _right_dir, mut state, count, zip_path) = archive_rig();
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: zip_path.join("docs"),
            name: "a.txt".to_string(),
            is_dir: false,
            shown: "docs\\a.txt".to_string(),
        }],
    );

    state.find_go_to(0);
    assert!(state.main_focus_request);
    assert_ne!(
        state.left.path,
        zip_path.join("docs"),
        "the panel keeps its old listing while the archive is read"
    );

    wait_until_repaint_count(&count, 1, Duration::from_secs(10));
    state.poll_net(Instant::now());

    assert_eq!(state.left.path, zip_path.join("docs"));
    assert_eq!(state.left.entries[state.left.cursor].name, "a.txt");
    assert!(state.find.is_some());
}

/// F50.16: with a modal dialog open, Go to does nothing except set
/// `main_focus_request`.
#[test]
fn find_go_to_with_a_dialog_open_only_sets_the_focus_request() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: left_dir.path().to_path_buf(),
            name: "a.txt".to_string(),
            is_dir: false,
            shown: "a.txt".to_string(),
        }],
    );
    let path_before = state.left.path.clone();
    let cursor_before = state.left.cursor;
    state.dialog = Some(Dialog::Error {
        message: "x".to_string(),
    });

    state.find_go_to(0);

    assert!(state.main_focus_request);
    assert_eq!(state.left.path, path_before);
    assert_eq!(state.left.cursor, cursor_before);
    assert!(state.dialog.is_some());
}

/// F50.16: Go to closes an open quick search and bookmark popup first, the
/// same preamble `dispatch` runs.
#[test]
fn find_go_to_closes_an_open_quick_search_and_bookmark_popup_first() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir sub");
    File::create(left_dir.path().join("sub").join("e.txt")).expect("create e.txt");
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: left_dir.path().join("sub"),
            name: "e.txt".to_string(),
            is_dir: false,
            shown: "sub\\e.txt".to_string(),
        }],
    );
    state.search = Some(QuickSearch {
        query: "a".to_string(),
        status: SearchStatus::Empty,
    });
    state.bookmark_menu = Some(BookmarkMenu {
        side: Side::Left,
        highlighted: 0,
        error: None,
        nav_generation: 0,
    });

    state.find_go_to(0);

    assert!(state.search.is_none());
    assert!(state.bookmark_menu.is_none());
    assert_eq!(state.left.path, left_dir.path().join("sub"));
}

/// Review fix-up (T256, MINOR 3): Go to also cancels an in-progress path
/// edit first, the same `end_sweep_and_close_popups` preamble as the search/
/// bookmark-popup test above - `begin_path_edit` runs after the Find window
/// is already open (it does not itself close `find`), so the edit is still
/// open when `find_go_to` runs.
#[test]
fn find_go_to_cancels_an_in_progress_path_edit_first() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir sub");
    File::create(left_dir.path().join("sub").join("e.txt")).expect("create e.txt");
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: left_dir.path().join("sub"),
            name: "e.txt".to_string(),
            is_dir: false,
            shown: "sub\\e.txt".to_string(),
        }],
    );
    state.begin_path_edit(Side::Left);
    assert!(state.path_edit.is_some(), "sanity: the edit is open");

    state.find_go_to(0);

    assert_eq!(
        state.path_edit, None,
        "F50.16 cancels the path edit, exactly like the search/bookmark popup"
    );
    assert_eq!(state.left.path, left_dir.path().join("sub"));
    assert_eq!(state.left.entries[state.left.cursor].name, "e.txt");
}

/// F50.16/F1.10's miss rule: a file deleted since the search ran lands the
/// cursor on row 0 of its (still-existing) folder, with no error.
#[test]
fn find_go_to_on_a_file_deleted_since_lands_on_row_0() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: left_dir.path().to_path_buf(),
            name: "deleted.txt".to_string(),
            is_dir: false,
            shown: "deleted.txt".to_string(),
        }],
    );
    // Review fix-up (T256, MINOR 2): the panel already sits in `left_dir`
    // before `find_go_to` runs, so starting it on row 0 too would let this
    // test pass even if `find_go_to` did nothing at all. Moving the cursor
    // away first means row 0 below can only be `find_go_to`'s own landing.
    state.left.cursor = 2;

    state.find_go_to(0);

    assert_eq!(state.left.path, left_dir.path());
    assert_eq!(state.left.cursor, 0);
    assert!(state.dialog.is_none());
}

/// F50.16/F1.11: a folder deleted since the search ran shows the existing
/// Error dialog instead of navigating anywhere.
#[test]
fn find_go_to_on_a_folder_deleted_since_shows_f1_11s_error() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    let gone = left_dir.path().join("gone");
    open_find_with_results(
        &mut state,
        vec![FoundItem {
            folder: gone.clone(),
            name: "x.txt".to_string(),
            is_dir: false,
            shown: "x.txt".to_string(),
        }],
    );

    state.find_go_to(0);

    match &state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                &format!("The directory \"{}\" does not exist.", gone.display())
            )
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// `found_items` for `find_move_cursor`'s own tests below - names only
/// matter for `FoundItem::name`/`shown`; the folder is never navigated to
/// (`find_move_cursor` itself never touches the panels, unlike `find_go_to`
/// above).
fn found_items(names: &[&str]) -> Vec<FoundItem> {
    names
        .iter()
        .map(|name| FoundItem {
            folder: PathBuf::from(r"C:\t"),
            name: name.to_string(),
            is_dir: false,
            shown: name.to_string(),
        })
        .collect()
}

/// T258 (F50.4): "With no cursor yet, any of these keys puts it on row 0" -
/// true for every one of the list's six moves, not just `Down` (which `ui/
/// find_view.rs`'s own `down_with_no_cursor_yet_goes_to_row_0` already
/// covers at the UI level).
#[test]
fn find_move_cursor_with_no_cursor_yet_always_lands_on_row_0() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    for action in [
        FindAction::Up,
        FindAction::Down,
        FindAction::PageUp,
        FindAction::PageDown,
        FindAction::Home,
        FindAction::End,
    ] {
        open_find_with_results(&mut state, found_items(&["a.txt", "b.txt", "c.txt"]));
        assert!(state.find.as_ref().unwrap().cursor.is_none(), "sanity");

        state.find_move_cursor(action, 1);

        assert_eq!(
            state.find.as_ref().unwrap().cursor,
            Some(0),
            "{action:?} with no cursor yet should land on row 0"
        );
        state.close_find();
    }
}

/// T258 (F50.4): with an existing cursor, Up/Down move one row (clamped at
/// both ends, no wrap-around), PageUp/PageDown move `page_rows` (also
/// clamped), and Home/End jump straight to the first/last row - all on one
/// 10-row list, `page_rows = 3`.
#[test]
fn find_move_cursor_moves_with_an_existing_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let names: Vec<String> = (0..10).map(|i| format!("f{i}.txt")).collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();

    let move_from = |state: &mut AppState, start: usize, action: FindAction| -> Option<usize> {
        open_find_with_results(state, found_items(&name_refs));
        state.find.as_mut().unwrap().cursor = Some(start);
        state.find_move_cursor(action, 3);
        let cursor = state.find.as_ref().unwrap().cursor;
        state.close_find();
        cursor
    };

    assert_eq!(move_from(&mut state, 4, FindAction::Up), Some(3));
    assert_eq!(
        move_from(&mut state, 0, FindAction::Up),
        Some(0),
        "Up at row 0 stays there (no wrap-around)"
    );
    assert_eq!(move_from(&mut state, 4, FindAction::Down), Some(5));
    assert_eq!(
        move_from(&mut state, 9, FindAction::Down),
        Some(9),
        "Down at the last row stays there (no wrap-around)"
    );
    assert_eq!(move_from(&mut state, 5, FindAction::PageUp), Some(2));
    assert_eq!(
        move_from(&mut state, 1, FindAction::PageUp),
        Some(0),
        "PageUp clamps to row 0, not a negative row"
    );
    assert_eq!(move_from(&mut state, 5, FindAction::PageDown), Some(8));
    assert_eq!(
        move_from(&mut state, 8, FindAction::PageDown),
        Some(9),
        "PageDown clamps to the last row"
    );
    assert_eq!(move_from(&mut state, 5, FindAction::Home), Some(0));
    assert_eq!(move_from(&mut state, 5, FindAction::End), Some(9));
}

/// T258 (F50.4): every move is a no-op on an empty results list, other
/// than clearing a stale cursor back to `None` (there is nothing to put
/// one on).
#[test]
fn find_move_cursor_on_an_empty_list_clears_the_cursor() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    open_find_with_results(&mut state, Vec::new());

    state.find_move_cursor(FindAction::Down, 1);

    assert_eq!(state.find.as_ref().unwrap().cursor, None);
}

// ---- T280 (F52): wiring `Command::ToggleMark`/`Command::ToggleMarkAndDown`
// into `PanelState::start_dir_size`/`poll_dir_sizes`, and the Size column's
// `Calculating...`/formatted-total text. `src/panel.rs`'s own tests already
// cover `start_dir_size`/`poll_dir_sizes` exhaustively at the `PanelState`
// level (T279); these drive the real `AppState::dispatch` entry point
// instead, the same convention every other `Command::ToggleMark*` test in
// this file already follows, to prove the app-level wiring itself (the
// "after marking a Dir *on*" trigger, and the real `Mounts::is_network`
// source for `is_network`) is correct end to end.
//
// `wait_for_dir_size` below mirrors `src/panel.rs`'s own private
// `wait_for_dir_size_done` test helper, at the `AppState` level: poll with a
// deadline, never sleep a fixed time, matching this file's own established
// pattern (see `a_timeout_fires_with_no_input_events_through_the_repaint_
// after`'s doc comment in `src/ui/mod.rs` for the same rule stated
// explicitly).
fn wait_for_dir_size(
    state: &mut AppState,
    side: Side,
    name: &str,
    timeout: Duration,
) -> Option<DirSize> {
    fn panel_of(state: &AppState, side: Side) -> &PanelState {
        match side {
            Side::Left => &state.left,
            Side::Right => &state.right,
        }
    }
    let start = Instant::now();
    loop {
        state.poll_dir_sizes();
        match panel_of(state, side).dir_size(name) {
            Some(DirSize::Done(bytes)) => return Some(DirSize::Done(bytes)),
            other => {
                if start.elapsed() >= timeout {
                    return other;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// F52.1/F52.2/F52.3: `Command::ToggleMark` (Space) on a real `Dir` row
/// starts the background calculation immediately (cached as `Calculating`
/// before any polling at all), and `AppState::poll_dir_sizes` eventually
/// settles it to the real recursive byte total - `row_size_text` reflects
/// both states along the way, exactly as F52.2 describes.
#[test]
fn toggle_mark_on_a_dir_starts_calculation_and_eventually_shows_the_total() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(left_dir.path().join("sub")).expect("create_dir_all");
    std::fs::write(left_dir.path().join("sub").join("a.txt"), b"12345").expect("write a.txt");
    std::fs::write(left_dir.path().join("sub").join("b.txt"), b"1234567").expect("write b.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);

    // Row 0 is `..`; F1.2 sorts directories before files, and `sub` is the
    // only directory here, so row 1 is it.
    state.dispatch(Command::CursorDown);
    let idx = state.left.cursor;
    assert_eq!(
        state.left.entries[idx].name, "sub",
        "sanity: cursor is on the dir"
    );

    state.dispatch(Command::ToggleMark);

    assert!(state.left.is_marked(idx));
    assert_eq!(
        state.left.dir_size("sub"),
        Some(DirSize::Calculating),
        "F52.1/F52.2: marking a Dir on starts a calculation, cached as \
         Calculating immediately"
    );
    assert_eq!(
        row_size_text(&state.left.entries[idx], state.left.dir_size("sub")),
        "Calculating...",
        "F52.2: the Size column shows Calculating... while it runs"
    );

    let result = wait_for_dir_size(&mut state, Side::Left, "sub", Duration::from_secs(5));
    assert_eq!(
        result,
        Some(DirSize::Done(12)),
        "F52.3: the real recursive byte total (5 + 7 bytes)"
    );
    assert_eq!(
        row_size_text(&state.left.entries[idx], state.left.dir_size("sub")),
        "12",
        "F52.2: once done, the Size column shows the formatted byte count"
    );
}

/// F52.1: `Command::ToggleMarkAndDown` (Insert) on a `Dir` row also starts
/// the calculation (not just plain `Command::ToggleMark`), in addition to
/// its usual cursor-down move.
#[test]
fn toggle_mark_and_down_on_a_dir_also_starts_calculation() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(left_dir.path().join("sub")).expect("create_dir_all");
    std::fs::write(left_dir.path().join("sub").join("a.txt"), b"hello").expect("write a.txt");
    // A row after `sub` (F1.2 sorts directories before files) for the
    // cursor to land on, so "Insert still moves the cursor down" actually
    // exercises a move rather than clamping at the last row.
    std::fs::write(left_dir.path().join("z.txt"), b"z").expect("write z.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);

    state.dispatch(Command::CursorDown);
    let idx = state.left.cursor;
    assert_eq!(state.left.entries[idx].name, "sub");

    state.dispatch(Command::ToggleMarkAndDown);

    assert_eq!(
        state.left.cursor,
        idx + 1,
        "Insert still moves the cursor down"
    );
    assert!(state.left.is_marked(idx));
    assert_eq!(state.left.dir_size("sub"), Some(DirSize::Calculating));

    let result = wait_for_dir_size(&mut state, Side::Left, "sub", Duration::from_secs(5));
    assert_eq!(result, Some(DirSize::Done(5)));
}

/// F52.1: marking `..` (a no-op, F1.12) or a plain file never starts a
/// calculation - their Size column stays exactly as today (`<DIR>` for
/// `..`, the byte count for the file).
#[test]
fn toggle_mark_on_parent_or_a_file_never_starts_a_calculation() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();

    // Row 0 is `..` (F1.12: toggling it is a no-op).
    state.dispatch(Command::ToggleMark);
    assert!(!state.left.is_marked(0));
    assert_eq!(state.left.dir_size(".."), None);
    assert_eq!(
        row_size_text(&state.left.entries[0], state.left.dir_size("..")),
        "<DIR>"
    );

    // Row 1 is a file ("a.txt", F1.2's sort order with no directories here).
    state.dispatch(Command::CursorDown);
    let idx = state.left.cursor;
    let name = state.left.entries[idx].name.clone();
    assert_eq!(state.left.entries[idx].kind, EntryKind::File);

    state.dispatch(Command::ToggleMark);

    assert!(state.left.is_marked(idx), "Space still marks the file");
    assert_eq!(
        state.left.dir_size(&name),
        None,
        "a file never gets a dir-size cache entry"
    );
    assert!(!state.left.is_calculating_dir_sizes());
}

/// F52.2 ("regardless of the entry's current mark state"): unmarking a Dir
/// whose calculation has already finished must not hide or clear the cached
/// total - the Size column keeps showing it either way.
#[test]
fn unmarking_a_dir_after_its_calculation_finished_still_shows_the_size() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(left_dir.path().join("sub")).expect("create_dir_all");
    std::fs::write(left_dir.path().join("sub").join("a.txt"), b"abc").expect("write a.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);

    state.dispatch(Command::CursorDown);
    let idx = state.left.cursor;
    state.dispatch(Command::ToggleMark);
    let result = wait_for_dir_size(&mut state, Side::Left, "sub", Duration::from_secs(5));
    assert_eq!(result, Some(DirSize::Done(3)));

    state.dispatch(Command::ToggleMark); // unmark

    assert!(!state.left.is_marked(idx));
    assert_eq!(
        state.left.dir_size("sub"),
        Some(DirSize::Done(3)),
        "F52.2: a Done size persists regardless of the current mark state"
    );
    assert_eq!(
        row_size_text(&state.left.entries[idx], state.left.dir_size("sub")),
        "3",
        "F52.2: the Size column's rendered text keeps showing the total \
         after unmarking too, never reverting to <DIR>"
    );

    // F52.1 ("unless the panel's size cache already has an entry for that
    // name"): marking it on again must not restart the walk - still Done(3)
    // immediately, never Calculating again.
    state.dispatch(Command::ToggleMark); // mark on again
    assert!(state.left.is_marked(idx));
    assert_eq!(
        state.left.dir_size("sub"),
        Some(DirSize::Done(3)),
        "F52.1: re-marking an already-cached Dir must not restart the walk"
    );
}

/// F52.4 (review round 2 of T279): an ordinary-looking local path can still
/// be a network mount (e.g. a Linux gvfs SMB mount) with no UNC prefix and
/// no `archive`/`remote` set - `Mounts::is_network` reports this `true` via
/// `containing`. This proves T280's own app-level wiring really sources
/// `is_network` from `self.mounts.is_network(&panel.path)` (never a
/// hard-coded `false`, which would silently reopen that gap at the call
/// site even though `PanelState::start_dir_size` itself got fixed).
#[test]
fn toggle_mark_on_a_dir_inside_a_network_mount_only_marks_it() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(left_dir.path().join("sub")).expect("create_dir_all");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.mounts.add(Mount {
        share: ShareName {
            server: "nas".to_string(),
            share: "docs".to_string(),
        },
        local_root: left_dir.path().to_path_buf(),
        owned: false,
    });

    state.dispatch(Command::CursorDown);
    let idx = state.left.cursor;
    assert_eq!(state.left.entries[idx].name, "sub");

    state.dispatch(Command::ToggleMark);

    assert!(state.left.is_marked(idx), "Space still just marks it");
    assert_eq!(
        state.left.dir_size("sub"),
        None,
        "F52.4: a network-mounted dir is never calculated - <DIR> unchanged"
    );
    assert!(!state.left.is_calculating_dir_sizes());
    assert_eq!(
        row_size_text(&state.left.entries[idx], state.left.dir_size("sub")),
        "<DIR>"
    );
}

/// T280's own `AppState::poll_dir_sizes`/`any_dir_size_calculating`: the
/// latter reports `true` the moment a calculation starts and `false` again
/// only once `poll_dir_sizes` has drained it to `Done`.
#[test]
fn app_state_poll_dir_sizes_and_any_dir_size_calculating() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(left_dir.path().join("sub")).expect("create_dir_all");
    std::fs::write(left_dir.path().join("sub").join("a.txt"), b"hi").expect("write a.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);

    state.dispatch(Command::CursorDown);
    state.dispatch(Command::ToggleMark);

    assert!(state.any_dir_size_calculating());

    let timeout = Duration::from_secs(5);
    let start = Instant::now();
    while state.any_dir_size_calculating() {
        assert!(start.elapsed() < timeout, "calculation never finished");
        state.poll_dir_sizes();
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(state.left.dir_size("sub"), Some(DirSize::Done(2)));
}
