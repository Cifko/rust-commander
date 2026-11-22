//! Renders the bottom operations strip (F3.6/F3.8/F3.10/F15) as exactly one
//! row (F15.1): a pending conflict prompt (F3.8), else the running job's
//! progress (F3.6), else the last finished job's summary (F3.10), then the
//! `Queue: N` button (F15.3/F15.4) at the right end. Queued jobs themselves
//! are never listed inline - their count only reaches the user through
//! `Queue: N` - and an errored finished summary's per-file error list is no
//! longer expanded inside the strip; its `Details` button, like `Queue: N`,
//! reports [`OpsStripAction::OpenQueue`] so `ui/mod.rs` can call
//! `AppState::open_queue_window` and let `ui/queue_view.rs` (T40) show it.
//!
//! Like `panel_view.rs`/`dialogs.rs`, this module never mutates
//! [`crate::app::AppState`] itself: [`show`] takes a read-only
//! `&OpsStripState` and reports what the user did as an [`OpsStripAction`],
//! which `ui/mod.rs` applies via `AppState::cancel_job`/`answer_conflict`/
//! `dismiss_finished_summary`/`open_queue_window`. Whether the strip has
//! anything to show at all (F3.6: "hidden when no jobs exist") and the
//! finished-summary auto-hide timing (F3.10) are computed by
//! `crate::app::OpsStripState::is_visible`/`FinishedSummary::is_expired` -
//! both egui-free, so `ui/mod.rs` can decide whether to call [`show`] at all
//! without this module needing a `now` parameter of its own for that part.
//!
//! [`show`] keeps the whole row to one line by reserving the fixed-size
//! controls (buttons, the progress bar, `Queue: N`) first, from the right,
//! via `egui::Layout::right_to_left` (the same "add the trailing controls
//! first so a variable-length label added last only gets whatever width is
//! actually left" idiom `panel_view.rs::path_header`'s own `.truncate()` doc
//! comment explains). The running job's current file name is the one label
//! here that still truncates from the *end* with plain `.truncate()`
//! (F15.2's progress line - there is no file name to keep visible, so end
//! truncation is fine). The conflict message (F3.8/F15.2, T45) instead
//! front-elides the destination path via [`conflict_message`] before it is
//! painted, so the file name being asked about stays visible instead of
//! risking a wrong Overwrite/Skip click (see that function's doc comment and
//! DESIGN.md 5.5 "Front elision of paths"). Either way the row stays one
//! line, instead of wrapping onto a second line or pushing the
//! buttons/queue count out of view.
//!
//! As much of the rendering logic as makes sense without a live `egui::Ui`
//! is kept in small, plain functions ([`operation_verb`], [`operation_noun`],
//! [`queue_button_text`], [`progress_fraction`], [`finished_clean_text`],
//! [`finished_error_summary_text`]), matching the egui-free-where-possible
//! approach `panel_view.rs`/`app.rs` already use.

use std::time::Instant;

use eframe::egui;

use crate::app::{FinishedSummary, OpsStripState};
use crate::format::conflict_message;
use crate::jobs::{ConflictChoice, JobId};
use crate::ops::OpKind;
use crate::ui::palette::{progress_bar_fill, Palette, CONTROL_RADIUS};
use crate::ui::panel_view::measure_text;

/// What the user did with the strip this frame, or `None` if nothing
/// happened yet. `ui/mod.rs` applies this the same way it applies
/// `dialogs::DialogOutcome`/`panel_view::PanelClick`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpsStripAction {
    /// F3.6's Cancel button, or F3.8's "Cancel job" at a conflict prompt:
    /// `ui/mod.rs` calls `AppState::cancel_job`.
    Cancel(JobId),
    /// F3.8's Overwrite/Skip/Overwrite all/Skip all buttons: `ui/mod.rs`
    /// calls `AppState::answer_conflict`.
    AnswerConflict(JobId, ConflictChoice),
    /// F3.10's Dismiss button on an errored finish summary: `ui/mod.rs`
    /// calls `AppState::dismiss_finished_summary`.
    DismissFinished,
    /// F15.4's `Queue: N` button, or F15.2/F16.5's `Details` button on an
    /// errored finished summary: `ui/mod.rs` calls
    /// `AppState::open_queue_window`.
    OpenQueue,
}

/// Renders `ops` into `ui` (already the strip's own `Ui`, built by
/// `ui/mod.rs` inside `egui::Panel::bottom`) as exactly one row (F15.1),
/// returning what the user did this frame, if anything. `now` is only used
/// for the finished summary's error/clean-and-auto-hiding branch (the
/// visibility decision itself - whether to call this at all - is made by
/// the caller via `OpsStripState::is_visible`).
pub fn show(
    ui: &mut egui::Ui,
    ops: &OpsStripState,
    now: Instant,
    palette: &Palette,
) -> Option<OpsStripAction> {
    let mut action = None;

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        // The running job's verb ("Copying") is the one leftmost, fixed-size
        // piece of text that isn't reserved from the right below - drawn
        // first, in the ordinary left-to-right flow, so it always keeps its
        // own space before the truncating name label (added last, below)
        // ever gets a chance to claim it. Suppressed while a conflict is
        // pending: that branch takes the whole row for itself (F15.2).
        let running_verb = match (&ops.conflict, &ops.running) {
            (None, Some(running)) => Some((operation_verb(running.meta.kind), running)),
            _ => None,
        };
        if let Some((verb, running)) = running_verb {
            ui.strong(verb);
            // The no-progress-yet case is a fixed-size label with nothing to
            // truncate, so it's drawn here, in the ordinary left-to-right
            // flow right after the verb, rather than inside the right-to-left
            // block below (where it would float next to Cancel/`Queue: N` at
            // the row's right edge instead of sitting next to "Copying").
            if running.progress.is_none() {
                ui.label("starting...");
            }
        }

        // Everything else - the conflict/running/finished content and,
        // always, `Queue: N` - is laid out right-to-left: each fixed-size
        // control (added first) reserves its own width from the row's right
        // edge, so the one variable-length label in each branch (added
        // last) is left with exactly whatever width remains. The running
        // job's file name (below) truncates into that space from the end
        // with plain `.truncate()`; the conflict message (below) is instead
        // pre-fit to it via `conflict_message` before being painted with
        // `.extend()`, which is why that branch measures
        // `ui.available_width()` by hand rather than just calling
        // `.truncate()`.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(queue_button_text(ops.queued.len())).clicked() {
                action = Some(OpsStripAction::OpenQueue);
            }

            if let Some(conflict) = &ops.conflict {
                if ui.button("Cancel job").clicked() {
                    action = Some(OpsStripAction::Cancel(conflict.id));
                }
                if ui.button("Skip all").clicked() {
                    action = Some(OpsStripAction::AnswerConflict(
                        conflict.id,
                        ConflictChoice::SkipAll,
                    ));
                }
                if ui.button("Overwrite all").clicked() {
                    action = Some(OpsStripAction::AnswerConflict(
                        conflict.id,
                        ConflictChoice::OverwriteAll,
                    ));
                }
                if ui.button("Skip").clicked() {
                    action = Some(OpsStripAction::AnswerConflict(
                        conflict.id,
                        ConflictChoice::Skip,
                    ));
                }
                if ui.button("Overwrite").clicked() {
                    action = Some(OpsStripAction::AnswerConflict(
                        conflict.id,
                        ConflictChoice::Overwrite,
                    ));
                }
                // T45/F15.2 (UX review finding 2): front-elide the
                // destination path (`conflict_message`, 5.5 "Front elision
                // of paths") so the file name being asked about stays
                // visible, instead of egui's own `.truncate()` cutting the
                // whole message from the *end* - which, for a long
                // destination path, could leave only the common leading
                // folders on screen with the actual file name invisible,
                // risking a wrong Overwrite/Skip click. Measured against
                // whatever width is left in this `right_to_left` layout
                // after the five buttons and `Queue: N` above have already
                // claimed theirs, the same "measure with the real font,
                // pre-elide, then paint with `.extend()`" approach
                // `panel_view.rs::path_header`/`command_line.rs::show` use
                // (a `…` added by egui on top via `.truncate()` would undo
                // the front elision just performed).
                let dest = conflict.dest.display().to_string();
                let full_message = format!("\"{dest}\" already exists");
                let available = ui.available_width();
                let font_id = egui::TextStyle::Body.resolve(ui.style());
                let message = conflict_message(&dest, |candidate| {
                    measure_text(ui, candidate, font_id.clone()) <= available
                });
                let was_elided = message != full_message;
                let response = ui.add(egui::Label::new(message).extend());
                // Same fix as the header/prompt: `.extend()` never gets
                // egui's own hover tooltip for elided text, so show the
                // full, un-elided message ourselves whenever
                // `conflict_message` actually shortened it.
                if was_elided {
                    response.on_hover_text(full_message);
                }
            } else if let Some(running) = &ops.running {
                if ui.button("Cancel").clicked() {
                    action = Some(OpsStripAction::Cancel(running.id));
                }
                if let Some(progress) = &running.progress {
                    let frac = progress_fraction(progress.bytes_done, progress.bytes_total);
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(120.0)
                            .show_percentage()
                            .corner_radius(CONTROL_RADIUS)
                            // T55/F19 Finding 8: a lighter fill than plain
                            // `accent` so `show_percentage()`'s digits (still
                            // the untouched base `selection.stroke` colour,
                            // 5.7 "Not global") read clearly once the bar
                            // fills past its own label - see
                            // `progress_bar_fill`'s doc comment.
                            .fill(progress_bar_fill(palette)),
                    );
                    ui.label(format!(
                        "{} / {} {}",
                        progress.files_done,
                        progress.files_total,
                        progress_unit_label(running.meta.kind)
                    ));
                    // The file name is the row's one variable-length label:
                    // wrapped in its own left-to-right sub-layout (last, so
                    // it only claims whatever width is left between the verb
                    // drawn above and the fixed controls reserved above it in
                    // this right-to-left block) so it reads immediately after
                    // "Copying"/"Moving"/"Deleting" rather than jammed against
                    // Cancel/the progress bar/`Queue: N` at the row's right
                    // edge (see the reviewer's F15.2 finding on T39).
                    let name = progress
                        .current
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(name).truncate());
                    });
                }
            } else if let Some(finished) = &ops.finished {
                if !finished.is_expired(now) {
                    let has_errors = !finished.outcome.errors.is_empty();
                    if has_errors {
                        if ui.button("Dismiss").clicked() {
                            action = Some(OpsStripAction::DismissFinished);
                        }
                        if ui.button("Details").clicked() {
                            action = Some(OpsStripAction::OpenQueue);
                        }
                        ui.colored_label(palette.error_text, finished_error_summary_text(finished));
                    } else {
                        ui.label(finished_clean_text(finished));
                    }
                }
            }
        });
    });
    ui.add_space(4.0);

    action
}

/// The unit noun for the running job's `files_done / files_total` counter
/// (F3.6's "files done / files total" for copy/move; F5.3's "items done /
/// total" for delete - a delete's `Progress` counts top-level targets, which
/// may be a mix of files and directories, so "items" reads better than
/// "files" there).
pub fn progress_unit_label(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Copy | OpKind::Move | OpKind::Pack => "files",
        OpKind::Delete => "items",
    }
}

/// The strip's operation label for a running job (F3.6: "the operation
/// (`Copying`)"; F45.9: "Packing" for a Pack job).
pub fn operation_verb(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Copy => "Copying",
        OpKind::Move => "Moving",
        OpKind::Delete => "Deleting",
        OpKind::Pack => "Packing",
    }
}

/// The noun form used by the finished summary ("Copy finished ...", F3.10;
/// "Pack finished ...", F45.9). `ui/queue_view.rs` (T40) has its own,
/// differently-formatted `job_title` helper ("Copy 3 item(s)") rather than
/// reusing this one.
pub fn operation_noun(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Copy => "Copy",
        OpKind::Move => "Move",
        OpKind::Delete => "Delete",
        OpKind::Pack => "Pack",
    }
}

/// F15.3/F15.4's `Queue: N` button text: `waiting` is the number of jobs
/// still waiting to start (`ops.queued.len()` - the running job is never
/// counted, since it's tracked separately in `ops.running`).
pub fn queue_button_text(waiting: usize) -> String {
    format!("Queue: {waiting}")
}

/// The progress bar's fraction (0.0-1.0) of `bytes_done` out of
/// `bytes_total`. A `bytes_total` of 0 (e.g. a job that only creates empty
/// directories, or one whose first `Progress` event hasn't arrived with a
/// real total yet) reads as fully done rather than dividing by zero, and
/// `bytes_done` past `bytes_total` (shouldn't normally happen, but a race
/// between throttled progress events is conceivable) is clamped rather than
/// overflowing the bar past 100%.
pub fn progress_fraction(bytes_done: u64, bytes_total: u64) -> f32 {
    if bytes_total == 0 {
        1.0
    } else {
        (bytes_done as f32 / bytes_total as f32).clamp(0.0, 1.0)
    }
}

/// F3.10's clean-finish text: `Copy finished`. SPEC doesn't cover the
/// wording for a *cancelled*, error-free finish explicitly; this treats it
/// the same way (still auto-hides after ~3s per `FinishedSummary::is_expired`)
/// but says `Copy cancelled` instead of `Copy finished`, which is closer to
/// what actually happened.
pub fn finished_clean_text(finished: &FinishedSummary) -> String {
    let verb = if finished.outcome.cancelled {
        "cancelled"
    } else {
        "finished"
    };
    format!("{} {verb}", operation_noun(finished.kind))
}

/// F3.10's errored-finish summary line: `Copy finished with N error(s)`.
pub fn finished_error_summary_text(finished: &FinishedSummary) -> String {
    format!(
        "{} finished with {} error(s)",
        operation_noun(finished.kind),
        finished.outcome.errors.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{JobMeta, PendingConflict, RunningJob};
    use crate::jobs::{JobOutcome, JobQueue};
    use std::path::PathBuf;

    /// T39's tests need real, distinct `JobId`s (its inner field is private
    /// to `jobs.rs`, so it can't be constructed directly) to build fake
    /// `RunningJob`/`PendingConflict` values - a throwaway `JobQueue` handed
    /// a no-op repaint and a job that does nothing gets one cheaply, without
    /// any panel/filesystem setup. The job is never polled or awaited; only
    /// the id `submit` hands back synchronously is used.
    fn fresh_job_id() -> JobId {
        let queue = JobQueue::new(Box::new(|| {}));
        queue.submit(Box::new(|_ctx| JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }))
    }

    /// Mirrors `app.rs`'s own private test helper of the same name: T39's
    /// tests don't care about the actual source paths, only `kind` and how
    /// many source items there are.
    fn meta(kind: OpKind, item_count: usize) -> JobMeta {
        JobMeta {
            kind,
            sources: (0..item_count)
                .map(|i| PathBuf::from(format!("src-{i}")))
                .collect(),
            destination: None,
        }
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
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
        input
    }

    /// Every string painted by a `Shape::Text` shape (walking into
    /// `Shape::Vec` nesting), used to check what actually ended up on
    /// screen rather than just what `show` was fed.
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

    /// The on-screen rect a painted `Shape::Text`'s galley actually occupies:
    /// `text_shape.pos` is an *anchor*, not necessarily the rect's top-left
    /// corner - for right- or center-aligned text (e.g. any label added
    /// directly into a `right_to_left` layout, like F3.8's conflict message)
    /// `epaint::Galley::rect` is offset so the anchor sits at its right edge
    /// or center rather than its left edge (see that field's own doc
    /// comment), so the absolute rect is `galley.rect` translated by `pos`,
    /// not `Rect::from_min_size(pos, galley.size())` (which silently assumes
    /// left alignment and, for right-aligned text, computes a rect shifted
    /// and stretched the wrong way - caught when a conflict path's measured
    /// rect came out overlapping the very button it was supposed to end
    /// before).
    fn painted_text_rect(text_shape: &egui::epaint::TextShape) -> egui::Rect {
        text_shape.galley.rect.translate(text_shape.pos.to_vec2())
    }

    /// The screen rect a given painted string ended up at, used to land a
    /// synthetic click squarely on it in a following pass (egui hit-tests a
    /// pass's pointer events against the *previous* pass's rects).
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    Some(painted_text_rect(text_shape))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The painted `Shape::Text` whose galley text *contains* `needle`
    /// (`egui::epaint::Galley::text()` keeps the full, non-elided input text
    /// regardless of truncation, so `.contains()` still finds it even once
    /// `.truncate()` has elided most of it on screen), together with its
    /// painted rect and whether egui actually elided it
    /// (`egui::epaint::Galley::elided`). Used to prove a label was genuinely
    /// truncated with an ellipsis rather than merely fitting by chance or,
    /// worse, running off screen unbounded (see the reviewer's mutation-test
    /// finding on T39: a `strip_height` comparison alone can't tell those
    /// apart, since a non-wrapping layout's height doesn't change either
    /// way).
    fn text_shape_containing(
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
    ) -> Option<(egui::Rect, bool)> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<(egui::Rect, bool)> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text.contains(needle) => {
                    Some((painted_text_rect(text_shape), text_shape.galley.elided))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, needle)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, needle))
    }

    /// Every `Shape::Rect`'s rect, corner radius and fill colour, walking
    /// into `Shape::Vec` nesting (mirrors `text_rect`/`collect_texts`
    /// above) - used by the F19.5/T50 progress-bar radius test below (which
    /// has no text of its own to key off its background shape) and the
    /// T55/F19 Finding 8 fill-colour test.
    fn rect_shapes_with_corner_radius(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(egui::Rect, egui::CornerRadius, egui::Color32)> {
        fn walk(
            shape: &egui::Shape,
            out: &mut Vec<(egui::Rect, egui::CornerRadius, egui::Color32)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    out.push((rect_shape.rect, rect_shape.corner_radius, rect_shape.fill))
                }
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

    /// The height of `ops`'s rendered row, measured with a fresh
    /// `egui::Context` so nothing from an earlier call's memory (e.g. widget
    /// ids) leaks in.
    fn strip_height(ops: &OpsStripState, now: Instant, palette: &Palette) -> f32 {
        let ctx = egui::Context::default();
        let mut height = 0.0;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let response = ui.scope(|ui| {
                let _ = show(ui, ops, now, palette);
            });
            height = response.response.rect.height();
        });
        output.textures_delta.clear();
        height
    }

    #[test]
    fn operation_verb_examples() {
        assert_eq!(operation_verb(OpKind::Copy), "Copying");
        assert_eq!(operation_verb(OpKind::Move), "Moving");
        assert_eq!(operation_verb(OpKind::Delete), "Deleting");
        assert_eq!(operation_verb(OpKind::Pack), "Packing");
    }

    #[test]
    fn progress_unit_label_examples() {
        assert_eq!(progress_unit_label(OpKind::Copy), "files");
        assert_eq!(progress_unit_label(OpKind::Move), "files");
        assert_eq!(progress_unit_label(OpKind::Delete), "items");
        assert_eq!(progress_unit_label(OpKind::Pack), "files");
    }

    #[test]
    fn operation_noun_examples() {
        assert_eq!(operation_noun(OpKind::Copy), "Copy");
        assert_eq!(operation_noun(OpKind::Move), "Move");
        assert_eq!(operation_noun(OpKind::Delete), "Delete");
        assert_eq!(operation_noun(OpKind::Pack), "Pack");
    }

    #[test]
    fn queue_button_text_examples() {
        assert_eq!(queue_button_text(30), "Queue: 30");
        assert_eq!(queue_button_text(0), "Queue: 0");
    }

    #[test]
    fn progress_fraction_examples() {
        assert_eq!(progress_fraction(0, 0), 1.0, "nothing to do reads as done");
        assert_eq!(progress_fraction(0, 100), 0.0);
        assert_eq!(progress_fraction(50, 100), 0.5);
        assert_eq!(progress_fraction(100, 100), 1.0);
        assert_eq!(
            progress_fraction(150, 100),
            1.0,
            "past-total is clamped, not left to overflow the bar"
        );
    }

    fn finished(kind: OpKind, outcome: JobOutcome) -> FinishedSummary {
        FinishedSummary {
            kind,
            outcome,
            finished_at: Instant::now(),
        }
    }

    fn empty_outcome() -> JobOutcome {
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }
    }

    #[test]
    fn finished_clean_text_examples() {
        assert_eq!(
            finished_clean_text(&finished(OpKind::Copy, empty_outcome())),
            "Copy finished"
        );
        assert_eq!(
            finished_clean_text(&finished(OpKind::Move, empty_outcome())),
            "Move finished"
        );
        let cancelled = JobOutcome {
            cancelled: true,
            errors: Vec::new(),
            completed: Vec::new(),
        };
        assert_eq!(
            finished_clean_text(&finished(OpKind::Delete, cancelled.clone())),
            "Delete cancelled"
        );
        assert_eq!(
            finished_clean_text(&finished(OpKind::Pack, empty_outcome())),
            "Pack finished"
        );
        assert_eq!(
            finished_clean_text(&finished(OpKind::Pack, cancelled)),
            "Pack cancelled"
        );
    }

    #[test]
    fn finished_error_summary_text_examples() {
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![
                (PathBuf::from("a.txt"), "boom".to_string()),
                (PathBuf::from("b.txt"), "denied".to_string()),
            ],
            completed: Vec::new(),
        };
        assert_eq!(
            finished_error_summary_text(&finished(OpKind::Copy, outcome.clone())),
            "Copy finished with 2 error(s)"
        );
        assert_eq!(
            finished_error_summary_text(&finished(OpKind::Pack, outcome)),
            "Pack finished with 2 error(s)"
        );
    }

    /// T29/F9.1: real-rendering check that the finished-with-errors summary
    /// line is actually painted from `Palette::error_text`, not a
    /// hard-coded colour - `ui/dialogs.rs`/`ui/settings_view.rs` have the
    /// same class of check for their own error lines (see their module doc
    /// comments for why a code-reading review alone isn't enough: this is
    /// exactly the kind of wiring the post-T29-review fix-up round found
    /// missing for `settings_view`). Two different palettes so a colour
    /// hard-coded to one of them by coincidence still fails the other.
    #[test]
    fn finished_with_errors_summary_uses_palette_error_text() {
        use crate::theme::{DARK, LIGHT};
        use crate::ui::palette::Palette;

        fn painted_text_color(
            shapes: &[egui::epaint::ClippedShape],
            text: &str,
        ) -> Option<egui::Color32> {
            shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => text_shape
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|s| s.format.color),
                _ => None,
            })
        }

        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from("a.txt"), "boom".to_string())],
            completed: Vec::new(),
        };
        let summary = finished(OpKind::Copy, outcome);
        let summary_text = finished_error_summary_text(&summary);
        let ops = OpsStripState {
            finished: Some(summary),
            ..Default::default()
        };

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            let now = Instant::now();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();

            assert_eq!(
                painted_text_color(&output.shapes, &summary_text),
                Some(palette.error_text),
                "the finished-with-errors summary line should be painted in \
                 palette.error_text for theme {theme:?}, not a hard-coded colour"
            );
        }
    }

    /// F15.1: the strip is always exactly one line high, whatever the
    /// number of queued jobs - it never lists them one per line.
    #[test]
    fn strip_height_is_the_same_with_0_and_30_queued_jobs() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();

        let empty = OpsStripState::default();
        let full = OpsStripState {
            queued: (0..30)
                .map(|_| (fresh_job_id(), meta(OpKind::Copy, 1)))
                .collect(),
            ..Default::default()
        };

        assert_eq!(
            strip_height(&empty, now, &palette),
            strip_height(&full, now, &palette),
            "the strip's height must not depend on how many jobs are queued (F15.1)"
        );
    }

    /// F15.1/F15.2: a genuinely long running-job file name (unlike the
    /// 0-vs-30-queued test above, which never exercises truncation at all)
    /// still renders as exactly one row. The height check alone doesn't
    /// prove `.truncate()` is actually doing anything, though: in egui
    /// 0.36.2 a non-wrapping layout (like the sub-layout the name label sits
    /// in) defaults to `TextWrapMode::Extend`, so an un-truncated long label
    /// just runs off as one long line rather than wrapping and growing the
    /// row's height - a mutation test removing `.truncate()` left this
    /// assertion passing. So this also checks the painted galley was really
    /// elided (proof it was cut short with a "…", not merely still fitting
    /// or running off unbounded) and that the truncated name's rect doesn't
    /// overlap the fixed counter label that follows it.
    #[test]
    fn strip_height_is_the_same_with_a_very_long_running_file_name() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();

        let long_name = "a".repeat(450);
        let long_running = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Copy, 1),
                progress: Some(crate::jobs::Progress {
                    current: PathBuf::from(&long_name),
                    files_done: 1,
                    files_total: 2,
                    bytes_done: 1,
                    bytes_total: 2,
                }),
            }),
            ..Default::default()
        };

        assert_eq!(
            strip_height(&OpsStripState::default(), now, &palette),
            strip_height(&long_running, now, &palette),
            "a very long running-job file name must still truncate onto one row (F15.1/F15.2)"
        );

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &long_running, now, &palette);
        });
        output.textures_delta.clear();

        let (name_rect, elided) = text_shape_containing(&output.shapes, &long_name)
            .expect("the long file name should be painted");
        assert!(
            elided,
            "the long running-job file name must actually be elided (truncated with '…'); \
             a missing `.truncate()` wouldn't grow the row's height in a non-wrapping layout, \
             so `galley.elided` is what actually catches a dropped `.truncate()`"
        );
        let counter_rect = text_rect(&output.shapes, "1 / 2 files")
            .expect("the files-done counter label should be painted");
        assert!(
            name_rect.max.x <= counter_rect.min.x,
            "the truncated file name (rect {name_rect:?}) must not overlap the files-done \
             counter that follows it in reading order (rect {counter_rect:?})"
        );
        let queue_rect = text_rect(&output.shapes, "Queue: 0").expect("Queue: 0 should be painted");
        assert!(
            queue_rect.max.x <= 1200.0,
            "the fixed Queue: 0 control must stay within the window (rect {queue_rect:?}), \
             not get pushed off-screen by the long file name"
        );
    }

    /// Same guarantee as above, but for a long conflict `dest` path (F3.8's
    /// `"<dest>" already exists` label) instead of a running job's file
    /// name. T45/F15.2 (UX review finding 2) changed this label from
    /// truncating the *end* (egui's own `.truncate()`) to front-eliding via
    /// `conflict_message`, so unlike the running-job-name test above the
    /// painted galley is never `elided` by egui here - the text is already
    /// shortened to fit *before* `.extend()` ever sees it. What proves the
    /// fix actually fired is that the painted message starts with `…` (the
    /// long leading folder was dropped) while still ending in the file
    /// name `b.txt` - the opposite of the old end-truncation, which would
    /// have kept the long leading folder and cut the file name off.
    #[test]
    fn strip_height_is_the_same_with_a_very_long_conflict_path() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();

        let long_component = "a".repeat(450);
        let long_path = PathBuf::from(format!(r"C:\{long_component}\b.txt"));
        let long_conflict = OpsStripState {
            conflict: Some(PendingConflict {
                id: fresh_job_id(),
                dest: long_path,
            }),
            ..Default::default()
        };

        assert_eq!(
            strip_height(&OpsStripState::default(), now, &palette),
            strip_height(&long_conflict, now, &palette),
            "a very long conflict destination path must still fit onto one row (F15.1/F15.2)"
        );

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &long_conflict, now, &palette);
        });
        output.textures_delta.clear();

        let (path_rect, _) = text_shape_containing(&output.shapes, "b.txt\" already exists")
            .expect("the conflict message, ending in the file name, should be painted");
        let texts = collect_texts(&output.shapes);
        assert!(
            !texts.iter().any(|t| t.contains(&long_component)),
            "the long leading folder must be elided away, not the file name, got {texts:?}"
        );
        let overwrite_rect =
            text_rect(&output.shapes, "Overwrite").expect("Overwrite button should be painted");
        assert!(
            path_rect.max.x <= overwrite_rect.min.x,
            "the conflict message (rect {path_rect:?}) must not overlap the first button \
             that follows it in reading order (rect {overwrite_rect:?})"
        );
        assert!(
            path_rect.min.x >= 0.0,
            "the conflict message (rect {path_rect:?}) must not be pushed off the left \
             edge either"
        );
        let queue_rect = text_rect(&output.shapes, "Queue: 0").expect("Queue: 0 should be painted");
        assert!(
            queue_rect.max.x <= 1200.0,
            "the fixed Queue: 0 control must stay within the window (rect {queue_rect:?}), \
             not get pushed off-screen by the long conflict path"
        );
    }

    fn windowed_input_width(width: f32) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 800.0),
            )),
            ..Default::default()
        }
    }

    /// T45's headless-render Tests bullet: a pending conflict for a long,
    /// realistic destination path shows the file name being asked about
    /// (not just the common leading folders), and the five buttons plus
    /// `Queue: 0` still lie fully inside an ~800px-wide strip.
    ///
    /// Reviewer finding (post-T45 round): checking `message.contains(..)`
    /// alone is vacuous - `collect_texts`/`Shape::Text::galley.job.text` is
    /// the *full* string a label was given, even when egui visually clips it
    /// on screen with `.truncate()`, so that check alone would still pass
    /// against the old, unfixed end-truncating code. What actually proves
    /// `conflict_message` fired is: the message painted here is the *already
    /// pre-fit* string (it starts with `…`, the front-elision marker,
    /// because `conflict_message`'s own result - not the full message - is
    /// what gets handed to the `Label`), and that string's own painted
    /// galley is not itself further `elided` by egui (it already fits, so
    /// `.extend()` never needs to cut it again) - both of which the old
    /// `.truncate()`-based code would fail (its painted text is the full,
    /// un-elided message, and egui's own truncation sets `elided = true`).
    #[test]
    fn conflict_message_shows_file_name_and_fits_an_800px_strip() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let dest = PathBuf::from(
            r"C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\dst\file2.txt",
        );
        let ops = OpsStripState {
            conflict: Some(PendingConflict {
                id: fresh_job_id(),
                dest,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input_width(800.0), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        let message = texts
            .iter()
            .find(|t| t.ends_with("already exists"))
            .unwrap_or_else(|| panic!("no conflict message among {texts:?}"));
        let quoted_ellipsis = format!("\"{}", crate::format::ELLIPSIS);
        assert!(
            message.starts_with(&quoted_ellipsis),
            "the painted message must itself be the front-elided string (starting with \
             '\"…'), not the full message truncated by egui, got {message:?}"
        );
        assert!(
            message.contains("file2.txt"),
            "the conflict message must show the file name, got {message:?}"
        );

        let (message_rect, elided) =
            text_shape_containing(&output.shapes, "file2.txt\" already exists").unwrap_or_else(
                || panic!("no text shape containing the file name among {texts:?}"),
            );
        assert!(
            !elided,
            "the conflict message was already pre-fit by conflict_message, so egui itself \
             must not additionally elide it (galley.elided should be false); a `true` here \
             means the painted text is still the full message being cut by egui's own \
             truncation, i.e. the old, unfixed code"
        );

        let overwrite_rect =
            text_rect(&output.shapes, "Overwrite").expect("Overwrite button should be painted");
        assert!(
            message_rect.min.x >= 0.0 && message_rect.max.x <= overwrite_rect.min.x,
            "the conflict message (rect {message_rect:?}) must stay within the strip and \
             end before the Overwrite button that follows it (rect {overwrite_rect:?})"
        );

        for label in [
            "Overwrite",
            "Skip",
            "Overwrite all",
            "Skip all",
            "Cancel job",
            "Queue: 0",
        ] {
            let rect = text_rect(&output.shapes, label)
                .unwrap_or_else(|| panic!("{label} should be painted"));
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= 800.0,
                "{label} (rect {rect:?}) must lie fully inside the 800px-wide strip"
            );
        }
    }

    /// T45: two conflicts in a row, for destinations that differ only in
    /// their file name, render different conflict messages - proving the
    /// front-elided text actually reflects which file is being asked
    /// about, rather than always showing the same elided common prefix.
    /// Both conflicts are rendered one after another in the *same*
    /// `egui::Context`, so this genuinely exercises "two conflicts in a row"
    /// within one session rather than two independent single-conflict
    /// checks.
    ///
    /// Reviewer finding: `assert_ne!(first, second)` alone is vacuous here
    /// too - the two destinations differ by file name regardless of
    /// elision, so the old, unfixed `.truncate()`-based code (whose painted
    /// text is always the full, un-elided message) would also produce two
    /// different strings and pass. What the old code would fail is the
    /// `starts_with('…')` and `!elided` checks below, exactly as in
    /// `conflict_message_shows_file_name_and_fits_an_800px_strip` above.
    #[test]
    fn two_conflicts_in_a_row_render_different_messages() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let base = r"C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\dst";
        let ctx = egui::Context::default();

        let render_conflict = |file_name: &str| {
            let ops = OpsStripState {
                conflict: Some(PendingConflict {
                    id: fresh_job_id(),
                    dest: PathBuf::from(format!(r"{base}\{file_name}")),
                }),
                ..Default::default()
            };
            let mut output = ctx.run_ui(windowed_input_width(800.0), |ui| {
                let _ = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();
            output.shapes
        };

        let shapes1 = render_conflict("file1.txt");
        let message1 = collect_texts(&shapes1)
            .into_iter()
            .find(|t| t.ends_with("already exists"))
            .unwrap_or_else(|| panic!("no conflict message painted for file1.txt"));
        let (_, elided1) = text_shape_containing(&shapes1, "file1.txt\" already exists")
            .expect("a text shape for file1.txt's message should be painted");

        let shapes2 = render_conflict("file2.txt");
        let message2 = collect_texts(&shapes2)
            .into_iter()
            .find(|t| t.ends_with("already exists"))
            .unwrap_or_else(|| panic!("no conflict message painted for file2.txt"));
        let (_, elided2) = text_shape_containing(&shapes2, "file2.txt\" already exists")
            .expect("a text shape for file2.txt's message should be painted");

        let quoted_ellipsis = format!("\"{}", crate::format::ELLIPSIS);
        assert_ne!(message1, message2);
        assert!(message1.starts_with(&quoted_ellipsis), "{message1:?}");
        assert!(message2.starts_with(&quoted_ellipsis), "{message2:?}");
        assert!(message1.contains("file1.txt"));
        assert!(message2.contains("file2.txt"));
        assert!(
            !elided1,
            "file1.txt's message must already be pre-fit, not further elided by egui"
        );
        assert!(
            !elided2,
            "file2.txt's message must already be pre-fit, not further elided by egui"
        );
    }

    /// T45/F15.2 (reviewer finding: no coverage at all for the hover-tooltip
    /// behaviour added alongside `conflict_message`): ports T44's
    /// `command_line.rs::show_paints_a_full_prompt_tooltip_only_when_hovered_and_front_elided`
    /// test for the conflict message. Before this, hovering an elided
    /// message (its `.extend()` label never gets egui's own
    /// `show_tooltip_when_elided` for free, since the text was never elided
    /// by egui itself) showed nothing; `show` now calls
    /// `.on_hover_text(full_message)` itself whenever `conflict_message`
    /// actually shortened the path.
    ///
    /// Drives a *real* hover: pass 1 moves the pointer onto the elided
    /// message's own painted rect (found in pass 0, with no pointer at all,
    /// which also proves the full message isn't painted before any hover),
    /// establishing both the hover and egui's "last pointer movement"
    /// timestamp. Passes 2 and 3 advance `RawInput::time` well past
    /// `Style::interaction.tooltip_delay` (default 0.5s) with no new pointer
    /// event (which carries the previous pass's pointer position forward).
    /// Two such passes are needed, not one: the first pass where
    /// `should_show_tooltip` turns true only opens the tooltip's `Area` and
    /// reserves it a position/size without yet painting its content (the
    /// same "one pass to settle" egui gives any newly-opened popup/area);
    /// only the following pass actually paints the tooltip's text - see
    /// `command_line.rs`'s equivalent test for the fuller explanation.
    #[test]
    fn conflict_message_shows_tooltip_with_full_text_when_elided() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let dest = PathBuf::from(
            r"C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\dst\file2.txt",
        );
        let full_message = format!("\"{}\" already exists", dest.display());
        let ops = OpsStripState {
            conflict: Some(PendingConflict {
                id: fresh_job_id(),
                dest,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let render = |input: egui::RawInput| {
            let mut input = input;
            input.screen_rect = windowed_input_width(800.0).screen_rect;
            let mut output = ctx.run_ui(input, |ui| {
                let _ = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();
            output
        };

        // Pass 0 (no pointer): find the elided message's own painted rect,
        // and confirm the full message isn't shown before any hover.
        let output0 = render(egui::RawInput::default());
        let texts0 = collect_texts(&output0.shapes);
        let elided_message = texts0
            .iter()
            .find(|t| t.ends_with("already exists"))
            .unwrap_or_else(|| panic!("no conflict message among {texts0:?}"));
        let rect = text_rect(&output0.shapes, elided_message).expect("conflict message painted");
        assert!(
            !texts0.contains(&full_message),
            "the full message must not be painted before any hover, got {texts0:?}"
        );

        // Pass 1: move the pointer onto the message.
        let mut hover_input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        hover_input
            .events
            .push(egui::Event::PointerMoved(rect.center()));
        let _ = render(hover_input);

        // Passes 2 and 3: let enough time pass (no new `PointerMoved`, so
        // the pointer stays where pass 1 left it) - pass 2 opens the
        // tooltip's `Area`, pass 3 actually paints its text.
        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render(later_input());
        let output3 = render(later_input());
        let texts3 = collect_texts(&output3.shapes);
        assert!(
            texts3.contains(&full_message),
            "expected a hover tooltip showing the full, un-elided conflict message among \
             the painted texts once the pointer rests on the elided message, got {texts3:?}"
        );
    }

    /// Same hover/time sequence as above, but with a short/unelided conflict
    /// message: `show` never calls `.on_hover_text` at all when
    /// `conflict_message` didn't shorten anything, so hovering it must not
    /// add a redundant tooltip - the full message should be painted exactly
    /// once (the label itself).
    #[test]
    fn conflict_message_has_no_tooltip_when_hovered_and_already_fits() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let dest = PathBuf::from(r"C:\a\b.txt");
        let full_message = format!("\"{}\" already exists", dest.display());
        let ops = OpsStripState {
            conflict: Some(PendingConflict {
                id: fresh_job_id(),
                dest,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let render = |input: egui::RawInput| {
            let mut input = input;
            input.screen_rect = windowed_input().screen_rect;
            let mut output = ctx.run_ui(input, |ui| {
                let _ = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();
            output
        };

        let output0 = render(egui::RawInput::default());
        let rect = text_rect(&output0.shapes, &full_message).expect("message painted in full");

        let mut hover_input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        hover_input
            .events
            .push(egui::Event::PointerMoved(rect.center()));
        let _ = render(hover_input);

        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render(later_input());
        let output3 = render(later_input());
        let texts3 = collect_texts(&output3.shapes);
        let occurrences = texts3.iter().filter(|t| **t == full_message).count();
        assert_eq!(
            occurrences, 1,
            "a short, unelided conflict message must be painted exactly once with no \
             redundant tooltip even once hovered, got {texts3:?}"
        );
    }

    /// T45/Q55: at the same strip width, an errored finished summary still
    /// shows its text, `Details`, `Dismiss` and `Queue: N` fully inside the
    /// strip. Q55's resolution: the summary line has no path in it, so
    /// T45's job here is only to make sure none of these get pushed out of
    /// view, not to elide anything in this branch.
    #[test]
    fn errored_finished_summary_fits_an_800px_strip() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![
                (PathBuf::from("a.txt"), "boom".to_string()),
                (PathBuf::from("b.txt"), "denied".to_string()),
                (PathBuf::from("c.txt"), "busy".to_string()),
            ],
            completed: Vec::new(),
        };
        let ops = OpsStripState {
            finished: Some(FinishedSummary {
                kind: OpKind::Copy,
                outcome,
                finished_at: now,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input_width(800.0), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        for label in [
            "Copy finished with 3 error(s)",
            "Details",
            "Dismiss",
            "Queue: 0",
        ] {
            let rect = text_rect(&output.shapes, label)
                .unwrap_or_else(|| panic!("{label} should be painted"));
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= 800.0,
                "{label} (rect {rect:?}) must lie fully inside the 800px-wide strip"
            );
        }
    }

    /// F15.3: with one job running and nothing else waiting, `Queue: 0` is
    /// shown (the running job itself is never counted).
    #[test]
    fn running_job_with_nothing_waiting_shows_queue_0() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Copy, 1),
                progress: None,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == "Queue: 0"),
            "expected 'Queue: 0' among the painted texts, got {texts:?}"
        );
    }

    /// F15.2/F15.1: a pending conflict prompt renders (its message and all
    /// five buttons), alongside `Queue: N`, and the row is still exactly one
    /// line tall.
    #[test]
    fn pending_conflict_renders_on_one_row_with_queue_button() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            conflict: Some(PendingConflict {
                id: fresh_job_id(),
                dest: PathBuf::from(r"C:\a\b.txt"),
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();
        let texts = collect_texts(&output.shapes);
        for expected in [
            "Overwrite",
            "Skip",
            "Overwrite all",
            "Skip all",
            "Cancel job",
            "Queue: 0",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }

        assert_eq!(
            strip_height(&OpsStripState::default(), now, &palette),
            strip_height(&ops, now, &palette),
            "a pending conflict must still render as exactly one row"
        );
    }

    /// F15.2/F16.1/F16.5: an errored finished summary shows a `Details`
    /// control, and clicking it reports `OpsStripAction::OpenQueue` (the
    /// same action `Queue: N` reports), not an inline-expanded error list.
    #[test]
    fn details_on_an_errored_finished_summary_reports_open_queue() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from("a.txt"), "boom".to_string())],
            completed: Vec::new(),
        };
        let ops = OpsStripState {
            finished: Some(FinishedSummary {
                kind: OpKind::Copy,
                outcome,
                finished_at: now,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        layout.textures_delta.clear();
        let details_rect =
            text_rect(&layout.shapes, "Details").expect("Details button should be painted");

        let mut action = None;
        let mut output = ctx.run_ui(click_input(details_rect.center()), |ui| {
            action = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::OpenQueue));
    }

    /// F15.2: "Before the first progress report it shows `<operation>
    /// starting...` and `Cancel`" - the pre-existing
    /// `running_job_with_nothing_waiting_shows_queue_0` test only checked
    /// `Queue: 0`, never the verb/`starting...`/`Cancel` text this branch is
    /// actually supposed to paint.
    #[test]
    fn running_job_before_first_progress_shows_verb_starting_and_cancel() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Copy, 1),
                progress: None,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        for expected in ["Copying", "starting...", "Cancel", "Queue: 0"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
    }

    /// F15.2's running-with-progress branch: the verb, the current file
    /// name, the `<done> / <total> files` counter and `Cancel` must all
    /// actually be painted together, not just individually implied by other
    /// tests (the long-name test only checks the name/counter don't
    /// overlap, never that the verb or `Cancel` are present at all).
    #[test]
    fn running_job_with_progress_shows_verb_name_counter_and_cancel() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Move, 1),
                progress: Some(crate::jobs::Progress {
                    current: PathBuf::from("file.txt"),
                    files_done: 3,
                    files_total: 10,
                    bytes_done: 30,
                    bytes_total: 100,
                }),
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        for expected in ["Moving", "file.txt", "3 / 10 files", "Cancel", "Queue: 0"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
    }

    /// T233 (F45.9): same check as `running_job_with_progress_shows_verb_name_counter_and_cancel`
    /// above, for a running `Pack` job - `Packing`, the current file name,
    /// the `<done> / <total> files` counter (Pack uses the "files" unit, not
    /// Delete's "items") and `Cancel` are all painted together.
    #[test]
    fn running_pack_job_with_progress_shows_verb_name_counter_and_cancel() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Pack, 1),
                progress: Some(crate::jobs::Progress {
                    current: PathBuf::from("file.txt"),
                    files_done: 3,
                    files_total: 10,
                    bytes_done: 30,
                    bytes_total: 100,
                }),
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        for expected in ["Packing", "file.txt", "3 / 10 files", "Cancel", "Queue: 0"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
    }

    /// T54 (5.7, Q59 revised)/5.5 "Not global": the running job's progress
    /// bar percentage text (`ProgressBar::show_percentage()`, egui 0.36.2's
    /// `widgets/progress_bar.rs`, reads `visuals.selection.stroke.color`)
    /// must still be painted in `palette::visuals_for(theme).selection.
    /// stroke.color` after T54 - proof that neither `set_text_field_
    /// selection` nor `set_list_selection` reach this `Ui` (5.7's "Blast
    /// radius" list explicitly calls this out: "nothing touches ... so
    /// these do not change: the progress-bar percentages in the ops
    /// strip").
    #[test]
    fn running_jobs_progress_percentage_still_uses_the_base_selection_stroke() {
        use crate::theme::{DARK, LIGHT};
        use crate::ui::palette::{apply_theme, visuals_for, Palette};

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let now = Instant::now();
            let ops = OpsStripState {
                running: Some(RunningJob {
                    id: fresh_job_id(),
                    meta: meta(OpKind::Move, 1),
                    progress: Some(crate::jobs::Progress {
                        current: PathBuf::from("file.txt"),
                        files_done: 3,
                        files_total: 10,
                        bytes_done: 30,
                        bytes_total: 100,
                    }),
                }),
                ..Default::default()
            };

            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();

            let expected = visuals_for(theme).selection.stroke.color;
            // `ProgressBar::show_percentage()` paints its text via
            // `Painter::galley(pos, galley, text_color)` - a *fallback*
            // colour substituted only where the galley's own sections are
            // still `Color32::PLACEHOLDER` (`epaint::TextShape::
            // fallback_color`, not `galley.job.sections[0].format.color`;
            // see `settings_view.rs`'s `painted_text_fallback_color` for the
            // same distinction).
            let percentage_color = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text_shape) if text_shape.galley.job.text == "30%" => {
                        Some(text_shape.fallback_color)
                    }
                    _ => None,
                })
                .expect("the progress bar's \"30%\" text should be painted");

            assert_eq!(
                percentage_color, expected,
                "the progress-bar percentage text should stay in the base \
                 selection.stroke colour for {theme:?}, not a T54 override"
            );
        }
    }

    /// F19.5/T50: `egui::ProgressBar` does not read the style's corner
    /// radius at all (its own default, with no `.corner_radius` call, is a
    /// pill - half its height) - so the running job's progress bar must get
    /// `show`'s explicit `.corner_radius(CONTROL_RADIUS)` call, not egui's
    /// default.
    #[test]
    fn running_job_progress_bar_has_the_control_radius_not_half_its_height() {
        use crate::ui::palette::CONTROL_RADIUS;

        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Copy, 1),
                progress: Some(crate::jobs::Progress {
                    current: PathBuf::from("file.txt"),
                    files_done: 3,
                    files_total: 10,
                    bytes_done: 30,
                    bytes_total: 100,
                }),
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        // The progress bar's own `.desired_width(120.0)` (`show`'s call
        // site) makes its background shape the only ~120px-wide rect this
        // row paints, so its width alone picks it out without needing its
        // fill colour (asserted separately by the T55/F19 Finding 8 test
        // below).
        let (bar_rect, radius, _fill) = rect_shapes_with_corner_radius(&output.shapes)
            .into_iter()
            .find(|(rect, ..)| (rect.width() - 120.0).abs() < 0.5)
            .expect("the progress bar's 120px-wide background shape should be painted");

        assert_eq!(
            radius,
            egui::CornerRadius::same(CONTROL_RADIUS),
            "the progress bar's background shape should have the control radius, got {radius:?}"
        );
        let pill_radius = egui::CornerRadius::same((bar_rect.height() / 2.0).round() as u8);
        assert_ne!(
            radius, pill_radius,
            "the progress bar must not default to a pill shape (half its height)"
        );
    }

    /// T55/F19 Finding 8: the running job's progress bar is painted with
    /// `palette::progress_bar_fill(palette)`, not egui's own default fill
    /// (`visuals.selection.bg_fill`, i.e. plain `accent`) - for every
    /// built-in theme. The bar's background shape (the ~120px-wide one the
    /// radius test above finds) stays the theme's `widget_background`
    /// (`extreme_bg_color`, egui's own unfilled-track colour, untouched by
    /// this fix); the narrower filled-portion shape painted on top of it
    /// must be the new, lighter colour instead.
    #[test]
    fn running_job_progress_bar_uses_the_lighter_t55_fill_not_plain_accent() {
        use crate::theme::{DARK, LIGHT, WARM_PAPER};
        use crate::ui::palette::{apply_theme, progress_bar_fill};

        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let now = Instant::now();
            let ops = OpsStripState {
                running: Some(RunningJob {
                    id: fresh_job_id(),
                    meta: meta(OpKind::Copy, 1),
                    progress: Some(crate::jobs::Progress {
                        current: PathBuf::from("file.txt"),
                        files_done: 3,
                        files_total: 10,
                        bytes_done: 30,
                        bytes_total: 100,
                    }),
                }),
                ..Default::default()
            };

            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();

            let expected_fill = progress_bar_fill(&palette);
            let rects = rect_shapes_with_corner_radius(&output.shapes);
            let found = rects.iter().any(|(_, _, fill)| *fill == expected_fill);
            assert!(
                found,
                "{theme:?}: expected a rect filled with progress_bar_fill \
                 ({expected_fill:?}), got fills {:?}",
                rects.iter().map(|(_, _, f)| *f).collect::<Vec<_>>()
            );

            let plain_accent = palette.accent;
            assert_ne!(
                expected_fill, plain_accent,
                "{theme:?}: sanity - progress_bar_fill must actually differ \
                 from plain accent for this test to mean anything"
            );
            let found_old_fill = rects.iter().any(|(_, _, fill)| *fill == plain_accent);
            assert!(
                !found_old_fill,
                "{theme:?}: the progress bar must not still be painted in \
                 plain accent"
            );
        }
    }

    /// F3.6/F15.2: clicking the running job's own `Cancel` button reports
    /// `OpsStripAction::Cancel` with *that* job's id - the click-wiring
    /// itself was never exercised before (only `Details` was), just the
    /// painted label.
    #[test]
    fn clicking_cancel_on_a_running_job_reports_cancel_action() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let id = fresh_job_id();
        let ops = OpsStripState {
            running: Some(RunningJob {
                id,
                meta: meta(OpKind::Copy, 1),
                progress: None,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        layout.textures_delta.clear();
        let cancel_rect =
            text_rect(&layout.shapes, "Cancel").expect("Cancel button should be painted");

        let mut action = None;
        let mut output = ctx.run_ui(click_input(cancel_rect.center()), |ui| {
            action = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::Cancel(id)));
    }

    /// F3.8/F15.2: each of the five conflict buttons reports the right
    /// `OpsStripAction` (the right `ConflictChoice`, or plain `Cancel` for
    /// "Cancel job") for *that* job's id - only `Overwrite`/`Skip`/etc.'s
    /// painted labels were ever checked before
    /// (`pending_conflict_renders_on_one_row_with_queue_button`), never
    /// that clicking them actually reports the matching action.
    #[test]
    fn conflict_buttons_report_the_right_actions() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let id = fresh_job_id();
        let dest = PathBuf::from(r"C:\a\b.txt");
        let ops = OpsStripState {
            conflict: Some(PendingConflict { id, dest }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        layout.textures_delta.clear();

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

        for (label, expected) in cases {
            let rect = text_rect(&layout.shapes, label)
                .unwrap_or_else(|| panic!("{label} button should be painted"));
            let mut action = None;
            let mut output = ctx.run_ui(click_input(rect.center()), |ui| {
                action = show(ui, &ops, now, &palette);
            });
            output.textures_delta.clear();
            assert_eq!(action, Some(expected), "clicking {label:?}");
        }
    }

    /// F15.4: clicking `Queue: N` itself (not just `Details`) reports
    /// `OpsStripAction::OpenQueue` - the pre-existing test for this action
    /// only ever clicked `Details`.
    #[test]
    fn clicking_queue_button_reports_open_queue() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let ops = OpsStripState {
            queued: vec![(fresh_job_id(), meta(OpKind::Copy, 1))],
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        layout.textures_delta.clear();
        let queue_rect = text_rect(&layout.shapes, "Queue: 1").expect("Queue: 1 should be painted");

        let mut action = None;
        let mut output = ctx.run_ui(click_input(queue_rect.center()), |ui| {
            action = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::OpenQueue));
    }

    /// F3.10/F16.5: clicking `Dismiss` on an errored finished summary
    /// reports `OpsStripAction::DismissFinished` - only the painted label
    /// was checked before, never the click wiring.
    #[test]
    fn clicking_dismiss_on_an_errored_finished_summary_reports_dismiss_finished() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from("a.txt"), "boom".to_string())],
            completed: Vec::new(),
        };
        let ops = OpsStripState {
            finished: Some(FinishedSummary {
                kind: OpKind::Copy,
                outcome,
                finished_at: now,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut layout = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        layout.textures_delta.clear();
        let dismiss_rect =
            text_rect(&layout.shapes, "Dismiss").expect("Dismiss button should be painted");

        let mut action = None;
        let mut output = ctx.run_ui(click_input(dismiss_rect.center()), |ui| {
            action = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        assert_eq!(action, Some(OpsStripAction::DismissFinished));
    }

    /// F15.2: "with a conflict pending: ... in place of the progress part".
    /// In the real app a conflict always occurs while a job is running
    /// (`OpsStripState::running` and `::conflict` are populated together),
    /// but every pre-existing conflict test left `running` at `None` - so
    /// this is the first test to actually prove the conflict prompt
    /// replaces the running job's verb/name/counter/`Cancel`, rather than
    /// merely being reachable when there happens to be no running job to
    /// suppress.
    #[test]
    fn pending_conflict_suppresses_the_running_jobs_progress_display() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let dest = PathBuf::from(r"C:\a\b.txt");
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Copy, 1),
                progress: Some(crate::jobs::Progress {
                    current: PathBuf::from("file.txt"),
                    files_done: 3,
                    files_total: 10,
                    bytes_done: 30,
                    bytes_total: 100,
                }),
            }),
            conflict: Some(PendingConflict {
                id: fresh_job_id(),
                dest: dest.clone(),
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            !texts.iter().any(|t| t == "Copying"),
            "the running job's verb must not show while a conflict is pending, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "file.txt"),
            "the running job's current file name must not show while a conflict is \
             pending, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "3 / 10 files"),
            "the running job's files-done counter must not show while a conflict is \
             pending, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "Cancel"),
            "the running job's own Cancel button must not show while a conflict is \
             pending (only \"Cancel job\" should), got {texts:?}"
        );
        let conflict_text = format!("\"{}\" already exists", dest.display());
        for expected in [
            conflict_text.as_str(),
            "Overwrite",
            "Cancel job",
            "Queue: 0",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "expected {expected:?} among the painted texts, got {texts:?}"
            );
        }
    }

    /// Q49/F15.2: "While a job runs, the running job takes the line, and an
    /// older errored summary is still shown in the Queue window until
    /// dismissed" - proves the finished-summary branch never wins over a
    /// still-running job, not just that each renders fine on its own with
    /// the other field left at its default.
    #[test]
    fn finished_summary_is_suppressed_while_a_job_is_running() {
        let palette = Palette::from(&crate::theme::LIGHT);
        let now = Instant::now();
        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from("a.txt"), "boom".to_string())],
            completed: Vec::new(),
        };
        let ops = OpsStripState {
            running: Some(RunningJob {
                id: fresh_job_id(),
                meta: meta(OpKind::Copy, 1),
                progress: None,
            }),
            finished: Some(FinishedSummary {
                kind: OpKind::Move,
                outcome,
                finished_at: now,
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &ops, now, &palette);
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == "Copying"),
            "the running job must still show, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("Move finished")),
            "the older finished summary must not show while a job is running, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "Details"),
            "the finished summary's Details button must not show while a job is \
             running, got {texts:?}"
        );
    }
}
