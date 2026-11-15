//! F33: tracking the main window's geometry while the app runs
//! ([`GeometryTracker`]), the title-bar-strip rectangle F33.7's monitor
//! check needs ([`PxRect`], [`title_bar_rect`]), and restoring the geometry
//! at startup ([`startup_size_raw`], [`fallback_size_clamp`],
//! [`narrow_inner_size`], [`startup_position`], [`startup_fix`],
//! [`rect_on_any_monitor`], T111, and [`primary_monitor_work_area`], T116) -
//! see docs/DESIGN.md section 5.18 "Window geometry (F33)". T117 (Finding
//! 26) adds [`should_cloak_at_creation`] (the pure "does this window need
//! the DWM-cloak workaround" decision) and [`set_window_cloaked`] (the Win32
//! FFI that applies it) - `main.rs` and `ui/mod.rs` call both to keep
//! `startup_fix`'s cloak-and-maximize cycle invisible without the
//! foreground-focus regression a `ViewportCommand::Visible` hide/show
//! bracket caused. T125 (UX review Finding 34) widens that cycle to every
//! saved-maximized launch, on-screen or off: `main.rs` no longer requests
//! `NativeOptions.viewport.maximized` up front at all (doing so made
//! winit's own window-creation code visibly show/hide/show the window
//! before the GPU device even existed), so [`startup_fix`] now does the
//! actual maximizing itself, with a first-frame `Maximized(true)` command,
//! kept invisible by the same DWM cloak T117 built. T121 (UX review Finding
//! 30, code reviewer CHANGES_REQUESTED on the first pass) adds
//! [`FIRST_RUN_DEFAULT_SIZE`]/
//! [`startup_size`] (the first-run default size itself) and
//! [`first_run_size_clamp`]/[`first_run_position`] (narrowing that default,
//! and placing it, to the primary monitor's work area on a true first run -
//! the same job [`fallback_size_clamp`]/[`startup_position`] already do for
//! the "saved placement, but its monitor is gone" case).
//!
//! This module uses `egui` types (`GeometryTracker::observe` takes an
//! `egui::ViewportInfo`, and the startup functions take/return
//! `egui::Vec2`/`Pos2`/`ViewportCommand`) but draws nothing - a pure logic
//! module, the same shape as `fs/volume.rs` is for F31.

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

/// F33.6/F33.7 (5.18 "Monitor check (Windows)"): a monitor's work area (its
/// full rectangle minus any taskbar, in physical pixels) together with its
/// own DPI - [`primary_monitor_work_area`]'s return type, and both
/// [`fallback_size_clamp`]'s and [`startup_position`]'s `fallback_work_area`
/// parameter's, so a test can supply a recording/fixed closure the same way
/// `on_screen` already lets tests stand in for [`rect_on_any_monitor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorWorkArea {
    pub rect: PxRect,
    pub dpi: u32,
}

/// F33.4 (5.18 "Window geometry"): `saved`'s normal placement mapped to a
/// requested content size, in points - set directly on
/// `NativeOptions.viewport.inner_size` in `main.rs`, **before** `run_native`
/// is called (points equal logical pixels at startup, when `zoom_factor` is
/// still 1.0). `None` with no usable normal placement (F33.3) - the caller
/// never leaves `NativeOptions.viewport.inner_size` unset in that case,
/// though: `main.rs` assigns [`startup_size`]'s result (which falls back to
/// [`FIRST_RUN_DEFAULT_SIZE`] there) to it, not this function's own return
/// value.
///
/// T116 MAJOR 1 (code reviewer, re-review of T116): this must stay a plain,
/// *unclamped* mapping and must stay set upfront on `NativeOptions` itself,
/// not folded into `main.rs`'s `window_builder` hook the way
/// [`fallback_size_clamp`] below is - eframe's own `viewport_builder`
/// (`native/epi_integration.rs`) clamps whatever `NativeOptions.viewport.
/// inner_size` already holds to the largest connected monitor's *full* size
/// (taskbar included) **before** it ever calls the `window_builder` hook,
/// and that clamped value is what the hook's `b.inner_size` then starts
/// from. An earlier version of this fix set the size entirely from inside
/// the hook instead, which skipped that upfront eframe clamp altogether: in
/// the ordinary (on-screen, ordinary-sized) case this made no difference,
/// but an oversized saved size with its title-bar strip still on-screen
/// (e.g. saved at 3800x2000 on a monitor since swapped for a 1920x1080 one)
/// then went to winit completely unclamped - which on Windows, per the code
/// reviewer's own check of eframe's source and comments, "does not appear
/// at all" rather than merely opening too large. Calling this here needs no
/// Win32 monitor query (just `saved.normal()`), so, unlike
/// [`fallback_size_clamp`]/[`startup_position`]'s Win32 calls below, it is
/// safe to do before the event loop even exists.
///
/// This crate's own tests can only cover this half - that the value handed
/// to `NativeOptions.viewport.inner_size` is exactly the saved size,
/// unclamped (see this function's own unit tests below). The other half -
/// that eframe's own upfront pass then actually clamps it to the largest
/// connected monitor - lives in the `eframe`/`winit` crates, not here, and
/// is not something a unit test in this crate can exercise without a real
/// event loop and a real window (which nothing else in this project's test
/// suite does either); `main.rs`'s own comment at the call site records why
/// this ordering matters.
pub fn startup_size_raw(saved: &WindowSettings) -> Option<egui::Vec2> {
    let p = saved.normal()?;
    Some(egui::vec2(p.width as f32, p.height as f32))
}

/// F33.3/T121 (UX review Finding 30): the fixed logical default requested
/// when there is no usable saved placement at all (first run, or an invalid
/// `[window]` table). Left unused, `NativeOptions.viewport.inner_size` stays
/// unset in that case and winit's own default applies instead: 800x600
/// *physical* pixels, about 533x400 logical pixels at 150% scaling - too
/// small for `ui/panel_view.rs` to show a file's name (every row's name
/// collapses to `…`) or the Date column at all, which is what Finding 30's
/// own live repro (a fresh settings folder on a 150%-scaled machine) found.
/// 1000x650 comfortably clears both: well above `ui::min_inner_size_floor`'s
/// own measured width floor (Finding 27/29's "below about 630 logical px"
/// overflow regime) with headroom to spare for a first screen that actually
/// shows names and dates, and tall enough for a handful of rows plus the
/// status bar.
pub const FIRST_RUN_DEFAULT_SIZE: egui::Vec2 = egui::vec2(1000.0, 650.0);

/// F33.3/T121: the size to request on `NativeOptions.viewport.inner_size`
/// in `main.rs` - the same place and timing as [`startup_size_raw`] (so
/// eframe's own upfront largest-connected-monitor clamp still runs on it
/// either way, see that function's own doc comment for why that ordering
/// matters). [`startup_size_raw`]'s saved size when there is a usable saved
/// placement (F33.3), [`FIRST_RUN_DEFAULT_SIZE`] otherwise - unlike
/// `startup_size_raw`, this never returns `None`, so the request is never
/// left to winit's own smaller default.
pub fn startup_size(saved: &WindowSettings) -> egui::Vec2 {
    startup_size_raw(saved).unwrap_or(FIRST_RUN_DEFAULT_SIZE)
}

/// F33.7/T116 (5.18 "Window geometry"): the window-size **cap**, in points,
/// to apply from inside `main.rs`'s `window_builder` hook by *narrowing*
/// whatever `ViewportBuilder::inner_size` eframe's own upfront pass already
/// put there (on [`startup_size`]'s request): `b.inner_size =
/// b.inner_size.map(|s| s.min(cap))`. `None` whenever that narrowing must be
/// a **true no-op** rather than merely a cap that happens not to bind
/// (T116 MAJOR 1, code reviewer):
/// - no usable normal placement (F33.3) - nothing to narrow;
/// - the saved placement's title-bar strip touches a connected monitor
///   (`on_screen`, the same F33.7 check `startup_position` makes -
///   `rect_on_any_monitor` for real, a recording/fixed closure in tests):
///   F33.7's fallback clamp is deliberately scoped to the "monitor is gone"
///   case only, matching Finding 25's own proposed fix ("when clamping the
///   saved size to a monitor in this fallback path") - the on-screen case's
///   size is left exactly as eframe's own upfront largest-monitor clamp
///   already produced it;
/// - no monitor info to clamp against (`fallback_work_area()` returns
///   `None`), the same "fail open" shape as every other F33 monitor check.
///
/// Otherwise (the saved placement's strip touches no connected monitor,
/// F33.7's "monitor is gone" fallback, and `fallback_work_area()` returns
/// `Some(MonitorWorkArea { rect, dpi })`): before this fix, in that fallback
/// case the saved size was requested as-is and left to eframe's own
/// built-in clamp, which limits it to the *whole* monitor it lands on,
/// taskbar included - so a saved size taller than the monitor's usable area
/// could still open with its bottom edge (including the status bar) below
/// the taskbar, unreachable until the user resized or moved the window
/// themselves. The cap returned here is `rect`'s own width in logical
/// pixels at `dpi` (`(rect.right - rect.left) * 96 / dpi`), minus
/// `2 * SIDE_BORDER_LOGICAL`, for `x`, and that same work-area height *minus
/// 32 logical pixels* for `y` (the window's frame - the same constant
/// `title_bar_rect` already uses for F33.7's own strip, and, unlike that
/// physical-pixel formula, a plain `32` here since a title bar's *logical*
/// height does not change with the monitor's scale). T116 review (code
/// reviewer, MINOR 1): winit's requested position is the window's *outer*
/// corner, not its content's, so a width cap at the work area's full size
/// with nothing subtracted - placed at the work area's own left edge, per
/// [`startup_position`]'s own fallback - still let the content's right edge
/// (and the window's own invisible resize border past it) land
/// `SIDE_BORDER_LOGICAL` logical pixels past the work area whenever the
/// saved width was at least the work-area width; subtracting
/// `2 * SIDE_BORDER_LOGICAL` (one allowance per side) from the width cap
/// keeps the whole window, border included, inside the work area. Both
/// floors are 100 logical pixels, [`crate::settings::WindowSettings::
/// normal`]'s own minimum, so a degenerate (near-zero) work area never
/// produces a degenerate cap.
pub fn fallback_size_clamp(
    saved: &WindowSettings,
    on_screen: &dyn Fn(PxRect) -> bool,
    fallback_work_area: &dyn Fn() -> Option<MonitorWorkArea>,
) -> Option<egui::Vec2> {
    let p = saved.normal()?;
    if on_screen(title_bar_rect(&p)) {
        return None;
    }
    let wa = fallback_work_area()?;
    Some(work_area_size_cap(&wa))
}

/// The formula [`fallback_size_clamp`]'s off-screen fallback and
/// [`first_run_size_clamp`]'s first-run case both narrow a requested size
/// down to (T121 review, code reviewer: factored out so the two call sites
/// share one formula instead of a copy each): `wa`'s own width in logical
/// pixels at `wa.dpi` (`(rect.right - rect.left) * 96 / dpi`), minus
/// `2 * SIDE_BORDER_LOGICAL`, for `x`, and that same work-area height *minus
/// 32 logical pixels* for `y` (the window's frame - the same constant
/// `title_bar_rect` already uses for F33.7's own strip, and, unlike that
/// physical-pixel formula, a plain `32` here since a title bar's *logical*
/// height does not change with the monitor's scale). T116 review (code
/// reviewer, MINOR 1): winit's requested position is the window's *outer*
/// corner, not its content's, so a width cap at the work area's full size
/// with nothing subtracted - placed at the work area's own left edge, per
/// [`startup_position`]'s/[`first_run_position`]'s own fallback - still let
/// the content's right edge (and the window's own invisible resize border
/// past it) land `SIDE_BORDER_LOGICAL` logical pixels past the work area
/// whenever the requested width was at least the work-area width;
/// subtracting `2 * SIDE_BORDER_LOGICAL` (one allowance per side) from the
/// width cap keeps the whole window, border included, inside the work area.
/// Both floors are 100 logical pixels, [`crate::settings::WindowSettings::
/// normal`]'s own minimum, so a degenerate (near-zero) work area never
/// produces a degenerate cap.
fn work_area_size_cap(wa: &MonitorWorkArea) -> egui::Vec2 {
    let scale = wa.dpi as f32 / 96.0;
    let work_width = (wa.rect.right - wa.rect.left) as f32 / scale;
    let work_height = (wa.rect.bottom - wa.rect.top) as f32 / scale;
    const MIN_LOGICAL: f32 = 100.0; // WindowSettings::normal()'s own floor
    const TITLE_BAR_LOGICAL: f32 = 32.0; // title_bar_rect's "32" term
    const SIDE_BORDER_LOGICAL: f32 = 8.0; // T116 MINOR 1: winit's invisible resize border, per side
    egui::vec2(
        (work_width - 2.0 * SIDE_BORDER_LOGICAL).max(MIN_LOGICAL),
        (work_height - TITLE_BAR_LOGICAL).max(MIN_LOGICAL),
    )
}

/// F33.3/T121 (UX review Finding 30, code reviewer CHANGES_REQUESTED on
/// T121's first review, MAJOR): the window-size **cap**, in points, for a
/// true first run - `saved.normal()` is `None` (no usable saved placement at
/// all), the only case [`startup_size`] requests [`FIRST_RUN_DEFAULT_SIZE`]
/// rather than a saved size. On a first run nothing else narrows that
/// request to the *work area* (as opposed to the monitor's full,
/// taskbar-included size, which is all eframe's own upfront clamp applies,
/// per [`startup_size_raw`]'s own doc comment) - [`fallback_size_clamp`]
/// above only activates when `saved.normal()` is `Some`, which is never true
/// here - so without this, `FIRST_RUN_DEFAULT_SIZE` (1000x650 logical) could
/// still open with its bottom edge (including the status bar) at or behind
/// the taskbar on any work area under about 700 logical px tall (e.g.
/// 1280x688 after a taskbar on a 1920x1080 display at 150% scaling, Finding
/// 30's own original repro setup).
///
/// `None` when `saved.normal()` is `Some` (not a first run - nothing to
/// narrow here; [`fallback_size_clamp`] is what may narrow that case
/// instead) or when `fallback_work_area()` returns `None` (no monitor info
/// to clamp against, the same "fail open" shape as every other F33 monitor
/// check). Otherwise, [`work_area_size_cap`] applied to
/// `fallback_work_area()`'s result - the exact same formula
/// [`fallback_size_clamp`] uses for its own (differently triggered)
/// off-screen-clamping case.
pub fn first_run_size_clamp(
    saved: &WindowSettings,
    fallback_work_area: &dyn Fn() -> Option<MonitorWorkArea>,
) -> Option<egui::Vec2> {
    if saved.normal().is_some() {
        return None;
    }
    let wa = fallback_work_area()?;
    Some(work_area_size_cap(&wa))
}

/// F33.7/T116 (5.18 "Window geometry"): `main.rs`'s `window_builder` hook's
/// own narrowing step, extracted here (T116 review, MINOR 2) so a test can
/// call the real narrowing logic instead of a copy of it. `current` is
/// whatever `ViewportBuilder::inner_size` already holds when the hook runs
/// (eframe's own upfront largest-connected-monitor clamp has already run on
/// it by then); `cap` is `main.rs`'s `fallback_size_clamp(..).or_else(||
/// first_run_size_clamp(..))` result - the first covers an off-screen saved
/// placement, the second a true first run (T121).
/// - `cap` is `None` (the ordinary on-screen case, or no monitor work-area
///   info at all - see [`fallback_size_clamp`]'s and [`first_run_size_clamp`]'s
///   own doc comments): `current`, completely unchanged - a true no-op, so
///   eframe's own upfront clamp stays the only one that ran.
/// - `cap` is `Some`: `current` narrowed to it (`current.map(|s|
///   s.min(cap))`), falling back to `cap` itself when `current` is `None`
///   (`unwrap_or(cap)`) - matching `main.rs`'s exact pre-extraction
///   expression, `b.inner_size.map(|s| s.min(cap)).unwrap_or(cap)`.
pub fn narrow_inner_size(
    current: Option<egui::Vec2>,
    cap: Option<egui::Vec2>,
) -> Option<egui::Vec2> {
    match cap {
        Some(cap) => Some(current.map(|s| s.min(cap)).unwrap_or(cap)),
        None => current,
    }
}

/// F33.4/F33.7/T116 (5.18 "Window geometry"): the requested position, in
/// points, for `NativeOptions::window_builder`'s hook.
/// - `saved` has a usable normal placement (F33.3) *and* its title-bar
///   strip touches a connected monitor (`on_screen`, F33.7:
///   `rect_on_any_monitor` on Windows, a recording closure in tests): the
///   saved position, converted at the *saved* `dpi`'s scale, not the
///   creation monitor's (unknown this early) - exact when they agree
///   (F33.4), off when they don't (F33.6, corrected by [`startup_fix`] on
///   the first frame).
/// - a usable placement whose strip touches none (F33.7's "monitor is gone"
///   fallback) but `fallback_work_area()` returns `Some` (T116 MAJOR 2, code
///   reviewer, re-review of T116): that monitor's work area's own top-left
///   corner, converted at the work area's own scale - **not** the saved
///   position (that is exactly what is off-screen and triggered this
///   fallback) and **not** left to winit's own default placement either.
///   Finding 25's own live repro measured that default (`CW_USEDEFAULT`) at
///   physical (342, 342), an arbitrary offset from the monitor's top-left,
///   not from its work area's - so even with [`fallback_size_clamp`]'s size
///   cap correctly in effect, a window merely *resized* (never moved) at
///   that default position still had its bottom edge sitting 342 physical
///   pixels past the bottom of the work area. Requesting the work area's own
///   top-left instead keeps the whole clamped window inside the work area,
///   so its bottom edge (including the status bar) stays reachable, as
///   F33.7 intends.
/// - every other case (no usable placement, or a usable one whose strip
///   touches no monitor and no fallback work area is known): `None`,
///   leaving the position to winit's own default placement (`CW_
///   USEDEFAULT`), unchanged from before T116.
pub fn startup_position(
    saved: &WindowSettings,
    on_screen: &dyn Fn(PxRect) -> bool,
    fallback_work_area: &dyn Fn() -> Option<MonitorWorkArea>,
) -> Option<egui::Pos2> {
    let p = saved.normal()?;
    if on_screen(title_bar_rect(&p)) {
        return Some(egui::pos2(
            p.x as f32 * 96.0 / p.dpi as f32,
            p.y as f32 * 96.0 / p.dpi as f32,
        ));
    }
    let wa = fallback_work_area()?;
    Some(work_area_top_left(&wa))
}

/// The conversion [`startup_position`]'s off-screen fallback and
/// [`first_run_position`] both use: `wa`'s own top-left corner, in logical
/// pixels at `wa.dpi` (T121 review, code reviewer: factored out so the two
/// call sites share one formula instead of a copy each).
fn work_area_top_left(wa: &MonitorWorkArea) -> egui::Pos2 {
    let scale = wa.dpi as f32 / 96.0;
    egui::pos2(wa.rect.left as f32 / scale, wa.rect.top as f32 / scale)
}

/// F33.3/T121 (UX review Finding 30, code reviewer CHANGES_REQUESTED on
/// T121's first review, MAJOR's own positioning nice-to-have): the
/// requested position, in points, for a true first run - `saved.normal()`
/// is `None`, the same condition [`first_run_size_clamp`] narrows the
/// requested size on. Left to winit's own default placement (`CW_
/// USEDEFAULT`) before this, a first run's window landed at whatever
/// arbitrary offset Windows picks from the creation monitor's top-left
/// (Finding 25's own live repro measured physical (342, 342) for that
/// default) rather than anywhere tied to the work area
/// [`first_run_size_clamp`] now fits the window's size to - so even a
/// correctly-capped first-run window could still open with part of itself
/// past the work area on a small enough monitor. `None` when `saved.
/// normal()` is `Some` (not a first run - [`startup_position`] is what
/// positions that case instead) or when `fallback_work_area()` returns
/// `None` (no monitor info, same "fail open" shape as every other F33
/// monitor check); otherwise [`work_area_top_left`] of
/// `fallback_work_area()`'s result - the same "work area's own top-left"
/// fallback [`startup_position`] already uses for F33.7's "monitor is gone"
/// case, so the whole (now work-area-sized) window stays inside the work
/// area, its bottom edge included.
pub fn first_run_position(
    saved: &WindowSettings,
    fallback_work_area: &dyn Fn() -> Option<MonitorWorkArea>,
) -> Option<egui::Pos2> {
    if saved.normal().is_some() {
        return None;
    }
    let wa = fallback_work_area()?;
    Some(work_area_top_left(&wa))
}

/// F33.6/T125 (5.18 "Window geometry"): the `ViewportCommand`s, if any, that
/// `CommanderApp::frame` must send on pass 0 of a root frame to put the
/// window where it was saved. No command (an empty `Vec`) when `saved`
/// has no usable normal placement, or when `info.outer_rect` or
/// `info.native_pixels_per_point` is `None` (the window is minimized, or
/// this frame's info is otherwise incomplete) - checked first, before
/// anything below, so a minimized window is never touched here regardless
/// of what follows. The no-usable-placement case is a permanent no-op: there
/// is nothing to compute no matter how many more times this gets called.
/// The incomplete-info case is only a permanent no-op for a saved
/// *non*-maximized window (there is no pending intent left worth retrying
/// for it either way); for a saved-maximized window, MAJOR (review round 2,
/// T125, F33, Finding 34's own fix) has `CommanderApp::frame` deliberately
/// call this again on a later frame once that frame's info is complete,
/// rather than giving up for good after one incomplete-info call - see
/// `frame`'s own doc comment in `ui/mod.rs`.
///
/// T125 (UX review Finding 34): `main.rs` no longer requests `NativeOptions.
/// viewport.maximized` up front for a saved-maximized window that also has a
/// usable saved position - the case this function handles. An earlier
/// version requested it unconditionally for every saved-maximized window,
/// which made winit's own window-creation code - egui-winit's
/// `apply_viewport_builder_to_window` calling `set_maximized(true)` on the
/// still-hidden window, then winit's own `apply_diff` reacting to it - call
/// Win32 `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)` (both of which
/// show the window) before `SW_HIDE` hid it again, all before the GPU device
/// for this window even exists: a blank window visibly flashed on screen
/// (confirmed live, screen-captured at high frame rate) on *every* launch
/// with a saved maximized window - not just the off-screen one T117/Finding
/// 26 already covered. Whenever there is a usable saved placement, the
/// window is instead always created non-maximized, at its saved normal rect
/// (`main.rs`'s upfront `inner_size` plus `window_builder`'s position - the
/// exact same request a saved *non*-maximized window already gets); this
/// function does the actual maximizing itself, below, with a first-frame
/// `Maximized(true)` command. MAJOR (review round 2) carves out one narrow
/// exception to the "no longer requests up front" rule, kept for the
/// opposite case - no usable saved position at all - where this function has
/// nothing to work from either way: see [`should_request_maximized_at_creation`]'s
/// own doc comment.
///
/// That command still shows (and activates) the window, via the same
/// winit `apply_diff`/`ShowWindow` path described above, so `main.rs`'s
/// window-creation closure keeps the window DWM-cloaked
/// ([`should_cloak_at_creation`]/[`set_window_cloaked`], `DWMWA_CLOAK`) from
/// creation until one frame after this function has run - a cloaked window
/// is invisible to the user but Win32 still considers it shown for
/// activation/z-order purposes, so that `ShowWindow` call can proceed (and
/// leave Commander activated) without anything appearing on screen.
/// `CommanderApp` (`ui/mod.rs`) uncloaks it again one frame later, once this
/// has actually reached the real window. T117 (F33, Finding 26): *not* a
/// `ViewportCommand::Visible` bracket instead (an earlier version of that
/// fix was, and that was the bug both reviewers converged on reverting:
/// hiding the window again after showing it handed window-manager
/// activation to whatever window was previously in the foreground, and
/// Windows' foreground-lock rules could not reliably reclaim it - measured
/// live as Commander losing keyboard focus on every launch with a saved
/// off-screen-maximized window, worse than the cosmetic flash it was meant
/// to fix).
///
/// When the title-bar strip does not touch a connected monitor (`on_screen`,
/// same check [`startup_position`] makes), there is no position to move to
/// (F33.7: "there is no first-frame move") - `[Maximized(true)]` when
/// `saved.maximized`, nothing otherwise.
///
/// Otherwise, with `target = pos2(x / pixels_per_point, y / pixels_per_point)`
/// (the saved physical position, converted to this frame's own points): if
/// the window's current physical position (`outer.min * pixels_per_point` -
/// always the window's *normal* rect at this point, since it is never
/// already maximized here any more) differs from the saved one by more than
/// 2 px on either axis, `OuterPosition(target)` (already close enough -
/// F33.4's "no visible move" case, or a rounding difference too small to
/// matter - adds nothing); then `Maximized(true)` as well, when
/// `saved.maximized`.
pub fn startup_fix(
    saved: &WindowSettings,
    info: &egui::ViewportInfo,
    pixels_per_point: f32,
    on_screen: &dyn Fn(PxRect) -> bool,
) -> Vec<egui::ViewportCommand> {
    let Some(p) = saved.normal() else {
        return Vec::new();
    };
    let (Some(outer), Some(_native_ppp)) = (info.outer_rect, info.native_pixels_per_point) else {
        return Vec::new();
    };
    if !on_screen(title_bar_rect(&p)) {
        // The saved spot is off every connected monitor, so there is no
        // position to move to (F33.7: "there is no first-frame move") - just
        // maximize in place, on whatever monitor the off-screen fallback
        // placed the window on (`window_geometry::startup_position`'s own
        // fallback branch), when the saved window was maximized.
        if saved.maximized {
            return vec![egui::ViewportCommand::Maximized(true)];
        }
        return Vec::new();
    }
    let ppp = pixels_per_point;
    let x = p.x as f32;
    let y = p.y as f32;
    let target = egui::pos2(x / ppp, y / ppp);
    let dx = (outer.min.x * ppp - x).abs();
    let dy = (outer.min.y * ppp - y).abs();
    let mut commands = Vec::new();
    if dx > 2.0 || dy > 2.0 {
        commands.push(egui::ViewportCommand::OuterPosition(target));
    }
    if saved.maximized {
        commands.push(egui::ViewportCommand::Maximized(true));
    }
    commands
}

/// T117/T125 (F33, Findings 26 and 34): true exactly when the window about
/// to be created needs [`startup_fix`]'s cloak-and-maximize treatment -
/// `saved` has a usable normal placement and `saved.maximized` is true.
/// `main.rs`'s window-creation closure calls this before the window can be
/// shown at all, and cloaks it via [`set_window_cloaked`] when this answers
/// `true` - [`startup_fix`]'s own doc comment explains why a cloak, not a
/// `ViewportCommand::Visible` bracket, is what has to do this job. Covers
/// every saved-maximized launch now (T125, Finding 34), on-screen or off -
/// unlike its first version (T117, Finding 26), this no longer checks
/// `on_screen` at all: [`startup_fix`] needs the window cloaked for its
/// first-frame `Maximized(true)` command regardless of whether the saved
/// spot is on-screen, now that `main.rs` only ever requests `maximized` up
/// front (see [`should_request_maximized_at_creation`]) in the one case
/// where `saved.normal()` is `None` - exactly the case this already answers
/// `false` for, so the two never disagree. `false` when `saved.normal()` is
/// `None` (nothing for `startup_fix` to maximize either), matching that
/// function's own first check. Pure (unlike [`set_window_cloaked`]) so it
/// can be unit-tested headlessly.
pub fn should_cloak_at_creation(saved: &WindowSettings) -> bool {
    saved.maximized && saved.normal().is_some()
}

/// MAJOR (review round 2, T125, F33, Finding 34's own fix): true exactly
/// when `main.rs` must still request `NativeOptions.viewport.maximized`
/// up front, at window creation, rather than leaving the actual maximizing
/// to [`startup_fix`]'s first-frame command - `saved.maximized` is true and
/// `saved.normal()` is `None` (no usable saved position/size at all, e.g. a
/// settings file whose `maximized` is `true` but whose `x`/`y`/`width`/
/// `height`/`dpi` are missing or out of range). [`startup_fix`] and
/// [`should_cloak_at_creation`] both require a usable `saved.normal()`
/// placement before they do anything (5.18 "The fix runs once"'s first
/// check) - a window has to be created *somewhere* for the cloak-and-defer
/// mechanism to place it at non-maximized first and then maximize in place,
/// and there is no saved position to place it at in this case. Without this
/// fallback, `maximized` would be silently dropped for exactly this one
/// settings shape and the window would open at the plain default size,
/// never maximized - a real regression from the pre-T125 behavior (F33.3:
/// "`maximized` is used on its own either way"). This does *not* avoid the
/// flash T125 otherwise fixes: the flash comes from winit maximizing the
/// still-hidden window during window creation itself (`set_maximized(true)`,
/// then Win32 `SW_MAXIMIZE`/`SW_RESTORE` - see [`startup_fix`]'s own doc
/// comment), which happens whenever creation requests `maximized` at all,
/// whether or not a specific saved position/size came with it - and this
/// case still gets a position, from `main.rs`'s `first_run_position`
/// fallback, even though `saved.normal()` itself is `None`. Requesting
/// `maximized` up front here is an accepted, unfixed leftover flash for this
/// one rare case (a settings file with `maximized: true` but broken or
/// missing position/size fields) - it is kept not because this case can't
/// flash, but because there is no *saved* position for the cloak-and-defer
/// mechanism ([`startup_fix`]/[`should_cloak_at_creation`]) to place the
/// window at non-maximized first and maximize in place afterwards. Pure, so
/// it can be unit-tested headlessly; `main.rs` is the only caller.
pub fn should_request_maximized_at_creation(saved: &WindowSettings) -> bool {
    saved.maximized && saved.normal().is_none()
}

/// F33.6/F33.7/T116 (5.18 "Monitor check (Windows)"): the Win32 FFI itself -
/// `user32`'s `MonitorFromRect`/`MonitorFromPoint`/`GetMonitorInfoW` and
/// `shcore`'s `GetDpiForMonitor`, in a local `extern "system"` block kept
/// private to this module (the Q83/Q119 pattern `fs/volume.rs` and
/// `icons/windows.rs` already use).
#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    /// Win32's `RECT` (left, top, right, bottom), matching [`super::PxRect`]
    /// field for field.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct Rect {
        pub(super) left: i32,
        pub(super) top: i32,
        pub(super) right: i32,
        pub(super) bottom: i32,
    }

    /// Win32's `POINT`.
    #[repr(C)]
    pub(super) struct Point {
        pub(super) x: i32,
        pub(super) y: i32,
    }

    /// Win32's `MONITORINFO`: `cbSize` must be set to this struct's own size
    /// before calling `GetMonitorInfoW` (T116's only use of either field
    /// besides `rcWork`).
    #[repr(C)]
    #[derive(Default)]
    pub(super) struct MonitorInfo {
        pub(super) cb_size: u32,
        pub(super) rc_monitor: Rect,
        pub(super) rc_work: Rect,
        pub(super) dw_flags: u32,
    }

    /// `MonitorFromRect`/`MonitorFromPoint`'s "return null rather than the
    /// nearest monitor" flag (5.18: "`MONITOR_DEFAULTTONULL` (0)").
    pub(super) const MONITOR_DEFAULTTONULL: u32 = 0;

    /// `MonitorFromPoint`'s "return the primary monitor rather than null"
    /// flag - T116 uses this with the point `(0, 0)`, which Windows always
    /// places on the primary monitor, to find the primary monitor's handle
    /// before the window (and so its own `HMONITOR`) exists.
    pub(super) const MONITOR_DEFAULTTOPRIMARY: u32 = 1;

    /// `GetDpiForMonitor`'s "effective DPI" type (the one that matches what
    /// a per-monitor-DPI-aware window actually renders at, as opposed to
    /// the "raw"/"angular" types also defined by `MDT_MONITOR_DPI_TYPE`).
    pub(super) const MDT_EFFECTIVE_DPI: u32 = 0;

    /// T117 (F33, Finding 26): `DwmSetWindowAttribute`'s "cloak/uncloak this
    /// window" attribute (`DWMWA_CLOAK`, value 13 in `dwmapi.h`'s own
    /// `DWMWINDOWATTRIBUTE` enum). Takes a `BOOL` (a 4-byte `i32` in Win32,
    /// not a Rust `bool`) through `pvAttribute`.
    pub(super) const DWMWA_CLOAK: u32 = 13;

    #[link(name = "user32")]
    extern "system" {
        pub(super) fn MonitorFromRect(lprc: *const Rect, dw_flags: u32) -> *mut c_void;
        pub(super) fn MonitorFromPoint(pt: Point, dw_flags: u32) -> *mut c_void;
        pub(super) fn GetMonitorInfoW(hmonitor: *mut c_void, lpmi: *mut MonitorInfo) -> i32;
    }

    #[link(name = "shcore")]
    extern "system" {
        pub(super) fn GetDpiForMonitor(
            hmonitor: *mut c_void,
            dpi_type: u32,
            dpi_x: *mut u32,
            dpi_y: *mut u32,
        ) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        pub(super) fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }
}

/// F33.6/F33.7 (5.18 "Monitor check (Windows)"): true if `rect` (physical
/// pixels) touches any connected monitor, via `MonitorFromRect`. Must only
/// be called after the event loop exists - `main.rs`'s `window_builder`
/// hook, or any real frame - never before: the process may not yet be
/// per-monitor DPI aware, so a Win32 monitor function called earlier would
/// see logical, not physical, coordinates (2.31, "How winit creates the
/// window (Windows)").
#[cfg(windows)]
pub fn rect_on_any_monitor(rect: PxRect) -> bool {
    let win_rect = win::Rect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    // SAFETY: `win_rect` is a live local for the whole call, and
    // `MonitorFromRect` only reads through the pointer, never writes
    // through it or keeps it past the call.
    !unsafe { win::MonitorFromRect(&win_rect, win::MONITOR_DEFAULTTONULL) }.is_null()
}

/// F33.7/T116 (5.18 "Monitor check (Windows)"): the primary monitor's work
/// area (its full rectangle minus any taskbar) and DPI, via
/// `MonitorFromPoint(POINT { 0, 0 }, MONITOR_DEFAULTTOPRIMARY)` - Windows
/// always places the primary monitor's top-left at `(0, 0)`, so that point
/// reliably names the primary monitor's `HMONITOR` - followed by
/// `GetMonitorInfoW` for `rcWork` and `GetDpiForMonitor` for its DPI.
/// [`fallback_size_clamp`]'s and [`startup_position`]'s fallback monitor:
/// F33.7's "Windows places the window as on a first start" fallback is
/// `CW_USEDEFAULT`, which lands on the primary monitor or the monitor the
/// app was launched from (2.31) - the primary monitor is the closest a pure
/// function can get to that without the window existing yet to ask
/// directly. `None` if any of the three
/// calls fails (no monitor info to clamp against, same "fail open" shape as
/// [`rect_on_any_monitor`]'s own null case). Must only be called after the
/// event loop exists, for the same per-monitor-DPI-awareness reason
/// documented on [`rect_on_any_monitor`].
#[cfg(windows)]
pub fn primary_monitor_work_area() -> Option<MonitorWorkArea> {
    // SAFETY: `MonitorFromPoint` only reads its by-value `Point` argument;
    // it keeps nothing past the call.
    let hmonitor =
        unsafe { win::MonitorFromPoint(win::Point { x: 0, y: 0 }, win::MONITOR_DEFAULTTOPRIMARY) };
    if hmonitor.is_null() {
        return None;
    }
    let mut info = win::MonitorInfo {
        cb_size: std::mem::size_of::<win::MonitorInfo>() as u32,
        ..Default::default()
    };
    // SAFETY: `hmonitor` is a valid, non-null handle just returned above;
    // `info` is a live local, correctly sized via `cb_size`, that
    // `GetMonitorInfoW` only writes through for the duration of the call.
    if unsafe { win::GetMonitorInfoW(hmonitor, &mut info) } == 0 {
        return None;
    }
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // SAFETY: `hmonitor` is the same valid handle; `dpi_x`/`dpi_y` are live
    // locals that `GetDpiForMonitor` only writes through for the duration
    // of the call.
    if unsafe { win::GetDpiForMonitor(hmonitor, win::MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        != 0
    {
        return None;
    }
    Some(MonitorWorkArea {
        rect: PxRect {
            left: info.rc_work.left,
            top: info.rc_work.top,
            right: info.rc_work.right,
            bottom: info.rc_work.bottom,
        },
        dpi: dpi_x,
    })
}

/// T117 (F33, Finding 26): cloaks (`cloaked = true`) or uncloaks
/// (`cloaked = false`) the real window behind `handle`, via
/// `DwmSetWindowAttribute`'s `DWMWA_CLOAK`. A cloaked window is invisible to
/// the user but Win32 still considers it shown for activation/z-order
/// purposes - unlike a real `ShowWindow`-based hide (a `ViewportCommand::
/// Visible(false)`), which [`startup_fix`]'s own doc comment explains
/// caused a foreground-focus regression - so `startup_fix`'s re-maximize
/// cycle (each `Maximized` change makes winit call Win32
/// `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)`, both of which show
/// *and activate* the window) can run against a cloaked window and still
/// leave it correctly activated once uncloaked, without ever handing
/// activation away to another window in between. `main.rs`'s
/// window-creation closure calls this with `cloaked = true` (via the
/// `eframe::CreationContext`, which implements `HasWindowHandle`) when
/// [`should_cloak_at_creation`] answers `true`; `ui/mod.rs`'s
/// `CommanderApp` (an `eframe::App`, whose `logic`/`ui` hooks are given a
/// real `eframe::Frame`, also `HasWindowHandle`) calls it again with
/// `cloaked = false` one frame later, once `startup_fix`'s cycle has had a
/// frame boundary to actually reach the real window.
///
/// Returns `true` only when a real Win32 call was actually made *and*
/// succeeded (`hr >= 0`); `false` both when `DwmSetWindowAttribute` itself
/// failed and when `handle` cannot produce a `Win32WindowHandle` at all (not
/// a Win32 backend, or the handle is temporarily unavailable) - "fail open"
/// the same shape as [`rect_on_any_monitor`]'s own null-handle case, except
/// the caller now learns which happened. T117 review (code reviewer, MINOR
/// 2): both call sites treat `false` as "nothing was actually
/// cloaked/uncloaked" - `main.rs` skips `CommanderApp::set_cloaked_at_
/// creation` entirely when the initial cloak call reports `false` (no cloak
/// was applied, so there is nothing to undo later), and `ui/mod.rs`'s
/// `logic` only resets `cloak_state` to `NotCloaked` when the uncloak call
/// reports `true`, retrying on a later frame otherwise - see that call
/// site's own comment for why a failed uncloak must never be treated as
/// done. Needs a real OS window, so this cannot be unit-tested headlessly
/// (unlike [`should_cloak_at_creation`]'s pure decision, above) - see
/// `ui/mod.rs`'s own test module for what it tests instead (a seam around
/// this function, not this function itself).
#[cfg(windows)]
pub fn set_window_cloaked<H: raw_window_handle::HasWindowHandle>(handle: H, cloaked: bool) -> bool {
    let Some(hwnd) = win32_hwnd(&handle) else {
        return false;
    };
    let value: i32 = i32::from(cloaked);
    // SAFETY: `hwnd` names the real window `handle` is attached to,
    // guaranteed valid for this call by `WindowHandle`'s own safety
    // contract (`win32_hwnd` only reads it, never outlives this call);
    // `value` is a live local for the duration of the call, and
    // `DwmSetWindowAttribute` only reads through the pointer to it.
    let hr = unsafe {
        win::DwmSetWindowAttribute(
            hwnd as *mut std::ffi::c_void,
            win::DWMWA_CLOAK,
            &value as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
    hr >= 0
}

/// Code review round 2/T175: the `raw_window_handle::HasWindowHandle`/
/// `RawWindowHandle::Win32` extraction [`set_window_cloaked`] above and
/// `main.rs`'s `main_window_hwnd` (F39.1-F39.5/T175, `WinPointerProbe`'s own
/// HWND) both need, factored into one place rather than copied twice.
/// `None` when `handle` cannot produce a `Win32WindowHandle` at all (not a
/// Win32 backend, or the handle is temporarily unavailable) - the same
/// "fail open" shape every other handle-dependent function in this file
/// uses.
#[cfg(windows)]
pub fn win32_hwnd<H: raw_window_handle::HasWindowHandle>(handle: &H) -> Option<isize> {
    use raw_window_handle::RawWindowHandle;

    let window_handle = handle.window_handle().ok()?;
    match window_handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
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

    /// A `WindowSettings` with `p`'s five placement values set and the given
    /// `maximized` flag - the startup-side tests' own version of
    /// `GeometryTracker`'s `candidate` in `observe`.
    fn window_settings(p: NormalPlacement, maximized: bool) -> WindowSettings {
        WindowSettings {
            x: Some(p.x),
            y: Some(p.y),
            width: Some(p.width),
            height: Some(p.height),
            dpi: Some(p.dpi),
            maximized,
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

    // ---- startup_size_raw ------------------------------------------------

    /// The plain, unclamped mapping `main.rs` sets directly on
    /// `NativeOptions.viewport.inner_size` before `run_native` (T116 MAJOR
    /// 1 fix) - this is the one half of that ordering this crate's own
    /// tests can verify; the other half (that eframe's own upfront pass
    /// then clamps it to the largest connected monitor) lives in `eframe`
    /// itself, see this function's own doc comment.
    #[test]
    fn startup_size_raw_some_for_a_valid_placement() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        assert_eq!(startup_size_raw(&saved), Some(egui::vec2(1200.0, 800.0)));
    }

    #[test]
    fn startup_size_raw_none_without_a_valid_placement() {
        assert_eq!(startup_size_raw(&WindowSettings::default()), None);
    }

    /// F33.3/F33.9 "manual checks": a value that is *present* but out of
    /// `normal()`'s range must also give `None` here - not just the "every
    /// field missing" shape the test above covers
    /// (`WindowSettings::default()`), which would not catch a mutation that
    /// special-cased an all-`None` `WindowSettings` without actually
    /// deferring to `normal()`'s own range check. `width = 50` is just under
    /// `normal()`'s 100 minimum; every other field is in range.
    #[test]
    fn startup_size_raw_none_for_a_present_but_out_of_range_value() {
        let saved = window_settings(placement(3000, 200, 50, 800, 96), false);
        assert_eq!(startup_size_raw(&saved), None);
    }

    /// `startup_size_raw` never clamps, even to a huge value - it is the
    /// un-narrowed request eframe's own upfront pass then clamps; T116
    /// MAJOR 1 requires this to stay unclamped so that pass actually runs.
    #[test]
    fn startup_size_raw_returns_even_a_huge_saved_size_unclamped() {
        let saved = window_settings(placement(3000, 200, 9000, 9000, 96), false);
        assert_eq!(startup_size_raw(&saved), Some(egui::vec2(9000.0, 9000.0)));
    }

    // ---- startup_size (T121) ----------------------------------------------

    /// With a usable saved placement, `startup_size` defers entirely to
    /// `startup_size_raw` - the saved size, not the first-run default.
    #[test]
    fn startup_size_uses_the_saved_size_when_a_placement_is_usable() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        assert_eq!(startup_size(&saved), egui::vec2(1200.0, 800.0));
    }

    /// F33.3/T121, Finding 30: no usable saved placement at all (a fresh
    /// settings folder, every `[window]` key still `None`) falls back to
    /// `FIRST_RUN_DEFAULT_SIZE`, not `None`/winit's own smaller default.
    #[test]
    fn startup_size_falls_back_to_the_first_run_default_without_a_placement() {
        assert_eq!(
            startup_size(&WindowSettings::default()),
            FIRST_RUN_DEFAULT_SIZE
        );
    }

    /// Same fallback for a *present but out-of-range* value (F33.3) - not
    /// just the "every field missing" shape above, matching
    /// `startup_size_raw_none_for_a_present_but_out_of_range_value`.
    #[test]
    fn startup_size_falls_back_to_the_first_run_default_for_an_out_of_range_value() {
        let saved = window_settings(placement(3000, 200, 50, 800, 96), false);
        assert_eq!(startup_size(&saved), FIRST_RUN_DEFAULT_SIZE);
    }

    /// T121/Finding 30 holistic gap (tester): the acceptance criterion is
    /// "the first screen shows file names and the Date column", not merely
    /// "`FIRST_RUN_DEFAULT_SIZE` is 1000x650" - nothing elsewhere ties the
    /// constant to the *real*, dynamically-measured width that actually
    /// decides whether `ui/panel_view.rs::show`'s table overflows
    /// (`ui::measured_min_window_width`, what `ui::min_inner_size_floor`
    /// pads into the window's own `min_inner_size` floor). `ui/mod.rs`'s own
    /// `is_in_a_plausible_range_at_the_default_style` test only bounds that
    /// measured width to `300.0..=900.0` - it does not check it against
    /// `FIRST_RUN_DEFAULT_SIZE` at all, so a future change to either value
    /// could silently erode the headroom Finding 30's own fix doc comment
    /// claims ("well above ... with headroom to spare") without failing
    /// anything. This closes that gap: `FIRST_RUN_DEFAULT_SIZE` must stay
    /// strictly wider and taller than this app's own real, current
    /// `min_inner_size_floor` (which is itself already derived from the same
    /// overflow-avoidance measurement `show` renders with), at the default
    /// style/zoom.
    #[test]
    fn first_run_default_size_clears_the_real_overflow_floor_with_headroom() {
        let ctx = egui::Context::default();
        let floor = crate::ui::min_inner_size_floor(&ctx);
        assert!(
            FIRST_RUN_DEFAULT_SIZE.x > floor.x,
            "FIRST_RUN_DEFAULT_SIZE ({FIRST_RUN_DEFAULT_SIZE:?}) should be wider than the \
             real measured min_inner_size_floor ({floor:?}), or the first run's default \
             would not actually show file names/the Date column any better than the \
             window's own hard floor already does"
        );
        assert!(
            FIRST_RUN_DEFAULT_SIZE.y > floor.y,
            "FIRST_RUN_DEFAULT_SIZE ({FIRST_RUN_DEFAULT_SIZE:?}) should be taller than the \
             real measured min_inner_size_floor ({floor:?})"
        );
    }

    // ---- fallback_size_clamp ----------------------------------------------

    /// A small helper work area: `0,0` to `1920,1040` physical pixels (a
    /// taskbar-trimmed 1920x1080 monitor) at 96 dpi, so logical pixels equal
    /// physical ones in these tests.
    fn work_area_1920x1040_at_96dpi() -> MonitorWorkArea {
        MonitorWorkArea {
            rect: PxRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            dpi: 96,
        }
    }

    #[test]
    fn fallback_size_clamp_none_without_a_valid_placement() {
        assert_eq!(
            fallback_size_clamp(&WindowSettings::default(), &|_| true, &|| None),
            None
        );
    }

    /// The same gap as `startup_size_raw_none_for_a_present_but_out_of_range_
    /// value` above, for `fallback_size_clamp`.
    #[test]
    fn fallback_size_clamp_none_for_a_present_but_out_of_range_value() {
        let saved = window_settings(placement(3000, 200, 50, 800, 96), false);
        assert_eq!(fallback_size_clamp(&saved, &|_| false, &|| None), None);
    }

    /// T116 MAJOR 1: on screen (not the F33.7 fallback case), the result
    /// must be `None` - a **true no-op**, not merely a cap that happens not
    /// to bind - so `main.rs`'s `b.inner_size.map(|s| s.min(cap))` never
    /// touches what eframe's own upfront largest-monitor clamp already put
    /// in `b.inner_size`. `fallback_work_area` must never even be consulted
    /// here.
    #[test]
    fn fallback_size_clamp_none_when_on_screen_even_with_a_small_fallback_work_area() {
        let saved = window_settings(placement(3000, 200, 9000, 9000, 96), false);
        let called = std::cell::Cell::new(false);
        let got = fallback_size_clamp(&saved, &|_| true, &|| {
            called.set(true);
            Some(work_area_1920x1040_at_96dpi())
        });
        assert_eq!(got, None);
        assert!(
            !called.get(),
            "fallback_work_area must not be consulted when on_screen is true"
        );
    }

    /// T116/Finding 25's own repro: off every monitor (F33.7 fallback) -
    /// the cap is the fallback monitor's 1920x1040 work area's width minus
    /// the 16-logical-pixel side-border allowance (`1920 - 16 = 1904`,
    /// T116 review MINOR 1), and its height minus the 32-logical-pixel
    /// title bar (`1040 - 32 = 1008`), so narrowing a saved 9000x9000 size
    /// down to this cap (via `main.rs`'s `s.min(cap)`) keeps the window,
    /// resize border included, within the work area once Windows places it
    /// there.
    #[test]
    fn fallback_size_clamp_off_screen_is_the_fallback_work_area_minus_frame() {
        let saved = window_settings(placement(50000, 50000, 9000, 9000, 96), false);
        let got = fallback_size_clamp(&saved, &|_| false, &|| Some(work_area_1920x1040_at_96dpi()));
        assert_eq!(got, Some(egui::vec2(1904.0, 1008.0)));
    }

    /// Off screen, at dpi 144 (150%): the work area's physical pixels are
    /// converted to logical pixels at the work area's own dpi before
    /// clamping - `3840 x 2080` physical at dpi 144 is `2560 x 1386.67`
    /// logical, minus the 16-logical-pixel side-border allowance for width
    /// (`2560 - 16 = 2544`, T116 review MINOR 1) and the 32-logical-pixel
    /// title bar for height.
    #[test]
    fn fallback_size_clamp_off_screen_uses_work_areas_own_dpi() {
        let saved = window_settings(placement(50000, 50000, 9000, 9000, 96), false);
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 0,
                top: 0,
                right: 3840,
                bottom: 2080,
            },
            dpi: 144,
        };
        let got = fallback_size_clamp(&saved, &|_| false, &|| Some(wa));
        let got = got.expect("Some");
        assert!((got.x - 2544.0).abs() < 0.01, "x: {got:?}");
        assert!(
            (got.y - (2080.0 * 96.0 / 144.0 - 32.0)).abs() < 0.01,
            "y: {got:?}"
        );
    }

    /// Off screen, but `fallback_work_area` returns `None` (no monitor info
    /// available, e.g. every `GetMonitorInfoW`/`GetDpiForMonitor` call
    /// failed) - no cap, the same "fail open" shape every other F33 monitor
    /// check uses.
    #[test]
    fn fallback_size_clamp_off_screen_none_when_fallback_work_area_is_none() {
        let saved = window_settings(placement(50000, 50000, 9000, 9000, 96), false);
        let got = fallback_size_clamp(&saved, &|_| false, &|| None);
        assert_eq!(got, None);
    }

    /// A pathologically tiny work area (smaller than `normal()`'s own 100
    /// logical-pixel floor) still gives a cap of at least 100, not
    /// something smaller or zero/negative.
    #[test]
    fn fallback_size_clamp_off_screen_floors_at_100_logical_pixels() {
        let saved = window_settings(placement(50000, 50000, 9000, 9000, 96), false);
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            },
            dpi: 96,
        };
        let got = fallback_size_clamp(&saved, &|_| false, &|| Some(wa)).expect("Some");
        assert_eq!(got, egui::vec2(100.0, 100.0));
    }

    /// T116 MAJOR 1 point 4: the on-screen case's final size is exactly what
    /// eframe's own upfront largest-monitor clamp alone would produce -
    /// `main.rs`'s `window_geometry::narrow_inner_size(b.inner_size, cap)`,
    /// with `cap` taken from `fallback_size_clamp` and `s` standing in for
    /// whatever eframe already put in `b.inner_size`. This crate cannot
    /// create a real window to check eframe's own clamp itself, but it CAN
    /// check the half that is ours: with `fallback_size_clamp` returning
    /// `None` (as it always does on screen, per the test above),
    /// [`narrow_inner_size`] must hand back `s` completely unchanged, for
    /// every `s` - not just one that happens to already be smaller than some
    /// cap. T116 review (MINOR 2, code reviewer): this calls the REAL
    /// `narrow_inner_size` rather than a copy of its logic, so a mutation to
    /// the production narrowing (e.g. `.max()` instead of `.min()`, or
    /// dropping it outright) is actually caught here.
    #[test]
    fn on_screen_narrowing_is_structurally_a_no_op_for_every_eframe_clamped_size() {
        let saved = window_settings(placement(3000, 200, 9000, 9000, 96), false);
        let cap = fallback_size_clamp(&saved, &|_| true, &|| {
            panic!("fallback_work_area must not be consulted when on_screen is true")
        });
        assert_eq!(
            cap, None,
            "no cap means main.rs's narrowing step is skipped entirely"
        );
        for s in [
            egui::vec2(1.0, 1.0),
            egui::vec2(3840.0, 2160.0),
            egui::vec2(1_000_000.0, 1_000_000.0),
        ] {
            let narrowed = narrow_inner_size(Some(s), cap);
            assert_eq!(narrowed, Some(s), "s = {s:?} must survive unchanged");
        }
    }

    // ---- first_run_size_clamp (T121 review, MAJOR) ------------------------

    /// Not a first run (`saved.normal()` is `Some`) - `None` regardless of
    /// what `fallback_work_area` would say, matching `fallback_size_clamp`'s
    /// own "nothing to narrow" case for the opposite condition.
    #[test]
    fn first_run_size_clamp_none_when_saved_has_a_usable_placement() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        assert_eq!(
            first_run_size_clamp(&saved, &|| Some(work_area_1920x1040_at_96dpi())),
            None
        );
    }

    /// A first run (no `[window]` table at all) with no monitor info either
    /// - "fail open", the same shape as every other F33 monitor check.
    #[test]
    fn first_run_size_clamp_none_when_fallback_work_area_is_none() {
        assert_eq!(
            first_run_size_clamp(&WindowSettings::default(), &|| None),
            None
        );
    }

    /// T121 MAJOR repro (Finding 30's own setup, generalised): a 1280x688
    /// logical work area (roughly a 1920x1080 display at 150% scaling, after
    /// its taskbar) - the cap is `1280 - 16 = 1264` wide and `688 - 32 = 656`
    /// tall, so narrowing `FIRST_RUN_DEFAULT_SIZE` (1000x650) against it
    /// keeps it at 1000x650 unchanged, but now provably *within* the work
    /// area (650 < 656) rather than merely within the monitor's full,
    /// taskbar-included size, as it was before this fix.
    #[test]
    fn first_run_size_clamp_fits_the_default_within_a_1280x688_work_area() {
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 688,
            },
            dpi: 96,
        };
        let got = first_run_size_clamp(&WindowSettings::default(), &|| Some(wa));
        assert_eq!(got, Some(egui::vec2(1264.0, 656.0)));
        let narrowed = narrow_inner_size(Some(FIRST_RUN_DEFAULT_SIZE), got).expect("Some");
        assert_eq!(narrowed, FIRST_RUN_DEFAULT_SIZE);
        assert!(
            narrowed.y < 688.0 - 32.0 + 0.01,
            "the narrowed height must clear the work area's own frame allowance"
        );
    }

    /// A shorter work area (1280x720 @ 100%, minus a 40 px taskbar = 680
    /// logical) actually narrows the default's height: cap is `680 - 32 =
    /// 648`, under the default's own 650, so the window opens 2 logical
    /// pixels shorter than `FIRST_RUN_DEFAULT_SIZE` rather than spilling
    /// past the work area.
    #[test]
    fn first_run_size_clamp_narrows_the_default_height_on_a_short_work_area() {
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 680,
            },
            dpi: 96,
        };
        let cap = first_run_size_clamp(&WindowSettings::default(), &|| Some(wa)).expect("Some");
        let narrowed = narrow_inner_size(Some(FIRST_RUN_DEFAULT_SIZE), Some(cap)).expect("Some");
        assert_eq!(narrowed, egui::vec2(1000.0, 648.0));
    }

    // ---- narrow_inner_size ------------------------------------------------

    /// `cap = None`: `current` passes through completely unchanged, `None`
    /// included - the true no-op the on-screen case above relies on.
    #[test]
    fn narrow_inner_size_none_cap_is_a_no_op() {
        assert_eq!(
            narrow_inner_size(Some(egui::vec2(3840.0, 2160.0)), None),
            Some(egui::vec2(3840.0, 2160.0))
        );
        assert_eq!(narrow_inner_size(None, None), None);
    }

    /// `cap = Some`, `current = Some`, and `current` is already smaller than
    /// `cap` on both axes: `current` survives unchanged (`Vec2::min` picks
    /// the smaller component on each axis independently).
    #[test]
    fn narrow_inner_size_some_cap_keeps_a_smaller_current() {
        let cap = egui::vec2(1920.0, 1080.0);
        assert_eq!(
            narrow_inner_size(Some(egui::vec2(800.0, 600.0)), Some(cap)),
            Some(egui::vec2(800.0, 600.0))
        );
    }

    /// `cap = Some`, `current = Some`, and `current` is larger than `cap` on
    /// both axes: narrowed down to `cap` exactly - this is the direction a
    /// `.max()`-instead-of-`.min()` mutation would get backwards.
    #[test]
    fn narrow_inner_size_some_cap_narrows_a_larger_current() {
        let cap = egui::vec2(1920.0, 1080.0);
        assert_eq!(
            narrow_inner_size(Some(egui::vec2(9000.0, 9000.0)), Some(cap)),
            Some(cap)
        );
    }

    /// `cap = Some`, `current = None` (eframe's upfront pass left no size at
    /// all - should not happen in practice, but the function must still do
    /// something sane): falls back to `cap` itself, matching `main.rs`'s
    /// exact pre-extraction `.unwrap_or(cap)`.
    #[test]
    fn narrow_inner_size_some_cap_with_no_current_falls_back_to_cap() {
        let cap = egui::vec2(1920.0, 1080.0);
        assert_eq!(narrow_inner_size(None, Some(cap)), Some(cap));
    }

    // ---- startup_position -----------------------------------------------

    /// F33.9: `x = 3000, y = 200, width = 1200, height = 800, dpi = 96` is
    /// requested when the title-bar check accepts the strip.
    #[test]
    fn startup_position_example_accepted() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        assert_eq!(
            startup_position(&saved, &|_| true, &|| None),
            Some(egui::pos2(3000.0, 200.0))
        );
    }

    /// F33.9/T116 MAJOR 2: when the title-bar check rejects the strip and
    /// no fallback work area is known, the saved placement is not
    /// requested, and nothing else is either - `None`, left to winit's own
    /// default placement.
    #[test]
    fn startup_position_example_rejected_with_no_fallback_work_area() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        assert_eq!(startup_position(&saved, &|_| false, &|| None), None);
    }

    /// T116 MAJOR 2 (code reviewer, re-review of T116): when the title-bar
    /// check rejects the strip (F33.7's fallback) but a fallback work area
    /// IS known, the requested position is that work area's own top-left -
    /// not the stale saved position (which is exactly what is off-screen),
    /// and not `None` either (winit's own default placement, Finding 25's
    /// own repro, lands at an arbitrary offset from the monitor's top-left,
    /// not from its work area's, and so can still push a correctly
    /// size-clamped window's bottom edge out of the work area).
    #[test]
    fn startup_position_off_screen_uses_fallback_work_areas_top_left() {
        let saved = window_settings(placement(50000, 50000, 1200, 800, 96), false);
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 100,
                top: 50,
                right: 2020,
                bottom: 1090,
            },
            dpi: 96,
        };
        assert_eq!(
            startup_position(&saved, &|_| false, &|| Some(wa)),
            Some(egui::pos2(100.0, 50.0))
        );
    }

    /// The same off-screen fallback position, converted at the work area's
    /// own dpi (144, 150%): `rect.left = 300` physical is `200.0` logical
    /// (`300 * 96 / 144`).
    #[test]
    fn startup_position_off_screen_fallback_uses_work_areas_own_dpi() {
        let saved = window_settings(placement(50000, 50000, 1200, 800, 96), false);
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 300,
                top: 150,
                right: 4140,
                bottom: 3270,
            },
            dpi: 144,
        };
        let got = startup_position(&saved, &|_| false, &|| Some(wa)).expect("Some");
        assert!((got.x - 200.0).abs() < 0.01, "x: {got:?}");
        assert!((got.y - 100.0).abs() < 0.01, "y: {got:?}");
    }

    /// The rect passed to `on_screen` is exactly `title_bar_rect(&p)`,
    /// recorded by the closure.
    #[test]
    fn startup_position_passes_exactly_title_bar_rect_to_on_screen() {
        let p = placement(3000, 200, 1200, 800, 96);
        let saved = window_settings(p, false);
        let recorded: std::cell::Cell<Option<PxRect>> = std::cell::Cell::new(None);
        let _ = startup_position(
            &saved,
            &|r| {
                recorded.set(Some(r));
                true
            },
            &|| None,
        );
        assert_eq!(recorded.get(), Some(title_bar_rect(&p)));
    }

    /// At dpi 144 (150 %), `x = 3000` gives `2000.0` points
    /// (`3000 * 96 / 144`).
    #[test]
    fn startup_position_at_dpi_144() {
        let saved = window_settings(placement(3000, 1800, 1200, 800, 144), false);
        assert_eq!(
            startup_position(&saved, &|_| true, &|| None),
            Some(egui::pos2(2000.0, 1200.0))
        );
    }

    /// Without a valid placement, `startup_position` returns `None` and
    /// never calls `on_screen` or `fallback_work_area` at all.
    #[test]
    fn startup_position_none_without_valid_placement_never_calls_on_screen() {
        let called = std::cell::Cell::new(false);
        let got = startup_position(
            &WindowSettings::default(),
            &|_| {
                called.set(true);
                true
            },
            &|| panic!("fallback_work_area must not be consulted without a valid placement"),
        );
        assert_eq!(got, None);
        assert!(!called.get());
    }

    /// The same gap as `startup_size_raw_none_for_a_present_but_out_of_range_
    /// value` above, for `startup_position`: a present-but-out-of-range
    /// `width = 50` gives `None` and - same as the "every field missing"
    /// case just above - `on_screen` is never called, since `normal()`'s own
    /// range check must be what stops this, not `on_screen` happening to
    /// reject the strip.
    #[test]
    fn startup_position_none_for_a_present_but_out_of_range_value_never_calls_on_screen() {
        let saved = window_settings(placement(3000, 200, 50, 800, 96), false);
        let called = std::cell::Cell::new(false);
        let got = startup_position(
            &saved,
            &|_| {
                called.set(true);
                true
            },
            &|| None,
        );
        assert_eq!(got, None);
        assert!(!called.get());
    }

    // ---- first_run_position (T121 review, MAJOR's positioning nice-to-have)

    /// Not a first run - `None`, and `fallback_work_area` is never consulted.
    #[test]
    fn first_run_position_none_when_saved_has_a_usable_placement() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let got = first_run_position(&saved, &|| {
            panic!("fallback_work_area must not be consulted with a usable saved placement")
        });
        assert_eq!(got, None);
    }

    /// A first run with no monitor info either - "fail open".
    #[test]
    fn first_run_position_none_when_fallback_work_area_is_none() {
        assert_eq!(
            first_run_position(&WindowSettings::default(), &|| None),
            None
        );
    }

    /// A first run with a known work area: the requested position is that
    /// work area's own top-left, converted at its own dpi - the same
    /// fallback `startup_position` uses for F33.7's "monitor is gone" case.
    #[test]
    fn first_run_position_uses_the_work_areas_top_left() {
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 100,
                top: 50,
                right: 1380,
                bottom: 738,
            },
            dpi: 96,
        };
        assert_eq!(
            first_run_position(&WindowSettings::default(), &|| Some(wa)),
            Some(egui::pos2(100.0, 50.0))
        );
    }

    /// Converted at the work area's own dpi (144, 150%): `rect.left = 300`
    /// physical is `200.0` logical (`300 * 96 / 144`).
    #[test]
    fn first_run_position_uses_the_work_areas_own_dpi() {
        let wa = MonitorWorkArea {
            rect: PxRect {
                left: 300,
                top: 150,
                right: 4140,
                bottom: 3270,
            },
            dpi: 144,
        };
        let got = first_run_position(&WindowSettings::default(), &|| Some(wa)).expect("Some");
        assert!((got.x - 200.0).abs() < 0.01, "x: {got:?}");
        assert!((got.y - 100.0).abs() < 0.01, "y: {got:?}");
    }

    // ---- startup_fix ------------------------------------------------------

    /// F33.9: saved normal at (3000, 200); reported at (2000, 133.3) points
    /// with `pixels_per_point` 1.5 - physical (3000, 200), matching exactly:
    /// no command.
    #[test]
    fn startup_fix_example_matching_position_no_command() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let outer =
            egui::Rect::from_min_size(egui::pos2(2000.0, 133.333_33), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.5, Some(false));
        assert!(startup_fix(&saved, &info, 1.5, &|_| true).is_empty());
    }

    /// F33.9: the same saved placement, reported at (2000, 200) points with
    /// `pixels_per_point` 1.0: one `OuterPosition((3000, 200))`.
    #[test]
    fn startup_fix_example_mismatched_position_gives_outer_position() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let outer = egui::Rect::from_min_size(egui::pos2(2000.0, 200.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(false));
        assert_eq!(
            startup_fix(&saved, &info, 1.0, &|_| true),
            vec![egui::ViewportCommand::OuterPosition(egui::pos2(
                3000.0, 200.0
            ))]
        );
    }

    /// A 2 px difference (at `pixels_per_point` 1.0, so points equal
    /// physical pixels here) gives no command; a 3 px one gives
    /// `OuterPosition`.
    #[test]
    fn startup_fix_threshold_2px_none_3px_outer_position() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);

        let outer_2px =
            egui::Rect::from_min_size(egui::pos2(2998.0, 200.0), egui::vec2(800.0, 600.0));
        let info_2px = viewport_info(outer_2px, outer_2px, 1.0, Some(false));
        assert!(
            startup_fix(&saved, &info_2px, 1.0, &|_| true).is_empty(),
            "a 2 px difference must give no command"
        );

        let outer_3px =
            egui::Rect::from_min_size(egui::pos2(2997.0, 200.0), egui::vec2(800.0, 600.0));
        let info_3px = viewport_info(outer_3px, outer_3px, 1.0, Some(false));
        assert_eq!(
            startup_fix(&saved, &info_3px, 1.0, &|_| true),
            vec![egui::ViewportCommand::OuterPosition(egui::pos2(
                3000.0, 200.0
            ))],
            "a 3 px difference must give OuterPosition"
        );
    }

    /// MINOR 1 (code reviewer): every other test uses `pixels_per_point =
    /// 1.0`, which would hide a mutation dropping the `/ ppp` scale division
    /// in `target`'s computation entirely, or hardcoding `1.0` in its place.
    /// Saved normal placement at physical (3000, 200); the window reported
    /// at LOGICAL (1000, 100) points with `pixels_per_point = 1.5` (so
    /// physical (1500, 150) - far enough from (3000, 200) to trigger the
    /// fix): `target = pos2(3000 / 1.5, 200 / 1.5) = (2000.0, 133.333...)`.
    #[test]
    fn startup_fix_scaled_ppp_outer_position() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.5, Some(false));
        let got = startup_fix(&saved, &info, 1.5, &|_| true);
        assert_eq!(got.len(), 1, "expected exactly one OuterPosition: {got:?}");
        match got[0] {
            egui::ViewportCommand::OuterPosition(p) => {
                assert!((p.x - 2000.0).abs() < 0.01, "x: {p:?}");
                assert!((p.y - 133.333_33).abs() < 0.01, "y: {p:?}");
            }
            ref other => panic!("expected OuterPosition, got {other:?}"),
        }
    }

    /// T125 (F33, Finding 34): saved maximized, position already matching
    /// (same placement `startup_fix_example_matching_position_no_command`
    /// uses for the non-maximized case): `Maximized(true)` alone - the
    /// window is never already maximized when this runs any more (`main.rs`
    /// no longer requests it up front), so there is no "already correct,
    /// skip" case the way there briefly was before T125; maximizing is
    /// always needed once, whenever `saved.maximized`.
    #[test]
    fn startup_fix_maximized_on_screen_matching_position_sends_maximize_only() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), true);
        let outer =
            egui::Rect::from_min_size(egui::pos2(2000.0, 133.333_33), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.5, Some(false));
        assert_eq!(
            startup_fix(&saved, &info, 1.5, &|_| true),
            vec![egui::ViewportCommand::Maximized(true)]
        );
    }

    /// T125: the same saved maximized placement, reported at a mismatched
    /// position (same placement/report `startup_fix_example_mismatched_
    /// position_gives_outer_position` uses for the non-maximized case):
    /// `OuterPosition` first, to put the still-normal-sized window exactly
    /// where it was saved, then `Maximized(true)`.
    #[test]
    fn startup_fix_maximized_on_screen_mismatched_position_sends_position_then_maximize() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), true);
        let outer = egui::Rect::from_min_size(egui::pos2(2000.0, 200.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(false));
        assert_eq!(
            startup_fix(&saved, &info, 1.0, &|_| true),
            vec![
                egui::ViewportCommand::OuterPosition(egui::pos2(3000.0, 200.0)),
                egui::ViewportCommand::Maximized(true),
            ]
        );
    }

    /// MINOR 1, maximized path: the same scale-conversion exposure as
    /// `startup_fix_scaled_ppp_outer_position` above (`target`'s `/ ppp`
    /// division is the exact same code either way, maximized or not), now
    /// through the maximized branch.
    #[test]
    fn startup_fix_scaled_ppp_maximized_sends_position_then_maximize() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), true);
        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.5, Some(false));
        let got = startup_fix(&saved, &info, 1.5, &|_| true);
        assert_eq!(
            got.len(),
            2,
            "expected OuterPosition then Maximized: {got:?}"
        );
        assert_eq!(got[1], egui::ViewportCommand::Maximized(true));
        match got[0] {
            egui::ViewportCommand::OuterPosition(p) => {
                assert!((p.x - 2000.0).abs() < 0.01, "x: {p:?}");
                assert!((p.y - 133.333_33).abs() < 0.01, "y: {p:?}");
            }
            ref other => panic!("expected OuterPosition, got {other:?}"),
        }
    }

    /// T125: `startup_fix` no longer looks at `info.maximized` at all for
    /// the on-screen branch (an earlier version used it to detect an
    /// already-correct maximized window and skip the fix - no longer
    /// possible, since the window is never already maximized here any more).
    /// Same matching-position placement as `startup_fix_maximized_on_screen_
    /// matching_position_sends_maximize_only` above, but with
    /// `info.maximized` hand-set to `Some(true)` (a value that can no longer
    /// occur for real at this point, but a pure function must still behave
    /// predictably if given it): still exactly `Maximized(true)`, not
    /// nothing - pins that this branch's result depends only on `saved` and
    /// the reported position, never on the reported maximized flag.
    #[test]
    fn startup_fix_maximized_on_screen_ignores_reported_maximized_flag() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), true);
        let outer =
            egui::Rect::from_min_size(egui::pos2(2000.0, 133.333_33), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.5, Some(true));
        assert_eq!(
            startup_fix(&saved, &info, 1.5, &|_| true),
            vec![egui::ViewportCommand::Maximized(true)]
        );
    }

    #[test]
    fn startup_fix_nothing_when_on_screen_rejects_strip() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let outer = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(false));
        assert!(startup_fix(&saved, &info, 1.0, &|_| false).is_empty());
    }

    /// T125 (F33, Finding 34): F33.7's "monitor is gone" scenario for a
    /// window saved maximized - `on_screen` rejects the strip (the saved
    /// spot is off every monitor): `[Maximized(true)]` alone, with no
    /// `OuterPosition` at all (there is genuinely no valid position to move
    /// to, so this stays a same-monitor state fix, not a move - F33.7:
    /// "there is no first-frame move") and no `Visible` bracket (T117,
    /// Finding 26: that bracket caused a foreground-focus regression - see
    /// `startup_fix`'s own doc comment - and keeping this invisible is now
    /// `main.rs`'s/`ui/mod.rs`'s job, via a DWM window-cloak, entirely
    /// outside this function). Unlike before T125, this no longer depends on
    /// what `info.maximized` reports (the three variants below all give the
    /// same result) - the window is never already maximized at this point,
    /// so there is nothing to detect.
    #[test]
    fn startup_fix_off_screen_saved_maximized_sends_maximize_reported_maximized() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), true);
        let outer = egui::Rect::from_min_size(egui::pos2(-11.0, -11.0), egui::vec2(1522.0, 1106.0));
        let info = viewport_info(outer, outer, 1.0, Some(true));
        assert_eq!(
            startup_fix(&saved, &info, 1.0, &|_| false),
            vec![egui::ViewportCommand::Maximized(true)]
        );
    }

    /// The companion case: `on_screen` rejects the strip, saved maximized,
    /// this first frame reports the window as *not* maximized
    /// (`info.maximized == Some(false)`) - still `[Maximized(true)]` (T125:
    /// no longer gated on the reported flag, unlike before T125, when this
    /// case sent nothing).
    #[test]
    fn startup_fix_off_screen_saved_maximized_sends_maximize_reported_not_maximized() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), true);
        let outer = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(false));
        assert_eq!(
            startup_fix(&saved, &info, 1.0, &|_| false),
            vec![egui::ViewportCommand::Maximized(true)]
        );
    }

    /// The same off-screen scenario, but `saved.maximized` is false (an
    /// off-screen saved *normal* position): kept exactly as before this
    /// fix - no command at all, since F33.7 only calls for the saved size to
    /// still apply, with no maximize state to reconcile.
    #[test]
    fn startup_fix_off_screen_saved_not_maximized_sends_nothing() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), false);
        let outer = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(true));
        assert!(startup_fix(&saved, &info, 1.0, &|_| false).is_empty());
    }

    /// T125: `info.maximized == None` (the window's maximized state isn't
    /// known yet on this frame) is, like `Some(true)`/`Some(false)` above,
    /// no longer relevant to this branch at all - still `[Maximized(true)]`.
    #[test]
    fn startup_fix_off_screen_saved_maximized_sends_maximize_reported_state_unknown() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), true);
        let outer = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, None);
        assert_eq!(
            startup_fix(&saved, &info, 1.0, &|_| false),
            vec![egui::ViewportCommand::Maximized(true)]
        );
    }

    /// The outer_rect/native_pixels_per_point check must still run BEFORE
    /// the off-screen check, so a minimized window (no `outer_rect`) with an
    /// off-screen, saved-maximized placement still sends nothing - the
    /// maximize command must never fire against incomplete info, even
    /// though `saved.maximized` alone would otherwise satisfy the
    /// off-screen branch's own guard.
    #[test]
    fn startup_fix_off_screen_saved_maximized_but_outer_rect_missing_sends_nothing() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), true);
        let info = egui::ViewportInfo {
            outer_rect: None,
            inner_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1.0, 1.0),
            )),
            native_pixels_per_point: Some(1.0),
            maximized: Some(true),
            minimized: Some(true),
            fullscreen: Some(false),
            ..Default::default()
        };
        assert!(startup_fix(&saved, &info, 1.0, &|_| false).is_empty());
    }

    #[test]
    fn startup_fix_nothing_when_outer_rect_missing() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let info = egui::ViewportInfo {
            outer_rect: None,
            inner_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1.0, 1.0),
            )),
            native_pixels_per_point: Some(1.0),
            maximized: Some(false),
            minimized: Some(false),
            fullscreen: Some(false),
            ..Default::default()
        };
        assert!(startup_fix(&saved, &info, 1.0, &|_| true).is_empty());
    }

    #[test]
    fn startup_fix_nothing_when_native_pixels_per_point_missing() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), false);
        let outer = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let info = egui::ViewportInfo {
            outer_rect: Some(outer),
            inner_rect: Some(outer),
            native_pixels_per_point: None,
            maximized: Some(false),
            minimized: Some(false),
            fullscreen: Some(false),
            ..Default::default()
        };
        assert!(startup_fix(&saved, &info, 1.0, &|_| true).is_empty());
    }

    #[test]
    fn startup_fix_nothing_without_a_valid_placement() {
        let outer = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(false));
        assert!(startup_fix(&WindowSettings::default(), &info, 1.0, &|_| true).is_empty());
    }

    /// The same gap as `startup_size`/`startup_position` above, for
    /// `startup_fix`: a present-but-out-of-range `width = 50` gives no
    /// command, even with an `info`/`on_screen` combination that would
    /// otherwise produce one (matching position, `on_screen` accepting) -
    /// `normal()`'s own range check must be what stops this.
    #[test]
    fn startup_fix_nothing_for_a_present_but_out_of_range_value() {
        let saved = window_settings(placement(3000, 200, 50, 800, 96), false);
        let outer = egui::Rect::from_min_size(egui::pos2(3000.0, 200.0), egui::vec2(800.0, 600.0));
        let info = viewport_info(outer, outer, 1.0, Some(false));
        assert!(startup_fix(&saved, &info, 1.0, &|_| true).is_empty());
    }

    // ---- should_cloak_at_creation (T117/T125, F33, Findings 26 and 34) -----

    /// The off-screen shape `startup_fix`'s own cloak-and-maximize branch
    /// fired for even before T125: `saved.maximized` true, saved spot off
    /// every monitor.
    #[test]
    fn should_cloak_at_creation_true_for_off_screen_saved_maximized() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), true);
        assert!(should_cloak_at_creation(&saved));
    }

    /// T125 (F33, Finding 34): unlike before T125, an on-screen saved spot
    /// now needs the cloak too - `startup_fix` always maximizes a
    /// saved-maximized window with its own first-frame command now, on or
    /// off screen, since this placement (a usable saved position) is not the
    /// one case `main.rs` still requests `maximized` up front for
    /// (`should_request_maximized_at_creation`, which only fires when there
    /// is no usable saved position at all). This is the test that pins the
    /// T125 widening: before it, this exact placement answered `false`.
    #[test]
    fn should_cloak_at_creation_true_for_on_screen_saved_maximized() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), true);
        assert!(should_cloak_at_creation(&saved));
    }

    /// `saved.maximized` false: nothing for `startup_fix` to maximize, so no
    /// cloak either.
    #[test]
    fn should_cloak_at_creation_false_when_not_maximized() {
        let saved = window_settings(placement(50000, 50000, 1000, 700, 144), false);
        assert!(!should_cloak_at_creation(&saved));
    }

    /// No usable normal placement at all (`saved.normal()` is `None`), even
    /// with `maximized` true: `startup_fix` itself would return no command
    /// regardless, so there is nothing to hide either - matches
    /// `startup_fix`'s own first check, and confirms this is checked before
    /// `saved.maximized`, not short-circuited by it.
    #[test]
    fn should_cloak_at_creation_false_without_a_valid_placement() {
        let saved = WindowSettings {
            maximized: true,
            ..Default::default()
        };
        assert!(!should_cloak_at_creation(&saved));
    }

    // ---- should_request_maximized_at_creation (T125, F33, Finding 34) -----

    /// MAJOR (review round 2, T125): the exact regression this function
    /// fixes - `saved.maximized` true, but no usable saved position/size at
    /// all (`saved.normal()` is `None`, `WindowSettings::default()`'s own
    /// shape). Without this, `main.rs` would never request `maximized` up
    /// front *and* `should_cloak_at_creation`/`startup_fix` both already
    /// answer "nothing to do" for this exact shape (the test right below,
    /// and `should_cloak_at_creation_false_without_a_valid_placement`
    /// above), so the window would silently never end up maximized at all.
    #[test]
    fn should_request_maximized_at_creation_true_when_no_usable_position() {
        let saved = WindowSettings {
            maximized: true,
            ..Default::default()
        };
        assert!(should_request_maximized_at_creation(&saved));
    }

    /// The complementary case `should_cloak_at_creation_false_without_a_
    /// valid_placement` pins for `should_cloak_at_creation`: the same
    /// `saved` this test uses answers `false` there (nothing for
    /// `startup_fix`'s cloak-and-defer mechanism to work from) and `true`
    /// here (so `main.rs` requests `maximized` up front instead) - the two
    /// functions are never both `true` for the same `saved`.
    #[test]
    fn should_request_maximized_at_creation_and_should_cloak_at_creation_never_agree() {
        let saved = WindowSettings {
            maximized: true,
            ..Default::default()
        };
        assert!(should_request_maximized_at_creation(&saved));
        assert!(!should_cloak_at_creation(&saved));
    }

    /// A usable saved position/size: even with `saved.maximized` true, the
    /// cloak-and-defer mechanism (`should_cloak_at_creation`, `true` here)
    /// has somewhere to place the window non-maximized first, so the
    /// up-front request must NOT be made - this is the ordinary, T125-fixed
    /// case (previously, before this task's own fix, `main.rs` requested
    /// `maximized` up front unconditionally whenever `saved.maximized` was
    /// true, which is what caused the startup flash this task's own `T125`
    /// work fixes).
    #[test]
    fn should_request_maximized_at_creation_false_with_a_usable_position() {
        let saved = window_settings(placement(3000, 200, 1200, 800, 96), true);
        assert!(!should_request_maximized_at_creation(&saved));
        assert!(should_cloak_at_creation(&saved));
    }

    /// `saved.maximized` false: nothing to request up front either way,
    /// usable position or not.
    #[test]
    fn should_request_maximized_at_creation_false_when_not_maximized() {
        let saved = WindowSettings {
            maximized: false,
            ..Default::default()
        };
        assert!(!should_request_maximized_at_creation(&saved));
        let saved_with_position = window_settings(placement(3000, 200, 1200, 800, 96), false);
        assert!(!should_request_maximized_at_creation(&saved_with_position));
    }

    // ---- rect_on_any_monitor (Windows only) --------------------------------

    #[cfg(windows)]
    #[test]
    fn rect_on_any_monitor_true_for_a_rect_the_primary_monitor_always_contains() {
        assert!(rect_on_any_monitor(PxRect {
            left: 0,
            top: 0,
            right: 100,
            bottom: 32,
        }));
    }

    #[cfg(windows)]
    #[test]
    fn rect_on_any_monitor_false_for_a_rect_far_off_every_screen() {
        assert!(!rect_on_any_monitor(PxRect {
            left: -1_000_000,
            top: -1_000_000,
            right: -999_900,
            bottom: -999_968,
        }));
    }

    // ---- primary_monitor_work_area (Windows only) --------------------------

    /// T116: a real machine always has a primary monitor, so this must
    /// return `Some` with a sane (non-empty, in-range-DPI) work area rather
    /// than `None`.
    #[cfg(windows)]
    #[test]
    fn primary_monitor_work_area_is_some_with_a_sane_work_area_and_dpi() {
        let wa = primary_monitor_work_area().expect("a real machine has a primary monitor");
        assert!(
            wa.rect.right > wa.rect.left,
            "work area must have positive width: {wa:?}"
        );
        assert!(
            wa.rect.bottom > wa.rect.top,
            "work area must have positive height: {wa:?}"
        );
        assert!(
            (48..=960).contains(&wa.dpi),
            "dpi must be in WindowSettings::normal()'s own range: {wa:?}"
        );
    }

    // ---- win32_hwnd / set_window_cloaked's fail-open path (Windows only,
    // T175's `win32_hwnd` extraction) ------------------------------------

    /// Tester addition (T175): a fake [`raw_window_handle::HasWindowHandle`]
    /// that hands back a `RawWindowHandle::Win32` wrapping a given, made-up
    /// `isize` - no real window behind it at all. Constructing the
    /// `WindowHandle` is `unsafe` only because of `raw_window_handle`'s own
    /// lifetime/validity contract on *pointer* fields (`WindowHandle::
    /// borrow_raw`'s own doc comment); [`win32_hwnd`] itself never
    /// dereferences the value (it only reads the wrapped `isize` back out,
    /// see its own body), so this is sound even for a value that never
    /// names a real window, and makes no real Win32 call of any kind.
    #[cfg(windows)]
    struct FakeWin32Handle(std::num::NonZeroIsize);

    #[cfg(windows)]
    impl raw_window_handle::HasWindowHandle for FakeWin32Handle {
        fn window_handle(
            &self,
        ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            let raw = raw_window_handle::RawWindowHandle::Win32(
                raw_window_handle::Win32WindowHandle::new(self.0),
            );
            // SAFETY: test-only fake handle - `win32_hwnd` only reads the
            // wrapped `isize` back out of `raw` (see its own body); it
            // never dereferences it as a real window, so there is no real
            // window this borrow needs to outlive.
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
        }
    }

    /// Tester addition (T175): a fake [`raw_window_handle::HasWindowHandle`]
    /// that always fails to produce a handle at all - the "not a Win32
    /// backend, or the handle is temporarily unavailable" case both
    /// [`win32_hwnd`] and [`set_window_cloaked`] document as their own
    /// fail-open path.
    #[cfg(windows)]
    struct ErrHandle;

    #[cfg(windows)]
    impl raw_window_handle::HasWindowHandle for ErrHandle {
        fn window_handle(
            &self,
        ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }

    /// T175 code review round 2's `win32_hwnd` extraction, factored out of
    /// [`set_window_cloaked`]: the happy path actually extracts the
    /// wrapped `isize` back out of a `Win32WindowHandle`, unchanged by the
    /// refactor.
    #[cfg(windows)]
    #[test]
    fn win32_hwnd_extracts_the_wrapped_value_from_a_win32_handle() {
        let handle = FakeWin32Handle(std::num::NonZeroIsize::new(0x1234).unwrap());
        assert_eq!(win32_hwnd(&handle), Some(0x1234));
    }

    /// T175: `win32_hwnd` is `None` when the handle cannot produce a
    /// `Win32WindowHandle` at all (not a Win32 backend, or temporarily
    /// unavailable) - the same "fail open" shape every other
    /// handle-dependent function in this file uses.
    #[cfg(windows)]
    #[test]
    fn win32_hwnd_is_none_when_the_handle_cannot_produce_one() {
        assert_eq!(win32_hwnd(&ErrHandle), None);
    }

    /// T175 review (final round): confirms `set_window_cloaked`'s own
    /// pre-existing "fail open" behavior survived being refactored to
    /// delegate its extraction to `win32_hwnd` - for the one case this can
    /// prove without a real OS window (this function's own doc comment:
    /// "needs a real OS window, so this cannot be unit-tested headlessly"
    /// applies to the real-call success path, not to this early-return
    /// one). A handle that cannot produce a `Win32WindowHandle` must still
    /// make `set_window_cloaked` return `false` *before* ever reaching
    /// `DwmSetWindowAttribute` - so this test, like the fake handle above,
    /// makes no real Win32 call either.
    #[cfg(windows)]
    #[test]
    fn set_window_cloaked_fails_closed_without_a_real_win32_call_for_a_non_win32_handle() {
        assert!(!set_window_cloaked(ErrHandle, true));
    }
}
