//! Renders the Queue window (F16): a separate native OS window, opened by
//! `Queue: N` or an errored finished summary's `Details` in the operations
//! strip (`ui/ops_strip.rs`, F15.4/F15.2), showing everything the strip's
//! one line can't - the running job's full detail (F16.2), every queued job
//! in FIFO order with its own `Remove` button (F16.3), and, for a finished
//! job with errors, every individual error (F16.5), not just the strip's
//! collapsed `N error(s)` count.
//!
//! [`show_window`] follows `ui/settings_view.rs::show_window`'s exact shape
//! (DESIGN.md section 5.4 "Windows"): an egui immediate viewport
//! (`ctx.show_viewport_immediate`) with a fixed id, title `Queue`, an
//! initial inner size of 640x480 (F16.1) and no window level (an ordinary
//! top-level window, like Settings); its content wrapped in
//! `egui::CentralPanel`, except on the `ViewportClass::EmbeddedWindow`
//! fallback, where the `Ui` is already inside an `egui::Window` of its own
//! and only the content is drawn; its own `ThemeSync::begin_pass`/`end_pass`
//! pair around that content; Esc read from this viewport's own input; the
//! native close button read only on `Immediate`/`Deferred` (see
//! `settings_view::show_window`'s doc comment for exactly why reading
//! `close_requested()` on `EmbeddedWindow` would misread the *root*
//! viewport's own close request); and `queue_focus_request` sent as
//! `ViewportCommand::Focus` and cleared, mirroring `settings_focus_request`.
//!
//! Unlike Settings, the Queue window has no popup of its own (no colour
//! picker, no combo box) for F6.4's exception to protect - every control
//! here is a plain button - so Esc is read unconditionally, with no
//! `egui::Popup::is_any_open` check.
//!
//! Also unlike Settings, there is no separate draft and so no
//! `DialogOutcome`: this window only ever *shows and controls existing
//! jobs* (F16.8), through the very same [`crate::ui::ops_strip::
//! OpsStripAction`] values the strip itself reports (Cancel, the four
//! conflict answers, Dismiss) plus `Remove` on a queued job, which - per
//! DESIGN.md's own wording ("Remove is `AppState::cancel_job` on a queued
//! id, which already removes it from `ops.queued`") - is exactly the same
//! `AppState::cancel_job` call the strip's own Cancel button already makes,
//! so [`show_content`] reports it as the very same [`OpsStripAction::
//! Cancel`] rather than a new variant. [`show_window`] applies whatever
//! [`show_content`] returns directly (`state.cancel_job`/
//! `answer_conflict`/`dismiss_finished_summary`), the same way
//! `settings_view::show_window` applies `confirm_settings`/
//! `cancel_settings` directly rather than handing a `DialogOutcome` back to
//! `ui/mod.rs`.
//!
//! [`job_title`], [`from_line`], [`to_line`] and [`bytes_line`] are kept
//! `egui`-free (plain functions from a [`crate::app::JobMeta`]/
//! [`crate::jobs::Progress`] to a `String`), matching the
//! egui-free-where-possible approach `ui/ops_strip.rs`'s own small text
//! helpers already use - testable with no `egui::Context` at all.

use std::time::Instant;

use eframe::egui;

use crate::app::{AppState, JobMeta, OpsStripState};
use crate::format::format_size;
use crate::jobs::{ConflictChoice, Progress};
use crate::ops::OpKind;
use crate::ui::keys::{consume_key_help_key, map_queue_key, QueueKeyAction};
use crate::ui::ops_strip::{
    finished_clean_text, finished_error_summary_text, operation_noun, progress_fraction,
    progress_unit_label, OpsStripAction,
};
use crate::ui::palette::{progress_bar_fill, Palette, ThemeSync, CONTROL_RADIUS};

/// F16.4's exact empty-state text: nothing running, nothing queued and no
/// finished summary.
const EMPTY_STATE_TEXT: &str = "No operations are running or queued.";

/// DESIGN.md section 5.4 "Windows": shows the Queue window as an egui
/// immediate viewport, following `ui/settings_view.rs::show_window`'s
/// pattern (see this module's own doc comment for exactly how, and where it
/// deliberately differs). Only ever called while `state.queue_window` is
/// `true` (`ui/mod.rs::CommanderApp::frame`); not calling it on a frame is
/// what closes the native window.
pub fn show_window(
    ctx: &egui::Context,
    state: &mut AppState,
    theme_sync: &mut ThemeSync,
    now: Instant,
) {
    let viewport_id = egui::ViewportId::from_hash_of("queue_window");

    // F16.1: bring the existing window to the front and clear the request -
    // the one and only place that clears it, mirroring
    // `settings_view::show_window`'s handling of `settings_focus_request`.
    if state.queue_focus_request {
        ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
        state.queue_focus_request = false;
    }

    let builder = egui::ViewportBuilder::default()
        .with_title("Queue")
        .with_inner_size([640.0, 480.0])
        .with_min_inner_size([480.0, 360.0]);

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);

        // F44.2 (T220): plain F1 opens (or focuses) the Keyboard shortcuts
        // window, checked and consumed before this window's own Esc reading
        // below ever sees the event. Called directly, not through
        // `Command::ShowKeyHelp`'s normal dispatch, so a modal dialog open
        // in the main window does not block it; nothing in `state.ops` is
        // read or changed either way.
        if consume_key_help_key(&child_ctx) {
            state.open_key_help();
        }

        // F16.7: Esc closes the window. No popup of this window's own for
        // F6.4's exception to protect (see this module's doc comment), so
        // this is read unconditionally.
        //
        // T221 (F44 deferred follow-up): which key this is comes from
        // `map_queue_key`, listed as a checked row in the `Queue window`
        // section of `ui/key_help.rs::KEY_HELP` (F44) - change both
        // together; its coverage test fails otherwise. The actual consuming
        // below still matches `map_queue_key`'s own `Modifiers::
        // matches_logically` semantics exactly (removing every matching
        // event, not just the first), the same as the `consume_key` call
        // this replaced.
        let esc = child_ctx.input_mut(|input| {
            let mut esc = false;
            input.events.retain(|event| {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                {
                    if let Some(QueueKeyAction::Escape) = map_queue_key(*key, *modifiers) {
                        esc = true;
                        return false;
                    }
                }
                true
            });
            esc
        });

        // See `settings_view::show_window`'s doc comment for exactly why
        // this is only read on `Immediate`/`Deferred`, never on the
        // `EmbeddedWindow` fallback (where it would misread the *root*
        // viewport's own close request).
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        let draw_content = |ui: &mut egui::Ui| show_content(ui, &state.ops, now, &palette);
        let action = if class == egui::ViewportClass::EmbeddedWindow {
            draw_content(ui)
        } else {
            egui::CentralPanel::default().show(ui, draw_content).inner
        };

        match action {
            Some(OpsStripAction::Cancel(id)) => state.cancel_job(id),
            Some(OpsStripAction::AnswerConflict(id, choice)) => state.answer_conflict(id, choice),
            Some(OpsStripAction::DismissFinished) => state.dismiss_finished_summary(),
            // Nothing in this window's own content reports `OpenQueue` -
            // the window is already open. Kept exhaustive so a future
            // `OpsStripAction` variant isn't silently dropped here.
            Some(OpsStripAction::OpenQueue) | None => {}
        }

        // F16.7: Esc or the close button closes only this window, with no
        // confirmation (F17.10) and without touching any job (F16.8).
        if esc || close_clicked {
            state.close_queue_window();
        }

        // Only while the window is still open - see
        // `settings_view::show_window`'s doc comment on its own matching
        // `end_pass` call for why running this after the window has just
        // closed would paint one stray empty frame into a viewport egui is
        // about to drop anyway.
        if state.queue_window {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }
    });
}

/// The Queue window's whole content (F16.2-F16.5), in order: the `Running`
/// section (while a job runs), the `Queued (N)` section (every waiting job,
/// FIFO, numbered from 1, F16.3), the `Last finished` section (while a
/// summary exists and hasn't auto-hidden, F16.5/F3.10), or, when none of the
/// three apply, F16.4's empty-state text. The content sits inside a
/// `ScrollArea` so every queued job can be seen (F16.6, e.g. all 30 of 30).
///
/// `now` gates the `Last finished` section the same way
/// `ui/ops_strip.rs::show` gates its own finished-summary branch
/// (`FinishedSummary::is_expired`), so an expired clean summary disappears
/// from this window at the same moment it disappears from the strip, even
/// while this window stays open because other jobs are still
/// running/queued (`ui/mod.rs` keeps scheduling the repaint that makes that
/// moment actually arrive, via its own `time_until_expiry`-driven
/// `request_repaint_after`, unchanged by this parameter).
fn show_content(
    ui: &mut egui::Ui,
    ops: &OpsStripState,
    now: Instant,
    palette: &Palette,
) -> Option<OpsStripAction> {
    let mut action = None;

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let has_running = ops.running.is_some();
            let has_queued = !ops.queued.is_empty();
            let visible_finished = ops.finished.as_ref().filter(|f| !f.is_expired(now));
            let has_finished = visible_finished.is_some();

            if !has_running && !has_queued && !has_finished {
                ui.label(EMPTY_STATE_TEXT);
                return;
            }

            if let Some(running) = &ops.running {
                ui.strong("Running");
                show_job_summary(ui, &running.meta);
                if let Some(progress) = &running.progress {
                    ui.label(format!("Current: {}", progress.current.display()));
                    ui.label(format!(
                        "{} / {} {}",
                        progress.files_done,
                        progress.files_total,
                        progress_unit_label(running.meta.kind)
                    ));
                    if matches!(
                        running.meta.kind,
                        OpKind::Copy | OpKind::Move | OpKind::Pack
                    ) {
                        ui.label(bytes_line(progress));
                    }
                    let frac = progress_fraction(progress.bytes_done, progress.bytes_total);
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .show_percentage()
                            .corner_radius(CONTROL_RADIUS)
                            // T55/F19 Finding 8: same lighter fill as the
                            // ops strip's own bar - see
                            // `palette::progress_bar_fill`'s doc comment.
                            .fill(progress_bar_fill(palette)),
                    );
                }

                // F16.2: "With a conflict pending, the F3.8 text and its five
                // buttons are shown here too" - in place of the plain `Cancel`
                // button, the same way the strip itself replaces its own
                // progress/`Cancel` with the conflict prompt (F15.2).
                if let Some(conflict) = &ops.conflict {
                    ui.label(format!("\"{}\" already exists", conflict.dest.display()));
                    ui.horizontal(|ui| {
                        if ui.button("Overwrite").clicked() {
                            action = Some(OpsStripAction::AnswerConflict(
                                conflict.id,
                                ConflictChoice::Overwrite,
                            ));
                        }
                        if ui.button("Skip").clicked() {
                            action = Some(OpsStripAction::AnswerConflict(
                                conflict.id,
                                ConflictChoice::Skip,
                            ));
                        }
                        if ui.button("Overwrite all").clicked() {
                            action = Some(OpsStripAction::AnswerConflict(
                                conflict.id,
                                ConflictChoice::OverwriteAll,
                            ));
                        }
                        if ui.button("Skip all").clicked() {
                            action = Some(OpsStripAction::AnswerConflict(
                                conflict.id,
                                ConflictChoice::SkipAll,
                            ));
                        }
                        if ui.button("Cancel job").clicked() {
                            action = Some(OpsStripAction::Cancel(conflict.id));
                        }
                    });
                } else if ui.button("Cancel").clicked() {
                    action = Some(OpsStripAction::Cancel(running.id));
                }
                ui.add_space(8.0);
            }

            if has_queued {
                ui.strong(format!("Queued ({})", ops.queued.len()));
                for (i, (id, meta)) in ops.queued.iter().enumerate() {
                    // The reviewer's F16.3 finding on this loop: `N.`, the title
                    // and `Remove` are all fixed-size, so they're laid out
                    // together in one `ui.horizontal` row first - a row made
                    // entirely of fixed-size controls can never grow wide enough
                    // to push `Remove` off the panel's edge. The variable-length
                    // `From:`/source-name/`To:` lines (which *can* wrap onto
                    // several lines for a long path) are drawn afterwards, on
                    // their own indented lines below the row, where wrapping
                    // only pushes later *rows* down, never `Remove` sideways off
                    // screen.
                    ui.horizontal(|ui| {
                        ui.label(format!("{}.", i + 1));
                        ui.label(job_title(meta));
                        if ui.button("Remove").clicked() {
                            // F16.3: "Remove cancels that job before it starts" -
                            // exactly `AppState::cancel_job`, the same call the
                            // strip's own Cancel button makes, so this reuses
                            // `OpsStripAction::Cancel` rather than a new variant.
                            action = Some(OpsStripAction::Cancel(*id));
                        }
                    });
                    ui.indent(("queued_job_details", i), |ui| show_job_details(ui, meta));
                }
                ui.add_space(8.0);
            }

            if let Some(finished) = visible_finished {
                ui.strong("Last finished");
                let has_errors = !finished.outcome.errors.is_empty();
                if has_errors {
                    ui.colored_label(palette.error_text, finished_error_summary_text(finished));
                    for (path, error) in &finished.outcome.errors {
                        ui.colored_label(
                            palette.error_text,
                            format!("{}: {error}", path.display()),
                        );
                    }
                } else {
                    ui.label(finished_clean_text(finished));
                }
                if ui.button("Dismiss").clicked() {
                    action = Some(OpsStripAction::DismissFinished);
                }
            }
        });

    action
}

/// The `<Operation> <N> item(s)` title, the `From:`/source-name lines and
/// the `To:` line (when there is one) shared by the `Running` section
/// (F16.2) and each `Queued` entry (F16.3). Unlike a `Queued` entry, the
/// `Running` section has no trailing fixed-size control sharing its row (its
/// `Cancel`/conflict buttons are drawn on their own row underneath, by the
/// caller), so its title and details can safely stay together in one call.
fn show_job_summary(ui: &mut egui::Ui, meta: &JobMeta) {
    ui.label(job_title(meta));
    show_job_details(ui, meta);
}

/// The `From:`/source-name lines and the `To:` line (when there is one) -
/// the variable-length, potentially-wrapping part of [`show_job_summary`],
/// split out so a `Queued` entry can draw it separately from (and below)
/// the fixed-size header row that holds its `Remove` button (see the
/// reviewer's F16.3 finding on the `Queued` loop in [`show_content`]).
fn show_job_details(ui: &mut egui::Ui, meta: &JobMeta) {
    ui.label(from_line(meta));
    for source in &meta.sources {
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.display().to_string());
        ui.label(format!("    {name}"));
    }
    if let Some(to) = to_line(meta) {
        ui.label(to);
    }
}

/// F16.2/F16.3's `<Operation> <N> item(s)` title, for example
/// `Copy 3 item(s)`. Unlike `ui/ops_strip.rs::operation_noun` (which this
/// reuses for the verb-less noun, "Copy"/"Move"/"Delete"), this is its own,
/// differently-formatted helper - the strip never shows an item count next
/// to the noun.
pub fn job_title(meta: &JobMeta) -> String {
    format!(
        "{} {} item(s)",
        operation_noun(meta.kind),
        meta.item_count()
    )
}

/// F16.2/F16.3's `From: <source folder>` line. All of a job's sources come
/// from the same panel (so the same folder, DESIGN.md 5.1), so the first
/// source's parent stands for the whole job's source folder; the source
/// names themselves (F16.2: "then the source names, one per line") are
/// rendered separately, by [`show_job_details`], not part of this line.
pub fn from_line(meta: &JobMeta) -> String {
    let folder = meta
        .sources
        .first()
        .and_then(|p| p.parent())
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    format!("From: {folder}")
}

/// F16.2/F16.3's `To: <destination>` line (copy and move only) - `None` for
/// a delete job, whose `JobMeta::destination` is always `None` (there is no
/// destination; its target is always the Recycle Bin).
pub fn to_line(meta: &JobMeta) -> Option<String> {
    meta.destination
        .as_ref()
        .map(|dest| format!("To: {}", dest.display()))
}

/// F16.2's `<bytes done> / <bytes total> bytes` line, with thousands
/// separators (`crate::format::format_size`, the same helper the Size
/// column uses, F1.5).
pub fn bytes_line(p: &Progress) -> String {
    format!(
        "{} / {} bytes",
        format_size(p.bytes_done),
        format_size(p.bytes_total)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{FinishedSummary, JobMeta, PendingConflict, RunningJob};
    use crate::jobs::{JobOutcome, JobQueue};
    use crate::ops::OpKind;
    use crate::theme::LIGHT;
    use std::path::PathBuf;

    fn fresh_job_id() -> crate::jobs::JobId {
        let queue = JobQueue::new(Box::new(|| {}));
        queue.submit(Box::new(|_ctx| JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }))
    }

    fn copy_meta_with_destination() -> JobMeta {
        JobMeta {
            kind: OpKind::Copy,
            sources: vec![PathBuf::from(r"D:\x\a.txt"), PathBuf::from(r"D:\x\b.txt")],
            destination: Some(PathBuf::from(r"E:\y\")),
        }
    }

    fn delete_meta() -> JobMeta {
        JobMeta {
            kind: OpKind::Delete,
            sources: vec![PathBuf::from(r"D:\x\a.txt")],
            destination: None,
        }
    }

    /// T233 (F45.9): a Pack job's `JobMeta` - three sources from the same
    /// panel folder, packed into `C:\u\a.zip`.
    fn pack_meta() -> JobMeta {
        JobMeta {
            kind: OpKind::Pack,
            sources: vec![
                PathBuf::from(r"C:\t\a.txt"),
                PathBuf::from(r"C:\t\b.md"),
                PathBuf::from(r"C:\t\docs"),
            ],
            destination: Some(PathBuf::from(r"C:\u\a.zip")),
        }
    }

    #[test]
    fn job_title_examples() {
        assert_eq!(job_title(&copy_meta_with_destination()), "Copy 2 item(s)");
        assert_eq!(job_title(&delete_meta()), "Delete 1 item(s)");
        assert_eq!(job_title(&pack_meta()), "Pack 3 item(s)");
    }

    /// T233 (F45.9): a Pack job's `to_line` is the full path of the zip file
    /// (`job_title`/`from_line` need no Pack-specific change, F45.9's
    /// "Labels" - this pins `to_line` the same way).
    #[test]
    fn pack_job_to_line() {
        assert_eq!(to_line(&pack_meta()), Some(r"To: C:\u\a.zip".to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn from_line_example() {
        assert_eq!(from_line(&copy_meta_with_destination()), r"From: D:\x");
    }

    /// F16.2: a copy with a destination shows both `From:` and `To:` lines.
    #[cfg(windows)]
    #[test]
    fn copy_with_destination_has_both_from_and_to_lines() {
        let meta = copy_meta_with_destination();
        assert_eq!(from_line(&meta), r"From: D:\x");
        assert_eq!(to_line(&meta), Some(r"To: E:\y\".to_string()));
    }

    /// F16.2: "`To:` (copy and move only)" - a delete job's `to_line` is
    /// `None`, so no `To:` line is ever shown for it.
    #[test]
    fn delete_job_has_no_to_line() {
        assert_eq!(to_line(&delete_meta()), None);
    }

    /// F16.2: bytes formatted with thousands separators, matching
    /// `crate::format::format_size`'s own `,`-separated format (F1.5).
    #[test]
    fn bytes_line_uses_thousands_separators() {
        let progress = Progress {
            current: PathBuf::from("file.txt"),
            files_done: 1,
            files_total: 2,
            bytes_done: 1_234,
            bytes_total: 5_678_901,
        };
        assert_eq!(bytes_line(&progress), "1,234 / 5,678,901 bytes");
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 1600.0),
            )),
            ..Default::default()
        }
    }

    /// F16.6's 30-queued-jobs test needs far more vertical room than a
    /// realistic 640x480 Queue window ever has, since a headless
    /// `egui::ScrollArea` never paints `Shape::Text` for content clipped
    /// outside its own visible rect (there is no real scrollbar to drag in
    /// a test) - this stands in for "the content scrolls, so every queued
    /// job can be seen" by giving the `ScrollArea` enough height that
    /// nothing needs to actually scroll.
    fn tall_windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 20_000.0),
            )),
            ..Default::default()
        }
    }

    /// The Queue window's actual default size (F16.1: 640x480,
    /// `show_window`'s `with_inner_size`), for tests that need to prove
    /// something about a *realistic* window rather than `tall_windowed_input`
    /// 's artificially tall stand-in.
    fn realistic_windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 480.0),
            )),
            ..Default::default()
        }
    }

    /// `MouseWheel` scroll events moving the view down by a total of about
    /// `total_points` (see `MouseWheel`'s own doc comment: a negative Y
    /// delta moves the content up, revealing what's further down - i.e.
    /// scrolling down). Chunked into many small events rather than one big
    /// one because `egui::ScrollArea` only applies a wheel delta whose
    /// magnitude is under 8 points immediately - anything bigger is instead
    /// smoothed in gradually over *real* elapsed wall-clock time between
    /// frames (`egui::WheelState::on_wheel_event`/`after_events`), which a
    /// headless test calling `Context::run_ui` back-to-back doesn't have.
    fn scroll_down_events(total_points: f32) -> Vec<egui::Event> {
        const STEP: f32 = 7.9;
        let count = (total_points / STEP).ceil() as usize;
        (0..count)
            .map(|_| egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -STEP),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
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

    /// Every `Shape::Rect`'s fill colour, walking into `Shape::Vec` nesting
    /// (mirrors `collect_texts` above) - used by the T55/F19 Finding 8
    /// progress-bar fill-colour test below.
    fn collect_rect_fills(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Color32> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push(rect_shape.fill),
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

    fn render(ops: &OpsStripState) -> Vec<String> {
        render_with_input(ops, windowed_input())
    }

    fn render_with_input(ops: &OpsStripState, input: egui::RawInput) -> Vec<String> {
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(input, |ui| {
            let _ = show_content(ui, ops, Instant::now(), &palette);
        });
        output.textures_delta.clear();
        collect_texts(&output.shapes)
    }

    /// An `AppState` with real panels (needed by `AppState::new`, unused by
    /// `show_window` itself), `ops` as given, and the Queue window already
    /// open (`queue_window: true`) - mirrors `viewer_view::tests::
    /// state_with_no_viewers`/`compare_view::tests::state_with_no_compares`.
    fn state_with_ops(ops: OpsStripState) -> AppState {
        let dir = std::env::temp_dir();
        let left = crate::panel::PanelState::open(dir.clone()).expect("open");
        let right = crate::panel::PanelState::open(dir).expect("open");
        let mut state = AppState::new(left, right);
        state.ops = ops;
        state.queue_window = true;
        state
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Renders the Queue window through the real [`show_window`], mirroring
    /// `viewer_view::tests::render`/`compare_view::tests::render` - unlike
    /// [`render`]/[`render_with_input`] above, which call `show_content`
    /// directly and so never exercise `show_window`'s own Esc/F1 reading.
    fn render_window(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        input: egui::RawInput,
    ) -> Vec<String> {
        let mut out = ctx.run_ui(input, |_ui| {
            show_window(ctx, state, theme_sync, Instant::now());
        });
        out.textures_delta.clear();
        collect_texts(&out.shapes)
    }

    /// F44.2 (T220): plain F1 in the Queue window - with a real queued job -
    /// opens the Keyboard shortcuts window and leaves `state.ops` completely
    /// unchanged.
    #[test]
    fn f1_in_the_queue_window_opens_key_help_without_changing_the_queue() {
        let job_meta = copy_meta_with_destination();
        let ops = OpsStripState {
            queued: vec![(fresh_job_id(), job_meta.clone())],
            ..Default::default()
        };
        let mut state = state_with_ops(ops);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(!state.key_help_window, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render_window(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.key_help_window,
            "F1 must open the Keyboard shortcuts window"
        );
        assert!(state.queue_window, "F44.2: the Queue window stays open");
        assert_eq!(state.ops.queued.len(), 1, "F44.2: the queue is untouched");
        assert_eq!(
            state.ops.queued[0].1, job_meta,
            "F44.2: the queued job itself is untouched"
        );
    }

    /// F44.2: a second F1, with the Keyboard shortcuts window already open,
    /// asks the UI to bring it to the front rather than opening a second one
    /// - `AppState::open_key_help`'s own "already open" branch.
    #[test]
    fn a_second_f1_in_the_queue_window_asks_to_focus_the_already_open_key_help_window() {
        let mut state = state_with_ops(OpsStripState::default());
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(!state.key_help_focus_request, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render_window(&ctx, &mut state, &mut theme_sync, input);

        assert!(state.key_help_window);
        assert!(state.key_help_focus_request);
    }

    /// F44.2: F1 in the Queue window opens the Keyboard shortcuts window
    /// even while the main window has a modal dialog open, which is left
    /// exactly as it was - `show_window`'s own `consume_key_help_key` call
    /// does not consult `state.dialog` at all.
    #[test]
    fn f1_in_the_queue_window_opens_key_help_even_with_a_modal_dialog_open() {
        let mut state = state_with_ops(OpsStripState::default());
        state.dialog = Some(crate::app::Dialog::Error {
            message: "boom".to_string(),
        });
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render_window(&ctx, &mut state, &mut theme_sync, input);

        assert!(state.key_help_window);
        assert!(
            matches!(state.dialog, Some(crate::app::Dialog::Error { .. })),
            "F44.2: the main window's own modal dialog is untouched"
        );
    }

    /// F16.4: the exact empty-state text shows when nothing is running,
    /// nothing is queued and there is no finished summary.
    #[test]
    fn empty_state_text_shows_with_nothing_running_queued_or_finished() {
        let texts = render(&OpsStripState::default());
        assert!(
            texts.iter().any(|t| t == EMPTY_STATE_TEXT),
            "expected the F16.4 empty-state text, got {texts:?}"
        );
    }

    /// F16.6: 30 queued jobs give numbered entries `1.` through `30.` in the
    /// window's content, and the content scrolls so every one is reachable.
    #[test]
    fn thirty_queued_jobs_are_numbered_1_to_30() {
        let ops = OpsStripState {
            queued: (0..30)
                .map(|i| {
                    (
                        fresh_job_id(),
                        JobMeta {
                            kind: OpKind::Copy,
                            sources: vec![PathBuf::from(format!(r"D:\x\item-{i}.txt"))],
                            destination: Some(PathBuf::from(r"E:\y\")),
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        let texts = render_with_input(&ops, tall_windowed_input());
        for n in 1..=30 {
            let label = format!("{n}.");
            assert!(
                texts.iter().any(|t| t == &label),
                "expected entry {label:?} among the painted texts"
            );
        }
        assert!(
            texts.iter().any(|t| t == "Queued (30)"),
            "expected the Queued (30) section header, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == EMPTY_STATE_TEXT),
            "the empty-state text must not show while jobs are queued"
        );
    }

    /// F16.6, proven at a *realistic* window size (unlike
    /// `thirty_queued_jobs_are_numbered_1_to_30`'s artificially tall
    /// `screen_rect`, which sidesteps whether scrolling itself works): with
    /// 30 queued jobs in a real 640x480 Queue window, entry `30.` starts out
    /// scrolled out of view, and feeding `MouseWheel` scroll events (with the
    /// pointer hovering the content, exactly what a real trackpad/wheel
    /// backend delivers) across a couple of frames brings it into view,
    /// proving the `ScrollArea` actually scrolls rather than merely existing
    /// around the content. `egui::ScrollArea` applies a frame's wheel delta
    /// to its persisted offset for use painting the *next* frame, so the
    /// final assertion renders one more settle frame (no new events) after
    /// the scroll input to observe it.
    #[test]
    fn scrolling_reveals_the_thirtieth_queued_job_at_a_realistic_window_size() {
        let ops = OpsStripState {
            queued: (0..30)
                .map(|i| {
                    (
                        fresh_job_id(),
                        JobMeta {
                            kind: OpKind::Copy,
                            sources: vec![PathBuf::from(format!(r"D:\x\item-{i}.txt"))],
                            destination: Some(PathBuf::from(r"E:\y\")),
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput| {
            let mut output = ctx.run_ui(input, |ui| {
                let _ = show_content(ui, &ops, Instant::now(), &palette);
            });
            output.textures_delta.clear();
            collect_texts(&output.shapes)
        };

        let initial_texts = render(realistic_windowed_input());
        assert!(
            !initial_texts.iter().any(|t| t == "30."),
            "entry 30. should start out scrolled out of view at 640x480, got {initial_texts:?}"
        );

        // Near the panel's left edge: the `ScrollArea` here (like the real
        // window's) hugs its content's own width rather than the full panel
        // width, so a pointer position that only works because it happens to
        // land under wide content would be a fragile way to prove hovering
        // drives the scroll.
        let pointer_pos = egui::pos2(20.0, 240.0);

        // A couple of frames of scroll-wheel input, as a real backend would
        // deliver it, rather than one giant single event.
        for _ in 0..2 {
            let mut input = realistic_windowed_input();
            input.events.push(egui::Event::PointerMoved(pointer_pos));
            input.events.extend(scroll_down_events(1000.0));
            render(input);
        }

        // One more settle frame with no new input, to observe the offset
        // `ScrollArea` accumulated from the frames above.
        let final_texts = render(realistic_windowed_input());

        assert!(
            final_texts.iter().any(|t| t == "30."),
            "entry 30. should be revealed after scrolling down, got {final_texts:?}"
        );
    }

    /// F16.5: an errored finished summary lists every individual error
    /// (`<path>: <error>`), not just the strip's collapsed `N error(s)`
    /// count.
    #[test]
    fn errored_finished_summary_lists_every_error() {
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![
                (PathBuf::from(r"D:\a.txt"), "access denied".to_string()),
                (PathBuf::from(r"D:\b.txt"), "disk full".to_string()),
            ],
            completed: Vec::new(),
        };
        let ops = OpsStripState {
            finished: Some(FinishedSummary {
                kind: OpKind::Copy,
                outcome,
                finished_at: Instant::now(),
            }),
            ..Default::default()
        };
        let texts = render(&ops);
        for expected in [
            r"D:\a.txt: access denied",
            r"D:\b.txt: disk full",
            "Dismiss",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
    }

    /// F16.3: clicking `Remove` on a queued job reports the same
    /// `OpsStripAction::Cancel` the strip's own Cancel button would, for
    /// that queued job's id specifically (not the running job's).
    #[test]
    fn remove_on_a_queued_job_reports_cancel_for_that_jobs_id() {
        let running_id = fresh_job_id();
        let queued_id = fresh_job_id();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: running_id,
                meta: copy_meta_with_destination(),
                progress: None,
            }),
            queued: vec![(queued_id, delete_meta())],
            ..Default::default()
        };

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show_content(ui, &ops, Instant::now(), &palette);
        });
        layout.textures_delta.clear();

        let remove_rect = layout
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == "Remove" => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size()),
                ),
                _ => None,
            })
            .expect("Remove button should be painted");

        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos: remove_rect.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos: remove_rect.center(),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });

        let mut action = None;
        let mut output = ctx.run_ui(input, |ui| {
            action = show_content(ui, &ops, Instant::now(), &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::Cancel(queued_id)));
    }

    /// F16.2: a conflict pending on the running job shows the F3.8 prompt
    /// and its five buttons here too, replacing the plain `Cancel` button.
    #[test]
    fn conflict_pending_on_the_running_job_shows_the_five_buttons() {
        let id = fresh_job_id();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id,
                meta: copy_meta_with_destination(),
                progress: None,
            }),
            conflict: Some(PendingConflict {
                id,
                dest: PathBuf::from(r"E:\y\a.txt"),
            }),
            ..Default::default()
        };
        let texts = render(&ops);
        for expected in [
            "Overwrite",
            "Skip",
            "Overwrite all",
            "Skip all",
            "Cancel job",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|t| t == "Cancel"),
            "the plain Cancel button must not show while a conflict is pending"
        );
    }

    /// Reviewer finding on T40 (F16.3): a queued entry's `From:`/source/`To:`
    /// lines can wrap onto multiple lines for a long enough path (a
    /// realistic deep Windows path, ~130 characters here, at a realistic
    /// 640px-wide window) - `Remove` must stay a fixed-size control in its
    /// own header row (`N.`, the title, `Remove`) rather than being pushed
    /// off the panel's right edge by the wrapping block, so it's proven both
    /// ways: painted fully inside `screen_rect`, and still clickable,
    /// reporting `Cancel` for the right queued job's id.
    #[test]
    fn remove_stays_on_screen_and_clickable_when_a_queued_path_wraps() {
        let long_dir = r"D:\some\very\deeply\nested\folder\structure\that\keeps\going\and\going\and\going\and\going\to\force\wrapping\of\the\from\and\to\lines";
        assert!(
            long_dir.len() > 130,
            "test fixture path must be long enough to force wrapping at 640px, got {} chars",
            long_dir.len()
        );

        let queued_id = fresh_job_id();
        let meta = JobMeta {
            kind: OpKind::Copy,
            sources: vec![PathBuf::from(format!(r"{long_dir}\a.txt"))],
            destination: Some(PathBuf::from(format!(r"{long_dir}\dest\"))),
        };
        let ops = OpsStripState {
            queued: vec![(queued_id, meta)],
            ..Default::default()
        };

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let input = realistic_windowed_input();
        let screen_rect = input
            .screen_rect
            .expect("realistic_windowed_input always sets screen_rect");

        let mut layout = ctx.run_ui(input, |ui| {
            let _ = show_content(ui, &ops, Instant::now(), &palette);
        });
        layout.textures_delta.clear();

        let remove_rect = layout
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == "Remove" => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size()),
                ),
                _ => None,
            })
            .expect("Remove button should be painted even when the path wraps");

        assert!(
            screen_rect.contains_rect(remove_rect),
            "Remove's rect {remove_rect:?} must lie fully inside the panel {screen_rect:?}, \
             not clipped or pushed off it by the wrapping From:/To: lines"
        );

        let mut input = realistic_windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos: remove_rect.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos: remove_rect.center(),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });

        let mut action = None;
        let mut output = ctx.run_ui(input, |ui| {
            action = show_content(ui, &ops, Instant::now(), &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::Cancel(queued_id)));
    }

    /// Finds the painted rect of the text shape whose text is exactly
    /// `text`, mirroring the `find_map` pattern
    /// `remove_on_a_queued_job_reports_cancel_for_that_jobs_id` and
    /// `remove_stays_on_screen_and_clickable_when_a_queued_path_wraps` each
    /// duplicate inline, for the new click-simulation tests below.
    fn find_text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> egui::Rect {
        shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size()),
                ),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected a painted text shape with text {text:?}"))
    }

    /// A left-click (press then release) at `pos`, fed into `input`.
    fn click_at(input: &mut egui::RawInput, pos: egui::Pos2) {
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
    }

    /// F16.2: with a job running and progress reported (no conflict
    /// pending), the `Running` section shows every field F16.2 lists - the
    /// `<Operation> <N> item(s)` title, `From:` and the source names,
    /// `To:` (copy/move), `Current:`, the `<done> / <total> files` line, the
    /// `<bytes done> / <bytes total> bytes` line (copy/move only) and a
    /// plain `Cancel` button - and none of the conflict prompt's buttons,
    /// which only replace `Cancel` while a conflict is actually pending.
    #[cfg(windows)]
    #[test]
    fn running_section_with_progress_shows_every_f16_2_field() {
        let id = fresh_job_id();
        let progress = Progress {
            current: PathBuf::from(r"D:\x\b.txt"),
            files_done: 1,
            files_total: 2,
            bytes_done: 1_234,
            bytes_total: 5_678_901,
        };
        let ops = OpsStripState {
            running: Some(RunningJob {
                id,
                meta: copy_meta_with_destination(),
                progress: Some(progress),
            }),
            ..Default::default()
        };
        let texts = render(&ops);
        for expected in [
            "Running",
            "Copy 2 item(s)",
            r"From: D:\x",
            "    a.txt",
            "    b.txt",
            r"To: E:\y\",
            r"Current: D:\x\b.txt",
            "1 / 2 files",
            "1,234 / 5,678,901 bytes",
            "Cancel",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
        for absent in [
            "Overwrite",
            "Skip",
            "Overwrite all",
            "Skip all",
            "Cancel job",
        ] {
            assert!(
                !texts.iter().any(|t| t == absent),
                "conflict button {absent:?} must not show while no conflict is pending, \
                 got {texts:?}"
            );
        }
    }

    /// T233 (F45.9): the same per-field check as
    /// `running_section_with_progress_shows_every_f16_2_field` above, for a
    /// running `Pack` job - `Pack <N> item(s)`, `Packing`'s own unit
    /// ("files", not Delete's "items") in the `<done> / <total> files`
    /// counter, and the bytes line (shown for Pack same as Copy/Move,
    /// unlike Delete) are all painted together.
    #[cfg(windows)]
    #[test]
    fn running_pack_job_with_progress_shows_every_f16_2_field() {
        let id = fresh_job_id();
        let progress = Progress {
            current: PathBuf::from(r"C:\u\b.txt"),
            files_done: 1,
            files_total: 2,
            bytes_done: 1_234,
            bytes_total: 5_678_901,
        };
        let ops = OpsStripState {
            running: Some(RunningJob {
                id,
                meta: pack_meta(),
                progress: Some(progress),
            }),
            ..Default::default()
        };
        let texts = render(&ops);
        for expected in [
            "Running",
            "Pack 3 item(s)",
            r"From: C:\t",
            r"To: C:\u\a.zip",
            r"Current: C:\u\b.txt",
            "1 / 2 files",
            "1,234 / 5,678,901 bytes",
            "Cancel",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
    }

    /// T55/F19 Finding 8: the Queue window's own running-job progress bar
    /// (same widget, same fix, as `ui/ops_strip.rs`'s) is painted with
    /// `palette::progress_bar_fill(palette)`, not egui's own default fill
    /// (plain `accent`), for every built-in theme.
    #[test]
    fn running_job_progress_bar_uses_the_lighter_t55_fill_not_plain_accent() {
        use crate::theme::{DARK, WARM_PAPER};
        use crate::ui::palette::{apply_theme, progress_bar_fill};

        let progress = Progress {
            current: PathBuf::from(r"D:\x\b.txt"),
            files_done: 1,
            files_total: 2,
            bytes_done: 1_234,
            bytes_total: 5_678_901,
        };
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let id = fresh_job_id();
            let ops = OpsStripState {
                running: Some(RunningJob {
                    id,
                    meta: copy_meta_with_destination(),
                    progress: Some(progress.clone()),
                }),
                ..Default::default()
            };

            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = show_content(ui, &ops, Instant::now(), &palette);
            });
            output.textures_delta.clear();

            let expected_fill = progress_bar_fill(&palette);
            let fills = collect_rect_fills(&output.shapes);
            assert!(
                fills.contains(&expected_fill),
                "{theme:?}: expected a rect filled with progress_bar_fill \
                 ({expected_fill:?}), got fills {fills:?}"
            );

            let plain_accent = palette.accent;
            assert_ne!(
                expected_fill, plain_accent,
                "{theme:?}: sanity - progress_bar_fill must actually differ \
                 from plain accent for this test to mean anything"
            );
            assert!(
                !fills.contains(&plain_accent),
                "{theme:?}: the progress bar must not still be painted in \
                 plain accent"
            );
        }
    }

    /// F16.2: clicking the plain `Cancel` button (no conflict pending)
    /// reports `OpsStripAction::Cancel` for the running job's own id.
    #[test]
    fn plain_cancel_button_reports_cancel_for_the_running_job() {
        let id = fresh_job_id();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id,
                meta: copy_meta_with_destination(),
                progress: None,
            }),
            ..Default::default()
        };

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show_content(ui, &ops, Instant::now(), &palette);
        });
        layout.textures_delta.clear();
        let cancel_rect = find_text_rect(&layout.shapes, "Cancel");

        let mut input = windowed_input();
        click_at(&mut input, cancel_rect.center());

        let mut action = None;
        let mut output = ctx.run_ui(input, |ui| {
            action = show_content(ui, &ops, Instant::now(), &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::Cancel(id)));
    }

    /// F16.2/F3.8: each of the five conflict-prompt buttons reports the
    /// right `OpsStripAction` for the conflicting job's id - the same
    /// answers `ui/ops_strip.rs`'s own strip buttons report, proving the
    /// Queue window's copy of the prompt is wired to the real actions, not
    /// just painted text.
    #[test]
    fn each_conflict_button_reports_its_own_action() {
        let id = fresh_job_id();
        let cases: [(&str, OpsStripAction); 5] = [
            (
                "Overwrite",
                OpsStripAction::AnswerConflict(id, ConflictChoice::Overwrite),
            ),
            (
                "Skip",
                OpsStripAction::AnswerConflict(id, ConflictChoice::Skip),
            ),
            (
                "Overwrite all",
                OpsStripAction::AnswerConflict(id, ConflictChoice::OverwriteAll),
            ),
            (
                "Skip all",
                OpsStripAction::AnswerConflict(id, ConflictChoice::SkipAll),
            ),
            ("Cancel job", OpsStripAction::Cancel(id)),
        ];

        for (button_text, expected_action) in cases {
            let ops = OpsStripState {
                running: Some(RunningJob {
                    id,
                    meta: copy_meta_with_destination(),
                    progress: None,
                }),
                conflict: Some(PendingConflict {
                    id,
                    dest: PathBuf::from(r"E:\y\a.txt"),
                }),
                ..Default::default()
            };

            let palette = Palette::from(&LIGHT);
            let ctx = egui::Context::default();
            let mut layout = ctx.run_ui(windowed_input(), |ui| {
                let _ = show_content(ui, &ops, Instant::now(), &palette);
            });
            layout.textures_delta.clear();
            let button_rect = find_text_rect(&layout.shapes, button_text);

            let mut input = windowed_input();
            click_at(&mut input, button_rect.center());

            let mut action = None;
            let mut output = ctx.run_ui(input, |ui| {
                action = show_content(ui, &ops, Instant::now(), &palette);
            });
            output.textures_delta.clear();

            assert_eq!(
                action,
                Some(expected_action),
                "clicking {button_text:?} should report {expected_action:?}"
            );
        }
    }

    /// F16.5: clicking `Dismiss` on an errored finished summary reports
    /// `OpsStripAction::DismissFinished`, the same action
    /// `AppState::dismiss_finished_summary` handles for the strip's own
    /// `Dismiss` button.
    #[test]
    fn dismiss_button_reports_dismiss_finished() {
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from(r"D:\a.txt"), "access denied".to_string())],
            completed: Vec::new(),
        };
        let ops = OpsStripState {
            finished: Some(FinishedSummary {
                kind: OpKind::Copy,
                outcome,
                finished_at: Instant::now(),
            }),
            ..Default::default()
        };

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show_content(ui, &ops, Instant::now(), &palette);
        });
        layout.textures_delta.clear();
        let dismiss_rect = find_text_rect(&layout.shapes, "Dismiss");

        let mut input = windowed_input();
        click_at(&mut input, dismiss_rect.center());

        let mut action = None;
        let mut output = ctx.run_ui(input, |ui| {
            action = show_content(ui, &ops, Instant::now(), &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::DismissFinished));
    }

    /// F3.10/F16.5 (reviewer finding on T40): a clean finished summary that
    /// has passed `FINISHED_SUMMARY_AUTO_HIDE` must stop showing in the
    /// Queue window's `Last finished` section, the same way it stops
    /// showing in the strip (`ops_strip.rs::show`'s own `is_expired` gate) -
    /// even while the window stays open because another job is still
    /// queued, which is exactly the scenario where the two used to
    /// disagree.
    #[test]
    fn expired_clean_finished_summary_is_hidden_even_with_other_jobs_queued() {
        use crate::app::FINISHED_SUMMARY_AUTO_HIDE;

        let finished_at = Instant::now();
        let ops = OpsStripState {
            queued: vec![(fresh_job_id(), delete_meta())],
            finished: Some(FinishedSummary {
                kind: OpKind::Copy,
                outcome: JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: Vec::new(),
                },
                finished_at,
            }),
            ..Default::default()
        };

        let now = finished_at + FINISHED_SUMMARY_AUTO_HIDE;
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show_content(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();
        let texts = collect_texts(&output.shapes);

        assert!(
            !texts.iter().any(|t| t == "Last finished"),
            "an expired clean finished summary must not show, got {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Queued (1)"),
            "the still-queued job must keep the window's other content showing, got {texts:?}"
        );
    }
}
