//! Renders the F12 command line: the one-line bar between the panels and
//! the operations strip that understands `cd` (F12.1). Like `ops_strip.rs`,
//! this module never mutates [`crate::app::AppState`] itself beyond the one
//! field [`show`] is handed a live `&mut String` for (`AppState::command_line`),
//! the same "just enough access to edit a text field in place" approach
//! `ui/dialogs.rs`'s module doc comment explains for a `Dialog`'s own text.
//!
//! [`command_line_id`] is the field's stable `egui::Id`: `ui/mod.rs::
//! handle_keyboard` reads/writes its focus directly (via `ctx.memory`/
//! `ctx.memory_mut`) from event handling that runs *before* [`show`] ever
//! builds the field this frame (DESIGN.md 5.4 "Keyboard (F10-F12)"), so both
//! sides need the exact same `Id` without either owning the other.

use eframe::egui;

use crate::format::cd_prompt;
use crate::ui::palette::{set_text_field_selection, Palette};
use crate::ui::panel_view::measure_text;

/// The command line's `TextEdit`'s stable id (F12.1-F12.4). Shared between
/// [`show`] (which builds the field under this id) and
/// `ui/mod.rs::handle_keyboard` (which checks/sets its focus and, on F12.2's
/// "starts typing" case, its cursor position, via [`focus_and_move_cursor_to_end`]).
pub fn command_line_id() -> egui::Id {
    egui::Id::new("command_line_field")
}

/// Draws the command line bar (F12.1): the prompt `<active panel path>>`
/// (e.g. `D:\Code\proj>`) followed by a `TextEdit` that fills the rest of
/// the row's width. `active_path` is the active panel's current path *as
/// shown* (F23.6) - `ui/mod.rs` passes `state.display_path(&state.
/// active_panel().path)`, not the panel's raw path directly, so a panel
/// inside an open share gets its UNC form here too (F23.6: "the command-line
/// prompt" is one of the surfaces that shows it) - so the prompt follows
/// the active panel (F12.1's "The prompt follows the active panel, so after
/// Tab it shows the other panel's path"). `text` is `AppState::command_line`,
/// edited in place. Colours are left to `egui`'s current style (set every
/// pass by `ui/palette.rs::apply_theme`), so the bar always shows the theme
/// currently applied (F12.10, F9.1) with no extra plumbing here - except the
/// field's own selection/focus-border/caret colours, which `palette` (T54,
/// 5.7, Q59 revised) overrides on a scope around just that field.
pub fn show(ui: &mut egui::Ui, active_path: &str, text: &mut String, palette: &Palette) {
    ui.horizontal(|ui| {
        // T44/F12.1 (UX review finding 1): the prompt elides from the
        // *front* (keeping the closing `>` visible) instead of cutting the
        // string's tail, via the shared, egui-free `cd_prompt` (5.5 "Front
        // elision of paths"). It is given at most half of the bar's width
        // (Q57), with the field below always getting at least the other
        // half - `ui.set_max_width` still caps the `Ui` `cd_prompt`'s own
        // `Label` is built in to that half, the same "cap the label's own
        // max width first" approach the pre-T44 `.truncate()`-based version
        // used (a `truncate()`d/un-capped `Label` still *wants* its full
        // untruncated width during layout, only shrinking to whatever is
        // left over after every later widget in this `horizontal` has
        // claimed its own - see `ui/panel_view.rs::path_header`'s own doc
        // comment for the exact mechanism) - except the label here uses
        // `.extend()`, not `.truncate()`, since `cd_prompt`'s own result
        // already fits by construction and a `…` added by egui on top of it
        // would undo the elision (5.5).
        let half_width = ui.available_width() * 0.5;
        let font_id = egui::TextStyle::Body.resolve(ui.style());
        let full_prompt = format!("{active_path}>");
        let prompt = cd_prompt(active_path, |candidate| {
            measure_text(ui, candidate, font_id.clone()) <= half_width
        });
        let was_elided = prompt != full_prompt;
        ui.scope(|ui| {
            ui.set_max_width(half_width);
            let response = ui.add(egui::Label::new(prompt).extend());
            // Same fix as `ui/panel_view.rs::path_header`: `.extend()`
            // doesn't get egui's own hover tooltip for elided text (it was
            // never truncated by egui), so when `cd_prompt` actually
            // shortened the path, show it ourselves - otherwise hovering a
            // front-elided prompt shows nothing (UX review finding 1).
            if was_elided {
                response.on_hover_text(full_prompt);
            }
        });
        // T54 (5.7, Q59 revised): scoped to this field alone, so its
        // selection highlight, focus border and caret read like the panel's
        // own cursor row instead of egui's low-contrast base pair - not
        // app-wide (`set_text_field_selection`'s own doc comment).
        ui.scope(|ui| {
            set_text_field_selection(ui.visuals_mut(), palette);
            ui.add(
                egui::TextEdit::singleline(text)
                    .id(command_line_id())
                    .desired_width(ui.available_width())
                    // `TextEdit`'s own default event filter doesn't capture
                    // Escape (`escape: false` - see its own doc comment: "tab
                    // and escape [move focus away] by default"), so `egui`
                    // itself would otherwise surrender this field's focus the
                    // instant it sees an `Event::Key(Escape)`, in
                    // `Context::begin_pass` - *before* `handle_keyboard` (which
                    // runs inside the very same pass, but afterwards) ever gets
                    // to look at `ctx.memory(|m| m.has_focus(..))` to decide
                    // whether F12.4's own Esc handling (which must also clear
                    // the field's *text*, not just its focus) applies this
                    // frame. Capturing Escape here leaves that decision to
                    // `handle_keyboard` alone, which already calls
                    // `Memory::surrender_focus` itself once it has cleared the
                    // text (F12.4) - `TextEdit` has no Escape behaviour of its
                    // own to lose by capturing it.
                    .event_filter(egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        tab: false,
                        escape: true,
                    }),
            );
        });
    });
}

/// Gives the command line's field keyboard focus and moves its text cursor
/// to the end of `text` (F12.2: "The text cursor goes to the end"). Called
/// by `ui/mod.rs::handle_keyboard` right after a frame's first qualifying
/// `Event::Text` has already been appended to `state.command_line`, outside
/// the `ctx.input_mut` closure that consumed the event (mutating `ctx`'s
/// memory from inside `input_mut` would double-borrow it).
///
/// Unlike `ui/dialogs.rs`'s `store_select_all` (used for a dialog field that
/// can appear for the very first time mid-session, and so has to cover
/// `egui`'s first-ever-open "sizing pass" wrinkle with both a pre- and a
/// post-build request), a single `request_focus` is enough here, landing on
/// the very next frame the field is built while focused. *Changed by F29
/// (T99):* the bar is no longer built every single frame from app startup
/// onward - `ui/mod.rs::frame` now only shows it while `bar_visible` holds
/// (F29.1) - but this still works with no pre-build request of its own,
/// because the one call site that reaches this function (`handle_keyboard`'s
/// `command_line_started` case, F12.2) always does so on the very same frame
/// that typed character makes `bar_visible` true (the field's own text, just
/// appended to, is no longer empty), so the field is always built - for the
/// very first time if it wasn't already shown - on this same frame, same as
/// before (5.17 "Found in the code").
pub fn focus_and_move_cursor_to_end(ctx: &egui::Context, text: &str) {
    let field_id = command_line_id();
    ctx.memory_mut(|m| m.request_focus(field_id));
    let mut state = egui::text_edit::TextEditState::load(ctx, field_id).unwrap_or_default();
    let end = egui::text::CCursor::new(text.chars().count());
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(end)));
    state.store(ctx, field_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT, WARM_PAPER};
    use crate::ui::palette::{apply_theme, visuals_for};

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting), mirroring
    /// `panel_view.rs`'s own `text_rect` test helper.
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

    /// Every `Shape::Rect`'s rect and stroke, walking into `Shape::Vec`
    /// nesting - mirrors `text_rect`/`collect_texts` above, for the
    /// `TextEdit` frame's border (an `epaint::RectShape`, see
    /// `egui::containers::frame::Frame::paint`), which has no text of its
    /// own to key off.
    fn rect_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, egui::Stroke)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Stroke)>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push((rect_shape.rect, rect_shape.stroke)),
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

    /// Every `Shape::LineSegment`'s two points and stroke, walking into
    /// `Shape::Vec` nesting - mirrors `rect_shapes` above, for the caret
    /// (`text_selection::visuals::paint_cursor_end`'s `painter.
    /// line_segment`), which (like the border) has no text shape of its own
    /// to key off.
    fn line_segments(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<([egui::Pos2; 2], egui::Stroke)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<([egui::Pos2; 2], egui::Stroke)>) {
            match shape {
                egui::Shape::LineSegment { points, stroke } => out.push((*points, *stroke)),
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

    /// T54 (5.7, Q59 revised): replaces T47's
    /// `focused_field_border_uses_the_base_selection_stroke_not_on_accent`.
    /// That test checked the focused field's border stayed at the
    /// unmodified base `selection.stroke` value; this task deliberately
    /// moves it, scoped to this field only via `set_text_field_selection`,
    /// to `cursor_text` instead (5.7 "Text fields: where"), so the
    /// positive assertion changes to match, while T47's original "not
    /// on_accent" half is kept. Also checks the caret, painted as a
    /// `Shape::LineSegment` inside the field's rect (see `line_segments`
    /// above) - a headless, newly-focused pass with `RawInput::focused`
    /// defaulting to `true` and a fresh `TextEditState`'s
    /// `last_interaction_time` both at their zero defaults does actually
    /// paint it (`text_cursor.blink`'s `on_duration` window covers `0.0`).
    #[test]
    fn focused_field_border_and_caret_use_cursor_text_not_on_accent_or_the_base_selection_stroke() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);
            ctx.memory_mut(|m| m.request_focus(command_line_id()));

            let palette = Palette::from(theme);
            let mut text = String::new();
            let path = r"D:\Code\proj";
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                show(ui, path, &mut text, &palette);
            });
            output.textures_delta.clear();

            let field_rect = ctx
                .read_response(command_line_id())
                .expect("the TextEdit's response should have been recorded this pass")
                .rect;

            let base_selection_stroke = visuals_for(theme).selection.stroke.color;
            let on_accent = palette.on_accent;

            let border = rect_shapes(&output.shapes)
                .into_iter()
                .find(|(rect, stroke)| {
                    stroke.width > 0.0 && rect.expand(1.0).contains_rect(field_rect)
                })
                .unwrap_or_else(|| {
                    panic!("expected a stroked rect around the focused field's rect {field_rect:?}")
                });

            assert_eq!(
                border.1.color, palette.cursor_text,
                "the focused field's border should be cursor_text for \
                 {theme:?}, got {:?}",
                border.1
            );
            assert_ne!(
                border.1.color, on_accent,
                "the focused field's border must not be on_accent for \
                 {theme:?} (the T47 regression this guards against)"
            );
            assert_ne!(
                border.1.color, base_selection_stroke,
                "the focused field's border must no longer be the \
                 unmodified base selection.stroke colour for {theme:?} \
                 either - T54 moves it to cursor_text instead"
            );

            let caret = line_segments(&output.shapes)
                .into_iter()
                .find(|(points, stroke)| {
                    stroke.width > 0.0 && points.iter().all(|p| field_rect.expand(1.0).contains(*p))
                })
                .unwrap_or_else(|| {
                    panic!(
                        "expected a stroked line segment (the caret) inside the \
                         focused field's rect {field_rect:?} for {theme:?} - if \
                         this is egui not painting one in a headless frame at \
                         all, that should be noted and checked manually instead"
                    )
                });
            assert_eq!(
                caret.1.color, palette.cursor_text,
                "the caret should be cursor_text for {theme:?}, got {:?}",
                caret.1
            );
        }
    }

    /// T54 (5.7)'s "Blast radius" rule (the T47/T48 lesson): `show`'s
    /// `set_text_field_selection` override is scoped to the `ui.scope`
    /// wrapping just the `TextEdit`, so it must not leak out - after `show`
    /// returns, both the calling `Ui`'s own `visuals().selection`/
    /// `text_cursor` and `ctx.style_of(..)`'s (both slots, since
    /// `apply_theme` sets both) must still be the base, unmodified
    /// `visuals_for(theme)` values, not `palette.cursor_background`/
    /// `cursor_text`.
    #[test]
    fn show_does_not_leak_the_text_field_selection_override_out_of_its_scope() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);
            let palette = Palette::from(theme);
            let expected = visuals_for(theme);

            let mut text = String::new();
            let path = r"D:\Code\proj";
            let mut calling_ui_selection = None;
            let mut calling_ui_text_cursor = None;
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                show(ui, path, &mut text, &palette);
                calling_ui_selection = Some(ui.visuals().selection);
                calling_ui_text_cursor = Some(ui.visuals().text_cursor.clone());
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_selection,
                Some(expected.selection),
                "the calling Ui's selection should not be changed by show's \
                 scoped override, for {theme:?}"
            );
            assert_eq!(
                calling_ui_text_cursor,
                Some(expected.text_cursor.clone()),
                "the calling Ui's text_cursor should not be changed by \
                 show's scoped override, for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.selection,
                    expected.selection,
                    "ctx.style_of({ui_theme:?})'s selection should not be \
                     changed by show's scoped override, for {theme:?}"
                );
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.text_cursor,
                    expected.text_cursor,
                    "ctx.style_of({ui_theme:?})'s text_cursor should not be \
                     changed by show's scoped override, for {theme:?}"
                );
            }
        }
    }

    /// F12.1: the prompt is painted as `<active panel path>>`, and the typed
    /// text is painted too (proving the field itself actually shows what's
    /// in `text`, not just that `show` runs without panicking).
    #[test]
    fn show_paints_the_prompt_and_the_field_text() {
        let ctx = egui::Context::default();
        let mut text = "cd src".to_string();
        let path = r"D:\Code\proj";
        let palette = Palette::from(&LIGHT);

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            show(ui, path, &mut text, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == r"D:\Code\proj>"),
            "expected the prompt among the painted texts, got {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "cd src"),
            "expected the field's text among the painted texts, got {texts:?}"
        );
    }

    /// `command_line_id` is stable across calls (same `egui::Id` every time),
    /// the property `ui/mod.rs::handle_keyboard` and `show` both rely on to
    /// agree on which widget they mean.
    #[test]
    fn command_line_id_is_stable() {
        assert_eq!(command_line_id(), command_line_id());
    }

    /// `focus_and_move_cursor_to_end` both focuses the field and puts its
    /// cursor at the end of `text`, readable back from a following frame that
    /// builds the field.
    #[test]
    fn focus_and_move_cursor_to_end_focuses_and_positions_the_cursor() {
        let ctx = egui::Context::default();
        let mut text = "cd sr".to_string();
        let palette = Palette::from(&LIGHT);

        focus_and_move_cursor_to_end(&ctx, &text);

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            show(ui, r"D:\x", &mut text, &palette);
        });
        output.textures_delta.clear();

        assert!(ctx.memory(|m| m.has_focus(command_line_id())));
        let state = egui::text_edit::TextEditState::load(&ctx, command_line_id())
            .expect("the field's TextEditState should have been stored");
        let range = state
            .cursor
            .char_range()
            .expect("a cursor range should be set");
        let expected_end = egui::text::CCursor::new(text.chars().count());
        assert_eq!(range.primary, expected_end);
        assert_eq!(range.secondary, expected_end);
    }

    /// F12.1: "the text field that fills the rest of the bar's width" must
    /// hold even behind a very long active path - a `.truncate()`d prompt
    /// `Label` still *wants* its full untruncated width during layout (only
    /// shrinking to whatever's left over once every later widget in the
    /// `horizontal` has claimed its own), so with nothing capping it first a
    /// long enough path could leave the `TextEdit` added right after it with
    /// ~0 width. Drives the real `show` (not a stand-in) with a row much
    /// narrower than the path's natural text width and checks the field's
    /// own response rect - not just the row's total width, which the label
    /// alone could already fill - still keeps a real share of it.
    #[test]
    fn show_leaves_the_field_a_real_share_of_the_row_behind_a_long_path() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let long_path = r"D:\Code\a-very-long-directory-name-that-keeps-on-going\another-long-segment\yet-another-one";
        let row_width: f32 = 500.0;
        let palette = Palette::from(&LIGHT);

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.allocate_ui(egui::vec2(row_width, 24.0), |ui| {
                show(ui, long_path, &mut text, &palette);
            });
        });
        output.textures_delta.clear();

        let response = ctx
            .read_response(command_line_id())
            .expect("the TextEdit's response should have been recorded this pass");
        assert!(
            response.rect.width() >= row_width * 0.3,
            "the field should keep a meaningful share of the row's width \
             even behind a very long prompt, got {} of {row_width}",
            response.rect.width()
        );
    }

    /// Q57 ("How wide the command-line prompt may be"): the prompt is given
    /// *at most* half of the bar's width, with the field always getting at
    /// least the other half - not just "a meaningful share" as the test
    /// above (30%) checks. Drives the real `show` with a path so long that
    /// `cd_prompt`'s own natural, un-elided width is many times the row's
    /// full width, so if `half_width` were not actually enforced as a cap
    /// the prompt would claim much more than half and this would fail.
    /// Checks both sides of the rule from real painted/response geometry:
    /// the elided prompt's own painted text rect (not just the `Ui` it was
    /// scoped into, which `set_max_width` caps regardless of whether the
    /// label's `.extend()` text actually honours it) stays within half the
    /// row, and the field's response rect gets at least that same half.
    #[test]
    fn show_caps_the_prompt_at_half_the_bar_width() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let long_path = r"D:\Code\a-very-long-directory-name-that-keeps-on-going\another-long-segment\yet-another-one-for-good-measure\and-still-more-padding-to-be-sure";
        let row_width: f32 = 400.0;
        let half_width = row_width * 0.5;
        let palette = Palette::from(&LIGHT);

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.allocate_ui(egui::vec2(row_width, 24.0), |ui| {
                show(ui, long_path, &mut text, &palette);
            });
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        let elided_prompt = texts
            .iter()
            .find(|t| t.starts_with(crate::format::ELLIPSIS) && t.ends_with('>'))
            .unwrap_or_else(|| panic!("no elided prompt among {texts:?} (sanity: the chosen path must be too long to fit even half the row)"));
        let prompt_rect =
            text_rect(&output.shapes, elided_prompt).expect("the elided prompt should be painted");
        assert!(
            prompt_rect.width() <= half_width + 1.0,
            "the prompt {prompt_rect:?} must be capped to at most half the \
             bar's width ({half_width} of {row_width}), got width {}",
            prompt_rect.width()
        );

        let field_response = ctx
            .read_response(command_line_id())
            .expect("the TextEdit's response should have been recorded this pass");
        assert!(
            field_response.rect.width() >= half_width - 1.0,
            "the field must get at least the other half of the bar's width \
             ({half_width} of {row_width}), got {}",
            field_response.rect.width()
        );
    }

    /// Renders `show` for `active_path` in a fixed-size row, with `input`
    /// on top of `windowed_input`'s 1200x800 `screen_rect`.
    fn render_show(
        ctx: &egui::Context,
        active_path: &str,
        text: &mut String,
        mut input: egui::RawInput,
    ) -> egui::FullOutput {
        input.screen_rect = windowed_input().screen_rect;
        let palette = Palette::from(&LIGHT);
        let mut output = ctx.run_ui(input, |ui| {
            ui.allocate_ui(egui::vec2(300.0, 24.0), |ui| {
                show(ui, active_path, text, &palette);
            });
        });
        output.textures_delta.clear();
        output
    }

    /// T44/F12.1 (UX review finding 1, both the code reviewer's and the
    /// ux-reviewer's MAJOR/blocking finding): before T44, the prompt's
    /// `.truncate()`d label got egui's own `show_tooltip_when_elided` hover
    /// tooltip for free whenever it was actually cut off. T44 switched to
    /// pre-eliding the text via `cd_prompt` and painting it with
    /// `.extend()` (so egui's own truncation never fires, and so never
    /// thinks anything was elided), silently losing that tooltip. `show`
    /// now calls `.on_hover_text(full_prompt)` itself whenever `cd_prompt`
    /// actually shortened the path.
    ///
    /// This drives a *real* hover (`Memory::set_everything_is_visible`,
    /// tried first, never actually painted the tooltip here either - egui's
    /// tooltip machinery wants a genuinely hovered, enabled widget, not
    /// just "some tooltip, somewhere, is force-open"): pass 1 moves the
    /// pointer onto the prompt (establishing both the hover and egui's own
    /// "last pointer movement" timestamp), and the next passes advance
    /// `RawInput::time` well past `Style::interaction.tooltip_delay`
    /// (default 0.5s) with no new pointer event, which carries the
    /// previous pass's pointer position forward
    /// (`PointerState::begin_pass` only overwrites `latest_pos` on an
    /// actual `Event::PointerMoved`), satisfying `should_show_tooltip`'s
    /// delay and stillness checks for real. Two such passes are needed, not
    /// one: on the first pass where `should_show_tooltip` turns true, egui
    /// opens the tooltip's `Area` for the very first time this session and
    /// reserves it a position/size without yet painting its content (the
    /// same "one pass to settle" egui gives any newly-opened popup/area);
    /// only the following pass, with the `Area` now known, actually paints
    /// the tooltip's text - see `ui/panel_view.rs`'s equivalent header test
    /// for a fuller explanation.
    #[test]
    fn show_paints_a_full_prompt_tooltip_only_when_hovered_and_front_elided() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let long_path = r"D:\Code\a-very-long-directory-name-that-keeps-on-going\another-long-segment\yet-another-one";
        let full_prompt = format!("{long_path}>");

        // Pass 0 (no pointer): find the elided prompt's own painted rect.
        let output0 = render_show(&ctx, long_path, &mut text, Default::default());
        let texts0 = collect_texts(&output0.shapes);
        let elided = texts0
            .iter()
            .find(|t| t.starts_with(crate::format::ELLIPSIS) && t.ends_with('>'))
            .unwrap_or_else(|| panic!("no elided prompt among {texts0:?}"));
        let rect = text_rect(&output0.shapes, elided).expect("elided prompt painted");
        assert!(
            !texts0.contains(&full_prompt),
            "the full prompt must not be painted before any hover, got {texts0:?}"
        );

        // Pass 1: move the pointer onto the prompt.
        let mut hover_input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        hover_input
            .events
            .push(egui::Event::PointerMoved(rect.center()));
        let _ = render_show(&ctx, long_path, &mut text, hover_input);

        // Passes 2 and 3: let enough time pass (no new `PointerMoved`, so
        // the pointer stays right where pass 1 left it) - pass 2 opens the
        // tooltip's `Area`, pass 3 is the one whose output actually paints
        // its text (see the doc comment above).
        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render_show(&ctx, long_path, &mut text, later_input());
        let output3 = render_show(&ctx, long_path, &mut text, later_input());
        let texts3 = collect_texts(&output3.shapes);
        assert!(
            texts3.contains(&full_prompt),
            "expected a hover tooltip showing the full, un-elided prompt \
             among the painted texts once the pointer rests on the elided \
             prompt, got {texts3:?}"
        );
    }

    /// Same hover/time sequence as above, but with a path that already
    /// fits: `show` never calls `.on_hover_text` at all when nothing was
    /// elided, so hovering it must not add a redundant tooltip - the full
    /// prompt should be painted exactly once (the label itself).
    #[test]
    fn show_has_no_tooltip_when_hovered_and_the_prompt_already_fits() {
        let ctx = egui::Context::default();
        let short_path = r"D:\x";
        let short_prompt = format!("{short_path}>");
        let mut text = String::new();

        let output0 = render_show(&ctx, short_path, &mut text, Default::default());
        let rect = text_rect(&output0.shapes, &short_prompt).expect("prompt painted in full");

        let mut hover_input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        hover_input
            .events
            .push(egui::Event::PointerMoved(rect.center()));
        let _ = render_show(&ctx, short_path, &mut text, hover_input);

        // Passes 2 and 3: same "let the tooltip delay elapse, then settle"
        // sequence as the positive test above, so a redundant tooltip would
        // have had every chance to paint its text by the time we assert.
        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render_show(&ctx, short_path, &mut text, later_input());
        let output3 = render_show(&ctx, short_path, &mut text, later_input());
        let texts3 = collect_texts(&output3.shapes);
        let occurrences = texts3.iter().filter(|t| **t == short_prompt).count();
        assert_eq!(
            occurrences, 1,
            "a short, unelided prompt must be painted exactly once with no \
             redundant tooltip even once hovered, got {texts3:?}"
        );
    }
}
