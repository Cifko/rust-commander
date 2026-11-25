//! Independent tester's acceptance pass for T219 (F44: the Keyboard
//! shortcuts window, `src/ui/key_help_view.rs`), against DESIGN.md F44.2,
//! F44.3, F44.4, F44.5, F44.6 and F44.9's own "PageDown scrolls the list;
//! Esc closes it, and the main window's state is unchanged" example.
//!
//! Deliberately independent of both the programmer's own
//! `src/ui/key_help_view.rs` `#[cfg(test)]` module and the reviewers'
//! targeted fix-round tests there (the mutation-tested key-column-width
//! calc, the scroll-clamping edge cases, the exit-path state clearing):
//! these scenarios drive the real, full keyboard path - a real
//! `commander::ui::CommanderApp::frame` call, with a genuine non-embedded
//! immediate viewport for the Keyboard shortcuts window so that an event
//! fed only to its own input can never be misread as having also reached
//! the main window (the same isolation `ui/mod.rs::key_help_view::tests::
//! f5_sent_only_to_the_key_help_viewport_does_not_open_the_copy_dialog`
//! proves for a panel command) - rather than calling `key_help_view::
//! show_window` directly.

use std::cell::RefCell;
use std::rc::Rc;

use commander::app::{AppState, Side};
use commander::panel::PanelState;
use commander::ui::CommanderApp;
use eframe::egui;

/// The main window's own screen size for every root pass below - plenty
/// big for the two panels, unrelated to the Keyboard shortcuts window's own
/// 640x560 (F44.3).
const ROOT_SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

/// The Keyboard shortcuts window's own real initial size (F44.3), used for
/// the real child viewport below so its `egui::ScrollArea` sizes itself
/// against the genuine window, not an inflated test rect.
const KEY_HELP_SIZE: egui::Vec2 = egui::vec2(640.0, 560.0);

fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// Two distinct, non-empty temp directories - the left marked and
/// positioned away from row 0, so "the main window's own state" below has
/// something to actually disturb if the Keyboard shortcuts window ever
/// leaked an event into it.
fn app_with_marked_left() -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::File::create(left_dir.path().join(name)).expect("create file");
    }
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.active = Side::Left;
    state.left.cursor = 2;
    state.left.toggle_mark_at(1);
    (left_dir, right_dir, CommanderApp::new(state))
}

/// One whole root-viewport frame of `app`, at [`ROOT_SIZE`].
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

/// The event channel [`install_key_help_viewport`] drains every pass to
/// feed its own child viewport's input.
type EventChannel = Rc<RefCell<Vec<egui::Event>>>;
/// The shape channel [`install_key_help_viewport`] overwrites every pass
/// with that pass's own painted shapes.
type ShapeChannel = Rc<RefCell<Vec<egui::epaint::ClippedShape>>>;

/// A real, non-embedded immediate-viewport renderer sized `size`: every
/// pass, it feeds the child viewport the events currently queued in the
/// returned event channel (draining it, so a test can hand the Keyboard
/// shortcuts window its own events without those events ever touching the
/// root's own `RawInput`), and stashes that same pass's own painted shapes
/// into the returned shape channel, overwriting whatever was there before -
/// "this window's own last painted frame", read back by [`text_position`]
/// below. There is exactly one such child viewport in this app
/// (`key_help_window`), so one pair of channels is all any test here needs.
fn install_key_help_viewport(
    ctx: &egui::Context,
    size: egui::Vec2,
) -> (EventChannel, ShapeChannel) {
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
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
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

/// The top-left position of the first painted text shape whose exact text
/// is `text`, if any - used below against section titles, which are unique
/// strings across the whole `KEY_HELP` table (`ui/key_help.rs::tests::
/// section_order_and_titles_match_f44_4` already pins there being no
/// duplicate title), so the first match is unambiguous.
fn text_position(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Pos2> {
    fn walk(shape: &egui::Shape, text: &str, out: &mut Option<egui::Pos2>) {
        if out.is_some() {
            return;
        }
        match shape {
            egui::Shape::Text(text_shape) => {
                if text_shape.galley.job.text == text {
                    *out = Some(text_shape.pos);
                }
            }
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    walk(s, text, out);
                }
            }
            _ => {}
        }
    }
    let mut out = None;
    for clipped in shapes {
        walk(&clipped.shape, text, &mut out);
        if out.is_some() {
            break;
        }
    }
    out
}

/// Like [`text_position`], but for text that is *not* unique across the
/// whole table (several sections, including, since F51.11/T270, `Panels`
/// itself, have their own `Esc` row) - returns the painted position closest
/// below `min_y`, so a caller stepping down through one section's own rows
/// in order (as `quick_search_section_rows_render_with_correct_key_action_
/// pairing` does, passing the previous row's own `y`) always finds *that*
/// section's row, never an identically-labelled row from an earlier
/// section.
fn text_position_after(
    shapes: &[egui::epaint::ClippedShape],
    text: &str,
    min_y: f32,
) -> Option<egui::Pos2> {
    fn walk(shape: &egui::Shape, text: &str, min_y: f32, out: &mut Option<egui::Pos2>) {
        match shape {
            egui::Shape::Text(text_shape) => {
                if text_shape.galley.job.text == text
                    && text_shape.pos.y > min_y
                    && out.is_none_or(|current| text_shape.pos.y < current.y)
                {
                    *out = Some(text_shape.pos);
                }
            }
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    walk(s, text, min_y, out);
                }
            }
            _ => {}
        }
    }
    let mut out = None;
    for clipped in shapes {
        walk(&clipped.shape, text, min_y, &mut out);
    }
    out
}

fn is_painted(shapes: &[egui::epaint::ClippedShape], text: &str) -> bool {
    text_position(shapes, text).is_some()
}

fn main_state_snapshot(app: &CommanderApp) -> (usize, Side, bool) {
    (
        app.state.left.cursor,
        app.state.active,
        app.state.left.is_marked(1),
    )
}

/// F44.1/F44.2/F44.3/F44.6/F44.9: the full real flow, end to end -
/// `CommanderApp::frame` (not any internal function) opens the window with
/// plain F1, Down/PageDown/End/Home/Up/PageUp each move the real
/// `egui::ScrollArea` sensibly (checked by tracking two real section
/// titles' own painted positions across passes, not by reading
/// `key_help_view`'s own private persisted-offset state, which this test
/// cannot name), Esc closes it, and the main window's cursor, active panel
/// and marks never move - at every single step along the way, not just at
/// the end.
#[test]
fn key_help_full_flow_scrolls_sensibly_and_closes_leaving_main_window_untouched() {
    let (_left_dir, _right_dir, mut app) = app_with_marked_left();
    let ctx = egui::Context::default();
    let (events, shapes) = install_key_help_viewport(&ctx, KEY_HELP_SIZE);
    settle(&ctx, &mut app);

    let baseline = main_state_snapshot(&app);
    assert!(!app.state.key_help_window, "sanity: closed before F1");

    // Plain F1 from the main panels opens the window (F44.1), in the same
    // frame - its own real viewport gets painted immediately.
    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
    );
    assert!(
        app.state.key_help_window,
        "F1 should have opened the window"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "opening the window must not touch the cursor, active panel or marks"
    );

    let panels_y0 = text_position(&shapes.borrow(), "Panels")
        .unwrap_or_else(|| panic!("expected the \"Panels\" section title to be painted at the top"))
        .y;
    assert!(
        !is_painted(&shapes.borrow(), "This window"),
        "sanity: the last section must not be visible yet at offset 0"
    );

    // Down (ArrowDown, F44.6): one body-font row up.
    events
        .borrow_mut()
        .push(key_press(egui::Key::ArrowDown, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    let panels_y1 = text_position(&shapes.borrow(), "Panels")
        .expect("\"Panels\" should still be visible after a single line scroll")
        .y;
    assert!(
        panels_y1 < panels_y0,
        "Down should have moved the content up a little: {panels_y0} -> {panels_y1}"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "Down sent to the key-help viewport must not touch the main window"
    );

    // PageDown: a much bigger jump than a single Down - scrolls "Panels"
    // clean off the top of the (real, 640x560) viewport.
    events
        .borrow_mut()
        .push(key_press(egui::Key::PageDown, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    assert!(
        !is_painted(&shapes.borrow(), "Panels"),
        "PageDown should have scrolled well past the \"Panels\" title"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "PageDown must not touch the main window"
    );

    // End: all the way to the bottom - the very last section becomes
    // visible.
    events
        .borrow_mut()
        .push(key_press(egui::Key::End, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    assert!(
        is_painted(&shapes.borrow(), "This window"),
        "End should have reached the bottom (the last section's own title)"
    );
    assert!(
        !is_painted(&shapes.borrow(), "Panels"),
        "at the bottom, \"Panels\" (the 2nd of 14 sections) must be long gone"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "End must not touch the main window"
    );

    // Home: back to exactly the top - "Panels" reappears at the same
    // position it started at.
    events
        .borrow_mut()
        .push(key_press(egui::Key::Home, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    let panels_y_home = text_position(&shapes.borrow(), "Panels")
        .expect("Home should bring \"Panels\" back into view");
    assert!(
        (panels_y_home.y - panels_y0).abs() <= 0.5,
        "Home should land at exactly the same top position as the very \
         first frame: {panels_y0} vs {}",
        panels_y_home.y
    );
    assert!(
        !is_painted(&shapes.borrow(), "This window"),
        "back at the top, the last section must not still be visible"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "Home must not touch the main window"
    );

    // Up, already at the top: must clamp sensibly at 0, not go further
    // (there is nothing above the first section) or jump anywhere else.
    events
        .borrow_mut()
        .push(key_press(egui::Key::ArrowUp, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    let panels_y_up = text_position(&shapes.borrow(), "Panels")
        .expect("\"Panels\" should still be visible after Up at the top");
    assert!(
        (panels_y_up.y - panels_y0).abs() <= 0.5,
        "Up at the top must stay clamped at the same position: {panels_y0} vs {}",
        panels_y_up.y
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "Up must not touch the main window"
    );

    // PageUp, still at the top: same clamp.
    events
        .borrow_mut()
        .push(key_press(egui::Key::PageUp, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    let panels_y_pageup = text_position(&shapes.borrow(), "Panels")
        .expect("\"Panels\" should still be visible after PageUp at the top");
    assert!(
        (panels_y_pageup.y - panels_y0).abs() <= 0.5,
        "PageUp at the top must stay clamped at the same position: {panels_y0} vs {}",
        panels_y_pageup.y
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "PageUp must not touch the main window"
    );

    // Esc (F44.3/F44.9): closes the window, main window still untouched.
    events
        .borrow_mut()
        .push(key_press(egui::Key::Escape, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    assert!(
        !app.state.key_help_window,
        "Esc should have closed the window"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "closing the window must not touch the main window either"
    );
}

/// F44.1/F44.9: "F1 in the main window again: still one window, brought to
/// the front" - checked here by proving it is literally the *same*
/// persisted window, not a fresh replacement: scroll to the very bottom,
/// press F1 a second time, and confirm the window is still scrolled to the
/// bottom afterwards (a fresh window would have reset to the top). Also
/// confirms the real viewport output reports exactly one non-root viewport
/// after the second press, and that it is sent a real
/// `ViewportCommand::Focus` (F10.3's precedent) - not just that the
/// `key_help_window`/`key_help_focus_request` booleans look right, which
/// `ui/mod.rs::key_help_acceptance_tests::two_f1_presses_keep_one_window_
/// and_set_focus_request_from_the_second_on` already covers.
#[test]
fn second_f1_press_keeps_the_same_window_not_a_fresh_one() {
    let (_left_dir, _right_dir, mut app) = app_with_marked_left();
    let ctx = egui::Context::default();
    let (events, shapes) = install_key_help_viewport(&ctx, KEY_HELP_SIZE);
    settle(&ctx, &mut app);
    let baseline = main_state_snapshot(&app);

    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
    );
    assert!(app.state.key_help_window, "first F1 should open the window");

    events
        .borrow_mut()
        .push(key_press(egui::Key::End, egui::Modifiers::NONE));
    root_frame(&ctx, &mut app, Vec::new());
    assert!(
        is_painted(&shapes.borrow(), "This window"),
        "sanity: End should have scrolled to the bottom"
    );

    let out = root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
    );
    assert!(
        app.state.key_help_window,
        "a second F1 must keep the window open, not toggle it closed"
    );

    let key_help_id = egui::ViewportId::from_hash_of("key_help_window");
    let non_root_viewports: Vec<&egui::ViewportId> = out
        .viewport_output
        .keys()
        .filter(|id| **id != egui::ViewportId::ROOT)
        .collect();
    assert_eq!(
        non_root_viewports,
        vec![&key_help_id],
        "exactly one non-root viewport (the Keyboard shortcuts window) \
         should exist after the second F1 press, got {non_root_viewports:?}"
    );
    let commands = &out
        .viewport_output
        .get(&key_help_id)
        .expect("the key-help viewport should be reported this pass")
        .commands;
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Focus)),
        "the second F1 press should send a real Focus command to bring \
         the existing window to the front, got {commands:?}"
    );

    assert!(
        is_painted(&shapes.borrow(), "This window"),
        "the second F1 press must have brought the *same* window (still \
         scrolled to the bottom) to the front, not opened a fresh one \
         reset back to the top"
    );
    assert!(
        !is_painted(&shapes.borrow(), "Panels"),
        "sanity: if this were a fresh window reset to the top, \"Panels\" \
         would be visible again - it must not be"
    );
    assert_eq!(
        main_state_snapshot(&app),
        baseline,
        "none of this should ever touch the main window's cursor, active \
         panel or marks"
    );
}

/// F44.4 (section 3 of 14, "Quick search (Alt+letter)"): independently
/// transcribed straight from DESIGN.md 5.23's own table (not from
/// `ui/key_help.rs::KEY_HELP`, so a copy/paste slip between the two would
/// be caught rather than cancelled out), verified against the real painted
/// output of a real `CommanderApp::frame` pass - not just the data table,
/// which `tests/key_help_t218_acceptance.rs` (T218, a different task) and
/// the reviewers' own generic, every-section checks in
/// `ui/key_help_view.rs` already do. A section neither T218's five
/// hand-picked spot-checks (`Panels`, `Command line`, the history popup,
/// the bookmark popup, `Viewer`) nor this file's own other two tests
/// above (which track the `Panels`/`This window` titles, never this
/// section's own rows) touch by name.
#[test]
fn quick_search_section_rows_render_with_correct_key_action_pairing() {
    let (_left_dir, _right_dir, mut app) = app_with_marked_left();
    let ctx = egui::Context::default();
    // Tall enough that the 3rd of 14 sections is never clipped out, so no
    // scrolling is needed to see every one of its rows at once.
    let (_events, shapes) = install_key_help_viewport(&ctx, egui::vec2(640.0, 4000.0));
    settle(&ctx, &mut app);

    root_frame(
        &ctx,
        &mut app,
        vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
    );
    assert!(
        app.state.key_help_window,
        "sanity: F1 should have opened the window"
    );

    let shapes = shapes.borrow();
    let title = "Quick search (Alt+letter)";
    let rows: [(&str, &str); 5] = [
        (
            "Letters and digits",
            "Add to the search text (Alt may stay held)",
        ),
        ("Down / Up", "Next / previous match"),
        ("Backspace", "Delete the last search character"),
        ("Esc", "Close the search"),
        (
            "Any other key",
            "Close the search, then do its usual action",
        ),
    ];

    let title_pos =
        text_position(&shapes, title).unwrap_or_else(|| panic!("expected {title:?} to be painted"));
    let panels_pos =
        text_position(&shapes, "Panels").expect("expected \"Panels\" to be painted above it");
    let command_line_pos = text_position(&shapes, "Command line")
        .expect("expected \"Command line\" to be painted below it");
    assert!(
        panels_pos.y < title_pos.y,
        "{title:?} should be painted below \"Panels\" (section 2 of 14)"
    );
    assert!(
        title_pos.y < command_line_pos.y,
        "{title:?} should be painted above \"Command line\" (section 4 of 14)"
    );

    let mut previous_y = title_pos.y;
    for (keys, action) in rows {
        // `text_position_after` (not plain `text_position`): `Esc` is no
        // longer unique to this section once Panels gets its own F51.11
        // row above it, so the plain "first match anywhere" lookup would
        // find that earlier row instead of this section's own.
        let key_pos = text_position_after(&shapes, keys, previous_y)
            .unwrap_or_else(|| panic!("expected key label {keys:?} to be painted"));
        let action_pos = text_position_after(&shapes, action, previous_y)
            .unwrap_or_else(|| panic!("expected action {action:?} to be painted"));
        assert!(
            key_pos.y > previous_y,
            "row {keys:?} should be painted below the previous row/title \
             ({previous_y} vs {})",
            key_pos.y
        );
        assert!(
            action_pos.x > key_pos.x,
            "row {keys:?}: the action {action:?} should be painted to the \
             right of its own key column, got key {key_pos:?} action {action_pos:?}"
        );
        assert!(
            (action_pos.y - key_pos.y).abs() <= 2.0,
            "row {keys:?}: the key and its own action should be painted on \
             the same line, got key {key_pos:?} action {action_pos:?}"
        );
        previous_y = key_pos.y;
    }
}
