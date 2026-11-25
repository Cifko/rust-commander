//! Independent tester's acceptance pass for T270 (F51: the Connecting view
//! in the panel, the `Cancel` button, Esc, and KEY_HELP - F51.2, F51.4,
//! F51.8, F51.11; Q322, Q324, Q325), against docs/DESIGN.md 5.28 and the
//! task's own acceptance criteria.
//!
//! Deliberately independent of both `src/ui/panel_view.rs`'s and
//! `src/ui/mod.rs`'s own `#[cfg(test)]` T270 modules: this file builds its
//! own rig (a `FakeConnector`-backed remote pending, distinct from both
//! modules' own fixtures), drives the real `commander::ui::CommanderApp::
//! frame` end to end for the Cancel-click and Esc scenarios (never calling
//! `AppState::cancel_connect`/dispatching `Command::CancelConnect` directly),
//! and, for the long-log-line wrap fix (UX review Finding 79/T273), calls
//! the real, `pub` `commander::ui::panel_view::show` directly with its own
//! hand-built `ConnectingView`/`ConnectLine` fixture rather than trusting the
//! programmer's own regression test. Headless throughout (`egui::Context::
//! run_ui` with synthetic `RawInput`); no window, no OS input, no screen
//! capture.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use commander::app::{AppState, ConnectingView, Side};
use commander::connecting::{format_line, ConnectLine, CONNECTING_VIEW_DELAY};
use commander::panel::PanelState;
use commander::remote::localdir::{FakeConnector, LocalDirFs};
use commander::remote::{Endpoint, KnownHosts, RemotePath, Scheme};
use commander::settings::{DriveSelector, MatchMode};
use commander::theme::LIGHT;
use commander::ui::palette::Palette;
use commander::ui::panel_view::{self, PanelChrome};
use commander::ui::CommanderApp;
use eframe::egui;

const ROOT_SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

/// F44.3's own real window size for the Keyboard shortcuts window - used
/// below instead of an inflated test rect, so the real `ScrollArea` sizes
/// itself exactly as it would for a real user.
const KEY_HELP_SIZE: egui::Vec2 = egui::vec2(640.0, 560.0);

fn srv() -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: "tester-srv".to_string(),
        port: 22,
    }
}

/// A left/right panel pair, each in its own tempdir with one distinctively
/// named file, plus a `FakeConnector` registered for [`srv`] whose home is
/// `/home/alice`. Kept separate from both `src/ui/mod.rs::t270_connecting_
/// view_tests::rig` and `tests/connecting.rs::rig` (different directory/host
/// names throughout) so a copy-paste mistake from either can't accidentally
/// make this file pass for the wrong reason.
struct Rig {
    state: AppState,
    connector: std::sync::Arc<FakeConnector>,
    _dirs: Vec<tempfile::TempDir>,
}

fn rig() -> Rig {
    let remote_root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(remote_root.path().join("home").join("alice")).expect("mkdir -p");
    let fs = std::sync::Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
    let connector = std::sync::Arc::new(FakeConnector::new());
    connector.add_server(srv(), fs, RemotePath::root().child("home").child("alice"));

    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("onlyleft.txt"), b"left").expect("write");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("onlyright.txt"), b"right").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let mut state = AppState::new(left, right);
    state.remote_connector = connector.clone();
    state.known_hosts = KnownHosts::default();

    Rig {
        state,
        connector,
        _dirs: vec![remote_root, left_dir, right_dir],
    }
}

/// Starts a held `sftp://tester-srv` `Open` on `side`, and polls (each pass
/// advancing `poll_net`'s own clock well past [`CONNECTING_VIEW_DELAY`],
/// never a real sleep-based wait for the view itself) until `connecting_
/// view(side)` latches - a genuine (if normally sub-millisecond) race
/// against the real background thread the fake connector's `connect_logged`
/// call runs on, hence the loop.
fn start_and_wait_for_view(state: &mut AppState, side: Side) {
    state
        .open_typed_path(side, "sftp://tester-srv")
        .expect("starting a background Open should not itself fail");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        state.poll_net(Instant::now() + CONNECTING_VIEW_DELAY + Duration::from_millis(50));
        if state.connecting_view(side).is_some() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the Connecting view never latched for {side:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn root_frame(
    ctx: &egui::Context,
    app: &mut CommanderApp,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, ROOT_SIZE)),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
    out
}

fn settle(ctx: &egui::Context, app: &mut CommanderApp) {
    root_frame(ctx, app, Vec::new());
}

fn collect_texts(out: &egui::FullOutput) -> Vec<String> {
    fn walk(shape: &egui::Shape, acc: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text_shape) => acc.push(text_shape.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, acc)),
            _ => {}
        }
    }
    let mut acc = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut acc);
    }
    acc
}

/// The screen-space rect of the first `Shape::Text` shape (walking into
/// `Shape::Vec` nesting) whose text is exactly `text`.
fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
            ),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
            _ => None,
        }
    }
    out.shapes
        .iter()
        .find_map(|clipped| walk(&clipped.shape, text))
}

fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

/// F51.2/F51.8/Q324, F51.4/Q322 (full-frame render): with Left showing the
/// Connecting view and Right a normal listing, Left's painted shapes contain
/// none of Left's old file names, Right's still show Right's own files, and
/// both the heading and the first real log line's own text (plus its
/// elapsed-time column) are present - grabbed dynamically from `AppState::
/// connecting_view` itself rather than hard-coded, so this doesn't silently
/// stop checking anything real if the exact wording ever changes.
#[test]
fn full_frame_left_connecting_right_normal_listing_are_both_correct() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    start_and_wait_for_view(&mut rig.state, Side::Left);

    let view = rig.state.connecting_view(Side::Left).expect("latched");
    let title = view.title.to_string();
    assert!(!view.lines.is_empty(), "sanity: at least one log line");
    let (time_text, line_text) = format_line(&view.lines[0]);
    let line_text = line_text.to_string();

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    settle(&ctx, &mut app);
    let out = root_frame(&ctx, &mut app, Vec::new());
    let texts = collect_texts(&out);

    assert!(
        !texts.iter().any(|t| t == "onlyleft"),
        "Left's old file name must not be painted while its Connecting view \
         is shown, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "onlyright"),
        "Right's own file name should still be painted, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == &title),
        "the Connecting view's heading ({title:?}) should be painted, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == &line_text),
        "the first real log line's text ({line_text:?}) should be painted, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == &time_text),
        "the first log line's elapsed-time column ({time_text:?}) should be painted, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Cancel"),
        "the Cancel button should be painted, got {texts:?}"
    );

    hold.release();
}

/// F51.4/Q319/Q322: a synthetic click on the real, painted `Cancel`
/// button's own rect (never `AppState::cancel_connect` called directly) ->
/// on the next frame, Left's old listing is back and `pending_status(Left)`
/// is `None`.
#[test]
fn clicking_the_real_cancel_button_restores_the_listing() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    start_and_wait_for_view(&mut rig.state, Side::Left);

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    settle(&ctx, &mut app);
    let out = root_frame(&ctx, &mut app, Vec::new());
    let cancel_rect = text_rect(&out, "Cancel").expect("Cancel should be painted");

    // The click frame itself still paints the (now-stale) view, built from
    // `panel_view::show`'s own `PanelOutput::cancel_connect` result *before*
    // this frame's click was applied to `AppState` - "on the next frame"
    // (F51.4) is the one after this.
    root_frame(&ctx, &mut app, click_events(cancel_rect.center()));
    let out = root_frame(&ctx, &mut app, Vec::new());

    assert!(
        app.state.connecting_view(Side::Left).is_none(),
        "Cancel should have dropped the pending request"
    );
    assert!(
        app.state.pending_status(Side::Left).is_none(),
        "pending_status(Left) should be None after Cancel"
    );
    let texts = collect_texts(&out);
    assert!(
        texts.iter().any(|t| t == "onlyleft"),
        "Left's old file name should be painted again, got {texts:?}"
    );

    hold.release();
}

/// F51.8/Q322: Esc with the command line empty cancels at once, through the
/// real key-input path (`CommanderApp::frame`'s own `handle_panel_keyboard`),
/// never by dispatching `Command::CancelConnect` directly.
#[test]
fn esc_with_empty_command_line_cancels_at_once() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    start_and_wait_for_view(&mut rig.state, Side::Left);
    assert_eq!(rig.state.active, Side::Left, "sanity: Left is active");
    assert!(rig.state.command_line.is_empty(), "sanity: empty to start");

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    settle(&ctx, &mut app);

    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
    );

    assert!(
        app.state.connecting_view(Side::Left).is_none(),
        "a bare Esc with an empty command line should have cancelled"
    );
    assert!(app.state.pending_status(Side::Left).is_none());

    hold.release();
}

/// F51.8/Q322/F12.5: with command-line text present, the first Esc only
/// clears the text (the view stays shown, through the real `handle_command_
/// line_keyboard` path once the field has real egui focus from typing) and a
/// second Esc then cancels.
#[test]
fn esc_with_command_line_text_clears_first_then_cancels_on_the_second_esc() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    start_and_wait_for_view(&mut rig.state, Side::Left);

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    settle(&ctx, &mut app);

    // Real typing (F12.2): starts the command line and requests focus for
    // its own `TextEdit`, built and focused within this same frame.
    root_frame(&ctx, &mut app, vec![egui::Event::Text("a".to_string())]);
    assert_eq!(
        app.state.command_line, "a",
        "sanity: typed into the command line"
    );
    assert!(
        app.state.connecting_view(Side::Left).is_some(),
        "sanity: typing must not itself cancel the pending connect"
    );

    // First Esc: clears the text, view stays shown.
    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(
        app.state.command_line.is_empty(),
        "the first Esc should have cleared the command line text"
    );
    assert!(
        app.state.connecting_view(Side::Left).is_some(),
        "the Connecting view must still be shown after only the first Esc"
    );

    // Second Esc: command line is now empty, so this one cancels.
    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(
        app.state.connecting_view(Side::Left).is_none(),
        "the second Esc (command line now empty) should have cancelled"
    );
    assert!(app.state.pending_status(Side::Left).is_none());

    hold.release();
}

/// UX review Finding 79/T273 (F51.2): a long, SSH-fingerprint-style log line
/// wraps onto more than one painted row inside a narrow panel, instead of
/// being hard-clipped to one row - verified independently by calling the
/// real, `pub` `commander::ui::panel_view::show` directly with a hand-built
/// `ConnectingView`/`ConnectLine` fixture of this test's own devising (a
/// different width and a different long line than either the programmer's
/// or the reviewer's own fixtures), rather than trusting the existing
/// regression test.
#[test]
fn a_long_ssh_fingerprint_style_log_line_wraps_instead_of_clipping() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let panel = PanelState::open(left_dir.path().to_path_buf()).expect("open");
    let palette = Palette::from(&LIGHT);
    let title = "Connecting to sftp://tester-srv...";
    let long_text = "The server's host key is ssh-ed25519 \
SHA256:QV2vq9rN0h8y+8vPLRn3X9s0G2h0W1FQFvR1Vb6s0uXz1yv8pQxkzjL4m3Tn9Fw2A."
        .to_string();
    let lines = vec![ConnectLine {
        at: Duration::ZERO,
        text: long_text.clone(),
    }];

    let ctx = egui::Context::default();
    let mut row_h = 0.0_f32;
    let mut out = ctx.run_ui(Default::default(), |ui| {
        ui.allocate_ui(egui::vec2(280.0, 420.0), |ui| {
            row_h = ui.text_style_height(&egui::TextStyle::Body);
            let _ = panel_view::show(
                ui,
                &panel,
                Side::Left,
                true,
                false,
                PanelChrome {
                    search: None,
                    mode: MatchMode::Prefix,
                    drive_selector: DriveSelector::Combo,
                    drives: &[],
                    drive_menu: None,
                    bookmark_menu: None,
                    bookmarks: &[],
                    saved_password_keys: &HashSet::new(),
                    pending: Some(title),
                    shown_path: &panel.path.display().to_string(),
                    path_edit: None,
                    palette: &palette,
                    icons: None,
                    drop_target: false,
                    connecting: Some(ConnectingView {
                        title,
                        lines: &lines,
                    }),
                },
            );
        });
    });
    out.textures_delta.clear();

    let rect = text_rect(&out, &long_text)
        .expect("the long line's full text should be painted, not truncated");
    assert!(
        rect.height() > row_h * 1.5,
        "a long log line should wrap onto more than one row (painted height \
         {}) instead of being clipped to a single row's height ({row_h})",
        rect.height()
    );
}

/// The event channel [`install_key_help_viewport`] drains every pass to
/// feed the child viewport its own input.
type EventChannel = Rc<RefCell<Vec<egui::Event>>>;
/// The shape channel [`install_key_help_viewport`] overwrites every pass
/// with that pass's own painted shapes.
type ShapeChannel = Rc<RefCell<Vec<egui::epaint::ClippedShape>>>;

/// A real, non-embedded immediate-viewport renderer for the Keyboard
/// shortcuts window, sized [`KEY_HELP_SIZE`] - every pass, it feeds the
/// child viewport whatever events are currently queued in the returned
/// event channel (draining it), and stashes that pass's own painted shapes
/// into the returned shape channel. Mirrors `tests/key_help_t219_
/// acceptance.rs`'s own `install_key_help_viewport`, built independently
/// here rather than imported, since that file is test-only and not part of
/// the library's own public surface.
fn install_key_help_viewport(ctx: &egui::Context) -> (EventChannel, ShapeChannel) {
    ctx.set_embed_viewports(false);
    let next_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
    let last_shapes: Rc<RefCell<Vec<egui::epaint::ClippedShape>>> =
        Rc::new(RefCell::new(Vec::new()));
    let renderer_events = Rc::clone(&next_events);
    let renderer_shapes = Rc::clone(&last_shapes);
    egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
        let egui::ImmediateViewport {
            ids,
            builder: _,
            mut viewport_ui_cb,
        } = immediate_viewport;
        let mut input = egui::RawInput {
            viewport_id: ids.this,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, KEY_HELP_SIZE)),
            focused: true,
            ..Default::default()
        };
        input
            .viewports
            .insert(ids.this, egui::ViewportInfo::default());
        input.events = renderer_events.borrow_mut().drain(..).collect();
        let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
        out.textures_delta.clear();
        *renderer_shapes.borrow_mut() = out.shapes;
    });
    (next_events, last_shapes)
}

fn shapes_contain_text(shapes: &[egui::epaint::ClippedShape], text: &str) -> bool {
    fn walk(shape: &egui::Shape, text: &str) -> bool {
        match shape {
            egui::Shape::Text(text_shape) => text_shape.galley.job.text == text,
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| walk(s, text)),
            _ => false,
        }
    }
    shapes.iter().any(|clipped| walk(&clipped.shape, text))
}

/// F51.11 (Q322): the KEY_HELP row's own wording is actually painted in the
/// real Keyboard shortcuts window, not merely asserted as a string literal
/// equal to another string literal (`ui/key_help.rs`'s own data tests) - a
/// real `F1` press opens the real window (`CommanderApp::frame`), and real
/// `ArrowDown` presses scroll its real `ScrollArea` until the row's text
/// comes into view, exactly the way a user would have to scroll to see it
/// (the row sits near the end of the "Panels" section, the second of many,
/// well below the window's own 560 px height).
#[test]
fn key_help_window_actually_paints_the_f51_11_cancel_connecting_row() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut app = CommanderApp::new(AppState::new(left, right));

    let ctx = egui::Context::default();
    let (events, shapes) = install_key_help_viewport(&ctx);
    settle(&ctx, &mut app);

    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
    );
    assert!(
        app.state.key_help_window,
        "F1 should have opened the window"
    );

    const ROW_TEXT: &str = "Cancel connecting (while a panel shows Connecting...)";
    const MAX_DOWN_PRESSES: usize = 200;
    let mut found = shapes_contain_text(&shapes.borrow(), ROW_TEXT);
    let mut presses = 0;
    while !found && presses < MAX_DOWN_PRESSES {
        events
            .borrow_mut()
            .push(key_press(egui::Key::ArrowDown, egui::Modifiers::NONE));
        root_frame(&ctx, &mut app, Vec::new());
        found = shapes_contain_text(&shapes.borrow(), ROW_TEXT);
        presses += 1;
    }

    assert!(
        found,
        "the F51.11 row's own wording ({ROW_TEXT:?}) should actually be \
         painted in the real KEY_HELP window after scrolling (gave up after \
         {presses} ArrowDown presses)"
    );
}
