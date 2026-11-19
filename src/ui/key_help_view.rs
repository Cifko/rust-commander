//! Renders the Keyboard shortcuts window (F44): a separate, non-modal
//! native OS window, opened by plain F1 (`AppState::open_key_help`), that
//! lists every key binding the app has (`ui/key_help.rs::KEY_HELP`, F44.4)
//! and nothing else - it is entirely read-only (F44.7).
//!
//! [`show_window`] follows `ui/queue_view.rs::show_window`'s exact shape
//! (DESIGN.md section 5.23 "The window (F44.3-F44.7)", itself following
//! `ui/settings_view.rs::show_window`): an egui immediate viewport
//! (`ctx.show_viewport_immediate`) with a fixed id, title `Keyboard
//! shortcuts`, an initial inner size of 640x560 and a minimum of 480x360
//! (F44.3), wrapped in `egui::CentralPanel` except on the
//! `ViewportClass::EmbeddedWindow` fallback (where the `Ui` is already
//! inside an `egui::Window` of its own and only the content is drawn - see
//! `settings_view::show_window`'s own doc comment for exactly why); its own
//! `ThemeSync::begin_pass`/`end_pass` pair around that content (F44.3's
//! "follows the app's theme live"); the native close button read only on
//! `Immediate`/`Deferred` (same reasoning as `settings_view::show_window`'s
//! own doc comment); and `key_help_focus_request` sent as
//! `ViewportCommand::Focus` and cleared, mirroring `queue_focus_request`/
//! `settings_focus_request`.
//!
//! Unlike Settings and Queue, this window owns no popup of its own, so Esc
//! is read unconditionally - the same reasoning `ui/queue_view.rs`'s own doc
//! comment gives for its own Esc handling.
//!
//! The content is a bottom hint bar (`Esc: close`, F44.5) and a central,
//! vertically-scrolling list of [`crate::ui::key_help::KEY_HELP`]'s
//! sections, each a title in the Heading text style (preceded by extra
//! spacing and a `palette.border` separator for every section after the
//! first - UX review on T219: `strong()` alone was visually indistinguishable
//! from an ordinary row in this app's theme) and its rows, each row a
//! fixed-width key-label column (as wide as the widest key label in the
//! whole list, F44.5) and a wrapping action column. [`key_help_key_actions`] reads this
//! viewport's own input for the keys `ui/keys.rs::map_key_help_key` gives a
//! meaning to (F44.6) - `LineUp`/`LineDown`/`PageUp`/`PageDown`/`Top`/
//! `Bottom` move [`ScrollMetrics::offset`] (persisted across frames in
//! `egui::Context::data`, keyed by a single fixed id - there is at most one
//! of these windows, so no per-instance salt is needed, unlike the viewer/
//! compare windows), fed back into the `egui::ScrollArea` via
//! `vertical_scroll_offset`; `Close` (Esc) closes the window. The mouse
//! wheel and the scroll bar are left for `egui::ScrollArea` to handle on its
//! own (F44.6), exactly as the design asks.

use eframe::egui;

use crate::app::AppState;
use crate::ui::key_help::{self, HelpRow};
use crate::ui::keys::{map_key_help_key, KeyHelpAction};
use crate::ui::palette::{Palette, ThemeSync};
use crate::ui::panel_view::measure_text;

/// F44.5's 16px gap between the key column and the action column.
const KEY_COLUMN_GAP: f32 = 16.0;

/// F44.5's `Esc: close` hint, in the app's shared `Key: action` hint format
/// (T136/T162).
const HINT_TEXT: &str = "Esc: close";

/// This window's own persisted scroll state (F44.6), read back from
/// `egui::Context::data` at the top of [`show_window`]'s own pass and
/// written back at the end of [`show_scroll_content`] - "the offset the
/// area reported last frame" (DESIGN.md 5.23), independent of
/// `egui::scroll_area::State` itself (which has no `content_size`/
/// `inner_rect` of its own to persist). There is at most one Keyboard
/// shortcuts window, so a single, fixed `egui::Id` (no per-instance salt) is
/// enough, unlike the viewer/compare windows' own per-id state.
#[derive(Debug, Clone, Copy, Default)]
struct ScrollMetrics {
    /// The vertical scroll offset `egui::ScrollArea` reported at the end of
    /// the last frame this window was drawn.
    offset: f32,
    /// The scrolling content's total height that same frame.
    content_height: f32,
    /// The scroll area's own visible height that same frame.
    visible_height: f32,
}

impl ScrollMetrics {
    /// The largest offset that does not scroll past the end of the content -
    /// 5.23's "clamped to `[0, content height - visible height]`". Never
    /// negative, so a window that isn't yet tall enough to need scrolling at
    /// all (nothing measured yet, or every row fits) clamps every action
    /// back to `0.0`.
    fn max_offset(&self) -> f32 {
        (self.content_height - self.visible_height).max(0.0)
    }
}

/// DESIGN.md section 5.23 "The window (F44.3-F44.7)": shows the Keyboard
/// shortcuts window as an egui immediate viewport, following
/// `ui/queue_view.rs::show_window`'s pattern (see this module's own doc
/// comment for exactly how). Only ever called while `state.key_help_window`
/// is `true` (`ui/mod.rs::CommanderApp::frame`); not calling it on a frame is
/// what closes the native window.
pub fn show_window(ctx: &egui::Context, state: &mut AppState, theme_sync: &mut ThemeSync) {
    let viewport_id = egui::ViewportId::from_hash_of("key_help_window");

    // F44.1: bring the existing window to the front and clear the request -
    // the one and only place that clears it, mirroring
    // `queue_view::show_window`'s handling of `queue_focus_request`.
    if state.key_help_focus_request {
        ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
        state.key_help_focus_request = false;
    }

    let builder = egui::ViewportBuilder::default()
        .with_title("Keyboard shortcuts")
        .with_inner_size([640.0, 560.0])
        .with_min_inner_size([480.0, 360.0]);

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);

        let metrics_id = egui::Id::new("key_help_scroll_metrics");
        let metrics: ScrollMetrics = child_ctx
            .data(|d| d.get_temp(metrics_id))
            .unwrap_or_default();

        // F44.6: Up/Down/PageUp/PageDown/Home/End move the scroll offset;
        // Esc closes the window. Tab, Enter, F1 and every other key are not
        // in `map_key_help_key`'s table at all (F44.6's "every other key
        // does nothing"), so they are simply left in this viewport's own
        // input, unread by anything else in this read-only window (F44.7).
        let row_height = ui.text_style_height(&egui::TextStyle::Body);
        let mut offset = metrics.offset;
        let mut scrolled = false;
        let mut requests_close = false;
        for action in key_help_key_actions(&child_ctx) {
            match action {
                KeyHelpAction::LineUp => offset -= row_height,
                KeyHelpAction::LineDown => offset += row_height,
                KeyHelpAction::PageUp => {
                    offset -= (metrics.visible_height - row_height).max(row_height);
                }
                KeyHelpAction::PageDown => {
                    offset += (metrics.visible_height - row_height).max(row_height);
                }
                KeyHelpAction::Top => offset = 0.0,
                KeyHelpAction::Bottom => offset = metrics.content_height,
                KeyHelpAction::Close => {
                    requests_close = true;
                    continue;
                }
            }
            // Clamped after *each* action, not just once after summing every
            // key event this frame: otherwise e.g. Down then Up in the same
            // frame while already at the bottom would land back at the
            // bottom instead of one row above it (code review on T219) -
            // Down's own unclamped overshoot would still be in `offset` when
            // Up subtracts from it.
            offset = offset.clamp(0.0, metrics.max_offset());
            scrolled = true;
        }
        let target_offset = scrolled.then_some(offset);

        // See `settings_view::show_window`'s doc comment for exactly why
        // this is only read on `Immediate`/`Deferred`, never on the
        // `EmbeddedWindow` fallback (where it would misread the *root*
        // viewport's own close request).
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        let key_col_width = key_column_width(ui) + KEY_COLUMN_GAP;

        show_hint_bar(ui, &palette);

        let draw_content =
            |ui: &mut egui::Ui| show_scroll_content(ui, key_col_width, target_offset, &palette);
        let new_metrics = if class == egui::ViewportClass::EmbeddedWindow {
            draw_content(ui)
        } else {
            egui::CentralPanel::default().show(ui, draw_content).inner
        };
        child_ctx.data_mut(|d| d.insert_temp(metrics_id, new_metrics));

        // F44.3: Esc or the close button closes only this window, with no
        // confirmation.
        if requests_close || close_clicked {
            state.close_key_help();
        }

        // Only while the window is still open - see `settings_view::
        // show_window`'s doc comment on its own matching `end_pass` call for
        // why running this after the window has just closed would paint one
        // stray empty frame into a viewport egui is about to drop anyway.
        if state.key_help_window {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }
    });
}

/// Reads this viewport's own input for every [`KeyHelpAction`]
/// `ui/keys.rs::map_key_help_key` maps a key-press event in it to, in the
/// order the events occurred - consuming each matched event, the same way
/// `ui/viewer_view.rs::viewer_key_actions` does for the viewer window.
fn key_help_key_actions(ctx: &egui::Context) -> Vec<KeyHelpAction> {
    if ctx.current_pass_index() != 0 {
        return Vec::new();
    }
    ctx.input_mut(|input| {
        let mut actions = Vec::new();
        input.events.retain(|event| {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if let Some(mapped) = map_key_help_key(*key, *modifiers) {
                    actions.push(mapped);
                    return false;
                }
            }
            true
        });
        actions
    })
}

/// F44.5's bottom bar: the `Esc: close` hint, in `palette.muted_text`, in
/// the app's shared `Key: action` hint format (T136/T162).
fn show_hint_bar(ui: &mut egui::Ui, palette: &Palette) {
    egui::Panel::bottom(egui::Id::new("key_help_hint_bar")).show(ui, |ui| {
        ui.colored_label(palette.muted_text, HINT_TEXT);
    });
}

/// F44.5's key column width: the widest `HelpRow::keys` label across every
/// section of [`key_help::KEY_HELP`] (not per-section), measured fresh every
/// frame via `ui/panel_view.rs::measure_text`'s own `ui.painter().
/// layout_no_wrap` call - `KEY_COLUMN_GAP` is added by the caller.
fn key_column_width(ui: &egui::Ui) -> f32 {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    key_help::KEY_HELP
        .iter()
        .flat_map(|section| section.rows.iter())
        .map(|row| measure_text(ui, row.keys, font_id.clone()))
        .fold(0.0_f32, f32::max)
}

/// F44.4/F44.5's central `egui::ScrollArea`: every section of
/// [`key_help::KEY_HELP`], in order, each a Heading-style `palette.text` title
/// (preceded by extra spacing and a `palette.border` separator for every
/// section after the first) and its rows. Returns this frame's
/// [`ScrollMetrics`], for the next
/// frame's own F44.6 keyboard handling to clamp against.
fn show_scroll_content(
    ui: &mut egui::Ui,
    key_col_width: f32,
    target_offset: Option<f32>,
    palette: &Palette,
) -> ScrollMetrics {
    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("key_help_rows")
        .auto_shrink([false, false]);
    if let Some(offset) = target_offset {
        scroll_area = scroll_area.vertical_scroll_offset(offset);
    }
    let output = scroll_area.show(ui, |ui| {
        for (i, section) in key_help::KEY_HELP.iter().enumerate() {
            if i > 0 {
                ui.add_space(ui.spacing().item_spacing.y);
                section_separator(ui, palette.border);
            }
            ui.label(
                egui::RichText::new(section.title)
                    .heading()
                    .color(palette.text),
            );
            for row in section.rows {
                show_row(ui, row, key_col_width, palette);
            }
        }
    });
    ScrollMetrics {
        offset: output.state.offset.y,
        content_height: output.content_size.y,
        visible_height: output.inner_rect.height(),
    }
}

/// F44.5's row shape: the key label, left-aligned in a fixed-width column
/// (`key_col_width`), and the action, in `palette.text`, wrapping within
/// whatever width remains - `egui::Label::wrap` forces that regardless of
/// the surrounding `horizontal_top` layout's own default (`TextWrapMode::
/// Extend`, which would otherwise let it run past the window's edge).
fn show_row(ui: &mut egui::Ui, row: &HelpRow, key_col_width: f32, palette: &Palette) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui(egui::vec2(key_col_width, 0.0), |ui| {
            ui.set_min_width(key_col_width);
            ui.colored_label(palette.text, row.keys);
        });
        ui.add(egui::Label::new(egui::RichText::new(row.action).color(palette.text)).wrap());
    });
}

/// F44.5's "a section after the first is preceded by a separator in
/// `palette.border`" - a plain horizontal line, the same shape
/// `egui::Separator` paints internally, but in a colour `egui::Separator`
/// itself has no way to take (it always reads `ui.visuals()`).
fn section_separator(ui: &mut egui::Ui, color: egui::Color32) {
    let spacing = ui.spacing().item_spacing.y;
    let width = ui.available_size_before_wrap().x;
    let (rect, _) = ui.allocate_at_least(egui::vec2(width, spacing), egui::Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        egui::Stroke::new(1.0, color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::PanelState;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn state_over_temp_dir() -> AppState {
        let dir = std::env::temp_dir();
        let left = PanelState::open(dir.clone()).expect("open");
        let right = PanelState::open(dir).expect("open");
        AppState::new(left, right)
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 560.0),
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

    /// Same as [`collect_texts`], but keeping each painted text's own first
    /// section colour alongside it - the same pattern `ui/viewer_view.rs`'s
    /// own `collect_colored_texts` uses.
    fn collect_colored_texts(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(String, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Color32)>) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    if let Some(section) = text_shape.galley.job.sections.first() {
                        out.push((text_shape.galley.job.text.clone(), section.format.color));
                    }
                }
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

    /// Same as [`collect_texts`], but keeping each painted text's own
    /// bounding rect (`pos` plus the painted galley's own size) alongside
    /// it - used by the horizontal-overflow checks below, which need the
    /// painted *width* of specific labels, not just their top-left
    /// position the way [`collect_text_positions`] does.
    fn collect_text_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    out.push((
                        text_shape.galley.job.text.clone(),
                        egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                    ));
                }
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

    /// Same as [`collect_colored_texts`], but keeping each painted text's
    /// own font size instead of its colour - used by
    /// [`section_titles_use_a_larger_font_than_rows`] below to tell a
    /// Heading-styled section title apart from an ordinary Body-styled
    /// row without depending on either style's exact pixel size.
    fn collect_text_font_sizes(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, f32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    if let Some(section) = text_shape.galley.job.sections.first() {
                        out.push((
                            text_shape.galley.job.text.clone(),
                            section.format.font_id.size,
                        ));
                    }
                }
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

    /// Runs one frame of `show_window` under the default (`EmbeddedWindow`)
    /// headless context - good enough for painted content and this
    /// viewport's own key handling (which does not depend on real
    /// multi-window isolation), per this module's own doc comment on why
    /// the builder test below needs the heavier real-viewport harness
    /// instead.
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

    /// Installs a real (non-embedded) immediate-viewport renderer on `ctx`,
    /// the same shape `ui/mod.rs::settings_viewport_isolation_tests::
    /// install_real_immediate_viewports`/`ui/viewer_view.rs`'s own builder
    /// test use - needed whenever a test must inspect `FullOutput::
    /// viewport_output`'s per-viewport entry (the builder, or a sent
    /// `ViewportCommand`) for `"key_help_window"`, since under the default
    /// `EmbeddedWindow` fallback every other test in this module uses,
    /// `Context::show_viewport_immediate` never registers a real viewport
    /// entry at all (`settings_view::show_window`'s own doc comment has the
    /// same reasoning). Returns the event queue a test uses to hand the
    /// *next* pass its own events, drained once per pass.
    fn install_real_immediate_viewport(ctx: &egui::Context) -> Rc<RefCell<Vec<egui::Event>>> {
        ctx.set_embed_viewports(false);
        let next_child_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
        let renderer_events = Rc::clone(&next_child_events);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 560.0),
                )),
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .insert(ids.this, egui::ViewportInfo::default());
            input.events = renderer_events.borrow_mut().drain(..).collect();
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });
        next_child_events
    }

    /// Same as [`install_real_immediate_viewport`], but delivers a
    /// `ViewportEvent::Close` on the key-help viewport's own `ViewportInfo`
    /// every pass - used by `native_close_request_closes_the_window` below,
    /// mirroring `ui/mod.rs::settings_viewport_isolation_tests::
    /// install_real_immediate_viewports_with_close`.
    fn install_real_immediate_viewport_with_close(ctx: &egui::Context) {
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 560.0),
                )),
                focused: true,
                ..Default::default()
            };
            input.viewports.insert(
                ids.this,
                egui::ViewportInfo {
                    events: vec![egui::ViewportEvent::Close],
                    ..Default::default()
                },
            );
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });
    }

    /// Installs a real (non-embedded) immediate-viewport renderer whose
    /// own `screen_rect` is exactly `size` (not the root's), capturing its
    /// painted shapes into the returned `Rc<RefCell<..>>` - shared by
    /// [`every_section_title_and_a_sample_row_are_painted_in_order`] (a
    /// giant height, so nothing is ever clipped out of painting) and
    /// [`at_minimum_size_no_row_overflows_horizontally`] (exactly the real
    /// 480x360 minimum, F44.3) below. See the former's own doc comment for
    /// why a real immediate viewport - not just an inflated root
    /// `screen_rect` under the default `EmbeddedWindow` fallback every
    /// other test in this module uses - is what actually controls the
    /// size `egui::ScrollArea` sizes itself against.
    fn install_real_immediate_viewport_capturing_shapes(
        ctx: &egui::Context,
        size: egui::Vec2,
    ) -> Rc<RefCell<Vec<egui::epaint::ClippedShape>>> {
        ctx.set_embed_viewports(false);
        let child_shapes: Rc<RefCell<Vec<egui::epaint::ClippedShape>>> =
            Rc::new(RefCell::new(Vec::new()));
        let renderer_shapes = Rc::clone(&child_shapes);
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
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
            *renderer_shapes.borrow_mut() = out.shapes;
        });
        child_shapes
    }

    /// Same as [`collect_texts`], but keeping each painted text's own
    /// top-left position (`egui::epaint::TextShape::pos`) alongside it, in
    /// paint order - used by the key-column-width checks below to pair
    /// each row's own key label with its own action label without caring
    /// about a `HelpRow::keys`/`action` text that happens to repeat
    /// elsewhere in the table (a repeat paints at a different position;
    /// paint order follows document order, so two consecutive text shapes
    /// within a section are always one row's own key/action pair).
    fn collect_text_positions(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Pos2)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    out.push((text_shape.galley.job.text.clone(), text_shape.pos));
                }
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

    /// Walks [`collect_text_positions`]' output in document order and
    /// pairs up each row's key-label position with its own action-label
    /// position, in `key_help::KEY_HELP`'s own flattened row order -
    /// stopping as soon as a section title or a row's own key/action text
    /// is not found next, which is exactly what happens once the content
    /// runs past whatever this pass's own viewport could actually paint
    /// (`egui::Label`'s own `is_rect_visible` check skips painting
    /// anything fully outside the current clip rect). The hint bar's own
    /// `Esc: close` label is filtered out first, since it is painted
    /// before any section content and is not part of any row.
    fn painted_row_positions(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(egui::Pos2, egui::Pos2)> {
        let mut texts = collect_text_positions(shapes)
            .into_iter()
            .filter(|(text, _)| text != HINT_TEXT);
        let mut pairs = Vec::new();
        'sections: for section in key_help::KEY_HELP {
            match texts.next() {
                Some((text, _)) if text == section.title => {}
                _ => break 'sections,
            }
            for row in section.rows {
                let Some((key_text, key_pos)) = texts.next() else {
                    break 'sections;
                };
                if key_text != row.keys {
                    break 'sections;
                }
                let Some((action_text, action_pos)) = texts.next() else {
                    break 'sections;
                };
                if action_text != row.action {
                    break 'sections;
                }
                pairs.push((key_pos, action_pos));
            }
        }
        pairs
    }

    /// Independently recomputes F44.5's key-column-width target - `max`
    /// over every `HelpRow::keys` across *all* 14 sections of
    /// `key_help::KEY_HELP`, not just one, plus `KEY_COLUMN_GAP` - and the
    /// `item_spacing.x` a `horizontal_top` layout always inserts between
    /// the key column and the action label next to it. Deliberately does
    /// not call production `key_column_width` itself: a mutation that
    /// breaks it (e.g. measuring only the first section) must not also
    /// break this test's own expectation, or the two would cancel out and
    /// the mutation would go uncaught, as it did before this test existed.
    /// Uses a throwaway `egui::Context` (no custom fonts are ever loaded
    /// anywhere in this app, so its default font metrics match whatever
    /// `show_window`'s own real pass measured against).
    fn expected_key_column_metrics() -> (f32, f32) {
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let mut spacing_x = 0.0_f32;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font_id = egui::TextStyle::Body.resolve(ui.style());
            width = key_help::KEY_HELP
                .iter()
                .flat_map(|section| section.rows.iter())
                .map(|row| measure_text(ui, row.keys, font_id.clone()))
                .fold(0.0_f32, f32::max)
                + KEY_COLUMN_GAP;
            spacing_x = ui.spacing().item_spacing.x;
        });
        out.textures_delta.clear();
        (width, spacing_x)
    }

    fn frame_with_events(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 560.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |_ui| show_window(ctx, state, theme_sync));
        out.textures_delta.clear();
        out
    }

    /// F44.4: every section title is painted, in order, plus one sample row
    /// from each of the 14 sections. Needs a real (non-embedded) immediate
    /// viewport with a very tall `screen_rect` of its own: under the
    /// `EmbeddedWindow` fallback every other test in this module uses, the
    /// embedding `egui::Window` is still sized to the real 640x560
    /// `ViewportBuilder::with_inner_size`, so inflating just the *root*'s
    /// `screen_rect` would not stop a headless `egui::ScrollArea` from
    /// clipping (never painting `Shape::Text` for) content outside that -
    /// a real immediate viewport's own `screen_rect` is what the
    /// `ScrollArea` actually sizes itself against instead. The child
    /// viewport's own painted shapes are captured into `child_shapes` by
    /// the renderer below, since they never reach the root's own
    /// `FullOutput::shapes` the way the `EmbeddedWindow` fallback's content
    /// does.
    #[test]
    fn every_section_title_and_a_sample_row_are_painted_in_order() {
        let ctx = egui::Context::default();
        let child_shapes =
            install_real_immediate_viewport_capturing_shapes(&ctx, egui::vec2(640.0, 20_000.0));

        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let texts = collect_texts(&child_shapes.borrow());

        let titles: Vec<&str> = key_help::KEY_HELP.iter().map(|s| s.title).collect();
        let mut last_index = 0usize;
        for title in &titles {
            let idx = texts
                .iter()
                .position(|t| t == title)
                .unwrap_or_else(|| panic!("expected section title {title:?} among {texts:?}"));
            assert!(idx >= last_index, "section {title:?} painted out of order");
            last_index = idx;
        }

        for section in key_help::KEY_HELP {
            let row = section
                .rows
                .first()
                .expect("every section has at least one row");
            assert!(
                texts.iter().any(|t| t == row.keys),
                "expected key label {:?} from section {:?} among {texts:?}",
                row.keys,
                section.title
            );
            assert!(
                texts.iter().any(|t| t == row.action),
                "expected action {:?} from section {:?} among {texts:?}",
                row.action,
                section.title
            );
        }

        // F44.5: the key column is exactly as wide as the widest
        // `HelpRow::keys` label *across the whole table*, plus
        // `KEY_COLUMN_GAP` - checked against every row that was painted at
        // this giant screen_rect (all of them, per the `pairs.len()`
        // assertion below), not just the first section's own rows, which
        // is exactly the gap the mutation-tested review finding left open
        // (measuring only the first section still passed every other test
        // in this file).
        let (expected_width, item_spacing_x) = expected_key_column_metrics();
        let pairs = painted_row_positions(&child_shapes.borrow());
        let flat_rows: Vec<&HelpRow> = key_help::KEY_HELP
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();
        assert_eq!(
            pairs.len(),
            flat_rows.len(),
            "every row across all 14 sections should have been painted at \
             this giant screen_rect"
        );
        for (row, (key_pos, action_pos)) in flat_rows.iter().zip(&pairs) {
            let gap = action_pos.x - key_pos.x;
            assert!(
                (gap - (expected_width + item_spacing_x)).abs() <= 0.5,
                "{:?}: expected a {} px key column (width {expected_width} + \
                 item_spacing.x {item_spacing_x}), got a {gap} px gap \
                 (key {key_pos:?}, action {action_pos:?})",
                row.keys,
                expected_width + item_spacing_x
            );
        }
    }

    /// F44.5: the `Esc: close` hint is painted.
    #[test]
    fn hint_bar_shows_esc_close() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        let texts = collect_texts(&out.shapes);
        assert!(texts.iter().any(|t| t == HINT_TEXT));
    }

    /// F44.3/F44.6: Esc read from this viewport's own input closes the
    /// window.
    #[test]
    fn esc_closes_the_window() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        frame(&ctx, &mut state, &mut theme_sync);
        assert!(state.key_help_window, "sanity");

        frame_with_events(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(!state.key_help_window, "Esc should have closed the window");
    }

    /// F44.6: Tab, Enter and plain F1 do nothing in this window.
    #[test]
    fn tab_enter_and_f1_do_nothing() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        for key in [egui::Key::Tab, egui::Key::Enter, egui::Key::F1] {
            frame_with_events(
                &ctx,
                &mut state,
                &mut theme_sync,
                vec![key_press(key, egui::Modifiers::NONE)],
            );
            assert!(
                state.key_help_window,
                "{key:?} must not close the Keyboard shortcuts window"
            );
        }
    }

    /// F44.6: Down moves the offset forward, and repeated Down presses stop
    /// growing it past the bottom (clamped).
    #[test]
    fn down_scrolls_and_clamps_at_the_bottom() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let metrics_id = egui::Id::new("key_help_scroll_metrics");
        let after_one: ScrollMetrics = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            metrics_id,
        );
        assert!(after_one.offset > 0.0, "Down should move the offset down");

        // Many more Downs than the content could ever need - the offset
        // must settle at `max_offset` and never exceed it.
        let mut last = after_one;
        for _ in 0..500 {
            last = frame_offset(
                &ctx,
                &mut state,
                &mut theme_sync,
                vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
                metrics_id,
            );
        }
        assert!(
            last.offset <= last.max_offset() + 0.01,
            "Down must clamp at the bottom, got {last:?}"
        );
        assert!(last.max_offset() > 0.0, "sanity: the list must scroll");
    }

    /// F44.6: Up never moves the offset below zero (clamped at the top).
    #[test]
    fn up_clamps_at_the_top() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let metrics_id = egui::Id::new("key_help_scroll_metrics");
        let after = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            metrics_id,
        );
        assert_eq!(after.offset, 0.0, "Up at the top must stay at 0");
    }

    /// F44.6: End goes to the bottom, Home back to the top, PageDown moves
    /// forward by exactly "the visible height minus one row" (F44.6),
    /// clamped at the bottom - not just "somewhere forward", which is all
    /// the previous version of this assertion checked.
    #[test]
    fn end_home_and_pagedown_move_as_expected() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let metrics_id = egui::Id::new("key_help_scroll_metrics");
        let at_end = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
            metrics_id,
        );
        assert_eq!(
            at_end.offset,
            at_end.max_offset(),
            "End should reach the bottom"
        );
        assert!(at_end.max_offset() > 0.0, "sanity: the list must scroll");

        let at_home = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::Home, egui::Modifiers::NONE)],
            metrics_id,
        );
        assert_eq!(at_home.offset, 0.0, "Home should go back to the top");

        let paged = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::PageDown, egui::Modifiers::NONE)],
            metrics_id,
        );
        let row_height = body_row_height();
        let page_amount = (paged.visible_height - row_height).max(row_height);
        let expected = page_amount.min(paged.max_offset());
        assert!(
            (paged.offset - expected).abs() <= 0.5,
            "PageDown should move forward by ~{page_amount}px (the visible \
             height minus one row) from the top, landing near {expected}, \
             got {paged:?}"
        );
    }

    /// F44.6: from a scrolled-down position, PageUp moves back up by the
    /// same "visible height minus one row" amount PageDown moves down by,
    /// clamped at the top - previously untested.
    #[test]
    fn page_up_moves_back_by_the_same_amount() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let metrics_id = egui::Id::new("key_help_scroll_metrics");
        let at_end = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
            metrics_id,
        );
        assert!(at_end.max_offset() > 0.0, "sanity: the list must scroll");

        let paged_up = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::PageUp, egui::Modifiers::NONE)],
            metrics_id,
        );
        let row_height = body_row_height();
        let page_amount = (paged_up.visible_height - row_height).max(row_height);
        let expected = (at_end.offset - page_amount).max(0.0);
        assert!(
            (paged_up.offset - expected).abs() <= 0.5,
            "PageUp should move back by ~{page_amount}px from {}, landing \
             near {expected}, got {paged_up:?}",
            at_end.offset
        );
    }

    /// F44.6: Down then Up in the *same* frame, while already at the
    /// bottom, must land one row above the bottom - not back at the
    /// bottom - since Down's own overshoot past `max_offset` must be
    /// clamped before Up subtracts from it, not only once after every key
    /// event this frame has been summed (code review on T219).
    #[test]
    fn down_then_up_in_the_same_frame_at_the_bottom_lands_one_row_up() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let metrics_id = egui::Id::new("key_help_scroll_metrics");
        let at_end = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
            metrics_id,
        );
        assert!(at_end.max_offset() > 0.0, "sanity: the list must scroll");

        let after = frame_offset(
            &ctx,
            &mut state,
            &mut theme_sync,
            vec![
                key_press(egui::Key::ArrowDown, egui::Modifiers::NONE),
                key_press(egui::Key::ArrowUp, egui::Modifiers::NONE),
            ],
            metrics_id,
        );
        let row_height = body_row_height();
        let expected = at_end.offset - row_height;
        assert!(
            (after.offset - expected).abs() <= 0.5,
            "expected Down-then-Up at the bottom to land near {expected} \
             (one row above {}), got {after:?}",
            at_end.offset
        );
    }

    /// Runs one frame with `events` and returns the [`ScrollMetrics`] stored
    /// for the *next* frame - i.e. what this frame's own keyboard handling
    /// just computed and `show_scroll_content` just reported.
    fn frame_offset(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        events: Vec<egui::Event>,
        metrics_id: egui::Id,
    ) -> ScrollMetrics {
        frame_with_events(ctx, state, theme_sync, events);
        ctx.data(|d| d.get_temp(metrics_id)).unwrap_or_default()
    }

    /// The same `TextStyle::Body` row height `show_window`'s own Up/Down/
    /// PageUp/PageDown handling uses (`ui.text_style_height`), recomputed
    /// independently via a throwaway context - no custom fonts are ever
    /// loaded anywhere in this app, so its metrics match the real pass's.
    fn body_row_height() -> f32 {
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            height = ui.text_style_height(&egui::TextStyle::Body);
        });
        out.textures_delta.clear();
        height
    }

    /// F44.1: `key_help_focus_request` is consumed (cleared) and
    /// `ViewportCommand::Focus` is sent to the Keyboard shortcuts viewport.
    #[test]
    fn focus_request_is_consumed_and_sends_focus_command() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        state.key_help_focus_request = true;
        let ctx = egui::Context::default();
        install_real_immediate_viewport(&ctx);
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        assert!(
            !state.key_help_focus_request,
            "the focus request must be cleared"
        );

        let viewport_id = egui::ViewportId::from_hash_of("key_help_window");
        let commands = &out
            .viewport_output
            .get(&viewport_id)
            .expect("show_window should have shown its own viewport this frame")
            .commands;
        assert!(
            commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::Focus)),
            "expected a Focus command among {commands:?}"
        );
    }

    /// F44.3: the window's title and initial/minimum sizes, read straight
    /// off the real `ViewportBuilder` `show_window` hands egui - needs a
    /// real (non-embedded) immediate viewport, since under the default
    /// `EmbeddedWindow` fallback `FullOutput::viewport_output` would have no
    /// "key_help_window" entry to inspect (`settings_view::show_window`'s
    /// own `viewport_builder_matches_f10_1_size_title_and_level` test has
    /// the same reasoning).
    #[test]
    fn viewport_builder_matches_f44_3_size_and_title() {
        let ctx = egui::Context::default();
        install_real_immediate_viewport(&ctx);

        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);

        let viewport_id = egui::ViewportId::from_hash_of("key_help_window");
        let viewport_output = out
            .viewport_output
            .get(&viewport_id)
            .expect("show_window should have shown its own real viewport this frame");
        let builder = &viewport_output.builder;

        assert_eq!(builder.title.as_deref(), Some("Keyboard shortcuts"));
        assert_eq!(builder.inner_size, Some(egui::vec2(640.0, 560.0)));
        assert_eq!(builder.min_inner_size, Some(egui::vec2(480.0, 360.0)));
    }

    /// A native close request (`ViewportEvent::Close` on this viewport's own
    /// `ViewportInfo`) closes the window, the same as Esc - mirrors
    /// `settings_view`'s `close_event_on_the_settings_viewport_itself_
    /// closes_it_as_cancel`, but against a plain `egui::Context::default()`
    /// `ViewportClass::Immediate` is not reachable that way, so this reads
    /// `close_requested()` the same way the real multi-window test above
    /// does: via a real, non-embedded immediate viewport.
    #[test]
    fn native_close_request_closes_the_window() {
        let ctx = egui::Context::default();
        install_real_immediate_viewport_with_close(&ctx);

        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let mut theme_sync = ThemeSync::new();

        frame(&ctx, &mut state, &mut theme_sync);

        assert!(
            !state.key_help_window,
            "a close event on this viewport's own ViewportInfo should close it"
        );
    }

    /// F44.3: the window follows the app's theme live - the section title
    /// and hint colours are `palette.text`/`palette.muted_text` on both
    /// Light and Dark.
    #[test]
    fn theme_colours_follow_palette_on_light_and_dark() {
        for theme_name in ["Light", "Dark"] {
            let mut state = state_over_temp_dir();
            state.settings.theme.active = theme_name.to_string();
            state.key_help_window = true;
            let ctx = egui::Context::default();
            let mut theme_sync = ThemeSync::new();

            let out = frame(&ctx, &mut state, &mut theme_sync);
            let palette = Palette::from(&state.current_theme());
            let colored = collect_colored_texts(&out.shapes);

            assert!(
                colored.iter().any(|(text, color)| {
                    key_help::KEY_HELP.iter().any(|s| s.title == text.as_str())
                        && *color == palette.text
                }),
                "{theme_name}: expected a section title in palette.text, got {colored:?}"
            );
            let (_, hint_color) = colored
                .iter()
                .find(|(t, _)| t == HINT_TEXT)
                .unwrap_or_else(|| panic!("{theme_name}: no hint label painted, got {colored:?}"));
            assert_eq!(
                *hint_color, palette.muted_text,
                "{theme_name}: the hint must use palette.muted_text"
            );
        }
    }

    /// UX review on T219: a section title must be visually distinct from an
    /// ordinary row. `strong()` alone changes nothing visible in this
    /// app's theme (boldness is not distinguished from body text), so the
    /// title now uses the Heading text style instead - the same one
    /// `dialogs.rs`' own `ui.heading(title)` calls use - which is a
    /// noticeably bigger font. Checked by comparing the first section
    /// title's own painted font size against an ordinary row's, rather
    /// than hard-coding either style's exact pixel size.
    #[test]
    fn section_titles_use_a_larger_font_than_rows() {
        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = frame(&ctx, &mut state, &mut theme_sync);
        let sizes = collect_text_font_sizes(&out.shapes);

        let title = key_help::KEY_HELP[0].title;
        let row = key_help::KEY_HELP[0]
            .rows
            .first()
            .expect("the first section has at least one row");

        let title_size = sizes
            .iter()
            .find(|(t, _)| t == title)
            .map(|(_, size)| *size)
            .unwrap_or_else(|| panic!("expected title {title:?} to be painted, got {sizes:?}"));
        let row_key_size = sizes
            .iter()
            .find(|(t, _)| t == row.keys)
            .map(|(_, size)| *size)
            .unwrap_or_else(|| {
                panic!(
                    "expected row key {:?} to be painted, got {sizes:?}",
                    row.keys
                )
            });

        assert!(
            title_size > row_key_size + 0.5,
            "expected the section title's font ({title_size}px) to be \
             noticeably larger than an ordinary row's ({row_key_size}px) - \
             Heading vs Body text style"
        );
    }

    /// F44.5: at the minimum size (480x360), the key column keeps its
    /// measured width - the same full-table width
    /// [`every_section_title_and_a_sample_row_are_painted_in_order`] checks
    /// above, not a narrower one - and no row's painted text runs past the
    /// window's right edge - the action column wraps instead. Needs a real
    /// (non-embedded) immediate viewport sized exactly 480x360: UX review
    /// on T219 found the previous version of this test ran under the
    /// default `EmbeddedWindow` fallback, whose embedding `egui::Window`
    /// sizes itself from the real 640x560 `ViewportBuilder::
    /// with_inner_size` (`Window::from_viewport`'s own `default_size`), not
    /// from this test's root `screen_rect` - so it could never actually
    /// have exercised the 480-wide case its name claims.
    #[test]
    fn at_minimum_size_no_row_overflows_horizontally() {
        let ctx = egui::Context::default();
        let child_shapes =
            install_real_immediate_viewport_capturing_shapes(&ctx, egui::vec2(480.0, 360.0));

        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let shapes = child_shapes.borrow();

        let rects = collect_text_rects(&shapes);
        assert!(!rects.is_empty(), "sanity: something should have painted");
        for (_, rect) in &rects {
            assert!(
                rect.right() <= 480.0 + 0.5,
                "a row's painted text rect {rect:?} overflows the 480-wide window"
            );
        }

        let (expected_width, item_spacing_x) = expected_key_column_metrics();
        let pairs = painted_row_positions(&shapes);
        assert!(
            pairs.len() > 1,
            "sanity: more than one row should be visible at 480x360, got \
             {pairs:?}"
        );
        for (key_pos, action_pos) in &pairs {
            let gap = action_pos.x - key_pos.x;
            assert!(
                (gap - (expected_width + item_spacing_x)).abs() <= 0.5,
                "expected a {} px key column at 480x360 too (width \
                 {expected_width} + item_spacing.x {item_spacing_x}), got a \
                 {gap} px gap (key {key_pos:?}, action {action_pos:?})",
                expected_width + item_spacing_x
            );
        }
    }

    /// UX review on T219: switching section titles to the (bigger) Heading
    /// text style must not make the widest of the 14 titles overflow the
    /// 480-wide minimum window - unlike
    /// [`at_minimum_size_no_row_overflows_horizontally`] above (real height
    /// 360, so only the first couple of sections ever scroll into view),
    /// this uses a real immediate viewport sized 480 wide but very tall, so
    /// every title in the table gets painted and checked, not just
    /// whichever ones happen to still be near the top.
    #[test]
    fn every_section_title_fits_at_the_minimum_width() {
        let ctx = egui::Context::default();
        let child_shapes =
            install_real_immediate_viewport_capturing_shapes(&ctx, egui::vec2(480.0, 20_000.0));

        let mut state = state_over_temp_dir();
        state.key_help_window = true;
        let mut theme_sync = ThemeSync::new();
        frame(&ctx, &mut state, &mut theme_sync);

        let shapes = child_shapes.borrow();
        let rects = collect_text_rects(&shapes);
        for title in key_help::KEY_HELP.iter().map(|s| s.title) {
            let (_, rect) = rects
                .iter()
                .find(|(t, _)| t == title)
                .unwrap_or_else(|| panic!("expected title {title:?} to be painted"));
            assert!(
                rect.right() <= 480.0 + 0.5,
                "title {title:?} ({rect:?}) overflows the 480-wide window"
            );
        }
    }

    /// F44.3: "keys pressed in it never reach another window" - F5, a
    /// panel-meaningful key (`Command::Copy`, F3.1), sent only to the
    /// Keyboard shortcuts viewport's own input must not open the main
    /// window's Copy confirm dialog. Needs the whole `CommanderApp` (not
    /// just `show_window` directly) since `handle_keyboard`/`dispatch` -
    /// the thing this proves F5 never reaches - live in `ui/mod.rs`, plus a
    /// real, separate immediate viewport (`install_real_immediate_viewport`
    /// would not do: it is scoped to this module's own tests, and more to
    /// the point the embedded fallback it falls back to under a plain
    /// `egui::Context::default()` shares the root's own `InputState`
    /// outright - see `settings_view::show_window`'s doc comment) so F5 can
    /// be delivered to the key-help viewport's `RawInput` specifically,
    /// never the root's - mirrors `ui/mod.rs::settings_viewport_isolation_
    /// tests::settings_viewport_arrow_and_delete_do_not_reach_the_main_panel`.
    #[test]
    fn f5_sent_only_to_the_key_help_viewport_does_not_open_the_copy_dialog() {
        use crate::ui::CommanderApp;

        let left_dir = tempfile::tempdir().expect("tempdir");
        let right_dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(left_dir.path().join("a.txt"), b"hello").expect("write");
        let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
        let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
        let mut state = AppState::new(left, right);
        let file_index = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "a.txt")
            .expect("a.txt should be a listed entry");
        state.left.cursor = file_index;
        state.key_help_window = true;
        let mut app = CommanderApp::new(state);

        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let next_child_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
        let renderer_events = Rc::clone(&next_child_events);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 560.0),
                )),
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .insert(ids.this, egui::ViewportInfo::default());
            input.events = renderer_events.borrow_mut().drain(..).collect();
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });

        // Warm-up pass: lets the key-help viewport register for real before
        // the next pass targets it with events.
        let root_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(root_input.clone(), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(app.state.dialog.is_none(), "sanity: no dialog open yet");

        *next_child_events.borrow_mut() = vec![egui::Event::Key {
            key: egui::Key::F5,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        // The root pass itself gets no events at all this frame.
        let mut out = ctx.run_ui(root_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.dialog.is_none(),
            "F5 sent only to the Keyboard shortcuts viewport must not open \
             the main window's Copy confirm dialog"
        );
        assert!(
            app.state.key_help_window,
            "the Keyboard shortcuts window should still be open"
        );
    }
}
