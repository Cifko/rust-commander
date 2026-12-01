//! Independent tester's acceptance pass for T276 (F51: pin the Connecting
//! view's `Cancel` button to the bottom of the view, with the log filling
//! the space between the heading and the button, so `Cancel` no longer
//! drifts down one row per log line - UX review Finding 82, DESIGN.md
//! 5.28/F51.2 amended under "Tasks for F51/F23 UX follow-ups (T276-T278)"),
//! plus the code review's own small-`log_h` fix-up (`ScrollArea::
//! min_scrolled_height(log_h)`, needed because egui's own default
//! `min_scrolled_height` of 64.0 otherwise wins over `.max_height(log_h)`
//! whenever `log_h` is smaller than that).
//!
//! Deliberately independent of `src/ui/panel_view.rs`'s own T276 regression
//! tests (`connecting_view_cancel_position_does_not_depend_on_log_line_count`,
//! `connecting_view_cancel_stays_pinned_and_visible_when_log_h_is_small`) and
//! of `tests/t270_connecting_view_tester_acceptance.rs`/`tests/connecting.rs`:
//! this file builds its own rig (`LineInjectingConnector`, a `RemoteConnector`
//! that drives the real `ConnectReporter` pipeline with an exact, chosen
//! line count and its own text/host/dir names throughout, distinct from
//! every other rig in this codebase) and drives the real `commander::ui::
//! CommanderApp::frame` end to end, at the real app's own minimum window
//! size (`commander::ui::min_inner_size_floor`, ~626x322) and a larger one
//! (1200x800), for the line-count-invariance, overflow and short-log checks.
//! The small-`log_h`-under-64px edge case cannot be reached at the app's own
//! minimum window size (its table area is comfortably taller than 64px even
//! at the floor, as the first test below confirms directly), so that one
//! check instead calls the real, `pub` `commander::ui::panel_view::show`
//! directly with a short, hand-built rect of this file's own choosing.
//! Headless throughout (`egui::Context::run_ui` with synthetic `RawInput`);
//! no window, no OS input, no screen capture.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use commander::app::{AppState, ConnectingView, Side};
use commander::connecting::{ConnectLine, ConnectReporter, CONNECTING_VIEW_DELAY};
use commander::panel::PanelState;
use commander::remote::{
    AuthInput, ConnectError, KnownHosts, RemoteConnector, RemoteFs, ServerKey,
};
use commander::settings::{DriveSelector, MatchMode};
use commander::theme::LIGHT;
use commander::ui::palette::{Palette, CONTAINER_RADIUS};
use commander::ui::panel_view::{self, PanelChrome};
use commander::ui::{min_inner_size_floor, CommanderApp};
use eframe::egui;

const LARGE_SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

/// A `RemoteConnector` that emits exactly `line_count` lines through the
/// real `ConnectReporter` pipeline (`"row 1"` .. `"row <line_count>"`), then
/// blocks on `gate` until the test releases it - so the Connecting view
/// stays latched, with its log exactly `line_count` lines long, for however
/// many render passes a test needs. Distinct line text/host name from every
/// other rig in this codebase (`tests/connecting.rs`'s `LoudConnector` sends
/// `"line N"`; `ui/mod.rs`'s T270 rig and `tests/t270_connecting_view_
/// tester_acceptance.rs`'s rig use real/fake SMB or SFTP handshake text), so
/// a copy-paste mistake from any of them could not accidentally make this
/// file pass for the wrong reason.
struct LineInjectingConnector {
    line_count: usize,
    gate: Mutex<mpsc::Receiver<()>>,
}

impl RemoteConnector for LineInjectingConnector {
    fn connect(
        &self,
        _server: &ServerKey,
        _auth: &AuthInput,
        _trust: &KnownHosts,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        unreachable!("this rig only ever drives connect_logged")
    }

    fn connect_logged(
        &self,
        _server: &ServerKey,
        _auth: &AuthInput,
        _trust: &KnownHosts,
        reporter: &ConnectReporter,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        for i in 1..=self.line_count {
            reporter.line(format!("row {i}"));
        }
        let _ = self.gate.lock().unwrap_or_else(|p| p.into_inner()).recv();
        Err(ConnectError::Other(
            "stopped by T276 tester rig".to_string(),
        ))
    }

    fn shutdown(&self, _budget: Duration) {}
}

struct Rig {
    state: AppState,
    repaints: Arc<AtomicUsize>,
    gate_tx: mpsc::Sender<()>,
    _dirs: Vec<tempfile::TempDir>,
}

/// A left/right panel pair, each in its own tempdir, wired to a fresh
/// [`LineInjectingConnector`] that will emit exactly `line_count` lines once
/// asked to connect.
fn rig(line_count: usize) -> Rig {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("t276_leftfile.txt"), b"left").expect("write");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("t276_rightfile.txt"), b"right").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let (gate_tx, gate_rx) = mpsc::channel();
    state.remote_connector = Arc::new(LineInjectingConnector {
        line_count,
        gate: Mutex::new(gate_rx),
    });
    state.known_hosts = KnownHosts::default();

    Rig {
        state,
        repaints,
        gate_tx,
        _dirs: vec![left_dir, right_dir],
    }
}

fn wait_for_repaint(repaints: &AtomicUsize, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while repaints.load(Ordering::SeqCst) < target {
        assert!(
            Instant::now() < deadline,
            "the rig's connector never emitted {target} lines"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Starts a `sftp://` Open on Left and waits (a real-time-bounded loop,
/// never a fixed sleep) until the Connecting view has latched with exactly
/// `line_count` lines.
fn start_and_wait_for_view(state: &mut AppState, repaints: &AtomicUsize, line_count: usize) {
    let start = Instant::now();
    state
        .open_typed_path(Side::Left, "sftp://carol:pw@t276-rig-srv")
        .expect("starting a background Open should not itself fail");
    wait_for_repaint(repaints, line_count);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        state.poll_net(start + CONNECTING_VIEW_DELAY + Duration::from_millis(50));
        if state
            .connecting_view(Side::Left)
            .is_some_and(|v| v.lines.len() == line_count)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the Connecting view never latched with {line_count} lines"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn root_frame(
    ctx: &egui::Context,
    app: &mut CommanderApp,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
    out
}

/// A priming pass with no app content, then 5 full passes at `size`,
/// returning the last one - `ScrollArea::stick_to_bottom` only actually
/// commits to the bottom-most offset once it has a previous pass's content
/// height to compare against (the same settle every other stick-to-bottom
/// test in this codebase uses).
fn settle_and_capture(
    ctx: &egui::Context,
    app: &mut CommanderApp,
    size: egui::Vec2,
) -> egui::FullOutput {
    let priming = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        ..Default::default()
    };
    let mut priming_out = ctx.run_ui(priming, |_| {});
    priming_out.textures_delta.clear();
    let mut out = root_frame(ctx, app, size, Vec::new());
    for _ in 0..5 {
        out = root_frame(ctx, app, size, Vec::new());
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

/// The screen-space rect of the first `Shape::Text` shape (walking into
/// `Shape::Vec` nesting) whose text is exactly `text`.
fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
            ),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
            _ => None,
        }
    }
    out.shapes
        .iter()
        .find_map(|clipped| walk(&clipped.shape, text))
}

/// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting) that fully
/// contains `inner` - a button's own painted frame, found from its label's
/// text rect, since the frame always sits a little outside the label for the
/// button's own padding.
fn smallest_containing_rect(out: &egui::FullOutput, inner: egui::Rect) -> Option<egui::Rect> {
    fn walk(shape: &egui::Shape, inner: egui::Rect, best: &mut Option<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect_shape) => {
                let candidate = rect_shape.rect;
                if candidate.contains_rect(inner) {
                    let better = match best {
                        Some(b) => candidate.area() < b.area(),
                        None => true,
                    };
                    if better {
                        *best = Some(candidate);
                    }
                }
            }
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    walk(s, inner, best);
                }
            }
            _ => {}
        }
    }
    let mut best = None;
    for clipped in &out.shapes {
        walk(&clipped.shape, inner, &mut best);
    }
    best
}

fn cancel_frame_rect(out: &egui::FullOutput) -> egui::Rect {
    let text = text_rect(out, "Cancel").expect("Cancel should be painted");
    smallest_containing_rect(out, text).expect("Cancel should paint its own frame rect")
}

/// Every painted `Shape::Rect` whose fill is `palette.list_background` and
/// whose corner radius is the app-wide container radius - the panel's own
/// table-area background (`ui/panel_view.rs::show`), the same way the
/// programmer's/reviewer's own tests pick it out, reimplemented
/// independently here (own helper, not imported from either).
fn table_area_rects(out: &egui::FullOutput, palette: &Palette) -> Vec<egui::Rect> {
    fn walk(shape: &egui::Shape, palette: &Palette, found: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(r)
                if r.fill == palette.list_background
                    && r.corner_radius == egui::CornerRadius::same(CONTAINER_RADIUS) =>
            {
                found.push(r.rect);
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, palette, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, palette, &mut found);
    }
    found
}

// ============================================================================
// 1. Cancel's position never depends on the log's line count (1, 3 or 100
//    lines), at both the app's own minimum window size and a larger one.
// ============================================================================

/// T276 (#82)'s direct regression coverage, driven through the real
/// production pipeline (a real `RemoteConnector`, real `AppState`/
/// `CommanderApp`, no hand-built `ConnectingView` fixture) rather than
/// trusting the programmer's own unit tests. Catches: any change that makes
/// `Cancel` follow the log's own `ScrollArea` instead of sitting at a fixed
/// offset from the view's bottom (the pre-fix bug - `Cancel` would move
/// ~21px per line until the log filled the available space).
#[test]
fn cancel_rect_is_identical_at_1_3_and_100_lines_at_min_and_large_window_sizes() {
    let floor_ctx = egui::Context::default();
    let min_size = min_inner_size_floor(&floor_ctx);

    for (size_name, size) in [("min (floor)", min_size), ("large", LARGE_SIZE)] {
        let mut rects: Vec<(usize, egui::Rect)> = Vec::new();

        for line_count in [1usize, 3, 100] {
            let mut rig = rig(line_count);
            start_and_wait_for_view(&mut rig.state, &rig.repaints, line_count);
            let gate_tx = rig.gate_tx.clone();
            let mut app = CommanderApp::new(rig.state);
            let ctx = egui::Context::default();

            let out = settle_and_capture(&ctx, &mut app, size);
            let rect = cancel_frame_rect(&out);
            rects.push((line_count, rect));

            let _ = gate_tx.send(());
        }

        let (first_count, first_rect) = rects[0];
        for &(count, rect) in &rects[1..] {
            assert!(
                (rect.top() - first_rect.top()).abs() <= 0.5
                    && (rect.bottom() - first_rect.bottom()).abs() <= 0.5,
                "at the {size_name} window size ({size:?}), Cancel's frame moved with \
                 the log's line count: {first_count} lines -> {first_rect:?}, \
                 {count} lines -> {rect:?}"
            );
        }
    }
}

// ============================================================================
// 2. The small-log_h edge case: a short panel forces log_h well under egui's
//    own 64px ScrollArea floor - Cancel must still be fully painted and
//    pinned to the inner area's bottom edge, not clipped away.
// ============================================================================

/// Code review MINOR 1/T276's own fix-up (`ScrollArea::min_scrolled_height
/// (log_h)`): without it, egui's default `min_scrolled_height` (64.0) wins
/// over `.max_height(log_h)` whenever `log_h` is smaller than that, forcing
/// the log's `ScrollArea` to 64px regardless and pushing `Cancel` (reserved
/// right after it, at the fixed `log_h` offset) below `connecting_view`'s
/// own `inner` rect, where `ui.shrink_clip_rect(inner)` clips it away
/// entirely - it fails to paint at all. A different panel size (310x140) and
/// different line text (`"alpha"`/`"beta"`) than the programmer's own
/// regression test (300x150, `"step 0"`.."step 2"), calling the real, `pub`
/// `panel_view::show` directly (not through the whole app, since the app's
/// own minimum window never actually reaches this edge case - confirmed by
/// the measurement below).
#[test]
fn cancel_stays_painted_and_pinned_when_log_h_is_forced_under_the_64px_scroll_area_floor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    let palette = Palette::from(&LIGHT);
    let title = "Connecting to t276-small-rig-srv...";
    let lines = vec![
        ConnectLine {
            at: Duration::from_millis(10),
            text: "alpha".to_string(),
        },
        ConnectLine {
            at: Duration::from_millis(20),
            text: "beta".to_string(),
        },
    ];

    const PANEL_SIZE: egui::Vec2 = egui::vec2(310.0, 140.0);
    const MARGIN: f32 = 12.0; // connecting_view's own inner margin (F51.2).

    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(Default::default(), |_| {});
    for _ in 0..5 {
        out.textures_delta.clear();
        out = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(PANEL_SIZE, |ui| {
                let _ = panel_view::show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: Some(title),
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: Some(ConnectingView {
                            title,
                            lines: &lines,
                        }),
                    },
                );
            });
        });
    }
    out.textures_delta.clear();

    let table_areas = table_area_rects(&out, &palette);
    assert_eq!(
        table_areas.len(),
        1,
        "sanity: exactly one table area, got {table_areas:?}"
    );
    let expected_bottom = table_areas[0].bottom() - MARGIN;

    let cancel_text = text_rect(&out, "Cancel").expect(
        "Cancel must still be painted even when the heading leaves log_h well \
         under egui's own 64px ScrollArea floor",
    );
    let cancel_frame = smallest_containing_rect(&out, cancel_text)
        .expect("Cancel should paint its own frame rect");

    assert!(
        (cancel_frame.bottom() - expected_bottom).abs() <= 1.0,
        "expected Cancel's frame to stay pinned to the view's own inner \
         bottom edge ({expected_bottom}) even with a small log_h, got \
         {cancel_frame:?}"
    );
}

// ============================================================================
// 3. An overflowing (100-line) log keeps a clean ~8px gap above Cancel, and
//    still sticks to the bottom (shows the newest line, not the oldest).
// ============================================================================

#[test]
fn overflowing_log_keeps_a_clean_8px_gap_above_cancel_and_still_sticks_to_the_newest_line() {
    let mut rig = rig(100);
    start_and_wait_for_view(&mut rig.state, &rig.repaints, 100);
    let gate_tx = rig.gate_tx.clone();
    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();

    let out = settle_and_capture(&ctx, &mut app, LARGE_SIZE);

    let newest_rect = text_rect(&out, "row 100")
        .expect("the newest log line should be painted (stick-to-bottom)");
    assert!(
        text_rect(&out, "row 1").is_none(),
        "the oldest line should have scrolled out of view once the log \
         overflowed - stick-to-bottom should show the newest line, not the \
         oldest"
    );

    let cancel = cancel_frame_rect(&out);
    let gap = cancel.top() - newest_rect.bottom();
    assert!(
        (gap - 8.0).abs() <= 0.5,
        "expected a clean 8px gap from the newest visible log line up to \
         Cancel's own frame, got {gap} (newest line {newest_rect:?}, Cancel \
         frame {cancel:?})"
    );

    let _ = gate_tx.send(());
}

// ============================================================================
// 4. A short (2-line) log leaves blank space below it, but Cancel still sits
//    at the exact same fixed bottom position an overflowing log leaves it
//    at - not immediately after the short content.
// ============================================================================

#[test]
fn short_log_leaves_blank_space_but_cancel_still_sits_at_the_same_fixed_bottom_position() {
    let mut short_rig = rig(2);
    start_and_wait_for_view(&mut short_rig.state, &short_rig.repaints, 2);
    let short_gate = short_rig.gate_tx.clone();
    let mut short_app = CommanderApp::new(short_rig.state);
    let short_ctx = egui::Context::default();
    let short_out = settle_and_capture(&short_ctx, &mut short_app, LARGE_SIZE);

    let mut full_rig = rig(100);
    start_and_wait_for_view(&mut full_rig.state, &full_rig.repaints, 100);
    let full_gate = full_rig.gate_tx.clone();
    let mut full_app = CommanderApp::new(full_rig.state);
    let full_ctx = egui::Context::default();
    let full_out = settle_and_capture(&full_ctx, &mut full_app, LARGE_SIZE);

    let short_cancel = cancel_frame_rect(&short_out);
    let full_cancel = cancel_frame_rect(&full_out);
    assert!(
        (short_cancel.top() - full_cancel.top()).abs() <= 0.5
            && (short_cancel.bottom() - full_cancel.bottom()).abs() <= 0.5,
        "a short, 2-line log should leave Cancel at the exact same fixed \
         position a full, 100-line log leaves it at (same window size) - \
         short-log Cancel {short_cancel:?}, full-log Cancel {full_cancel:?}"
    );

    let last_short_line =
        text_rect(&short_out, "row 2").expect("the short log's own last line should be painted");
    let gap_below_short_log = short_cancel.top() - last_short_line.bottom();
    assert!(
        gap_below_short_log > 50.0,
        "expected a short, 2-line log to leave a lot of blank space before \
         Cancel (pinned to the bottom, not following directly after the \
         content), got only {gap_below_short_log}px"
    );

    assert!(
        collect_texts(&short_out).iter().any(|t| t == "Cancel"),
        "Cancel should still be painted with a short log"
    );
    assert!(
        collect_texts(&short_out).iter().any(|t| t == "row 1"),
        "the short log's own content should still render"
    );

    let _ = short_gate.send(());
    let _ = full_gate.send(());
}
