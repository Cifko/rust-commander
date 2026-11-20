//! Independent, external-crate confirmation of T169 (F32/Finding 57):
//! `apply_dialog_focus_move_hook`'s one-shot "grace" that holds a dialog's
//! deferred/split input queue one extra frame when a late-landing egui focus
//! move (a Shift+Tab back onto a text field, or a Tab that wraps to the
//! first field) has not actually taken effect yet.
//!
//! This file is deliberately independent of `src/ui/mod.rs`'s own
//! `dialog_focus_tests` module: it builds its own tiny harness directly on
//! top of the public `commander::app`/`commander::ui`/`commander::ops` API
//! (the same pattern `tests/transfer_dialog_enter_race.rs` already uses)
//! rather than importing or calling the crate's own private test helpers, so
//! a bug in this feature can't also be hidden by a bug shared with the
//! existing unit tests' own harness.
//!
//! Covers, end to end, the two scenarios the tester's brief calls out by
//! name:
//! - The Copy dialog's "unsafe direction" case (T169 acceptance criterion
//!   #3): batched `[Tab, Shift+Tab, Tab, Tab, Enter]` must land on Cancel,
//!   starting no transfer, exactly like the same four keys delivered one
//!   per frame.
//! - The fix round's grace-frame-reorder regression (MAJOR, closed after
//!   T169's own code review): a grace frame's own brand-new input (e.g. an
//!   Enter) must not jump ahead of the already-held queue.
//!
//! It also drives the plain Create-directory batches (acceptance criteria
//! #1 and #2) and the Credentials batch (#4) for completeness, since they
//! are cheap to add once the harness exists and give this independent check
//! full coverage of T169's own required scenario list.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;

use commander::app::{AppState, Dialog, Side};
use commander::net::{parse_unc, Credentials, Mount, NetBackend, NetError, ShareName, UncTarget};
use commander::ops::OpKind;
use commander::panel::PanelState;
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

fn text_event(c: char) -> egui::Event {
    egui::Event::Text(c.to_string())
}

/// Drives one frame through the *real* `eframe::App` path: `raw_input_hook`
/// (where `apply_dialog_focus_move_hook` lives) first, exactly as `eframe`
/// itself calls it, then `run_ui`. Building this by hand here, rather than
/// calling the crate's private `frame` test helper, is the point of this
/// file: it independently exercises the same real call sequence instead of
/// trusting that the unit tests' own helper does.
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

/// Two idle frames: egui's own first-ever-open "sizing pass" for a brand-new
/// modal means a dialog's focused control only actually reads back as
/// focused from the frame after that.
fn open_and_settle(app: &mut CommanderApp, ctx: &egui::Context) {
    idle(app, ctx);
    idle(app, ctx);
}

fn focused(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.memory(|m| m.focused())
}

/// Keeps running idle frames until none of T169's or the pre-existing
/// deferred-Enter mechanism's one-shot holds are still pending, so a batched
/// run's end state can be compared against a one-key-per-frame run without
/// predicting the exact extra-frame count the grace adds. Panics rather than
/// looping forever if a real regression never lets the queue settle.
fn drain(app: &mut CommanderApp, ctx: &egui::Context) {
    let mut frames = 0;
    while !app.state.deferred_dialog_focus_move_events.is_empty()
        || app.state.dialog_focus_move_split_grace_used
        || app.state.pending_dialog_enter
    {
        frames += 1;
        assert!(
            frames < 20,
            "a dialog's deferred input queue never settled after 20 idle frames"
        );
        idle(app, ctx);
    }
}

fn app_rig() -> (tempfile::TempDir, CommanderApp) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("readme"), b"hi").expect("write readme");
    let left = PanelState::open(dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(dir.path().to_path_buf()).expect("open right");
    (dir, CommanderApp::new(AppState::new(left, right)))
}

fn open_copy_dialog(app: &mut CommanderApp, ctx: &egui::Context, dir: &Path) -> egui::Id {
    std::fs::create_dir(dir.join("dest")).expect("mkdir dest");
    app.state.dialog = Some(Dialog::Transfer {
        kind: OpKind::Copy,
        sources: vec![dir.join("readme")],
        text: "dest".to_string(),
        error: None,
        checking: None,
        source_remote: None,
    });
    open_and_settle(app, ctx);
    let field_id = egui::Id::new("transfer_dialog").with("text_field");
    assert_eq!(
        focused(ctx),
        Some(field_id),
        "sanity: the target field should be focused when the Copy dialog opens"
    );
    field_id
}

fn no_transfer_started(app: &CommanderApp) -> bool {
    app.state.ops.queued.is_empty()
        && app.state.ops.running.is_none()
        && app.state.ops.finished.is_none()
}

/// A few more idle frames with no new input, so a job that did wrongly start
/// has real time to run and finish before `no_transfer_started` is checked -
/// otherwise a short drain could pass "by luck" of catching a wrongly-started
/// job still mid-flight rather than never having run at all.
fn settle_any_running_job(app: &mut CommanderApp, ctx: &egui::Context) {
    for _ in 0..5 {
        idle(app, ctx);
    }
}

/// T169 acceptance criterion #3, the "unsafe-direction" case, driven
/// independently end to end: Copy's target field starts focused with `dest`
/// (an existing directory) typed. One key at a time, `[Tab, Shift+Tab, Tab,
/// Tab, Enter]` moves focus field -> OK -> field (one frame late) -> OK ->
/// Cancel, and Enter confirms Cancel - no transfer starts. The same five
/// keys delivered together in a single `RawInput` must match that exact
/// outcome, not start a copy into `dest`.
#[test]
fn copy_dialog_unsafe_direction_batch_matches_one_key_per_frame_independently() {
    // Reference: one key per frame, with the same one-idle-frame-per-key
    // settle every Tab/Shift+Tab gets elsewhere in this suite.
    let (seq_dir, mut seq_app) = app_rig();
    let seq_ctx = egui::Context::default();
    open_copy_dialog(&mut seq_app, &seq_ctx, seq_dir.path());

    frame(
        &mut seq_app,
        &seq_ctx,
        vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)],
    );
    idle(&mut seq_app, &seq_ctx);
    frame(
        &mut seq_app,
        &seq_ctx,
        vec![key_event(egui::Key::Tab, egui::Modifiers::SHIFT)],
    );
    idle(&mut seq_app, &seq_ctx);
    frame(
        &mut seq_app,
        &seq_ctx,
        vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)],
    );
    idle(&mut seq_app, &seq_ctx);
    frame(
        &mut seq_app,
        &seq_ctx,
        vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)],
    );
    idle(&mut seq_app, &seq_ctx);
    frame(
        &mut seq_app,
        &seq_ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    drain(&mut seq_app, &seq_ctx);
    assert!(
        seq_app.state.dialog.is_none(),
        "sanity: one key per frame should land on Cancel and close the dialog"
    );
    settle_any_running_job(&mut seq_app, &seq_ctx);
    assert!(
        no_transfer_started(&seq_app),
        "sanity: one key per frame must start no transfer"
    );
    assert!(
        !seq_dir.path().join("dest").join("readme").exists(),
        "sanity: one key per frame must never copy readme into dest"
    );

    // The same five keys, batched into a single RawInput.
    let (batch_dir, mut batch_app) = app_rig();
    let batch_ctx = egui::Context::default();
    open_copy_dialog(&mut batch_app, &batch_ctx, batch_dir.path());

    frame(
        &mut batch_app,
        &batch_ctx,
        vec![
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::SHIFT),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
        ],
    );
    drain(&mut batch_app, &batch_ctx);
    assert!(
        batch_app.state.dialog.is_none(),
        "the batch must match one-key-per-frame delivery and land on Cancel, \
         closing the dialog"
    );
    settle_any_running_job(&mut batch_app, &batch_ctx);
    assert!(
        no_transfer_started(&batch_app),
        "the batch must not start a transfer the same keys, delivered \
         naturally, never would have - if this fails, T169's grace in \
         apply_dialog_focus_move_hook (src/ui/mod.rs) is not holding the \
         queue for the late-landing Shift+Tab"
    );
    assert!(
        !batch_dir.path().join("dest").join("readme").exists(),
        "the batch must never copy readme into dest"
    );
}

/// Fix-round regression, driven independently: the grace frame itself must
/// not let *its own* new input (an Enter arriving on the very frame the
/// grace fires) jump ahead of the already-held queue. `[Tab, Shift+Tab, Tab,
/// Tab]` delivered together, then one idle frame (which replays the held
/// Shift+Tab and leaves the hook reading back the same pre-split focus,
/// arming the one-shot grace), then Enter delivered on that exact next
/// frame. Before the fix, that Enter resolved immediately against whatever
/// focus `begin_pass` had left with the held `[Tab, Tab]` tail still
/// unreplayed (still OK), wrongly confirming OK and starting a copy. The fix
/// appends the grace frame's new events onto the end of the held queue
/// instead, so `[Tab, Tab]` still replay before Enter - landing on Cancel,
/// same as one-key-per-frame delivery.
#[test]
fn grace_frame_enter_does_not_jump_the_held_queue_independently() {
    let (dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    open_copy_dialog(&mut app, &ctx, dir.path());

    frame(
        &mut app,
        &ctx,
        vec![
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::SHIFT),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
        ],
    );
    idle(&mut app, &ctx);
    assert!(
        !app.state.deferred_dialog_focus_move_events.is_empty(),
        "sanity: the held queue must still have events to replay going into \
         the grace frame"
    );
    assert!(
        !app.state.dialog_focus_move_split_grace_used,
        "sanity: the grace must not have fired yet going into this frame"
    );

    // Enter, delivered on the very frame the grace fires.
    frame(
        &mut app,
        &ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert!(
        no_transfer_started(&app),
        "the grace-frame Enter must not jump ahead of the held queue and \
         start a transfer - if this fails, apply_dialog_focus_move_hook \
         (src/ui/mod.rs) is processing the grace frame's own new input \
         instead of appending it behind the held queue"
    );

    drain(&mut app, &ctx);
    assert!(
        app.state.dialog.is_none(),
        "once drained, the batch must match one-key-per-frame delivery and \
         land on Cancel, closing the dialog"
    );
    settle_any_running_job(&mut app, &ctx);
    assert!(
        no_transfer_started(&app),
        "no transfer must ever have started"
    );
    assert!(
        !dir.path().join("dest").join("readme").exists(),
        "readme must never be copied into dest"
    );
}

/// T169 acceptance criterion #1: `ab` typed and the field focused, batched
/// `[Tab, Shift+Tab, Tab, Enter]` must match one-key-per-frame delivery
/// (field -> OK -> field -> OK, Enter confirms OK) and create `ab`.
#[test]
fn mkdir_tab_shift_tab_tab_enter_creates_ab_independently() {
    let (dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    app.state.dialog = Some(Dialog::MkDir {
        text: "ab".to_string(),
        error: None,
    });
    open_and_settle(&mut app, &ctx);
    let field_id = egui::Id::new("mkdir_dialog").with("text_field");
    assert_eq!(
        focused(&ctx),
        Some(field_id),
        "sanity: the field should be focused with a non-empty name"
    );

    frame(
        &mut app,
        &ctx,
        vec![
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::SHIFT),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
        ],
    );
    drain(&mut app, &ctx);
    assert!(
        dir.path().join("ab").is_dir(),
        "the batch must match one-key-per-frame delivery and create `ab`"
    );
}

/// T169 acceptance criterion #2: `ab` typed and the field focused, batched
/// `[Tab, Tab, Tab, z, Enter]` must match one-key-per-frame delivery (field
/// -> OK -> Cancel -> field, wrapping one frame late, then `z` extends the
/// field to `abz`, Enter confirms OK) and create `abz`.
#[test]
fn mkdir_tab_tab_tab_z_enter_creates_abz_independently() {
    let (dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    app.state.dialog = Some(Dialog::MkDir {
        text: "ab".to_string(),
        error: None,
    });
    open_and_settle(&mut app, &ctx);
    let field_id = egui::Id::new("mkdir_dialog").with("text_field");
    assert_eq!(
        focused(&ctx),
        Some(field_id),
        "sanity: the field should be focused with a non-empty name"
    );

    frame(
        &mut app,
        &ctx,
        vec![
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            text_event('z'),
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
        ],
    );
    drain(&mut app, &ctx);
    assert!(
        dir.path().join("abz").is_dir(),
        "the batch must match one-key-per-frame delivery and create `abz`"
    );
}

/// Records the credentials passed to `connect`, if any, then always
/// refuses - the same shape the crate's own T124/T169 Credentials tests use
/// (`CredentialsRecorder` in `src/ui/mod.rs`), rebuilt here independently so
/// this file never imports the crate's private test fakes. Always refusing
/// means a bug that *did* somehow succeed could never be mistaken for the
/// right outcome either.
#[derive(Clone, Default)]
struct CredentialsRecorder(Arc<Mutex<Option<Credentials>>>);

impl CredentialsRecorder {
    fn last(&self) -> Option<Credentials> {
        self.0.lock().expect("recorder lock").clone()
    }
}

impl NetBackend for CredentialsRecorder {
    fn connect(&self, _share: &ShareName, creds: Option<&Credentials>) -> Result<Mount, NetError> {
        *self.0.lock().expect("recorder lock") = creds.cloned();
        Err(NetError::Other("test backend refuses".to_string()))
    }

    fn disconnect(&self, _mount: &Mount) {}
}

/// T169 acceptance criterion #4: Credentials with `bob` typed as the user
/// name and Password focused, batched `[Shift+Tab, Tab, Tab, Enter]` must
/// match one-key-per-frame delivery (Password -> User name, one frame late
/// -> Password -> OK, Enter confirms OK) and submit a connect for `bob`.
#[test]
fn credentials_shift_tab_tab_tab_enter_connects_as_bob_independently() {
    let (_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    let recorder = CredentialsRecorder::default();
    app.state.net_backend = Arc::new(recorder.clone());
    app.state.dialog = Some(Dialog::Credentials {
        side: Side::Left,
        target: UncTarget::Path(parse_unc(r"\\srv\share").expect("parse unc")),
        user: "bob".to_string(),
        password: String::new(),
        error: None,
    });
    open_and_settle(&mut app, &ctx);
    let password_id = egui::Id::new("credentials_dialog").with("password");
    assert_eq!(
        focused(&ctx),
        Some(password_id),
        "sanity: Password should be focused while User name is non-empty"
    );

    frame(
        &mut app,
        &ctx,
        vec![
            key_event(egui::Key::Tab, egui::Modifiers::SHIFT),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
        ],
    );
    drain(&mut app, &ctx);

    // `confirm_dialog` starts the connection on a background thread; give it
    // a real chance to run (same retry-with-sleep pattern the crate's own
    // T124/T169 Credentials tests use) before reading what it was called
    // with.
    for _ in 0..40 {
        idle(&mut app, &ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        recorder.last().map(|c| c.user),
        Some("bob".to_string()),
        "the batch must match one-key-per-frame delivery, confirm OK and \
         connect as bob"
    );
}
