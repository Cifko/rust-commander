//! Independent acceptance test for T200 (F41.9's "Checking the target..."
//! step, `ui/dialogs.rs`): while a background `RemoteJob::CheckTarget` is
//! in flight (`Dialog::Transfer::checking`), OK and the target field must
//! be *genuinely* disabled - not merely greyed out - a lone Enter must not
//! bypass that (whether or not anything happens to have keyboard focus at
//! the time), and keyboard focus must return to the target field on its
//! own, with no Tab or click, once a failed check finishes.
//!
//! Driven through the real `CommanderApp::frame` pipeline (the same
//! `raw_input_hook`/`handle_keyboard`/`dialogs::show` call sequence a real
//! frame uses - `eframe::App`'s own trait methods, not a hand-rolled stand-
//! in for them), the same independent pattern
//! `tests/dialog_focus_move_grace.rs` already uses, with a gated fake
//! remote session (`tests/remote.rs`'s own `rig_with_gate` seam) so the
//! check can be held open deterministically instead of racing a real
//! background thread.

use std::path::Path;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;

use commander::app::{AppState, Dialog, Side};
use commander::command::Command;
use commander::net::Credentials;
use commander::panel::PanelState;
use commander::remote::localdir::{Call, FakeConnector, LocalDirFs};
use commander::remote::{Endpoint, HostKeyInfo, RemoteError, RemotePath, Scheme};
use commander::ui::CommanderApp;

fn srv() -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: "srv".to_string(),
        port: 22,
    }
}

fn host_key() -> HostKeyInfo {
    HostKeyInfo {
        key_type: "ED25519".to_string(),
        key_base64: "KEY-AAAA".to_string(),
        fingerprint: "SHA256:AAAA".to_string(),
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

fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
    [true, false]
        .into_iter()
        .map(|pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        })
        .collect()
}

/// Drives one frame through the *real* `eframe::App` path: `raw_input_hook`
/// first, exactly as `eframe` itself calls it, then `frame` - the same
/// pattern `tests/dialog_focus_move_grace.rs` uses, rebuilt independently
/// here rather than imported from it.
fn frame(
    app: &mut CommanderApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    use eframe::App as _;
    let mut input = windowed_input();
    input.events = events;
    app.raw_input_hook(ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
    out
}

fn idle(app: &mut CommanderApp, ctx: &egui::Context) -> egui::FullOutput {
    frame(app, ctx, Vec::new())
}

fn focused(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.memory(|m| m.focused())
}

fn field_id() -> egui::Id {
    egui::Id::new("transfer_dialog").with("text_field")
}

/// The centre of the painted text shape whose full text is exactly `text` -
/// the same shape-inspection idiom `src/ui/dialogs.rs`'s own
/// `painted_text_color` test helper uses, just returning a click point
/// instead of a colour.
fn text_center(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Pos2> {
    shapes.iter().find_map(|clipped| match &clipped.shape {
        egui::Shape::Text(ts) if ts.galley.job.text == text => {
            Some(ts.pos + ts.galley.rect.center().to_vec2())
        }
        _ => None,
    })
}

fn no_transfer_started(app: &CommanderApp) -> bool {
    app.state.ops.queued.is_empty()
        && app.state.ops.running.is_none()
        && app.state.ops.finished.is_none()
}

fn focus_row(panel: &mut PanelState, name: &str) {
    let idx = panel
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} not listed"));
    panel.cursor = idx;
}

/// A gated fake remote session wrapped in a real `CommanderApp`: `srv`'s
/// home folder (`/home/bob`) has a real `docs` folder inside it. The
/// gate's 3 starting tokens are spent on the initial `Open` (F41.2's
/// `home`+`stat`+`list`), so the Transfer dialog's own `CheckTarget` stat
/// blocks on the very next token sent - `tests/remote.rs`'s own
/// `rig_with_gate` seam, rebuilt independently here.
struct Rig {
    app: CommanderApp,
    ctx: egui::Context,
    gate_tx: mpsc::Sender<()>,
    srv_fs: Arc<LocalDirFs>,
    _dirs: Vec<tempfile::TempDir>,
}

fn rig() -> Rig {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("home").join("bob").join("docs")).expect("mkdir -p");
    let (tx, rx) = mpsc::channel();
    for _ in 0..3 {
        tx.send(()).expect("send");
    }
    let srv_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()).with_gate(rx));
    let connector = Arc::new(FakeConnector::new());
    connector.add_server(
        srv(),
        srv_fs.clone(),
        RemotePath::root().child("home").child("bob"),
    );
    connector.set_host_key(&srv(), Some(host_key()));
    connector.require_credentials(
        &srv(),
        Credentials {
            user: "bob".to_string(),
            password: "pw".to_string(),
        },
    );

    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("source.txt"), b"hello").expect("write source.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let mut state = AppState::new(left, right);
    state.remote_connector = connector;
    state
        .known_hosts
        .trust("srv", 22, &host_key())
        .expect("trust");
    state
        .open_typed_path(Side::Right, "sftp://bob:pw@srv")
        .expect("ok");

    let ctx = egui::Context::default();
    let mut app = CommanderApp::new(state);

    // The 3 pre-sent tokens let the connect/list handshake through
    // unblocked - a few idle frames (`CommanderApp::frame` calls
    // `AppState::poll_net` itself every pass) is all it takes.
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.state.right.path != Path::new("sftp://bob@srv/home/bob") {
        idle(&mut app, &ctx);
        assert!(Instant::now() < deadline, "never connected");
        std::thread::sleep(Duration::from_millis(2));
    }

    Rig {
        app,
        ctx,
        gate_tx: tx,
        srv_fs,
        _dirs: vec![root, left_dir, right_dir],
    }
}

#[test]
fn checking_disables_ok_and_the_field_and_restores_focus_after_a_failed_check() {
    let mut rig = rig();

    focus_row(&mut rig.app.state.left, "source.txt");
    rig.app.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.app.state.dialog {
        *text = "sftp://bob@srv/home/bob/docs".to_string();
    } else {
        panic!("expected Dialog::Transfer, got {:?}", rig.app.state.dialog);
    }
    rig.app.state.confirm_dialog();
    assert!(
        matches!(
            rig.app.state.dialog,
            Some(Dialog::Transfer {
                checking: Some(_),
                ..
            })
        ),
        "confirm_dialog should start the background check synchronously"
    );

    // Egui's own first-ever-open "sizing pass", then the first actually
    // visible, checking frame.
    idle(&mut rig.app, &rig.ctx);
    let out = idle(&mut rig.app, &rig.ctx);

    // Sanity: this really is the checking state being rendered, not some
    // stale frame.
    assert!(
        out.shapes.iter().any(|c| matches!(
            &c.shape,
            egui::Shape::Text(ts) if ts.galley.job.text == "Checking the target..."
        )),
        "the Checking line should be painted while checking is Some"
    );

    // The text field is disabled: typing does nothing to it.
    frame(&mut rig.app, &rig.ctx, vec![text_event('Z')]);
    match &rig.app.state.dialog {
        Some(Dialog::Transfer { text, .. }) => assert_eq!(
            text, "sftp://bob@srv/home/bob/docs",
            "the field must not accept typed input while checking"
        ),
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    // OK is genuinely disabled, not just greyed out: a real synthetic
    // click squarely on its own painted label does nothing.
    let ok_pos = text_center(&out.shapes, "OK").expect("OK is painted");
    frame(&mut rig.app, &rig.ctx, click_events(ok_pos));
    assert!(
        matches!(
            rig.app.state.dialog,
            Some(Dialog::Transfer {
                checking: Some(_),
                ..
            })
        ),
        "a click on the disabled OK button must not confirm the dialog"
    );
    assert!(
        no_transfer_started(&rig.app),
        "no job should ever have started"
    );

    // Enter cannot bypass it either - not even through
    // `resolve_dialog_enter`'s own "nothing is focused" default-confirm
    // fallback, since `AppState::confirm_dialog` itself is a no-op while
    // `checking` is `Some`, whatever (if anything) happens to be focused.
    frame(
        &mut rig.app,
        &rig.ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert!(
        matches!(
            rig.app.state.dialog,
            Some(Dialog::Transfer {
                checking: Some(_),
                ..
            })
        ),
        "Enter must not bypass the disabled OK while checking"
    );
    assert!(no_transfer_started(&rig.app));

    // Script the check to fail, then release the gate.
    rig.srv_fs.fail(
        Call::Stat(RemotePath::root().child("home").child("bob").child("docs")),
        RemoteError::PermissionDenied("denied".to_string()),
    );
    rig.gate_tx.send(()).expect("send");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        idle(&mut rig.app, &rig.ctx);
        if matches!(
            rig.app.state.dialog,
            Some(Dialog::Transfer { checking: None, .. })
        ) {
            break;
        }
        assert!(Instant::now() < deadline, "the check never finished");
        std::thread::sleep(Duration::from_millis(2));
    }
    match &rig.app.state.dialog {
        Some(Dialog::Transfer { error, .. }) => {
            assert!(error.is_some(), "a failed check should leave an error")
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }

    // One more frame for the field's own re-focus request (made the same
    // frame `checking` goes back to `false`) to actually land as focused.
    idle(&mut rig.app, &rig.ctx);
    assert_eq!(
        focused(&rig.ctx),
        Some(field_id()),
        "focus must return to the target field on its own, with no Tab or click"
    );

    // And the field really is interactive again now.
    frame(&mut rig.app, &rig.ctx, vec![text_event('Z')]);
    match &rig.app.state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            assert!(
                text.contains('Z'),
                "the field should accept input again: {text:?}"
            )
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}
