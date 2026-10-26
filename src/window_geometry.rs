//! F33: tracking the main window's geometry while the app runs
//! ([`GeometryTracker`]) and the title-bar-strip rectangle F33.7's
//! monitor check needs ([`PxRect`], [`title_bar_rect`]). Restoring the
//! geometry at startup (`startup_size`, `startup_position`, `startup_fix`,
//! `rect_on_any_monitor`) is T111's job, not this module's yet - see
//! docs/DESIGN.md section 5.18 "Window geometry (F33)".
//!
//! This module uses `egui` types (`GeometryTracker::observe` takes an
//! `egui::ViewportInfo`) but draws nothing - a pure logic module, the same
//! shape as `fs/volume.rs` is for F31.

use crate::settings::{NormalPlacement, WindowSettings};

/// A rectangle in physical pixels, used for F33.7's "does the saved
/// placement's title-bar strip touch a connected monitor" check. Plain
/// fields, not an `egui::Rect` (which is in points, not pixels, and uses
/// `f32`), since this is compared against monitor rectangles from the OS
/// (T111's `rect_on_any_monitor`, `MonitorFromRect`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Rounds `numerator / denominator` to the nearest integer, for nonnegative
/// `numerator` and positive `denominator` (`title_bar_rect`'s only two
/// divisions: `width * dpi / 96` and `32 * dpi / 96`, both always
/// nonnegative since `width` and `dpi` are `u32`). `numerator`'s
/// half-up-rounding offset is added with `saturating_add`: `numerator` may
/// already be `i64::MAX` from `title_bar_rect`'s own `saturating_mul` on a
/// pathological `NormalPlacement`, and a plain `+` would then overflow.
fn round_div_nonneg(numerator: i64, denominator: i64) -> i64 {
    numerator.saturating_add(denominator / 2) / denominator
}

/// Clamps `v` into `i32`'s range, saturating rather than wrapping or
/// panicking on overflow.
fn clamp_to_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// F33.7: the window's title-bar strip, in physical pixels - "from `x` to
/// `x + width x dpi / 96` and from `y` to `y + 32 x dpi / 96`". Computed in
/// `i64` (so `width * dpi` can never overflow before the division) and
/// clamped into `i32` only at the end, per 5.18's "Window geometry" rule.
/// `width * dpi` uses `saturating_mul`: every value that actually came from
/// `normal()` keeps `width` and `dpi` far too small to approach `i64::MAX`,
/// but `NormalPlacement`'s fields are public and can be built directly
/// (bypassing that check), so a pathological caller must saturate here
/// rather than overflow. `32 * dpi` has no such exposure - `dpi` alone,
/// `u32`-sized, times 32 still fits `i64` with room to spare - so it stays a
/// plain multiplication.
pub fn title_bar_rect(p: &NormalPlacement) -> PxRect {
    let left = p.x as i64;
    let top = p.y as i64;
    let width_term = round_div_nonneg((p.width as i64).saturating_mul(p.dpi as i64), 96);
    let height_term = round_div_nonneg(32 * p.dpi as i64, 96);
    PxRect {
        left: clamp_to_i32(left),
        top: clamp_to_i32(top),
        right: clamp_to_i32(left + width_term),
        bottom: clamp_to_i32(top + height_term),
    }
}

/// F33's in-run tracker: the last normal placement seen, and whether the
/// window was last seen maximized (while not minimized) - see
/// [`GeometryTracker::observe`]. `ui/mod.rs::CommanderApp` holds this as an
/// `Option`, installed at startup by `set_window_tracker` (T110) once the
/// loaded `WindowSettings` is known; with no tracker installed (every test
/// that doesn't call `set_window_tracker`, and every non-Windows build),
/// `on_exit` saves nothing (5.18 "Test seam").
pub struct GeometryTracker {
    current: WindowSettings,
}

impl GeometryTracker {
    /// Starts tracking from `loaded` (the `[window]` values read at
    /// startup): if the window is never seen in a normal placement during
    /// this run, `current()` still returns `loaded` unchanged (F33.1: "If
    /// the window was never in a normal placement during the run ... the
    /// values loaded at startup are kept").
    pub fn new(loaded: WindowSettings) -> Self {
        Self { current: loaded }
    }

    /// F33.1's tracking algorithm, run by `CommanderApp::frame` on pass 0 of
    /// every root frame with this frame's `egui::ViewportInfo` and
    /// `ctx.zoom_factor()` (5.18 "Window geometry (F33)"):
    /// 1. Minimized, fullscreen, or `maximized` unknown: change nothing.
    /// 2. Maximized: record `maximized = true`, keep the placement as-is.
    /// 3. Not maximized: record `maximized = false`, and - only when
    ///    `outer_rect`, `inner_rect` and `native_pixels_per_point` are all
    ///    known - compute a candidate placement and adopt it only if it
    ///    passes [`WindowSettings::normal`]'s F33.3 range check; otherwise
    ///    the previous placement is kept (`maximized` has already been set
    ///    either way).
    pub fn observe(&mut self, info: &egui::ViewportInfo, zoom_factor: f32) {
        if info.minimized == Some(true) || info.fullscreen == Some(true) {
            return;
        }
        let Some(maximized) = info.maximized else {
            return;
        };
        if maximized {
            self.current.maximized = true;
            return;
        }
        self.current.maximized = false;
        let (Some(outer), Some(inner), Some(native_ppp)) = (
            info.outer_rect,
            info.inner_rect,
            info.native_pixels_per_point,
        ) else {
            return;
        };
        let ppp = zoom_factor * native_ppp;
        let x = (outer.min.x * ppp).round() as i32;
        let y = (outer.min.y * ppp).round() as i32;
        let width = (inner.width() * zoom_factor).round() as u32;
        let height = (inner.height() * zoom_factor).round() as u32;
        let dpi = (native_ppp * 96.0).round() as u32;
        let candidate = WindowSettings {
            x: Some(x),
            y: Some(y),
            width: Some(width),
            height: Some(height),
            dpi: Some(dpi),
            maximized: false,
        };
        if candidate.normal().is_some() {
            self.current = candidate;
        }
    }

    /// The last normal placement seen (or `loaded`'s, if none was seen this
    /// run) plus the last-seen `maximized` state - what `on_exit` saves
    /// (F33.2).
    pub fn current(&self) -> WindowSettings {
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(x: i32, y: i32, width: u32, height: u32, dpi: u32) -> NormalPlacement {
        NormalPlacement {
            x,
            y,
            width,
            height,
            dpi,
        }
    }

    fn viewport_info(
        outer: egui::Rect,
        inner: egui::Rect,
        native_pixels_per_point: f32,
        maximized: Option<bool>,
    ) -> egui::ViewportInfo {
        egui::ViewportInfo {
            outer_rect: Some(outer),
            inner_rect: Some(inner),
            native_pixels_per_point: Some(native_pixels_per_point),
            maximized,
            minimized: Some(false),
            fullscreen: Some(false),
            ..Default::default()
        }
    }

    // ---- title_bar_rect ----------------------------------------------

    /// F33.7's own example: `x=3000, y=200, width=1200, height=800, dpi=96`
    /// gives the strip from (3000, 200) to (4200, 232).
    #[test]
    fn title_bar_rect_at_dpi_96() {
        let p = placement(3000, 200, 1200, 800, 96);
        assert_eq!(
            title_bar_rect(&p),
            PxRect {
                left: 3000,
                top: 200,
                right: 4200,
                bottom: 232,
            }
        );
    }

    /// At dpi 144 (150 %), both terms scale by 1.5.
    #[test]
    fn title_bar_rect_at_dpi_144() {
        let p = placement(800, 80, 1200, 800, 144);
        assert_eq!(
            title_bar_rect(&p),
            PxRect {
                left: 800,
                top: 80,
                right: 800 + 1800, // 1200 * 144 / 96 = 1800
                bottom: 80 + 48,   // 32 * 144 / 96 = 48
            }
        );
    }

    /// At `width=1002, dpi=120` neither division comes out exact: `width *
    /// dpi / 96` is `120240 / 96 = 1252.5`, which rounds up to 1253 (not
    /// 1252, what a floor-instead-of-round implementation would give), and
    /// `32 * dpi / 96` is `3840 / 96 = 40` exactly.
    #[test]
    fn title_bar_rect_rounds_half_up() {
        let p = placement(0, 0, 1002, 800, 120);
        assert_eq!(
            title_bar_rect(&p),
            PxRect {
                left: 0,
                top: 0,
                right: 1253, // 1002 * 120 / 96 = 1252.5, rounds up to 1253
                bottom: 40,  // 32 * 120 / 96 = 40
            }
        );
    }

    /// A `NormalPlacement` built directly (bypassing `normal()`'s range
    /// check) with `width` and `dpi` both near `u32::MAX` would overflow
    /// `i64` in a plain multiplication; `saturating_mul` keeps this from
    /// panicking (debug) or wrapping (release), saturating to a sensible
    /// (very large, clamped-into-`i32`) result instead.
    #[test]
    fn title_bar_rect_saturates_instead_of_overflowing_on_pathological_input() {
        let p = placement(0, 0, u32::MAX, 100, u32::MAX);
        let r = title_bar_rect(&p);
        assert_eq!(r.left, 0);
        assert_eq!(r.top, 0);
        assert_eq!(
            r.right,
            i32::MAX,
            "huge width * dpi must saturate, not panic"
        );
        assert!(r.bottom > 0);
    }

    /// `x`/`y` near `i32::MAX`/`i32::MIN` (within F33.3's normal() range,
    /// which this function does not itself enforce) still produce a result
    /// clamped into `i32`, rather than overflowing/panicking, once `width *
    /// dpi / 96` is added on.
    #[test]
    fn title_bar_rect_clamps_at_i32_edges() {
        let p = placement(i32::MAX - 10, i32::MIN + 10, 100_000, 100, 960);
        let r = title_bar_rect(&p);
        assert_eq!(r.left, i32::MAX - 10);
        assert_eq!(r.right, i32::MAX, "right must clamp rather than overflow");
        assert_eq!(r.top, i32::MIN + 10);
        assert_eq!(
            r.bottom,
            i32::MIN + 10 + 320,
            "bottom stays in range here (32 * 960 / 96 = 320)"
        );
    }

    // ---- observe: F33.9 headless examples -----------------------------

    /// F33.9 example 1: frame top-left (1000, 100) points, content 1264 x
    /// 800 points, scale 1.0, zoom 1.0.
    #[test]
    fn observe_example_1_scale_1_zoom_1() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        t.observe(&viewport_info(outer, inner, 1.0, Some(false)), 1.0);
        assert_eq!(
            t.current(),
            WindowSettings {
                x: Some(1000),
                y: Some(100),
                width: Some(1264),
                height: Some(800),
                dpi: Some(96),
                maximized: false,
            }
        );
    }

    /// F33.9 example 2: scale 1.5, frame top-left (800, 80) points, content
    /// 853.3 x 533.3 points.
    #[test]
    fn observe_example_2_scale_1_5() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(853.3, 533.3));
        let inner = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(853.3, 533.3));
        t.observe(&viewport_info(outer, inner, 1.5, Some(false)), 1.0);
        let got = t.current();
        assert_eq!(got.x, Some(1200));
        assert_eq!(got.y, Some(120));
        assert_eq!(got.width, Some(853));
        assert_eq!(got.height, Some(533));
        assert_eq!(got.dpi, Some(144));
        assert!(!got.maximized);
    }

    /// F33.9 example 3: zoom 1.25, scale 1.0, frame top-left (800, 80)
    /// points, content 1024 x 640 points.
    #[test]
    fn observe_example_3_zoom_1_25() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(1024.0, 672.0));
        let inner = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(1024.0, 640.0));
        t.observe(&viewport_info(outer, inner, 1.0, Some(false)), 1.25);
        assert_eq!(
            t.current(),
            WindowSettings {
                x: Some(1000),
                y: Some(100),
                width: Some(1280),
                height: Some(800),
                dpi: Some(96),
                maximized: false,
            }
        );
    }

    /// F33.9 example 4: normal as in example 1, then maximized on a later
    /// frame - the placement from example 1 is kept, with `maximized` now
    /// `true`.
    #[test]
    fn observe_example_4_normal_then_maximized_keeps_placement() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        t.observe(&viewport_info(outer, inner, 1.0, Some(false)), 1.0);

        // Later frames: maximized, with whatever rects a maximized window
        // happens to report - irrelevant, since step 2 never reads them.
        let max_outer = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1040.0));
        t.observe(&viewport_info(max_outer, max_outer, 1.0, Some(true)), 1.0);

        assert_eq!(
            t.current(),
            WindowSettings {
                x: Some(1000),
                y: Some(100),
                width: Some(1264),
                height: Some(800),
                dpi: Some(96),
                maximized: true,
            }
        );
    }

    /// F33.9 example 5: normal, then frames reported minimized with no
    /// rects - the state from before is kept untouched, `maximized`
    /// included.
    #[test]
    fn observe_example_5_minimized_with_no_rects_keeps_previous_state() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        t.observe(&viewport_info(outer, inner, 1.0, Some(false)), 1.0);
        let before = t.current();

        let minimized = egui::ViewportInfo {
            minimized: Some(true),
            ..Default::default()
        };
        t.observe(&minimized, 1.0);

        assert_eq!(t.current(), before);
    }

    /// F33.9 example 6: reported exactly as loaded at startup - nothing
    /// changes (so `on_exit`, elsewhere, would write nothing).
    #[test]
    fn observe_example_6_reported_exactly_as_loaded_changes_nothing() {
        let loaded = WindowSettings {
            x: Some(1000),
            y: Some(100),
            width: Some(1264),
            height: Some(800),
            dpi: Some(96),
            maximized: false,
        };
        let mut t = GeometryTracker::new(loaded);
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        t.observe(&viewport_info(outer, inner, 1.0, Some(false)), 1.0);
        assert_eq!(t.current(), loaded);
    }

    // ---- observe: step 1-3 cases ---------------------------------------

    /// Step 1: `minimized == Some(true)` changes nothing, even with full
    /// rects present.
    #[test]
    fn observe_step1_minimized_changes_nothing() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        let mut info = viewport_info(outer, inner, 1.0, Some(false));
        info.minimized = Some(true);
        t.observe(&info, 1.0);
        assert_eq!(t.current(), WindowSettings::default());
    }

    /// Step 1: `fullscreen == Some(true)` changes nothing.
    #[test]
    fn observe_step1_fullscreen_changes_nothing() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        let mut info = viewport_info(outer, inner, 1.0, Some(false));
        info.fullscreen = Some(true);
        t.observe(&info, 1.0);
        assert_eq!(t.current(), WindowSettings::default());
    }

    /// Step 1: `maximized == None` changes nothing.
    #[test]
    fn observe_step1_maximized_unknown_changes_nothing() {
        let mut t = GeometryTracker::new(WindowSettings::default());
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        let info = viewport_info(outer, inner, 1.0, None);
        t.observe(&info, 1.0);
        assert_eq!(t.current(), WindowSettings::default());
    }

    /// Step 3: not maximized, but one of the three rects is missing - the
    /// previous placement is kept, with `maximized` set to `false`.
    #[test]
    fn observe_step3_missing_rects_keeps_previous_placement() {
        let loaded = WindowSettings {
            x: Some(1000),
            y: Some(100),
            width: Some(1264),
            height: Some(800),
            dpi: Some(96),
            maximized: true,
        };
        let mut t = GeometryTracker::new(loaded);
        let info = egui::ViewportInfo {
            maximized: Some(false),
            minimized: Some(false),
            fullscreen: Some(false),
            outer_rect: None, // missing
            inner_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(100.0, 100.0),
            )),
            native_pixels_per_point: Some(1.0),
            ..Default::default()
        };
        t.observe(&info, 1.0);
        assert_eq!(
            t.current(),
            WindowSettings {
                maximized: false,
                ..loaded
            }
        );
    }

    /// Step 3: a result outside `normal()`'s validity (here, a width under
    /// 100) is not adopted - the previous placement is kept, `maximized`
    /// still set to `false`.
    #[test]
    fn observe_step3_result_outside_normal_keeps_previous_placement() {
        let loaded = WindowSettings {
            x: Some(1000),
            y: Some(100),
            width: Some(1264),
            height: Some(800),
            dpi: Some(96),
            maximized: true,
        };
        let mut t = GeometryTracker::new(loaded);
        let outer = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(50.0, 50.0));
        let inner = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(50.0, 50.0));
        t.observe(&viewport_info(outer, inner, 1.0, Some(false)), 1.0);
        assert_eq!(
            t.current(),
            WindowSettings {
                maximized: false,
                ..loaded
            }
        );
    }
}
