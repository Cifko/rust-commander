//! Shared, mode-agnostic scroll-bar painting/interaction and mouse-wheel
//! arithmetic (T152, F37) factored out of `ui/viewer_view.rs`'s own former
//! `show_text_scrollbar`/`apply_viewer_wheel`, unchanged, so the new
//! file-compare window (F37, T152-T159) can reuse the exact same painting,
//! interaction and arithmetic without duplicating it. This move changes no
//! behaviour of the viewer itself: `viewer_view.rs`'s own two functions are
//! now thin wrappers that map [`byte_scroll_bar`]'s [`ScrollBarAction`] onto
//! `Viewer::scroll_to_fraction`/`Viewer::apply`, and turn each of
//! [`wheel_moves`]'s [`WheelMove`]s into that many repeated `Viewer::apply`
//! calls.
//!
//! Neither function here knows anything about `Viewer`, bytes, lines or
//! rows - [`byte_scroll_bar`] only ever computes a fraction of a track or a
//! page step, and [`wheel_moves`] only ever turns wheel events into signed
//! line/page counts; turning either into an actual scroll position is left
//! entirely to the caller, which is exactly what lets the compare window
//! (T155-T159) reuse them over its own, synced pair-of-files position
//! instead of a single `Viewer::top`.

use eframe::egui;

use super::palette::{blend_towards, Palette, CONTROL_RADIUS};

/// What a drag or click on [`byte_scroll_bar`] asks its caller to do - the
/// bar itself never moves anything, since what a fraction or a page step
/// actually means depends on what is being scrolled (a single `Viewer::top`
/// today; a synced pair of them for the compare window, F37).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScrollBarAction {
    /// Drag the thumb to this fraction (0.0-1.0) of the scrollable range.
    DragTo(f64),
    /// A click on the track above the thumb.
    PageUp,
    /// A click on the track below the thumb.
    PageDown,
}

/// F36.5's custom-painted scroll bar (Q171: egui's own `ScrollArea` measures
/// content in `f32` points, too imprecise for a multi-GB file's position),
/// moved, unchanged, out of `viewer_view.rs`'s own former
/// `show_text_scrollbar` (T152, F37). The thumb's top is at `top_frac` of
/// the track and its height is `max(16px, shown_frac * track_height)`.
/// `nothing_to_scroll` hides both the track and the thumb entirely (matching
/// how egui's own `ScrollArea` hides its bar when nothing scrolls) without
/// otherwise changing the reserved strip. `id` keys both the interactive
/// response and the drag's own grab-offset memory, so a caller that needs
/// `show_text_content`'s exact existing id
/// (`ui.id().with(("viewer_scrollbar", viewer.id))`) keeps getting it
/// unchanged.
///
/// Returns `Some(ScrollBarAction::DragTo(f))` while being dragged (`f`
/// already accounts for where on the thumb the drag grabbed it - T132 fix
/// round 2 item B's own fix, moved unchanged), `Some(PageUp)`/`Some(PageDown)`
/// for a plain click on the track above or below the thumb, or `None`
/// otherwise - in particular a click (press+release with no movement) on
/// the thumb itself, which must leave the scroll position untouched (T132
/// fix round 2 item B, its own literal ask).
pub(crate) fn byte_scroll_bar(
    ui: &egui::Ui,
    id: egui::Id,
    bar_rect: egui::Rect,
    top_frac: f64,
    shown_frac: f64,
    nothing_to_scroll: bool,
    palette: &Palette,
) -> Option<ScrollBarAction> {
    let response = ui.interact(bar_rect, id, egui::Sense::click_and_drag());

    let track_top = bar_rect.top();
    let track_height = bar_rect.height().max(1.0);
    let min_thumb = 16.0_f32;
    let thumb_height = ((shown_frac as f32) * track_height)
        .max(min_thumb)
        .min(track_height);
    let thumb_top =
        (track_top + (top_frac as f32) * track_height).min(bar_rect.bottom() - thumb_height);
    let thumb_rect = egui::Rect::from_min_size(
        egui::pos2(bar_rect.left(), thumb_top),
        egui::vec2(bar_rect.width(), thumb_height),
    );

    if !nothing_to_scroll {
        ui.painter().rect_filled(bar_rect, 0.0, palette.background);
        let active_thumb = blend_towards(palette.muted_text, palette.text, 0.3);
        let thumb_color =
            if response.dragged() || response.is_pointer_button_down_on() || response.hovered() {
                active_thumb
            } else {
                palette.muted_text
            };
        ui.painter()
            .rect_filled(thumb_rect, CONTROL_RADIUS as f32, thumb_color);
    }

    let grab_offset_id = id.with("grab_offset");
    if response.drag_started() {
        // The *original* press position, not `interact_pointer_pos()`'s
        // current one - by the frame a drag is first confirmed, the
        // pointer has typically already moved a few points away from where
        // it was actually pressed (egui's own click-vs-drag distance
        // threshold needs some movement before it can tell the two apart),
        // which for a thumb this thin could already have slipped the
        // pointer's *current* position outside it even though the press
        // itself landed squarely inside.
        if let Some(pos) = ui.ctx().input(|i| i.pointer.press_origin()) {
            let grab = if thumb_rect.contains(pos) {
                pos.y - thumb_rect.top()
            } else {
                thumb_height / 2.0
            };
            ui.data_mut(|data| data.insert_temp(grab_offset_id, grab));
        }
    }

    if response.dragged() {
        let pos = response.interact_pointer_pos()?;
        let grab = ui
            .data(|data| data.get_temp::<f32>(grab_offset_id))
            .unwrap_or(thumb_height / 2.0);
        let f = ((pos.y - grab - track_top) / track_height).clamp(0.0, 1.0);
        Some(ScrollBarAction::DragTo(f as f64))
    } else if response.clicked() {
        let pos = response.interact_pointer_pos()?;
        if pos.y < thumb_rect.top() {
            Some(ScrollBarAction::PageUp)
        } else if pos.y > thumb_rect.bottom() {
            Some(ScrollBarAction::PageDown)
        } else {
            None
        }
    } else {
        None
    }
}

/// A single mouse-wheel notch's effect, mode-agnostic (T152, F37): a
/// positive value moves up, a negative one moves down - matching how
/// `viewer_view.rs`'s own former `apply_viewer_wheel` read the sign of its
/// own `steps` before splitting it into a `LineUp`/`LineDown` (or
/// `PageUp`/`PageDown`) action applied that many times. Turning this into an
/// actual movement (what "up" means for a given `Viewer`/mode, or the
/// compare window's synced position, F37) is left entirely to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WheelMove {
    /// Move by this many single lines/rows.
    Lines(i64),
    /// Move by this many whole pages.
    Pages(i64),
}

/// Collects this pass's `Event::MouseWheel` events and turns each into a
/// [`WheelMove`], moved, unchanged, out of `viewer_view.rs`'s own former
/// `apply_viewer_wheel` (T152, F37): a `Line`-unit notch is 3 lines
/// (`(delta.y * 3.0).round()`); a `Page`-unit notch is one whole-page
/// `WheelMove::Pages` step (not multiplied-out single-line steps, since a
/// page move already covers a whole page's worth of lines on its own); a
/// `Point`-unit delta accumulates `delta.y / row_height` into `*remainder`
/// across calls - kept in the caller's own state between calls, exactly how
/// `Viewer::wheel_remainder` carried it before this move - so a stream of
/// small deltas (a touchpad, a high-resolution mouse) still eventually
/// scrolls. A positive `delta.y` scrolls up, matching egui's own convention
/// where a negative Y delta reveals content further down
/// (`ui/queue_view.rs::scroll_down_events`'s own doc comment).
///
/// Every `Event::MouseWheel` in `ctx`'s current input is consumed (removed
/// from `ctx.input_mut(..).events`, so no other reader sees it again this
/// pass) - but only on the first pass of a frame (`ctx.current_pass_index()
/// == 0`, DESIGN.md 5.4 "Repeat passes (F13.4)"); on any later pass this
/// returns an empty list without touching the input at all, so a repeat
/// pass (e.g. a theme change) never scrolls the same wheel delta twice.
///
/// `skip_shift` is the T133 fix round 2 (ux-reviewer MAJOR) Hex-mode
/// exception, moved unchanged: when set, any event whose modifiers include
/// Shift - the standard way to reach a horizontal `ScrollArea` in a narrow
/// window - is dropped entirely rather than turned into a `WheelMove`, so
/// reaching for a sideways column no longer also scrambles which row is on
/// screen.
pub(crate) fn wheel_moves(
    ctx: &egui::Context,
    row_height: f32,
    remainder: &mut f32,
    skip_shift: bool,
) -> Vec<WheelMove> {
    if ctx.current_pass_index() != 0 {
        return Vec::new();
    }
    let events: Vec<(egui::MouseWheelUnit, egui::Vec2, egui::Modifiers)> = ctx.input_mut(|input| {
        let mut collected = Vec::new();
        input.events.retain(|event| {
            if let egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } = event
            {
                collected.push((*unit, *delta, *modifiers));
                return false;
            }
            true
        });
        collected
    });

    let mut moves = Vec::new();
    for (unit, delta, modifiers) in events {
        if skip_shift && modifiers.shift {
            // T133 fix round 2 (ux-reviewer MAJOR): see this function's own
            // doc comment for why - the sideways scroll this leaves alone
            // is unaffected either way, since egui reads it from its own
            // pre-processed `smooth_scroll_delta`, computed from this very
            // event before this function's own `input_mut` call above ever
            // runs.
            continue;
        }
        match unit {
            egui::MouseWheelUnit::Line => {
                moves.push(WheelMove::Lines((delta.y * 3.0).round() as i64));
            }
            egui::MouseWheelUnit::Page => {
                moves.push(WheelMove::Pages(delta.y.round() as i64));
            }
            egui::MouseWheelUnit::Point => {
                let total = delta.y / row_height.max(1.0) + *remainder;
                let whole = total.trunc();
                *remainder = total - whole;
                moves.push(WheelMove::Lines(whole as i64));
            }
        }
    }
    moves
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walks a frame's painted shapes for every `Shape::Rect`'s rect/fill
    /// pair, unwrapping `Shape::Vec` nests - the same small helper
    /// `viewer_view.rs`'s/`queue_view.rs`'s own test modules each keep their
    /// own copy of, used here to find [`byte_scroll_bar`]'s own painted
    /// thumb without hardcoding the strip's internal layout math.
    fn rect_fills(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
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

    /// T152 follow-up (tester, mutation testing): [`byte_scroll_bar`]'s own
    /// 16px minimum-thumb-size floor, pinned down against a fixed expected
    /// pixel value rather than one derived from the painted output -
    /// `viewer_view.rs`'s own scrollbar tests all measure the *actual*
    /// painted rect and compare derived expectations against it, so they
    /// pass unchanged no matter what the floor's own literal is, which a
    /// manual mutation of it (16.0 -> 8.0) confirmed slips past every other
    /// test in the suite. A 200px track with `shown_frac = 0.05` would
    /// naturally be `0.05 * 200.0 == 10.0`px without the floor - worked out
    /// by hand to sit comfortably under 16px, so this is clearly exercising
    /// the floor itself, not incidentally passing at some other height.
    #[test]
    fn thumb_height_floors_at_sixteen_pixels_when_naturally_smaller() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let bar_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(8.0, 200.0));
        let id = egui::Id::new("test_scrollbar_floor");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let action = byte_scroll_bar(ui, id, bar_rect, 0.0, 0.05, false, &palette);
            assert_eq!(action, None, "no click/drag happened, sanity");
        });
        out.textures_delta.clear();

        let thumb_height = rect_fills(&out.shapes)
            .into_iter()
            .find(|(_, fill)| *fill == palette.muted_text)
            .map(|(rect, _)| rect.height())
            .expect("the resting thumb must be painted");

        assert_eq!(
            thumb_height, 16.0,
            "0.05 * 200.0 == 10.0px naturally, under the 16px floor; got {thumb_height}"
        );
    }

    fn wheel_event(unit: egui::MouseWheelUnit, delta_y: f32) -> egui::Event {
        egui::Event::MouseWheel {
            unit,
            delta: egui::vec2(0.0, delta_y),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Runs `f` inside one headless pass (the project's "headless UI"
    /// pattern, `egui::Context::run_ui` with a synthetic `RawInput` - no
    /// real window) so [`wheel_moves`]'s own `ctx.input_mut`/
    /// `ctx.current_pass_index` calls have a real pass to read.
    fn with_events(events: Vec<egui::Event>, f: impl FnOnce(&egui::Context)) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut f = Some(f);
        let mut out = ctx.run_ui(input, |ui| {
            if let Some(f) = f.take() {
                f(ui.ctx());
            }
        });
        out.textures_delta.clear();
    }

    /// A `Line`-unit notch of `1.0` gives `Lines(3)` - 3 lines per notch.
    #[test]
    fn line_unit_one_notch_gives_three_lines() {
        let mut moves = Vec::new();
        let mut remainder = 0.0f32;
        with_events(vec![wheel_event(egui::MouseWheelUnit::Line, 1.0)], |ctx| {
            moves = wheel_moves(ctx, 20.0, &mut remainder, false)
        });
        assert_eq!(moves, vec![WheelMove::Lines(3)]);
    }

    /// A `Page`-unit notch of `-1.0` gives `Pages(-1)` - one whole page, not
    /// multiplied-out single-line steps.
    #[test]
    fn page_unit_one_notch_gives_one_page() {
        let mut moves = Vec::new();
        let mut remainder = 0.0f32;
        with_events(vec![wheel_event(egui::MouseWheelUnit::Page, -1.0)], |ctx| {
            moves = wheel_moves(ctx, 20.0, &mut remainder, false)
        });
        assert_eq!(moves, vec![WheelMove::Pages(-1)]);
    }

    /// `Point`-unit deltas accumulate in `*remainder` across separate calls:
    /// two notches each 0.6 of a 10px row (under one whole line alone) add
    /// up to 1.2 rows, crossing the whole-line threshold on the second call
    /// only, with -0.2 left over.
    #[test]
    fn point_unit_keeps_its_remainder_across_calls() {
        let row_height = 10.0f32;
        let mut remainder = 0.0f32;

        let mut first = Vec::new();
        with_events(
            vec![wheel_event(egui::MouseWheelUnit::Point, -6.0)],
            |ctx| first = wheel_moves(ctx, row_height, &mut remainder, false),
        );
        assert_eq!(
            first,
            vec![WheelMove::Lines(0)],
            "0.6 of a row alone must not be enough to scroll a whole line"
        );
        assert!(
            (remainder - (-0.6)).abs() < 1e-4,
            "the fractional 0.6-of-a-row delta must be carried over, got {remainder}"
        );

        let mut second = Vec::new();
        with_events(
            vec![wheel_event(egui::MouseWheelUnit::Point, -6.0)],
            |ctx| second = wheel_moves(ctx, row_height, &mut remainder, false),
        );
        assert_eq!(
            second,
            vec![WheelMove::Lines(-1)],
            "1.2 rows must cross the whole-line threshold the second call"
        );
        assert!(
            (remainder - (-0.2)).abs() < 1e-4,
            "1.2 rows trunc to 1 whole line, leaving -0.2 over, got {remainder}"
        );
    }

    /// `skip_shift` drops a Shift-modified event entirely, rather than
    /// turning it into a `WheelMove` (T133 fix round 2, moved unchanged).
    #[test]
    fn skip_shift_drops_shift_modified_events() {
        let mut moves = Vec::new();
        let mut remainder = 0.0f32;
        let shift_event = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::SHIFT,
        };
        with_events(vec![shift_event], |ctx| {
            moves = wheel_moves(ctx, 20.0, &mut remainder, true)
        });
        assert!(
            moves.is_empty(),
            "a Shift-modified event must be dropped when skip_shift is set, got {moves:?}"
        );
    }
}
