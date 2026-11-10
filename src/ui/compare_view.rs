//! Renders every open compare window (F37, Shift+F2, T155): a separate OS
//! window per [`crate::compare::Compare`] (`AppState::compares`), following
//! `ui/viewer_view.rs::show_windows`/`show_one`'s exact window-lifecycle
//! shape (DESIGN.md section 5.4 "Windows") - an egui immediate viewport
//! (`ctx.show_viewport_immediate`) keyed on `ViewportId::from_hash_of(
//! ("compare_window", id))`, with the F37.3 title `<left file name> - <right
//! file name> - Compare`, an initial inner size of 1200x720 and a minimum of
//! 640x360; its own `ThemeSync::begin_pass`/`end_pass` pair (F10.5/F13); the
//! one-shot focus (F37.1: "gets keyboard focus when it opens"); the native
//! close button read only on `Immediate`/`Deferred`; keys read from this
//! viewport's own input, under the same `ctx.current_pass_index() == 0`
//! guard `viewer_view.rs` uses (DESIGN.md 5.4 "Repeat passes (F13.4)") -
//! `ToggleMode` is not idempotent either (it flips `mode` and may lazily
//! start the Hex job, F37.12), so re-applying it on a theme-change repeat
//! pass would silently flip the mode straight back. [`show_windows`] is
//! called unconditionally every frame from `ui/mod.rs::CommanderApp::frame`,
//! right after `viewer_view::show_windows` - there is no single flag to gate
//! the whole call on (F37.1: "Any number of compare windows can be open at
//! once").
//!
//! The content area is a placeholder until T156-T159 give it real rows: this
//! task only builds the F37.11 chrome around it - the two pane headers
//! (full path, then `<size> bytes`, in muted text) and the bottom status bar
//! (mode, the comparison's current state text, and the key hints) - plus a
//! central area that shows that same state text, in muted text, in place of
//! real rows. [`state_text`] computes that shared state text from
//! [`crate::compare::CompareStatus`] (F37.11): `Comparing... <p>%` while
//! running, `Identical`, `<n> difference(s)` (with ` (approximate)` appended
//! per F37.8) once done, the F37.8 stop message, or the F37.9 read error.
//! F37.11's own third status-bar field - the scroll bar's own position
//! percent (F36.11's rule) - needs the scroll/view model T156 adds, so it is
//! deliberately left out of the status bar built here, same as the rest of
//! the content.
//!
//! [`CompareAction`] movement/navigation actions (`LineUp`/`PageDown`/
//! `NextDiff`/`ScrollLeft`/...) are collected and consumed here (so a later
//! task's own key handling never double-reads the same event), but every
//! one of them besides `ToggleMode` and `Close` is still a no-op - `Compare`
//! has no scroll position yet for any of them to move (T156 adds it).

use std::path::Path;
use std::sync::Arc;

use eframe::egui;

use crate::app::AppState;
use crate::compare::{Compare, CompareAction, CompareStatus, ModeState};
use crate::format::format_size;
use crate::ui::keys::map_compare_key;
use crate::ui::palette::{Palette, ThemeSync};
use crate::viewer::ViewMode;

/// DESIGN.md section 5.4 "Windows": shows one viewport per currently open
/// compare window (F37.1), following [`crate::ui::viewer_view::show_windows`]'s
/// pattern (see this module's own doc comment for how, and why there is no
/// single flag to gate the whole call on). Called unconditionally, every
/// frame, from `ui/mod.rs::CommanderApp::frame`, right after `viewer_view::
/// show_windows`.
pub fn show_windows(ctx: &egui::Context, state: &mut AppState, theme_sync: &mut ThemeSync) {
    // Snapshotted up front, mirroring `viewer_view::show_windows` - closing
    // one compare window this frame must never skip or misindex another
    // still-open one that comes after it.
    let ids: Vec<u64> = state.compares.iter().map(|compare| compare.id).collect();
    for id in ids {
        if show_one(ctx, state, theme_sync, id) {
            state.close_compare(id);
        }
    }
}

/// Shows the one compare window with this `id`, returning whether it should
/// now close (Esc/`CompareAction::Close`, or the native close button on
/// `Immediate`/`Deferred` - F37.3). [`show_windows`] applies that by calling
/// `AppState::close_compare` itself, *outside* this function's own
/// `show_viewport_immediate` callback.
fn show_one(
    ctx: &egui::Context,
    state: &mut AppState,
    theme_sync: &mut ThemeSync,
    id: u64,
) -> bool {
    let Some(compare) = state.compares.iter().find(|compare| compare.id == id) else {
        return false;
    };
    let title = format!(
        "{} - {} - Compare",
        file_label(&compare.left_path),
        file_label(&compare.right_path)
    );
    let viewport_id = egui::ViewportId::from_hash_of(("compare_window", id));
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([1200.0, 720.0])
        .with_min_inner_size([640.0, 360.0]);

    // Cloned once, outside the closure below (which borrows `state`
    // mutably for its own `compares.iter_mut()` lookup) - `ensure_hex`
    // (F37.12's lazy Hex build, from `ToggleMode`) needs its own clone of
    // the same repaint callback `AppState::open_compare` already passes to
    // `Compare::open`.
    let repaint = state.repaint();

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);

        let Some(compare) = state.compares.iter_mut().find(|compare| compare.id == id) else {
            // The compare vanished while this very pass was running - not
            // reachable today (only `show_windows`, right after this
            // callback returns, ever removes one), but asking to close is
            // the safe response if that ever changes (mirrors
            // `viewer_view::show_one`'s own guard).
            return true;
        };

        compare.poll();

        // F37.1: "It gets keyboard focus when it opens" - the same
        // one-shot-flag convention `Viewer::focus_pending` already uses.
        if compare.focus_pending {
            child_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            compare.focus_pending = false;
        }

        let mut key_requests_close = false;
        for action in compare_key_actions(&child_ctx) {
            if action == CompareAction::Close {
                key_requests_close = true;
                break;
            }
            apply_compare_action(compare, action, repaint.clone());
        }

        // See `viewer_view::show_one`'s doc comment for exactly why this is
        // only read on `Immediate`/`Deferred`, never on the `EmbeddedWindow`
        // fallback (where it would misread the *root* viewport's own close
        // request).
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        let should_close = key_requests_close || close_clicked;

        if class == egui::ViewportClass::EmbeddedWindow {
            show_pane_headers(ui, id, compare, &palette);
            show_status_bar(ui, id, compare, &palette);
            show_body(ui, compare, &palette);
        } else {
            show_pane_headers(ui, id, compare, &palette);
            show_status_bar(ui, id, compare, &palette);
            egui::CentralPanel::default().show(ui, |ui| show_body(ui, compare, &palette));
        }

        // Only while the window is still open - see `viewer_view::
        // show_one`'s doc comment on its own matching `end_pass` call for
        // why running this after the window has just closed would paint one
        // stray empty frame into a viewport egui is about to drop anyway.
        if !should_close {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }

        should_close
    })
}

/// The file name shown in the F37.3 window title (`<left file name> - <right
/// file name> - Compare`, e.g. `a.txt - b.txt - Compare`) - just the final
/// path component, not the full path (the pane headers show the full path,
/// F37.11). Falls back to the whole path's own display text for the
/// pathological case of a path with no file name component at all (e.g. a
/// bare drive root), which `compare_cursor_path` never actually produces.
fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Reads this viewport's own input for every [`CompareAction`] that
/// `ui/keys.rs::map_compare_key` maps a key-press event in it to, in the
/// order the events occurred - consuming each matched event, mirroring
/// `viewer_view::viewer_key_actions`'s own shape (and its own doc comment's
/// reasoning) exactly, `CompareAction` in place of `ViewerAction`.
fn compare_key_actions(ctx: &egui::Context) -> Vec<CompareAction> {
    if ctx.current_pass_index() != 0 {
        return Vec::new();
    }
    ctx.input_mut(|input| {
        let mut actions = Vec::new();
        input.events.retain(|event| {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if let Some(mapped) = map_compare_key(*key, *modifiers) {
                    actions.push(mapped);
                    return false;
                }
            }
            true
        });
        actions
    })
}

/// Applies one [`CompareAction`] other than `Close` (handled by the caller,
/// [`show_one`]). Only `ToggleMode` does anything in this task: it flips
/// `compare.mode` and, when that lands on `Hex`, starts the Hex comparison
/// the first time (`Compare::ensure_hex`, F37.12's lazy build - the Text
/// comparison is already running from `Compare::open`). Every movement/
/// navigation action (`LineUp`, `PageDown`, `NextDiff`, `ScrollLeft`, ...)
/// is a no-op until its own task (T156-T159) gives `Compare` a scroll
/// position to move. F37.12's place-preserving rule (keeping the same byte
/// in view across a mode switch) is also one of those later tasks' own
/// work - this just flips the mode.
fn apply_compare_action(
    compare: &mut Compare,
    action: CompareAction,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    if action == CompareAction::ToggleMode {
        compare.mode = match compare.mode {
            ViewMode::Text => ViewMode::Hex,
            ViewMode::Hex => ViewMode::Text,
        };
        if compare.mode == ViewMode::Hex {
            compare.ensure_hex(repaint);
        }
    }
}

/// The `ModeState` of `compare`'s *currently shown* mode - `None` only for
/// the pathological case of `compare.mode == ViewMode::Hex` with
/// `compare.hex` still `None`, which [`apply_compare_action`]'s own
/// `ToggleMode` handling never leaves behind (it always calls `ensure_hex`
/// in the same step that switches to `Hex`).
fn current_mode_state(compare: &Compare) -> Option<&ModeState> {
    match compare.mode {
        ViewMode::Text => Some(&compare.text),
        ViewMode::Hex => compare.hex.as_ref(),
    }
}

/// F37.11's shared state text - the status bar's own "state" field, and
/// (until T156 gives the content area real rows) the central placeholder's
/// text too. The pathological `None` case [`current_mode_state`]'s own doc
/// comment describes falls back to `Comparing... 0%`, matching a comparison
/// that has not started yet.
fn state_text(compare: &Compare) -> String {
    match current_mode_state(compare) {
        Some(state) => mode_state_text(compare, state),
        None => "Comparing... 0%".to_string(),
    }
}

/// [`state_text`]'s own per-[`CompareStatus`] formatting (F37.11):
/// `Comparing... <p>%` ([`compare_percent`]'s own rounding rule) while
/// running, `Identical`, `1 difference`/`<n> differences` (plus `
/// (approximate)` per F37.8) once done with at least one difference, the
/// F37.8 stop message, or the F37.9 read error (already fully formatted by
/// `compare::worker::Job`).
fn mode_state_text(compare: &Compare, state: &ModeState) -> String {
    match &state.status {
        CompareStatus::Running { done } => {
            format!("Comparing... {}%", compare_percent(compare, *done))
        }
        CompareStatus::Identical => "Identical".to_string(),
        CompareStatus::Differences { approximate } => {
            let n = state.alignment.diff_indices().len();
            let base = if n == 1 {
                "1 difference".to_string()
            } else {
                format!("{n} differences")
            };
            if *approximate {
                format!("{base} (approximate)")
            } else {
                base
            }
        }
        CompareStatus::Stopped => "Stopped: more than 100,000 differences".to_string(),
        CompareStatus::Failed(message) => message.clone(),
    }
}

/// F37.11's `Comparing... <p>%`: "the bytes consumed on both sides, times
/// 100, divided by `left size + right size`, rounded down" - `done.
/// saturating_mul(100) / total` is an integer division, which already
/// rounds down. `100` for the degenerate case of two empty files (so this
/// never divides by zero; in practice `Compare::open`'s own Q189 same-file
/// shortcut, or an instant `Done` with no bytes to read, means `Running` is
/// never actually observed for that case).
fn compare_percent(compare: &Compare, done: u64) -> u64 {
    let total = compare.left.len() + compare.right.len();
    done.saturating_mul(100)
        .checked_div(total)
        .unwrap_or(100)
        .min(100)
}

/// F37.4/F37.11's two pane headers, side by side in a top strip: each side's
/// full path, then `<size> bytes` in F1.5's format (`format_size`), in the
/// muted text colour. `id` keys the panel's own `egui::Id`, mirroring
/// `viewer_view::show_status_bar`'s own reasoning (two compare windows open
/// at once must never share one).
fn show_pane_headers(ui: &mut egui::Ui, id: u64, compare: &Compare, palette: &Palette) {
    egui::Panel::top(egui::Id::new(("compare_pane_headers", id))).show(ui, |ui| {
        ui.columns(2, |columns| {
            show_pane_header(
                &mut columns[0],
                &compare.left_path,
                compare.left.len(),
                palette,
            );
            show_pane_header(
                &mut columns[1],
                &compare.right_path,
                compare.right.len(),
                palette,
            );
        });
    });
}

/// One pane header (F37.11, code review + ux-review MAJOR fix round 1): the
/// `<size> bytes` text is a fixed-size label added first in a `right_to_left`
/// layout, so it always reserves its own width from the column's right edge
/// and is never pushed off; the full path is added last, in its own nested
/// `left_to_right` sub-layout (so it claims exactly the width left over,
/// rather than its own natural, possibly-wider, size) with `.truncate()`,
/// the same "fixed controls reserved first, one variable-length label last"
/// pattern `ops_strip.rs`'s own right-to-left row uses for the running job's
/// file name. Before this fix the two were one un-truncating `colored_label`
/// in a plain `ui.columns` cell, which *wrapped* a long path onto several
/// lines instead of eliding it (measured by the ux-reviewer growing the
/// whole header strip from 19px to 72px tall at the 640px minimum width,
/// with `<size> bytes` ending up mixed into the wrapped text). `.truncate()`
/// also gets egui's own hover tooltip for the full path for free whenever it
/// is actually elided (`egui::Label`'s `show_tooltip_when_elided`), the same
/// free behaviour `path_header_shown`'s own doc comment describes.
fn show_pane_header(ui: &mut egui::Ui, path: &Path, len: u64, palette: &Palette) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.colored_label(palette.muted_text, format!("{} bytes", format_size(len)));
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(path.display().to_string()).color(palette.muted_text),
                )
                .truncate(),
            );
        });
    });
}

/// F37.11's status bar, left to right: `Text`/`Hex`, [`state_text`], and the
/// key hints (`F2 Hex`/`F2 Text`, `N Next`, `P Prev`, `Esc Close`) in the
/// muted text colour - mirrors `viewer_view::show_status_bar`'s own shape
/// and `egui::Id` keying reasoning. The third F37.11 field (the scroll bar's
/// own position percent) is left out until T156 gives `Compare` a scroll
/// position to read it from (this module's own doc comment).
///
/// (ux-review MINOR fix round 1, a real bug): `Text`/`Hex` is a fixed-size
/// label drawn first, in the ordinary left-to-right flow, so it always keeps
/// its own space (the same role `ops_strip.rs`'s own running-job verb has) -
/// everything else is then laid out right-to-left: the four hints (added
/// first, in reverse reading order, so `Esc Close` ends up at the row's
/// right edge and `F2 Hex`/`F2 Text` ends up immediately after `Text`/`Hex`)
/// each reserve their own fixed width, and [`state_text`] (added last, in
/// its own nested `left_to_right` sub-layout, same reasoning as
/// [`show_pane_header`]'s path label) gets `.truncate()` and takes whatever
/// width is left between them, instead of pushing the hints off the row's
/// right edge entirely. Before this fix, a long state text (F37.9's
/// `Cannot read "<long path>": <reason>` in particular) sat in a
/// non-wrapping `ui.horizontal` with no width limit at all - the ux-reviewer
/// measured it growing to 1851px wide at a 640px window, cut off mid-glyph
/// with no ellipsis, with every hint (including the only "how do I close
/// this" hint, `Esc Close`) not painted at all. `.truncate()` also gets
/// egui's own hover tooltip for the full text for free whenever it is
/// actually elided, the same free behaviour [`show_pane_header`]'s own doc
/// comment describes.
fn show_status_bar(ui: &mut egui::Ui, id: u64, compare: &Compare, palette: &Palette) {
    egui::Panel::bottom(egui::Id::new(("compare_status_bar", id))).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(match compare.mode {
                ViewMode::Text => "Text",
                ViewMode::Hex => "Hex",
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.colored_label(palette.muted_text, "Esc Close");
                ui.colored_label(palette.muted_text, "P Prev");
                ui.colored_label(palette.muted_text, "N Next");
                ui.colored_label(
                    palette.muted_text,
                    match compare.mode {
                        ViewMode::Text => "F2 Hex",
                        ViewMode::Hex => "F2 Text",
                    },
                );
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(state_text(compare)).truncate());
                });
            });
        });
    });
}

/// The compare window's content area (placeholder until T156-T159): just
/// [`state_text`], centred, in the muted text colour, in place of the real
/// aligned rows a later task adds.
fn show_body(ui: &mut egui::Ui, compare: &Compare, palette: &Palette) {
    ui.centered_and_justified(|ui| {
        ui.colored_label(palette.muted_text, state_text(compare));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::PanelState;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn state_with_no_compares() -> AppState {
        let dir = std::env::temp_dir();
        let left = PanelState::open(dir.clone()).expect("open");
        let right = PanelState::open(dir).expect("open");
        AppState::new(left, right)
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 720.0),
            )),
            ..Default::default()
        }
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

    /// Every painted `egui::Shape::Text`, walking into `Shape::Vec` nesting
    /// like [`collect_texts`] - used by the header/status-bar truncation
    /// tests below, which need each one's own `galley.rows.len()`/`.elided`
    /// (`.job.text` alone, as `collect_texts` returns, cannot tell a
    /// one-row truncated galley apart from a multi-row wrapped one - they
    /// share the exact same, un-elided `job.text`) and `pos` (to check the
    /// painted extent stays inside the window).
    fn collect_text_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::epaint::TextShape> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
            match shape {
                egui::Shape::Text(text_shape) => out.push(text_shape.clone()),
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

    /// A `RawInput` at F37.3's own minimum compare-window size (640x360) -
    /// used by the truncation tests below, the narrowest width the real
    /// window (and so these labels) ever have to cope with.
    fn narrow_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 360.0),
            )),
            ..Default::default()
        }
    }

    fn render(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        input: egui::RawInput,
    ) -> Vec<String> {
        let mut out = ctx.run_ui(input, |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        out.textures_delta.clear();
        collect_texts(&out.shapes)
    }

    /// Opens a real `Compare` over two temp files with identical bytes -
    /// used by the tests below that need the job to actually finish.
    fn compare_over_identical_files(id: u64) -> (tempfile::TempDir, Compare) {
        let dir = tempfile::tempdir().expect("tempdir");
        let left = dir.path().join("left.txt");
        let right = dir.path().join("right.txt");
        std::fs::write(&left, b"hello").expect("write left");
        std::fs::write(&right, b"hello").expect("write right");
        let compare = Compare::open(id, left, right, Arc::new(|| {})).expect("open compare");
        (dir, compare)
    }

    /// Polls `state`'s one compare window (through a real render pass, so
    /// `Compare::poll` actually runs) until its status bar shows `want`, or
    /// panics after `timeout`.
    fn render_until_status_shows(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        want: &str,
        timeout: Duration,
    ) -> Vec<String> {
        let deadline = Instant::now() + timeout;
        loop {
            let texts = render(ctx, state, theme_sync, windowed_input());
            if texts.iter().any(|t| t == want) {
                return texts;
            }
            assert!(
                Instant::now() < deadline,
                "status never showed {want:?}, got {texts:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// F37.1/F37.11: one compare window over two identical files shows
    /// `Text` at once, and `Identical` once the (near-instant, tiny-file)
    /// background job finishes.
    #[test]
    fn identical_files_show_text_and_identical_after_the_job_finishes() {
        let mut state = state_with_no_compares();
        let (_dir, compare) = compare_over_identical_files(1);
        state.compares.push(compare);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(texts.iter().any(|t| t == "Text"), "got {texts:?}");

        let texts = render_until_status_shows(
            &ctx,
            &mut state,
            &mut theme_sync,
            "Identical",
            Duration::from_secs(2),
        );
        assert!(texts.iter().any(|t| t == "Text"), "got {texts:?}");
    }

    /// F37.10/F37.12: an F2 key event switches that compare window to Hex
    /// mode, and starts the Hex comparison (which, for identical files,
    /// reaches `Identical` once polled).
    #[test]
    fn f2_event_switches_to_hex_mode() {
        let mut state = state_with_no_compares();
        let (_dir, compare) = compare_over_identical_files(1);
        state.compares.push(compare);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // First frame: establish the window (and consume the one-shot focus
        // request) before the key event that matters.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(texts.iter().any(|t| t == "Hex"), "got {texts:?}");
        assert_eq!(state.compares[0].mode, ViewMode::Hex);
        assert!(
            state.compares[0].hex.is_some(),
            "F2 must start the Hex comparison (F37.12's lazy build)"
        );
    }

    /// F37.3/F37.1: Esc closes exactly the one compare window that consumed
    /// it, leaving a second open compare window untouched - mirroring
    /// `viewer_view`'s own `esc_removes_one_viewer_and_leaves_a_second_one`.
    #[test]
    fn esc_closes_one_compare_and_leaves_a_second() {
        let mut state = state_with_no_compares();
        let (_dir1, compare1) = compare_over_identical_files(1);
        let (_dir2, compare2) = compare_over_identical_files(2);
        state.compares.push(compare1);
        state.compares.push(compare2);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.compares.len(), 1, "exactly one compare must close");
        assert_eq!(state.compares[0].id, 2, "the second compare must survive");
    }

    /// F37.3: a simulated close-request (the native close button on
    /// `Immediate`/`Deferred`) closes only that one compare window too -
    /// under the headless `EmbeddedWindow` fallback there is no real close
    /// button to click, so this instead confirms the key-driven path above
    /// and the close-request path share the same `should_close` plumbing by
    /// exercising `AppState::close_compare` directly, the same call
    /// `show_windows` makes for either trigger.
    #[test]
    fn close_compare_removes_only_the_matching_id() {
        let mut state = state_with_no_compares();
        let (_dir1, compare1) = compare_over_identical_files(1);
        let (_dir2, compare2) = compare_over_identical_files(2);
        let (_dir3, compare3) = compare_over_identical_files(3);
        state.compares.push(compare1);
        state.compares.push(compare2);
        state.compares.push(compare3);

        state.close_compare(2);

        assert_eq!(
            state.compares.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![1, 3],
            "only the matching id closes, the others keep their order"
        );
    }

    /// F37.3: "Keys pressed in a compare window never reach" another one -
    /// an Esc queued before F2 closes the first compare window and, because
    /// both key events are consumed by it regardless (mirroring
    /// `viewer_view::esc_before_f2_closes_without_toggling_mode`), never lets
    /// the F2 leak through to toggle the second (surviving) window's mode.
    #[test]
    fn esc_before_f2_closes_without_toggling_the_survivors_mode() {
        let mut state = state_with_no_compares();
        let (_dir1, compare1) = compare_over_identical_files(1);
        let (_dir2, compare2) = compare_over_identical_files(2);
        state.compares.push(compare1);
        state.compares.push(compare2);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.compares.len(), 1, "exactly one compare must close");
        assert_eq!(state.compares[0].id, 2, "the second compare must survive");
        assert_eq!(
            state.compares[0].mode,
            ViewMode::Text,
            "F2 must not reach the surviving compare window either"
        );
    }

    /// F37.11/F37.4 (code review + ux-review MAJOR fix round 1): a path far
    /// too long to fit a 640px-wide header (F37.3's own minimum window
    /// width) must truncate to one row with an ellipsis, not wrap onto
    /// several - and the `<size> bytes` label next to it must stay fully
    /// visible, not get pushed off or swallowed into the wrapped text. Before
    /// the fix, the whole header was one non-truncating `colored_label` in a
    /// plain `ui.columns` cell, which wrapped instead (the ux-reviewer
    /// measured the header strip growing from 19px to 72px tall at this same
    /// width).
    #[test]
    fn a_long_path_header_truncates_to_one_row_with_the_size_still_visible() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&crate::theme::LIGHT);
        let long_path = PathBuf::from(format!(
            r"D:\{}\{}\{}\left.txt",
            "a".repeat(60),
            "b".repeat(60),
            "c".repeat(60)
        ));
        let len = 123_456u64;

        let mut out = ctx.run_ui(narrow_input(), |ui| {
            show_pane_header(ui, &long_path, len, &palette);
        });
        out.textures_delta.clear();

        let path_text = long_path.display().to_string();
        let shapes = collect_text_shapes(&out.shapes);
        let path_shape = shapes
            .iter()
            .find(|shape| shape.galley.job.text == path_text)
            .expect("the path label is painted");
        assert_eq!(
            path_shape.galley.rows.len(),
            1,
            "the path must stay a single row, not wrap onto a second one"
        );
        assert!(
            path_shape.galley.elided,
            "the path must be truncated with an ellipsis, not left to wrap or overflow"
        );

        let texts = collect_texts(&out.shapes);
        assert!(
            texts
                .iter()
                .any(|t| t == &format!("{} bytes", format_size(len))),
            "the size label must stay fully visible, got {texts:?}"
        );
    }

    /// F37.9/F37.11 (ux-review MINOR fix round 1, a real bug): a long status
    /// text (here, F37.9's read-error message with a long path in it) must
    /// truncate with an ellipsis and leave the key hints - `Esc Close` most
    /// of all, the only way shown to close the window - painted and inside
    /// the 640px-wide window, rather than growing past it and pushing every
    /// hint off-screen (the ux-reviewer measured the untruncated label
    /// growing to 1851px wide at this same width, with no hint painted at
    /// all).
    #[test]
    fn a_long_failed_status_truncates_and_keeps_the_hints_visible() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&crate::theme::LIGHT);
        let (_dir, mut compare) = compare_over_identical_files(1);
        let long_path = PathBuf::from(format!(
            r"D:\{}\{}\{}\right.bin",
            "a".repeat(60),
            "b".repeat(60),
            "c".repeat(60)
        ));
        let long_message = format!(
            "Cannot read \"{}\": The device is not ready.",
            long_path.display()
        );
        compare.text.status = CompareStatus::Failed(long_message.clone());

        let mut out = ctx.run_ui(narrow_input(), |ui| {
            show_status_bar(ui, 1, &compare, &palette);
        });
        out.textures_delta.clear();

        let texts = collect_texts(&out.shapes);
        assert!(
            texts.iter().any(|t| t == "Esc Close"),
            "the Esc Close hint must still be painted, got {texts:?}"
        );

        let shapes = collect_text_shapes(&out.shapes);
        let status_shape = shapes
            .iter()
            .find(|shape| shape.galley.job.text == long_message)
            .expect("the status text is painted");
        assert_eq!(
            status_shape.galley.rows.len(),
            1,
            "the status text must stay a single row"
        );
        assert!(
            status_shape.galley.elided,
            "the long status text must be truncated with an ellipsis"
        );

        // Every painted label, including the truncated status text and
        // every hint, must stay inside the 640px window - nothing is
        // allowed to overflow it (the whole point of truncating the status
        // text in the first place).
        let max_right = shapes
            .iter()
            .map(|shape| shape.pos.x + shape.galley.rect.right())
            .fold(0.0_f32, f32::max);
        assert!(
            max_right <= 640.0 + 1.0,
            "every label must stay within the 640px window, got max_right={max_right}"
        );
    }
}
