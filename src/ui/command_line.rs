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
use crate::ui::palette::{set_list_selection, set_text_field_selection, Palette};
use crate::ui::panel_view::{highlight_changed, measure_text};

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
///
/// Returns the `TextEdit`'s own response rect (5.17's interface comment:
/// "now returns the field's rect"). *Changed by F30 (T102):* `ui/mod.rs`
/// needs this as [`history_popup`]'s `field_rect` - the popup is anchored to
/// it, not to the bar's own panel rect (which also contains the prompt).
pub fn show(
    ui: &mut egui::Ui,
    active_path: &str,
    text: &mut String,
    palette: &Palette,
) -> egui::Rect {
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
            )
            .rect
        })
        .inner
    })
    .inner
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
/// the very next frame the field is built while focused. It no longer needs
/// a pre-build request of its own either: every caller (`apply_command_line_
/// focus_request`, via F12.2's own typing case and F30.3/F30.7's history
/// requests) only ever sets `command_line_focus_request` on a frame where
/// `bar_visible` is already true by construction (F29.1: a focused field, or
/// one whose text or history popup is non-empty, is always shown), so the
/// field this call targets is always built - for the very first time if it
/// wasn't already shown - on this same frame.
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

/// F30.4's hint line, below the history popup's list, wrapped to the popup's
/// width.
const HISTORY_HINT: &str =
    "Up/Down: move · Enter: put in command line · Esc: close · Type to filter";

/// F30.4's empty-history text, in `muted_text`, shown instead of any rows
/// while `commands` is empty - nothing is highlighted then.
const NO_HISTORY_TEXT: &str = "No commands yet.";

/// F30.4's no-match text, in `muted_text`, shown instead of any rows while
/// `commands` has entries but none of them match the field's current text -
/// nothing is highlighted then either.
const NO_HISTORY_MATCH_TEXT: &str = "No matching commands.";

/// F30.4: at most this many rows are visible before the list scrolls.
const HISTORY_POPUP_MAX_ROWS: usize = 12;

/// [`history_popup`]'s own outcome for this frame (5.17 "History popup").
/// Shaped differently from `ui/panel_view.rs`'s `drive_menu_popup`/
/// `bookmark_menu_popup` (which each return a `(choice, dismissed)` pair
/// built on `clicked_elsewhere`): F30.8 decides whether the popup stays open
/// by whether the command-line field still has keyboard focus, not by a
/// click-elsewhere check, so `ui/mod.rs` only needs `pressed_inside` here, to
/// re-request that focus when a press inside the popup's own `Area` would
/// otherwise have taken it away (2.30, F30.8's "does not take the focus away
/// from the field").
pub struct HistoryPopupOutput {
    /// A clicked row: its index into `commands`.
    pub choice: Option<usize>,
    /// *Changed by the ux-reviewer's real-input fix round (bug 1):* true
    /// while a mouse-button press that started inside the popup's painted
    /// rect is still in progress, not just on the exact frame it started.
    /// A real click's press and release routinely land on different frames
    /// (the test suite's single-frame synthetic clicks were the exception,
    /// not the rule) - egui's `TextEdit` surrenders the field's focus at the
    /// *release* of *any* click (`any_click()`), via its default
    /// `SurrenderFocusOn::Clicks`, not at the press, so a `pressed_inside`
    /// that only ever looked at *this* frame's `primary_pressed()` was
    /// already back to `false` by the time the release actually took the
    /// focus away, and F30.8's "a press inside the popup ... does not take
    /// the focus away from the field" (no button qualifier) silently broke
    /// for every real click whose release fell on a later frame. See the
    /// press-latch comment inside [`history_popup`] for the fix.
    pub pressed_inside: bool,
}

/// [`history_popup`]'s own, `egui::Context`-only sibling of
/// `ui/panel_view.rs::wrapped_text_height`: the height `text` would occupy
/// wrapped to `wrap_width` in `font_id`, computed straight from `ctx` with no
/// live `Ui` to measure with. `history_popup`'s up-front geometry block needs
/// this *before* the `egui::Area` (and so before any `Ui`) exists - the whole
/// point of that block being to compute the popup's final pixel size and
/// position ahead of time, not infer them from whatever a `Ui` built this
/// pass happens to measure.
fn text_height(ctx: &egui::Context, text: &str, font_id: egui::FontId, wrap_width: f32) -> f32 {
    ctx.fonts_mut(|f| {
        f.layout(text.to_string(), font_id, egui::Color32::WHITE, wrap_width)
            .size()
            .y
    })
}

/// F30.4 (T102): draws the history popup directly above the command-line
/// field, as an overlay `egui::Area` (so no other rect in the window moves
/// when it opens, closes or changes size while the user types, F19.7) - see
/// DESIGN.md 5.17 "History popup" for the exact geometry this follows, the
/// same shape `ui/panel_view.rs`'s `drive_menu_popup`/`bookmark_menu_popup`
/// already use for the drive menu and the bookmark popup.
///
/// `commands` is `settings.command_history.commands` (oldest first, F30.2);
/// `matches` is `AppState::history_matches()` (ascending indices into
/// `commands`, F30.5); `highlighted`, when `Some`, is always one of
/// `matches`. `just_opened` is true on the one frame the popup first
/// appears this session (`ui/mod.rs` tracks this the same way it already
/// does for the drive menu and the bookmark popup via their own
/// `*_menu_was_open` fields) - this re-measures the popup instead of
/// reusing a stale size left over from before it last closed.
///
/// Inside, top to bottom: a scrollable list, one row per entry of `matches`
/// (oldest at the top, newest at the bottom, Q148), the highlighted one
/// filled `accent` with `on_accent` text (5.7, via `set_list_selection`) and
/// a hover tooltip when its text doesn't fit, or [`NO_HISTORY_TEXT`]/
/// [`NO_HISTORY_MATCH_TEXT`] in `muted_text` with no rows to show; then
/// [`HISTORY_HINT`] in `muted_text`, wrapped to the popup's width. The list
/// never shows more than [`HISTORY_POPUP_MAX_ROWS`] rows at once, and never
/// grows taller than the room between `field_rect`'s top and the top of the
/// window's content area.
///
/// `nav_generation` is `AppState::history_menu`'s own field of that name
/// (T122, UX review finding 31): bumped by every `HistoryOlder`/
/// `HistoryNewer` dispatch while the popup is open, even one that leaves
/// `highlighted` unchanged (already at that end of `matches`) - folded into
/// the same tracked value `highlight_changed` compares below, so such a
/// keypress still re-scrolls a manually-scrolled highlight back into view.
#[allow(clippy::too_many_arguments)]
pub fn history_popup(
    ctx: &egui::Context,
    field_rect: egui::Rect,
    commands: &[String],
    matches: &[usize],
    highlighted: Option<usize>,
    nav_generation: u32,
    just_opened: bool,
    palette: &Palette,
) -> HistoryPopupOutput {
    let id = egui::Id::new("history_menu");
    let scroll_id = egui::Id::new("history_menu_scroll");
    let press_latch_id = id.with("press_in_progress");
    let content_top = ctx.content_rect().top();
    let mut choice = None;

    // MINOR 1 (both re-reviews, fix round 3): if the popup closed while a
    // press that started inside it was still held down (e.g. Esc, or a key
    // that triggers `HistoryChoose`, pressed while the mouse button is still
    // down from a press on the hint/scroll-bar), `history_popup` never ran
    // again to see the eventual release, so the latch below could be left
    // `true` in `ctx.data` after the popup had already closed. The next time
    // the popup reopens, that stale `true` would silently suppress the
    // *first* genuinely-outside press's normal "field lost focus -> close
    // popup" consequence (F30.8), making the reopened popup stick open.
    // Clearing the latch on every fresh `just_opened` frame, before it is
    // read for this frame's `pressed_inside`, means a stale latch from a
    // previous, now-closed session can never leak into a new one.
    if just_opened {
        ctx.data_mut(|d| d.remove::<bool>(press_latch_id));
    }

    // T106 (Finding 20): only this frame's highlighted row (if any) scrolls
    // itself into view below, not every frame's - see `highlight_changed`'s
    // own doc comment (`ui/panel_view.rs`). Tracking `highlighted` alone is
    // not enough here: `AppState::sync_history_filter` re-highlights the
    // *newest* match whenever the typed filter text changes, which is often
    // the same index as before (the newest command still matches whatever
    // was typed), so a filter change that grows or shrinks the visible list
    // without moving the highlighted index would otherwise report no change
    // and never re-scroll (reviewer finding, round 4). Tracking the matched
    // index list alongside the highlight makes any filter change that alters
    // which rows are visible count as a change too, even when the highlight
    // lands on the same index as before. T122 (Finding 31): `nav_generation`
    // rides along the same tuple, for the same reason `drive_menu_popup`/
    // `bookmark_menu_popup` fold their own menu's `nav_generation` in - see
    // this function's own doc comment.
    let highlight_changed = highlight_changed(
        ctx,
        id,
        (highlighted, matches.to_vec(), nav_generation),
        just_opened,
    );

    // Up-front geometry (5.17, the ux-reviewer's bug 2): the popup's final
    // pixel size *and* position are computed explicitly here, before the
    // `egui::Area` (and so before any `Ui` exists), from `ctx` alone -
    // instead of letting the `ScrollArea` infer its own height from this
    // pass's content (which can lag by more than one pass to converge) and
    // letting the pivoted `Area` infer its position from `AreaState`'s own
    // stored (possibly stale) size. `ctx.global_style()` mirrors `ui.style()`
    // exactly here (nothing scopes a different style before this popup is
    // built), so every quantity below matches what the real `Ui` built
    // inside `Area::show`, later, lays out - letting the `ScrollArea` be told
    // the answer up front rather than asked to find it.
    let style = ctx.global_style();
    let spacing = &style.spacing;
    let frame = egui::Frame::popup(&style);
    let margin = frame.total_margin().sum();
    let font_id = egui::TextStyle::Body.resolve(&style);
    let gap = spacing.item_spacing.y;
    // F30.4: "exactly as wide as the field".
    let wrap_width = (field_rect.width() - margin.x).max(0.0);
    let hint_height = text_height(ctx, HISTORY_HINT, font_id.clone(), wrap_width);
    let below_list = gap + hint_height;

    // Each row is `max(interact_size.y, <body text height> + 2 * button
    // padding)` tall (how `Button::selectable` sizes itself), with
    // `item_spacing.y` between rows (5.17).
    let body_text_height = ctx.fonts_mut(|f| f.row_height(&font_id));
    let row_height = spacing
        .interact_size
        .y
        .max(body_text_height + 2.0 * spacing.button_padding.y);
    let visible_rows = matches.len().min(HISTORY_POPUP_MAX_ROWS);
    let natural_list_height = if commands.is_empty() || matches.is_empty() {
        let empty_text = if commands.is_empty() {
            NO_HISTORY_TEXT
        } else {
            NO_HISTORY_MATCH_TEXT
        };
        text_height(ctx, empty_text, font_id.clone(), wrap_width)
    } else {
        visible_rows as f32 * row_height + visible_rows.saturating_sub(1) as f32 * gap
    };
    // Never taller than the room between the field's top and the top of the
    // window's content area (F30.4), less the frame's own vertical margins
    // and the hint line below the list.
    let room = (field_rect.top() - content_top - margin.y - below_list).max(0.0);
    let scroll_height = natural_list_height.min(room);
    let total_height = margin.y + scroll_height + below_list;
    // The `Area`'s own top-left corner, computed so that *this* frame's
    // bottom edge - not a size `AreaState` happened to have stored from
    // before - lands exactly on `field_rect.top()`.
    let pos = field_rect.left_top() - egui::vec2(0.0, total_height);

    let response = egui::Area::new(id)
        .order(egui::Order::Foreground)
        // `LEFT_TOP`, not `LEFT_BOTTOM`: `pos` above already *is* the area's
        // top-left corner, computed from this frame's own `total_height` -
        // a bottom-pivoted `Area` would instead re-derive its top-left from
        // `AreaState`'s stored size via `pivot_pos - pivot_factor * size`,
        // which is exactly the staleness this fix removes.
        .pivot(egui::Align2::LEFT_TOP)
        .fixed_pos(pos)
        // `Area`'s own default `constrain(true)` would otherwise re-fit
        // `state.rect()` - built from *this* frame's `pos` but last frame's
        // *stored* size, since that stored size is only replaced after this
        // whole pass finishes - against `ctx.content_rect()` itself, via
        // `Context::constrain_window_rect_to_area`. On a frame the row count
        // shrinks a lot, that stale (too-tall) rect can appear to overflow
        // the content area even though *this* frame's real content
        // (`total_height`, computed above) does not, pushing `pos` up and
        // reintroducing the same staleness `LEFT_TOP`/`fixed_pos` was meant
        // to remove. Our own `room` clamp above already guarantees
        // `total_height` fits above `field_rect` without it, so this is
        // simply turned off rather than relied on.
        .constrain(false)
        // Re-measure on the frame the popup opens, as `drive_menu_popup`/
        // `bookmark_menu_popup` do, so it's never stuck at a stale size from
        // a previous opening with a different number/width of rows. The
        // up-front geometry block above already computes this frame's own
        // correct size and position regardless of row count, so no other
        // frame needs a sizing pass.
        .sizing_pass(just_opened)
        .show(ctx, |ui| {
            frame.show(ui, |ui| {
                // F30.4: "exactly as wide as the field" - an exact width
                // (`ui.set_width`), like `bookmark_menu_popup`'s own
                // `list_rect`, not just a minimum (unlike the drive menu's
                // combo-only case).
                ui.set_width(wrap_width);

                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    // Forced to exactly `scroll_height`, computed above -
                    // not left for the `ScrollArea` to infer from its own
                    // content this pass (the ux-reviewer's bug 2).
                    .max_height(scroll_height)
                    .min_scrolled_height(scroll_height)
                    .show(ui, |ui| {
                        // 5.7/5.17: the first statement of the list's own
                        // `Ui`, so the hint line below (built in the outer
                        // `Ui`, after this `ScrollArea::show` returns) keeps
                        // the default selection colours.
                        set_list_selection(ui.visuals_mut(), palette);
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            if commands.is_empty() {
                                ui.label(
                                    egui::RichText::new(NO_HISTORY_TEXT).color(palette.muted_text),
                                );
                            } else if matches.is_empty() {
                                ui.label(
                                    egui::RichText::new(NO_HISTORY_MATCH_TEXT)
                                        .color(palette.muted_text),
                                );
                            } else {
                                for &index in matches {
                                    let Some(text) = commands.get(index) else {
                                        continue;
                                    };
                                    let is_highlighted = Some(index) == highlighted;
                                    let row_width = (ui.available_width()
                                        - 2.0 * ui.spacing().button_padding.x)
                                        .max(0.0);
                                    let too_wide =
                                        measure_text(ui, text, font_id.clone()) > row_width;
                                    let entry = ui.add(
                                        egui::Button::selectable(is_highlighted, text.as_str())
                                            .truncate(),
                                    );
                                    let entry = if too_wide {
                                        entry.on_hover_text(text)
                                    } else {
                                        entry
                                    };
                                    if is_highlighted && highlight_changed {
                                        entry.scroll_to_me(None);
                                    }
                                    if entry.clicked() {
                                        choice = Some(index);
                                    }
                                }
                            }
                        });
                    });
                ui.label(egui::RichText::new(HISTORY_HINT).color(palette.muted_text));
            });
        });
    let area_rect = response.response.rect;

    // Bug 1 (the ux-reviewer's real-input fix round): a real click's press
    // and release routinely land on *different* frames. `any_pressed()` is
    // only true on the exact press frame, so a `pressed_inside` based on it
    // alone goes back to `false` on every later frame - including the
    // release frame, which is when egui's `TextEdit` (via its default
    // `SurrenderFocusOn::Clicks`) actually surrenders the field's focus for
    // a click outside what it considers "inside itself" (the popup's own
    // hint/empty-state/scroll-bar area isn't part of the `TextEdit`). By
    // then `pressed_inside` had already gone stale, so `ui/mod.rs` never
    // re-requested the focus, and the "field lost focus -> close the popup"
    // rule (F30.8) fired for a press that started squarely inside the popup.
    // Latching "a press that started inside the popup is still in progress"
    // across frames - cleared only once no button is down any more, not just
    // on the press frame - fixes this: `ui/mod.rs` re-requests the field's
    // focus on every frame the latch is set, including the release frame.
    //
    // MINOR 2 (code review, fix round 3): generalized from the primary
    // button alone to *any* mouse button - `TextEdit` surrenders focus on
    // `any_click()`, not just a primary-button one, and F30.8's "a press
    // inside the popup ... does not close it" has no button qualifier
    // either, so a right- or middle-click starting inside the popup must
    // latch here too.
    let press_started_inside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|pos| area_rect.contains(pos))
    });
    let already_latched = ctx
        .data(|d| d.get_temp::<bool>(press_latch_id))
        .unwrap_or(false);
    let pressed_inside = already_latched || press_started_inside;
    if ctx.input(|i| !i.pointer.any_down()) {
        // No button is down any more - the press/click cycle this latch was
        // tracking (if any) is over, so start the next one fresh.
        ctx.data_mut(|d| d.remove::<bool>(press_latch_id));
    } else if pressed_inside {
        ctx.data_mut(|d| d.insert_temp(press_latch_id, true));
    }
    HistoryPopupOutput {
        choice,
        pressed_inside,
    }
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
