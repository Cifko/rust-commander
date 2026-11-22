//! Independent, external-crate acceptance pass for T236 (F45's capstone
//! task): the real Pack dialog, Alt+F5 and the two 5.23 help rows.
//!
//! Deliberately built from scratch on the public `commander::app`/
//! `commander::ui`/`commander::ops` API (the same "don't trust the crate's
//! own private test harness" rationale `tests/dialog_focus_move_grace.rs`
//! already spells out), rather than reusing `src/ui/mod.rs`'s own
//! `pack_dialog_tests` module - so a bug shared with that module's own
//! helpers can't also hide from this file. It specifically re-walks the
//! riskiest scenarios the fix round touched: the full keyboard flow end to
//! end through a real job and a real zip file on disk, a couple of
//! variations on the Space/arrow/Enter "keyboard trap" fix beyond the
//! existing regression test, one more batched-input variation, the two
//! KEY_HELP rows, focus surviving a forced dialog resize while the combo is
//! focused, and two of F45.1's refusal conditions (the bookmark and history
//! popups) that the programmer's own test list did not cover.

use std::fs::File;
use std::time::Duration;

use eframe::egui;

use commander::app::{AppState, BookmarkMenu, Dialog, HistoryMenu, Side};
use commander::ops::pack::level_label;
use commander::panel::PanelState;
use commander::ui::key_help::{Chords, HelpContext, Mods, KEY_HELP};
use commander::ui::keys::map_key;
use commander::ui::CommanderApp;
use zip::{CompressionMethod, ZipArchive};

fn windowed_input() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    }
}

fn sized_input(size: egui::Vec2) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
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

/// Drives one frame through the real `eframe::App` path: `raw_input_hook`
/// first (where the Pack level-stepping hook lives), exactly as `eframe`
/// itself calls it, then `run_ui` - built here by hand rather than via any
/// crate-private helper, same reasoning as `tests/dialog_focus_move_grace.rs`.
fn frame(app: &mut CommanderApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    use eframe::App as _;
    let mut input = windowed_input();
    input.events = events;
    app.raw_input_hook(ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
}

fn frame_sized(app: &mut CommanderApp, ctx: &egui::Context, size: egui::Vec2) {
    use eframe::App as _;
    let mut input = sized_input(size);
    app.raw_input_hook(ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
}

fn idle(app: &mut CommanderApp, ctx: &egui::Context) {
    frame(app, ctx, Vec::new());
}

fn open_and_settle(app: &mut CommanderApp, ctx: &egui::Context) {
    idle(app, ctx);
    idle(app, ctx);
}

fn focused(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.memory(|m| m.focused())
}

fn tab(app: &mut CommanderApp, ctx: &egui::Context, shift: bool) {
    let modifiers = if shift {
        egui::Modifiers::SHIFT
    } else {
        egui::Modifiers::NONE
    };
    frame(app, ctx, vec![key_event(egui::Key::Tab, modifiers)]);
    idle(app, ctx);
}

fn space(app: &mut CommanderApp, ctx: &egui::Context) {
    frame(
        app,
        ctx,
        vec![key_event(egui::Key::Space, egui::Modifiers::NONE)],
    );
}

fn enter(app: &mut CommanderApp, ctx: &egui::Context) {
    frame(
        app,
        ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
}

fn arrow(app: &mut CommanderApp, ctx: &egui::Context, key: egui::Key) {
    frame(app, ctx, vec![key_event(key, egui::Modifiers::NONE)]);
}

fn field_id() -> egui::Id {
    egui::Id::new("pack_dialog").with("name_field")
}

fn pack_level(app: &CommanderApp) -> u8 {
    match &app.state.dialog {
        Some(Dialog::Pack { level, .. }) => *level,
        other => panic!("expected Dialog::Pack, got {other:?}"),
    }
}

fn drain_input_queues(app: &mut CommanderApp, ctx: &egui::Context) {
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

fn app_rig() -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
    let left_dir = tempfile::tempdir().expect("left tempdir");
    std::fs::write(left_dir.path().join("a.txt"), b"hi").expect("write a.txt");
    let right_dir = tempfile::tempdir().expect("right tempdir");
    let mut left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    left.move_cursor(1); // off `[..]`, onto `a.txt`
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    (
        left_dir,
        right_dir,
        CommanderApp::new(AppState::new(left, right)),
    )
}

fn wait_for_jobs_to_finish(app: &mut CommanderApp, ctx: &egui::Context) {
    for _ in 0..500 {
        idle(app, ctx);
        if app.state.ops.running.is_none() && app.state.ops.queued.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("the pack job never finished draining");
}

fn open_alt_f5(app: &mut CommanderApp, ctx: &egui::Context) {
    frame(
        app,
        ctx,
        vec![key_event(egui::Key::F5, egui::Modifiers::ALT)],
    );
    assert!(
        matches!(app.state.dialog, Some(Dialog::Pack { .. })),
        "Alt+F5 should have opened Dialog::Pack"
    );
    open_and_settle(app, ctx);
}

// ---------------------------------------------------------------------------
// 1. The full real user flow, end to end, in one continuous test.
// ---------------------------------------------------------------------------

/// F45.1/F45.3/F45.4/F45.5/F45.6/F45.11: Alt+F5 on a real file, through the
/// real `CommanderApp::frame` path (no direct `AppState::dispatch`/
/// `confirm_dialog` calls) - opens the dialog, edits the name field by
/// typing (replacing the F3.1-style full selection), moves to the
/// compression-level combo, opens its list with Space, moves with the
/// arrows, confirms the picked level with Enter, confirms that level is what
/// is expected, then presses Enter again (combo focused, list closed = OK,
/// F45.4) to confirm the whole dialog - and finally waits for the real job
/// to run and checks the real zip file it leaves on disk, including its
/// actual compression method (F45.6).
#[test]
fn full_keyboard_flow_from_alt_f5_to_a_real_zip_file_on_disk() {
    let (_left_dir, right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();

    idle(&mut app, &ctx); // frame 0, matching normal startup
    open_alt_f5(&mut app, &ctx);
    assert_eq!(
        focused(&ctx),
        Some(field_id()),
        "the name field should be focused once the dialog is visible"
    );
    assert_eq!(pack_level(&app), 6, "sanity: starts at the default level");

    // Type over the fully-selected prefilled name.
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("mystuff".to_string())],
    );
    match &app.state.dialog {
        Some(Dialog::Pack { name, .. }) => assert_eq!(name, "mystuff"),
        other => panic!("expected Dialog::Pack, got {other:?}"),
    }

    // Field -> combo.
    tab(&mut app, &ctx, false);
    let combo = focused(&ctx).expect("the combo should be focused after one Tab");
    assert_ne!(combo, field_id());

    // Space opens the list; Down, Down moves the anchored highlight from 6
    // to 8; Enter picks it, closing the list but not the dialog.
    space(&mut app, &ctx);
    assert!(
        egui::ComboBox::is_open(&ctx, combo),
        "Space on the focused combo should open its list"
    );
    arrow(&mut app, &ctx, egui::Key::ArrowDown);
    arrow(&mut app, &ctx, egui::Key::ArrowDown);
    enter(&mut app, &ctx);
    assert_eq!(
        pack_level(&app),
        8,
        "Space+Down+Down+Enter from 6 should give 8"
    );
    assert!(
        !egui::ComboBox::is_open(&ctx, combo),
        "picking an entry should have closed the list"
    );
    assert!(
        app.state.dialog.is_some(),
        "picking a level must not itself confirm OK"
    );
    assert_eq!(
        focused(&ctx),
        Some(combo),
        "focus should be back on the combo button"
    );

    // Enter now (combo focused, list closed) is OK (F45.4) - confirms and
    // queues the real job.
    enter(&mut app, &ctx);
    assert!(
        app.state.dialog.is_none(),
        "Enter on the focused combo with its list closed should confirm OK"
    );

    wait_for_jobs_to_finish(&mut app, &ctx);
    let target = right_dir.path().join("mystuff.zip");
    assert!(
        target.exists(),
        "the pack job should have created {target:?}"
    );

    let mut archive = ZipArchive::new(File::open(&target).expect("open zip")).expect("valid zip");
    let entry = archive.by_name("a.txt").expect("a.txt entry present");
    assert_eq!(
        entry.compression(),
        CompressionMethod::Deflated,
        "level 8 should Deflate the entry (F45.6)"
    );
    drop(entry);
    let mut entry = archive.by_name("a.txt").expect("a.txt entry present");
    let mut contents = String::new();
    std::io::Read::read_to_string(&mut entry, &mut contents).expect("read a.txt");
    assert_eq!(
        contents, "hi",
        "the packed file's contents must be byte-identical"
    );
}

// ---------------------------------------------------------------------------
// 2. Keyboard-trap variations beyond the existing regression test.
// ---------------------------------------------------------------------------

/// UX review Finding 5's fix, a variation not in the existing regression
/// test: Space, Up, Enter from the default level 6 should land on 5 (one
/// step down from the anchored current level), not on the top of the list.
#[test]
fn space_up_enter_from_level_6_lands_on_5() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    open_alt_f5(&mut app, &ctx);
    tab(&mut app, &ctx, false); // field -> combo
    let combo = focused(&ctx).expect("combo focused");
    assert_eq!(pack_level(&app), 6, "sanity: starts at the default level");

    space(&mut app, &ctx);
    assert!(egui::ComboBox::is_open(&ctx, combo), "sanity: list open");
    arrow(&mut app, &ctx, egui::Key::ArrowUp);
    enter(&mut app, &ctx);

    assert_eq!(
        pack_level(&app),
        5,
        "Space+Up+Enter from 6 should land on 5"
    );
    assert!(
        !egui::ComboBox::is_open(&ctx, combo),
        "picking an entry should close the list"
    );
    assert!(app.state.dialog.is_some(), "picking must not confirm OK");
    assert_eq!(
        focused(&ctx),
        Some(combo),
        "focus should return to the combo"
    );
}

/// UX review Finding 5's fix, another variation: Space immediately followed
/// by Enter, with no arrow key in between, must keep the level unchanged
/// (the anchored highlight sits on the *current* level, 6, so picking it
/// back is a no-op) and still close the list without confirming OK.
#[test]
fn space_then_enter_with_no_arrows_keeps_level_6_and_closes_the_list() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    open_alt_f5(&mut app, &ctx);
    tab(&mut app, &ctx, false); // field -> combo
    let combo = focused(&ctx).expect("combo focused");
    assert_eq!(pack_level(&app), 6, "sanity: starts at the default level");

    space(&mut app, &ctx);
    assert!(egui::ComboBox::is_open(&ctx, combo), "sanity: list open");
    enter(&mut app, &ctx);

    assert_eq!(
        pack_level(&app),
        6,
        "Space+Enter with no arrows must leave the level unchanged"
    );
    assert!(
        !egui::ComboBox::is_open(&ctx, combo),
        "Enter on the already-anchored current entry should still close the list"
    );
    assert!(
        app.state.dialog.is_some(),
        "picking the (unchanged) level must not itself confirm OK"
    );
    assert_eq!(
        focused(&ctx),
        Some(combo),
        "focus should return to the combo"
    );
}

// ---------------------------------------------------------------------------
// 3. One more batched-input variation: combo focused, list CLOSED,
//    [Down, Down, Tab] in a single RawInput.
// ---------------------------------------------------------------------------

/// Reviewer MAJOR finding's fix (the ordering/stop-on-first-focus-move
/// rule), tried with a batch not in the existing 3 regression tests: with
/// the combo focused and its list *closed*, `[Down, Down, Tab]` together in
/// one frame should step the level twice (6 -> 8, consumed by the level
/// hook, since they come before the Tab) and then let Tab move focus away
/// from the combo normally (not consumed by the level hook at all, since it
/// is the first focus-moving key reached) - landing two Tabs before the
/// field wraps around again, proving focus ends up *past* the combo, not
/// still on it and not swallowed.
#[test]
fn down_down_tab_batch_with_combo_focused_list_closed_steps_level_and_moves_past_combo() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    open_alt_f5(&mut app, &ctx);
    tab(&mut app, &ctx, false); // field -> combo
    let combo = focused(&ctx).expect("combo focused");
    assert!(!egui::ComboBox::is_open(&ctx, combo), "sanity: list closed");
    assert_eq!(pack_level(&app), 6, "sanity: starts at the default level");

    frame(
        &mut app,
        &ctx,
        vec![
            key_event(egui::Key::ArrowDown, egui::Modifiers::NONE),
            key_event(egui::Key::ArrowDown, egui::Modifiers::NONE),
            key_event(egui::Key::Tab, egui::Modifiers::NONE),
        ],
    );
    drain_input_queues(&mut app, &ctx);

    assert_eq!(
        pack_level(&app),
        8,
        "the two batched Downs, both genuinely before the Tab, should have \
         raised the level from 6 to 8"
    );
    let after_batch = focused(&ctx);
    assert_ne!(
        after_batch,
        Some(combo),
        "the Tab in the same batch should have moved focus away from the combo"
    );

    // Two more Tabs should land back on the known name field id (tab order
    // is field, combo, OK, cancel, wrapping) - confirming the batch's own
    // Tab actually advanced focus to OK, one step past the combo, not to
    // some unrelated place and not leaving it stuck.
    tab(&mut app, &ctx, false);
    tab(&mut app, &ctx, false);
    assert_eq!(
        focused(&ctx),
        Some(field_id()),
        "two more Tabs from just past the combo should wrap back to the field"
    );
}

// ---------------------------------------------------------------------------
// 4. KEY_HELP coverage, independently re-checked.
// ---------------------------------------------------------------------------

/// F44.8/5.23: independently confirms both new rows, including the
/// `Dialogs` section's `Up`/`Down` row despite it being `Unchecked` rather
/// than a checked chord - `Unchecked` is the *correct* choice here (not an
/// oversight) because this row's real mapper is `keys::map_pack_level_key`,
/// a function distinct from the `Dialogs` section's own designated mapper
/// (`keys::map_dialog_key`, which only ever recognises Enter/Escape and
/// never the arrows) - so the row is deliberately exempt from the coverage
/// test's "lists every chord the section's mapper accepts" check, which
/// would otherwise demand `map_dialog_key(ArrowUp/ArrowDown, NONE)` answer
/// `Some`, which it correctly never does.
#[test]
fn key_help_has_both_new_rows_and_the_dialogs_row_is_consistently_unchecked() {
    let panels = KEY_HELP
        .iter()
        .find(|s| s.context == HelpContext::Panels)
        .expect("KEY_HELP has a Panels section");
    let alt_f5_row = panels
        .rows
        .iter()
        .find(|r| r.keys == "Alt+F5")
        .expect("Panels section should list an Alt+F5 row");
    assert_eq!(alt_f5_row.action, "Pack into a zip file in the other panel");
    match alt_f5_row.chords {
        Chords::Keys(pairs) => {
            assert_eq!(pairs, [(egui::Key::F5, Mods::Alt)].as_slice());
        }
        _ => panic!("expected a checked Keys chord for Alt+F5"),
    }
    // The chord is real: `map_key` genuinely answers `Some(Command::Pack)`
    // for exactly this chord.
    assert_eq!(
        map_key(egui::Key::F5, egui::Modifiers::ALT),
        Some(commander::command::Command::Pack)
    );

    let dialogs = KEY_HELP
        .iter()
        .find(|s| s.context == HelpContext::Dialogs)
        .expect("KEY_HELP has a Dialogs section");
    let level_row = dialogs
        .rows
        .iter()
        .find(|r| r.keys == "Up / Down")
        .expect("Dialogs section should list an Up / Down row");
    assert_eq!(
        level_row.action,
        "In the Pack dialog's compression level: lower / raise the level"
    );
    assert!(
        matches!(level_row.chords, Chords::Unchecked),
        "the Dialogs row's real mapper (map_pack_level_key) differs from \
         the section's own designated mapper (map_dialog_key), so this row \
         must stay Unchecked, not a checked Keys/Letters/KeysLogicalNone \
         chord that the coverage test would wrongly demand of map_dialog_key"
    );
    // Structural sanity every row in every section must meet (F44.8's own
    // "no empty section/row" checks) - re-confirmed here for this row
    // specifically, independent of trusting the crate's own coverage test.
    assert!(!level_row.keys.is_empty());
    assert!(!level_row.action.is_empty());
}

// ---------------------------------------------------------------------------
// 5. Focus survives a forced dialog resize while the combo has focus.
// ---------------------------------------------------------------------------

/// `dialogs::restore_focus_lost_to_forced_resize`'s own `extra_ids` must
/// include the level combo's real widget id (a code-review finding from
/// this task's fix round), not only the name field's - checked here by
/// genuinely focusing the combo, narrowing the window (egui's own forced,
/// invisible sizing pass for a dialog whose max width just changed), and
/// confirming both that focus is reported back on the combo *and* that an
/// arrow key right after the resize still steps the level - the same
/// "flag plus actual effect" proof `mkdir_field_keeps_focus_and_keeps_
/// working_after_the_window_narrows` (src/ui/mod.rs) already uses for the
/// text-field case.
#[test]
fn combo_keeps_focus_and_keeps_stepping_the_level_after_the_window_narrows() {
    const WIDE: egui::Vec2 = egui::vec2(2000.0, 900.0);
    const NARROW: egui::Vec2 = egui::vec2(440.0, 420.0);

    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();

    frame_sized(&mut app, &ctx, WIDE); // warm-up
    frame_sized(&mut app, &ctx, WIDE); // opens nothing yet; just settles

    open_alt_f5(&mut app, &ctx);
    tab(&mut app, &ctx, false); // field -> combo
    let combo = focused(&ctx).expect("combo should be focused");
    assert_eq!(pack_level(&app), 6, "sanity: starts at the default level");

    // Prove the combo genuinely works before the resize.
    arrow(&mut app, &ctx, egui::Key::ArrowDown);
    assert_eq!(
        pack_level(&app),
        7,
        "sanity: Down steps the level before resizing"
    );

    // The window narrows (`dialogs::modal_needs_resize`'s own forced,
    // invisible resize pass)...
    frame_sized(&mut app, &ctx, NARROW);
    // ...then the first actually-visible frame at the new size.
    frame_sized(&mut app, &ctx, NARROW);

    assert_eq!(
        focused(&ctx),
        Some(combo),
        "the combo must still be focused after the window narrows while \
         the dialog stays open"
    );

    // Functional proof, not just the flag: a Down right after the resize
    // must still reach the level-stepping hook.
    arrow(&mut app, &ctx, egui::Key::ArrowDown);
    assert_eq!(
        pack_level(&app),
        8,
        "a Down right after the resize must still step the level, proving \
         focus was genuinely restored end-to-end"
    );
}

// ---------------------------------------------------------------------------
// 6. Two more F45.1 refusal conditions, not in the programmer's own test
//    list: the bookmark popup and the history popup.
// ---------------------------------------------------------------------------

/// F45.1: "It does nothing while... the bookmark popup... is open (it takes
/// every key)" - not covered by the programmer's own test (which only tried
/// the command line, the drive menu and the path field).
#[test]
fn alt_f5_does_nothing_while_the_bookmark_popup_is_open() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    idle(&mut app, &ctx);
    app.state.bookmark_menu = Some(BookmarkMenu {
        side: Side::Left,
        highlighted: 0,
        error: None,
        nav_generation: 0,
    });

    frame(
        &mut app,
        &ctx,
        vec![key_event(egui::Key::F5, egui::Modifiers::ALT)],
    );

    assert!(
        app.state.dialog.is_none(),
        "Alt+F5 must do nothing while the bookmark popup is open"
    );
    assert!(
        app.state.bookmark_menu.is_some(),
        "the bookmark popup must stay open too - Alt+F5 is swallowed by it \
         entirely, not merely ignored by the rest of the app"
    );
}

/// F45.1: "It does nothing while... the history popup... is open" - also
/// not covered by the programmer's own test list.
///
/// The command line field is given real focus first and left focused
/// (`ui/mod.rs`'s own F30.8 rule closes the history popup the very same
/// frame if a press has already moved focus away from both the popup and
/// the field - an artificial `history_menu = Some(..)` with the field never
/// focused at all would trip that rule for an unrelated reason and fail
/// this test for the wrong reason, not because of Alt+F5 at all).
#[test]
fn alt_f5_does_nothing_while_the_history_popup_is_open() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    idle(&mut app, &ctx);
    ctx.memory_mut(|m| m.request_focus(commander::ui::command_line::command_line_id()));
    idle(&mut app, &ctx);
    assert!(
        ctx.memory(|m| m.has_focus(commander::ui::command_line::command_line_id())),
        "sanity: the command line should have focus"
    );
    app.state.history_menu = Some(HistoryMenu {
        highlighted: None,
        query: String::new(),
        nav_generation: 0,
    });
    idle(&mut app, &ctx);
    assert!(
        app.state.history_menu.is_some(),
        "sanity: the history popup should still be open with the field \
         focused"
    );

    frame(
        &mut app,
        &ctx,
        vec![key_event(egui::Key::F5, egui::Modifiers::ALT)],
    );

    assert!(
        app.state.dialog.is_none(),
        "Alt+F5 must do nothing while the history popup is open"
    );
    assert!(
        app.state.history_menu.is_some(),
        "the history popup must stay open too"
    );
}

/// F10.2's existing precedent (`ctrl_comma_opens_settings_and_arrow_down_
/// still_moves_the_cursor_through_a_real_frame`, src/ui/mod.rs), tried for
/// Alt+F5 specifically: the Settings window is a separate, non-modal native
/// viewport (DESIGN.md 5.4 "Windows"/F10.2), so unlike every condition in
/// `F45.2` it is deliberately *not* a blocking condition - the main window's
/// panels keep taking keyboard input as usual while it is open, so Alt+F5
/// must still open the Pack dialog. Included here (rather than assuming the
/// "does nothing" shape the task brief's own example suggested) because the
/// correct, spec-backed answer for this one condition is actually the
/// opposite - trying it for real, rather than assuming, is the point.
#[test]
fn alt_f5_still_opens_the_dialog_while_the_settings_window_is_open() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    idle(&mut app, &ctx);

    frame(
        &mut app,
        &ctx,
        vec![key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        )],
    );
    assert!(
        app.state.settings_window.is_some(),
        "sanity: Ctrl+, should have opened the Settings window"
    );

    frame(
        &mut app,
        &ctx,
        vec![key_event(egui::Key::F5, egui::Modifiers::ALT)],
    );

    assert!(
        matches!(app.state.dialog, Some(Dialog::Pack { .. })),
        "F10.2: Alt+F5 must still open the Pack dialog while the (non-modal) \
         Settings window is open"
    );
    assert!(
        app.state.settings_window.is_some(),
        "opening the Pack dialog must not have closed the Settings window"
    );
}

/// The Queue window's own non-modal precedent (F16, `AppState::
/// open_queue_window`) - same reasoning as the Settings case above.
#[test]
fn alt_f5_still_opens_the_dialog_while_the_queue_window_is_open() {
    let (_left_dir, _right_dir, mut app) = app_rig();
    let ctx = egui::Context::default();
    idle(&mut app, &ctx);

    app.state.open_queue_window();
    assert!(
        app.state.queue_window,
        "sanity: the Queue window should be open"
    );
    idle(&mut app, &ctx);

    frame(
        &mut app,
        &ctx,
        vec![key_event(egui::Key::F5, egui::Modifiers::ALT)],
    );

    assert!(
        matches!(app.state.dialog, Some(Dialog::Pack { .. })),
        "Alt+F5 must still open the Pack dialog while the (non-modal) Queue \
         window is open"
    );
    assert!(
        app.state.queue_window,
        "opening the Pack dialog must not have closed the Queue window"
    );
}

/// Sanity check for `level_label`, re-asserting F45.3's exact ten entries
/// independently of `src/ops/pack.rs`'s own unit tests (public API, cheap to
/// re-check here alongside the dialog's own behaviour).
#[test]
fn level_label_matches_f45_3_exactly() {
    let expected = [
        "0 (no compression)",
        "1 (fastest)",
        "2",
        "3",
        "4",
        "5",
        "6 (default)",
        "7",
        "8",
        "9 (smallest file)",
    ];
    for (n, want) in expected.iter().enumerate() {
        assert_eq!(level_label(n as u8), *want);
    }
}
