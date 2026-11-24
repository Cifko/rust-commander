//! Renders the Find Files window (F50, Alt+F7): the form (F50.3), its
//! inline validation error (F50.5), the Start/Stop/Close buttons and the
//! status line(s) (F50.15). The results area is a read-only placeholder in
//! this module - T258 gives it its own focusable widget, keyboard/mouse
//! interaction, scroll-to-cursor and Go to (F50.4/F50.14/F50.16).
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
//! already running - `AppState::find_start` itself guards that). With
//! anything else focused (a checkbox, a radio, or the Start/Stop/Close
//! button itself), the Enter key event is left untouched in this viewport's
//! own input: egui's own `ui.interact` already turns a focused, click-
//! sensing widget's Enter/Space press into a "fake primary click" (see
//! `egui::Context::interact`), so a focused button "presses" on Enter with
//! no code of this module's own needed to reproduce it (F50.4: "on a
//! focused button: presses that button (F32)").
//!
//! `ui/keys.rs::map_find_key`/`FindAction` - the results list's own
//! Up/Down/PageUp/PageDown/Home/End/Enter/Close keys - are T258's job per
//! DESIGN.md's own task split (T257 is "without the results list's own
//! interaction yet"); this module's Esc/Enter handling is therefore local
//! and ad hoc for now, the same way `settings_view`'s `SettingsKeyAction`/
//! `queue_view`'s `QueueKeyAction` are each scoped to their own window -
//! T258 is expected to fold Esc here into `FindAction::Close` once
//! `map_find_key` exists.

use eframe::egui;

use crate::app::AppState;
use crate::findfiles::{self, FindWindow};
use crate::format::elide_path_front;
use crate::ui::dialogs::store_select_all;
use crate::ui::keys::consume_key_help_key;
use crate::ui::palette::{set_text_field_selection, Palette, ThemeSync};
use crate::ui::panel_view::measure_text;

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

        let (esc, enter) = child_ctx.input_mut(|input| {
            let mut esc = false;
            let mut enter = false;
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
                if *key == egui::Key::Escape && !modifiers.any() {
                    esc = true;
                    return false;
                }
                if *key == egui::Key::Enter && !modifiers.any() && enter_targets_a_field_or_nothing
                {
                    enter = true;
                    return false;
                }
                true
            });
            (esc, enter)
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
            FindViewAction::CloseClicked | FindViewAction::None => {}
        }
        // F50.4: "Ignored while a search runs" - `find_start` itself is
        // already a no-op then (`AppState::find_start`'s own guard), so this
        // reads as belt-and-suspenders rather than a second, independent
        // check of `running`.
        if enter && !running {
            state.find_start();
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

/// The Find Files window's whole content (F50.3-F50.5, F50.15): the form
/// grid, the subfolders/archives checkboxes, the `Containing:` group, the
/// inline error line, the Start/Stop + Close buttons, the status line(s)
/// and the (read-only, for now - T258) results area. Mutates `find`
/// in place (the form fields, and `focus_mask` once consumed) and reports
/// a button click back to [`show_window`], which applies it after this
/// function (and its borrow of `find`) returns.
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

    // F50.3 criterion 8: the results list, filling the rest of the window.
    // Read-only for now (T258 gives it its own focusable widget, cursor,
    // scroll-to-cursor and Go to) - a plain, non-interactive scroll area is
    // enough to show something sensible without crashing once results
    // exist.
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt("find_results_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for item in &find.results {
                ui.add(egui::Label::new(&item.shown).truncate());
            }
        });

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
}
