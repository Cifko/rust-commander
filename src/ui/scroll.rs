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

/// F37.10's Hex-mode sideways scroll (the compare window only, T158): the
/// mirror image of [`wheel_moves`]'s own `skip_shift` - the compare window
/// has no `ScrollArea` of its own to pick a Shift-held notch (or a native
/// horizontal delta) up the way the single-file viewer's Hex mode does
/// (`wheel_moves`'s own doc comment on `skip_shift`), so it needs an actual
/// column count instead. Collects this pass's `Event::MouseWheel` events
/// that are either Shift-held *or* already carry a non-zero `delta.x` (a
/// tilt wheel, a touchpad's own sideways swipe, or macOS, where Shift+wheel
/// can arrive as `delta.x` directly rather than `delta.y`) - every other
/// event is left alone, for a sibling `wheel_moves(.., skip_shift = false)`
/// call right after; since this function has already removed every such
/// event from `ctx`'s input by the time that runs, `skip_shift` does not
/// actually need to be `true` there any more, but passing it is harmless.
///
/// *Code review MAJOR, round 1:* egui 0.36.2 folds a Shift-held notch into
/// `delta.x + delta.y`, and its own `ScrollArea` scrolls *right* for a
/// *negative* combined delta - this function matched neither rule,
/// scrolling the opposite way from every other Windows app (including this
/// app's own single-file Hex viewer's `ScrollArea::horizontal()`) and
/// ignoring a native horizontal delta outright. Fixed: a Shift-held event
/// reads `-(delta.x + delta.y)`, and a non-Shift event with its own
/// `delta.x` is no longer dropped by the old Shift-only check.
///
/// *Code review MAJOR, round 2:* that first fix combined `delta.x +
/// delta.y` for *every* event with a nonzero `delta.x`, not just a Shift-
/// held one, and removed the whole event from `ctx`'s input outright. On
/// macOS/Linux, a touchpad reports a diagonal swipe as one `Point` event
/// with both components set (egui's own `wheel_state.rs` only folds them
/// together when the horizontal-scroll modifier is actually held) - a real
/// vertical swipe with any sideways drift at all would scroll sideways
/// instead of down, or not scroll vertically at all, since its own
/// `delta.y` never reached the sibling `wheel_moves` call below. Windows
/// users never saw this (`WM_MOUSEWHEEL`/`WM_MOUSEHWHEEL` arrive as separate
/// single-axis events there), but macOS/Linux are explicitly in scope.
/// Fixed again: only a Shift-held event still combines `delta.x +
/// delta.y`, fully consumed, exactly as `wheel_moves`'s own `skip_shift`
/// doc comment describes; a non-Shift event with a nonzero `delta.x` takes
/// *only* `delta.x` into columns, then has its own `delta.x` zeroed (via
/// `Vec::retain_mut`, not removed) so the event itself is left in `ctx`'s
/// input with just its own `delta.y` intact, for the sibling `wheel_moves`
/// call right after to still turn into vertical movement.
///
/// Per-unit rule, mirroring `wheel_moves` itself but read as columns instead
/// of rows: F37.10's own ±4 (code review MINOR, round 1: matching Left/
/// Right's own step, not `wheel_moves`'s unrelated 3-lines-per-notch) per
/// `Line` notch; a 16-column (`hex_rows::BYTES_PER_ROW`) jump per `Page`
/// notch, mirroring a `Page` notch moving one whole `page_rows` vertically;
/// `Point` divided by `glyph_width` (code review MINOR, round 1: a column is
/// one glyph *wide*, not one row *tall* - dividing by `row_height` ran the
/// touchpad case at roughly half its intended speed), accumulated in its own
/// `remainder`. Positive scrolls right (`ScrollRight`'s own direction,
/// `Compare::apply`'s own convention).
pub(crate) fn shift_wheel_columns(
    ctx: &egui::Context,
    glyph_width: f32,
    remainder: &mut f32,
) -> i64 {
    if ctx.current_pass_index() != 0 {
        return 0;
    }
    ctx.input_mut(|input| {
        let mut total = 0i64;
        input.events.retain_mut(|event| {
            let egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if modifiers.shift {
                // The standard horizontal-scroll modifier: both axes
                // combine, and the event is fully consumed (nothing left
                // for `wheel_moves` to turn into vertical movement).
                let combined = delta.x + delta.y;
                total += column_delta(*unit, combined, glyph_width, remainder);
                false
            } else if delta.x != 0.0 {
                // A native horizontal delta with no Shift held (a tilt
                // wheel, a touchpad's own sideways swipe, possibly
                // alongside a real vertical swipe's own `delta.y`) - only
                // its own `delta.x` counts as columns; `delta.y` is left
                // untouched for `wheel_moves`.
                total += column_delta(*unit, delta.x, glyph_width, remainder);
                delta.x = 0.0;
                true
            } else {
                true
            }
        });
        total
    })
}

/// [`shift_wheel_columns`]'s own per-unit arithmetic, shared by its Shift-
/// held (`delta.x + delta.y`) and native-horizontal (`delta.x` alone)
/// cases.
fn column_delta(
    unit: egui::MouseWheelUnit,
    combined: f32,
    glyph_width: f32,
    remainder: &mut f32,
) -> i64 {
    match unit {
        egui::MouseWheelUnit::Line => (-combined * 4.0).round() as i64,
        egui::MouseWheelUnit::Page => -(combined.round() as i64) * 16,
        egui::MouseWheelUnit::Point => {
            let t = -combined / glyph_width.max(1.0) + *remainder;
            let whole = t.trunc();
            *remainder = t - whole;
            whole as i64
        }
    }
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

    /// T158 (F37.10): `shift_wheel_columns` turns a Shift-held `Line`-unit
    /// notch into F37.10's own ±4 columns (code review MINOR, round 1: not
    /// `wheel_moves`'s unrelated 3-lines-per-notch), and leaves a plain
    /// (non-Shift, no `delta.x`) event alone for a sibling `wheel_moves`
    /// call to still turn into vertical movement.
    #[test]
    fn shift_wheel_columns_reads_only_shift_or_horizontal_events() {
        let mut remainder = 0.0f32;
        let shift_event = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::SHIFT,
        };
        let plain_event = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };

        let mut columns = 0i64;
        let mut vertical = Vec::new();
        let mut vertical_remainder = 0.0f32;
        with_events(vec![shift_event, plain_event], |ctx| {
            columns = shift_wheel_columns(ctx, 20.0, &mut remainder);
            vertical = wheel_moves(ctx, 20.0, &mut vertical_remainder, false);
        });
        assert_eq!(
            columns, -4,
            "one Shift-held Line notch (wheel up) is -4 columns"
        );
        assert_eq!(
            vertical,
            vec![WheelMove::Lines(-3)],
            "the plain event must still reach wheel_moves untouched"
        );
    }

    /// Code review MAJOR, round 1: egui folds a Shift-held notch into
    /// `delta.x + delta.y`, and its own `ScrollArea` scrolls *right* for a
    /// *negative* combined delta (`offset[d] -= scroll_delta`,
    /// `scroll_area.rs`) - matching "every other Windows app", including
    /// this app's own single-file Hex viewer. "Wheel down" is a negative
    /// `delta.y` (this codebase's own convention, `wheel_moves`'s doc
    /// comment: "a negative Y delta reveals content further down"), so a
    /// Shift-held wheel-down notch must give a *positive* (rightward)
    /// column count.
    #[test]
    fn shift_held_wheel_down_scrolls_right_not_left() {
        let mut remainder = 0.0f32;
        let shift_wheel_down = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::SHIFT,
        };
        let mut columns = 0i64;
        with_events(vec![shift_wheel_down], |ctx| {
            columns = shift_wheel_columns(ctx, 20.0, &mut remainder);
        });
        assert_eq!(
            columns, 4,
            "Shift+wheel down must scroll right (a positive column count)"
        );
    }

    /// Code review MAJOR, round 1: a native horizontal delta (a tilt wheel,
    /// a touchpad's own sideways swipe) must move the sideways scroll too,
    /// with no Shift held at all - the previous version only ever read
    /// `delta.y`, ignoring `delta.x` outright.
    #[test]
    fn a_pure_delta_x_event_with_no_shift_also_scrolls() {
        let mut remainder = 0.0f32;
        let tilt_wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(-1.0, 0.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        let mut columns = 0i64;
        let mut vertical = Vec::new();
        let mut vertical_remainder = 0.0f32;
        with_events(vec![tilt_wheel], |ctx| {
            columns = shift_wheel_columns(ctx, 20.0, &mut remainder);
            vertical = wheel_moves(ctx, 20.0, &mut vertical_remainder, false);
        });
        assert_eq!(
            columns, 4,
            "a pure delta.x notch must still move the sideways offset"
        );
        // Code review MAJOR, round 2: the event itself is kept (`delta.x`
        // zeroed in place, not removed), so `wheel_moves` still sees it -
        // with its own, untouched `delta.y` of 0, that is a real but
        // no-op `Lines(0)`, not an absent event entirely.
        assert_eq!(
            vertical,
            vec![WheelMove::Lines(0)],
            "the event must stay in the input, with only delta.x consumed, got {vertical:?}"
        );
    }

    /// Code review MAJOR, round 2: a diagonal touchpad swipe (one `Point`
    /// event with both axes set, as macOS/Linux report it - egui's own
    /// `wheel_state.rs` only folds `delta.x + delta.y` together when the
    /// horizontal-scroll modifier, Shift, is actually held) must still
    /// scroll vertically from its own `delta.y`, not get swallowed
    /// entirely or turned into sideways-only movement just because it also
    /// carries some sideways drift.
    #[test]
    fn a_diagonal_point_event_with_no_shift_still_scrolls_vertically() {
        let mut h_remainder = 0.0f32;
        let mut v_remainder = 0.0f32;
        let diagonal_swipe = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.5, -40.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        let mut vertical = Vec::new();
        with_events(vec![diagonal_swipe], |ctx| {
            let _ = shift_wheel_columns(ctx, 20.0, &mut h_remainder);
            vertical = wheel_moves(ctx, 20.0, &mut v_remainder, false);
        });
        assert_eq!(
            vertical,
            vec![WheelMove::Lines(-2)],
            "a vertical swipe with sideways drift must still scroll down, got {vertical:?}"
        );
    }

    /// Code review MINOR, round 1: `Point`-unit sideways scrolling divides
    /// by the glyph width (one column's own width), not a row's height -
    /// confirmed here against a glyph width narrower than the row height
    /// passed in, which the old (wrong) divisor would have made scroll at
    /// roughly half speed instead.
    #[test]
    fn point_unit_sideways_scroll_divides_by_glyph_width_not_row_height() {
        let glyph_width = 8.0f32;
        let mut remainder = 0.0f32;
        let point_event = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 16.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::SHIFT,
        };
        let mut columns = 0i64;
        with_events(vec![point_event], |ctx| {
            columns = shift_wheel_columns(ctx, glyph_width, &mut remainder);
        });
        // 16px of delta over an 8px-wide glyph is exactly 2 columns (sign
        // aside - `shift_held_wheel_down_scrolls_right_not_left` already
        // covers the sign itself); dividing by a (wrong) row height like
        // 20px instead would have given 0, truncated away entirely.
        assert_eq!(
            columns.unsigned_abs(),
            2,
            "16px / 8px-wide glyphs must be 2 columns, got {columns}"
        );
    }
}
