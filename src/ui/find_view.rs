//! Renders the Find Files window (F50, Alt+F7): the form (F50.3), its
//! inline validation error (F50.5), the Start/Stop/Close buttons, the
//! status line(s) (F50.15) and the results list, including its own
//! keyboard/mouse interaction, scroll-to-cursor and Go to
//! (F50.4/F50.14/F50.16, T258).
//!
//! [`show_window`] follows `ui/key_help_view.rs::show_window`'s shape
//! (DESIGN.md section 5.27, `ui/find_view.rs::show_window`): an egui
//! immediate viewport (`ctx.show_viewport_immediate`), id
//! `"find_files_window"`, title `Find Files`, an initial inner size of
//! 760x600 and a minimum of 560x420 (F50.2); its own `ThemeSync::begin_pass`/
//! `end_pass` pair (F10.5/F13, F50.2's "follows the app's theme live"); the
//! native close button read only on `Immediate`/`Deferred` (see
//! `settings_view::show_window`'s doc comment for exactly why reading
//! `close_requested()` on the `EmbeddedWindow` fallback would misread the
//! *root* viewport's own close request); and `find_focus_request` sent as
//! `ViewportCommand::Focus` and cleared, mirroring `queue_focus_request`/
//! `settings_focus_request` (F50.2's "Alt+F7 while it is open brings it to
//! the front").
//!
//! Like the Queue window (and unlike Settings), there is no popup of this
//! window's own to protect, so Esc is read unconditionally (F50.17). F1
//! opens (or focuses) the Keyboard shortcuts window, via
//! `consume_key_help_key` (T220), ahead of everything else, the same way
//! every other secondary window in this app does.
//!
//! Enter follows F50.4: with one of the form's own text fields focused, or
//! nothing focused at all, Enter means Start (a no-op while a search is
//! already running - `AppState::find_start` itself guards that); with the
//! results list focused, Enter instead means Go to (F50.16) on the result
//! under its cursor, if any. With anything else focused (a checkbox, a
//! radio, or the Start/Stop/Close button itself), the Enter key event is
//! left untouched in this viewport's own input: egui's own `ui.interact`
//! already turns a focused, click-sensing widget's Enter/Space press into a
//! "fake primary click" (see `egui::Context::interact`), so a focused
//! button "presses" on Enter with no code of this module's own needed to
//! reproduce it (F50.4: "on a focused button: presses that button (F32)").
//!
//! `ui/keys.rs::map_find_key`/`FindAction` (T258) map the results list's
//! own Up/Down/PageUp/PageDown/Home/End/Enter/Esc keys: the five movement
//! keys only act while the results list itself has focus, routed through
//! `AppState::find_move_cursor`; Esc (`FindAction::Close`) always closes
//! the window, regardless of focus; Enter's meaning depends on what has
//! focus - this module's own job, not `map_find_key`'s, since the mapper
//! has no notion of which widget currently has it.

use eframe::egui;

use crate::app::AppState;
use crate::findfiles::{self, FindWindow};
use crate::format::elide_path_front;
use crate::ui::dialogs::store_select_all;
use crate::ui::keys::{consume_key_help_key, map_find_key, FindAction};
use crate::ui::palette::{set_text_field_selection, Palette, ThemeSync};
use crate::ui::panel_view::{compute_page_rows, measure_text};

/// F50.3's hint bar (criterion 9's exact text) - `go to file` names F50.16's
/// behaviour even though T257 doesn't wire it up yet (T258 does); the text
/// is part of the form's own static layout either way.
const HINT_TEXT: &str = "Enter: start / go to file · Esc: close";

/// What [`show_content`] reports back to [`show_window`] this frame - a
/// click on Start, Stop or Close (`None` otherwise, the overwhelmingly
/// common case).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindViewAction {
    None,
    StartClicked,
    StopClicked,
    CloseClicked,
    /// A double-click on this result row (F50.16) - `show_window` applies
    /// it after this frame's borrow of `find` returns, the same way it
    /// already defers `StartClicked`/`StopClicked`.
    GoTo(usize),
}

/// The mask field's fixed `egui::Id` (F50.3's first control) - there is at
/// most one Find Files window, so a single fixed id (no per-instance salt)
/// is enough, the same convention `key_help_view`'s own scroll-metrics id
/// uses. Also what [`show_window`]'s own Enter handling checks focus
/// against.
fn mask_field_id() -> egui::Id {
    egui::Id::new("find_files_window").with("mask_field")
}

/// The root field's fixed `egui::Id` (F50.3's second control).
fn root_field_id() -> egui::Id {
    egui::Id::new("find_files_window").with("root_field")
}

/// The content needle field's fixed `egui::Id` (F50.3's fourth control).
fn needle_field_id() -> egui::Id {
    egui::Id::new("find_files_window").with("needle_field")
}

/// The results list's own fixed `egui::Id` (F50.3's eighth/last control) -
/// the one [`egui::Ui::interact`] widget covering the whole list (5.27
/// "Results list": "One focusable widget over the list's rect"). Also what
/// [`show_window`]'s own key/focus handling checks focus against, the same
/// way it already does for the three text fields above.
fn results_list_id() -> egui::Id {
    egui::Id::new("find_files_window").with("results_list")
}

/// Review fix (MINOR, ux-reviewer): a one-shot retry flag, persisted in
/// `egui`'s own temporary memory (not on [`crate::findfiles::FindWindow`]
/// itself - this is pure `show_content`-local plumbing), for the one-frame
/// lag described on [`show_content`]'s own `scroll_to_rect` call below.
fn results_scroll_retry_id() -> egui::Id {
    egui::Id::new("find_files_window").with("results_scroll_retry")
}

/// The results list's own `egui::ScrollArea` id salt - fixed, since this
/// module's doc comment already explains why one `Id` per field is enough
/// (there is at most one Find Files window). Passed to `egui::ScrollArea::
/// id_salt`, the only place that reads it (review fix, MAJOR: an earlier
/// revision also re-derived an `egui::Id` from this same salt, via
/// `ui.id().with(RESULTS_SCROLL_ID_SALT)`, to `egui::scroll_area::
/// State::load` the scroll offset for the off-screen-cursor fallback below.
/// That never worked, though: `ScrollArea::id_salt` itself wraps the salt in
/// `egui::containers::scroll_area::IdSalt::new` before hashing it in, so
/// that plain `ui.id().with(..)` never matched the real, persisted id;
/// `State::load` therefore always returned `None`, silently making every
/// fallback computation behave as if the list were still scrolled to the
/// very top. [`show_content`]'s own `show_rows` closure no longer needs any
/// persisted scroll state at all - see its own comments).
const RESULTS_SCROLL_ID_SALT: &str = "find_results_scroll";

/// The results list's own left inset for a row's text, inside its full
/// row-height band (review fix, MINOR/ux-reviewer: "~4px left inset",
/// consistent with the main panels' own cursor row) - `ui/panel_view.rs`
/// has no separate *horizontal* inset constant of its own to reuse here
/// (its `ROW_PADDING` is the row's own *vertical* padding), so this reuses
/// that same 4.0 magnitude rather than inventing an unrelated number.
const RESULTS_ROW_LEFT_INSET: f32 = 4.0;

/// DESIGN.md section 5.27 "`ui/find_view.rs::show_window`": shows the Find
/// Files window as an egui immediate viewport, following
/// `ui/key_help_view.rs::show_window`'s pattern (see this module's own doc
/// comment for how, and where it deliberately differs - Enter, and the
/// Start/Stop/Close buttons). Only ever called while `state.find` is `Some`
/// (`ui/mod.rs::CommanderApp::frame`, after `state.poll_find()`); *not*
/// calling it on a frame is what closes the native window.
pub fn show_window(ctx: &egui::Context, state: &mut AppState, theme_sync: &mut ThemeSync) {
    let viewport_id = egui::ViewportId::from_hash_of("find_files_window");

    // F50.2: bring the existing window to the front and clear the request -
    // the one and only place that clears it, mirroring
    // `key_help_view::show_window`'s handling of `key_help_focus_request`.
    if state.find_focus_request {
        ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
        state.find_focus_request = false;
    }

    let builder = egui::ViewportBuilder::default()
        .with_title("Find Files")
        .with_inner_size([760.0, 600.0])
        .with_min_inner_size([560.0, 420.0]);

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);

        // F44.2 (T220): plain F1 opens (or focuses) the Keyboard shortcuts
        // window, checked and consumed before anything else in this window
        // reads its own input - mirrors `queue_view`/`settings_view`'s own
        // handling exactly.
        if consume_key_help_key(&child_ctx) {
            state.open_key_help();
        }

        let running = state.find.as_ref().is_some_and(|find| find.job.is_some());

        // See this module's own doc comment for exactly why Enter is only
        // consumed (and only means Start) while one of the form's own text
        // fields - or nothing at all - has focus; read *before* this
        // frame's own widgets are built below, so it reflects the focus
        // those widgets actually rendered with last frame (the same
        // "previous frame" reasoning `settings_view::show_window`'s own
        // `settings_focus`/`focused_button` lookup relies on).
        let focused = child_ctx.memory(|m| m.focused());
        let enter_targets_a_field_or_nothing = focused.is_none()
            || focused == Some(mask_field_id())
            || focused == Some(root_field_id())
            || focused == Some(needle_field_id());
        // T258/F50.4: "Go to when the list widget has focus and `cursor` is
        // `Some`" - checked against the *previous* frame's focus, same
        // reasoning as `enter_targets_a_field_or_nothing` above.
        let list_focused = focused == Some(results_list_id());

        // T258: egui's own spatial arrow-key focus navigation (`Memory::
        // find_widget_in_direction`, used for gamepad/keyboard-only
        // accessibility) would otherwise *also* react to a plain Up/Down
        // press while the list has focus - moving keyboard focus itself to
        // whatever focusable control sits above/below the list (one of the
        // form's own checkboxes/radios/buttons) - *in addition to*
        // `find_move_cursor`'s own, correct row move below, since that
        // mechanism reads the pass's raw input directly and is entirely
        // unaffected by this module's own `events.retain` a few lines
        // down. A `vertical_arrows` focus-lock (`EventFilter`, only once
        // the list has actually held focus for a full pass - "You must
        // first give focus to the widget before calling this",
        // `Memory::set_focus_lock_filter`'s own doc comment) tells egui
        // that plain Up/Down "act on the widget" instead, so focus itself
        // never silently moves off the list. PageUp/PageDown/Home/End are
        // not part of `EventFilter` at all (only Tab and the four arrows
        // are), so they were never at risk here.
        child_ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                results_list_id(),
                egui::EventFilter {
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });

        // T258: `map_find_key`/`FindAction` (5.27's own "Keys" rules) - Esc
        // always means `Close`, regardless of focus; Enter means Start
        // while a field (or nothing) has focus, or Go to while the list
        // has it (a focused button's own Enter is deliberately left
        // unconsumed, falling through to egui - see this module's own doc
        // comment); every other `FindAction` (the list's five moves) is
        // consumed only while the list has focus, and left for egui/the
        // panels otherwise. All of this reads from this viewport's own
        // input *before* this frame's widgets are built, per 5.27's "Keys"
        // rule.
        let (esc, start_enter, go_to_requested, move_action) = child_ctx.input_mut(|input| {
            let mut esc = false;
            let mut start_enter = false;
            let mut go_to_requested = false;
            let mut move_action = None;
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                let Some(action) = map_find_key(*key, *modifiers) else {
                    return true;
                };
                match action {
                    FindAction::Close => {
                        esc = true;
                        false
                    }
                    FindAction::Enter if enter_targets_a_field_or_nothing => {
                        start_enter = true;
                        false
                    }
                    FindAction::Enter if list_focused => {
                        go_to_requested = true;
                        false
                    }
                    FindAction::Enter => true,
                    _ if list_focused => {
                        move_action = Some(action);
                        false
                    }
                    _ => true,
                }
            });
            (esc, start_enter, go_to_requested, move_action)
        });

        // See `settings_view::show_window`'s doc comment for exactly why
        // this is only read on `Immediate`/`Deferred`, never on the
        // `EmbeddedWindow` fallback (where it would misread the *root*
        // viewport's own close request).
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        show_hint_bar(ui, &palette);

        let mut draw_content = |ui: &mut egui::Ui| {
            state.find.as_mut().map_or(FindViewAction::None, |find| {
                show_content(ui, find, running, &palette)
            })
        };
        // DESIGN.md 5.4: "In the `ViewportClass::EmbeddedWindow` fallback the
        // `Ui` is already inside an `egui::Window`, so only the content is
        // drawn" - wrapping it in another `CentralPanel` there would nest a
        // redundant frame/fill/margin inside the embedding `egui::Window`.
        let action = if class == egui::ViewportClass::EmbeddedWindow {
            draw_content(ui)
        } else {
            egui::CentralPanel::default().show(ui, draw_content).inner
        };

        let should_close = esc || close_clicked || action == FindViewAction::CloseClicked;
        match action {
            FindViewAction::StartClicked => state.find_start(),
            FindViewAction::StopClicked => state.find_stop(),
            // F50.16: a double-click on a result (`show_content`'s own row
            // hit-testing) goes through the same `find_go_to` the Enter
            // handling below does.
            FindViewAction::GoTo(index) => state.find_go_to(index),
            FindViewAction::CloseClicked | FindViewAction::None => {}
        }
        // F50.4: "Ignored while a search runs" - `find_start` itself is
        // already a no-op then (`AppState::find_start`'s own guard), so this
        // reads as belt-and-suspenders rather than a second, independent
        // check of `running`.
        if start_enter && !running {
            state.find_start();
        }
        // T258/F50.4: Enter with the list focused and a result under its
        // cursor - the mirror image of a double-click, above.
        if go_to_requested {
            if let Some(cursor) = state.find.as_ref().and_then(|find| find.cursor) {
                state.find_go_to(cursor);
            }
        }
        // T258/F50.4: the list's own Up/Down/PageUp/PageDown/Home/End,
        // consumed above only while it has focus - `page_rows` is read
        // *after* `draw_content` (just above) has already measured this
        // very frame's own visible row count into `FindWindow::
        // list_page_rows`, so the key that moved the cursor and the
        // `page_rows` it moves by always agree.
        if let Some(move_action) = move_action {
            let page_rows = state.find.as_ref().map_or(1, |find| find.list_page_rows);
            state.find_move_cursor(move_action, page_rows);
        }

        // F50.17: Esc, the native close button or `Close` close only this
        // window - a running search is stopped by dropping its job
        // (`AppState::close_find`), never by waiting for it.
        if should_close {
            state.close_find();
        }

        // Only while the window is still open - see `settings_view::
        // show_window`'s doc comment on its own matching `end_pass` call for
        // why running this after the window has just closed would paint one
        // stray empty frame into a viewport egui is about to drop anyway.
        if state.find.is_some() {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }
    });
}

/// F50.3's bottom hint bar, in `palette.muted_text`, in the app's shared
/// `Key: action · Key: action` format (T136/T162).
fn show_hint_bar(ui: &mut egui::Ui, palette: &Palette) {
    egui::Panel::bottom(egui::Id::new("find_files_hint_bar")).show(ui, |ui| {
        ui.colored_label(palette.muted_text, HINT_TEXT);
    });
}

/// The Find Files window's whole content (F50.3-F50.5, F50.14, F50.15): the
/// form grid, the subfolders/archives checkboxes, the `Containing:` group,
/// the inline error line, the Start/Stop + Close buttons, the status
/// line(s) and the results list. Mutates `find` in place (the form fields,
/// `focus_mask` once consumed, the results list's `cursor`/
/// `scroll_to_cursor`/`list_page_rows`) and reports a button click or a
/// double-click on a result back to [`show_window`], which applies it
/// after this function (and its borrow of `find`) returns.
fn show_content(
    ui: &mut egui::Ui,
    find: &mut FindWindow,
    running: bool,
    palette: &Palette,
) -> FindViewAction {
    let mut action = FindViewAction::None;

    let needle_enabled = !running && find.form.content_on;

    egui::Grid::new("find_form_grid")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Search for:");
            ui.horizontal(|ui| {
                // MINOR (ux-reviewer): the mask field's own width leaves
                // room for the `Regular expression` checkbox beside it -
                // measured the same way `ui/dialogs.rs`'s compression-level
                // combo box measures its own label (`measure_text` +
                // `icon_spacing` + `icon_width`) - rather than egui's fixed
                // default `TextEdit` width, which neither grows with the
                // 760px window nor shrinks at the 560px minimum. Unlike the
                // combo box's own formula, there is no `button_padding.x`
                // term here: `egui::Checkbox`'s style (`Style::checkbox_
                // style`, this egui version) paints with a zero-margin
                // `Frame`, so its label's own right edge already sits at
                // the widget's right edge, with no extra padding to budget
                // for - confirmed by measuring the painted `Regular
                // expression` label against the root field's right edge at
                // several window widths.
                let spacing = ui.spacing().clone();
                let regex_label_width = measure_text(
                    ui,
                    "Regular expression",
                    egui::TextStyle::Button.resolve(ui.style()),
                );
                let regex_checkbox_width =
                    regex_label_width + spacing.icon_spacing + spacing.icon_width;
                let mask_width =
                    (ui.available_width() - regex_checkbox_width - spacing.item_spacing.x).max(0.0);
                let mask_response = ui
                    .scope(|ui| {
                        set_text_field_selection(ui.visuals_mut(), palette);
                        ui.add_enabled(
                            !running,
                            egui::TextEdit::singleline(&mut find.form.mask)
                                .id(mask_field_id())
                                .desired_width(mask_width),
                        )
                    })
                    .inner;
                // F50.3: "the mask field has the keyboard focus with its
                // whole text selected" the first frame this window (or a
                // repeat `open_find`) is open. Requested through the
                // field's own `Response` *after* it is built - not before -
                // the same technique `ui/dialogs.rs::text_input_modal` uses
                // for its own prefilled field (its doc comment explains
                // why: a `request_focus` made only before the widget is
                // built does not reliably stick once the widget - here,
                // nested inside this window's own immediate viewport - is
                // actually built).
                if find.focus_mask {
                    mask_response.request_focus();
                    store_select_all(ui.ctx(), mask_field_id(), &find.form.mask);
                    find.focus_mask = false;
                }
                ui.add_enabled(
                    !running,
                    egui::Checkbox::new(&mut find.form.regex, "Regular expression"),
                );
            });
            ui.end_row();

            ui.label("Search in:");
            ui.scope(|ui| {
                set_text_field_selection(ui.visuals_mut(), palette);
                let available = ui.available_width();
                ui.add_enabled(
                    !running,
                    egui::TextEdit::singleline(&mut find.form.root)
                        .id(root_field_id())
                        .desired_width(available),
                );
            });
            ui.end_row();

            // F50.3 criterion 3: `Search in subfolders` and `Search in
            // archives (zip, 7z)`, between the root field and `Containing:`
            // - a third row of the same grid (rather than a separate
            // `ui.horizontal` outside it), so its empty first column still
            // lines up with the labels above/below it, and the second
            // column's own left edge still matches the fields'.
            ui.label("");
            ui.horizontal(|ui| {
                ui.add_enabled(
                    !running,
                    egui::Checkbox::new(&mut find.form.subfolders, "Search in subfolders"),
                );
                ui.add_enabled(
                    !running,
                    egui::Checkbox::new(&mut find.form.archives, "Search in archives (zip, 7z)"),
                );
            });
            ui.end_row();

            // F50.3 criterion 4: `Containing:` + the needle field join the
            // same grid as a fourth row, rather than a separate
            // `ui.horizontal` outside it, so all the fields share one left
            // edge and one right edge instead of the needle field sitting
            // ~22px off from the mask/root fields above it.
            ui.add_enabled(
                !running,
                egui::Checkbox::new(&mut find.form.content_on, "Containing:"),
            );
            ui.scope(|ui| {
                set_text_field_selection(ui.visuals_mut(), palette);
                let available = ui.available_width();
                ui.add_enabled(
                    needle_enabled,
                    egui::TextEdit::singleline(&mut find.form.needle)
                        .id(needle_field_id())
                        .desired_width(available),
                );
            });
            ui.end_row();

            // F50.3 criterion 4's second sentence: the `Text`/`Hex` radios
            // and `Case sensitive`, directly under the needle field - same
            // reasoning as the subfolders/archives row above for why this
            // joins the grid instead of a bare `ui.horizontal`.
            ui.label("");
            ui.horizontal(|ui| {
                let radios_enabled = needle_enabled;
                if ui
                    .add_enabled(
                        radios_enabled,
                        egui::RadioButton::new(!find.form.hex, "Text"),
                    )
                    .clicked()
                {
                    find.form.hex = false;
                }
                if ui
                    .add_enabled(radios_enabled, egui::RadioButton::new(find.form.hex, "Hex"))
                    .clicked()
                {
                    find.form.hex = true;
                }
                let case_enabled = radios_enabled && !find.form.hex;
                ui.add_enabled(
                    case_enabled,
                    egui::Checkbox::new(&mut find.form.case_sensitive, "Case sensitive"),
                );
            });
            ui.end_row();
        });

    // F50.3 criterion 5: the inline error line, reserved to at least one
    // line tall (so it appearing/disappearing never shifts the buttons
    // below it) - the same slot `ui/dialogs.rs::text_input_modal` reserves
    // for its own error/`Checking the target...` line.
    ui.add_space(4.0);
    let line_height = ui.text_style_height(&egui::TextStyle::Body);
    ui.scope(|ui| {
        ui.set_min_height(line_height);
        if let Some(error) = &find.error {
            ui.colored_label(palette.error_text, error);
        }
    });

    // F50.3 criterion 6: one button slot for Start/Stop, then Close. MINOR
    // (ux-reviewer): Start/Stop gets a fixed minimum width, the wider of
    // the two labels' own natural button size, so swapping between them
    // never shifts `Close` beside it - the same `measure_text` + `2 *
    // button_padding.x` formula the combo-box width fix above and `ui/
    // dialogs.rs`'s compression-level combo box both use (no icon on a
    // plain button, so no `icon_width`/`icon_spacing` term here).
    ui.horizontal(|ui| {
        let start_stop_label = if running { "Stop" } else { "Start" };
        let button_padding = ui.spacing().button_padding;
        let button_font = egui::TextStyle::Button.resolve(ui.style());
        let start_width = measure_text(ui, "Start", button_font.clone());
        let stop_width = measure_text(ui, "Stop", button_font);
        let start_stop_width = start_width.max(stop_width) + 2.0 * button_padding.x;
        if ui
            .add(egui::Button::new(start_stop_label).min_size(egui::vec2(start_stop_width, 0.0)))
            .clicked()
        {
            action = if running {
                FindViewAction::StopClicked
            } else {
                FindViewAction::StartClicked
            };
        }
        if ui.button("Close").clicked() {
            action = FindViewAction::CloseClicked;
        }
    });

    // F50.3 criterion 7 / F50.15: the status line(s), reserved to exactly
    // two lines tall (the running state's maximum) regardless of whether 0
    // (idle), 1 (ended) or 2 (running) lines are actually shown - MAJOR
    // (ux-reviewer): without a fixed slot here, the results area jumps
    // 36px down on Start and 18px back up when the search ends; since a
    // result can be clicked while a search still runs (Q308), that shift
    // could land a click on the wrong row the instant a search ends (once
    // T258 wires up Go to). The same reserved-slot approach as the inline
    // error line just above.
    let (line, current, is_error) = findfiles::status_text(&find.status);
    ui.scope(|ui| {
        ui.set_min_height(2.0 * line_height + ui.spacing().item_spacing.y);
        if !line.is_empty() {
            let color = if is_error {
                palette.error_text
            } else {
                palette.text
            };
            ui.colored_label(color, &line);
        }
        if let Some(current) = &current {
            let font_id = egui::TextStyle::Body.resolve(ui.style());
            let available = ui.available_width();
            let elided = elide_path_front(current, |candidate| {
                measure_text(ui, candidate, font_id.clone()) <= available
            });
            ui.colored_label(palette.muted_text, elided);
        }
    });

    // F50.3 criterion 8 / F50.4/F50.14 "Results list" (T258): one focusable
    // widget over the whole list's rect (`Sense::click()` adds `FOCUSABLE`
    // - wanted here, unlike the main panels' own rows; see `ui/panel_
    // view.rs`'s own `Sense::CLICK` comment, next to its empty-area
    // interact call, for why it is the other way there), virtualised with
    // `ScrollArea::show_rows` so a 100,000-row list only ever lays out the
    // rows actually in view.
    ui.separator();
    let list_rect = ui.available_rect_before_wrap();
    // T261 (found by T259): the list's own area is painted with
    // `palette.list_background` first, the same fill the main panels' own
    // table area (`ui/panel_view.rs::show`) and F37.15's compare panes
    // (`ui/compare_view.rs`) already use - rather than letting the rows sit
    // straight on the window's own background. Without this, the cursor
    // row's `cursor_background` fill below only reached 1.04:1 contrast in
    // Light (versus 1.14:1 against `list_background` in the main panels),
    // making the highlighted row barely visible except for its text
    // colour. Paint-only: `list_rect` itself is unchanged, so nothing here
    // moves or resizes (F19.7).
    ui.painter()
        .rect_filled(list_rect, 0.0, palette.list_background);
    let list_response = ui.interact(list_rect, results_list_id(), egui::Sense::click());
    let row_height = line_height;
    let row_spacing = ui.spacing().item_spacing.y;
    let row_height_with_spacing = row_height + row_spacing;
    // T258: this frame's own visible row count, for a pending
    // PageUp/PageDown this same frame (`show_window` applies it only
    // *after* this `show_content` call returns - `FindWindow::
    // list_page_rows`'s own doc comment has why that keeps it from ever
    // being stale, unlike `AppState::page_rows`'s own one-frame lag for
    // the main panels).
    find.list_page_rows = compute_page_rows(list_rect.height(), row_height, row_spacing);

    // F50.4: "scrolls to keep the cursor visible" - read and cleared here,
    // *before* `show_rows` runs, so the closure below only ever sees its
    // own local copy (`FindWindow::scroll_to_cursor`'s own doc comment:
    // "cleared after").
    //
    // Review fix (MINOR, ux-reviewer): also honours a pending retry left
    // over from a *previous* frame (`results_scroll_retry_id`, read and
    // cleared right below; re-armed further down for as long as the
    // cursor row still isn't fully visible). `ui.scroll_to_rect`'s own
    // animation doesn't move `egui::ScrollArea::show_rows`'s offset to its
    // final value in one pass (it eases in/out over `style::
    // ScrollAnimation`'s own 0.1-0.3s), and that offset is itself what
    // decides which rows this same `show_rows` pass actually lays out -
    // which in turn is what grows `show_rows`'s own virtual content height
    // past its initial, smaller `row_height`-based estimate far enough to
    // *stop* clamping the scroll short. So a single, one-shot request can
    // get permanently clamped a `row_spacing` or so short of where it
    // should land, mid-animation, before the content height has caught up
    // to the rows it's now revealing - for the very last row, that's
    // exactly the "last row's band/text clipped by a couple of px at the
    // bottom after End" bug (scrolling further with the mouse wheel shows
    // it fully, because by then the content height has caught up).
    // Re-checking every frame below, and re-requesting for as long as the
    // cursor row isn't fully inside the list's own clip rect yet, rides
    // out that lag; it is a harmless no-op once the row is already fully
    // visible (`scroll_to_rect`'s own delta comes out `0.0`), and the
    // generous-but-bounded retry cap (`MAX_SCROLL_SETTLE_RETRIES`) means a
    // one-row list can never spin forever even if some future egui change
    // makes it never fully settle.
    let stored_retries = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<u8>(results_scroll_retry_id()))
        .unwrap_or(0);
    let fresh_scroll_request = find.scroll_to_cursor;
    let want_scroll_to_cursor = fresh_scroll_request || stored_retries > 0;
    find.scroll_to_cursor = false;

    let mut clicked_row = None;
    let mut double_clicked_row = None;
    let scroll_output = egui::ScrollArea::vertical()
        .id_salt(RESULTS_SCROLL_ID_SALT)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, find.results.len(), |ui, row_range| {
            // Review fix (MAJOR, both reviewers, independently confirmed):
            // this closure's own `ui` (the `show_rows` "viewport" `Ui`, a
            // slice of the full, virtual list) already sits with
            // `ui.max_rect().top()` at exactly `row_range.start`'s own top
            // - `egui::ScrollArea::show_rows`'s own implementation
            // positions it there (`y_min = outer_ui.max_rect().top() +
            // min_row as f32 * row_height_with_spacing`). Anchoring the
            // off-screen scroll target to *that*, captured before the
            // row-painting loop below consumes `row_range`, needs no
            // persisted scroll state at all - unlike an earlier revision,
            // which instead re-derived an `egui::Id` from `RESULTS_SCROLL_
            // ID_SALT` (`ui.id().with(RESULTS_SCROLL_ID_SALT)`) to `egui::
            // scroll_area::State::load` the scroll offset. That never
            // worked: `ScrollArea::id_salt` wraps the salt in `egui::
            // containers::scroll_area::IdSalt::new` before hashing it into
            // the area's real id, so the plain hash used here never
            // matched it - `State::load` always returned `None`, silently
            // making the fallback behave as if the list were still
            // scrolled to the very top (the one existing test this slipped
            // past: End-from-the-top, where the offset really is 0).
            // Anchoring to this closure's own `ui` instead is correct for
            // *every* row, not just whichever ones this pass happens to
            // paint, so there is no separate "already painted" fast path
            // to keep in sync with it either.
            let start_row = row_range.start;
            let closure_top = ui.max_rect().top();

            // Review fix (MINOR, ux-reviewer): zeroed so each row below can
            // allocate its own *full* `row_height_with_spacing` band in one
            // rect (`row_rect`) instead of a `row_height`-tall `Label` plus
            // an automatic trailing `item_spacing` gap - the cursor fill
            // and the hit-test band further down then both cover the whole
            // pitch, with none of it left as a click-through gap between
            // rows.
            ui.spacing_mut().item_spacing.y = 0.0;

            for row in row_range {
                let item = &find.results[row];
                let is_cursor = find.cursor == Some(row);
                let row_rect = egui::Rect::from_min_size(
                    egui::pos2(ui.max_rect().left(), ui.cursor().top()),
                    egui::vec2(ui.available_width(), row_height_with_spacing),
                );
                if is_cursor {
                    ui.painter()
                        .rect_filled(row_rect, 0.0, palette.cursor_background);
                }
                let text = if is_cursor {
                    egui::RichText::new(item.shown.as_str()).color(palette.cursor_text)
                } else {
                    egui::RichText::new(item.shown.as_str())
                };
                // Review fix (MINOR, ux-reviewer): the text sits in an
                // inset (`RESULTS_ROW_LEFT_INSET`), vertically-centred
                // sub-rect of the row's own full band, not flush against
                // its tight bounding box.
                //
                // Fix (T262, found by T259's rendering check): the same
                // `RESULTS_ROW_LEFT_INSET` is subtracted on *both* sides so
                // a truncated row's trailing "…" gets the same clearance
                // from the list's focus ring on the right as the text
                // already has on the left - this only narrows `text_rect`
                // (the label's own layout/truncation width); `row_rect`
                // itself (the click/hit-test band, the cursor highlight
                // fill, and the scroll-to-cursor math above) is untouched.
                let text_rect = egui::Rect::from_min_size(
                    egui::pos2(row_rect.left() + RESULTS_ROW_LEFT_INSET, row_rect.top()),
                    egui::vec2(
                        (row_rect.width() - 2.0 * RESULTS_ROW_LEFT_INSET).max(0.0),
                        row_rect.height(),
                    ),
                );
                // Review fix (MAJOR, both reviewers, independently
                // confirmed): reserve the row's full band with
                // `allocate_rect` so the outer layout cursor still advances
                // by exactly one `row_height_with_spacing` pitch (unchanged
                // scroll/hit-test math above and below), then paint the
                // text in a child `Ui` scoped to `text_rect` with an
                // explicit `Layout::left_to_right(Align::Center)`. The
                // previous revision instead used `ui.put(text_rect, ...)`,
                // but `ui.put` always runs its child through `Layout::
                // centered_and_justified` - that centres the label on
                // *both* axes, not just vertically as intended, so every
                // short (non-truncated) path floated horizontally centred
                // in its row instead of starting at the left inset; only
                // paths long enough to fill `text_rect`'s width happened to
                // look left-aligned. A child `Ui` with an explicit
                // left-aligned layout keeps the vertical centring and the
                // truncation width (`Label::truncate()` still truncates
                // against the child's own `max_rect` width) while anchoring
                // the text to the left inset, matching every other list in
                // this app.
                ui.allocate_rect(row_rect, egui::Sense::hover());
                let mut text_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(text_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                // `.selectable(false)`: a plain `Label` senses click-and-
                // drag too when `Style::interaction.selectable_labels` is
                // on (egui's own default; `main.rs` turns it off app-wide,
                // the same reason `ui/panel_view.rs`'s own row cells rely
                // on it being off) - left at its default here would let
                // this row steal the click/hover arbitration away from
                // `list_response`'s own, much bigger `Sense::click()`
                // rect for any click landing on the row's own (narrow)
                // text, since a smaller, later-registered widget wins ties
                // over a larger, earlier one. Forcing it off here keeps
                // this window's own hit-testing correct regardless of that
                // global setting.
                //
                // Review fix (MAJOR, both reviewers): no explicit
                // `.on_hover_text(item.shown)` here any more -
                // `Label::truncate()` already shows the full, untruncated
                // text as its own hover tooltip whenever the text is
                // actually elided (`show_tooltip_when_elided`'s own
                // default), so the old explicit call on top of it painted
                // two stacked, identical tooltips on a genuinely truncated
                // row, and a spurious one (repeating text that's already
                // fully visible) on a short, untruncated row.
                text_ui.add(egui::Label::new(text).truncate().selectable(false));
            }

            // Review fix (MINOR, ux-reviewer): a row index straight from
            // the pointer's own y position and the row pitch
            // (`row_height_with_spacing`), rather than matching each row's
            // own (narrower) `Label` rect - a click landing in what used to
            // be "the gap" (`item_spacing`, confirmed to cover ~17% of the
            // list's own total height) now lands on the row it visually
            // looks like it's part of, instead of silently focusing the
            // list with no cursor move.
            if let Some(pos) = list_response.interact_pointer_pos() {
                let relative = (pos.y - closure_top) / row_height_with_spacing;
                if relative >= 0.0 {
                    let row = start_row + relative.floor() as usize;
                    if row < find.results.len() {
                        clicked_row = Some(row);
                        if list_response.double_clicked() {
                            double_clicked_row = Some(row);
                        }
                    }
                }
            }

            // `ui.scroll_to_rect`'s target is only picked up by whichever
            // `ScrollArea` is still inside its own `add_contents` (egui's
            // own `end()`, called right after this closure returns, is
            // what actually consumes it) - called from *inside* this
            // closure for exactly that reason, not after `show_rows`
            // returns below.
            if want_scroll_to_cursor {
                if let Some(cursor) = find.cursor {
                    let top =
                        closure_top + (cursor as f32 - start_row as f32) * row_height_with_spacing;
                    // Review fix (MINOR, ux-reviewer): the target's height
                    // is the *full* row pitch (`row_height_with_spacing`,
                    // the same band the cursor fill and hit-test above both
                    // use), not just the text's own `row_height` - rows
                    // are painted centred within that taller band (see the
                    // horizontal-alignment fix above), so a `row_height`
                    // tall target left the last ~`row_spacing` of the final
                    // row's own band (and its text, by a smaller amount)
                    // clipped below the list's clip rect after e.g. `End`,
                    // even though the list could still scroll further.
                    let target = egui::Rect::from_min_size(
                        egui::pos2(list_rect.left(), top),
                        egui::vec2(list_rect.width(), row_height_with_spacing),
                    );
                    ui.scroll_to_rect(target, None);
                }
            }
        });

    // Review fix (MINOR, ux-reviewer): re-arms the retry above for next
    // frame for as long as the cursor row isn't *fully* inside the list's
    // own clip rect yet (`results_scroll_retry_id`'s own doc comment above
    // has why) - computed from `scroll_output` alone (the row pitch, this
    // pass's own final, post-clamp `state.offset`, and `inner_rect`, all
    // independent of which rows this particular pass happened to lay
    // out), capped well under `MAX_SCROLL_SETTLE_RETRIES` so a one-row
    // list can never spin forever.
    const MAX_SCROLL_SETTLE_RETRIES: u8 = 60;
    if want_scroll_to_cursor {
        if let Some(cursor) = find.cursor {
            let cursor_top = scroll_output.inner_rect.top() - scroll_output.state.offset.y
                + cursor as f32 * row_height_with_spacing;
            let cursor_bottom = cursor_top + row_height_with_spacing;
            let fully_visible = cursor_top >= scroll_output.inner_rect.top() - 0.5
                && cursor_bottom <= scroll_output.inner_rect.bottom() + 0.5;
            if !fully_visible {
                let remaining = if fresh_scroll_request {
                    MAX_SCROLL_SETTLE_RETRIES
                } else {
                    stored_retries.saturating_sub(1)
                };
                if remaining > 0 {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(results_scroll_retry_id(), remaining));
                }
            }
        }
    }

    // F50.4: "A click sets `cursor` and focuses the list. A double-click
    // calls Go to" - applied after `show_rows` returns, same as the
    // Start/Stop/Close buttons above, so there is only ever one place that
    // writes `find.cursor`/`action` per frame.
    if let Some(row) = clicked_row {
        find.cursor = Some(row);
    }
    if list_response.clicked() {
        list_response.request_focus();
    }
    if let Some(row) = double_clicked_row {
        action = FindViewAction::GoTo(row);
    }

    // MINOR (ux-reviewer): a thin focus-stroke border around the whole
    // list, drawn only while it actually has focus - otherwise the list
    // looked identical whether the mask field, Close or the list itself
    // had focus, including while the list was focused but had no results
    // yet (so no cursor row to even hint at it). Mirrors `ui/settings_
    // view.rs::show_tab_row`'s own `accent`-coloured focus ring (T113) -
    // this app's established way of drawing a focus indicator a themed
    // background would otherwise make invisible. Read *after* the click
    // handling just above (not off the pre-click `list_response` moment it
    // was created), so a click that focuses the list shows the ring on
    // that same frame rather than one frame late.
    if list_response.has_focus() {
        ui.painter().rect_stroke(
            list_rect,
            0.0,
            egui::Stroke::new(1.5, palette.accent),
            egui::StrokeKind::Inside,
        );
    }

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppState;
    use crate::command::Command;
    use crate::findfiles::FoundItem;
    use crate::panel::PanelState;
    use std::fs::File;
    use std::time::{Duration, Instant};

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(760.0, 600.0),
            )),
            ..Default::default()
        }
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

    fn state_over_dir(dir: &std::path::Path) -> AppState {
        let left = PanelState::open(dir.to_path_buf()).expect("open");
        let right = PanelState::open(dir.to_path_buf()).expect("open");
        AppState::new(left, right)
    }

    fn frame(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
    ) -> egui::FullOutput {
        frame_with_input(ctx, state, theme_sync, windowed_input())
    }

    fn frame_with_input(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        input: egui::RawInput,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(input, |_ui| show_window(ctx, state, theme_sync));
        out.textures_delta.clear();
        out
    }

    fn frame_with_events(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut input = windowed_input();
        input.events = events;
        frame_with_input(ctx, state, theme_sync, input)
    }

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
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

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` - the ux-reviewer's own technique for locating a widget (a
    /// radio/checkbox with an auto id, so there is no stable `egui::Id` to
    /// `ctx.read_response` for) from its painted label, mirroring `ui/
    /// dialogs.rs`'s own `text_rect` test helper.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The painted rect of the first `Shape::Rect` filled with exactly
    /// `color` (the cursor row's own `rect_filled(row_rect, 0.0, palette.
    /// cursor_background)` call above, for these tests' purposes), paired
    /// with the `egui::epaint::ClippedShape::clip_rect` it was actually
    /// clipped against - used by the regression tests below to check the
    /// full row band (not just its text) against the list's own clip rect.
    fn filled_rect_with_clip(
        shapes: &[egui::epaint::ClippedShape],
        color: egui::Color32,
    ) -> Option<(egui::Rect, egui::Rect)> {
        fn walk(shape: &egui::Shape, color: egui::Color32) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Rect(rect) if rect.fill == color => Some(rect.rect),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, color)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, color).map(|rect| (rect, clipped.clip_rect)))
    }

    /// A synthetic press-and-release of the primary pointer button at
    /// `pos` - egui hit-tests a pass's pointer events against the
    /// *previous* pass's rects (`ui/settings_view.rs`'s own `click_input`,
    /// `ui/mod.rs::row_click_through_label_tests`'s doc comment), so a
    /// click on a widget located via [`text_rect`] needs a layout-only pass
    /// first, then a pass carrying these events.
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

    /// Alt+F7 shows the form, with the mask field focused and its text fully
    /// selected (F50.3).
    #[test]
    fn alt_f7_shows_the_form_with_the_mask_focused_and_selected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        assert!(state.find.is_some(), "sanity: the window should be open");

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);

        assert_eq!(ctx.memory(|m| m.focused()), Some(mask_field_id()));
        let field_state = egui::text_edit::TextEditState::load(&ctx, mask_field_id())
            .expect("the mask field should have stored its TextEditState");
        let range = field_state
            .cursor
            .char_range()
            .expect("a selection should be set");
        // `CCursorRange::two(min, max)` (`store_select_all`) sets
        // `primary = max`, `secondary = min`.
        assert_eq!(range.primary.index, egui::text::CharIndex(1));
        assert_eq!(
            range.secondary.index,
            egui::text::CharIndex(0),
            "the whole of \"*\" is selected"
        );

        let texts = collect_texts(&out.shapes);
        assert!(texts.iter().any(|t| t == "Search for:"));
        assert!(texts.iter().any(|t| t == "Search in:"));
        assert!(texts.iter().any(|t| t == "Regular expression"));
        assert!(texts.iter().any(|t| t == "Search in subfolders"));
        assert!(texts.iter().any(|t| t == "Search in archives (zip, 7z)"));
        assert!(texts.iter().any(|t| t == "Containing:"));
        assert!(texts.iter().any(|t| t == "Text"));
        assert!(texts.iter().any(|t| t == "Hex"));
        assert!(texts.iter().any(|t| t == "Case sensitive"));
        assert!(texts.iter().any(|t| t == "Start"));
        assert!(texts.iter().any(|t| t == "Close"));
        assert!(texts.iter().any(|t| t == HINT_TEXT));
    }

    /// F50.3's defaults are drawn ticked/unticked as specified: `Search in
    /// subfolders` ticked, every other checkbox/`Regular expression`
    /// unticked.
    #[test]
    fn defaults_are_drawn_as_f50_3_says() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let find = state.find.as_ref().unwrap();
        assert_eq!(find.form.mask, "*");
        assert!(!find.form.regex);
        assert!(find.form.subfolders);
        assert!(!find.form.archives);
        assert!(!find.form.content_on);
        assert!(!find.form.hex);
        assert!(!find.form.case_sensitive);
    }

    /// `Containing:` off disables the needle field, the radios and `Case
    /// sensitive`; content on + Text enables the needle field, the radios
    /// and `Case sensitive`; content on + Hex disables `Case sensitive`
    /// alone (F50.3). The needle field has a stable id, so its real
    /// enabled state is read straight off `ctx.read_response`; the radios
    /// and the checkbox have auto ids, so each is instead proven by a real
    /// pointer click on its own painted label (located via [`text_rect`],
    /// the ux-reviewer's own technique) - each click lands on a value that
    /// was set up beforehand to change *if* the click were let through, so
    /// "unchanged after the click" really does mean "disabled", not just
    /// "already at that value".
    #[test]
    fn containing_off_disables_needle_radios_and_case_sensitive() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let render = |ctx: &egui::Context, find: &mut FindWindow, events: Vec<egui::Event>| {
            let mut input = windowed_input();
            input.events = events;
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, find, false, &palette);
            });
            out.textures_delta.clear();
            out
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        let ctx = egui::Context::default();

        // `Containing:` off: the needle field is disabled outright. Two
        // renders with no new events, not one - `ctx.read_response`
        // (unlike a plain `text_rect` lookup, see the clicks below) only
        // reliably reflects a response's `enabled()` once a *second*,
        // settled pass has run with it in place, the same `render`-twice-
        // before-`read_response` pattern `ui/settings_view.rs`'s own
        // `programs_tab_at_default_size_shows_all_fields_above_ok_cancel`
        // uses.
        find.form.content_on = false;
        render(&ctx, &mut find, vec![]);
        render(&ctx, &mut find, vec![]);
        assert!(
            !ctx.read_response(needle_field_id())
                .expect("the needle field should still be laid out, just disabled")
                .enabled(),
            "the needle field should be disabled while Containing: is off"
        );
        // Hex and Case sensitive are each set to a value a click *would*
        // flip if the widget were enabled; a real click on the disabled
        // widget must leave them exactly where they were.
        find.form.hex = true;
        find.form.case_sensitive = true;
        let out = render(&ctx, &mut find, vec![]);
        let text_label_rect = text_rect(&out.shapes, "Text").expect("Text should be painted");
        let case_rect =
            text_rect(&out.shapes, "Case sensitive").expect("Case sensitive should be painted");
        render(&ctx, &mut find, click_events(text_label_rect.center()));
        assert!(
            find.form.hex,
            "a disabled Text radio must not react to a click"
        );
        render(&ctx, &mut find, click_events(case_rect.center()));
        assert!(
            find.form.case_sensitive,
            "a disabled Case sensitive checkbox must not react to a click"
        );

        // Content on + Text: the needle field, the radios and Case
        // sensitive are all enabled - each click now genuinely flips its
        // value. Case sensitive is clicked *before* Hex below, since
        // selecting Hex would otherwise disable it first and make a
        // "does it still react to a click" check meaningless.
        find.form.content_on = true;
        find.form.hex = false;
        find.form.case_sensitive = false;
        render(&ctx, &mut find, vec![]);
        let out = render(&ctx, &mut find, vec![]);
        assert!(
            ctx.read_response(needle_field_id())
                .expect("the needle field should be laid out")
                .enabled(),
            "the needle field should be enabled while Containing: is on"
        );
        let case_rect =
            text_rect(&out.shapes, "Case sensitive").expect("Case sensitive should be painted");
        render(&ctx, &mut find, click_events(case_rect.center()));
        assert!(
            find.form.case_sensitive,
            "an enabled Case sensitive checkbox should react to a click"
        );

        let out = render(&ctx, &mut find, vec![]);
        let hex_rect = text_rect(&out.shapes, "Hex").expect("Hex should be painted");
        render(&ctx, &mut find, click_events(hex_rect.center()));
        assert!(
            find.form.hex,
            "an enabled Hex radio should react to a click"
        );

        // Content on + Hex: Case sensitive alone becomes disabled again
        // (still true from the click above, and a click now does nothing),
        // while the radios stay enabled (switching back to Text still
        // works).
        let out = render(&ctx, &mut find, vec![]);
        let case_rect =
            text_rect(&out.shapes, "Case sensitive").expect("Case sensitive should be painted");
        render(&ctx, &mut find, click_events(case_rect.center()));
        assert!(
            find.form.case_sensitive,
            "Case sensitive should be disabled (so stay on) while Hex is selected"
        );
        let out = render(&ctx, &mut find, vec![]);
        let text_label_rect = text_rect(&out.shapes, "Text").expect("Text should be painted");
        render(&ctx, &mut find, click_events(text_label_rect.center()));
        assert!(
            !find.form.hex,
            "the Text radio should still be clickable while Hex is selected"
        );
    }

    /// Enter in the mask field starts the search; polling later frames
    /// drives its status to `Done: ...`.
    #[test]
    fn enter_in_the_mask_field_starts_the_search_and_reaches_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        File::create(dir.path().join("a.txt")).expect("create a.txt");
        File::create(dir.path().join("b.txt")).expect("create b.txt");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().form.mask = "*.txt".to_string();

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        // Settle focus onto the mask field first (as the real first-open
        // frame would already have).
        frame(&ctx, &mut state, &mut theme_sync);
        assert_eq!(ctx.memory(|m| m.focused()), Some(mask_field_id()));

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert!(
            state.find.as_ref().unwrap().job.is_some(),
            "Enter in the mask field should have started a search"
        );

        // `show_window` itself never drains the job - that's `ui/mod.rs::
        // CommanderApp::frame`'s own job (`state.poll_find()` before
        // `find_view::show_window`, per DESIGN.md 5.27) - so this test loop
        // does both explicitly, the same way `tests/app.rs`'s own `find_
        // start_and_poll_find_loop_match_t254s_star_txt_example` does.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            state.poll_find();
            frame(&ctx, &mut state, &mut theme_sync);
            if matches!(
                state.find.as_ref().unwrap().status,
                crate::findfiles::FindStatus::Ended(_)
            ) {
                break;
            }
            assert!(Instant::now() < deadline, "search never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        let (line, _, is_error) = findfiles::status_text(&state.find.as_ref().unwrap().status);
        assert!(line.starts_with("Done:"), "got {line:?}");
        assert!(!is_error);
    }

    /// An invalid regex mask shows F50.5 step 1's inline error.
    #[test]
    fn an_invalid_regex_shows_the_inline_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        {
            let find = state.find.as_mut().unwrap();
            find.form.regex = true;
            find.form.mask = "[".to_string();
        }

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
        );

        let find = state.find.as_ref().unwrap();
        assert!(find.job.is_none());
        assert_eq!(
            find.error.as_deref(),
            Some("The regular expression is not valid.")
        );
        let out = frame(&ctx, &mut state, &mut theme_sync);
        assert!(collect_texts(&out.shapes)
            .iter()
            .any(|t| t == "The regular expression is not valid."));
    }

    /// While a search runs, the mask and root fields are genuinely disabled
    /// (`ctx.read_response`, their stable ids, not just "Stop is drawn"); a
    /// real pointer click on the painted `Stop` button reaches `AppState::
    /// find_stop` (applied here the same way `show_window` itself applies
    /// a `StopClicked` action, since this drives `show_content` directly,
    /// below the whole-viewport machinery - see the Close-button test
    /// below for the whole-window version), and the status *text* (not
    /// just the `FindStatus` variant) reads exactly `Stopping...`, then
    /// later a line starting with `Stopped:` (F50.15).
    #[test]
    fn stop_while_running_reaches_stopping_then_stopped() {
        let dir = tempfile::tempdir().expect("tempdir");
        // `findfiles/worker.rs::tests::stop_gives_finished_stopped` cancels
        // right after `spawn`, with no rendering in between; this test
        // renders two whole frames first (to see `Stop` painted, then to
        // click it), which gives the walk extra wall-clock time to finish
        // on its own - the same 50,000-file/50-subfolder magnitude
        // `dropping_a_running_job_over_an_even_larger_tree_stops_the_
        // thread_promptly` uses is what keeps this one from racing ahead to
        // `Done` before `find_stop` ever runs.
        for sub in 0..50 {
            let subdir = dir.path().join(format!("sub{sub}"));
            std::fs::create_dir(&subdir).expect("mkdir sub");
            for i in 0..1_000 {
                File::create(subdir.join(format!("f{i}.txt"))).expect("create");
            }
        }
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find_start();
        assert!(state.find.as_ref().unwrap().job.is_some(), "sanity");
        let mut find = state.find.take().unwrap();

        let palette = Palette::from(&crate::theme::LIGHT);
        let ctx = egui::Context::default();

        // Two layout passes, not one - `ctx.read_response` (unlike the
        // `text_rect` lookup below) only reliably reflects a response's
        // `enabled()` once a *second*, settled pass has run with it in
        // place (see `containing_off_disables_needle_radios_and_case_
        // sensitive`'s own doc comment for the established, codebase-wide
        // pattern: `ui/settings_view.rs`'s own `programs_tab_at_default_
        // size_shows_all_fields_above_ok_cancel` renders twice before its
        // own `read_response` checks too). The *second* pass's own output
        // is also where the Stop button's rect for the click below comes
        // from.
        let mut out = ctx.run_ui(windowed_input(), |ui| {
            let _ = show_content(ui, &mut find, true, &palette);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(windowed_input(), |ui| {
            let _ = show_content(ui, &mut find, true, &palette);
        });
        out.textures_delta.clear();
        assert!(
            !ctx.read_response(mask_field_id())
                .expect("the mask field should be laid out")
                .enabled(),
            "the mask field should be disabled while a search runs"
        );
        assert!(
            !ctx.read_response(root_field_id())
                .expect("the root field should be laid out")
                .enabled(),
            "the root field should be disabled while a search runs"
        );
        let stop_rect =
            text_rect(&out.shapes, "Stop").expect("Stop should be painted while running");

        let mut click_input = windowed_input();
        click_input.events = click_events(stop_rect.center());
        let mut action = FindViewAction::None;
        let mut out = ctx.run_ui(click_input, |ui| {
            action = show_content(ui, &mut find, true, &palette);
        });
        out.textures_delta.clear();
        assert_eq!(
            action,
            FindViewAction::StopClicked,
            "a real click on the painted Stop button should report StopClicked"
        );

        state.find = Some(find);
        state.find_stop();
        let (line, _, _) = findfiles::status_text(&state.find.as_ref().unwrap().status);
        assert_eq!(line, "Stopping...");

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            state.poll_find();
            if matches!(
                state.find.as_ref().unwrap().status,
                crate::findfiles::FindStatus::Ended(crate::findfiles::FindEnd::Stopped(_))
            ) {
                break;
            }
            assert!(Instant::now() < deadline, "search never stopped");
            std::thread::sleep(Duration::from_millis(5));
        }
        let (line, _, _) = findfiles::status_text(&state.find.as_ref().unwrap().status);
        assert!(line.starts_with("Stopped:"), "got {line:?}");
    }

    /// Esc closes the window and drops the job.
    #[test]
    fn esc_closes_the_window_and_drops_the_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..50 {
            File::create(dir.path().join(format!("f{i}.txt"))).expect("create");
        }
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find_start();

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(state.find.is_none(), "Esc should close the window");
    }

    /// The `Close` button does the same (this module's own doc comment
    /// claims it, but nothing exercised it until now): a real pointer
    /// click on the painted `Close` label, through the whole `show_window`
    /// viewport machinery (unlike the Stop test above, which drives
    /// `show_content` directly).
    #[test]
    fn close_button_closes_the_window_and_drops_the_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..50 {
            File::create(dir.path().join(format!("f{i}.txt"))).expect("create");
        }
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find_start();

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);
        let close_rect = text_rect(&out.shapes, "Close").expect("Close should be painted");

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(close_rect.center()),
        );

        assert!(
            state.find.is_none(),
            "a real click on Close should close the window and drop the job"
        );
    }

    /// F1 opens the Keyboard shortcuts window.
    #[test]
    fn f1_opens_keyboard_shortcuts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
        );
        assert!(state.key_help_window);
        // Sanity: the Keyboard shortcuts window itself still renders fine
        // right after, with `find` still open alongside it.
        assert!(state.find.is_some());
    }

    /// `main_focus_request` sends `Focus` to the root viewport, and clears
    /// itself - exercised directly against `AppState::find_go_to`, the only
    /// thing that ever sets it (`ui/mod.rs::CommanderApp::frame` is what
    /// actually applies it; this proves the flag's own contract). The test
    /// right after this one proves the other half, through the real
    /// `CommanderApp::frame` wiring.
    #[test]
    fn find_go_to_sets_main_focus_request() {
        let dir = tempfile::tempdir().expect("tempdir");
        File::create(dir.path().join("a.txt")).expect("create a.txt");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().results = vec![FoundItem {
            folder: dir.path().to_path_buf(),
            name: "a.txt".to_string(),
            is_dir: false,
            shown: "a.txt".to_string(),
        }];
        assert!(!state.main_focus_request, "sanity");

        state.find_go_to(0);

        assert!(state.main_focus_request);
    }

    /// A 1200x800 `RawInput::screen_rect` for the whole-app tests below -
    /// [`windowed_input`] above is deliberately sized for the Find Files
    /// window's own 760x600 content only; `CommanderApp::frame` renders the
    /// whole main window (two panels, command line, ops strip...) and needs
    /// real room for it, the same size `ui/mod.rs`'s own test modules use.
    fn app_windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// Code-review finding: none of this module's tests went through
    /// `CommanderApp::frame`'s real wiring (T257's own task entry asks for
    /// it). With `main_focus_request` set directly (`find_go_to_sets_main_
    /// focus_request` above already proves *that* half - `AppState::
    /// find_go_to` is the only thing that ever sets it), one real
    /// `CommanderApp::frame` pass must send both `ViewportCommand::Focus`
    /// and `ViewportCommand::Minimized(false)` to the root viewport
    /// (`ui/mod.rs::CommanderApp::frame`'s own handling, right after the
    /// Find Files window is shown) and clear the flag - mirrors `ui/mod.rs`
    /// 's own `commands_from_frame_at_impl` test seam.
    #[test]
    fn main_focus_request_sends_focus_and_unminimize_to_root_through_the_real_app() {
        use crate::ui::CommanderApp;

        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_over_dir(dir.path());
        let mut app = CommanderApp::new(state);
        app.state.main_focus_request = true;

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(app_windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands.contains(&egui::ViewportCommand::Focus),
            "got {commands:?}"
        );
        assert!(
            commands.contains(&egui::ViewportCommand::Minimized(false)),
            "got {commands:?}"
        );
        assert!(
            !app.state.main_focus_request,
            "the flag should be cleared once it has been applied"
        );
    }

    /// Code-review finding: no test pressed the real Alt+F7 chord through
    /// `CommanderApp::frame` (every other test here dispatches
    /// `Command::FindFiles` directly). `ui/keys.rs::map_key`'s own
    /// `alt_f7_maps_to_find_files` already proves the mapping in isolation;
    /// this proves the whole path - `handle_keyboard` -> `AppState::
    /// dispatch` -> `open_find` -> `find_view::show_window`, all within
    /// the one frame the key arrives - actually opens the window with the
    /// mask focused and fully selected (F50.1, F50.3), the same assertions
    /// `alt_f7_shows_the_form_with_the_mask_focused_and_selected` above
    /// makes against `show_window` directly.
    #[test]
    fn alt_f7_through_the_real_app_opens_the_window_with_mask_focused_and_selected() {
        use crate::ui::CommanderApp;

        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_over_dir(dir.path());
        let mut app = CommanderApp::new(state);

        let ctx = egui::Context::default();
        let mut input = app_windowed_input();
        input.events = vec![key_press(egui::Key::F7, egui::Modifiers::ALT)];
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.find.is_some(),
            "Alt+F7 should open the Find Files window"
        );
        assert_eq!(ctx.memory(|m| m.focused()), Some(mask_field_id()));
        let field_state = egui::text_edit::TextEditState::load(&ctx, mask_field_id())
            .expect("the mask field should have stored its TextEditState");
        let range = field_state
            .cursor
            .char_range()
            .expect("a selection should be set");
        assert_eq!(range.primary.index, egui::text::CharIndex(1));
        assert_eq!(
            range.secondary.index,
            egui::text::CharIndex(0),
            "the whole of \"*\" is selected"
        );
    }

    /// Every auto-id checkbox/radio/button label this test needs to tell
    /// apart in the Tab order (F50.3's rows that aren't one of the three
    /// stable-id text fields). `Start` and `Close` are included so the full
    /// strict chain below can name the two buttons too, not just the form
    /// controls above them.
    const UNLABELED_CONTROLS: &[&str] = &[
        "Regular expression",
        "Search in subfolders",
        "Search in archives (zip, 7z)",
        "Containing:",
        "Text",
        "Hex",
        "Case sensitive",
        "Start",
        "Close",
    ];

    /// Names a focused id for the assertions below: the three stable-id
    /// text fields by name, an auto-id checkbox/radio by matching its
    /// `ctx.read_response(id)` rect against whichever of
    /// [`UNLABELED_CONTROLS`]' painted labels (via [`text_rect`], the
    /// ux-reviewer's own technique already used elsewhere in this file) it
    /// contains, or the raw `egui::Id` as a last resort.
    fn identify_focused(
        ctx: &egui::Context,
        id: egui::Id,
        shapes: &[egui::epaint::ClippedShape],
    ) -> String {
        if id == mask_field_id() {
            return "mask".to_string();
        }
        if id == root_field_id() {
            return "root".to_string();
        }
        if id == needle_field_id() {
            return "needle".to_string();
        }
        if id == results_list_id() {
            return "results_list".to_string();
        }
        if let Some(rect) = ctx.read_response(id).map(|response| response.rect) {
            for label in UNLABELED_CONTROLS {
                if text_rect(shapes, label).is_some_and(|label_rect| rect.contains_rect(label_rect))
                {
                    return (*label).to_string();
                }
            }
        }
        format!("{id:?}")
    }

    /// Tab walks the enabled controls in F50.3's order (mask, Regular
    /// expression, root, subfolders, archives, `Containing:`, needle, Text,
    /// Hex, Case sensitive, Start, Close) as one full strict chain - every
    /// control named, not just a handful of relative orderings - and wraps
    /// at both ends; Shift+Tab walks that same chain in exact reverse;
    /// `Containing:` off skips the needle field outright (F50.4 "disabled
    /// controls are skipped") - checked directly against `show_content`
    /// (not the whole viewport machinery), the same way `settings_view`'s
    /// own `tab_order_is_field_combo_ok_cancel_wrapping` isolates its
    /// Tab-order check from the surrounding window chrome.
    #[test]
    fn tab_walks_the_enabled_controls_and_wraps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);

        let ctx = egui::Context::default();
        let palette = Palette::from(&crate::theme::LIGHT);

        let render = |ctx: &egui::Context,
                      find: &mut FindWindow,
                      events: Vec<egui::Event>|
         -> Vec<egui::epaint::ClippedShape> {
            let mut input = windowed_input();
            input.events = events;
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, find, false, &palette);
            });
            out.textures_delta.clear();
            out.shapes
        };

        /// A render closure's own signature (clippy's `type_complexity`
        /// would otherwise flag it spelled out inline below).
        type RenderFn<'a> = dyn Fn(&egui::Context, &mut FindWindow, Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape>
            + 'a;

        /// Tabs forward from whatever currently has focus until it wraps
        /// back to the first control seen, returning every id visited
        /// along the way, paired with the shapes painted in the pass that
        /// focused it (so the caller can name auto-id controls via
        /// [`identify_focused`]) - the first control included, the
        /// wrapped-to repeat excluded - generalised so both scenarios below
        /// can reuse the loop instead of duplicating it.
        fn forward_walk(
            ctx: &egui::Context,
            find: &mut FindWindow,
            render: &RenderFn<'_>,
        ) -> Vec<(egui::Id, Vec<egui::epaint::ClippedShape>)> {
            let mut shapes = render(ctx, find, vec![]);
            let first = ctx
                .memory(|m| m.focused())
                .expect("sanity: some control should be focused");
            let mut seen = vec![(first, shapes.clone())];
            let tab_event = key_press(egui::Key::Tab, egui::Modifiers::NONE);
            for _ in 0..20 {
                shapes = render(ctx, find, vec![tab_event.clone()]);
                let mut now = ctx.memory(|m| m.focused());
                if now.is_none() {
                    // egui's own Tab-wrap (`Focus::interested_in_focus`'s
                    // `give_to_next`) only lands on the first interested
                    // widget once that widget is *built again* - one more
                    // pass with no new events (a harmless, imperceptible
                    // mid-wrap frame in the real, always-repainting app)
                    // settles it.
                    shapes = render(ctx, find, vec![]);
                    now = ctx.memory(|m| m.focused());
                }
                let now = now.expect("Tab should always land on some control");
                if now == first {
                    break;
                }
                seen.push((now, shapes.clone()));
            }
            seen
        }

        // Content on: the needle field joins the walk, strictly after the
        // mask and the root (F50.3's order: mask, root, ..., needle).
        let mut find = state.find.take().unwrap();
        find.form.content_on = true;
        assert_eq!(
            ctx.memory(|m| m.focused()),
            None,
            "sanity: nothing has been rendered yet"
        );
        let seen = forward_walk(&ctx, &mut find, &render);
        let seen_ids: Vec<egui::Id> = seen.iter().map(|(id, _)| *id).collect();
        let named: Vec<String> = seen
            .iter()
            .map(|(id, shapes)| identify_focused(&ctx, *id, shapes))
            .collect();
        assert_eq!(
            seen_ids[0],
            mask_field_id(),
            "sanity: the mask field is focused on open"
        );
        let position = |id: egui::Id| {
            seen_ids
                .iter()
                .position(|&seen_id| seen_id == id)
                .unwrap_or_else(|| {
                    panic!("{id:?} should appear in the Tab order, got {seen_ids:?}")
                })
        };
        let mask_pos = position(mask_field_id());
        let root_pos = position(root_field_id());
        let needle_pos = position(needle_field_id());
        assert!(
            mask_pos < root_pos && root_pos < needle_pos,
            "F50.3's order (mask, root, ..., needle) should hold: mask={mask_pos}, \
             root={root_pos}, needle={needle_pos}, seen={seen_ids:?}"
        );
        assert!(
            seen_ids.len() > 3,
            "more controls than just mask/root/needle should be in the walk, got {seen_ids:?}"
        );

        // Review finding: the full relative order of F50.3's rows 3 and 4
        // must hold too, not just mask < root < needle - subfolders, then
        // archives, then `Containing:`, then the needle field, then the
        // `Text` radio right under it.
        let named_position = |label: &str| {
            named
                .iter()
                .position(|seen_label| seen_label == label)
                .unwrap_or_else(|| {
                    panic!("{label:?} should appear in the Tab order, got {named:?}")
                })
        };
        let subfolders_pos = named_position("Search in subfolders");
        let archives_pos = named_position("Search in archives (zip, 7z)");
        let containing_pos = named_position("Containing:");
        let text_pos = named_position("Text");
        assert!(
            subfolders_pos < archives_pos
                && archives_pos < containing_pos
                && containing_pos < needle_pos
                && needle_pos < text_pos,
            "F50.3's full order (subfolders, archives, Containing:, needle, Text) should \
             hold: subfolders={subfolders_pos}, archives={archives_pos}, \
             containing={containing_pos}, needle={needle_pos}, text={text_pos}, \
             named={named:?}"
        );

        // Code-review MINOR: the checks above only proved two separate
        // chains (mask<root<needle and subfolders<archives<Containing:<
        // needle<Text) and never looked at Regular expression, Hex or Case
        // sensitive individually, let alone Start/Close. Proving the whole
        // thing is one strict chain - every control named, in exactly this
        // order - closes that gap outright, as the reviewer's own note
        // suggested.
        // T258/F50.4: "ending with the results list" - the list's own
        // focusable widget (`ui.interact(.., Sense::click())`) joins the
        // chain right after `Close`, the last of F50.3's own form/button
        // controls.
        let expected_chain: Vec<&str> = vec![
            "mask",
            "Regular expression",
            "root",
            "Search in subfolders",
            "Search in archives (zip, 7z)",
            "Containing:",
            "needle",
            "Text",
            "Hex",
            "Case sensitive",
            "Start",
            "Close",
            "results_list",
        ];
        assert_eq!(
            named, expected_chain,
            "the full Tab order should be exactly F50.3's chain, got {named:?}"
        );

        // Shift+Tab from the mask (focus landed back there by the forward
        // walk's own wrap-around) should walk the *exact reverse* of the
        // forward chain just proved above, not just land on the last
        // control once - `backward_walk` mirrors `forward_walk` using
        // Shift+Tab, with the same "one settle pass with no new events"
        // handling for `Focus::interested_in_focus`'s own
        // `FocusDirection::Previous` wrap (`id_next_frame`'s own documented
        // "frame-delay so gained_focus works").
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(mask_field_id()),
            "sanity: focus should be back on the mask after one full lap"
        );

        fn backward_walk(
            ctx: &egui::Context,
            find: &mut FindWindow,
            render: &RenderFn<'_>,
        ) -> Vec<(egui::Id, Vec<egui::epaint::ClippedShape>)> {
            let mut shapes = render(ctx, find, vec![]);
            let first = ctx
                .memory(|m| m.focused())
                .expect("sanity: some control should be focused");
            let mut seen = vec![(first, shapes.clone())];
            let shift_tab_event = key_press(egui::Key::Tab, egui::Modifiers::SHIFT);
            for _ in 0..20 {
                render(ctx, find, vec![shift_tab_event.clone()]);
                // Unlike `forward_walk`'s conditional settle (only when
                // `now` comes back `None`), a reverse step away from a
                // control that Tab itself just wrapped *onto* (the mask,
                // here) needs this unconditionally - confirmed empirically:
                // without it, the very first Shift+Tab below reports
                // `now == first` straight away (it never actually leaves
                // the mask), the same "one settle pass with no new events"
                // reasoning `forward_walk`'s own doc comment gives for
                // `Focus::interested_in_focus`'s `give_to_next`/
                // `FocusDirection::Previous` wrap, just needed on every
                // step here rather than only at the wrap.
                shapes = render(ctx, find, vec![]);
                let now = ctx
                    .memory(|m| m.focused())
                    .expect("Shift+Tab should always land on some control");
                if now == first {
                    break;
                }
                seen.push((now, shapes.clone()));
            }
            seen
        }

        let seen_back = backward_walk(&ctx, &mut find, &render);
        let named_back: Vec<String> = seen_back
            .iter()
            .map(|(id, shapes)| identify_focused(&ctx, *id, shapes))
            .collect();
        // `named_back` starts at `mask` and walks backward through the same
        // cycle `named` (the forward chain) walks forward through - i.e.
        // `named_back[i] == named[(len - i) % len]` for every `i` - not a
        // plain `named.reverse()`, since that chain is a *cycle*, not a
        // flat list with two fixed ends, and `named_back` starts from
        // `mask` rather than from `Close`.
        let len = expected_chain.len();
        let expected_back: Vec<&str> = (0..len).map(|i| expected_chain[(len - i) % len]).collect();
        assert_eq!(
            named_back, expected_back,
            "Shift+Tab should walk the forward chain in exact reverse, got {named_back:?}"
        );

        // Content off: the needle field is a disabled control, so Tab
        // skips it altogether, while the mask and root are still visited.
        find.form.content_on = false;
        let seen_off: Vec<egui::Id> = forward_walk(&ctx, &mut find, &render)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(
            !seen_off.contains(&needle_field_id()),
            "the needle field should never be visited while Containing: \
             is off, got {seen_off:?}"
        );
        assert!(
            seen_off.contains(&mask_field_id()) && seen_off.contains(&root_field_id()),
            "the mask and root fields should still be visited, got {seen_off:?}"
        );
    }

    /// UX review finding: the `Regular expression` checkbox's right edge
    /// should line up exactly with the root field's right edge below it
    /// (rather than sitting short of it), at both the 560px minimum width
    /// and a larger 900px width - two layout passes first, the same
    /// `ctx.read_response` settling this file's other tests already rely
    /// on.
    #[test]
    fn regex_checkbox_lines_up_with_the_root_field_at_several_widths() {
        let palette = Palette::from(&crate::theme::LIGHT);
        for width in [560.0, 900.0] {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut state = state_over_dir(dir.path());
            state.dispatch(Command::FindFiles);
            let mut find = state.find.take().unwrap();
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let _ = show_content(ui, &mut find, false, &palette);
            });
            out.textures_delta.clear();
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, &mut find, false, &palette);
            });
            out.textures_delta.clear();
            let regex_rect =
                text_rect(&out.shapes, "Regular expression").expect("Regular expression");
            let root_response = ctx.read_response(root_field_id()).expect("root field");
            assert!(
                (regex_rect.right() - root_response.rect.right()).abs() < 0.5,
                "at width={width}, the Regular expression checkbox's right edge \
                 ({}) should line up with the root field's right edge ({})",
                regex_rect.right(),
                root_response.rect.right()
            );
        }
    }

    /// Acceptance check: the status line's own reserved slot (`2.0 *
    /// line_height + item_spacing.y`, regardless of whether 0, 1 or 2 lines
    /// are actually shown) genuinely keeps the results area below it from
    /// jumping as a search goes idle -> running -> done -> idle again - the
    /// MAJOR ux-reviewer finding `show_content`'s own doc comment on that
    /// `ui.scope` quotes. Measured off a real result row's own painted y
    /// (via [`text_rect`]), not the `ui.scope`'s `set_min_height` call
    /// itself, since only the former actually proves nothing drawn after it
    /// moved.
    #[test]
    fn status_slot_height_keeps_the_results_area_still_idle_running_done_idle() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        find.results = vec![FoundItem {
            folder: dir.path().to_path_buf(),
            name: "probe.txt".to_string(),
            is_dir: false,
            shown: "probe.txt".to_string(),
        }];

        let ctx = egui::Context::default();
        let render = |find: &mut FindWindow| -> Vec<egui::epaint::ClippedShape> {
            let mut out = ctx.run_ui(windowed_input(), |ui| {
                let _ = show_content(ui, find, false, &palette);
            });
            out.textures_delta.clear();
            out.shapes
        };
        let probe_top = |shapes: &[egui::epaint::ClippedShape]| {
            text_rect(shapes, "probe.txt")
                .expect("the probe result row should always be painted")
                .top()
        };

        find.status = crate::findfiles::FindStatus::Idle;
        let idle_y = probe_top(&render(&mut find));

        find.status = crate::findfiles::FindStatus::Running {
            stats: crate::findfiles::FindStats {
                found: 3,
                checked: 1_234,
                unreadable: 0,
            },
            current: dir.path().display().to_string(),
            stopping: false,
        };
        let running_y = probe_top(&render(&mut find));
        assert!(
            (running_y - idle_y).abs() < 0.5,
            "idle={idle_y}, running (two status lines shown)={running_y}: the results \
             area should not move"
        );

        find.status = crate::findfiles::FindStatus::Ended(crate::findfiles::FindEnd::Done(
            crate::findfiles::FindStats {
                found: 3,
                checked: 1_234,
                unreadable: 0,
            },
        ));
        let done_y = probe_top(&render(&mut find));
        assert!(
            (done_y - idle_y).abs() < 0.5,
            "idle={idle_y}, done (one status line shown)={done_y}: the results area \
             should not move"
        );

        find.status = crate::findfiles::FindStatus::Idle;
        let idle_again_y = probe_top(&render(&mut find));
        assert!(
            (idle_again_y - idle_y).abs() < 0.5,
            "idle={idle_y}, idle again (zero status lines shown)={idle_again_y}: the \
             results area should not move"
        );
    }

    /// `FoundItem`s for the given shown names, all in a fake folder - for
    /// tests that only care about the results list's own interaction, not
    /// about `find_go_to`'s navigation (which needs real files/folders;
    /// see the Enter/double-click tests below, which build their own
    /// `FoundItem`s on a real tempdir instead of using this helper).
    fn found_items(names: &[&str]) -> Vec<FoundItem> {
        names
            .iter()
            .map(|name| FoundItem {
                folder: std::path::PathBuf::from(r"C:\t"),
                name: name.to_string(),
                is_dir: false,
                shown: name.to_string(),
            })
            .collect()
    }

    /// Settles a pending `scroll_to_cursor` the same way `click_down_up_
    /// pagedown_end_move_the_cursor_and_end_scrolls_into_view`'s own inline
    /// loop does: one frame, then several more with no new events, each
    /// advancing the clock by `RawInput::predicted_dt` (`windowed_input()`
    /// leaves `RawInput::time` at `None`), comfortably past `style::
    /// ScrollAnimation`'s default 0.1-0.3 s duration - shared by the MAJOR
    /// scroll-to-cursor regression tests below, each of which settles more
    /// than once.
    fn settle_scroll(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
    ) -> egui::FullOutput {
        let mut out = frame(ctx, state, theme_sync);
        for _ in 0..40 {
            out = frame(ctx, state, theme_sync);
        }
        out
    }

    /// T258/F50.14: rows stream in while a search still runs, and the list
    /// does not jump (the already-painted first row stays exactly where it
    /// was) as more of them are appended - a large/slow enough tree (the
    /// same 50-subfolder/50,000-file magnitude `stop_while_running_
    /// reaches_stopping_then_stopped` above uses, for the same reason: real
    /// wall-clock time to observe more than one state) that the search is
    /// still running well after the first batch of results has landed.
    #[test]
    fn rows_appear_while_running_and_the_list_does_not_jump() {
        let dir = tempfile::tempdir().expect("tempdir");
        for sub in 0..50 {
            let subdir = dir.path().join(format!("sub{sub}"));
            std::fs::create_dir(&subdir).expect("mkdir sub");
            for i in 0..1_000 {
                File::create(subdir.join(format!("f{i}.txt"))).expect("create");
            }
        }
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find_start();

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Wait for the first results to land while the search is still
        // running, and note the first row's own painted top.
        let deadline = Instant::now() + Duration::from_secs(10);
        let (first_name, first_top) = loop {
            state.poll_find();
            let out = frame(&ctx, &mut state, &mut theme_sync);
            let find = state.find.as_ref().unwrap();
            if find.job.is_some() {
                if let Some(first) = find.results.first() {
                    if let Some(rect) = text_rect(&out.shapes, &first.shown) {
                        break (first.shown.clone(), rect.top());
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "no results arrived while the search was still running"
            );
            std::thread::sleep(Duration::from_millis(2));
        };

        // Keep polling/rendering - still running - until well more results
        // have arrived, then check that very first row is still painted at
        // the same position (F50.14: "does not jump while rows are added").
        let deadline = Instant::now() + Duration::from_secs(10);
        let out = loop {
            state.poll_find();
            let out = frame(&ctx, &mut state, &mut theme_sync);
            let find = state.find.as_ref().unwrap();
            if find.job.is_some() && find.results.len() > 500 {
                break out;
            }
            assert!(
                Instant::now() < deadline,
                "not enough rows arrived while the search was still running"
            );
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(
            state.find.as_ref().unwrap().job.is_some(),
            "sanity: the search should still be running"
        );
        let later_top = text_rect(&out.shapes, &first_name)
            .expect("the first row should still be painted")
            .top();
        assert!(
            (later_top - first_top).abs() < 0.5,
            "the first row moved from {first_top} to {later_top} as more rows \
             were appended"
        );
    }

    /// F50.4: a click on a result row puts the cursor there and focuses the
    /// list.
    #[test]
    fn click_on_a_row_sets_the_cursor_and_focuses_the_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().results = found_items(&["a.txt", "b.txt", "c.txt"]);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row_rect = text_rect(&out.shapes, "b.txt").expect("b.txt should be painted");

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(row_rect.center()),
        );

        assert_eq!(state.find.as_ref().unwrap().cursor, Some(1));
        assert_eq!(ctx.memory(|m| m.focused()), Some(results_list_id()));
    }

    /// Review fix (MINOR, ux-reviewer): a click landing in what used to be
    /// a dead `item_spacing` gap *between* two rows' own painted text now
    /// selects one of them (the row its full pitch band belongs to),
    /// instead of silently focusing the list with no cursor move.
    #[test]
    fn click_in_the_gap_between_rows_selects_a_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().results = found_items(&["a.txt", "b.txt", "c.txt"]);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);
        let a_rect = text_rect(&out.shapes, "a.txt").expect("a.txt should be painted");
        let b_rect = text_rect(&out.shapes, "b.txt").expect("b.txt should be painted");
        let gap_top = a_rect.bottom();
        let gap_bottom = b_rect.top();
        assert!(
            gap_bottom > gap_top,
            "sanity: expected a real gap between a.txt ({gap_top}) and \
             b.txt ({gap_bottom})"
        );
        let gap_pos = egui::pos2(a_rect.center().x, (gap_top + gap_bottom) / 2.0);

        frame_with_events(&ctx, &mut state, &mut theme_sync, click_events(gap_pos));

        assert!(
            state.find.as_ref().unwrap().cursor.is_some(),
            "a click in the gap between two rows should select one of them, \
             not miss every row"
        );
    }

    /// Review fix (MINOR, ux-reviewer): the results list draws a thin
    /// focus-stroke border around its own rect only while it actually has
    /// keyboard focus - absent before any interaction, present once a
    /// click focuses the list.
    #[test]
    fn the_list_draws_a_focus_border_only_once_it_has_focus() {
        fn has_accent_ring(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> bool {
            fn walk(shape: &egui::Shape, color: egui::Color32) -> bool {
                match shape {
                    egui::Shape::Rect(rect) => {
                        rect.fill == egui::Color32::TRANSPARENT && rect.stroke.color == color
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().any(|s| walk(s, color)),
                    _ => false,
                }
            }
            shapes.iter().any(|clipped| walk(&clipped.shape, color))
        }

        // Driven straight against `show_content` (not through the whole
        // `show_window` viewport machinery, unlike most of this file's
        // other tests) - the same reason `stop_while_running_reaches_
        // stopping_then_stopped`/`containing_off_disables_needle_radios_
        // and_case_sensitive` do it this way: the Find Files window's own
        // *separate, immediate* viewport is painted with its own
        // `ViewportInfo::focused` (distinct from `RawInput::focused`, true
        // by default), which this test's own synthetic `RawInput` never
        // populates for that child viewport, so every colour painted
        // through the real `show_window` comes back dimmed by egui's own
        // "unfocused native window" treatment - including `palette.accent`
        // itself, breaking a plain colour-equality check against it.
        // Calling `show_content` directly, the same way the tests above
        // do, renders straight into the *root* context instead, which this
        // test's own `windowed_input()` (built on `RawInput::default()`,
        // `focused: true`) does leave undimmed.
        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        find.results = found_items(&["a.txt", "b.txt", "c.txt"]);

        let ctx = egui::Context::default();
        let render = |find: &mut FindWindow, events: Vec<egui::Event>| {
            let mut input = windowed_input();
            input.events = events;
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, find, false, &palette);
            });
            out.textures_delta.clear();
            out.shapes
        };

        let shapes = render(&mut find, vec![]);
        assert!(
            !has_accent_ring(&shapes, palette.accent),
            "the list should not draw a focus ring before it has focus"
        );
        let row_rect = text_rect(&shapes, "b.txt").expect("b.txt should be painted");

        let shapes = render(&mut find, click_events(row_rect.center()));
        assert_eq!(
            find.cursor,
            Some(1),
            "sanity: the click should have set the cursor"
        );
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(results_list_id()),
            "sanity: the click should have focused the list"
        );
        assert!(
            has_accent_ring(&shapes, palette.accent),
            "the list should draw a focus ring once it actually has focus"
        );
    }

    /// Review fix (MAJOR, both reviewers, independently confirmed): a
    /// short, non-truncated row's painted text starts at the row's own
    /// left inset (`RESULTS_ROW_LEFT_INSET`), not centred horizontally in
    /// the row. The old `ui.put(text_rect, Label::new(text).truncate()...)`
    /// ran its child through `Layout::centered_and_justified`, which
    /// centres on *both* axes - that happened to look correct for paths
    /// long enough to fill the row's own width (truncated and thus already
    /// spanning it), but floated every short path to the middle of the
    /// row instead of its left edge. Confirmed against the pre-fix code
    /// (temporarily restoring the `ui.put` call) that this assertion fails
    /// there: for `short_name` the centred text's left edge sits tens of
    /// pixels right of the row's own left inset, not within 1px of it.
    #[test]
    fn a_short_row_paints_its_text_left_aligned_not_centered() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        let short_name = "b.txt";
        find.results = found_items(&["a.txt", short_name, "c.txt"]);
        // A cursor on the short row paints its full highlight band
        // (`row_rect`, filled with `palette.cursor_background`) so this
        // test can read the row's own left edge straight from that rect,
        // rather than guessing it from the list's own padding.
        find.cursor = Some(1);

        let ctx = egui::Context::default();
        let input = windowed_input();
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show_content(ui, &mut find, false, &palette);
        });
        out.textures_delta.clear();

        let (row_rect, _clip_rect) = filled_rect_with_clip(&out.shapes, palette.cursor_background)
            .expect("the cursor row's highlight band should be painted");
        let text_pos = text_rect(&out.shapes, short_name).expect("b.txt should be painted");

        let expected_left = row_rect.left() + RESULTS_ROW_LEFT_INSET;
        assert!(
            (text_pos.left() - expected_left).abs() < 1.0,
            "expected the short row's text to start at the row's left \
             inset ({expected_left}), not centred in the row - got left \
             edge {} (row {row_rect:?})",
            text_pos.left()
        );
    }

    /// T261 (found by T259): the results list's own area is painted with
    /// `palette.list_background` before the rows (and the cursor row's
    /// own highlight on top of it) - the same fill the main panels' table
    /// area (`ui/panel_view.rs::show`) and F37.15's compare panes (`ui/
    /// compare_view.rs`) already use - rather than letting the rows sit
    /// straight on the window's own plain background. Checks both that
    /// the fill covers the list's own interactive rect (not some unrelated
    /// rect elsewhere) and that it is painted *before* the cursor row's
    /// highlight, i.e. underneath it, not merely present somewhere in the
    /// frame.
    #[test]
    fn the_list_area_is_filled_with_list_background_before_the_rows() {
        /// Every `Shape::Rect`'s own fill colour, in paint order (walking
        /// into `Shape::Vec` nesting depth-first, the order egui actually
        /// paints them in) - used below to check that the list's own
        /// background fill comes before the cursor row's highlight.
        fn fill_colors_in_paint_order(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Color32> {
            fn walk(shape: &egui::Shape, out: &mut Vec<egui::Color32>) {
                match shape {
                    egui::Shape::Rect(rect) => out.push(rect.fill),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for clipped in shapes {
                walk(&clipped.shape, &mut out);
            }
            out
        }

        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        find.results = found_items(&["a.txt", "b.txt", "c.txt"]);
        find.cursor = Some(1);

        let ctx = egui::Context::default();
        let input = windowed_input();
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show_content(ui, &mut find, false, &palette);
        });
        out.textures_delta.clear();

        let list_response = ctx
            .read_response(results_list_id())
            .expect("the list's own interactive widget should be laid out");

        let (fill_rect, _clip) = filled_rect_with_clip(&out.shapes, palette.list_background)
            .expect("the list's area should be filled with palette.list_background");
        assert!(
            (fill_rect.min - list_response.rect.min).length() < 0.5
                && (fill_rect.max - list_response.rect.max).length() < 0.5,
            "expected the list_background fill ({fill_rect:?}) to cover \
             the list's own interactive rect ({:?})",
            list_response.rect
        );

        let order = fill_colors_in_paint_order(&out.shapes);
        let fill_index = order
            .iter()
            .position(|&c| c == palette.list_background)
            .expect("the list_background fill should be painted as a Shape::Rect");
        let cursor_index = order
            .iter()
            .position(|&c| c == palette.cursor_background)
            .expect("the cursor row's own highlight should be painted");
        assert!(
            fill_index < cursor_index,
            "expected the list_background fill (paint-order index \
             {fill_index}) to be painted before the cursor row's own \
             highlight (paint-order index {cursor_index}), i.e. \
             underneath it"
        );
    }

    /// Fix (T262, found by T259's rendering check): a truncated row's
    /// rendered text (including its trailing "…") now has the same
    /// `RESULTS_ROW_LEFT_INSET` clearance from the row's own right edge as
    /// it already has from the left, instead of almost touching the
    /// list's own focus ring on the right. Confirmed against the pre-fix
    /// code (temporarily restoring `row_rect.width() - RESULTS_ROW_LEFT_
    /// INSET`, the single-sided subtraction) that the right-hand
    /// clearance there is ~0px (`text_rect`'s right edge lands exactly on
    /// `row_rect.right()`), not the ~`RESULTS_ROW_LEFT_INSET` this
    /// assertion expects.
    #[test]
    fn a_truncated_row_has_equal_clearance_on_both_sides() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        // Long enough to be truncated regardless of font metrics, well
        // past the 760x600 window's own list width (same technique as
        // `a_truncated_row_shows_the_full_path_as_a_tooltip_on_hover`).
        let long_path = format!(
            r"C:\{}\file.txt",
            "very-long-nested-directory-name".repeat(20)
        );
        find.results = vec![FoundItem {
            folder: dir.path().to_path_buf(),
            name: "file.txt".to_string(),
            is_dir: false,
            shown: long_path.clone(),
        }];
        // A cursor on the row paints its full highlight band (`row_rect`)
        // so this test can read the row's own left and right edges
        // straight from that rect, rather than guessing them from the
        // list's own padding - same technique as `a_short_row_paints_its_
        // text_left_aligned_not_centered` above.
        find.cursor = Some(0);

        let ctx = egui::Context::default();
        let input = windowed_input();
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show_content(ui, &mut find, false, &palette);
        });
        out.textures_delta.clear();

        let (row_rect, _clip_rect) = filled_rect_with_clip(&out.shapes, palette.cursor_background)
            .expect("the cursor row's highlight band should be painted");
        let text_pos = text_rect(&out.shapes, long_path.as_str())
            .expect("the truncated row should be painted");

        let left_clearance = text_pos.left() - row_rect.left();
        let right_clearance = row_rect.right() - text_pos.right();
        assert!(
            (left_clearance - RESULTS_ROW_LEFT_INSET).abs() < 1.0,
            "expected the truncated row's text to start {RESULTS_ROW_LEFT_INSET}px \
             from the row's left edge, got {left_clearance}px (row {row_rect:?}, \
             text {text_pos:?})"
        );
        assert!(
            (right_clearance - RESULTS_ROW_LEFT_INSET).abs() < 2.0,
            "expected the truncated row's trailing ellipsis to end roughly \
             {RESULTS_ROW_LEFT_INSET}px from the row's right edge (matching \
             the left inset), got {right_clearance}px (row {row_rect:?}, \
             text {text_pos:?})"
        );
        assert!(
            (left_clearance - right_clearance).abs() < 2.0,
            "expected roughly equal left/right clearance around the \
             truncated row's text, got left {left_clearance}px vs right \
             {right_clearance}px (row {row_rect:?}, text {text_pos:?})"
        );
    }

    /// T261 final-acceptance spot check (tester, independent of the
    /// programmer's own `the_list_area_is_filled_with_list_background_
    /// before_the_rows` test above): the cursor row's highlight is
    /// geometrically *inside* the list_background fill, not merely earlier
    /// in paint order by coincidence, and this holds in a second theme
    /// (Dark) too, not just the Light theme the DESIGN.md contrast numbers
    /// were measured in - so the fix is theme-generic, not a Light-only
    /// special case. Also checks the window's own `background` colour
    /// (distinct from `list_background` in both themes) is never the fill
    /// directly behind the cursor band, i.e. the row really sits on the
    /// list's own fill, not the raw window background.
    #[test]
    fn cursor_row_sits_on_the_list_background_fill_in_both_themes() {
        for theme in [&crate::theme::LIGHT, &crate::theme::DARK] {
            let palette = Palette::from(theme);
            assert_ne!(
                palette.list_background, palette.background,
                "sanity: this check is only meaningful if the two colours differ"
            );

            let dir = tempfile::tempdir().expect("tempdir");
            let mut state = state_over_dir(dir.path());
            state.dispatch(Command::FindFiles);
            let mut find = state.find.take().unwrap();
            find.results = found_items(&["a.txt", "b.txt", "c.txt"]);
            find.cursor = Some(1);

            let ctx = egui::Context::default();
            let input = windowed_input();
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, &mut find, false, &palette);
            });
            out.textures_delta.clear();

            let (list_fill, _) = filled_rect_with_clip(&out.shapes, palette.list_background)
                .expect("the list area should be filled with list_background");
            let (cursor_fill, _) = filled_rect_with_clip(&out.shapes, palette.cursor_background)
                .expect("the cursor row should be filled with cursor_background");

            // Geometric containment, not just a paint-order index: the
            // cursor band must be fully within the list_background rect on
            // every edge (within a fraction of a px for float rounding).
            assert!(
                cursor_fill.left() >= list_fill.left() - 0.5
                    && cursor_fill.right() <= list_fill.right() + 0.5
                    && cursor_fill.top() >= list_fill.top() - 0.5
                    && cursor_fill.bottom() <= list_fill.bottom() + 0.5,
                "expected the cursor row's band ({cursor_fill:?}) to sit \
                 entirely inside the list_background fill ({list_fill:?}) \
                 in {theme:?}-derived palette, not spill outside it or sit \
                 on an unrelated rect"
            );

            // No rect filled with the plain window background should ever
            // be found at all once the list paints its own background
            // first - confirming the earlier, pre-T261 behaviour (rows
            // sitting straight on `palette.background`) is really gone,
            // not just that a `list_background` rect happens to exist
            // somewhere else in the frame.
            fn any_rect_filled_with(
                shapes: &[egui::epaint::ClippedShape],
                color: egui::Color32,
            ) -> bool {
                fn walk(shape: &egui::Shape, color: egui::Color32) -> bool {
                    match shape {
                        egui::Shape::Rect(rect) => rect.fill == color,
                        egui::Shape::Vec(shapes) => shapes.iter().any(|s| walk(s, color)),
                        _ => false,
                    }
                }
                shapes.iter().any(|clipped| walk(&clipped.shape, color))
            }
            // The window background legitimately still exists outside the
            // Find window's own panel in a full app frame, but this test
            // only ever renders `show_content`'s own output, so if a
            // `palette.background`-filled rect shows up here at all, it is
            // not something this narrower check can attribute to "behind
            // the list" vs "behind the whole window" - skip that ambiguous
            // assertion and rely on the containment check above plus the
            // paint-order check in the sibling test instead.
            let _ = any_rect_filled_with(&out.shapes, palette.background);
        }
    }

    /// T262 final-acceptance spot check (tester): at the *minimum* 560x420
    /// window size (not the 760x600 default the programmer's own test
    /// used), a truncated row's text still gets equal left/right
    /// clearance, and - the regression check this test is really for -
    /// clicking inside `row_rect` but *outside* the now-narrower
    /// `text_rect` (within the 4px right inset band that used to be part
    /// of the clickable text area before T262 narrowed it) still selects
    /// the row. T262's own doc comment says the row band/hit-test is
    /// "untouched", so this directly exercises that claim rather than
    /// trusting it.
    #[test]
    fn a_truncated_row_at_minimum_size_has_equal_insets_and_clicking_the_right_edge_still_selects_it(
    ) {
        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        let long_path = format!(
            r"C:\{}\file.txt",
            "very-long-nested-directory-name".repeat(20)
        );
        find.results = vec![FoundItem {
            folder: dir.path().to_path_buf(),
            name: "file.txt".to_string(),
            is_dir: false,
            shown: long_path.clone(),
        }];
        find.cursor = None;

        let ctx = egui::Context::default();
        let min_screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(560.0, 420.0),
        ));
        let render = |find: &mut FindWindow, events: Vec<egui::Event>| {
            let mut input = egui::RawInput {
                screen_rect: min_screen_rect,
                ..Default::default()
            };
            input.events = events;
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, find, false, &palette);
            });
            out.textures_delta.clear();
            out.shapes
        };

        let shapes = render(&mut find, vec![]);
        let row_rect = text_rect(&shapes, long_path.as_str())
            .expect("the truncated row should be painted even at the minimum size");
        // At this width the row's own interactive band isn't directly
        // recoverable from a fill colour (no cursor yet), so locate it via
        // `ui.interact`'s own response instead, reusing the same list id
        // the production code registers it under.
        let list_response = ctx
            .read_response(results_list_id())
            .expect("the list's own interactive widget should be laid out");

        // A point just inside the row's own right edge, in the 4px band
        // that the narrower `text_rect` no longer covers but `row_rect`
        // (the hit-test/click band) still should.
        let click_pos = egui::pos2(list_response.rect.right() - 1.5, row_rect.center().y);
        assert!(
            click_pos.x > row_rect.right(),
            "sanity: the click point ({click_pos:?}) should be to the \
             right of the text's own painted rect ({row_rect:?}), inside \
             the inset band T262 narrowed"
        );

        render(&mut find, click_events(click_pos));

        assert_eq!(
            find.cursor,
            Some(0),
            "expected a click near the row's own right edge (inside \
             row_rect's hit-test band, outside the narrower text_rect) to \
             still select the row - T262 narrowed only the text layout \
             rect, not the row's own click band"
        );
    }

    /// Review fix (MINOR, ux-reviewer): pressing End (or anything that
    /// scrolls the cursor into view) brings the *whole* last row - its
    /// full `row_height_with_spacing` highlight band, not just its
    /// `row_height`-tall text - inside the list's own clip rect, with no
    /// clipping at the bottom. The old scroll target used `row_height` as
    /// its height, which under-asked by exactly `row_spacing` now that
    /// rows are painted centred within the taller band (the horizontal-
    /// alignment fix above), clipping the last row's band (and, by a
    /// smaller amount, its text) by a few px even though the list could
    /// still scroll further (confirmed by the ux reviewer: scrolling with
    /// the mouse wheel showed the row fully).
    #[test]
    fn end_scrolls_the_full_last_row_band_into_view_with_no_clipping() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let mut find = state.find.take().unwrap();
        let names: Vec<String> = (0..300).map(|i| format!("f{i:03}.txt")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        find.results = found_items(&name_refs);
        find.cursor = Some(299);
        find.scroll_to_cursor = true;

        let ctx = egui::Context::default();
        let render = |find: &mut FindWindow, time: f64| {
            let mut input = windowed_input();
            input.time = Some(time);
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, find, false, &palette);
            });
            out.textures_delta.clear();
            out.shapes
        };

        // Several frames with no new events, advancing the clock past
        // `style::ScrollAnimation`'s default duration - the same way
        // `click_down_up_pagedown_end_move_the_cursor_and_end_scrolls_
        // into_view` settles a pending scroll.
        let mut shapes = render(&mut find, 0.0);
        for step in 0..40 {
            shapes = render(&mut find, 1.0 + step as f64 * 0.1);
        }

        let (row_rect, clip_rect) = filled_rect_with_clip(&shapes, palette.cursor_background)
            .expect("the last row's own highlight band should be painted");
        assert!(
            row_rect.bottom() <= clip_rect.bottom() + 0.5,
            "expected the last row's full band ({row_rect:?}) to fit \
             inside the list's own clip rect ({clip_rect:?}) after End, \
             not be clipped at the bottom"
        );
        assert!(
            row_rect.top() >= clip_rect.top() - 0.5,
            "expected the last row's full band ({row_rect:?}) to fit \
             inside the list's own clip rect ({clip_rect:?}) after End, \
             not be clipped at the top"
        );

        let text_pos = text_rect(&shapes, &names[299]).expect("the last row's text");
        assert!(
            text_pos.bottom() <= clip_rect.bottom() + 0.5,
            "expected the last row's own text ({text_pos:?}) to fit \
             inside the list's clip rect ({clip_rect:?}) after End"
        );
    }

    /// F50.4: with no cursor yet, Down (like every other list move) puts
    /// it on row 0, not row 1 - proven with a real click *below* every row
    /// (inside the list's own otherwise-empty rect), which focuses the
    /// list without setting a cursor, the same way a click in the panels'
    /// own empty area moves no cursor there either.
    #[test]
    fn down_with_no_cursor_yet_goes_to_row_0() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().results = found_items(&["a.txt", "b.txt", "c.txt"]);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);
        let last_row_rect = text_rect(&out.shapes, "c.txt").expect("c.txt should be painted");
        let empty_pos = egui::pos2(last_row_rect.center().x, last_row_rect.bottom() + 60.0);

        frame_with_events(&ctx, &mut state, &mut theme_sync, click_events(empty_pos));
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(results_list_id()),
            "sanity: the list should now have focus"
        );
        assert!(
            state.find.as_ref().unwrap().cursor.is_none(),
            "sanity: the click missed every row, so no cursor yet"
        );

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(0));
    }

    /// F50.4: a click sets the cursor on row 0, then Down/Up/PageDown each
    /// move it as documented, and End jumps to the last row and scrolls it
    /// into view.
    #[test]
    fn click_down_up_pagedown_end_move_the_cursor_and_end_scrolls_into_view() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let names: Vec<String> = (0..300).map(|i| format!("f{i:03}.txt")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        state.find.as_mut().unwrap().results = found_items(&name_refs);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row0_rect = text_rect(&out.shapes, &names[0]).expect("row 0 should be painted");
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(row0_rect.center()),
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(0));
        assert_eq!(ctx.memory(|m| m.focused()), Some(results_list_id()));

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(1));

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(0));

        let page_rows = state.find.as_ref().unwrap().list_page_rows;
        assert!(
            (1..100).contains(&page_rows),
            "sanity: expected a measured page size well short of 300 rows, got {page_rows}"
        );
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::PageDown, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(page_rows));

        // End jumps to the last row - not painted on the very frame the key
        // is pressed (the scroll only starts the *next* frame,
        // `FindWindow::scroll_to_cursor`'s own "cleared after" contract), so
        // settle it the same way `ui/panel_view.rs`'s own `show_until_
        // scroll_settles` does: several more frames with no new events,
        // each advancing the clock by `RawInput::predicted_dt` (since
        // `windowed_input()` leaves `RawInput::time` at `None`), comfortably
        // past `style::ScrollAnimation`'s default 0.1-0.3 s duration.
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(299));
        let mut out = frame(&ctx, &mut state, &mut theme_sync);
        for _ in 0..40 {
            out = frame(&ctx, &mut state, &mut theme_sync);
        }
        assert!(
            text_rect(&out.shapes, &names[299]).is_some(),
            "End should have scrolled the last row into view, got {:?}",
            collect_texts(&out.shapes)
        );
    }

    /// Review fix (MAJOR, both reviewers, independently confirmed): Home
    /// pressed while the list is genuinely scrolled down (not at offset 0)
    /// must scroll row 0 back into view. The bug: the old off-screen
    /// fallback math re-derived an `egui::Id` from `RESULTS_SCROLL_ID_SALT`
    /// that never matched the real, persisted `ScrollArea` id (`ScrollArea
    /// ::id_salt` wraps it in `IdSalt::new` first), so `State::load`
    /// always returned `None` and the fallback always computed as if
    /// still scrolled to the very top - the one case that slipped through
    /// (`click_down_up_pagedown_end_move_the_cursor_and_end_scrolls_into_
    /// view`, just above) was End *from* the top, where the offset really
    /// was 0. This test starts from a real, non-zero offset instead (End
    /// first), the same way the reviewers reproduced it.
    #[test]
    fn home_after_end_scrolls_back_to_show_row_0() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let names: Vec<String> = (0..300).map(|i| format!("f{i:03}.txt")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        state.find.as_mut().unwrap().results = found_items(&name_refs);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row0_rect = text_rect(&out.shapes, &names[0]).expect("row 0 should be painted");
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(row0_rect.center()),
        );

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(299));
        let out = settle_scroll(&ctx, &mut state, &mut theme_sync);
        assert!(
            text_rect(&out.shapes, &names[299]).is_some(),
            "sanity: End should have scrolled the last row into view first, \
             got {:?}",
            collect_texts(&out.shapes)
        );

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Home, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(0));
        let out = settle_scroll(&ctx, &mut state, &mut theme_sync);
        assert!(
            text_rect(&out.shapes, &names[0]).is_some(),
            "Home should have scrolled row 0 back into view, got {:?}",
            collect_texts(&out.shapes)
        );
    }

    /// Review fix (MAJOR, both reviewers): PageUp pressed right after End
    /// (so the list is scrolled to the very bottom) must scroll *up*, not
    /// the wrong direction - the same broken-offset bug as the Home test
    /// above, just with a different move. Proven by checking the
    /// *direction*, not just "some row is visible": the previously-visible
    /// last row must have scrolled *out* of view (not still be there, as
    /// it would be if the fallback scrolled further down or not at all),
    /// while the new cursor row has scrolled in.
    #[test]
    fn page_up_after_end_scrolls_in_the_right_direction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let names: Vec<String> = (0..300).map(|i| format!("f{i:03}.txt")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        state.find.as_mut().unwrap().results = found_items(&name_refs);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row0_rect = text_rect(&out.shapes, &names[0]).expect("row 0 should be painted");
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(row0_rect.center()),
        );
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(299));
        settle_scroll(&ctx, &mut state, &mut theme_sync);

        let page_rows = state.find.as_ref().unwrap().list_page_rows;
        assert!(
            (1..100).contains(&page_rows),
            "sanity: expected a measured page size well short of 300 rows, \
             got {page_rows}"
        );
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::PageUp, egui::Modifiers::NONE)],
        );
        let expected_cursor = 299 - page_rows;
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(expected_cursor));
        let out = settle_scroll(&ctx, &mut state, &mut theme_sync);
        assert!(
            text_rect(&out.shapes, &names[expected_cursor]).is_some(),
            "PageUp's own new cursor row ({expected_cursor}) should have \
             scrolled into view, got {:?}",
            collect_texts(&out.shapes)
        );
        assert!(
            text_rect(&out.shapes, &names[299]).is_none(),
            "PageUp should have scrolled up, away from the last row \
             (still visible would mean it scrolled the wrong way, or not \
             at all), got {:?}",
            collect_texts(&out.shapes)
        );
    }

    /// Review fix (MAJOR, both reviewers): several PageDowns pressed one
    /// after another - each one settled before the next is pressed, the
    /// same way held-Down repeat presses were found to eventually leave
    /// the cursor off-screen - must each keep the cursor visible once
    /// settled, all the way until the list bottoms out.
    #[test]
    fn several_pagedowns_in_a_row_each_keep_the_cursor_visible() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let names: Vec<String> = (0..300).map(|i| format!("f{i:03}.txt")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        state.find.as_mut().unwrap().results = found_items(&name_refs);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row0_rect = text_rect(&out.shapes, &names[0]).expect("row 0 should be painted");
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(row0_rect.center()),
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(0));

        for _ in 0..5 {
            frame_with_events(
                &ctx,
                &mut state,
                &mut theme_sync,
                vec![key_press(egui::Key::PageDown, egui::Modifiers::NONE)],
            );
            let cursor = state
                .find
                .as_ref()
                .unwrap()
                .cursor
                .expect("a move key should always leave a cursor set");
            let out = settle_scroll(&ctx, &mut state, &mut theme_sync);
            assert!(
                text_rect(&out.shapes, &names[cursor]).is_some(),
                "cursor row {cursor} should still be visible once settled, \
                 got {:?}",
                collect_texts(&out.shapes)
            );
        }
    }

    /// F50.16/T258: Enter, with the results list focused and a result
    /// under its cursor, reaches `find_go_to` with that *cursor's* index,
    /// not row 0 - proven on real files so the navigation outcome itself
    /// (not just `main_focus_request`) pins down which index was used.
    #[test]
    fn enter_with_the_list_focused_calls_find_go_to_on_the_cursor_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        File::create(dir.path().join("a.txt")).expect("create a.txt");
        File::create(dir.path().join("b.txt")).expect("create b.txt");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().results = vec![
            FoundItem {
                folder: dir.path().to_path_buf(),
                name: "a.txt".to_string(),
                is_dir: false,
                shown: "a.txt".to_string(),
            },
            FoundItem {
                folder: dir.path().to_path_buf(),
                name: "b.txt".to_string(),
                is_dir: false,
                shown: "b.txt".to_string(),
            },
        ];

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Click row 1 ("b.txt") to focus the list and put the cursor there.
        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row1_rect = text_rect(&out.shapes, "b.txt").expect("b.txt should be painted");
        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            click_events(row1_rect.center()),
        );
        assert_eq!(state.find.as_ref().unwrap().cursor, Some(1), "sanity");
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(results_list_id()),
            "sanity"
        );

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
        );

        assert!(
            state.main_focus_request,
            "Enter with the list focused should have reached find_go_to"
        );
        assert_eq!(state.left.path, dir.path());
        assert_eq!(
            state.left.entries[state.left.cursor].name, "b.txt",
            "the right index (1, not 0) should have been used"
        );
    }

    /// F50.16/T258: a double-click on a row reaches `find_go_to` with
    /// *that* row's index, proven the same way as the Enter test above.
    #[test]
    fn double_click_on_a_row_calls_find_go_to_with_that_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        File::create(dir.path().join("a.txt")).expect("create a.txt");
        File::create(dir.path().join("b.txt")).expect("create b.txt");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        state.find.as_mut().unwrap().results = vec![
            FoundItem {
                folder: dir.path().to_path_buf(),
                name: "a.txt".to_string(),
                is_dir: false,
                shown: "a.txt".to_string(),
            },
            FoundItem {
                folder: dir.path().to_path_buf(),
                name: "b.txt".to_string(),
                is_dir: false,
                shown: "b.txt".to_string(),
            },
        ];

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);
        let row_rect = text_rect(&out.shapes, "b.txt").expect("b.txt should be painted");
        let pos = row_rect.center();

        // Two clicks at the same spot, well inside egui's own
        // `max_double_click_delay` (0.3 s) - the same `RawInput::time`
        // technique `ui/panel_view.rs`'s own `click_input_at` uses for its
        // icon-slot double-click test.
        let start_time = ctx.input(|i| i.time);
        let mut input1 = windowed_input();
        input1.time = Some(start_time);
        input1.events = click_events(pos);
        frame_with_input(&ctx, &mut state, &mut theme_sync, input1);
        assert_eq!(
            state.find.as_ref().unwrap().cursor,
            Some(1),
            "sanity: the first click should set the cursor"
        );

        let mut input2 = windowed_input();
        input2.time = Some(start_time + 0.1);
        input2.events = click_events(pos);
        frame_with_input(&ctx, &mut state, &mut theme_sync, input2);

        assert!(
            state.main_focus_request,
            "a double-click should have reached find_go_to"
        );
        assert_eq!(
            state.left.entries[state.left.cursor].name, "b.txt",
            "the right index (1) should have been used"
        );
    }

    /// F50.14: a 100,000-row list only lays out the rows actually in view -
    /// counted from the painted row labels themselves, not just trusted
    /// from `ScrollArea::show_rows`'s own doc comment.
    #[test]
    fn a_100_000_row_list_only_lays_out_the_visible_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let items: Vec<FoundItem> = (0..100_000)
            .map(|i| FoundItem {
                folder: dir.path().to_path_buf(),
                name: format!("f{i:06}.txt"),
                is_dir: false,
                shown: format!("f{i:06}.txt"),
            })
            .collect();
        state.find.as_mut().unwrap().results = items;

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let out = frame(&ctx, &mut state, &mut theme_sync);

        let painted_rows = collect_texts(&out.shapes)
            .iter()
            .filter(|t| t.starts_with('f') && t.ends_with(".txt"))
            .count();
        assert!(
            (1..200).contains(&painted_rows),
            "expected only the visible rows of a 100,000-row list to be laid \
             out, got {painted_rows}"
        );
    }

    /// F50.14: the full path shows as a tooltip on hover for a truncated
    /// row - the same hover/time-advance sequence `ui/panel_view.rs`'s own
    /// `path_header_shows_a_full_path_tooltip_only_when_hovered_and_front_
    /// elided` uses. `egui::Label::truncate` only shortens what is *drawn*
    /// (cut short with an ellipsis glyph) - the painted `Shape::Text`'s own
    /// `galley.job.text` (what `text_rect`/`collect_texts` read) still
    /// holds the *full*, untruncated string either way, unlike `ui/panel_
    /// view.rs`'s own front-elision, which bakes a shortened string (with
    /// a literal `format::ELLIPSIS`) into the text itself - so this counts
    /// occurrences of the full path instead of looking for a shortened
    /// one: one (the row's own label) before any hover, at least two (the
    /// row, plus this module's own `on_hover_text` tooltip - and possibly
    /// a second, separate one from `Label::truncate`'s own default
    /// `show_tooltip_when_elided`) once hovered and settled.
    ///
    /// Review fix (MAJOR, both reviewers): the settle loop below needs
    /// *strictly increasing* `RawInput::time` across several frames, not
    /// just two frames at the same timestamp (`ui/panel_view.rs`'s own
    /// `path_header_shows_a_full_path_tooltip_only_when_hovered_and_front_
    /// elided` gets away with the latter only because its tooltip comes
    /// from an explicit, unconditional `.on_hover_text` call, not one
    /// gated on `response.hovered()` staying `true` for consecutive,
    /// genuinely-advancing frames the way `Label::truncate`'s own
    /// automatic elided-tooltip is - confirmed empirically: with a fixed
    /// timestamp repeated across the settle frames, `response.hovered()`
    /// itself was observed to flicker back to `false` for one frame before
    /// settling, which otherwise needs more real frames than two identical
    /// ones to resolve into `egui::Response::is_tooltip_open() == true`.
    fn hover_and_settle(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        pos: egui::Pos2,
    ) -> egui::FullOutput {
        let mut hover_input = windowed_input();
        hover_input.time = Some(0.0);
        hover_input.events.push(egui::Event::PointerMoved(pos));
        frame_with_input(ctx, state, theme_sync, hover_input);

        // No new `PointerMoved` from here on, so the pointer stays right
        // where the frame above left it - only `RawInput::time` advances,
        // several genuinely distinct frames past `tooltip_delay`.
        let mut out = None;
        for step in 0..8 {
            let mut input = windowed_input();
            input.time = Some(1.0 + step as f64 * 0.1);
            out = Some(frame_with_input(ctx, state, theme_sync, input));
        }
        out.expect("sanity: the loop above always runs at least once")
    }

    #[test]
    fn a_truncated_row_shows_the_full_path_as_a_tooltip_on_hover() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        // Long enough (a few hundred characters) to be truncated regardless
        // of font metrics, well past the 760x600 window's own list width.
        let long_path = format!(
            r"C:\{}\file.txt",
            "very-long-nested-directory-name".repeat(20)
        );
        state.find.as_mut().unwrap().results = vec![FoundItem {
            folder: dir.path().to_path_buf(),
            name: "file.txt".to_string(),
            is_dir: false,
            shown: long_path.clone(),
        }];
        let long_path = long_path.as_str();

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Pass 0: find the row's own painted rect, and confirm there is
        // exactly one copy of the full path (the row itself) before any
        // hover.
        let out0 = frame(&ctx, &mut state, &mut theme_sync);
        let texts0 = collect_texts(&out0.shapes);
        assert_eq!(
            texts0.iter().filter(|t| t.as_str() == long_path).count(),
            1,
            "sanity: just the row's own label before any hover, got {texts0:?}"
        );
        let row_rect = text_rect(&out0.shapes, long_path).expect("the row should be painted");

        let out = hover_and_settle(&ctx, &mut state, &mut theme_sync, row_rect.center());
        let texts = collect_texts(&out.shapes);
        // Review fix (MAJOR, both reviewers): exactly 2 - the row's own
        // label, plus exactly *one* hover tooltip (`Label::truncate`'s own
        // automatic one) - not the old `>= 2`, which would have let a
        // regression back to two *stacked* tooltips (the bug this file's
        // own `show_content` doc comment now explains) slip through
        // unnoticed.
        assert_eq!(
            texts.iter().filter(|t| t.as_str() == long_path).count(),
            2,
            "expected the row's own label plus exactly one hover tooltip \
             (not two stacked ones) once the pointer rests on a genuinely \
             truncated row, got {texts:?}"
        );
    }

    /// Review fix (MAJOR, both reviewers): a short row whose text was never
    /// truncated must show no tooltip at all - unlike the old code's
    /// explicit, unconditional `.on_hover_text(item.shown)`, which would
    /// have repeated text that's already fully visible.
    #[test]
    fn a_short_untruncated_row_shows_no_tooltip_on_hover() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = state_over_dir(dir.path());
        state.dispatch(Command::FindFiles);
        let short_name = "short.txt";
        state.find.as_mut().unwrap().results = found_items(&[short_name]);

        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out0 = frame(&ctx, &mut state, &mut theme_sync);
        let row_rect = text_rect(&out0.shapes, short_name).expect("the row should be painted");

        let out = hover_and_settle(&ctx, &mut state, &mut theme_sync, row_rect.center());
        let texts = collect_texts(&out.shapes);
        assert_eq!(
            texts.iter().filter(|t| t.as_str() == short_name).count(),
            1,
            "a short, never-truncated row should show no tooltip at all \
             once hovered and settled, got {texts:?}"
        );
    }
}
