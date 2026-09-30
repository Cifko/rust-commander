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

/// The command line's `TextEdit`'s stable id (F12.1-F12.4). Shared between
/// [`show`] (which builds the field under this id) and
/// `ui/mod.rs::handle_keyboard` (which checks/sets its focus and, on F12.2's
/// "starts typing" case, its cursor position, via [`focus_and_move_cursor_to_end`]).
pub fn command_line_id() -> egui::Id {
    egui::Id::new("command_line_field")
}

/// Draws the command line bar (F12.1): the prompt `<active panel path>>`
/// (e.g. `D:\Code\proj>`) followed by a `TextEdit` that fills the rest of
/// the row's width. `active_path` is the active panel's current path -
/// `ui/mod.rs` passes `state.active_panel().path`, so the prompt follows
/// the active panel (F12.1's "The prompt follows the active panel, so after
/// Tab it shows the other panel's path"). `text` is `AppState::command_line`,
/// edited in place. Colours are left entirely to `egui`'s current style
/// (set every pass by `ui/palette.rs::apply_theme`), so the bar always shows
/// the theme currently applied (F12.10, F9.1) with no extra plumbing here.
pub fn show(ui: &mut egui::Ui, active_path: &std::path::Path, text: &mut String) {
    ui.horizontal(|ui| {
        // `.truncate()` alone keeps a very long active path from blowing out
        // this `Ui`'s width the way an un-truncated `Label` would (see
        // `ui/panel_view.rs::path_header`'s own doc comment for the exact
        // mechanism), but a `truncate()`d `Label` still *wants* its full
        // untruncated width during layout and only actually shrinks to fit
        // whatever width is left over after every other widget in the
        // `horizontal` has claimed its own - and the `TextEdit` added below
        // asks for `ui.available_width()` at the point it's added, which by
        // then is whatever the label left behind. With nothing capping the
        // label first, a very long path can still claim nearly the whole
        // row, starving the `TextEdit` of the "rest of the width" F12.1
        // calls for. Capping the label's own max width to a fixed
        // proportion of the row first guarantees the field always keeps a
        // real share of it.
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width() * 0.6);
            ui.add(egui::Label::new(format!("{}>", active_path.display())).truncate());
        });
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
/// post-build request), the command line bar is built every single frame
/// from app startup onward - there is no "first-ever open" here - so a
/// single `request_focus` is enough for it to land on the very next frame,
/// the first one that builds the field while it is focused.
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

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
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

    /// F12.1: the prompt is painted as `<active panel path>>`, and the typed
    /// text is painted too (proving the field itself actually shows what's
    /// in `text`, not just that `show` runs without panicking).
    #[test]
    fn show_paints_the_prompt_and_the_field_text() {
        let ctx = egui::Context::default();
        let mut text = "cd src".to_string();
        let path = std::path::Path::new(r"D:\Code\proj");

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            show(ui, path, &mut text);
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

        focus_and_move_cursor_to_end(&ctx, &text);

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            show(ui, std::path::Path::new(r"D:\x"), &mut text);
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
        let long_path = std::path::PathBuf::from(
            r"D:\Code\a-very-long-directory-name-that-keeps-on-going\another-long-segment\yet-another-one",
        );
        let row_width: f32 = 500.0;

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.allocate_ui(egui::vec2(row_width, 24.0), |ui| {
                show(ui, &long_path, &mut text);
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
}
