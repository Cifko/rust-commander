//! Independent, external-crate confirmation of T168 (F12/Finding 56):
//! events that follow a deferred command-line/path-edit Enter in the same
//! input batch are queued on `AppState::deferred_post_enter_events` and
//! replayed at the front of the next frame's input, instead of being
//! dropped outright.
//!
//! This file is deliberately independent of `src/ui/mod.rs`'s own
//! `deferred_post_enter_replay_tests` module: it builds its own tiny harness
//! directly on top of the public `commander::app`/`commander::ui`/
//! `commander::launch`/`commander::panel` API (the same pattern
//! `tests/dialog_focus_move_grace.rs` and `tests/transfer_dialog_enter_race.rs`
//! already use) rather than importing or calling the crate's own private
//! test helpers, so a bug in this feature can't also be hidden by a bug
//! shared with the existing unit tests' own harness.
//!
//! Covers, end to end, both scenarios the task's own acceptance criteria
//! name verbatim, plus an independent spot-check of the most severe of the
//! three MAJOR regressions the two fix rounds closed: a replayed key
//! silently approving the `ConfirmExit` dialog the user never got to see.

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui;

use commander::app::{AppState, Dialog};
use commander::launch::{LaunchArgs, LaunchRequest, Launcher};
use commander::panel::PanelState;
use commander::ui::command_line::command_line_id;
use commander::ui::CommanderApp;

fn windowed_input() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    }
}

fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn push_typed(events: &mut Vec<egui::Event>, key: egui::Key, text: &str) {
    events.push(key_event(key, egui::Modifiers::NONE));
    events.push(egui::Event::Text(text.to_string()));
}

/// Drives one frame through the *real* `eframe::App` path: `raw_input_hook`
/// (where `apply_deferred_post_enter_replay` lives) first, exactly as
/// `eframe` itself calls it, then `run_ui`. Building this by hand here,
/// rather than calling the crate's private `frame` test helper, is the point
/// of this file: it independently exercises the same real call sequence
/// instead of trusting that the unit tests' own helper does.
fn frame(app: &mut CommanderApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    use eframe::App as _;
    let mut input = windowed_input();
    input.events = events;
    app.raw_input_hook(ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
}

fn idle(app: &mut CommanderApp, ctx: &egui::Context) {
    frame(app, ctx, Vec::new());
}

fn app_rig() -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
    let left_dir = tempfile::tempdir().expect("left tempdir");
    let right_dir = tempfile::tempdir().expect("right tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    (
        left_dir,
        right_dir,
        CommanderApp::new(AppState::new(left, right)),
    )
}

struct RecordingLauncher {
    requests: Rc<RefCell<Vec<LaunchRequest>>>,
}
impl Launcher for RecordingLauncher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        self.requests.borrow_mut().push(request.clone());
        Ok(())
    }
}

fn cd_abc_keys() -> [(egui::Key, &'static str); 6] {
    [
        (egui::Key::C, "c"),
        (egui::Key::D, "d"),
        (egui::Key::Space, " "),
        (egui::Key::A, "a"),
        (egui::Key::B, "b"),
        (egui::Key::C, "c"),
    ]
}

/// T168's required scenario #1, driven independently end to end: panel
/// focused, one batch `[cd abc, Enter, l, s, Enter]` with `abc` pre-existing
/// and empty - after the frames settle, the left panel is in `abc` and
/// exactly one `/K ls` launch was recorded with cwd `abc`.
#[test]
fn panel_focused_cd_abc_enter_l_s_enter_settles_in_abc_with_one_ls_launch() {
    let (left_dir, _right_dir, mut app) = app_rig();
    let abc = left_dir.path().join("abc");
    std::fs::create_dir(&abc).expect("mkdir abc");

    let requests = Rc::new(RefCell::new(Vec::new()));
    app.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
    });

    let ctx = egui::Context::default();
    idle(&mut app, &ctx); // warm-up, matching the project's own pattern.

    // One batch: "cd abc", Enter, "l", "s", Enter - panel focused throughout
    // (the command line is not a live widget yet this frame).
    let mut events = Vec::new();
    for (key, text) in cd_abc_keys() {
        push_typed(&mut events, key, text);
    }
    events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
    push_typed(&mut events, egui::Key::L, "l");
    push_typed(&mut events, egui::Key::S, "s");
    events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
    frame(&mut app, &ctx, events);

    // Still deferred on this very frame - neither "cd abc" nor "ls" has run
    // yet, and "l"/"s"/the second Enter must not have reached a not-yet-built
    // TextEdit and been silently lost.
    assert_eq!(app.state.command_line, "cd abc");
    assert_eq!(app.state.left.path, left_dir.path());

    // Let the queued replay settle: one frame resolves "cd abc" and starts
    // "ls" fresh from the replayed "l"/"s"; one more resolves that deferred
    // Enter in turn.
    idle(&mut app, &ctx);
    idle(&mut app, &ctx);

    assert_eq!(
        app.state.left.path, abc,
        "the left panel must have navigated into abc"
    );
    assert_eq!(
        requests.borrow().len(),
        1,
        "exactly one launch must have been recorded, got {:?}",
        requests.borrow()
    );
    let recorded = requests.borrow();
    match &recorded[0] {
        LaunchRequest::Program {
            args: LaunchArgs::Raw(raw),
            cwd,
            ..
        } => {
            assert_eq!(raw, "/K ls");
            assert_eq!(cwd, &abc);
        }
        other => panic!("expected a Program request, got {other:?}"),
    }
}

/// T168's required scenario #2, driven independently end to end: one batch
/// `[cd abc, Enter, x, y]` leaves the command line reading `xy`, focused, in
/// `abc`.
#[test]
fn panel_focused_cd_abc_enter_x_y_leaves_xy_typed_and_focused_in_abc() {
    let (left_dir, _right_dir, mut app) = app_rig();
    let abc = left_dir.path().join("abc");
    std::fs::create_dir(&abc).expect("mkdir abc");

    let ctx = egui::Context::default();
    idle(&mut app, &ctx);

    let mut events = Vec::new();
    for (key, text) in cd_abc_keys() {
        push_typed(&mut events, key, text);
    }
    events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
    push_typed(&mut events, egui::Key::X, "x");
    push_typed(&mut events, egui::Key::Y, "y");
    frame(&mut app, &ctx, events);

    assert_eq!(app.state.command_line, "cd abc");
    assert_eq!(app.state.left.path, left_dir.path(), "still deferred");

    idle(&mut app, &ctx);

    assert_eq!(app.state.left.path, abc);
    assert_eq!(
        app.state.command_line, "xy",
        "the replayed x/y must start and fill a fresh command-line entry"
    );
    assert!(
        ctx.memory(|m| m.has_focus(command_line_id())),
        "the fresh entry must have focus"
    );
}

/// Independent spot-check of the most severe of the three MAJOR regressions
/// found across T168's two fix rounds (round 2, code review): a replayed key
/// must never silently approve `Dialog::ConfirmExit` opened by a real window
/// close request that lands strictly between the replay hook and
/// `handle_keyboard`'s own resolution - the user must still see the dialog,
/// not have it answered on their behalf with no chance to react.
#[test]
fn a_close_request_opening_confirm_exit_is_not_silently_approved_by_a_replayed_enter() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    assert!(
        app.state.settings.general.confirm_exit,
        "sanity: exit confirmation is on by default"
    );

    let ctx = egui::Context::default();
    idle(&mut app, &ctx);
    ctx.memory_mut(|m| m.request_focus(command_line_id()));

    // One batch: "c", Enter, Enter - command line focused throughout. "c"
    // defers the first Enter; the second Enter must now queue behind it
    // (T168) instead of running immediately or being dropped.
    let events = vec![
        key_event(egui::Key::C, egui::Modifiers::NONE),
        egui::Event::Text("c".to_string()),
        key_event(egui::Key::Enter, egui::Modifiers::NONE),
        key_event(egui::Key::Enter, egui::Modifiers::NONE),
    ];
    frame(&mut app, &ctx, events);

    assert!(
        app.state.dialog.is_none(),
        "no dialog should be open yet on this frame"
    );

    // Next frame: a real close request arrives (the window's close button,
    // Alt+F4, or Close from the taskbar), with no other new input of its
    // own. The queued second Enter is spliced onto the front of this
    // frame's input by `raw_input_hook` *before* `CommanderApp::frame`'s own
    // close-request handling opens `Dialog::ConfirmExit` - the bug this
    // regression test targets is that replayed Enter reaching, and
    // approving, that brand-new dialog within the very same frame.
    use eframe::App as _;
    let mut input = windowed_input();
    input.viewports.insert(
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            events: vec![egui::ViewportEvent::Close],
            ..Default::default()
        },
    );
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();

    match &app.state.dialog {
        Some(Dialog::ConfirmExit { .. }) => {}
        other => panic!(
            "expected ConfirmExit to be open and still awaiting the user, \
             got {other:?}"
        ),
    }
    assert!(
        !app.state.exit_approved,
        "the replayed Enter must not have silently approved the exit - the \
         user never saw the dialog"
    );

    // Confirm the dialog genuinely still needs a real answer: one further
    // idle frame (no more queued input) leaves it open rather than having
    // merely delayed the silent approval by one frame.
    idle(&mut app, &ctx);
    match &app.state.dialog {
        Some(Dialog::ConfirmExit { .. }) => {}
        other => panic!("expected ConfirmExit to still be open, got {other:?}"),
    }
    assert!(!app.state.exit_approved);
}
