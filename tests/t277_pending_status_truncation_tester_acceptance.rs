//! Independent tester's acceptance pass for T277 (F23: the pending status
//! line - the `Connecting to ...`-style text F23.3/F41.2/F51 write in place
//! of F1.14's own status text, `src/ui/panel_view.rs::show`'s
//! `(None, Some(text))` arm - truncates to one row with `...` and a hover
//! tooltip for the full text, instead of wrapping/justifying across the
//! panel width at a narrow window, UX review Finding 83).
//!
//! Deliberately independent of the programmer's own regression test
//! (`src/ui/mod.rs::t277_pending_status_line_truncation_tests`) and of the
//! existing `(None, None)` arm tests in `src/ui/panel_view.rs` (T207's
//! `remote_status_line_with_a_large_skipped_count_stays_one_line_within_the_
//! status_band`): this file builds its own rig (`TesterGatedUncBackend`, a
//! `NetBackend` with its own text/host names, distinct from every other
//! fake in this codebase) and drives the real `AppState::open_typed_path` /
//! `commander::ui::CommanderApp::frame` pipeline end to end, at the app's
//! own real minimum window size (`commander::ui::min_inner_size_floor`,
//! ~626x322). Headless throughout (`egui::Context::run_ui` with synthetic
//! `RawInput`); no window, no OS input, no screen capture.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use commander::app::{AppState, Side};
use commander::net::{Credentials, Mount, NetBackend, NetError, ShareName};
use commander::panel::PanelState;
use commander::remote::{RemoteLoc, RemotePath, Scheme, ServerKey, SkipKind};
use commander::theme::{contrast_ratio, DARK, LIGHT};
use commander::ui::{min_inner_size_floor, CommanderApp};
use eframe::egui;

/// Blocks `connect` until the test releases it, so `AppState::net_pending`
/// (and so `pending_status`) is guaranteed to still be `Some` on every frame
/// this file renders, with no race against a real worker thread's own
/// (fast) failure. This file's own copy, per this codebase's usual
/// per-module-rig convention (see `t276_connecting_view_cancel_pin_tester_
/// acceptance.rs`'s own doc comment) - distinct name and release text from
/// `ui/mod.rs::t277_pending_status_line_truncation_tests::GatedNet` and from
/// `t270`'s `GatedNet`.
struct TesterGatedUncBackend {
    gate: Mutex<mpsc::Receiver<()>>,
}

impl NetBackend for TesterGatedUncBackend {
    fn connect(&self, _share: &ShareName, _creds: Option<&Credentials>) -> Result<Mount, NetError> {
        let _ = self.gate.lock().expect("gate").recv();
        Err(NetError::Other(
            "TesterGatedUncBackend released after T277 tester probe".to_string(),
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
    std::fs::write(left_dir.path().join("t277_leftfile.txt"), b"left").expect("write");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("t277_rightfile.txt"), b"right").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let mut state = AppState::new(left, right);
    let (gate_tx, gate_rx) = mpsc::channel();
    state.net_backend = Arc::new(TesterGatedUncBackend {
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
/// `t276_connecting_view_cancel_pin_tester_acceptance.rs::root_frame` uses,
/// extended with `time` for this file's own tooltip-delay tests.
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

/// How many separate `Shape::Text` shapes have `galley.job.text == text`,
/// anywhere in `out` (walking `Shape::Vec` nesting, across every layer -
/// `FullOutput::shapes` is already sorted by layer so a floating tooltip's
/// own shapes are included here too). `galley.job.text` is always the full,
/// un-elided source text regardless of truncation (`Galley`'s own
/// documented contract - confirmed directly against this exact fixture:
/// the truncated label's own `job.text` is the full string even though it
/// paints with an ellipsis and `galley.elided == true`), so a plain string
/// search can't tell "the truncated label itself" apart from "a second,
/// un-elided copy painted by a tooltip" - only a *count* of how many
/// separate text shapes carry that exact source string can: one before any
/// hover (the label alone), two once the tooltip opens (the label plus its
/// own un-clipped copy).
fn count_text_occurrences(out: &egui::FullOutput, text: &str) -> usize {
    fn walk(shape: &egui::Shape, text: &str, count: &mut usize) {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => *count += 1,
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, count)),
            _ => {}
        }
    }
    let mut count = 0;
    for clipped in &out.shapes {
        walk(&clipped.shape, text, &mut count);
    }
    count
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

/// Everything this file needs to know about one painted `Shape::Text`: its
/// full (un-elided) `galley.job.text`, its tight painted rect
/// (`TextShape::visual_bounding_rect()`, not `pos`+`galley.size()` - the
/// status line is centre-aligned under `centered`'s justified layout, so a
/// naive `pos`+`size` combination overstates/misplaces the rect exactly as
/// `ui/panel_view.rs::text_shape_containing`'s own doc comment explains),
/// whether egui actually elided it, how many rows it laid out, the explicit
/// `RichText::color` the first section carries, and the largest gap between
/// two consecutive glyphs' `pos.x` in its first row (the UX review's own
/// "largest gap between glyphs" letter-spacing probe - word-justified wrap
/// stretches one gap to ~21px; untouched single-row text never exceeds
/// about the font's own widest single-glyph advance).
struct TextInfo {
    text: String,
    rect: egui::Rect,
    elided: bool,
    rows: usize,
    color: egui::Color32,
    max_glyph_gap: f32,
    /// The last rendered glyph's own character in the first row - unlike
    /// `text` (always the full, un-elided source, per `Galley`'s documented
    /// contract), this reflects what was actually *painted*: the ellipsis
    /// glyph egui appends when `elided` is set, not part of `text` itself.
    last_glyph_char: Option<char>,
}

fn find_text_info(
    shapes: &[egui::epaint::ClippedShape],
    pred: impl Fn(&str) -> bool,
) -> Option<TextInfo> {
    fn walk(shape: &egui::Shape, pred: &dyn Fn(&str) -> bool) -> Option<TextInfo> {
        match shape {
            egui::Shape::Text(text_shape) if pred(&text_shape.galley.job.text) => {
                let first_row_gap = text_shape
                    .galley
                    .rows
                    .first()
                    .map(|row| {
                        let mut xs: Vec<f32> = row.glyphs.iter().map(|g| g.pos.x).collect();
                        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
                        xs.windows(2).map(|w| w[1] - w[0]).fold(0.0_f32, f32::max)
                    })
                    .unwrap_or(0.0);
                let last_glyph_char = text_shape
                    .galley
                    .rows
                    .first()
                    .and_then(|row| row.glyphs.last())
                    .map(|g| g.chr);
                Some(TextInfo {
                    text: text_shape.galley.job.text.clone(),
                    rect: text_shape.visual_bounding_rect(),
                    elided: text_shape.galley.elided,
                    rows: text_shape.galley.rows.len(),
                    color: text_shape
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|s| s.format.color)
                        .unwrap_or(egui::Color32::TRANSPARENT),
                    max_glyph_gap: first_row_gap,
                    last_glyph_char,
                })
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, pred)),
            _ => None,
        }
    }
    shapes
        .iter()
        .find_map(|clipped| walk(&clipped.shape, &pred))
}

const LARGE_SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

// ============================================================================
// 1. A long pending status at the minimum window size stays exactly one row,
//    ends appropriately truncated, and lies fully inside the window - no
//    wrap, no letter-spacing, no overflow past the bottom edge.
// ============================================================================

/// UX review #83/T277's own acceptance criterion, driven through the real
/// `AppState::open_typed_path` (a real UNC `Open`, not a hand-built
/// `PanelChrome::pending` fixture) and the real `CommanderApp::frame`.
/// Catches: a reverted/missing `.truncate()` (text would wrap to 2+ rows
/// under `centered`'s justified layout, each row visibly letter-spaced, and
/// the whole block would end past the window's bottom edge, exactly as UX
/// review Finding 83/87's own before/after measurement found: 2 rows ending
/// at y=322.9 pre-fix vs 1 row ending at y=310 post-fix, at a 322px-tall
/// window).
#[test]
fn long_pending_status_is_one_truncated_row_with_no_letter_spacing_or_overflow() {
    let mut rig = rig();
    let long_host = "a-tester-independent-very-long-unc-host-name-for-t277-regression";
    let unc = format!(r"\\{long_host}\share\docs");
    rig.state
        .open_typed_path(Side::Left, &unc)
        .expect("starting a background Open should not itself fail");
    let expected_prefix = format!(r"Connecting to \\{long_host}\share");
    assert!(
        expected_prefix.chars().count() >= 50,
        "sanity: the fixture status text should be at least 50 characters, \
         got {} ({expected_prefix:?})",
        expected_prefix.chars().count()
    );

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    let size = min_inner_size_floor(&ctx);
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);

    let out = settle(&ctx, &mut app, size);

    let info = find_text_info(&out.shapes, |t| t.starts_with("Connecting to "))
        .expect("the F23.3 pending status text should be painted");

    assert_eq!(
        info.rows, 1,
        "a long pending status at the minimum window width must stay one \
         row, not wrap onto a second one - got {} rows, text {:?}",
        info.rows, info.text
    );
    assert!(
        info.elided,
        "a 50+ character pending status at the narrow minimum width should \
         have been actually elided by egui's own `.truncate()`, got the \
         full, un-elided text {:?}",
        info.text
    );
    assert_eq!(
        info.last_glyph_char,
        Some(commander::format::ELLIPSIS.chars().next().unwrap()),
        "the truncated pending status's last painted glyph should be the \
         ellipsis, got {:?} (full source text {:?})",
        info.last_glyph_char,
        info.text
    );
    assert!(
        info.rect.right() <= screen_rect.right() + 0.5
            && info.rect.left() >= screen_rect.left() - 0.5
            && info.rect.bottom() <= screen_rect.bottom() + 0.5
            && info.rect.top() >= screen_rect.top() - 0.5,
        "the pending status text must lie fully inside the window \
         ({screen_rect:?}), got {:?}",
        info.rect
    );
    assert!(
        info.max_glyph_gap < 15.0,
        "the truncated row must not show the old word-justified letter- \
         spacing artifact (UX review Finding 83/87 measured a ~21px gap \
         before the fix, ~1px after) - got a largest glyph gap of {}px in \
         {:?}",
        info.max_glyph_gap,
        info.text
    );

    let _ = rig.gate_tx.send(());
}

// ============================================================================
// 2. A short pending status (fits comfortably) renders completely
//    unaffected: same row count, no unexpected truncation, same position
//    the panel's own non-pending F1.14 status occupied a moment before.
// ============================================================================

/// Catches: an over-eager fix that always truncates/repositions the status
/// band regardless of whether the text actually needs it, or one that
/// changes the band's own layout/height now that the `(None, Some(text))`
/// arm uses `.truncate()` instead of a plain `ui.label`. Compares the exact
/// same `AppState`/window size before and after a short pending `Open`
/// starts, rather than trusting a hand-built baseline.
#[test]
fn short_pending_status_is_unaffected_same_row_and_position_as_before_pending() {
    for size in [min_inner_size_floor(&egui::Context::default()), LARGE_SIZE] {
        let rig = rig();
        let mut app = CommanderApp::new(rig.state);
        let ctx = egui::Context::default();

        let before = settle(&ctx, &mut app, size);
        let baseline = find_text_info(&before.shapes, |t| t.contains("file(s)"))
            .expect("the left panel's own F1.14 status should be painted before any pending open");
        assert_eq!(baseline.rows, 1, "sanity: F1.14's own status is one row");

        app.state
            .open_typed_path(Side::Left, r"\\srv\share")
            .expect("starting a background Open should not itself fail");
        let expected = "Connecting to \\\\srv\\share...";
        let after = settle(&ctx, &mut app, size);
        let pending = find_text_info(&after.shapes, |t| t == expected)
            .unwrap_or_else(|| panic!("expected the exact, unelided short pending status {expected:?} to be painted at {size:?}, got {:?}", collect_texts(&after)));

        assert_eq!(
            pending.rows, 1,
            "a short pending status must stay one row at {size:?}, got {}",
            pending.rows
        );
        assert!(
            !pending.elided,
            "a short pending status that fits must not be truncated at \
             {size:?}, got {:?}",
            pending.text
        );
        assert!(
            (pending.rect.center().y - baseline.rect.center().y).abs() <= 0.5,
            "a short pending status must sit at the same vertical centre \
             the panel's own F1.14 status occupied a moment before, at \
             {size:?}: baseline {:?}, pending {:?}",
            baseline.rect,
            pending.rect
        );

        // The right panel (never asked to open anything) must still show
        // its own ordinary F1.14 status untouched - the fix must not leak
        // into the other side.
        let right_status = find_text_info(&after.shapes, |t| t.contains("file(s)"));
        assert!(
            right_status.is_some(),
            "the right panel's own F1.14 status should still be painted \
             at {size:?}, unaffected by the left panel's pending status"
        );

        let _ = rig.gate_tx.send(());
        drop(app);
        let _ = rig;
    }
}

// ============================================================================
// 3. The truncated text actually gets a hover tooltip with the full text -
//    confirmed by a real synthetic hover, not merely assumed - and a short,
//    un-elided status gets no redundant tooltip at all.
// ============================================================================

/// Drives a real hover: pass 1 moves the pointer onto the truncated label's
/// own painted rect (establishing both the hover and egui's "last pointer
/// movement" timestamp), then two more passes advance `RawInput::time` well
/// past `Style::interaction.tooltip_delay` (default 0.5s) with no new
/// pointer event - which, like `path_header_shows_a_full_path_tooltip_only_
/// when_hovered_and_front_elided`'s own doc comment explains, carries the
/// previous pass's pointer position forward. The first such pass opens the
/// tooltip's `Area` for the first time; only the following one actually
/// paints its text.
#[test]
fn hovering_an_elided_pending_status_shows_a_full_text_tooltip() {
    let mut rig = rig();
    let long_host = "a-tester-independent-host-for-the-t277-tooltip-regression-probe";
    let unc = format!(r"\\{long_host}\share\docs");
    rig.state
        .open_typed_path(Side::Left, &unc)
        .expect("starting a background Open should not itself fail");
    let full_text = format!(r"Connecting to \\{long_host}\share...");

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    let size = min_inner_size_floor(&ctx);

    let pass0 = settle(&ctx, &mut app, size);
    let info = find_text_info(&pass0.shapes, |t| t.starts_with("Connecting to "))
        .expect("the truncated pending status should be painted");
    assert!(
        info.elided,
        "sanity: the fixture must actually be truncated"
    );
    let before_count = count_text_occurrences(&pass0, &full_text);
    assert_eq!(
        before_count,
        1,
        "before any hover, the pending status's exact source text should \
         be painted exactly once (the truncated label itself, with no \
         tooltip yet), got {before_count} occurrences among {:?}",
        collect_texts(&pass0)
    );

    let rect = info.rect;
    let _ = frame_pass(
        &ctx,
        &mut app,
        size,
        Some(0.0),
        vec![egui::Event::PointerMoved(rect.center())],
    );
    let _ = frame_pass(&ctx, &mut app, size, Some(1.0), Vec::new());
    let out = frame_pass(&ctx, &mut app, size, Some(1.0), Vec::new());

    let after_count = count_text_occurrences(&out, &full_text);
    assert_eq!(
        after_count,
        2,
        "expected a hover tooltip to add a second, un-elided copy of the \
         pending status's full text once the pointer rests on the \
         truncated label (1 before hover, 2 after: the label itself plus \
         its tooltip) - got {after_count} occurrences among {:?}",
        collect_texts(&out)
    );

    let _ = rig.gate_tx.send(());
}

/// The negative counterpart: a short pending status that already fits must
/// not grow a redundant tooltip once hovered - egui's own `show_tooltip_
/// when_elided` only fires when `Galley::elided` is actually set, so this
/// also indirectly proves the short case really was laid out un-truncated.
#[test]
fn hovering_a_short_unelided_pending_status_shows_no_tooltip() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, r"\\srv\share")
        .expect("starting a background Open should not itself fail");
    let short_text = "Connecting to \\\\srv\\share...";

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    let size = min_inner_size_floor(&ctx);

    let pass0 = settle(&ctx, &mut app, size);
    let info = find_text_info(&pass0.shapes, |t| t == short_text)
        .expect("the short pending status should be painted in full");
    assert!(
        !info.elided,
        "sanity: the short fixture must not be truncated"
    );

    let rect = info.rect;
    let _ = frame_pass(
        &ctx,
        &mut app,
        size,
        Some(0.0),
        vec![egui::Event::PointerMoved(rect.center())],
    );
    let _ = frame_pass(&ctx, &mut app, size, Some(1.0), Vec::new());
    let out = frame_pass(&ctx, &mut app, size, Some(1.0), Vec::new());

    let occurrences = collect_texts(&out)
        .iter()
        .filter(|t| t.as_str() == short_text)
        .count();
    assert_eq!(
        occurrences, 1,
        "a short, un-elided pending status must be painted exactly once \
         even once hovered, with no redundant tooltip - got {occurrences} \
         occurrences"
    );

    let _ = rig.gate_tx.send(());
}

// ============================================================================
// 4. The neighbouring status-band arm (the F1.14/F41.19-F41.20 "skipped
//    count" summary, shown while NOT pending) still renders correctly and is
//    unaffected by this change.
// ============================================================================

/// `(None, None)`'s own `.truncate()` call (T207) sits right next to
/// `(None, Some(text))`'s new one in the same `match` - this proves editing
/// one arm did not disturb the other, through the real pipeline (a real
/// remote-looking panel with a real `remote_skipped` count, not
/// `panel_view::show` called directly, which is already how the
/// programmer's/reviewer's own T207 test exercises this arm).
#[test]
fn skipped_count_status_arm_is_unaffected_by_the_pending_arms_fix() {
    let mut rig = rig();
    rig.state.left.remote = Some(RemoteLoc {
        server: ServerKey {
            scheme: Scheme::Ftps,
            user: "carol".to_string(),
            host: "t277-skip-srv".to_string(),
            host_shown: "t277-skip-srv".to_string(),
            port: 21,
        },
        path: RemotePath::root(),
    });
    rig.state.left.remote_skipped = (123_456, SkipKind::UnparsableLines);

    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    let size = min_inner_size_floor(&ctx);

    let out = settle(&ctx, &mut app, size);
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);

    assert!(
        app.state.pending_status(Side::Left).is_none(),
        "sanity: this test is about the non-pending `(None, None)` arm"
    );

    let info = find_text_info(&out.shapes, |t| t.contains("file(s)")).expect(
        "the left panel's F1.14/F41.20 status (with its skipped-count suffix) should be painted",
    );

    assert_eq!(
        info.rows, 1,
        "a huge skipped-count suffix at the minimum window width must \
         still stay one row, got {} rows, text {:?}",
        info.rows, info.text
    );
    assert!(
        info.elided,
        "a huge (123456) skipped count should still need truncation at \
         the minimum window width, got the full text {:?}",
        info.text
    );
    assert_eq!(
        info.last_glyph_char,
        Some(commander::format::ELLIPSIS.chars().next().unwrap()),
        "the truncated skipped-count status's last painted glyph should be \
         the ellipsis, got {:?} (full source text {:?})",
        info.last_glyph_char,
        info.text
    );
    assert!(
        info.rect.bottom() <= screen_rect.bottom() + 0.5
            && info.rect.right() <= screen_rect.right() + 0.5,
        "the skipped-count status must still lie fully inside the window \
         ({screen_rect:?}), got {:?}",
        info.rect
    );

    let _ = rig.gate_tx.send(());
}

// ============================================================================
// 5. Both Light and Dark themes render the truncated text legibly - no
//    colour/contrast regression.
// ============================================================================

/// Checks two independent things for each of the two built-in themes: (a)
/// the real render still paints the truncated pending status in exactly
/// `palette.muted_text` (not some other, possibly low-contrast, colour that
/// a careless truncation fix could have swapped in), and (b) that colour's
/// own WCAG contrast ratio against the panel's background
/// (`visuals_for`'s `panel_fill = background` mapping) clears 4.5:1, the AA
/// threshold for normal-size text - consistent with UX review Finding 87's
/// own measurement (4.75:1 Light, 6.15:1 Dark).
#[test]
fn pending_status_text_colour_is_legible_in_both_themes() {
    for (theme_name, active, theme) in [("Light", "Light", &LIGHT), ("Dark", "Dark", &DARK)] {
        let mut rig = rig();
        rig.state.settings.theme.active = active.to_string();
        let long_host = format!("a-tester-independent-{theme_name}-theme-host-for-t277");
        let unc = format!(r"\\{long_host}\share\docs");
        rig.state
            .open_typed_path(Side::Left, &unc)
            .expect("starting a background Open should not itself fail");

        let mut app = CommanderApp::new(rig.state);
        let ctx = egui::Context::default();
        let size = min_inner_size_floor(&ctx);
        let out = settle(&ctx, &mut app, size);

        let info = find_text_info(&out.shapes, |t| t.starts_with("Connecting to "))
            .expect("the pending status should be painted");

        let expected_color =
            egui::Color32::from_rgb(theme.muted_text.r, theme.muted_text.g, theme.muted_text.b);
        assert_eq!(
            info.color, expected_color,
            "the {theme_name} theme's pending status should be painted in \
             palette.muted_text ({expected_color:?}), got {:?}",
            info.color
        );

        let ratio = contrast_ratio(theme.muted_text, theme.background);
        assert!(
            ratio >= 4.5,
            "the {theme_name} theme's muted_text-on-background contrast \
             ratio should clear the WCAG AA threshold for normal text \
             (4.5:1), got {ratio}"
        );

        let _ = rig.gate_tx.send(());
    }
}
