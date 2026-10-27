//! Regression test for Finding 9/T112 (UX review, not a T49/T54 acceptance
//! criterion): "typing a long destination into the F5 Copy dialog very
//! quickly and pressing Enter right after sometimes submits a path missing
//! its last 1-2 characters". This reproduces the reported scenario
//! end-to-end through a real `CommanderApp::frame` call (not just
//! `AppState::dispatch`), per the tester's brief to "exercise the real
//! thing" for this specific report.
//!
//! Root cause: `ui/mod.rs::handle_keyboard` consumes Enter and calls
//! `AppState::confirm_dialog` (which reads `Dialog::Transfer`'s `text` field
//! directly) *before* `ui/dialogs.rs::text_input_modal_with_focus_snapshot`
//! ever builds this frame's `TextEdit`, which is the thing that actually
//! applies this frame's pending `Event::Text` characters to that same `text`
//! field. If a batch of keystrokes and the Enter keypress all arrive in the
//! *same* `RawInput` (one frame), resolving Enter immediately would read the
//! field's value from *before* this frame's typing was ever applied and,
//! because the dialog closes before `dialogs::show` runs, the pending
//! `Event::Text`s would then simply never be read by anything - the
//! characters silently dropped rather than merely delayed. Fixed by
//! `handle_keyboard` deferring that Enter to the next frame (`AppState::
//! pending_dialog_enter`) whenever it follows a same-batch text-field edit
//! while a MkDir/Transfer/Credentials field is open - the same mechanism
//! Finding 21/T112 already used for a same-batch Tab-then-Enter.

use eframe::egui;

use commander::app::{AppState, Dialog};
use commander::command::Command;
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

fn text_events(s: &str) -> Vec<egui::Event> {
    s.chars()
        .map(|c| egui::Event::Text(c.to_string()))
        .collect()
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

/// Builds a `CommanderApp` with the F5 Copy dialog already open for a single
/// source file, prefilled per F3.1 (fully selected, pointed at the other
/// panel).
fn app_with_copy_dialog_open() -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("a.txt"), b"hello").expect("write a.txt");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    // Row 0 is `..` (non-root temp dir); move the cursor onto `a.txt`
    // before F5, the same as `tests/app.rs`'s own Copy-dialog tests do.
    let idx = state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    state.left.cursor = idx;
    state.dispatch(Command::Copy);
    assert!(
        matches!(state.dialog, Some(Dialog::Transfer { .. })),
        "sanity: F5 should have opened Dialog::Transfer"
    );
    (left_dir, right_dir, CommanderApp::new(state))
}

/// Reproduces the reported scenario end to end: the user types a brand new
/// destination path over the dialog's pre-selected text, but the very last
/// character and the Enter keypress both land in the same input batch
/// (simulating a fast typist/automation outrunning the frame rate).
///
/// Fixed by Finding 9/T112: `ui/mod.rs::handle_keyboard`'s dialog branch now
/// defers an Enter that follows a same-batch `Event::Text` character (while
/// a `Dialog::MkDir`/`Dialog::Transfer`/`Dialog::Credentials` text field is
/// open) to the next frame, via the same `AppState::pending_dialog_enter`
/// mechanism Finding 21/T112 already used for a same-batch Tab-then-Enter -
/// the dialog stays open for the rest of this frame, so `ui/dialogs.rs`'s
/// `TextEdit` still applies the character before the deferred Enter is
/// resolved, one frame later, against the now-complete `text`.
#[test]
fn enter_in_the_same_batch_as_the_final_keystroke_must_not_drop_it() {
    let (_left_dir, right_dir, mut app) = app_with_copy_dialog_open();
    let ctx = egui::Context::default();

    // Frame 1: settle egui's first-ever-open "sizing pass" for the modal
    // (see `ui/dialogs.rs::text_input_modal`'s own doc comment) so the field
    // is actually focused and visible from frame 2 onward.
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();

    let intended_name = "renamed_file.bin";
    let full_path = right_dir.path().join(intended_name);
    let full_path_str = full_path.to_string_lossy().into_owned();
    let (all_but_last, last_char) = {
        let mut chars: Vec<char> = full_path_str.chars().collect();
        let last = chars.pop().expect("non-empty path");
        (chars.into_iter().collect::<String>(), last)
    };

    // Frame 2: type everything except the destination's last character.
    // The field starts fully selected (F3.1), so the first character here
    // replaces the old prefilled text with this brand-new path.
    let mut raw_input = windowed_input();
    raw_input.events = text_events(&all_but_last);
    let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
    out.textures_delta.clear();

    match &app.state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            assert_eq!(
                text, &all_but_last,
                "sanity: frame 2 alone should have applied all of its own \
                 Event::Text characters to the field"
            );
        }
        other => panic!("expected the dialog still open as Dialog::Transfer, got {other:?}"),
    }

    // Frame 3: the final character and Enter arrive together, in the same
    // RawInput - what a very fast typist/automation hitting Enter right
    // after the last keystroke looks like from egui's perspective. With the
    // Finding 9/T112 fix, this Enter is deferred (`AppState::pending_dialog_
    // enter`) rather than resolved against the pre-character `text` - the
    // dialog must still be open afterwards, now holding the complete path,
    // and no job may have been submitted yet.
    let mut raw_input = windowed_input();
    raw_input.events = vec![egui::Event::Text(last_char.to_string()), enter_event()];
    let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
    out.textures_delta.clear();

    match &app.state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            assert_eq!(
                text, &full_path_str,
                "the combined Text+Enter frame must still let this frame's \
                 TextEdit apply the final character before the deferred \
                 Enter resolves"
            );
        }
        other => panic!(
            "the combined Text+Enter frame must defer Enter rather than \
             resolve it against the stale, pre-character text - expected \
             the dialog still open as Dialog::Transfer, got {other:?}"
        ),
    }
    assert!(
        app.state.ops.running.is_none(),
        "the combined Text+Enter frame must not submit the job yet"
    );

    // Frame 4: idle (no new input). The deferred Enter resolves here,
    // against the now-complete `text`, and submits the copy job.
    let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
    out.textures_delta.clear();

    assert!(
        app.state.dialog.is_none(),
        "the deferred Enter should have confirmed and closed the dialog"
    );

    // Checked on disk, not via `app.state.ops.running`/`queued`: this
    // frame's own `self.state.jobs.poll()` (called later in the same
    // `frame` this job was just submitted from) can race the job's worker
    // thread finishing a 5-byte copy near-instantly, moving it straight
    // from `running` to `finished` within this very frame - the file
    // actually landing at the full, correctly-spelled destination is what
    // this test cares about either way.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !full_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        full_path.exists(),
        "the submitted destination should be the full path the user typed \
         ({full_path:?}), including the final character typed in the same \
         batch as Enter. If this fails, the last keystroke was silently \
         dropped because AppState::confirm_dialog (called from ui/mod.rs::\
         handle_keyboard, which runs before ui/dialogs.rs ever builds this \
         frame's TextEdit) read the dialog's `text` field before this \
         frame's Event::Text was ever applied to it, and then closed the \
         dialog before anything else had a chance to apply it."
    );
    assert_eq!(
        std::fs::read(&full_path).expect("read copied file"),
        b"hello",
        "the file copied to the full destination should have the source's \
         contents"
    );
}
