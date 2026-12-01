//! Independent tester's acceptance pass for T281 (F23: the pending status
//! line's elision tooltip - `src/ui/panel_view.rs::show`'s `(None,
//! Some(text))` arm, T277's own truncation fix - must show the full text in
//! the normal tooltip text colour (`palette.text`), the same as the path
//! header's own full-path tooltip, instead of inheriting the label's
//! `muted_text`; UX review Finding 87, DESIGN.md's "Tasks for F51/F23 UX
//! follow-ups" section).
//!
//! Deliberately independent of
//! `tests/t277_pending_status_truncation_tester_acceptance.rs` (which only
//! proved a tooltip exists at all, not its colour): this file builds its own
//! rig (`T281GatedBackend`, a `NetBackend` with its own text/host names,
//! distinct from every other fake in this codebase) and drives the real
//! `AppState::open_typed_path` / `commander::ui::CommanderApp::frame`
//! pipeline end to end, at the app's own real minimum window size
//! (`commander::ui::min_inner_size_floor`, ~626x322). Headless throughout
//! (`egui::Context::run_ui` with synthetic `RawInput`); no window, no OS
//! input, no screen capture.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use commander::app::{AppState, Side};
use commander::net::{Credentials, Mount, NetBackend, NetError, ShareName};
use commander::panel::PanelState;
use commander::theme::{Rgb, DARK, LIGHT};
use commander::ui::{min_inner_size_floor, CommanderApp};
use eframe::egui;

/// `commander::theme::ThemeColors`'s colour fields are its own `Rgb`, not
/// `egui::Color32` - convert for comparison against a painted `TextShape`'s
/// resolved colour, the same conversion
/// `t277_pending_status_truncation_tester_acceptance.rs::
/// pending_status_text_colour_is_legible_in_both_themes` already uses.
fn color32(c: Rgb) -> egui::Color32 {
    egui::Color32::from_rgb(c.r, c.g, c.b)
}

/// Blocks `connect` until the test releases it, so `AppState::net_pending`
/// (and so `pending_status`) is guaranteed to still be `Some` on every frame
/// this file renders. This file's own copy, per this codebase's usual
/// per-module-rig convention - distinct name and release text from every
/// other gated `NetBackend` in this codebase.
struct T281GatedBackend {
    gate: Mutex<mpsc::Receiver<()>>,
}

impl NetBackend for T281GatedBackend {
    fn connect(&self, _share: &ShareName, _creds: Option<&Credentials>) -> Result<Mount, NetError> {
        let _ = self.gate.lock().expect("gate").recv();
        Err(NetError::Other(
            "T281GatedBackend released after the tester probe".to_string(),
        ))
    }

    fn disconnect(&self, _mount: &Mount) {}
}

struct Rig {
    state: AppState,
    gate_tx: mpsc::Sender<()>,
    _dirs: Vec<tempfile::TempDir>,
}

/// A left/right panel pair, each in its own tempdir with one real file, and
/// a gated `NetBackend` installed so a UNC `Open` started on either side
/// stays pending for as long as the test needs.
fn rig() -> Rig {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("t281_leftfile.txt"), b"left").expect("write");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("t281_rightfile.txt"), b"right").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let mut state = AppState::new(left, right);
    let (gate_tx, gate_rx) = mpsc::channel();
    state.net_backend = Arc::new(T281GatedBackend {
        gate: Mutex::new(gate_rx),
    });

    Rig {
        state,
        gate_tx,
        _dirs: vec![left_dir, right_dir],
    }
}

/// One real `CommanderApp::frame` pass at `size`, with optional `time`/
/// `events` for hover-tooltip sequencing - the same `RawInput` shape
/// `t277_pending_status_truncation_tester_acceptance.rs::frame_pass` uses.
fn frame_pass(
    ctx: &egui::Context,
    app: &mut CommanderApp,
    size: egui::Vec2,
    time: Option<f64>,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        time,
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
    out
}

/// A handful of plain passes at `size` (past `CommanderApp::startup_frames`
/// and any one-pass popup/area settling), returning the last one.
fn settle(ctx: &egui::Context, app: &mut CommanderApp, size: egui::Vec2) -> egui::FullOutput {
    let mut out = frame_pass(ctx, app, size, None, Vec::new());
    for _ in 0..4 {
        out = frame_pass(ctx, app, size, None, Vec::new());
    }
    out
}

fn collect_texts(out: &egui::FullOutput) -> Vec<String> {
    fn walk(shape: &egui::Shape, acc: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text_shape) => acc.push(text_shape.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, acc)),
            _ => {}
        }
    }
    let mut acc = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut acc);
    }
    acc
}

/// The tight painted rect of the first `Shape::Text` whose `galley.job.text`
/// (always the full, un-elided source text, per `Galley`'s documented
/// contract) satisfies `pred`.
fn text_rect(
    shapes: &[egui::epaint::ClippedShape],
    pred: impl Fn(&str) -> bool,
) -> Option<egui::Rect> {
    fn walk(shape: &egui::Shape, pred: &dyn Fn(&str) -> bool) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text_shape) if pred(&text_shape.galley.job.text) => {
                Some(text_shape.visual_bounding_rect())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, pred)),
            _ => None,
        }
    }
    shapes
        .iter()
        .find_map(|clipped| walk(&clipped.shape, &pred))
}

/// The actual, rendered colour of a painted `Shape::Text`, matching
/// `epaint::tessellator`'s own precedence exactly (`override_text_color`,
/// if set, wins outright; otherwise an explicit, non-`Color32::PLACEHOLDER`
/// colour on the galley's first section wins over `fallback_color`, which
/// only fills in for a placeholder section). This app's two cases both need
/// the full rule: the pending status label sets an explicit `RichText::
/// color(palette.muted_text)` on its only section, which must win over
/// `fallback_color` here (unlike `src/ui/mod.rs::painted_text_colors`,
/// which only ever sees placeholder-coloured `selectable_label` text and so
/// can skip straight to `fallback_color`); the tooltip `Label::on_hover_
/// text` paints, by contrast, *is* placeholder-coloured (a plain `&str`
/// tooltip, the path header's own pattern), so it does fall through to
/// `fallback_color` - this app's normal tooltip text colour.
fn painted_text_colors(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<egui::Color32> {
    fn resolved_color(text_shape: &egui::epaint::TextShape) -> egui::Color32 {
        if let Some(over) = text_shape.override_text_color {
            return over;
        }
        let section_color = text_shape
            .galley
            .job
            .sections
            .first()
            .map(|s| s.format.color)
            .unwrap_or(egui::Color32::PLACEHOLDER);
        if section_color == egui::Color32::PLACEHOLDER {
            text_shape.fallback_color
        } else {
            section_color
        }
    }
    fn walk(shape: &egui::Shape, text: &str, acc: &mut Vec<egui::Color32>) {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                acc.push(resolved_color(text_shape));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, acc)),
            _ => {}
        }
    }
    let mut acc = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, text, &mut acc);
    }
    acc
}

/// Drives a real hover on `rect`'s centre: pass 1 moves the pointer there
/// (establishing both the hover and egui's "last pointer movement"
/// timestamp), pass 2 advances `RawInput::time` well past `Style::
/// interaction.tooltip_delay` (default 0.5s) with no new pointer event -
/// the same sequence `t277_pending_status_truncation_tester_acceptance.rs::
/// hovering_an_elided_pending_status_shows_a_full_text_tooltip` already
/// established works for this app's tooltip timing - and the tooltip
/// `Area`'s own `last_became_visible_at` is recorded as of that pass.
/// `Area::fade_in` then renders it at `opacity = remap(time -
/// last_became_visible_at, 0..=animation_time, 0..=1)`, so one further pass
/// advancing `time` by more than `Style::animation_time` (default 0.2s) is
/// needed before the tooltip's own text is painted at full, un-faded
/// opacity/colour - otherwise this file's colour assertions would sample a
/// partially faded-in (`gamma_multiply`-dimmed) colour instead of the real
/// one.
fn hover(
    ctx: &egui::Context,
    app: &mut CommanderApp,
    size: egui::Vec2,
    rect: egui::Rect,
) -> egui::FullOutput {
    let _ = frame_pass(
        ctx,
        app,
        size,
        Some(0.0),
        vec![egui::Event::PointerMoved(rect.center())],
    );
    let _ = frame_pass(ctx, app, size, Some(1.0), Vec::new());
    frame_pass(ctx, app, size, Some(1.5), Vec::new())
}

// ============================================================================
// 1. A long, elided pending status's hover tooltip paints the full text in
//    the normal tooltip text colour (`palette.text`), not the label's own
//    `muted_text`, in both themes.
// ============================================================================

/// UX review Finding 87's own acceptance criterion. Catches: a missing/
/// reverted fix (the tooltip would carry `muted_text` into the tooltip, the
/// exact pre-fix symptom Finding 87 measured), and a fix that disables the
/// tooltip outright instead of recolouring it (the normal-colour occurrence
/// would never appear at all).
#[test]
fn long_pending_status_tooltip_uses_the_normal_text_colour_not_muted_text() {
    for (theme_name, active, theme) in [("Light", "Light", &LIGHT), ("Dark", "Dark", &DARK)] {
        let mut rig = rig();
        rig.state.settings.theme.active = active.to_string();
        let long_host = format!("a-tester-independent-{theme_name}-theme-host-for-t281-tooltip");
        let unc = format!(r"\\{long_host}\share\docs");
        rig.state
            .open_typed_path(Side::Left, &unc)
            .expect("starting a background Open should not itself fail");
        let full_text = format!(r"Connecting to \\{long_host}\share...");

        let mut app = CommanderApp::new(rig.state);
        let ctx = egui::Context::default();
        let size = min_inner_size_floor(&ctx);

        let pass0 = settle(&ctx, &mut app, size);
        let rect = text_rect(&pass0.shapes, |t| t == full_text).unwrap_or_else(|| {
            panic!(
                "{theme_name}: expected the pending status's own full text to be \
                 painted before any hover, got {:?}",
                collect_texts(&pass0)
            )
        });
        let before_colors = painted_text_colors(&pass0.shapes, &full_text);
        assert_eq!(
            before_colors,
            vec![color32(theme.muted_text)],
            "{theme_name}: sanity - before any hover, the truncated label \
             itself should be the only painted copy of the full source \
             text, in `muted_text`, got {before_colors:?}"
        );

        let out = hover(&ctx, &mut app, size, rect);
        let mut after_colors = painted_text_colors(&out.shapes, &full_text);
        assert_eq!(
            after_colors.len(),
            2,
            "{theme_name}: expected exactly 2 painted copies of the full \
             source text once hovered (the truncated label plus its \
             tooltip), got {} among {after_colors:?}",
            after_colors.len()
        );
        // Criterion 3 (DESIGN.md T281 / UX review #89): the label keeps
        // `muted_text` - only the tooltip's colour changed. A weaker
        // "contains palette.text and not all muted_text" check would let a
        // regression that *also* recolours the label itself (not just the
        // tooltip) slip through - e.g. both copies ending up `palette.text`,
        // which still "contains text" and isn't "all muted_text" but is not
        // what #87/#89 actually call for. Sorting both 2-element sequences
        // makes the comparison order-independent (the label is painted
        // before the tooltip in every frame this file has observed, but
        // nothing here depends on that).
        after_colors.sort_by_key(|c| (c.r(), c.g(), c.b(), c.a()));
        let mut expected = vec![color32(theme.muted_text), color32(theme.text)];
        expected.sort_by_key(|c| (c.r(), c.g(), c.b(), c.a()));
        assert_eq!(
            after_colors,
            expected,
            "{theme_name}: once hovered, the full source text should be \
             painted exactly twice - the label still in `muted_text` \
             ({:?}) and the tooltip in the normal tooltip text colour \
             `palette.text` ({:?}), the same as the path header's own \
             full-path tooltip - got {after_colors:?}",
            color32(theme.muted_text),
            color32(theme.text)
        );

        let _ = rig.gate_tx.send(());
    }
}

// ============================================================================
// 2. A short, un-elided pending status still shows no tooltip at all once
//    hovered - unaffected by T281's `show_tooltip_when_elided(false)` +
//    manual `on_hover_text` wiring.
// ============================================================================

/// The negative counterpart `t277_pending_status_truncation_tester_
/// acceptance.rs::hovering_a_short_unelided_pending_status_shows_no_tooltip`
/// already covers, re-proven here because T281 changes exactly the
/// mechanism that test guards (disabling egui's own automatic tooltip and
/// replacing it with a manual, `elided`-gated one) - a fix that attached
/// `on_hover_text` unconditionally, regardless of whether the text was
/// actually elided, would regress this.
#[test]
fn short_pending_status_still_shows_no_tooltip_when_hovered() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, r"\\srv\share")
        .expect("starting a background Open should not itself fail");
    let short_text = "Connecting to \\\\srv\\share...";

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    let size = min_inner_size_floor(&ctx);

    let pass0 = settle(&ctx, &mut app, size);
    let rect = text_rect(&pass0.shapes, |t| t == short_text).unwrap_or_else(|| {
        panic!(
            "expected the short pending status to be painted in full, got {:?}",
            collect_texts(&pass0)
        )
    });

    let out = hover(&ctx, &mut app, size, rect);
    let occurrences = collect_texts(&out)
        .iter()
        .filter(|t| t.as_str() == short_text)
        .count();
    assert_eq!(
        occurrences, 1,
        "a short, un-elided pending status must be painted exactly once \
         even once hovered, with no tooltip at all - got {occurrences} \
         occurrences"
    );

    let _ = rig.gate_tx.send(());
}

// ============================================================================
// 3. Width sweep around a known string's natural width: the redundant-
//    tooltip band both the code reviewer and the ux-reviewer independently
//    found against T281 (UX review Finding 89's Low follow-up, merged as
//    T283, fixed directly as part of this follow-up rather than as its own
//    task). The hand-written elision check used to fire (and attach a
//    redundant tooltip) up to about 1.45 px before egui's own layout
//    actually elided the text. Sweeping the available width in fine,
//    0.1 px steps on both sides of the text's exact unwrapped width must
//    never show a tooltip for text egui painted in full (no `...`), and
//    must always show one once egui's own layout actually truncated it.
// ============================================================================

/// The width egui would use for `text` with no wrapping - the same
/// `f.layout_no_wrap` call `measure_text` (`src/ui/panel_view.rs`,
/// `pub(crate)` and so unreachable from this external test crate) makes,
/// used here only to choose sweep widths around the string's own natural
/// width.
fn natural_width(ctx: &egui::Context, text: &str, font_id: egui::FontId) -> f32 {
    ctx.fonts_mut(|f| {
        f.layout_no_wrap(text.to_string(), font_id, egui::Color32::WHITE)
            .size()
            .x
    })
}

/// Builds exactly `src/ui/panel_view.rs::show`'s `(None, Some(text))` arm
/// (post T281-follow-up fix: the `+ 0.5` GUI-rounding tolerance) inside a
/// free-standing, `width`-wide, 20 px tall `centered_and_justified` child
/// `Ui` - not through `CommanderApp`/a real panel width, so the sweep below
/// can hit any width to 0.1 px precision instead of being limited to
/// whatever window-size/host-name combination happens to produce.
fn pending_status_cell(ui: &mut egui::Ui, width: f32, text: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 20.0),
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            let font_id = egui::TextStyle::Body.resolve(ui.style());
            let elided = ui.fonts_mut(|f| {
                f.layout_no_wrap(text.to_string(), font_id, egui::Color32::WHITE)
                    .size()
                    .x
            }) > ui.available_width() + 0.5;
            let response = ui.add(
                egui::Label::new(egui::RichText::new(text).color(egui::Color32::GRAY))
                    .truncate()
                    .show_tooltip_when_elided(false),
            );
            if elided {
                response.on_hover_text(text);
            }
        },
    );
}

/// Whether egui's own layout actually elided `text` - the ground truth
/// `Label::truncate()` painted (`Galley::elided`), independent of either
/// this file's or `panel_view.rs`'s own elision check - read from the
/// painted `Shape::Text`, the same field `t277_pending_status_truncation_
/// tester_acceptance.rs::PendingStatusInfo` reads.
fn painted_elided(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<bool> {
    fn walk(shape: &egui::Shape, text: &str) -> Option<bool> {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                Some(text_shape.galley.elided)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
            _ => None,
        }
    }
    shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
}

fn run_at(
    ctx: &egui::Context,
    size: egui::Vec2,
    time: Option<f64>,
    events: Vec<egui::Event>,
    width: f32,
    text: &str,
) -> egui::FullOutput {
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            time,
            events,
            ..Default::default()
        },
        |ui| pending_status_cell(ui, width, text),
    );
    out.textures_delta.clear();
    out
}

/// UX review Finding 89's Low follow-up / the code reviewer's matching
/// finding, both against T281: sweeps the available width in fine, 0.1 px
/// steps around the text's own natural (unwrapped) width and records, for
/// each width, both this check's own prediction (`tooltip_shown`, driven by
/// the same `measure_text(..) > available_width() + 0.5` the fixed
/// `(None, Some(text))` arm uses) and egui's own ground truth
/// (`ground_truth_elided`, `Galley::elided` on the actually painted,
/// `Label::truncate()`-laid-out text).
///
/// Both sequences are monotonic in the sweep direction (once elided/shown,
/// stays so for every narrower width), each with its own transition point.
/// A perfectly exact check would put both transition points at the same
/// width; measuring at 0.1 px resolution here shows they are close but not
/// quite identical, confirmed against `epaint`'s own source
/// (`text_layout.rs`'s `rows_from_paragraphs`): the wrapped layout's
/// `paragraph_width` it compares against `effective_wrap_width()` is a
/// *pixel-snapped* cursor position (`paragraph.cursor_x_px / pixels_per_
/// point`), not the same intrinsic, unsnapped sum `layout_no_wrap` (and so
/// `measure_text`) returns - a second, independent source of slack beyond
/// `effective_wrap_width()`'s own documented `+ 0.5`, which no single
/// additive constant on this check can fully cancel for every string and
/// pixel density. `max_transition_gap` below bounds that residual
/// generously (comfortably past the roughly 0.5-0.6 px this test's own
/// string and font show in practice) while still catching a real
/// regression: reverting the `+ 0.5` fix (back to a bare `>` comparison)
/// widens the gap back out past that bound, since every width in the gap
/// this test measures today would then also wrongly predict "elided" for
/// deltas well below the fix's own transition point.
#[test]
fn tooltip_matches_actual_elision_across_a_fine_width_sweep_around_natural_width() {
    let text =
        "Connecting to \\\\a-reasonably-long-host-name-for-the-t281-width-sweep.example\\share...";
    let size = egui::vec2(900.0, 100.0);
    let max_transition_gap = 1.0_f32;

    let scratch = egui::Context::default();
    let _ = run_at(&scratch, size, None, Vec::new(), 800.0, text);
    let font_id = egui::TextStyle::Body.resolve(&egui::Style::default());
    let natural = natural_width(&scratch, text, font_id);

    let mut predicted_transition: Option<f32> = None;
    let mut ground_truth_transition: Option<f32> = None;

    for step in -20..=20 {
        let delta = step as f32 * 0.1;
        // Positive delta narrows the available width below the text's
        // natural width (towards/into egui's own elision range); negative
        // delta widens it (plenty of room, never elided).
        let width = natural - delta;
        assert!(
            width > 0.0,
            "delta {delta:.1}: sweep width must stay positive, got {width}"
        );

        let ctx = egui::Context::default();
        let _ = run_at(&ctx, size, None, Vec::new(), width, text); // warm up fonts
        let pass0 = run_at(&ctx, size, None, Vec::new(), width, text);
        let ground_truth_elided = painted_elided(&pass0.shapes, text).unwrap_or_else(|| {
            panic!("delta {delta:.1}: expected the pending status text to be painted")
        });
        let rect = text_rect(&pass0.shapes, |t| t == text).unwrap_or_else(|| {
            panic!("delta {delta:.1}: expected the pending status's painted rect")
        });

        let _ = run_at(
            &ctx,
            size,
            Some(0.0),
            vec![egui::Event::PointerMoved(rect.center())],
            width,
            text,
        );
        let _ = run_at(&ctx, size, Some(1.0), Vec::new(), width, text);
        let hovered = run_at(&ctx, size, Some(1.5), Vec::new(), width, text);

        let occurrences = painted_text_colors(&hovered.shapes, text).len();
        assert!(
            occurrences == 1 || occurrences == 2,
            "delta {delta:.1} (width {width:.2}, natural {natural:.2}): expected 1 \
             (label only) or 2 (label+tooltip) painted copies of the text once \
             hovered, got {occurrences}"
        );
        let tooltip_shown = occurrences == 2;

        if tooltip_shown && predicted_transition.is_none() {
            predicted_transition = Some(delta);
        }
        if ground_truth_elided && ground_truth_transition.is_none() {
            ground_truth_transition = Some(delta);
        }
        assert!(
            !(!tooltip_shown && predicted_transition.is_some()),
            "delta {delta:.1}: this check's own elision prediction must be \
             monotonic in the sweep (once it says elided for some width, it \
             must keep saying so for every narrower width)"
        );
        assert!(
            !(!ground_truth_elided && ground_truth_transition.is_some()),
            "delta {delta:.1}: egui's own elision must be monotonic in the \
             sweep (once it elides at some width, it must keep eliding for \
             every narrower width)"
        );
    }

    let predicted_transition = predicted_transition
        .expect("the sweep's narrowest widths should have triggered this check's own elision");
    let ground_truth_transition = ground_truth_transition
        .expect("the sweep's narrowest widths should have triggered egui's own elision");
    let gap = (predicted_transition - ground_truth_transition).abs();
    assert!(
        gap <= max_transition_gap,
        "this check's elision transition (delta {predicted_transition:.1}) and \
         egui's own (delta {ground_truth_transition:.1}) must stay within \
         {max_transition_gap:.1} px of each other - natural width {natural:.2}, \
         gap {gap:.2}. A wider gap than this means the redundant-tooltip band \
         UX review Finding 89 / the code reviewer found has regressed back \
         towards its pre-fix size"
    );
}
