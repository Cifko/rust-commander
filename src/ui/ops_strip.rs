//! Renders the bottom operations strip (F3.6/F3.8/F3.10): the running job's
//! progress bar and text, the queued-jobs list, a non-blocking conflict
//! prompt (F3.8 - unlike `ui/dialogs.rs`'s modal dialogs, this renders
//! inline in the strip, so the panels above stay fully usable while it's
//! waiting), and a finished/error summary.
//!
//! Like `panel_view.rs`/`dialogs.rs`, this module never mutates
//! [`crate::app::AppState`] itself: [`show`] takes a read-only
//! `&OpsStripState` and reports what the user did as an [`OpsStripAction`],
//! which `ui/mod.rs` applies via `AppState::cancel_job`/`answer_conflict`/
//! `dismiss_finished_summary`. Whether the strip has anything to show at all
//! (F3.6: "hidden when no jobs exist") and the finished-summary auto-hide
//! timing (F3.10) are computed by `crate::app::OpsStripState::is_visible`/
//! `FinishedSummary::is_expired` - both egui-free, so `ui/mod.rs` can decide
//! whether to call [`show`] at all without this module needing a `now`
//! parameter of its own for that part.
//!
//! As much of the rendering logic as makes sense without a live `egui::Ui`
//! is kept in small, plain functions ([`operation_verb`], [`operation_noun`],
//! [`queued_text`], [`progress_fraction`], [`finished_clean_text`],
//! [`finished_error_summary_text`]), matching the egui-free-where-possible
//! approach `panel_view.rs`/`app.rs` already use.

use std::time::Instant;

use eframe::egui;

use crate::app::{FinishedSummary, JobMeta, OpsStripState};
use crate::jobs::{ConflictChoice, JobId};
use crate::ops::OpKind;
use crate::ui::palette::Palette;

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
}

/// Renders `ops` into `ui` (already the strip's own `Ui`, built by
/// `ui/mod.rs` inside `egui::Panel::bottom`), returning what the user did
/// this frame, if anything. `now` is only used for the finished summary's
/// error/expandable-details branch vs. the clean/auto-hiding one (the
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

    if let Some(running) = &ops.running {
        ui.horizontal(|ui| {
            ui.strong(operation_verb(running.meta.kind));
            match &running.progress {
                Some(progress) => {
                    let name = progress
                        .current
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    ui.label(name);
                    ui.label(format!(
                        "{} / {} {}",
                        progress.files_done,
                        progress.files_total,
                        progress_unit_label(running.meta.kind)
                    ));
                    let frac = progress_fraction(progress.bytes_done, progress.bytes_total);
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                }
                None => {
                    ui.label("starting...");
                }
            }
            if ui.button("Cancel").clicked() {
                action = Some(OpsStripAction::Cancel(running.id));
            }
        });
    }

    if let Some(conflict) = &ops.conflict {
        ui.horizontal(|ui| {
            ui.label(format!("\"{}\" already exists", conflict.dest.display()));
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
    }

    for (_, meta) in &ops.queued {
        ui.label(queued_text(*meta));
    }

    if let Some(finished) = &ops.finished {
        if !finished.is_expired(now) {
            let has_errors = !finished.outcome.errors.is_empty();
            ui.horizontal(|ui| {
                if has_errors {
                    ui.colored_label(palette.error_text, finished_error_summary_text(finished));
                } else {
                    ui.label(finished_clean_text(finished));
                }
            });
            if has_errors {
                egui::CollapsingHeader::new("Details")
                    .id_salt("ops_strip_finished_errors")
                    .show(ui, |ui| {
                        for (path, error) in &finished.outcome.errors {
                            ui.colored_label(
                                palette.error_text,
                                format!("{}: {error}", path.display()),
                            );
                        }
                    });
                if ui.button("Dismiss").clicked() {
                    action = Some(OpsStripAction::DismissFinished);
                }
            }
        }
    }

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
        OpKind::Copy | OpKind::Move => "files",
        OpKind::Delete => "items",
    }
}

/// The strip's operation label for a running job (F3.6: "the operation
/// (`Copying`)").
pub fn operation_verb(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Copy => "Copying",
        OpKind::Move => "Moving",
        OpKind::Delete => "Deleting",
    }
}

/// The noun form used in "Queued: Copy N item(s)" (F3.6) and the finished
/// summary ("Copy finished ...", F3.10).
pub fn operation_noun(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Copy => "Copy",
        OpKind::Move => "Move",
        OpKind::Delete => "Delete",
    }
}

/// F3.6: `Queued: Copy N item(s)`.
pub fn queued_text(meta: JobMeta) -> String {
    format!(
        "Queued: {} {} item(s)",
        operation_noun(meta.kind),
        meta.item_count
    )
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
    use crate::jobs::JobOutcome;
    use std::path::PathBuf;

    #[test]
    fn operation_verb_examples() {
        assert_eq!(operation_verb(OpKind::Copy), "Copying");
        assert_eq!(operation_verb(OpKind::Move), "Moving");
        assert_eq!(operation_verb(OpKind::Delete), "Deleting");
    }

    #[test]
    fn progress_unit_label_examples() {
        assert_eq!(progress_unit_label(OpKind::Copy), "files");
        assert_eq!(progress_unit_label(OpKind::Move), "files");
        assert_eq!(progress_unit_label(OpKind::Delete), "items");
    }

    #[test]
    fn operation_noun_examples() {
        assert_eq!(operation_noun(OpKind::Copy), "Copy");
        assert_eq!(operation_noun(OpKind::Move), "Move");
        assert_eq!(operation_noun(OpKind::Delete), "Delete");
    }

    #[test]
    fn queued_text_examples() {
        assert_eq!(
            queued_text(JobMeta {
                kind: OpKind::Copy,
                item_count: 3
            }),
            "Queued: Copy 3 item(s)"
        );
        assert_eq!(
            queued_text(JobMeta {
                kind: OpKind::Delete,
                item_count: 1
            }),
            "Queued: Delete 1 item(s)"
        );
        assert_eq!(
            queued_text(JobMeta {
                kind: OpKind::Move,
                item_count: 42
            }),
            "Queued: Move 42 item(s)"
        );
        assert_eq!(
            queued_text(JobMeta {
                kind: OpKind::Copy,
                item_count: 0
            }),
            "Queued: Copy 0 item(s)",
            "not expected to occur in practice (submit_job is always called with at least \
             one source item), but the pure formatting function shouldn't panic or otherwise \
             misbehave on 0"
        );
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
            finished_clean_text(&finished(OpKind::Delete, cancelled)),
            "Delete cancelled"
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
            finished_error_summary_text(&finished(OpKind::Copy, outcome)),
            "Copy finished with 2 error(s)"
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
}
