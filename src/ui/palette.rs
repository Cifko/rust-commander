//! The `egui`-facing half of theming (F9/F13), built on top of `theme.rs`'s
//! `egui`-free [`ThemeColors`]/[`OsTheme`] (T28): [`Palette`] (one
//! `egui::Color32` per role, for the handful of places `ui/panel_view.rs`/
//! `ui/dialogs.rs`/`ui/ops_strip.rs` paint a role's colour directly, rather
//! than through `egui::Visuals`), [`visuals_for`] (the F9.9 base plus the
//! DESIGN.md section 5.2 "Colours (F9)" role-to-`egui::Visuals`-field
//! mapping table), [`apply_theme`] (applies a `Visuals` app-wide, overriding
//! egui's own light/dark style switching), [`os_theme_from`] (turns
//! `egui::Context::system_theme()`'s `Option<egui::Theme>` into `theme.rs`'s
//! `egui`-free [`OsTheme`]) and [`ThemeSync`] (DESIGN.md section 5.4 "Theme
//! sync (F13)": the atomic-theme-switch mechanism built on `apply_theme`
//! plus `egui::Context::request_discard`).
//!
//! `ui/mod.rs::CommanderApp::frame` is the one place that ties all of these
//! together, every pass of every viewport: `os_theme_from` feeds
//! `AppState::os_theme`, whose resolved colours (`AppState::current_theme`)
//! are fed to `ThemeSync::begin_pass`/`end_pass`, which hand back a
//! [`Palette`] built from whatever `egui::Visuals` is (or is about to be, on
//! the discarded pass's repeat) actually applied - see `ThemeSync`'s own doc
//! comment.

use eframe::egui;

use crate::theme::{OsTheme, Rgb, ThemeColors};

/// F19.5/T50/Q60: the app-wide container corner radius, in points - every
/// modal dialog, combo-box lists and tooltips (`menu_corner_radius`), the
/// embedded `egui::Window` fallback of the Settings/Queue windows
/// (`window_corner_radius`), and each panel's file table area (T51). The
/// same value for every theme (built-in and custom) - see [`visuals_for`].
pub const CONTAINER_RADIUS: u8 = 8;
/// F19.5/T50/Q60: the app-wide control corner radius, in points - every
/// button, selectable label (drive buttons, Settings tabs, combo-list
/// items), combo box, text field, checkbox, scroll bar (track and thumb),
/// and progress bar (`.corner_radius`, since `egui::ProgressBar` does not
/// read the style radius - see `ops_strip.rs`/`queue_view.rs`). NOT the
/// Theme tab's colour-picker buttons: egui 0.36.2 clamps those to at most
/// 2px regardless of this constant, a known, accepted exception (F19.5,
/// T57/Finding 10; fixed upstream in egui 0.37.0). The same value for every
/// theme - see [`visuals_for`].
pub const CONTROL_RADIUS: u8 = 4;

/// One `egui::Color32` per [`ThemeColors`] role - built once per frame
/// (`Palette::from`) and handed to `ui/panel_view.rs`/`ui/dialogs.rs`/
/// `ui/ops_strip.rs`'s `show` functions for the colours DESIGN.md section
/// 5.2 "Colours (F9)" says they paint directly (list background/stripe,
/// cursor fill/text, marked text, header colours, the F8 line, and error
/// text) rather than through `egui::Visuals` alone - `visuals_for` already
/// covers everything else (panel/window fill, ordinary text, widget
/// backgrounds, accent, borders).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub background: egui::Color32,
    pub text: egui::Color32,
    pub muted_text: egui::Color32,
    pub active_header: egui::Color32,
    pub list_background: egui::Color32,
    pub list_stripe: egui::Color32,
    pub cursor_background: egui::Color32,
    pub cursor_text: egui::Color32,
    pub marked_text: egui::Color32,
    pub accent: egui::Color32,
    pub widget_background: egui::Color32,
    pub dialog_background: egui::Color32,
    pub border: egui::Color32,
    pub error_text: egui::Color32,
    /// T47/F18.2/5.5 "Text on an `accent` fill": the label colour for a
    /// selected `selectable_label` painted on the `accent`-filled
    /// `selection.bg_fill` - the drive-buttons row and the Settings tab row
    /// set this on their own row's child `Ui` only
    /// (`panel_view::drive_buttons_row`, `settings_view::show_tab_row`), not
    /// app-wide (`visuals_for` does not touch `selection.stroke` - see its
    /// own doc comment and the revision note in 5.5). T54 (5.7, Q59 revised)
    /// reuses it for the same purpose in a combo list's highlighted item,
    /// via [`set_list_selection`] (`panel_view::path_header`'s drive combo,
    /// `settings_view::show_theme_section`'s theme combo).
    pub on_accent: egui::Color32,
}

impl From<&ThemeColors> for Palette {
    fn from(theme: &ThemeColors) -> Self {
        Palette {
            background: color32(theme.background),
            text: color32(theme.text),
            muted_text: color32(theme.muted_text),
            active_header: color32(theme.active_header),
            list_background: color32(theme.list_background),
            list_stripe: color32(theme.list_stripe),
            cursor_background: color32(theme.cursor_background),
            cursor_text: color32(theme.cursor_text),
            marked_text: color32(theme.marked_text),
            accent: color32(theme.accent),
            widget_background: color32(theme.widget_background),
            dialog_background: color32(theme.dialog_background),
            border: color32(theme.border),
            error_text: color32(theme.error_text),
            on_accent: color32(theme.on_accent()),
        }
    }
}

/// An opaque `egui::Color32` for `rgb` - `theme.rs` deliberately has no
/// `egui` dependency (its own module doc), so this one-line conversion lives
/// here instead.
fn color32(rgb: Rgb) -> egui::Color32 {
    egui::Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

/// Blends `color` `t` of the way towards `target` (`t == 0.0` is `color`
/// unchanged, `t == 1.0` is `target`), channel by channel. Used by
/// [`visuals_for`] for the "hovered/active: blended 15% toward `text`"
/// half of the `widgets.inactive.bg_fill`/`weak_bg_fill` mapping row, and by
/// `ui/panel_view.rs`'s table-scoped scrollbar override (T48, 5.5 "Panel
/// scrollbar") for its own "blended 30% toward `text`" hovered/dragged thumb
/// colour - `ecolor::tint_color_towards` (egui's own helper for a similar-
/// sounding purpose, e.g. `Grid::striped`) always blends towards a fixed
/// ~50/50 split for an opaque colour, not an arbitrary fraction, so it
/// doesn't fit either of those specific percentages.
pub(crate) fn blend_towards(color: egui::Color32, target: egui::Color32, t: f32) -> egui::Color32 {
    let lerp_channel = |a: u8, b: u8| -> u8 {
        (a as f32 + (b as f32 - a as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    egui::Color32::from_rgb(
        lerp_channel(color.r(), target.r()),
        lerp_channel(color.g(), target.g()),
        lerp_channel(color.b(), target.b()),
    )
}

/// F9.9's base visuals plus the DESIGN.md section 5.2 "Colours (F9)" role
/// mapping table: `egui::Visuals::dark()` when `theme.background`'s relative
/// luminance is below 0.5, `egui::Visuals::light()` otherwise (F9.9), with
/// every mapped field overridden from `theme`'s roles on top, plus the F19.5
/// app-wide corner radii (T50, "Radii in `visuals_for`"), set every call so a
/// theme switch (which rebuilds the whole `Visuals` from scratch) can never
/// silently drop them. F9.10 now holds "for colours": applying or previewing
/// a theme never changes the radii, because they are the same [`CONTAINER_RADIUS`]/
/// [`CONTROL_RADIUS`] constants for every theme. Nothing else in the base
/// `Visuals` changes.
pub fn visuals_for(theme: &ThemeColors) -> egui::Visuals {
    let mut visuals = if theme.background.relative_luminance() < 0.5 {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    let text = color32(theme.text);
    let widget_background = color32(theme.widget_background);
    let accent = color32(theme.accent);

    // `panel_fill` | `background`; `window_fill` (modals, popups, menus) |
    // `dialog_background`.
    visuals.panel_fill = color32(theme.background);
    visuals.window_fill = color32(theme.dialog_background);

    // `widgets.{noninteractive,inactive,hovered,active,open}.fg_stroke.color`
    // | `text`.
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.fg_stroke.color = text;
    }

    // `weak_text_color` | `muted_text`.
    visuals.weak_text_color = Some(color32(theme.muted_text));
    // `faint_bg_color` | `list_stripe`.
    visuals.faint_bg_color = color32(theme.list_stripe);
    // `extreme_bg_color` (text-field background) | `widget_background`.
    visuals.extreme_bg_color = widget_background;

    // `widgets.inactive.bg_fill`/`weak_bg_fill` | `widget_background`
    // (hovered/active: blended 15% toward `text`).
    visuals.widgets.inactive.bg_fill = widget_background;
    visuals.widgets.inactive.weak_bg_fill = widget_background;
    let hover_active_fill = blend_towards(widget_background, text, 0.15);
    visuals.widgets.hovered.bg_fill = hover_active_fill;
    visuals.widgets.hovered.weak_bg_fill = hover_active_fill;
    visuals.widgets.active.bg_fill = hover_active_fill;
    visuals.widgets.active.weak_bg_fill = hover_active_fill;

    // `selection.bg_fill`, `hyperlink_color`, hovered/active `bg_stroke` |
    // `accent`.
    visuals.selection.bg_fill = accent;
    visuals.hyperlink_color = accent;
    visuals.widgets.hovered.bg_stroke.color = accent;
    visuals.widgets.active.bg_stroke.color = accent;

    // `selection.stroke` and `text_cursor` are deliberately left at the base
    // visuals' own value (T47/T54, 5.5 "Text on an `accent` fill", "Not
    // global", 5.7): in egui 0.36.2 `selection.stroke` is also read by a
    // focused `TextEdit`'s border and by `ProgressBar::show_percentage()`'s
    // text, neither of which this app wants painted in `on_accent` or
    // `cursor_text` app-wide. The rows/fields/lists that need a different
    // colour instead set it on their own child `Ui` only: the drive buttons
    // (F18.2) and the Settings tab row (F14) set `palette.on_accent`
    // directly (`panel_view::drive_buttons_row`,
    // `settings_view::show_tab_row`); the two combo lists and four text
    // fields T54 (5.7, Q59 revised) fixes use [`set_list_selection`]/
    // [`set_text_field_selection`] below for the same reason.

    // `widgets.noninteractive.bg_stroke.color`, `window_stroke.color` |
    // `border`.
    visuals.widgets.noninteractive.bg_stroke.color = color32(theme.border);
    visuals.window_stroke.color = color32(theme.border);

    // `error_fg_color` | `error_text`.
    visuals.error_fg_color = color32(theme.error_text);

    // F19.5/T50: the app-wide corner radii, the same for every theme. Set
    // every call (not once elsewhere, e.g. `main.rs`) because `apply_theme`
    // replaces the whole `Visuals` on every theme switch, which would
    // otherwise silently drop a once-only setting back to egui's own
    // defaults (5.6 "Radii in `visuals_for`").
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = egui::CornerRadius::same(CONTROL_RADIUS);
    }
    visuals.window_corner_radius = egui::CornerRadius::same(CONTAINER_RADIUS);
    visuals.menu_corner_radius = egui::CornerRadius::same(CONTAINER_RADIUS);

    visuals
}

/// Applies `theme`'s [`visuals_for`] app-wide, via `egui::Context::
/// all_styles_mut` (both the light and dark style slots), so egui's own
/// light/dark style switching (which would otherwise silently undo a
/// `ctx.style_mut`-only change whenever `ctx.system_theme()`/the requested
/// theme flips) can never override it - DESIGN.md section 5.2's "Colours
/// (F9)" rule.
pub fn apply_theme(ctx: &egui::Context, theme: &ThemeColors) {
    let visuals = visuals_for(theme);
    ctx.all_styles_mut(|style| style.visuals = visuals.clone());
}

/// T54 (5.7, Q59 revised): sets a focused `TextEdit`'s selection/border and
/// caret colours on `visuals` - call only on a `Ui` that holds nothing but
/// one enabled text field (`ui.scope(|ui| { set_text_field_selection(ui.
/// visuals_mut(), palette); <field> })`), never app-wide (`visuals_for`/
/// `apply_theme` do not call this). `selection.bg_fill` becomes
/// `palette.cursor_background`, and both `selection.stroke.color` (the
/// selected text's own colour and the focused field's border) and
/// `text_cursor.stroke.color` (the caret, a separate field egui does not
/// recolour along with `selection.stroke`) become `palette.cursor_text` -
/// so selected text, the border and the caret all read like the panel's own
/// cursor row. Stroke widths and every other field are left unchanged. The
/// four call sites are listed in 5.7 "Text fields: where".
pub fn set_text_field_selection(visuals: &mut egui::Visuals, palette: &Palette) {
    visuals.selection.bg_fill = palette.cursor_background;
    visuals.selection.stroke.color = palette.cursor_text;
    visuals.text_cursor.stroke.color = palette.cursor_text;
}

/// T54 (5.7, Q59 revised): sets a combo list's highlighted-item text colour
/// on `visuals` - call as the first statement inside a `ComboBox::show_ui`
/// closure (`set_list_selection(ui.visuals_mut(), palette);`), never
/// app-wide. Only `selection.stroke.color` changes, to `palette.on_accent`;
/// `selection.bg_fill` is left at `visuals_for`'s own `accent` value (this is
/// the T47 rule, kept here on the list's own `Ui` instead of app-wide). The
/// two call sites are listed in 5.7 "Combo lists: where".
pub fn set_list_selection(visuals: &mut egui::Visuals, palette: &Palette) {
    visuals.selection.stroke.color = palette.on_accent;
}

/// T55/F19 Finding 8: how far [`progress_bar_fill`] blends `accent` toward
/// `widget_background`. `ProgressBar::show_percentage()`'s digits are
/// painted in the base `selection.stroke` colour (`visuals_for`'s "Not
/// global" rule above never touches it, so a focused `TextEdit`'s border
/// doesn't also change - 5.7), which stays fixed; only the bar's own fill
/// moves, toward whichever of `accent`/`widget_background` keeps the digits
/// readable. Measured with `theme::contrast_ratio` against each built-in's
/// base digit colour (`egui::Visuals::{dark,light}().selection.stroke.
/// color`): at `0.6`, Dark's `#C0DEFF` on `#2F716F` is 4.08:1, Light's
/// `#00537D` on `#ABB6E5` is 4.17:1, Warm Paper's `#00537D` on `#B696D7` is
/// 3.29:1 - all well above the pre-fix plain-`accent` fill's 1.31:1/1.91:1/
/// 1.17:1, and at least 3:1 everywhere, though Warm Paper falls short of
/// AA's 4.5:1 "normal text" threshold - the one that actually applies here,
/// since these digits are painted at `TextStyle::Button` (~14px regular
/// weight), below WCAG's own "large text" bar of ~18pt/24px regular or
/// ~14pt/18.66px bold. Pushing higher does clear 4.5:1 for Warm Paper too
/// (measured up to `0.8`, 4.62:1), but also pushes the fill-vs-track
/// contrast (the filled portion against `widget_background`, i.e.
/// `ProgressBar`'s own unfilled background) down to about 1.26:1 (Light) to
/// 1.54:1 (Dark) across the themes, which starts to erase the "the fill
/// length itself shows progress" signal Finding 8 notes as the reason this
/// isn't a blocking/information-loss bug in the first place - trading one
/// legibility regression for a worse one. `0.6` is the highest ratio tried
/// that still keeps fill-vs-track contrast about 1.6:1 or more everywhere
/// while clearing 3:1 (and nearly 4.5:1) for the digits.
///
/// 4.5:1 isn't reachable in every theme this way (option (a), see
/// [`progress_bar_fill`]'s own doc comment): in Light and Warm Paper the
/// base digit colour is itself dark (low luminance), so reaching 4.5:1
/// against it would need the fill's own luminance to climb high enough that
/// fill-vs-track contrast falls to roughly 1.4:1-1.5:1 at best, in any fill
/// colour, not just this blend - one fixed digit colour fundamentally can't
/// read well against both a light fill and a light track at once past a
/// certain point. Only option (b) (recolouring the digits themselves,
/// rejected below) could reach 4.5:1 everywhere while keeping the fill
/// clearly visible against its track.
pub(crate) const PROGRESS_BAR_FILL_BLEND: f32 = 0.6;

/// T55/F19 Finding 8: the running-job progress bar's own fill colour -
/// `accent` blended [`PROGRESS_BAR_FILL_BLEND`] of the way toward
/// `widget_background` (see that constant's doc comment for the measured
/// contrast ratios behind the chosen ratio) - set via `egui::ProgressBar::
/// fill` at both call sites (`ops_strip.rs`'s running-job bar, `queue_view.
/// rs`'s Queue-window one) in place of `ProgressBar`'s own default (egui's
/// `visuals.selection.bg_fill`, i.e. plain `accent`), so `ProgressBar::
/// show_percentage()`'s digits - still painted in the untouched base
/// `selection.stroke` colour, unaffected by this function - read clearly
/// once the bar fills past its own label. This is the Finding's option (a):
/// a lighter fill the existing digit colour already reads on, rather than
/// option (b) (painting the digits ourselves in a theme-derived colour,
/// which `show_percentage()` doesn't support without reimplementing it).
pub(crate) fn progress_bar_fill(palette: &Palette) -> egui::Color32 {
    blend_towards(
        palette.accent,
        palette.widget_background,
        PROGRESS_BAR_FILL_BLEND,
    )
}

/// F37.15's three file-compare tints, derived from the active theme's own
/// palette (T156) - no new theme roles, so every built-in and custom theme
/// gets them for free and they change live with the theme, same as every
/// other [`Palette`] field. `line`/`filler` are used from T156 on; `char` is
/// unused until T157 adds character-level highlighting, but is included now
/// since F37.15 defines the whole trio together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DiffColors {
    /// A difference row's own background, behind the side(s) that have a
    /// line there (F37.6).
    pub(crate) line: egui::Color32,
    /// An inserted/deleted character's own background, painted over `line`
    /// (F37.6/F37.7). Unused before T157.
    pub(crate) char: egui::Color32,
    /// A filler row's background - the side with fewer lines in a
    /// difference, below its own last line (F37.6).
    pub(crate) filler: egui::Color32,
}

/// F37.15's exact formulas: `diff_line = blend_towards(list_background,
/// accent, 0.18)`, `diff_char = blend_towards(list_background, accent,
/// 0.45)`, `diff_filler = blend_towards(list_background, muted_text, 0.12)`.
pub(crate) fn diff_colors(palette: &Palette) -> DiffColors {
    DiffColors {
        line: blend_towards(palette.list_background, palette.accent, 0.18),
        char: blend_towards(palette.list_background, palette.accent, 0.45),
        filler: blend_towards(palette.list_background, palette.muted_text, 0.12),
    }
}

/// `theme.rs`'s `egui`-free mirror of `egui::Context::system_theme()`'s
/// result (F9.2): `Some(Dark)` -> `OsTheme::Dark`, `Some(Light)` ->
/// `OsTheme::Light`, `None` (no OS preference known yet, e.g. before the
/// first frame, or a platform/windowing backend that never reports one) ->
/// `OsTheme::Unknown`.
pub fn os_theme_from(theme: Option<egui::Theme>) -> OsTheme {
    match theme {
        Some(egui::Theme::Dark) => OsTheme::Dark,
        Some(egui::Theme::Light) => OsTheme::Light,
        None => OsTheme::Unknown,
    }
}

/// DESIGN.md section 5.4 "Theme sync (F13)": the mechanism behind F13.1's
/// "no painted frame ever mixes old and new colours". One `ThemeSync`
/// belongs to `ui/mod.rs::CommanderApp`, shared by every viewport (the main
/// window and, from T35 onward, the Settings/Queue windows), since
/// [`apply_theme`] itself is already app-wide (`egui::Context::
/// all_styles_mut`) rather than per-viewport.
///
/// Tracks the [`ThemeColors`] the currently-applied `egui::Visuals` was last
/// built from. [`Self::begin_pass`] and [`Self::end_pass`] both compare that
/// against a freshly resolved theme and, only when they differ, call
/// [`apply_theme`] and `egui::Context::request_discard` together - so
/// whichever pass sees the mismatch is immediately re-run (F13.1's "the
/// first frame painted after the change shows only the new theme's colours
/// in every open window"), rather than only taking full effect starting the
/// *next* frame the way the pre-T32 `apply_theme`+`request_repaint`
/// combination did. `egui::Options::max_passes`'s default of 2 is enough: a
/// repeat pass gets no input (`RawInput::take` only ever hands events to a
/// pass's first run), so it can never itself observe a further theme change
/// and ask for a second discard.
#[derive(Debug, Default)]
pub struct ThemeSync {
    /// The theme the currently-applied style was last built from, or `None`
    /// before the first call to [`Self::begin_pass`]/[`Self::end_pass`].
    applied: Option<ThemeColors>,
}

impl ThemeSync {
    pub fn new() -> Self {
        Self { applied: None }
    }

    /// Called once, at the very start of a pass, before any of that pass's
    /// `Ui` is built. If `theme` (this pass's freshly resolved
    /// `AppState::current_theme()`) differs from the theme the
    /// currently-applied style was last built with, applies it right away
    /// and requests a discard, so this pass is immediately re-run from the
    /// new style (F13.1) rather than painting a mix of old (already-applied
    /// `egui::Visuals`-derived widgets from before this call) and new (this
    /// pass's own [`Palette`], built from the value this returns) colours.
    /// Returns the theme this pass's `Ui`/[`Palette`] should actually be
    /// built from - `*theme` either way, since a discarded pass is re-run
    /// with the very style just applied, and an undiscarded one is already
    /// showing it.
    pub fn begin_pass(&mut self, ctx: &egui::Context, theme: &ThemeColors) -> ThemeColors {
        if self.applied.as_ref() != Some(theme) {
            apply_theme(ctx, theme);
            self.applied = Some(*theme);
            ctx.request_discard("theme changed");
        }
        *theme
    }

    /// Called once, as the very last statement of a pass (after everything
    /// else the pass built, including any child viewport whose own content
    /// could have changed the theme along the way, e.g. OK in a Settings
    /// window). `built_with` is what [`Self::begin_pass`] returned earlier
    /// in this same pass; `theme` is `AppState::current_theme()` resolved
    /// again now. If they differ - something later in the pass changed the
    /// theme being shown, after the pass had already been built from
    /// `built_with` - applies `theme` and requests a discard, exactly like
    /// `begin_pass`, so this pass's repeat (and so everything it painted) is
    /// also built from the new style.
    ///
    /// Deliberately compares against the `built_with` the caller passes in,
    /// not `self.applied`: because one `ThemeSync` is shared by every
    /// viewport, `self.applied` can have already moved on to a *different*
    /// change (applied by another viewport's own `begin_pass`/`end_pass`
    /// pair earlier in the same event-loop iteration) by the time this call
    /// happens - `built_with` is always this specific pass's own baseline.
    pub fn end_pass(&mut self, ctx: &egui::Context, built_with: &ThemeColors, theme: &ThemeColors) {
        if built_with != theme {
            apply_theme(ctx, theme);
            self.applied = Some(*theme);
            ctx.request_discard("theme changed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT, WARM_PAPER};

    #[test]
    fn os_theme_from_all_three_inputs() {
        assert_eq!(os_theme_from(Some(egui::Theme::Dark)), OsTheme::Dark);
        assert_eq!(os_theme_from(Some(egui::Theme::Light)), OsTheme::Light);
        assert_eq!(os_theme_from(None), OsTheme::Unknown);
    }

    #[test]
    fn palette_from_theme_colors_matches_every_role() {
        let palette = Palette::from(&LIGHT);
        assert_eq!(palette.background, color32(LIGHT.background));
        assert_eq!(palette.text, color32(LIGHT.text));
        assert_eq!(palette.muted_text, color32(LIGHT.muted_text));
        assert_eq!(palette.active_header, color32(LIGHT.active_header));
        assert_eq!(palette.list_background, color32(LIGHT.list_background));
        assert_eq!(palette.list_stripe, color32(LIGHT.list_stripe));
        assert_eq!(palette.cursor_background, color32(LIGHT.cursor_background));
        assert_eq!(palette.cursor_text, color32(LIGHT.cursor_text));
        assert_eq!(palette.marked_text, color32(LIGHT.marked_text));
        assert_eq!(palette.accent, color32(LIGHT.accent));
        assert_eq!(palette.widget_background, color32(LIGHT.widget_background));
        assert_eq!(palette.dialog_background, color32(LIGHT.dialog_background));
        assert_eq!(palette.border, color32(LIGHT.border));
        assert_eq!(palette.error_text, color32(LIGHT.error_text));
        assert_eq!(palette.on_accent, color32(LIGHT.on_accent()));
    }

    /// T47/F18.2 (F19.1 for `Warm Paper`): `Palette::from`'s `on_accent`
    /// field matches the F9/F19.1 table's built-in values for all three
    /// built-ins (`ThemeColors::on_accent` itself is covered by
    /// `tests/theme.rs`).
    #[test]
    fn palette_from_theme_colors_sets_on_accent_for_all_built_ins() {
        assert_eq!(
            Palette::from(&LIGHT).on_accent,
            egui::Color32::from_rgb(0xFF, 0xFF, 0xFF)
        );
        assert_eq!(
            Palette::from(&DARK).on_accent,
            egui::Color32::from_rgb(0x20, 0x23, 0x2B)
        );
        assert_eq!(
            Palette::from(&WARM_PAPER).on_accent,
            egui::Color32::from_rgb(0xFF, 0xFD, 0xF8)
        );
    }

    /// F9.9: `DARK`'s low-luminance `background` picks the dark base
    /// visuals; `LIGHT`'s and `WARM_PAPER`'s (F19) pick the light one.
    #[test]
    fn visuals_for_picks_the_right_base() {
        assert!(visuals_for(&DARK).dark_mode);
        assert!(!visuals_for(&LIGHT).dark_mode);
        assert!(!visuals_for(&WARM_PAPER).dark_mode);
    }

    /// The 5.2 mapping table's fields, for every built-in (F19: including
    /// `WARM_PAPER`): every field set straight from a role equals that
    /// role's colour, and the accent-styled hovered/active `bg_stroke`
    /// colours also match `accent` even though their `width` is left at the
    /// base visuals' own value (F9.10: only colours change).
    #[test]
    fn visuals_for_sets_every_mapped_field() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let visuals = visuals_for(theme);
            assert_eq!(visuals.panel_fill, color32(theme.background));
            assert_eq!(visuals.window_fill, color32(theme.dialog_background));
            for widget in [
                &visuals.widgets.noninteractive,
                &visuals.widgets.inactive,
                &visuals.widgets.hovered,
                &visuals.widgets.active,
                &visuals.widgets.open,
            ] {
                assert_eq!(widget.fg_stroke.color, color32(theme.text));
            }
            assert_eq!(visuals.weak_text_color, Some(color32(theme.muted_text)));
            assert_eq!(visuals.faint_bg_color, color32(theme.list_stripe));
            assert_eq!(visuals.extreme_bg_color, color32(theme.widget_background));
            assert_eq!(
                visuals.widgets.inactive.bg_fill,
                color32(theme.widget_background)
            );
            assert_eq!(
                visuals.widgets.inactive.weak_bg_fill,
                color32(theme.widget_background)
            );
            assert_eq!(visuals.selection.bg_fill, color32(theme.accent));
            assert_eq!(visuals.hyperlink_color, color32(theme.accent));
            assert_eq!(
                visuals.widgets.hovered.bg_stroke.color,
                color32(theme.accent)
            );
            assert_eq!(
                visuals.widgets.active.bg_stroke.color,
                color32(theme.accent)
            );
            assert_eq!(
                visuals.widgets.noninteractive.bg_stroke.color,
                color32(theme.border)
            );
            assert_eq!(visuals.window_stroke.color, color32(theme.border));
            assert_eq!(visuals.error_fg_color, color32(theme.error_text));

            // hovered/active bg_fill/weak_bg_fill: blended 15% toward
            // `text`, not left equal to `widget_background` outright.
            let expected =
                blend_towards(color32(theme.widget_background), color32(theme.text), 0.15);
            assert_eq!(visuals.widgets.hovered.bg_fill, expected);
            assert_eq!(visuals.widgets.hovered.weak_bg_fill, expected);
            assert_eq!(visuals.widgets.active.bg_fill, expected);
            assert_eq!(visuals.widgets.active.weak_bg_fill, expected);
        }
    }

    /// F19.5/T50: `visuals_for` sets the two app-wide corner-radius
    /// constants - `CONTROL_RADIUS` on all five widget states,
    /// `CONTAINER_RADIUS` for `window_corner_radius`/`menu_corner_radius` -
    /// the same for every built-in and for a custom theme (the radii never
    /// differ between themes, 5.6 "Radii in `visuals_for`"). Also re-checks
    /// the T47 guard: `selection.stroke` is still untouched, so the radius
    /// change doesn't reopen that regression.
    #[test]
    fn visuals_for_sets_the_f19_corner_radii_for_every_theme() {
        let custom = custom_theme_with_bright_accent();
        for theme in [&LIGHT, &DARK, &WARM_PAPER, &custom] {
            let visuals = visuals_for(theme);
            for widget in [
                &visuals.widgets.noninteractive,
                &visuals.widgets.inactive,
                &visuals.widgets.hovered,
                &visuals.widgets.active,
                &visuals.widgets.open,
            ] {
                assert_eq!(
                    widget.corner_radius,
                    egui::CornerRadius::same(CONTROL_RADIUS)
                );
            }
            assert_eq!(
                visuals.window_corner_radius,
                egui::CornerRadius::same(CONTAINER_RADIUS)
            );
            assert_eq!(
                visuals.menu_corner_radius,
                egui::CornerRadius::same(CONTAINER_RADIUS)
            );

            let base = if theme.background.relative_luminance() < 0.5 {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            assert_eq!(visuals.selection.stroke, base.selection.stroke);
        }
    }

    /// T47/F18.2's "Not global" rule (5.5): `visuals_for` must not touch
    /// `selection.stroke` at all, so it stays exactly the base
    /// `egui::Visuals::light()`/`::dark()` value - the guard against the
    /// global `on_accent` override (the first version of this task, which
    /// broke a focused `TextEdit`'s border and the ops-strip progress bar's
    /// percentage text) coming back. Also run for `WARM_PAPER` (F19/T49),
    /// which picks the same light base as `LIGHT`.
    /// T54: extended to also guard `text_cursor` (the caret's own field,
    /// separate from `selection.stroke` - see [`set_text_field_selection`]'s
    /// doc comment), so a regression that moved the old `on_accent`-everywhere
    /// mistake onto `text_cursor` instead would also be caught.
    #[test]
    fn visuals_for_does_not_touch_selection_stroke() {
        assert_eq!(
            visuals_for(&LIGHT).selection.stroke,
            egui::Visuals::light().selection.stroke
        );
        assert_eq!(
            visuals_for(&DARK).selection.stroke,
            egui::Visuals::dark().selection.stroke
        );
        assert_eq!(
            visuals_for(&WARM_PAPER).selection.stroke,
            egui::Visuals::light().selection.stroke
        );
        assert_eq!(
            visuals_for(&LIGHT).text_cursor,
            egui::Visuals::light().text_cursor
        );
        assert_eq!(
            visuals_for(&DARK).text_cursor,
            egui::Visuals::dark().text_cursor
        );
        assert_eq!(
            visuals_for(&WARM_PAPER).text_cursor,
            egui::Visuals::light().text_cursor
        );
    }

    /// A custom theme for the T54 helper tests below: `LIGHT`'s values with
    /// a bright yellow `accent` (the DESIGN.md task entry's own example),
    /// which neither helper even reads - only `cursor_background`/
    /// `cursor_text` (`set_text_field_selection`) and `on_accent`
    /// (`set_list_selection`) matter to them.
    fn custom_theme_with_bright_accent() -> ThemeColors {
        ThemeColors {
            accent: Rgb::new(0xFF, 0xFF, 0x00),
            ..LIGHT
        }
    }

    /// T54 (5.7): `set_text_field_selection` sets `selection.bg_fill` to
    /// `cursor_background`, and `selection.stroke.color` and
    /// `text_cursor.stroke.color` to `cursor_text` - and the result equals
    /// `visuals_for(theme)` with only those three colours replaced, so
    /// stroke widths and every other field are unchanged. Run for every
    /// `BUILTIN_THEMES` entry and a custom theme.
    #[test]
    fn set_text_field_selection_overrides_only_the_three_fields() {
        let custom = custom_theme_with_bright_accent();
        for theme in [&LIGHT, &DARK, &WARM_PAPER, &custom] {
            let palette = Palette::from(theme);
            let base = visuals_for(theme);
            let mut visuals = base.clone();

            set_text_field_selection(&mut visuals, &palette);

            assert_eq!(visuals.selection.bg_fill, palette.cursor_background);
            assert_eq!(visuals.selection.stroke.color, palette.cursor_text);
            assert_eq!(visuals.text_cursor.stroke.color, palette.cursor_text);

            let mut expected = base;
            expected.selection.bg_fill = palette.cursor_background;
            expected.selection.stroke.color = palette.cursor_text;
            expected.text_cursor.stroke.color = palette.cursor_text;
            assert_eq!(
                visuals, expected,
                "set_text_field_selection must change only those three \
                 colours, nothing else (stroke widths included)"
            );
        }
    }

    /// T54 (5.7): `set_list_selection` sets `selection.stroke.color` to
    /// `on_accent`; `selection.bg_fill` stays `accent` (the base
    /// `visuals_for` value) and nothing else changes. Run for every
    /// `BUILTIN_THEMES` entry and a custom theme.
    #[test]
    fn set_list_selection_overrides_only_the_stroke_colour() {
        let custom = custom_theme_with_bright_accent();
        for theme in [&LIGHT, &DARK, &WARM_PAPER, &custom] {
            let palette = Palette::from(theme);
            let base = visuals_for(theme);
            let mut visuals = base.clone();

            set_list_selection(&mut visuals, &palette);

            assert_eq!(visuals.selection.stroke.color, palette.on_accent);
            assert_eq!(visuals.selection.bg_fill, color32(theme.accent));

            let mut expected = base;
            expected.selection.stroke.color = palette.on_accent;
            assert_eq!(
                visuals, expected,
                "set_list_selection must change only selection.stroke.color, \
                 nothing else"
            );
        }
    }

    #[test]
    fn blend_towards_examples() {
        let black = egui::Color32::from_rgb(0, 0, 0);
        let white = egui::Color32::from_rgb(255, 255, 255);
        assert_eq!(blend_towards(black, white, 0.0), black);
        assert_eq!(blend_towards(black, white, 1.0), white);
        assert_eq!(
            blend_towards(black, white, 0.5),
            egui::Color32::from_rgb(128, 128, 128)
        );
    }

    /// F37.15/T156: `diff_colors`' three tints match its own exact formulas,
    /// for every built-in theme.
    #[test]
    fn diff_colors_matches_f37_15_formulas() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let colors = diff_colors(&palette);
            assert_eq!(
                colors.line,
                blend_towards(palette.list_background, palette.accent, 0.18)
            );
            assert_eq!(
                colors.char,
                blend_towards(palette.list_background, palette.accent, 0.45)
            );
            assert_eq!(
                colors.filler,
                blend_towards(palette.list_background, palette.muted_text, 0.12)
            );
        }
    }

    /// T55/F19 Finding 8: `progress_bar_fill`'s blended colour reads clearly
    /// against `ProgressBar::show_percentage()`'s digit colour - read via
    /// `visuals_for(theme).selection.stroke.color`, the same real rendering
    /// path the `ops_strip.rs`/`queue_view.rs` tests exercise, rather than a
    /// hand-copied rule, so this can't silently drift out of sync with
    /// egui's own defaults (`visuals_for_does_not_touch_selection_stroke`
    /// above is the guard that it stays the base, untouched value) - for
    /// every built-in theme: at least 3:1, and strictly better than the
    /// pre-fix plain-`accent` fill this replaces (`PROGRESS_BAR_FILL_BLEND`'s
    /// own doc comment has the exact measured numbers for both).
    #[test]
    fn progress_bar_fill_reads_clearly_against_the_percentage_digits() {
        let as_rgb = |c: egui::Color32| Rgb::new(c.r(), c.g(), c.b());

        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let fill = progress_bar_fill(&palette);
            let digit_color = visuals_for(theme).selection.stroke.color;

            let new_contrast = crate::theme::contrast_ratio(as_rgb(fill), as_rgb(digit_color));
            assert!(
                new_contrast >= 3.0,
                "{theme:?}: expected progress_bar_fill to clear at least \
                 3:1 against the percentage digits, got {new_contrast:.2}:1"
            );

            let old_contrast = crate::theme::contrast_ratio(theme.accent, as_rgb(digit_color));
            assert!(
                new_contrast > old_contrast,
                "{theme:?}: progress_bar_fill ({new_contrast:.2}:1) should \
                 read better against the digits than the old plain-accent \
                 fill ({old_contrast:.2}:1)"
            );
        }
    }

    /// F9.10: `apply_theme` changes only `s.visuals`, nothing else - a
    /// headless check that a style field outside `Visuals` (`selectable_labels`,
    /// the same one `main.rs` sets once at startup) survives `apply_theme`
    /// untouched, and that `selectable_labels` in particular (the post-T20
    /// bug-fix round's own regression concern) stays `false` afterwards.
    #[test]
    fn apply_theme_leaves_selectable_labels_false() {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);

        apply_theme(&ctx, &DARK);

        assert!(
            !ctx.style_of(egui::Theme::Dark)
                .interaction
                .selectable_labels
        );
        assert!(
            !ctx.style_of(egui::Theme::Light)
                .interaction
                .selectable_labels
        );
    }

    /// `apply_theme` sets `s.visuals` for *both* style slots (light and
    /// dark), via `all_styles_mut` - so egui's own light/dark switching can
    /// never revert it (DESIGN.md 5.2 "Colours (F9)": "so egui's own
    /// light/dark style switching can never override it").
    #[test]
    fn apply_theme_sets_visuals_on_both_style_slots() {
        let ctx = egui::Context::default();

        apply_theme(&ctx, &DARK);

        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(DARK.background)
        );
        assert_eq!(
            ctx.style_of(egui::Theme::Light).visuals.panel_fill,
            color32(DARK.background)
        );
    }

    /// F19.5/T50: `apply_theme` sets the F19 corner radii on both style
    /// slots (via `all_styles_mut`, like every other `visuals_for` field),
    /// and - the F19.7 spacing invariant - leaves `Style::spacing` exactly
    /// as it was before the call, on both slots.
    #[test]
    fn apply_theme_sets_the_radii_on_both_slots_and_leaves_spacing_untouched() {
        let ctx = egui::Context::default();
        let spacing_before_dark = ctx.style_of(egui::Theme::Dark).spacing.clone();
        let spacing_before_light = ctx.style_of(egui::Theme::Light).spacing.clone();

        apply_theme(&ctx, &DARK);

        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let style = ctx.style_of(theme);
            for widget in [
                &style.visuals.widgets.noninteractive,
                &style.visuals.widgets.inactive,
                &style.visuals.widgets.hovered,
                &style.visuals.widgets.active,
                &style.visuals.widgets.open,
            ] {
                assert_eq!(
                    widget.corner_radius,
                    egui::CornerRadius::same(CONTROL_RADIUS)
                );
            }
            assert_eq!(
                style.visuals.window_corner_radius,
                egui::CornerRadius::same(CONTAINER_RADIUS)
            );
            assert_eq!(
                style.visuals.menu_corner_radius,
                egui::CornerRadius::same(CONTAINER_RADIUS)
            );
        }

        assert_eq!(ctx.style_of(egui::Theme::Dark).spacing, spacing_before_dark);
        assert_eq!(
            ctx.style_of(egui::Theme::Light).spacing,
            spacing_before_light
        );
    }

    /// T32/F13.2: a theme other than the one currently applied
    /// (`ThemeSync::new`'s fresh `applied: None`) makes `begin_pass` apply
    /// it right away and request a discard of this very pass. `run_ui` calls
    /// its closure again for the repeat pass the discard triggers - guarded
    /// out here (`current_pass_index() > 0`) the same way a real caller
    /// (`ui/mod.rs::handle_keyboard`) guards its own pass-specific logic, so
    /// this test's own `will_discard`/`built_with` capture isn't
    /// overwritten by that second, uninteresting call.
    #[test]
    fn begin_pass_applies_a_different_theme_and_requests_a_discard() {
        let ctx = egui::Context::default();
        let mut sync = ThemeSync::new();

        let mut will_discard = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            if ui.current_pass_index() > 0 {
                return;
            }
            let built_with = sync.begin_pass(ui.ctx(), &DARK);
            assert_eq!(built_with, DARK);
            will_discard = ui.will_discard();
        });
        out.textures_delta.clear();

        assert!(
            will_discard,
            "a theme other than the one already applied should request a discard"
        );
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "sanity: the discard was actually honoured"
        );
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(DARK.background)
        );
    }

    /// The other half: once a theme has actually been applied, a later
    /// pass's `begin_pass` call with that same theme must not request
    /// another discard - only an actual change should (F13.3: "frames in
    /// which the theme does not change are drawn in a single pass").
    #[test]
    fn begin_pass_with_the_already_applied_theme_does_not_request_a_discard() {
        let ctx = egui::Context::default();
        let mut sync = ThemeSync::new();

        // Pass 1: applies DARK - not what's being checked here.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            sync.begin_pass(ui.ctx(), &DARK);
        });
        out.textures_delta.clear();

        // Pass 2 (a fresh top-level `run_ui` call, i.e. a new frame): DARK
        // is already the applied theme, so resolving it again must not ask
        // for a discard.
        let mut will_discard = true;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            sync.begin_pass(ui.ctx(), &DARK);
            will_discard = ui.will_discard();
        });
        out.textures_delta.clear();

        assert!(!will_discard);
        assert_eq!(out.platform_output.num_completed_passes, 1);
    }

    /// A theme that changes *during* a pass - after `begin_pass` already
    /// built it from the old one - is exactly what `end_pass` is for: it
    /// must apply the new theme and request a discard just like
    /// `begin_pass` would, even though `begin_pass` itself saw no change
    /// this pass. Guarded to `current_pass_index() == 0` for the same reason
    /// as `begin_pass_applies_a_different_theme_and_requests_a_discard`
    /// above - `end_pass`'s own request is what triggers the repeat pass
    /// being checked here, not something this test should re-run on it.
    #[test]
    fn end_pass_applies_a_theme_that_changed_during_the_pass_and_requests_a_discard() {
        let ctx = egui::Context::default();
        let mut sync = ThemeSync::new();

        // Pass 1 (a separate top-level call): settle `sync`'s applied theme
        // at LIGHT.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            sync.begin_pass(ui.ctx(), &LIGHT);
        });
        out.textures_delta.clear();

        // Pass 2: `begin_pass` resolves the same LIGHT theme (no discard of
        // its own), but something later in the pass (e.g. OK in a Settings
        // window, in the real app) changes the theme being shown to DARK -
        // `end_pass` must catch that.
        let mut begin_will_discard = true;
        let mut end_will_discard = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            if ui.current_pass_index() > 0 {
                return;
            }
            let built_with = sync.begin_pass(ui.ctx(), &LIGHT);
            begin_will_discard = ui.will_discard();
            sync.end_pass(ui.ctx(), &built_with, &DARK);
            end_will_discard = ui.will_discard();
        });
        out.textures_delta.clear();

        assert!(
            !begin_will_discard,
            "sanity: begin_pass alone saw no change (LIGHT is already applied)"
        );
        assert!(
            end_will_discard,
            "end_pass should request a discard when the theme changed during the pass"
        );
        assert_eq!(out.platform_output.num_completed_passes, 2);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(DARK.background)
        );
    }
}
