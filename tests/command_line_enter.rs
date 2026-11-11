//! T63 (F21) headless check: Enter in the focused command line, driven through
//! a real `CommanderApp::frame` (not just `AppState::run_command_line`), with a
//! recording launcher so no program is started. Covers the T63 item "Headless:
//! Enter with `dir` in the focused field gives exactly one launch, an empty
//! field, and the field's focus surrendered", plus the failing-launch variant.

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui;

use commander::app::{AppState, Dialog};
use commander::launch::{comspec, LaunchArgs, LaunchRequest, Launcher};
use commander::panel::PanelState;
use commander::ui::command_line::command_line_id;
use commander::ui::CommanderApp;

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

fn windowed_input() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    }
}

fn enter_event() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Builds an app whose command line already holds `text`, with the command
/// line focused and one frame of layout done so the field is live.
fn focused_app(
    text: &str,
    result: Result<(), String>,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    CommanderApp,
    Rc<RefCell<Vec<LaunchRequest>>>,
    egui::Context,
) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result,
    });
    state.command_line = text.to_string();
    let mut app = CommanderApp::new(state);
    let ctx = egui::Context::default();

    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();
    ctx.memory_mut(|m| m.request_focus(command_line_id()));
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();
    assert!(
        ctx.memory(|m| m.has_focus(command_line_id())),
        "sanity: the command line should hold focus before Enter"
    );
    (left_dir, right_dir, app, requests, ctx)
}

fn press_enter(app: &mut CommanderApp, ctx: &egui::Context) {
    let mut raw_input = windowed_input();
    raw_input.events = vec![enter_event()];
    let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
    out.textures_delta.clear();
}

#[test]
fn enter_in_the_focused_field_with_dir_launches_once_and_clears_it() {
    let (left_dir, _right_dir, mut app, requests, ctx) = focused_app("dir", Ok(()));

    press_enter(&mut app, &ctx);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir".to_string()),
            cwd: left_dir.path().to_path_buf(),
        }],
        "exactly one launch, in the active panel's folder"
    );
    assert_eq!(app.state.command_line, "", "the field is cleared");
    assert!(
        !ctx.memory(|m| m.has_focus(command_line_id())),
        "Enter gives focus back to the panels (F12.5)"
    );
    assert!(app.state.dialog.is_none());
}

/// F38.3 (T160): "ignored while the command line has focus" is not a new
/// guard added for F38 - it falls straight out of `handle_command_line_
/// keyboard` (src/ui/mod.rs) resolving a focused Enter itself
/// (`state.run_command_line()`) and never building a `Command::Enter` for
/// `dispatch`/`enter_row` to see at all. This is the direct, file-on-the-
/// cursor version of that claim: unlike `enter_in_the_focused_field_with_
/// dir_launches_once_and_clears_it` above (whose left panel has no file
/// under the cursor to begin with, so it couldn't tell F38 apart from this
/// pre-existing behaviour), the left panel's cursor is parked on a real file
/// here - if a future change ever let a focused Enter fall through to
/// `enter_row`, this would see a second, unwanted `Associated` launch for
/// that file alongside the typed command's own launch.
#[test]
fn enter_in_the_focused_field_with_a_file_under_the_cursor_only_runs_the_typed_command() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::File::create(left_dir.path().join("a.txt")).expect("create a.txt");
    let mut left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let file_idx = left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    left.cursor = file_idx;
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    state.command_line = "dir".to_string();
    let mut app = CommanderApp::new(state);
    let ctx = egui::Context::default();

    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();
    ctx.memory_mut(|m| m.request_focus(command_line_id()));
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();
    assert!(
        ctx.memory(|m| m.has_focus(command_line_id())),
        "sanity: the command line should hold focus before Enter"
    );
    assert_eq!(
        app.state.left.cursor, file_idx,
        "sanity: the cursor sits on a.txt before Enter"
    );

    press_enter(&mut app, &ctx);

    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir".to_string()),
            cwd: left_dir.path().to_path_buf(),
        }],
        "only the typed command must launch - F38's file-association open \
         for the cursor's a.txt must not also fire"
    );
    assert_eq!(
        app.state.left.cursor, file_idx,
        "the panel's cursor is untouched by a focused Enter"
    );
    assert_eq!(
        app.state.left.path,
        left_dir.path(),
        "the panel does not navigate"
    );
    assert!(app.state.dialog.is_none());
}

#[test]
fn enter_with_a_failing_launcher_shows_the_error_and_keeps_the_text() {
    let (_left_dir, _right_dir, mut app, requests, ctx) = focused_app(
        "dir",
        Err("Cannot start \"cmd.exe\": not found".to_string()),
    );

    press_enter(&mut app, &ctx);

    assert_eq!(requests.borrow().len(), 1, "one launch attempt");
    assert_eq!(app.state.command_line, "dir", "F21.6: the text stays");
    assert_eq!(
        app.state.dialog,
        Some(Dialog::Error {
            message: "Cannot start \"cmd.exe\": not found".to_string()
        })
    );
}
