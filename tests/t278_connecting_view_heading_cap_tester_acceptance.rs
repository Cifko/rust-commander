//! Independent tester's acceptance pass for T278 (F51: cap the Connecting
//! view's heading at 2 rows with a `LayoutJob`/`wrap.max_rows = 2`/
//! `wrap.break_anywhere = true`, eliding with "..." and showing the full
//! text on hover, so an extreme host name can never push `Cancel` out of
//! the view or squeeze the log to a clipped sliver - UX review Finding
//! 84/88, DESIGN.md 5.28/F51.2 amended under "Tasks for F51/F23 UX
//! follow-ups (T276-T278)").
//!
//! Deliberately independent of `src/ui/panel_view.rs`'s own T278 tests (the
//! programmer's `connecting_view_caps_an_extreme_heading_at_two_rows_and_
//! keeps_cancel_and_the_log_visible` and this tester's own additional
//! `tester_*` checks added alongside it) and of `tests/t276_connecting_
//! view_cancel_pin_tester_acceptance.rs`/`tests/t270_connecting_view_
//! tester_acceptance.rs`: this file builds its own rig
//! (`ExtremeHostConnector`, a `RemoteConnector` with its own distinct line
//! text/host/dir names, never reused from any other rig in this codebase)
//! and drives the real `commander::ui::CommanderApp::frame` end to end, at
//! the real app's own minimum window size
//! (`commander::ui::min_inner_size_floor`, ~626x322) - genuinely the
//! smallest window the real app can ever be sized to, not a hand-picked
//! literal. Headless throughout (`egui::Context::run_ui` with synthetic
//! `RawInput`); no window, no OS input, no screen capture.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use commander::app::{AppState, Side};
use commander::connecting::{ConnectReporter, CONNECTING_VIEW_DELAY};
use commander::panel::PanelState;
use commander::remote::{
    AuthInput, ConnectError, KnownHosts, RemoteConnector, RemoteFs, ServerKey,
};
use commander::ui::{min_inner_size_floor, CommanderApp};
use eframe::egui;

/// An extreme, legal, multi-label host - 4 labels of 60 characters each,
/// the exact construction UX review Findings 84/88 used to reproduce the
/// bug (`docs/UX_REVIEW.md`). A different filler letter than every other
/// T278 fixture (the programmer's own test, and this tester's own
/// `panel_view.rs` checks) so this file cannot accidentally pass only
/// because it shares a literal string with one of them.
fn extreme_host() -> String {
    let label = "z".repeat(60);
    format!("{label}.{label}.{label}.{label}.example")
}

/// A `RemoteConnector` that emits `lines` (its own distinct text, through
/// the real `ConnectReporter` pipeline) then blocks on `gate` until the
/// test releases it - so the Connecting view stays latched for however many
/// render passes a test needs. Modeled on `tests/t276_connecting_view_
/// cancel_pin_tester_acceptance.rs`'s own `LineInjectingConnector`, with its
/// own distinct line texts so a copy-paste mistake from that file could not
/// accidentally make this one pass for the wrong reason.
struct ExtremeHostConnector {
    lines: Vec<String>,
    gate: Mutex<mpsc::Receiver<()>>,
}

impl RemoteConnector for ExtremeHostConnector {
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
        for line in &self.lines {
            reporter.line(line.clone());
        }
        let _ = self.gate.lock().unwrap_or_else(|p| p.into_inner()).recv();
        Err(ConnectError::Other(
            "stopped by T278 tester rig".to_string(),
        ))
    }

    fn shutdown(&self, _budget: Duration) {}
}

struct Rig {
    state: AppState,
    gate_tx: mpsc::Sender<()>,
    _dirs: Vec<tempfile::TempDir>,
}

/// A left/right panel pair, each in its own tempdir, wired to a fresh
/// [`ExtremeHostConnector`] that will emit exactly `lines` once asked to
/// connect.
fn rig(lines: Vec<String>) -> Rig {
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("t278_leftfile.txt"), b"left").expect("write");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("t278_rightfile.txt"), b"right").expect("write");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let mut state = AppState::new(left, right);
    let (gate_tx, gate_rx) = mpsc::channel();
    state.remote_connector = Arc::new(ExtremeHostConnector {
        lines,
        gate: Mutex::new(gate_rx),
    });
    state.known_hosts = KnownHosts::default();

    Rig {
        state,
        gate_tx,
        _dirs: vec![left_dir, right_dir],
    }
}

/// Starts an `sftp://` Open on Left for `host` and waits (a real-time-bounded
/// loop, never a fixed sleep) until the Connecting view has latched - a
/// genuine (if typically sub-millisecond) race against the real background
/// thread `ExtremeHostConnector::connect_logged` runs on, the same technique
/// `tests/t276_connecting_view_cancel_pin_tester_acceptance.rs`'s own
/// `start_and_wait_for_view` uses.
fn start_and_wait_for_view(state: &mut AppState, host: &str) {
    let start = Instant::now();
    state
        .open_typed_path(Side::Left, &format!("sftp://{host}:2222"))
        .expect("starting a background Open should not itself fail");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        state.poll_net(start + CONNECTING_VIEW_DELAY + Duration::from_millis(50));
        if state.connecting_view(Side::Left).is_some() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the Connecting view never latched for the extreme host"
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
/// returning the last one - the same multi-pass settle every other
/// `stick_to_bottom` test in this codebase uses.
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

/// Like [`text_rect`], but also returns the `ClippedShape::clip_rect` that
/// was actually in effect when it was painted, and the galley's own row
/// count and `elided` flag. The galley's own layout rect alone still has a
/// plausible-looking position and size *even once egui has clipped it down
/// to nothing*, so it alone cannot tell "painted and visible" apart from
/// "painted, but entirely clipped away" (exactly #84's own failure mode for
/// `Cancel`: pushed below the view's clip rect) - this is the lookup that
/// actually tells the two apart.
struct FoundText {
    rect: egui::Rect,
    clip: egui::Rect,
    rows: usize,
    elided: bool,
}

fn find_text(out: &egui::FullOutput, text: &str) -> Option<FoundText> {
    fn walk(clip: egui::Rect, shape: &egui::Shape, text: &str) -> Option<FoundText> {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                Some(FoundText {
                    rect: egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                    clip,
                    rows: text_shape.galley.rows.len(),
                    elided: text_shape.galley.elided,
                })
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(clip, s, text)),
            _ => None,
        }
    }
    out.shapes
        .iter()
        .find_map(|clipped| walk(clipped.clip_rect, &clipped.shape, text))
}

/// Every occurrence (not just the first) of a painted `Shape::Text` whose
/// text is exactly `text`, together with its own clip rect - used below to
/// tell the heading's own copy of the title apart from the F23.3 status
/// line's copy (both share `job.text`) by position.
fn find_all_text(out: &egui::FullOutput, text: &str) -> Vec<FoundText> {
    fn walk(clip: egui::Rect, shape: &egui::Shape, text: &str, acc: &mut Vec<FoundText>) {
        match shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                acc.push(FoundText {
                    rect: egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                    clip,
                    rows: text_shape.galley.rows.len(),
                    elided: text_shape.galley.elided,
                });
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(clip, s, text, acc)),
            _ => {}
        }
    }
    let mut acc = Vec::new();
    for clipped in &out.shapes {
        walk(clipped.clip_rect, &clipped.shape, text, &mut acc);
    }
    acc
}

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

fn cancel_frame(out: &egui::FullOutput) -> FoundText {
    let text = find_text(out, "Cancel").expect("Cancel should be painted");
    let frame_rect =
        smallest_containing_rect(out, text.rect).expect("Cancel should paint its own frame rect");
    FoundText {
        rect: frame_rect,
        clip: text.clip,
        rows: text.rows,
        elided: text.elided,
    }
}

// ============================================================================
// 1. #84/#88's own reproduction scenario, through the real pipeline: the
//    heading stays <= 2 rows, Cancel is genuinely visible (not merely
//    "painted somewhere"), and the newest log line is genuinely visible too.
// ============================================================================

/// Driven through the real production pipeline (a real `RemoteConnector`,
/// real `AppState`/`CommanderApp`, no hand-built `ConnectingView` fixture)
/// at the real app's own minimum window size. Before T278, this host made
/// the heading grow unboundedly (11 rows at this window size, per #84's own
/// measurement), squeezing the log to a clipped sliver and pushing `Cancel`
/// below the view's own clip rect, where it was painted with a
/// plausible-looking rect but an effectively empty clip rect intersection -
/// caught here via [`find_text`]'s own clip-rect check, not just "a Cancel
/// shape exists somewhere".
#[test]
fn extreme_host_heading_stays_capped_and_cancel_and_newest_log_line_are_genuinely_visible_at_the_apps_own_minimum_window_size(
) {
    let host = extreme_host();
    let lines = vec![
        format!("Resolving {host}..."),
        format!("{host} resolved to 203.0.113.9"),
        "Signed in.".to_string(),
    ];
    let mut rig = rig(lines);
    start_and_wait_for_view(&mut rig.state, &host);
    let gate_tx = rig.gate_tx.clone();
    let title = rig
        .state
        .pending_status(Side::Left)
        .expect("a pending status should be set while connecting")
        .to_string();
    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();

    let min_size = min_inner_size_floor(&ctx);
    let out = settle_and_capture(&ctx, &mut app, min_size);

    // Neither copy of the full title text (the heading, or the F23.3
    // status line's own copy below the table, both of which preserve
    // `job.text` as the complete, un-elided input per `Galley`'s own
    // contract) may ever lay out more than T278's 2-row cap.
    let title_occurrences = find_all_text(&out, &title);
    assert!(
        !title_occurrences.is_empty(),
        "the full title text {title:?} should be painted at least once"
    );
    for found in &title_occurrences {
        assert!(
            found.rows <= 2,
            "no painted copy of the full title text {title:?} should lay \
             out more than 2 rows, got {} at {:?}",
            found.rows,
            found.rect
        );
    }

    let cancel = cancel_frame(&out);
    assert!(
        cancel.clip.expand(0.5).contains_rect(cancel.rect),
        "Cancel's own painted rect {:?} must be fully inside the clip \
         rect {:?} actually in effect when it was painted at the app's \
         own minimum window size with an extreme host - #84's own failure \
         mode leaves a plausible-looking rect that is entirely clipped \
         away, not literally absent",
        cancel.rect,
        cancel.clip
    );

    let newest =
        find_text(&out, "Signed in.").expect("the newest log line's own text should be painted");
    assert!(
        newest.clip.expand(0.5).contains_rect(newest.rect),
        "the newest log line's text {:?} must be fully inside its own \
         clip rect {:?}, genuinely visible rather than squeezed away by \
         an unbounded heading",
        newest.rect,
        newest.clip
    );
    assert!(
        newest.rect.bottom() <= cancel.rect.top() + 0.5,
        "the newest log line's text {:?} should sit fully above Cancel's \
         own frame {:?}",
        newest.rect,
        cancel.rect
    );

    let _ = gate_tx.send(());
}

// ============================================================================
// 2. The 2-row-capped heading still leaves the log real, usable room - not
//    merely technically nonzero - at the app's own minimum window size.
// ============================================================================

#[test]
fn two_row_heading_leaves_several_rows_of_real_room_for_the_log_at_the_apps_own_minimum_window_size(
) {
    let host = extreme_host();
    let lines = vec!["Opening...".to_string()];
    let mut rig = rig(lines);
    start_and_wait_for_view(&mut rig.state, &host);
    let gate_tx = rig.gate_tx.clone();
    let title = rig
        .state
        .pending_status(Side::Left)
        .expect("a pending status should be set while connecting")
        .to_string();
    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();

    let min_size = min_inner_size_floor(&ctx);
    let row_h = {
        let mut row_h = 0.0;
        let mut probe = ctx.run_ui(Default::default(), |ui| {
            row_h = ui.text_style_height(&egui::TextStyle::Body);
        });
        probe.textures_delta.clear();
        row_h
    };
    let out = settle_and_capture(&ctx, &mut app, min_size);

    let heading = find_all_text(&out, &title)
        .into_iter()
        .find(|f| f.rows == 2)
        .expect("the heading should be the 2-row-capped copy of the title");
    let cancel = cancel_frame(&out);

    const GAP: f32 = 8.0;
    let log_h = (cancel.rect.top() - GAP) - (heading.rect.bottom() + GAP);
    assert!(
        log_h >= row_h * 3.0,
        "expected the log area to have room for at least 3 ordinary rows \
         (row height {row_h}) once the heading is capped at 2 rows, got \
         log_h {log_h} (heading bottom {}, Cancel frame top {})",
        heading.rect.bottom(),
        cancel.rect.top()
    );

    let _ = gate_tx.send(());
}

// ============================================================================
// 3. An ordinary, short host is unaffected: the heading is still exactly 1
//    row at the app's own minimum window size.
// ============================================================================

#[test]
fn short_host_heading_stays_at_one_row_through_the_real_pipeline() {
    let host = "t278-srv".to_string();
    let lines = vec!["Opening t278-srv...".to_string(), "Signed in.".to_string()];
    let mut rig = rig(lines);
    start_and_wait_for_view(&mut rig.state, &host);
    let gate_tx = rig.gate_tx.clone();
    let title = rig
        .state
        .pending_status(Side::Left)
        .expect("a pending status should be set while connecting")
        .to_string();
    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();

    let min_size = min_inner_size_floor(&ctx);
    let out = settle_and_capture(&ctx, &mut app, min_size);

    let occurrences = find_all_text(&out, &title);
    assert!(
        !occurrences.is_empty(),
        "the short title {title:?} should be painted at least once"
    );
    for found in &occurrences {
        assert_eq!(
            found.rows, 1,
            "a short, ordinary host's heading/status text should stay \
             exactly 1 row, got {} at {:?}",
            found.rows, found.rect
        );
        assert!(
            !found.elided,
            "a short, ordinary host's heading/status text should not be \
             elided, got {:?}",
            found.rect
        );
    }

    let cancel = cancel_frame(&out);
    assert!(
        cancel.clip.expand(0.5).contains_rect(cancel.rect),
        "Cancel should still be fully visible with an ordinary, unaffected \
         short host"
    );

    let _ = gate_tx.send(());
}

// ============================================================================
// 4. The full, original heading text is retrievable via a real hover, driven
//    through the real pipeline's own tooltip mechanism.
// ============================================================================

/// Real synthetic hover (`PointerMoved` once, then two passes with no new
/// pointer event so `PointerState::begin_pass` carries the position forward
/// while `RawInput::time` advances past the tooltip delay) on the elided
/// heading - the same timing sequence `src/ui/panel_view.rs`'s own
/// `path_header_shows_a_full_path_tooltip_only_when_hovered_and_front_
/// elided`/this tester's own `tester_elided_heading_shows_the_full_text_
/// via_the_elided_flag_and_a_real_hover` use, driven here through the whole
/// real app rather than `panel_view::show` directly.
#[test]
fn hovering_the_elided_heading_through_the_real_pipeline_shows_the_full_text_in_a_tooltip() {
    let host = extreme_host();
    let lines = vec!["Opening...".to_string()];
    let mut rig = rig(lines);
    start_and_wait_for_view(&mut rig.state, &host);
    let gate_tx = rig.gate_tx.clone();
    let title = rig
        .state
        .pending_status(Side::Left)
        .expect("a pending status should be set while connecting")
        .to_string();
    let mut app = CommanderApp::new(rig.state);
    let ctx = egui::Context::default();
    let min_size = min_inner_size_floor(&ctx);

    let out0 = settle_and_capture(&ctx, &mut app, min_size);
    let heading = find_all_text(&out0, &title)
        .into_iter()
        .find(|f| f.rows == 2 && f.elided)
        .expect("the heading should be the 2-row, elided copy of the title");
    let before_count = find_all_text(&out0, &title).len();

    let hover_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, min_size)),
        time: Some(0.0),
        events: vec![egui::Event::PointerMoved(heading.rect.center())],
        ..Default::default()
    };
    let mut hover_out = ctx.run_ui(hover_input, |ui| app.frame(ui));
    hover_out.textures_delta.clear();

    let later_input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, min_size)),
        time: Some(1.0),
        ..Default::default()
    };
    let mut settle1 = ctx.run_ui(later_input(), |ui| app.frame(ui));
    settle1.textures_delta.clear();
    let mut out3 = ctx.run_ui(later_input(), |ui| app.frame(ui));
    out3.textures_delta.clear();

    let after_count = collect_texts(&out3).iter().filter(|t| **t == title).count();
    assert!(
        after_count > before_count,
        "expected the full title text to be painted at least one more \
         time than the {before_count} baseline occurrence(s) (egui's own \
         show_tooltip_when_elided hover tooltip) once the elided heading \
         is hovered through the real pipeline and the tooltip delay has \
         passed, got {after_count} occurrence(s) among {:?}",
        collect_texts(&out3)
    );

    let _ = gate_tx.send(());
}
