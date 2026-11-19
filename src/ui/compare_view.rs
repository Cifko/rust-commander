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
//! T155 built the F37.11 chrome around the content area - the two pane
//! headers (full path, then `<size> bytes`, in muted text) and the bottom
//! status bar (mode, the comparison's current state text, and the key
//! hints) - with the content area itself a placeholder showing that same
//! state text. [`state_text`] computes that shared state text from
//! [`crate::compare::CompareStatus`] (F37.11): `Comparing... <p>%` while
//! running, `Identical`, `<n> difference(s)` (with ` (approximate)` appended
//! per F37.8) once done, the F37.8 stop message, or the F37.9 read error.
//!
//! T156 (F37.4/F37.6/F37.10) replaces that placeholder with real Text-mode
//! rows: [`show_text_body`] splits the content area into the two panes plus
//! T152's shared scroll-bar strip, lays out paired rows from
//! `Compare::text.top` through [`crate::compare::text_rows`], paints the
//! F37.15 `diff_line`/`diff_filler` tints behind a difference's rows, and
//! shows `Comparing... <p>%` below the last computed row while the Text job
//! is still running. [`apply_compare_wheel`] and [`show_text_scrollbar`]
//! reuse T152's `ui/scroll.rs` helpers, mirroring `viewer_view.rs`'s own
//! wheel/scroll-bar wrappers. F37.11's third status-bar field, `<p>%`
//! ([`scroll_percent`]), is added now too, since it needs this same scroll
//! model. Hex mode (`ViewMode::Hex`) keeps T155's placeholder until T158.
//!
//! [`CompareAction`] movement/navigation actions are collected and consumed
//! here (so a later task's own key handling never double-reads the same
//! event) and applied through [`Compare::apply`] (moved here from this
//! module's own former `apply_compare_action`, T155) - `NextDiff`/`PrevDiff`
//! (T159) and `ScrollLeft`/`ScrollRight` (T158's Hex sideways scroll) are
//! still no-ops.
//!
//! T157 (F37.6/F37.7) adds character-level highlighting on top of a `Diff`
//! row's own text: [`line_galley_with_highlights`] turns
//! `crate::compare::refine::refine`'s own changed byte ranges for that row's
//! region (fetched or computed through [`ensure_region_refined`], which
//! fills `ModeState::refine_cache` the first time a region is drawn) into
//! `egui::text::LayoutJob` sections with `diff_char` as their own
//! `TextFormat::background` - baked straight into the returned `Galley`'s
//! row mesh by `epaint`'s own text layout, so painting it is no different
//! from painting any other galley ([`show_text_body`]'s existing
//! `content_painter.galley` calls, unchanged). A changed line terminator
//! shows as a trailing `¶` section, and a changed BOM as a leading `·` one,
//! both the same way.

use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use eframe::egui;

use crate::app::AppState;
use crate::compare::hex_rows::{self, Cell as HexCell, Highlight as HexHighlight, Side as HexSide};
use crate::compare::refine::{self, RefineCache};
use crate::compare::text_rows::{self, TextPos};
use crate::compare::{Compare, CompareAction, CompareStatus, ModeState};
use crate::format::format_size;
use crate::ui::keys::{consume_key_help_key, map_compare_key};
use crate::ui::palette::{diff_colors, Palette, ThemeSync, CONTROL_RADIUS};
use crate::ui::scroll::{self, ScrollBarAction, WheelMove};
use crate::viewer::hex::{offset_width, BYTES_PER_ROW};
use crate::viewer::source::FileSource;
use crate::viewer::text::{self, DisplayLine};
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

        // F44.2 (T220): plain F1 opens (or focuses) the Keyboard shortcuts
        // window, checked and consumed before `compare_key_actions`/
        // `map_compare_key` ever sees the event - mirrors `viewer_view::
        // show_one`'s own handling exactly (see its doc comment). Called
        // directly, not through `Command::ShowKeyHelp`'s normal dispatch, so
        // a modal dialog open in the main window does not block it; nothing
        // about this compare window (its mode, its position) is read or
        // changed either way.
        if consume_key_help_key(&child_ctx) {
            state.open_key_help();
        }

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
            compare.apply(action, repaint.clone());
        }

        // F37.10's mouse wheel (T156) - see `apply_compare_wheel`'s own doc
        // comment for the per-unit rule and the pass-0 guard (shared with
        // the viewer's own `apply_viewer_wheel`, via `ui/scroll.rs`).
        apply_compare_wheel(&child_ctx, ui, compare, repaint.clone());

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
            show_body(ui, compare, &palette, repaint.clone());
        } else {
            show_pane_headers(ui, id, compare, &palette);
            show_status_bar(ui, id, compare, &palette);
            egui::CentralPanel::default()
                .show(ui, |ui| show_body(ui, compare, &palette, repaint.clone()));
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

/// Reads this viewport's own `Event::MouseWheel` events (F37.10) and applies
/// each straight to `compare`, mirroring `viewer_view::apply_viewer_wheel`'s
/// own shape (and its own doc comment's reasoning) exactly - `CompareAction`
/// in place of `ViewerAction` and `Compare::apply` in place of
/// `Viewer::apply`. In `ViewMode::Text`, `compare.text.wheel_remainder` is
/// `Viewer::wheel_remainder`'s own counterpart, unchanged since T156.
///
/// In `ViewMode::Hex` (T158), there is no per-pane `ScrollArea` for a
/// Shift-held notch to fall through to (nor, since T142, F36 Finding 41,
/// does the single-file viewer's own Hex mode have one any more), so
/// [`scroll::shift_wheel_columns`] reads those events itself first, moving
/// `hex.h_offset` by F37.10's own per-unit rule; every remaining (non-Shift)
/// event then reaches a second `scroll::wheel_moves` call, moving `hex.top`
/// vertically exactly like Text mode does.
fn apply_compare_wheel(
    ctx: &egui::Context,
    ui: &egui::Ui,
    compare: &mut Compare,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    match compare.mode {
        ViewMode::Text => {
            let moves = scroll::wheel_moves(ctx, row_height, &mut compare.text.wheel_remainder);
            for mv in moves {
                apply_compare_wheel_move(compare, mv, repaint.clone());
            }
        }
        ViewMode::Hex => {
            // Code review MINOR, round 1: a sideways column is one glyph
            // *wide*, not one row *tall* - `glyph_width`, not `row_height`,
            // is `shift_wheel_columns`'s own `Point`-unit divisor (mirrors
            // the same lookup `show_hex_body` makes for its own rendering).
            let font_id = egui::TextStyle::Monospace.resolve(ui.style());
            let glyph_width = ui.fonts_mut(|f| f.glyph_width(&font_id, '0')).max(1.0);
            let columns = match compare.hex.as_mut() {
                Some(hex) => {
                    scroll::shift_wheel_columns(ctx, glyph_width, &mut hex.h_wheel_remainder)
                }
                None => 0,
            };
            if columns != 0 {
                compare.apply_hex_scroll_delta(columns);
            }
            let moves = match compare.hex.as_mut() {
                Some(hex) => scroll::wheel_moves(ctx, row_height, &mut hex.wheel_remainder),
                None => Vec::new(),
            };
            for mv in moves {
                apply_compare_wheel_move(compare, mv, repaint.clone());
            }
        }
    }
}

/// One [`WheelMove`] applied to `compare`, regardless of mode - factored out
/// of [`apply_compare_wheel`] so both its `ViewMode::Text` and
/// `ViewMode::Hex` branches share it.
fn apply_compare_wheel_move(
    compare: &mut Compare,
    mv: WheelMove,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    match mv {
        WheelMove::Lines(steps) => apply_compare_wheel_steps(
            compare,
            steps,
            CompareAction::LineUp,
            CompareAction::LineDown,
            repaint,
        ),
        WheelMove::Pages(steps) => apply_compare_wheel_steps(
            compare,
            steps,
            CompareAction::PageUp,
            CompareAction::PageDown,
            repaint,
        ),
    }
}

/// Applies `up` (`steps > 0`) or `down` that many times, mirroring
/// `viewer_view::apply_wheel_steps`.
fn apply_compare_wheel_steps(
    compare: &mut Compare,
    steps: i64,
    up: CompareAction,
    down: CompareAction,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let action = if steps > 0 { up } else { down };
    for _ in 0..steps.unsigned_abs() {
        compare.apply(action, repaint.clone());
    }
}

/// The `ModeState` of `compare`'s *currently shown* mode - `None` only for
/// the pathological case of `compare.mode == ViewMode::Hex` with
/// `compare.hex` still `None`, which `Compare::apply`'s own `ToggleMode`
/// handling never leaves behind (it always calls `ensure_hex` in the same
/// step that switches to `Hex`).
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
///
/// F37.13 (T159): once `N`/`P` has set [`Compare::current_diff`],
/// `Difference <i> of <n>` takes the place of `1 difference`/`<n>
/// differences` - including while still `Running` ("Only differences
/// already found count while the comparison is still running", this task's
/// own text: `n` is always `state.alignment.diff_indices().len()` as it
/// stands *this frame*, so it can only grow as more arrive, never shrink
/// out from under an index `current_diff` already recorded, `Compare::
/// apply_next_diff`/`apply_prev_diff`'s own doc comments). `Stopped`/
/// `Failed` still always win outright ("In place of these it shows the
/// F37.8 stop message or the F37.9 read error", F37.11 - not merely "in
/// place of the plain count").
fn mode_state_text(compare: &Compare, state: &ModeState) -> String {
    match &state.status {
        CompareStatus::Running { done } => match compare.current_diff() {
            Some(index) => difference_count_text(state, index, false),
            None => format!("Comparing... {}%", compare_percent(compare, *done)),
        },
        CompareStatus::Identical => "Identical".to_string(),
        CompareStatus::Differences { approximate } => match compare.current_diff() {
            Some(index) => difference_count_text(state, index, *approximate),
            None => {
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
        },
        CompareStatus::Stopped => "Stopped: more than 100,000 differences".to_string(),
        CompareStatus::Failed(message) => message.clone(),
    }
}

/// F37.13's `Difference <i> of <n>` (1-based `i`), for [`mode_state_text`]'s
/// `Running`/`Differences` arms - `index` is [`Compare::current_diff`]'s own
/// 0-based position within `state.alignment.diff_indices()`, kept valid by
/// `Compare::apply_next_diff`/`apply_prev_diff`/`Compare::apply`'s own
/// clearing rule (every action other than `N`/`P` clears `current_diff`
/// before it can go stale against a different mode's, or a since-shrunk,
/// `Alignment`).
fn difference_count_text(state: &ModeState, index: usize, approximate: bool) -> String {
    let n = state.alignment.diff_indices().len();
    let base = format!("Difference {} of {}", index + 1, n);
    if approximate {
        format!("{base} (approximate)")
    } else {
        base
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
///
/// *Changed (ux-review MINOR, T156 fix round 1):* the two headers now share
/// [`split_compare_rects`]'s own pane rects - the exact same ones
/// [`show_text_body`]'s content area uses - via `ui.scope_builder` with each
/// one's `max_rect` set directly, rather than `ui.columns(2, ..)`. `columns`
/// splits the panel's *own* full width (which also still has to make room
/// for the scroll-bar strip, plus `columns`' own inter-column spacing) on
/// its own terms, so it drifted from the content area's real pane
/// boundaries by a few px either way (measured: the left header's size label
/// crossing the separator by 1.5px, the right header's content starting
/// 7.5-10px right of the real right pane) - sharing one function for both
/// removes the drift by construction instead of needing the two to agree by
/// coincidence.
///
/// *Changed by T156 fix round 2 (ux-review MAJOR - the same "two panes read
/// as one run" bug as fix round 1's item 3, just relocated to the header
/// row):* each header's own `max_rect` is now `left_rect`/`right_rect`
/// shrunk by [`PANE_TEXT_PADDING`], the same inset the body's own text gets,
/// instead of the raw pane rects - without it the left header's size label
/// ended at the pane boundary (x=594.5) with the right header's path
/// starting right next to it (x=595.5), a 1px gap reading as one
/// continuous string (`"3,903 bytesC:\Users\...\right.txt"` in the
/// ux-reviewer's own screenshot). The header's path text itself was about
/// 2px to the *right* of where the body's own text column starts, not to
/// the left as an earlier version of this comment claimed - the header's
/// own nested-layout item-spacing gap (8px) happened to exceed the
/// still-missing padding by only 2px at the time - still far too close
/// given the visuals above; with the padding now applied to both, the two
/// line up properly (the pane-header text's own test has the exact,
/// now-tightened bound). Also adds the same 1-px separator the body has at
/// the pane boundary - the header row had no visual break there at all
/// before this fix.
fn show_pane_headers(ui: &mut egui::Ui, id: u64, compare: &Compare, palette: &Palette) {
    egui::Panel::top(egui::Id::new(("compare_pane_headers", id))).show(ui, |ui| {
        let (left_rect, right_rect, _bar_rect) = split_compare_rects(ui);
        let left_text_rect = left_rect.shrink2(egui::vec2(PANE_TEXT_PADDING, 0.0));
        let right_text_rect = right_rect.shrink2(egui::vec2(PANE_TEXT_PADDING, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(left_text_rect), |ui| {
            show_pane_header(ui, &compare.left_path, compare.left.len(), palette);
        });
        ui.scope_builder(egui::UiBuilder::new().max_rect(right_text_rect), |ui| {
            show_pane_header(ui, &compare.right_path, compare.right.len(), palette);
        });
        let sep_x = left_rect.right();
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(sep_x, left_rect.top()),
                egui::pos2(sep_x + 1.0, left_rect.bottom()),
            ),
            0.0,
            palette.border,
        );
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
/// key hints (`F2: Hex · Esc: close`/`F2: Text · Esc: close`, `P: prev · N:
/// next`) in the muted text colour - mirrors `viewer_view::show_status_bar`'s
/// own shape and `egui::Id` keying reasoning. The third F37.11 field (the
/// scroll bar's own position percent) is left out until T156 gives `Compare`
/// a scroll position to read it from (this module's own doc comment).
///
/// *Changed by T162 (F37, Finding 52):* the four separate old-style labels
/// (`F2 Hex`/`F2 Text`, `N Next`, `P Prev`, `Esc Close`) are now the app's own
/// `Key: action · Key: action` format, in the same two hints T136 already
/// established for the viewer's identical mode-toggle/close pair
/// (`viewer_view::show_status_bar`'s hint, verbatim) plus one more for
/// Prev/Next in the same style.
///
/// (ux-review MINOR fix round 1, a real bug): `Text`/`Hex` is a fixed-size
/// label drawn first, in the ordinary left-to-right flow, so it always keeps
/// its own space (the same role `ops_strip.rs`'s own running-job verb has) -
/// everything else is then laid out right-to-left: the two hints (added
/// first, in reverse reading order, so the mode-toggle/close hint ends up at
/// the row's right edge - the same position `viewer_view::show_status_bar`
/// pins its own identical hint to - and the Prev/Next hint ends up
/// immediately left of the mode-toggle/close hint (after the `<p>%` field))
/// each reserve their own fixed width, and
/// [`state_text`] (added last, in its own nested `left_to_right` sub-layout,
/// same reasoning as [`show_pane_header`]'s path label) gets `.truncate()`
/// and takes whatever width is left between them, instead of pushing the
/// hints off the row's right edge entirely. Before this fix, a long state
/// text (F37.9's `Cannot read "<long path>": <reason>` in particular) sat in
/// a non-wrapping `ui.horizontal` with no width limit at all - the
/// ux-reviewer measured it growing to 1851px wide at a 640px window, cut off
/// mid-glyph with no ellipsis, with every hint (including the only "how do I
/// close this" hint, now folded into the mode-toggle hint) not painted at
/// all. `.truncate()` also gets egui's own hover tooltip for the full text
/// for free whenever it is actually elided, the same free behaviour
/// [`show_pane_header`]'s own doc comment describes.
///
/// T156 adds F37.11's third field, `<p>%` ([`scroll_percent`]), between the
/// state text and the hints - left out of T155's own placeholder version
/// since it needed the scroll/view model this task adds. Drawn in
/// `palette.muted_text`, like the hints right after it (ux-review, T156 fix
/// round 1, optional): visually separates the scroll-bar's own position
/// percent from the comparison progress percent inside [`state_text`]'s own
/// `Comparing... <p>%`, so the two don't read as a confusing, unlabelled
/// pair of numbers in the same colour.
fn show_status_bar(ui: &mut egui::Ui, id: u64, compare: &Compare, palette: &Palette) {
    egui::Panel::bottom(egui::Id::new(("compare_status_bar", id))).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(match compare.mode {
                ViewMode::Text => "Text",
                ViewMode::Hex => "Hex",
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.colored_label(
                    palette.muted_text,
                    match compare.mode {
                        ViewMode::Text => "F2: Hex · Esc: close",
                        ViewMode::Hex => "F2: Text · Esc: close",
                    },
                );
                ui.colored_label(palette.muted_text, "P: prev · N: next");
                ui.colored_label(palette.muted_text, format!("{}%", scroll_percent(compare)));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(state_text(compare)).truncate());
                });
            });
        });
    });
}

/// F37.11's `<p>%`: "F36.11's position rule applied to the scroll bar's
/// measure in F37.10" - `weight_of(layout.page_end) * 100 / total_weight`,
/// rounded down (an integer division), or 100 once `layout.end_visible` or
/// the alignment is empty (F36.11's own rule, mirroring
/// `viewer_view::status_percent`). In `ViewMode::Hex` (T158), the same rule
/// applied to rows instead: `(top_row + page_rows) * 100 / rows`.
fn scroll_percent(compare: &Compare) -> u64 {
    match compare.mode {
        ViewMode::Text => {
            let total = compare.text.alignment.total_weight();
            if total == 0 || compare.text.layout.end_visible {
                return 100;
            }
            let page_end_weight =
                text_rows::weight_of(compare.text.layout.page_end, &compare.text.alignment);
            (page_end_weight.saturating_mul(100) / total).min(100)
        }
        ViewMode::Hex => {
            let Some(hex) = compare.hex.as_ref() else {
                return 0;
            };
            let total = hex.alignment.total_weight();
            let rows = hex_rows::row_count(total);
            if rows == 0 || hex.layout.end_visible {
                return 100;
            }
            let page_end_row = hex.layout.page_end.at / BYTES_PER_ROW;
            (page_end_row.saturating_mul(100) / rows).min(100)
        }
    }
}

/// The compare window's content area: real rows in both modes (T156's
/// [`show_text_body`], T158's [`show_hex_body`]).
fn show_body(
    ui: &mut egui::Ui,
    compare: &mut Compare,
    palette: &Palette,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    match compare.mode {
        ViewMode::Text => show_text_body(ui, compare, palette, repaint),
        ViewMode::Hex => show_hex_body(ui, compare, palette, repaint),
    }
}

/// Splits the content area into the two panes (F37.4: "each half of the
/// width, separated by a 1-px vertical line"), with [`crate::ui::scroll`]'s
/// shared scroll-bar strip reserved on the right - mirrors
/// `viewer_view::split_content_and_scrollbar`, doubled.
fn split_compare_rects(ui: &mut egui::Ui) -> (egui::Rect, egui::Rect, egui::Rect) {
    let full_rect = ui.available_rect_before_wrap();
    let bar_width = ui.spacing().scroll.bar_width.max(1.0);
    let content_rect = egui::Rect::from_min_max(
        full_rect.min,
        egui::pos2(
            (full_rect.max.x - bar_width).max(full_rect.min.x),
            full_rect.max.y,
        ),
    );
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(content_rect.right(), full_rect.min.y),
        full_rect.max,
    );
    let half_width = ((content_rect.width() - 1.0) / 2.0).max(0.0);
    let left_rect = egui::Rect::from_min_size(
        content_rect.min,
        egui::vec2(half_width, content_rect.height()),
    );
    let right_rect = egui::Rect::from_min_max(
        egui::pos2(left_rect.right() + 1.0, content_rect.top()),
        content_rect.max,
    );
    (left_rect, right_rect, bar_rect)
}

/// Which side's own [`FileSource`] a render-time read failed on - needed so
/// the F37.9 error message names the right path, since a render read (unlike
/// the worker's own `TaggedReader`, `compare/worker.rs`) has no path of its
/// own attached to the plain [`io::Error`] it returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadSide {
    Left,
    Right,
}

/// One laid-out row: both sides' own painted position and [`egui::Galley`]
/// (`None` for the filler side of a difference with unequal line counts,
/// F37.6), whether it is a [`crate::compare::diff::RegionKind::Diff`] row
/// (for the background tint), and its own height (the taller of its two
/// sides, F37.6: "A row is as tall as the taller of its two wrapped sides").
struct PairedRow {
    y: f32,
    height: f32,
    is_diff: bool,
    left: Option<(egui::Pos2, Arc<egui::Galley>)>,
    right: Option<(egui::Pos2, Arc<egui::Galley>)>,
}

/// One [`layout_compare_page`] pass's own result, mirroring
/// `viewer_view::TextPage`: every row it laid out, `page_end` (the row right
/// after the last one fully shown - [`ModeState::note_layout`]'s own
/// `page_end`), `end_visible` (F37.10's "the end of the compared part"), and
/// `bottom_y` (the backward-correction loop's own signal, same reason as
/// `viewer_view::TextPage::bottom_y`).
struct ComparePage {
    rows: Vec<PairedRow>,
    page_end: TextPos,
    end_visible: bool,
    bottom_y: f32,
}

/// Reads and decodes one [`DisplayLine`] into a laid-out [`egui::Galley`],
/// wrapped to `wrap_width` (F37.6: "Lines wrap to the pane's width").
fn line_galley(
    src: &mut FileSource,
    line: DisplayLine,
    font_id: &egui::FontId,
    text_color: egui::Color32,
    wrap_width: f32,
    painter: &egui::Painter,
) -> io::Result<Arc<egui::Galley>> {
    let bytes = src.read(line.start, (line.content_end - line.start) as usize)?;
    let text = text::decode_line(&bytes, line.start == 0);
    Ok(painter.layout(text, font_id.clone(), text_color, wrap_width))
}

/// [`line_galley`]'s own character-highlighted counterpart (F37.6/F37.7,
/// T157), used for a `Diff` row's own lines only (an `Equal` row has
/// nothing to highlight and keeps using plain [`line_galley`]). On top of
/// the same decode (`text::decode_line_mapped`), `changed` - that side's
/// own changed byte ranges from [`crate::compare::refine::refine`], already
/// in absolute file-offset terms, the same ones `line.start` is - becomes
/// one `egui::text::LayoutJob` section per contiguous run of changed/
/// unchanged characters, with `params.diff_char_bg` as that section's own
/// `TextFormat::background`. `epaint`'s own text layout bakes a section's
/// background straight into the returned `Galley`'s row mesh at layout
/// time, so painting it is no different from painting any other galley -
/// no separate highlight-rectangle painting of this module's own needed.
///
/// A changed terminator (the line's own LF/CRLF, `[line.content_end, line.
/// next)` - absent, `content_end == next`, for a hard split or a final line
/// with no trailing LF) is shown as `¶` appended after the text; a changed
/// BOM (`line.start == 0` and `decode_line_mapped`'s own hidden-BOM span,
/// `CharSpan { chars: 0..0, .. }`, F36.6) is shown as `·` prepended before
/// it - both on `diff_char_bg` too (F37.6/F37.7).
fn line_galley_with_highlights(
    src: &mut FileSource,
    line: DisplayLine,
    params: &PageLayoutParams<'_>,
    wrap_width: f32,
    changed: &[Range<u64>],
) -> io::Result<Arc<egui::Galley>> {
    let bytes = src.read(line.start, (line.content_end - line.start) as usize)?;
    let (text, spans) = text::decode_line_mapped(&bytes, line.start == 0);
    let char_bytes = char_byte_offsets(&text);

    let changed_format = egui::text::TextFormat {
        font_id: params.font_id.clone(),
        color: params.text_color,
        background: params.diff_char_bg,
        // ux-review MINOR: `TextFormat`'s own default `expand_bg` (1.0) grows
        // the background rect by 1px on every side, past the glyph cell's
        // own height - two adjacent differing rows' highlights then overlap
        // by 2px and visually merge into one tall column. 0.0 keeps the
        // highlight flush with the row's own tint instead.
        expand_bg: 0.0,
        ..Default::default()
    };
    let plain_format = egui::text::TextFormat {
        font_id: params.font_id.clone(),
        color: params.text_color,
        ..Default::default()
    };

    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width: wrap_width,
            ..Default::default()
        },
        ..Default::default()
    };

    if let Some(bom_span) = spans.first().filter(|s| s.chars.is_empty()) {
        let bom_range =
            line.start + bom_span.bytes.start as u64..line.start + bom_span.bytes.end as u64;
        if ranges_overlap_any(changed, &bom_range) {
            job.append("\u{B7}", 0.0, changed_format.clone());
        }
    }

    for span in &spans {
        if span.chars.is_empty() {
            continue; // The hidden BOM span, already handled above.
        }
        let abs = line.start + span.bytes.start as u64..line.start + span.bytes.end as u64;
        let format = if ranges_overlap_any(changed, &abs) {
            changed_format.clone()
        } else {
            plain_format.clone()
        };
        let slice = &text[char_bytes[span.chars.start]..char_bytes[span.chars.end]];
        job.append(slice, 0.0, format);
    }

    if line.next > line.content_end && ranges_overlap_any(changed, &(line.content_end..line.next)) {
        job.append("\u{B6}", 0.0, changed_format);
    }

    if job.sections.is_empty() {
        // An empty line with nothing changed at all: `LayoutJob::append` is
        // never called above, but `painter.layout_job` expects at least one
        // section covering the (here, empty) text.
        job.append("", 0.0, plain_format);
    }

    Ok(params.painter.layout_job(job))
}

/// Whether any of `ranges` overlaps `target` - [`line_galley_with_highlights`]'s
/// own "is this byte range part of the change" test. `ranges` is always
/// [`crate::compare::refine::refine`]'s own output, sorted by `start` and
/// non-overlapping (one range per edit op, each strictly after the last -
/// code review MINOR, T157 fix round 1), so the one range that could
/// possibly overlap `target`, if any, is found by binary search rather than
/// a linear scan of up to 1024 bytes' worth of ranges per character.
fn ranges_overlap_any(ranges: &[Range<u64>], target: &Range<u64>) -> bool {
    let idx = ranges.partition_point(|r| r.end <= target.start);
    ranges.get(idx).is_some_and(|r| r.start < target.end)
}

/// Every char boundary's own byte offset in `text`, plus `text.len()` at
/// the end - `offsets[k]` is the byte offset of char `k`, so a
/// [`text::CharSpan`]'s own `chars` range (a *char*-position range) can be
/// turned into a byte range into `text` with `offsets[span.chars.start]..
/// offsets[span.chars.end]`.
fn char_byte_offsets(text: &str) -> Vec<usize> {
    let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    offsets
}

/// Ensures `cache` has an entry for `Diff` region `region_idx` (F37.7,
/// T157): computes it via [`refine::refine`] from `left_range`/
/// `right_range`'s own raw bytes if not already cached. Skips the read
/// entirely (reporting `None`, same as `refine` itself would) whenever
/// either range is already over [`refine::REFINE_MAX_BYTES`], since
/// reading up to that many bytes just to immediately discard them would be
/// wasted work on every one of a region's own rows.
fn ensure_region_refined(
    left_src: &mut FileSource,
    right_src: &mut FileSource,
    region_idx: usize,
    left_range: Range<u64>,
    right_range: Range<u64>,
    cache: &mut RefineCache,
) -> Result<(), (ReadSide, io::Error)> {
    if cache.get(region_idx).is_some() {
        return Ok(());
    }
    let left_len = left_range.end - left_range.start;
    let right_len = right_range.end - right_range.start;
    let refined = if left_len > refine::REFINE_MAX_BYTES as u64
        || right_len > refine::REFINE_MAX_BYTES as u64
    {
        None
    } else {
        let left_bytes = left_src
            .read(left_range.start, left_len as usize)
            .map_err(|e| (ReadSide::Left, e))?;
        let right_bytes = right_src
            .read(right_range.start, right_len as usize)
            .map_err(|e| (ReadSide::Right, e))?;
        refine::refine(
            &left_bytes,
            left_range.start,
            &right_bytes,
            right_range.start,
        )
    };
    cache.insert(region_idx, refined);
    Ok(())
}

/// Horizontal padding, in points, between each pane's own *text* and the
/// 1-px separator/the pane's own outer edge (F37.4, ux-review MAJOR, T156
/// fix round 1) - shrinks the rect [`line_galley`]'s own wrap width and
/// painted position use, but *not* [`show_text_body`]'s own diff-line/
/// filler background tints or the separator itself, which still span the
/// full pane rect edge to edge (ux-review's own fix 6: "keep the FULL pane
/// rect for the tints"). Without this, the left pane's text ran right up
/// against the 1-px separator (measured ending at x=595.0, with the right
/// pane's text starting at x=596.5 - a 1.5px gap, next to invisible against
/// a diff-tinted row), reading as one continuous line across the window.
const PANE_TEXT_PADDING: f32 = 6.0;

/// [`layout_compare_page`]'s own parameters, bundled into one struct
/// (clippy `too_many_arguments`, T156 fix round 1) - the pane rects, how
/// much vertical space to reserve at the bottom for `Comparing... <p>%`
/// while the job is `Running` (`layout_compare_page`'s own doc comment), and
/// the font/colour/painter every row's galley is laid out and measured
/// with. `diff_char_bg` (T157) is `diff_colors`'s own `char` tint, read only
/// by [`line_galley_with_highlights`].
#[derive(Clone, Copy)]
struct PageLayoutParams<'a> {
    left_rect: egui::Rect,
    right_rect: egui::Rect,
    bottom_reserve: f32,
    font_id: &'a egui::FontId,
    text_color: egui::Color32,
    diff_char_bg: egui::Color32,
    painter: &'a egui::Painter,
}

/// One pass of [`show_text_body`]'s own layout loop, laying out paired rows
/// from `top` down to `bottom_reserve` above the bottom of `left_rect`/
/// `right_rect` - mirrors `viewer_view::layout_text_page`, doubled:
/// [`text_rows::left_line`]/[`text_rows::right_line`] (not the combined
/// [`text_rows::row_lines`] - code review, T156 fix round 1: calling each
/// side separately is what lets a read failure be tagged with the *right*
/// [`ReadSide`], rather than blaming every failure on the left side
/// regardless of which one actually failed) in place of `text::line_at`
/// directly, and a row stops the page exactly when *either* side's own
/// galley would not fully fit (both sides are always laid out together,
/// F37.4's synced-scrolling guarantee). The very first row is still drawn,
/// clipped, even if it alone is taller than the area (F37.6, mirroring
/// F36.6), and counts as 1.
///
/// `bottom_reserve` (ux-review + code review MAJOR, T156 fix round 1: both
/// reviewers converged on the same bug) is extra vertical space the caller
/// reserves at the very bottom - one full, un-wrapped row height, whenever
/// the Text job is still `Running` - so `Comparing... <p>%` always has a
/// full row to render in later, rather than being drawn into whatever
/// sliver of a partially-used last row happened to be left over (measured:
/// clipped mid-glyph, 2px short at 1200px width, more at 640px) or, once the
/// backward-correction loop (`show_text_body`) had already filled the page
/// completely, not fitting at all.
fn layout_compare_page(
    compare: &mut Compare,
    top: TextPos,
    params: &PageLayoutParams<'_>,
) -> (ComparePage, Option<(ReadSide, io::Error)>) {
    let PageLayoutParams {
        left_rect,
        right_rect,
        bottom_reserve,
        font_id,
        text_color,
        painter,
        ..
    } = *params;
    let left_text_rect = left_rect.shrink2(egui::vec2(PANE_TEXT_PADDING, 0.0));
    let right_text_rect = right_rect.shrink2(egui::vec2(PANE_TEXT_PADDING, 0.0));

    let mut rows: Vec<PairedRow> = Vec::new();
    let mut y = left_rect.top();
    let mut pos = top;
    let mut page_end = top;
    let mut end_visible = false;
    let mut read_error: Option<(ReadSide, io::Error)> = None;
    let bottom_limit = left_rect.bottom().min(right_rect.bottom()) - bottom_reserve;

    loop {
        let left_line = match text_rows::left_line(pos, &compare.text.alignment, &mut compare.left)
        {
            Ok(v) => v,
            Err(e) => {
                read_error = Some((ReadSide::Left, e));
                break;
            }
        };
        let right_line =
            match text_rows::right_line(pos, &compare.text.alignment, &mut compare.right) {
                Ok(v) => v,
                Err(e) => {
                    read_error = Some((ReadSide::Right, e));
                    break;
                }
            };
        if left_line.is_none() && right_line.is_none() {
            // Nothing at all at `pos` - only reachable here on the very
            // first iteration (an empty alignment, F37.14's two-empty-files
            // case); `next_row`'s own `None` is what ends every later
            // iteration instead (below).
            end_visible = true;
            break;
        }
        let is_diff = matches!(
            compare.text.alignment.regions().get(pos.region),
            Some(r) if matches!(r.kind, crate::compare::diff::RegionKind::Diff { .. })
        );

        // F37.7/T157: a `Diff` row's own character-level highlighting -
        // that region's changed byte ranges on each side, fetched (or
        // computed and cached) once per region rather than once per row.
        // Borrowed, not cloned (code review MINOR, T157 fix round 1):
        // `compare.text.refine_cache` and `compare.left`/`compare.right` are
        // disjoint fields of `Compare`, so the borrow checker lets this
        // slice - tied to `compare.text.refine_cache`'s own borrow - stay
        // alive across the `&mut compare.left`/`&mut compare.right` calls
        // below that actually use it.
        let (left_changed, right_changed): (&[Range<u64>], &[Range<u64>]) = if is_diff {
            let (left_range, right_range) = {
                let region = &compare.text.alignment.regions()[pos.region];
                (region.left.clone(), region.right.clone())
            };
            if let Err(e) = ensure_region_refined(
                &mut compare.left,
                &mut compare.right,
                pos.region,
                left_range,
                right_range,
                &mut compare.text.refine_cache,
            ) {
                read_error = Some(e);
                break;
            }
            match compare.text.refine_cache.get(pos.region) {
                Some(Some((l, r))) => (l.as_slice(), r.as_slice()),
                _ => (&[], &[]),
            }
        } else {
            (&[], &[])
        };

        let left_galley = match left_line {
            Some(line) => {
                let result = if is_diff {
                    line_galley_with_highlights(
                        &mut compare.left,
                        line,
                        params,
                        left_text_rect.width(),
                        left_changed,
                    )
                } else {
                    line_galley(
                        &mut compare.left,
                        line,
                        font_id,
                        text_color,
                        left_text_rect.width(),
                        painter,
                    )
                };
                match result {
                    Ok(g) => Some(g),
                    Err(e) => {
                        read_error = Some((ReadSide::Left, e));
                        break;
                    }
                }
            }
            None => None,
        };
        let right_galley = match right_line {
            Some(line) => {
                let result = if is_diff {
                    line_galley_with_highlights(
                        &mut compare.right,
                        line,
                        params,
                        right_text_rect.width(),
                        right_changed,
                    )
                } else {
                    line_galley(
                        &mut compare.right,
                        line,
                        font_id,
                        text_color,
                        right_text_rect.width(),
                        painter,
                    )
                };
                match result {
                    Ok(g) => Some(g),
                    Err(e) => {
                        read_error = Some((ReadSide::Right, e));
                        break;
                    }
                }
            }
            None => None,
        };

        let row_height = left_galley
            .as_ref()
            .map(|g| g.size().y)
            .unwrap_or(0.0)
            .max(right_galley.as_ref().map(|g| g.size().y).unwrap_or(0.0));
        let fits = y + row_height <= bottom_limit;
        if !rows.is_empty() && !fits {
            break;
        }

        rows.push(PairedRow {
            y,
            height: row_height,
            is_diff,
            left: left_galley.map(|g| (egui::pos2(left_text_rect.left(), y), g)),
            right: right_galley.map(|g| (egui::pos2(right_text_rect.left(), y), g)),
        });
        y += row_height;

        let next = match text_rows::next_row(pos, &compare.text.alignment, &mut compare.left) {
            Ok(n) => n,
            Err(e) => {
                read_error = Some((ReadSide::Left, e));
                break;
            }
        };
        match next {
            Some(n) => {
                page_end = n;
                pos = n;
            }
            None => {
                page_end = pos;
                end_visible = true;
                break;
            }
        }
        if !fits {
            break;
        }
    }

    (
        ComparePage {
            rows,
            page_end,
            end_visible,
            bottom_y: y,
        },
        read_error,
    )
}

/// Text mode's content (F37.4/F37.6, T156): from `compare.text.top`, lays
/// out and paints paired rows ([`layout_compare_page`]) into the two panes,
/// with the F37.4 1-px separator between them and the F37.15 `diff_line`/
/// `diff_filler` backgrounds behind a difference's rows, then feeds what it
/// measured back through [`ModeState::note_layout`] and draws the shared
/// scroll bar ([`show_text_scrollbar`], T152) in the strip on the right -
/// mirrors `viewer_view::show_text_content`'s own shape, including its T132
/// fix round 2 backward-correction loop (same reason: a wheel/key burst or a
/// resize near the end could otherwise leave a short page).
fn show_text_body(
    ui: &mut egui::Ui,
    compare: &mut Compare,
    palette: &Palette,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let (left_rect, right_rect, bar_rect) = split_compare_rects(ui);
    let colors = diff_colors(palette);

    // F37.15: "The pane background is `list_background`."
    ui.painter()
        .rect_filled(left_rect, 0.0, palette.list_background);
    ui.painter()
        .rect_filled(right_rect, 0.0, palette.list_background);
    // F37.4's 1-px separator, in `palette.border`.
    let sep_x = left_rect.right();
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(sep_x, left_rect.top()),
            egui::pos2(sep_x + 1.0, left_rect.bottom()),
        ),
        0.0,
        palette.border,
    );

    let font_id = egui::TextStyle::Monospace.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let painter = ui.painter().clone();

    // ux-review + code review MAJOR (T156 fix round 1): reserve one full,
    // un-wrapped row height at the bottom whenever the Text job is still
    // `Running`, so `Comparing... <p>%` (drawn below, only once `page.
    // end_visible`) always has a full row to render in - never a short,
    // clipped sliver of whatever space happened to be left over.
    let running = matches!(compare.text.status, CompareStatus::Running { .. });
    let single_line_height = ui.text_style_height(&egui::TextStyle::Monospace).max(1.0);
    let bottom_reserve = if running { single_line_height } else { 0.0 };
    let params = PageLayoutParams {
        left_rect,
        right_rect,
        bottom_reserve,
        font_id: &font_id,
        text_color,
        diff_char_bg: colors.char,
        painter: &painter,
    };

    let mut top = compare.text.top;
    let (mut page, mut read_error) = layout_compare_page(compare, top, &params);

    let bottom_limit = left_rect.bottom().min(right_rect.bottom()) - bottom_reserve;
    while read_error.is_none()
        && page.end_visible
        && top != (TextPos { region: 0, at: 0 })
        && page.bottom_y < bottom_limit - 0.5
    {
        let new_top = match text_rows::prev_row(top, &compare.text.alignment, &mut compare.left) {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(e) => {
                read_error = Some((ReadSide::Left, e));
                break;
            }
        };
        if new_top == top {
            break;
        }
        let (new_page, err) = layout_compare_page(compare, new_top, &params);
        if err.is_some() {
            read_error = err;
            break;
        }
        if !new_page.end_visible {
            break;
        }
        top = new_top;
        page = new_page;
    }
    compare.text.top = top;

    if let Some((side, e)) = &read_error {
        let path = match side {
            ReadSide::Left => &compare.left_path,
            ReadSide::Right => &compare.right_path,
        };
        compare.text.error = Some(format!("Cannot read \"{}\": {e}", path.display()));
        compare.text.action_error_pending = false;
    } else if !compare.text.action_error_pending {
        compare.text.error = None;
    }

    let previous_layout = compare.text.layout;
    let page_rows = page.rows.len().max(1);
    compare
        .text
        .note_layout(page_rows, page.page_end, page.end_visible);
    if compare.text.layout != previous_layout {
        ui.ctx().request_repaint();
    }

    if let Some(message) = compare.text.error.clone() {
        // T156 fix round 2 (code review MINOR): offset by `PANE_TEXT_
        // PADDING` on the X axis, same as every row's own text, rather than
        // the pane's raw edge - consistent with where real content starts.
        ui.painter()
            .with_clip_rect(left_rect.union(right_rect))
            .text(
                egui::pos2(left_rect.left() + PANE_TEXT_PADDING, left_rect.top()),
                egui::Align2::LEFT_TOP,
                message,
                font_id.clone(),
                palette.error_text,
            );
    } else {
        // Clipped to the two panes together (code review + ux-review MINOR,
        // T156 fix round 1: the diff-line/filler tints now paint through
        // this same clipped painter too, not a raw, unclipped
        // `ui.painter()`, so a row taller than the pane - F37.6's "drawn,
        // clipped" case - never tints into the margin below the pane while
        // its own text stays properly clipped).
        let content_painter = ui.painter().with_clip_rect(left_rect.union(right_rect));
        for row in &page.rows {
            if row.is_diff {
                let row_rect_for = |pane: egui::Rect| {
                    egui::Rect::from_min_size(
                        egui::pos2(pane.left(), row.y),
                        egui::vec2(pane.width(), row.height),
                    )
                };
                let left_color = if row.left.is_some() {
                    colors.line
                } else {
                    colors.filler
                };
                let right_color = if row.right.is_some() {
                    colors.line
                } else {
                    colors.filler
                };
                content_painter.rect_filled(row_rect_for(left_rect), 0.0, left_color);
                content_painter.rect_filled(row_rect_for(right_rect), 0.0, right_color);
            }
            if let Some((pos, galley)) = &row.left {
                content_painter.galley(*pos, galley.clone(), text_color);
            }
            if let Some((pos, galley)) = &row.right {
                content_painter.galley(*pos, galley.clone(), text_color);
            }
        }

        // ux-review + code review MAJOR (T156 fix round 1): only once the
        // page actually reaches the end of what has been compared so far -
        // never merely because the job happens to still be `Running`
        // (which, on a long file scrolled to the top, used to draw this
        // right after whatever row the page's own height stopped at,
        // reading as "the comparison is stuck a few rows in" and
        // contradicting the scroll bar).
        //
        // *Changed by T156 fix round 2 (code review MAJOR):* drawn right
        // after the actual last rendered row (`page.bottom_y`), not
        // unconditionally at `bottom_limit` (the pane's own bottom, minus
        // the reserve) - the two only coincide when the page is full.
        // Whenever the compared content is shorter than the pane (few rows
        // so far, or a short file that's already fully compared), `bottom_
        // limit` could sit hundreds of pixels below the real content,
        // making the message float disconnected from it. `page.bottom_y`
        // is already `<= bottom_limit` in the normal case (every row after
        // the first is only pushed when it fits), so `.min(bottom_limit)`
        // only ever matters for a single over-tall first row (F37.6's
        // "drawn, clipped" case) - clamping the message back up to the
        // reserved strip instead of past it. The X position gets the same
        // `PANE_TEXT_PADDING` offset every row's own text has (ux-review
        // MINOR, same fix round).
        if running && page.end_visible {
            let message = state_text(compare);
            content_painter.text(
                egui::pos2(
                    left_rect.left() + PANE_TEXT_PADDING,
                    page.bottom_y.min(bottom_limit),
                ),
                egui::Align2::LEFT_TOP,
                message,
                font_id,
                palette.muted_text,
            );
        }
    }

    show_text_scrollbar(ui, compare, bar_rect, palette, repaint);
}

/// F37.10's scroll bar, reusing T152's [`crate::ui::scroll::byte_scroll_bar`]
/// (the same track/thumb painting and click/drag logic the viewer's own
/// `show_text_scrollbar` wraps) over [`text_rows::weight_of`]'s measure in
/// place of a plain byte offset - mirrors `viewer_view::show_text_scrollbar`.
fn show_text_scrollbar(
    ui: &mut egui::Ui,
    compare: &mut Compare,
    bar_rect: egui::Rect,
    palette: &Palette,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let total = compare.text.alignment.total_weight();
    let id = ui.id().with(("compare_scrollbar", compare.id));
    let (top_frac, shown_frac) = if total == 0 {
        (0.0, 1.0)
    } else {
        let top_w = text_rows::weight_of(compare.text.top, &compare.text.alignment);
        let page_end_w =
            text_rows::weight_of(compare.text.layout.page_end, &compare.text.alignment);
        (
            top_w as f64 / total as f64,
            page_end_w.saturating_sub(top_w) as f64 / total as f64,
        )
    };
    let nothing_to_scroll =
        compare.text.top == (TextPos { region: 0, at: 0 }) && compare.text.layout.end_visible;

    let action = scroll::byte_scroll_bar(
        ui,
        id,
        bar_rect,
        top_frac,
        shown_frac,
        nothing_to_scroll,
        palette,
    );
    match action {
        Some(ScrollBarAction::DragTo(f)) => compare.scroll_to_weight_fraction(f),
        Some(ScrollBarAction::PageUp) => {
            compare.apply(CompareAction::PageUp, repaint);
        }
        Some(ScrollBarAction::PageDown) => {
            compare.apply(CompareAction::PageDown, repaint);
        }
        None => {}
    }
}

/// Turns one side's already-[`hex_rows::format_side`]-formatted row text
/// into a laid-out [`egui::Galley`], with the F37.15 `Changed`/`Gap`
/// highlight ranges baked in as `egui::text::LayoutJob` section
/// backgrounds, the same `TextFormat::background` mechanism
/// [`line_galley_with_highlights`] (T157) uses for Text mode's own
/// character highlights - `diff_char_bg` for `Changed`, `diff_filler_bg` for
/// `Gap` (F37.15: "each gap cell is on `diff_filler`"). `highlights` is
/// assumed sorted and non-overlapping, which `format_side` always produces
/// (one range per hex cell or ASCII character, left to right).
fn hex_row_galley(
    text: &str,
    highlights: &[(Range<usize>, HexHighlight)],
    font_id: &egui::FontId,
    text_color: egui::Color32,
    diff_char_bg: egui::Color32,
    diff_filler_bg: egui::Color32,
    painter: &egui::Painter,
) -> Arc<egui::Galley> {
    let plain_format = egui::text::TextFormat {
        font_id: font_id.clone(),
        color: text_color,
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    let mut pos = 0usize;
    for (range, kind) in highlights {
        if range.start > pos {
            job.append(&text[pos..range.start], 0.0, plain_format.clone());
        }
        let background = match kind {
            HexHighlight::Changed => diff_char_bg,
            HexHighlight::Gap => diff_filler_bg,
        };
        job.append(
            &text[range.start..range.end],
            0.0,
            egui::text::TextFormat {
                font_id: font_id.clone(),
                color: text_color,
                background,
                expand_bg: 0.0,
                ..Default::default()
            },
        );
        pos = range.end;
    }
    if pos < text.len() {
        job.append(&text[pos..], 0.0, plain_format.clone());
    }
    if job.sections.is_empty() {
        job.append(text, 0.0, plain_format);
    }
    painter.layout_job(job)
}

/// Hex mode's content (F37.4/F37.6/F37.10, T158): from `compare.hex`'s own
/// top row, lays out and paints up to `page_rows`'s worth of fixed-width
/// rows into the two panes ([`hex_rows::cells_for_row`]/
/// [`hex_rows::format_side`]), sideways-scrolled by `hex.h_offset` columns,
/// with the F37.4 1-px separator between the panes and the F37.15
/// `diff_char`/`diff_filler` *cell* highlights (no row tint in Hex mode,
/// unlike Text's `diff_line` - F37.15's own "rows get no tint"), then feeds
/// what it measured back through `ModeState::note_layout`/
/// `set_visible_columns` and draws the shared scroll bar
/// ([`show_hex_scrollbar`]) - mirrors [`show_text_body`]'s own shape,
/// simplified by Hex's own fixed row height: `page_rows` is computed
/// directly from the pane's own height rather than by the trial-render-and-
/// correct loop Text mode needs for its variable-height wrapped rows (this
/// module's own task text: "simpler, fixed-width rows, no variable line
/// lengths").
fn show_hex_body(
    ui: &mut egui::Ui,
    compare: &mut Compare,
    palette: &Palette,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let (left_rect, right_rect, bar_rect) = split_compare_rects(ui);
    let colors = diff_colors(palette);

    ui.painter()
        .rect_filled(left_rect, 0.0, palette.list_background);
    ui.painter()
        .rect_filled(right_rect, 0.0, palette.list_background);
    let sep_x = left_rect.right();
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(sep_x, left_rect.top()),
            egui::pos2(sep_x + 1.0, left_rect.bottom()),
        ),
        0.0,
        palette.border,
    );

    if compare.hex.is_none() {
        // Not built yet - only reachable transiently, since `ToggleMode`
        // always calls `ensure_hex` in the same step that lands on `Hex`
        // (`current_mode_state`'s own doc comment).
        ui.centered_and_justified(|ui| {
            ui.colored_label(palette.muted_text, state_text(compare));
        });
        return;
    }

    let font_id = egui::TextStyle::Monospace.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let painter = ui.painter().clone();
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace).max(1.0);
    let glyph_width = ui.fonts_mut(|f| f.glyph_width(&font_id, '0')).max(1.0);

    let left_text_rect = left_rect.shrink2(egui::vec2(PANE_TEXT_PADDING, 0.0));
    let right_text_rect = right_rect.shrink2(egui::vec2(PANE_TEXT_PADDING, 0.0));
    let visible_columns = ((left_text_rect.width() / glyph_width).floor().max(1.0)) as usize;

    let width = offset_width(compare.left.len().max(compare.right.len()));

    // Code review MAJOR, round 1: at the default 1200px window width, a
    // full 76-column row (~595px) does not fit the ~574.5px pane text area
    // (~73 columns), clipping the last few ASCII characters with no hint on
    // screen that Right/Shift+wheel would reveal them - unlike the single-
    // file viewer's own Hex mode, which shows a horizontal scroll bar in
    // this situation. `h_indicator_height` reserves a thin strip at the
    // bottom of the panes for [`paint_h_position_indicator`]'s own visual
    // (no dragging - "just the visual indicator is required") whenever a
    // row's own full width does not fit in what was just measured.
    //
    // *Corrected (ux-review MINOR, round 2):* measured against
    // `hex_rows::effective_row_cells`'s own real cell count, not always a
    // full 16-cell row - a short file (e.g. F37.5's own `abbb`/`bbb`
    // example, every byte already visible) was otherwise measured as if it
    // had 12 extra blank filler cells past its own last real byte, both
    // showing the indicator and letting Shift+wheel/`ScrollLeft`/
    // `ScrollRight` scroll into that empty space - a false "something is
    // hidden" signal.
    let hex_total_cells = compare
        .hex
        .as_ref()
        .expect("checked above")
        .alignment
        .total_weight();
    let h_row_width =
        hex_rows::row_char_width_for(width, hex_rows::effective_row_cells(hex_total_cells));
    let needs_h_indicator = h_row_width > visible_columns;
    let h_indicator_height: f32 = if needs_h_indicator { 6.0 } else { 0.0 };

    let running = matches!(
        compare.hex.as_ref().expect("checked above").status,
        CompareStatus::Running { .. }
    );
    let bottom_reserve = (if running { row_height } else { 0.0 }) + h_indicator_height;
    let bottom_limit = left_rect.bottom().min(right_rect.bottom()) - bottom_reserve;
    let available_height = (bottom_limit - left_rect.top()).max(row_height);
    let page_rows_capacity = ((available_height / row_height).floor().max(1.0)) as u64;

    // Clamp `top`/`h_offset` against what was just measured, mirroring
    // `viewer::hex::clamp_top`'s own "stale top after a resize" guard -
    // never needs the backward-correction loop `show_text_body` has, since
    // `page_rows_capacity` above is exact, not a trial render's own result.
    {
        let hex = compare.hex.as_mut().expect("checked above");
        let total = hex.alignment.total_weight();
        let cur_row = hex.top.at / BYTES_PER_ROW;
        let clamped_row = hex_rows::clamp_top_row(cur_row, total, page_rows_capacity);
        hex.top = TextPos {
            region: 0,
            at: clamped_row * BYTES_PER_ROW,
        };
        hex.h_offset = hex_rows::clamp_h_offset_for(hex.h_offset, h_row_width, visible_columns);
    }

    let (total, start_row, h_offset) = {
        let hex = compare.hex.as_ref().expect("checked above");
        (
            hex.alignment.total_weight(),
            hex.top.at / BYTES_PER_ROW,
            hex.h_offset,
        )
    };
    let total_rows = hex_rows::row_count(total);
    let rows_to_draw = page_rows_capacity.min(total_rows.saturating_sub(start_row));

    let mut y = left_rect.top();
    let mut read_error: Option<(ReadSide, io::Error)> = None;
    let mut rows_drawn = 0u64;
    let left_painter = painter.with_clip_rect(left_text_rect);
    let right_painter = painter.with_clip_rect(right_text_rect);

    for i in 0..rows_to_draw {
        let row = start_row + i;
        let cells =
            hex_rows::cells_for_row(&compare.hex.as_ref().expect("checked above").alignment, row);

        let left_first = cells.iter().find_map(|c: &HexCell| c.left);
        let left_count = cells.iter().filter(|c| c.left.is_some()).count();
        let right_first = cells.iter().find_map(|c: &HexCell| c.right);
        let right_count = cells.iter().filter(|c| c.right.is_some()).count();

        let left_bytes = match left_first {
            Some(off) => match compare.left.read(off, left_count) {
                Ok(b) => b,
                Err(e) => {
                    read_error = Some((ReadSide::Left, e));
                    break;
                }
            },
            None => Vec::new(),
        };
        let right_bytes = match right_first {
            Some(off) => match compare.right.read(off, right_count) {
                Ok(b) => b,
                Err(e) => {
                    read_error = Some((ReadSide::Right, e));
                    break;
                }
            },
            None => Vec::new(),
        };

        let (left_text, left_hl) = hex_rows::format_side(&cells, HexSide::Left, &left_bytes, width);
        let (right_text, right_hl) =
            hex_rows::format_side(&cells, HexSide::Right, &right_bytes, width);

        let left_galley = hex_row_galley(
            &left_text,
            &left_hl,
            &font_id,
            text_color,
            colors.char,
            colors.filler,
            &painter,
        );
        let right_galley = hex_row_galley(
            &right_text,
            &right_hl,
            &font_id,
            text_color,
            colors.char,
            colors.filler,
            &painter,
        );

        let x_shift = h_offset as f32 * glyph_width;
        left_painter.galley(
            egui::pos2(left_text_rect.left() - x_shift, y),
            left_galley,
            text_color,
        );
        right_painter.galley(
            egui::pos2(right_text_rect.left() - x_shift, y),
            right_galley,
            text_color,
        );

        y += row_height;
        rows_drawn += 1;
    }

    let end_visible = read_error.is_none() && start_row + rows_drawn >= total_rows;

    let error_message = read_error.as_ref().map(|(side, e)| {
        let path = match side {
            ReadSide::Left => &compare.left_path,
            ReadSide::Right => &compare.right_path,
        };
        format!("Cannot read \"{}\": {e}", path.display())
    });
    let hex = compare.hex.as_mut().expect("checked above");
    if let Some(message) = error_message {
        hex.error = Some(message);
        hex.action_error_pending = false;
    } else if !hex.action_error_pending {
        hex.error = None;
    }

    let next_row = (start_row + rows_drawn).min(total_rows);
    hex.note_layout(
        rows_drawn.max(1) as usize,
        TextPos {
            region: 0,
            at: next_row * BYTES_PER_ROW,
        },
        end_visible,
    );
    hex.set_visible_columns(visible_columns);

    if let Some(message) = compare.hex.as_ref().expect("checked above").error.clone() {
        ui.painter()
            .with_clip_rect(left_rect.union(right_rect))
            .text(
                egui::pos2(left_rect.left() + PANE_TEXT_PADDING, left_rect.top()),
                egui::Align2::LEFT_TOP,
                message,
                font_id,
                palette.error_text,
            );
    } else if running && end_visible {
        let message = state_text(compare);
        ui.painter()
            .with_clip_rect(left_rect.union(right_rect))
            .text(
                egui::pos2(left_rect.left() + PANE_TEXT_PADDING, y.min(bottom_limit)),
                egui::Align2::LEFT_TOP,
                message,
                font_id,
                palette.muted_text,
            );
    }

    if needs_h_indicator {
        let indicator_rect = egui::Rect::from_min_max(
            egui::pos2(left_rect.left(), left_rect.bottom() - h_indicator_height),
            egui::pos2(right_rect.right(), left_rect.bottom()),
        );
        paint_h_position_indicator(
            ui,
            indicator_rect,
            h_offset,
            h_row_width,
            visible_columns,
            palette,
        );
    }

    show_hex_scrollbar(ui, compare, bar_rect, palette, repaint);
}

/// F37.10's Hex-mode sideways position indicator (code review MAJOR, round
/// 1): a thin, read-only strip - same visual language as
/// [`crate::ui::scroll::byte_scroll_bar`]'s own resting thumb (a muted-text
/// rect over a `palette.background` track), but horizontal, and with no
/// click/drag handling of its own ("dragging it is optional, just the
/// visual indicator is required", this task's own text) - shown only while
/// `show_hex_body` finds the row wider than what is currently visible.
/// Thumb position is `h_offset / row_width` of the track, thumb width is
/// `visible_columns / row_width`, with the same 16px floor
/// `byte_scroll_bar` uses so a very wide row's own thumb never shrinks to
/// nothing.
fn paint_h_position_indicator(
    ui: &egui::Ui,
    rect: egui::Rect,
    h_offset: u64,
    row_width: usize,
    visible_columns: usize,
    palette: &Palette,
) {
    ui.painter().rect_filled(rect, 0.0, palette.background);
    let row_width = row_width.max(1) as f32;
    let track_width = rect.width();
    let thumb_width = (track_width * (visible_columns as f32 / row_width))
        .max(16.0)
        .min(track_width);
    let thumb_left =
        (rect.left() + track_width * (h_offset as f32 / row_width)).min(rect.right() - thumb_width);
    let thumb_rect = egui::Rect::from_min_size(
        egui::pos2(thumb_left, rect.top()),
        egui::vec2(thumb_width, rect.height()),
    );
    ui.painter()
        .rect_filled(thumb_rect, CONTROL_RADIUS as f32, palette.muted_text);
}

/// F37.10's Hex-mode scroll bar: the same [`crate::ui::scroll::byte_scroll_bar`]
/// track/thumb painting and click/drag logic [`show_text_scrollbar`] wraps,
/// over rows instead of [`text_rows::weight_of`]'s weight measure (Hex has
/// no variable-length lines to weigh unevenly, F37.10's own task text).
fn show_hex_scrollbar(
    ui: &mut egui::Ui,
    compare: &mut Compare,
    bar_rect: egui::Rect,
    palette: &Palette,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let Some(hex) = compare.hex.as_ref() else {
        return;
    };
    let total = hex.alignment.total_weight();
    let rows = hex_rows::row_count(total);
    let id = ui.id().with(("compare_hex_scrollbar", compare.id));
    let (top_frac, shown_frac) = if rows == 0 {
        (0.0, 1.0)
    } else {
        let top_row = hex.top.at / BYTES_PER_ROW;
        let page_rows = hex.layout.page_rows.max(1) as u64;
        (top_row as f64 / rows as f64, page_rows as f64 / rows as f64)
    };
    let nothing_to_scroll = hex.top.at == 0 && hex.layout.end_visible;

    let action = scroll::byte_scroll_bar(
        ui,
        id,
        bar_rect,
        top_frac,
        shown_frac,
        nothing_to_scroll,
        palette,
    );
    match action {
        Some(ScrollBarAction::DragTo(f)) => compare.scroll_to_row_fraction(f),
        Some(ScrollBarAction::PageUp) => {
            compare.apply(CompareAction::PageUp, repaint);
        }
        Some(ScrollBarAction::PageDown) => {
            compare.apply(CompareAction::PageDown, repaint);
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::diff::{Alignment, Region, RegionKind};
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
    ///
    /// Also covers T162 (F37, Finding 52)'s Hex-mode half of the
    /// mode-toggle/close hint: every other `show_status_bar` test renders in
    /// the default `ViewMode::Text`, so without this assertion the `F2:
    /// Text · Esc: close` string (as opposed to its `F2: Hex · Esc: close`
    /// counterpart) would never actually get rendered by any test.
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
        assert!(
            texts.iter().any(|t| t == "F2: Text · Esc: close"),
            "the Hex-mode hint must read F2: Text · Esc: close, got {texts:?}"
        );
        assert_eq!(state.compares[0].mode, ViewMode::Hex);
        assert!(
            state.compares[0].hex.is_some(),
            "F2 must start the Hex comparison (F37.12's lazy build)"
        );
    }

    /// F44.2 (T220): plain F1 in a compare window - here scrolled away from
    /// the top - opens the Keyboard shortcuts window and leaves the compare
    /// window's own mode and position completely unchanged, mirroring
    /// `viewer_view`'s own `f1_in_a_hex_mode_viewer_opens_key_help_without_
    /// changing_the_viewer`.
    #[test]
    fn f1_in_a_compare_window_opens_key_help_without_changing_it() {
        // 100 identical lines - enough that the window does not show the
        // whole file at once, so `LineDown` has somewhere to go, mirroring
        // `down_changes_the_top_row_of_both_panes`'s own comment. Applied
        // directly (pure alignment arithmetic, unlike a viewer's Hex-mode
        // movement, which needs a real render's own measured layout first).
        let mut text = String::new();
        for n in 0..100u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let bytes = text.into_bytes();
        let mut compare = compare_with_alignment(1, bytes.clone(), bytes);
        compare.apply(CompareAction::LineDown, Arc::new(|| {}));
        let mut state = state_with_no_compares();
        state.compares.push(compare);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Establish the window (and consume the one-shot focus request)
        // before the key event that matters.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mode_before = state.compares[0].mode;
        let top_before = state.compares[0].text.top;
        assert_eq!(mode_before, ViewMode::Text, "sanity");
        assert_eq!(
            top_before,
            TextPos { region: 0, at: 8 },
            "sanity: really scrolled down"
        );
        assert!(!state.key_help_window, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.key_help_window,
            "F1 must open the Keyboard shortcuts window"
        );
        assert_eq!(
            state.compares.len(),
            1,
            "F44.2: the compare window stays open"
        );
        assert_eq!(state.compares[0].mode, mode_before, "F44.2: mode unchanged");
        assert_eq!(
            state.compares[0].text.top, top_before,
            "F44.2: position unchanged"
        );
    }

    /// Tester-only (T220 final acceptance pass): the same check as
    /// `f1_in_a_compare_window_opens_key_help_without_changing_it` just
    /// above, but in **Hex** mode instead - the existing coverage only
    /// exercised Text. Two different (so `same_file` is false and a real
    /// background `Job` is spawned, mirroring `f2_event_switches_to_hex_
    /// mode`'s own setup) temp files with 4096 identical bytes each, large
    /// enough that Hex mode does not already show the whole file, so
    /// `LineDown` has somewhere to go once the comparison finishes.
    #[test]
    fn f1_in_a_hex_mode_compare_window_opens_key_help_without_changing_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left = dir.path().join("left.bin");
        let right = dir.path().join("right.bin");
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 256) as u8).collect();
        std::fs::write(&left, &bytes).expect("write left");
        std::fs::write(&right, &bytes).expect("write right");
        let compare = Compare::open(1, left, right, Arc::new(|| {})).expect("open compare");
        let mut state = state_with_no_compares();
        state.compares.push(compare);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Establish the window (and consume the one-shot focus request),
        // still in Text mode.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        // F2 switches to Hex mode and starts the (real, background) Hex
        // comparison.
        let mut to_hex = windowed_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.compares[0].mode, ViewMode::Hex, "sanity");

        // Wait for the background Hex comparison to finish - needed so the
        // alignment this file's own identical bytes produce is actually
        // populated before `LineDown` tries to move through it.
        let _ = render_until_status_shows(
            &ctx,
            &mut state,
            &mut theme_sync,
            "Identical",
            Duration::from_secs(2),
        );

        // Scroll away from the top.
        let mut down = windowed_input();
        down.events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, down);

        let mode_before = state.compares[0].mode;
        let top_before = state.compares[0]
            .hex
            .as_ref()
            .expect("Hex mode must have built its own ModeState")
            .top;
        assert_eq!(mode_before, ViewMode::Hex, "sanity: really in Hex mode");
        assert!(
            top_before.at > 0,
            "sanity: really scrolled away from the top, got {top_before:?}"
        );
        assert!(!state.key_help_window, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.key_help_window,
            "F1 must open the Keyboard shortcuts window"
        );
        assert_eq!(
            state.compares.len(),
            1,
            "F44.2: the compare window stays open"
        );
        assert_eq!(state.compares[0].mode, mode_before, "F44.2: mode unchanged");
        assert_eq!(
            state.compares[0]
                .hex
                .as_ref()
                .expect("Hex mode's own ModeState must still be there")
                .top,
            top_before,
            "F44.2: position unchanged"
        );
    }

    /// F44.2: a second F1 press, with the Keyboard shortcuts window already
    /// open, asks the UI to bring it to the front rather than opening a
    /// second one - mirrors `viewer_view`'s own `a_second_f1_in_the_viewer_
    /// asks_to_focus_the_already_open_key_help_window`.
    #[test]
    fn a_second_f1_in_the_compare_window_asks_to_focus_the_already_open_key_help_window() {
        let mut state = state_with_no_compares();
        let (_dir, compare) = compare_over_identical_files(1);
        state.compares.push(compare);
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(!state.key_help_focus_request, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(state.key_help_window);
        assert!(state.key_help_focus_request);
    }

    /// F44.2: F1 in the compare window opens the Keyboard shortcuts window
    /// even while the main window has a modal dialog open, which is left
    /// exactly as it was - mirrors `viewer_view`'s own `f1_in_the_viewer_
    /// opens_key_help_even_with_a_modal_dialog_open`.
    #[test]
    fn f1_in_the_compare_window_opens_key_help_even_with_a_modal_dialog_open() {
        let mut state = state_with_no_compares();
        let (_dir, compare) = compare_over_identical_files(1);
        state.compares.push(compare);
        state.dialog = Some(crate::app::Dialog::Error {
            message: "boom".to_string(),
        });
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(state.key_help_window);
        assert!(
            matches!(state.dialog, Some(crate::app::Dialog::Error { .. })),
            "F44.2: the main window's own modal dialog is untouched"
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

    /// T156 fix round 1 (ux-review MINOR): the pane headers must sit exactly
    /// over their own panes - `show_pane_headers` now shares
    /// [`split_compare_rects`] with the content area, rather than
    /// `ui.columns(2, ..)` splitting the panel's own full width (scroll-bar
    /// strip and column spacing included) on its own, different terms.
    /// Before the fix the ux-reviewer measured the left header's size label
    /// crossing the separator by 1.5px and the right header's content
    /// starting 7.5-10px right of the real right pane.
    #[test]
    fn pane_headers_use_the_same_pane_boundaries_as_the_content_area() {
        let (_dir, compare) = compare_over_identical_files(42);
        let palette = Palette::from(&crate::theme::LIGHT);
        let ctx = egui::Context::default();

        let mut body_rects = None;
        let mut out = ctx.run_ui(windowed_input(), |ui| {
            show_pane_headers(ui, 42, &compare, &palette);
            egui::CentralPanel::default().show(ui, |ui| {
                body_rects = Some(split_compare_rects(ui));
            });
        });
        out.textures_delta.clear();
        let (left_rect, right_rect, _bar_rect) = body_rects.expect("central panel ran");

        let shapes = collect_text_shapes(&out.shapes);
        let size_label = format!("{} bytes", format_size(compare.left.len()));
        let mut sizes: Vec<_> = shapes
            .iter()
            .filter(|s| s.galley.job.text == size_label)
            .collect();
        assert_eq!(
            sizes.len(),
            2,
            "one size label per pane header, got {sizes:?}"
        );
        // `TextShape::pos` is an *anchor*, and a right-aligned label's own
        // `galley.rect` is relative to it with a negative `min.x` (its left
        // edge) and `max.x == 0.0` (its right edge sits exactly on the
        // anchor) - so the label's own real right edge is `pos.x +
        // galley.rect.right()`, not `pos.x + galley.rect.width()` (which
        // would double-count the leftward offset). Mirrors the existing
        // `a_long_failed_status_truncates_and_keeps_the_hints_visible`
        // test's own `max_right` computation just above.
        sizes.sort_by(|a, b| {
            (a.pos.x + a.galley.rect.right())
                .partial_cmp(&(b.pos.x + b.galley.rect.right()))
                .unwrap()
        });

        assert!(
            sizes[0].pos.x + sizes[0].galley.rect.right() <= left_rect.right() + 1.0,
            "the left header label must not cross into the right pane: label right={}, \
             left pane right={}",
            sizes[0].pos.x + sizes[0].galley.rect.right(),
            left_rect.right()
        );
        assert!(
            sizes[1].pos.x + sizes[1].galley.rect.left() >= right_rect.left() - 1.0,
            "the right header label must not start left of the right pane: label left={}, \
             right pane left={}",
            sizes[1].pos.x + sizes[1].galley.rect.left(),
            right_rect.left()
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
    /// truncate with an ellipsis and leave the key hints - `F2: Hex · Esc:
    /// close` most of all, the only way shown to close the window - painted
    /// and inside the 640px-wide window, rather than growing past it and
    /// pushing every hint off-screen (the ux-reviewer measured the
    /// untruncated label growing to 1851px wide at this same width, with no
    /// hint painted at all).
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
            texts.iter().any(|t| t == "F2: Hex · Esc: close"),
            "the F2: Hex · Esc: close hint must still be painted, got {texts:?}"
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

    /// F37.13 headless UI (T159): after `N`, the status bar shows
    /// `Difference 1 of 3` in place of the ordinary `3 differences`; after
    /// `Down` (any other movement), it shows `3 differences` again.
    #[test]
    fn next_diff_shows_difference_count_and_other_movement_clears_it() {
        // Three isolated single-line changes (lines 1, 4 and 6 of 7), each
        // surrounded by equal lines on both sides, so `diff::run` finds
        // exactly three separate `Diff` regions.
        let left = b"a\nb\nc\nd\ne\nf\ng\n".to_vec();
        let right = b"a\nX\nc\nd\nY\nf\nZ\n".to_vec();
        let mut compare = compare_with_alignment(30, left, right);
        assert_eq!(
            compare.text.alignment.diff_indices().len(),
            3,
            "sanity: three separate differences"
        );
        let palette = Palette::from(&crate::theme::LIGHT);

        compare.apply(CompareAction::NextDiff, Arc::new(|| {}));
        assert_eq!(compare.current_diff(), Some(0));

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(narrow_input(), |ui| {
            show_status_bar(ui, 30, &compare, &palette);
        });
        out.textures_delta.clear();
        let texts = collect_texts(&out.shapes);
        assert!(
            texts.iter().any(|t| t == "Difference 1 of 3"),
            "expected \"Difference 1 of 3\", got {texts:?}"
        );

        // Any other movement clears it (F37.13: "Any other movement brings
        // back `<n> differences`").
        compare.apply(CompareAction::LineDown, Arc::new(|| {}));
        assert_eq!(compare.current_diff(), None);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(narrow_input(), |ui| {
            show_status_bar(ui, 30, &compare, &palette);
        });
        out.textures_delta.clear();
        let texts = collect_texts(&out.shapes);
        assert!(
            texts.iter().any(|t| t == "3 differences"),
            "expected \"3 differences\", got {texts:?}"
        );
    }

    /// F37.13 headless UI (code review/ux-review, T159 fix round 1, a real
    /// MAJOR bug): after `N`, then a Text-mode scroll-bar drag
    /// (`Compare::scroll_to_weight_fraction`, the exact call
    /// `show_text_scrollbar`'s own `ScrollBarAction::DragTo` handling
    /// makes), the status bar must read back `3 differences`, not a stale
    /// `Difference <i> of <n>` pointing at content the drag scrolled away
    /// from.
    #[test]
    fn scroll_bar_drag_after_next_diff_clears_the_stale_difference_text() {
        let left = b"a\nb\nc\nd\ne\nf\ng\n".to_vec();
        let right = b"a\nX\nc\nd\nY\nf\nZ\n".to_vec();
        let mut compare = compare_with_alignment(31, left, right);
        assert_eq!(compare.text.alignment.diff_indices().len(), 3);
        let palette = Palette::from(&crate::theme::LIGHT);

        compare.apply(CompareAction::NextDiff, Arc::new(|| {}));
        assert_eq!(compare.current_diff(), Some(0));

        compare.scroll_to_weight_fraction(0.5);
        assert_eq!(compare.current_diff(), None);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(narrow_input(), |ui| {
            show_status_bar(ui, 31, &compare, &palette);
        });
        out.textures_delta.clear();
        let texts = collect_texts(&out.shapes);
        assert!(
            texts.iter().any(|t| t == "3 differences"),
            "expected \"3 differences\" after the drag, not a stale difference index, got {texts:?}"
        );
    }

    /// Every `Shape::Rect`'s own rect and fill colour, walking into
    /// `Shape::Vec` nesting - mirrors `viewer_view.rs`'s/`scroll.rs`'s own
    /// `collect_rect_fills`/`rect_fills` helpers, used by the diff-colour
    /// test below.
    fn collect_rect_fills(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(egui::Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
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

    /// Builds a `Compare` (via `Compare::test_only`) whose Text `Alignment`
    /// is computed synchronously, right here (`diff::run`, no background
    /// thread, no real file), over `left_bytes`/`right_bytes` - the T156
    /// rendering tests below need a real alignment, not T155's `Running`
    /// placeholder, but have no reason to wait on an actual worker thread
    /// for it.
    fn compare_with_alignment(id: u64, left_bytes: Vec<u8>, right_bytes: Vec<u8>) -> Compare {
        use crate::compare::diff::{run, Alignment, DiffEvent, Limits};
        use std::io::Cursor;
        use std::sync::atomic::AtomicBool;

        let left_len = left_bytes.len() as u64;
        let right_len = right_bytes.len() as u64;

        let mut left_for_run = FileSource::new(Box::new(Cursor::new(left_bytes.clone())), left_len);
        let mut right_for_run =
            FileSource::new(Box::new(Cursor::new(right_bytes.clone())), right_len);
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_for_run,
            &mut right_for_run,
            ViewMode::Text,
            &Limits::DEFAULT,
            &cancel,
            &mut |event| {
                if let DiffEvent::Regions(regions) = event {
                    for region in regions {
                        alignment.push(region);
                    }
                }
            },
        )
        .expect("run");
        let status = if alignment.diff_indices().is_empty() {
            CompareStatus::Identical
        } else {
            CompareStatus::Differences { approximate: false }
        };

        let left_render = FileSource::new(Box::new(Cursor::new(left_bytes)), left_len);
        let right_render = FileSource::new(Box::new(Cursor::new(right_bytes)), right_len);
        Compare::test_only(
            id,
            PathBuf::from("left.txt"),
            PathBuf::from("right.txt"),
            left_render,
            right_render,
            ModeState::test_only(alignment, status),
        )
    }

    /// The x-extent (`min, max`) of every mesh vertex painted in `color`
    /// across `shape`'s own rows - mirrors `dialogs.rs`'s own
    /// selection-colour test, reading `TextFormat::background`'s baked-in
    /// row mesh directly (`epaint::text::text_layout::add_row_backgrounds`
    /// bakes a section's own background straight into the row mesh at
    /// layout time) rather than any separate `Shape::Rect` of this module's
    /// own painting - `None` when no vertex has that colour at all.
    fn highlighted_x_range(
        shape: &egui::epaint::TextShape,
        color: egui::Color32,
    ) -> Option<(f32, f32)> {
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut any = false;
        for placed_row in &shape.galley.rows {
            for vertex in &placed_row.row.visuals.mesh.vertices {
                if vertex.color == color {
                    any = true;
                    min_x = min_x.min(vertex.pos.x);
                    max_x = max_x.max(vertex.pos.x);
                }
            }
        }
        any.then_some((min_x, max_x))
    }

    /// T157 headless UI (F37.6/F37.7): F37.5's own worked example, `abbb`
    /// (left) vs `bbb` (right) - the left row paints exactly one `diff_char`
    /// run, covering roughly the leading `a` and nothing past it, and the
    /// right row (`bbb`) has no character highlighted at all.
    #[test]
    fn abbb_vs_bbb_highlights_only_the_leading_a_on_the_left() {
        let mut compare = compare_with_alignment(20, b"abbb".to_vec(), b"bbb".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let colors = diff_colors(&palette);
        let out = render_text_body(&mut compare, &palette);
        let shapes = collect_text_shapes(&out.shapes);

        let left_shape = shapes
            .iter()
            .find(|s| s.galley.job.text == "abbb")
            .expect("the left row \"abbb\" must be painted");
        let right_shape = shapes
            .iter()
            .find(|s| s.galley.job.text == "bbb")
            .expect("the right row \"bbb\" must be painted");

        let (min_x, max_x) = highlighted_x_range(left_shape, colors.char)
            .expect("expected a diff_char background behind the left row's leading 'a'");
        let full_width = left_shape.galley.rect.width();
        assert!(
            max_x - min_x < full_width / 2.0,
            "the diff_char highlight must cover roughly one character, not the whole row \
             (highlight width {}, full row width {full_width})",
            max_x - min_x
        );
        assert!(
            min_x < full_width / 4.0,
            // ux-review MINOR (T157 fix round 1): `min_x`/`max_x` are
            // galley-relative mesh coordinates (the glyph/background mesh
            // is built relative to the galley's own origin, not the
            // screen), so this must compare against a galley-relative
            // bound - comparing against `left_shape.pos.x` (an absolute
            // screen position) made the old version of this assertion
            // compare a small, often-negative number against something
            // much larger and always pass, regardless of where the
            // highlight actually sat.
            "the highlight must sit at the very start of the row, behind the leading 'a', \
             got min_x={min_x} (galley-relative), full row width={full_width}"
        );

        assert!(
            highlighted_x_range(right_shape, colors.char).is_none(),
            "the right row 'bbb' must have no character highlighted at all"
        );
    }

    /// T157 headless UI (F37.6/F37.7): `a\r\n` (left) vs `a\n` (right) is
    /// one difference whose changed terminator token shows as `¶` after
    /// the line's own text, highlighted, on both sides.
    #[test]
    fn crlf_vs_lf_shows_a_highlighted_pilcrow_on_both_sides() {
        let mut compare = compare_with_alignment(21, b"a\r\n".to_vec(), b"a\n".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let colors = diff_colors(&palette);
        let out = render_text_body(&mut compare, &palette);
        let shapes = collect_text_shapes(&out.shapes);

        let expected = "a\u{B6}"; // "a¶"
        let matches: Vec<_> = shapes
            .iter()
            .filter(|s| s.galley.job.text == expected)
            .collect();
        assert_eq!(
            matches.len(),
            2,
            "expected \"a¶\" painted once per pane, got {:?}",
            shapes
                .iter()
                .map(|s| s.galley.job.text.clone())
                .collect::<Vec<_>>()
        );
        for shape in matches {
            assert!(
                highlighted_x_range(shape, colors.char).is_some(),
                "expected the trailing ¶ to carry a diff_char background"
            );
        }
    }

    /// Renders `show_text_body` alone, straight on a `CentralPanel`, no
    /// window chrome - mirrors the header/status-bar tests above's own
    /// "call the render function directly" pattern.
    fn render_text_body(compare: &mut Compare, palette: &Palette) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_text_body(ui, compare, palette, Arc::new(|| {}))
            });
        });
        out.textures_delta.clear();
        out
    }

    /// T156 headless UI: the first frame shows both panes' first lines.
    #[test]
    fn first_frame_shows_both_panes_first_lines() {
        let mut compare =
            compare_with_alignment(1, b"line0\nline1\n".to_vec(), b"line0\nline1\n".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_text_body(&mut compare, &palette);
        let texts = collect_texts(&out.shapes);
        assert_eq!(
            texts.iter().filter(|t| t.as_str() == "line0").count(),
            2,
            "expected \"line0\" painted once per pane, got {texts:?}"
        );
    }

    /// T156 fix round 1 (ux-review MAJOR): each pane's own text is inset
    /// from the 1-px separator (and the pane's own outer edge), leaving
    /// real visual breathing room between the two sides - before the fix,
    /// the galleys were placed exactly at each pane's own edge, so the left
    /// text's right edge touched the separator with only 1px between the
    /// two sides' text (measured: 595.0 to 596.5), reading as one
    /// continuous line across a difference's tinted rows.
    #[test]
    fn pane_text_is_inset_leaving_visible_padding_around_the_separator() {
        let mut compare = compare_with_alignment(9, b"hello\n".to_vec(), b"hello\n".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_text_body(&mut compare, &palette);
        let shapes = collect_text_shapes(&out.shapes);
        let mut hello_shapes: Vec<_> = shapes
            .iter()
            .filter(|s| s.galley.job.text == "hello")
            .collect();
        hello_shapes.sort_by(|a, b| a.pos.x.partial_cmp(&b.pos.x).unwrap());
        assert_eq!(hello_shapes.len(), 2, "expected one \"hello\" per pane");
        let left_shape = hello_shapes[0];
        let right_shape = hello_shapes[1];

        // The left pane's text must not start right at the window's own
        // left edge.
        assert!(
            left_shape.pos.x > 1.0,
            "the left pane's text must be inset from the window's left edge, got x={}",
            left_shape.pos.x
        );
        // A real, visible gap between the two sides' text around the
        // separator.
        let gap = right_shape.pos.x - (left_shape.pos.x + left_shape.galley.rect.width());
        assert!(
            gap >= 8.0,
            "expected at least 8px between the two panes' own text, got {gap}"
        );
    }

    /// T156 headless UI: Down changes the top row of *both* panes - since
    /// there is a single shared `top`, checked directly on `compare.text.top`
    /// and confirmed by the next line appearing in the very next render,
    /// once per pane (F37.4's synced-scrolling guarantee).
    #[test]
    fn down_changes_the_top_row_of_both_panes() {
        // 100 lines (8 bytes each, "line 00\n".."line 99\n"), identical both
        // sides - enough that the window (1200x720) does not show the whole
        // file at once, so `LineDown` has somewhere to go (unlike a file
        // short enough to be fully visible already, where F37.10's own "the
        // end of the compared part is fully visible" correctly stops it).
        let mut text = String::new();
        for n in 0..100u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let bytes = text.into_bytes();
        let mut compare = compare_with_alignment(2, bytes.clone(), bytes);
        let palette = Palette::from(&crate::theme::LIGHT);
        let _ = render_text_body(&mut compare, &palette); // establishes `layout`.
        assert!(
            !compare.text.layout.end_visible,
            "sanity: the 100-line file must not already show its own end"
        );

        compare.apply(CompareAction::LineDown, Arc::new(|| {}));
        assert_eq!(compare.text.top, TextPos { region: 0, at: 8 });

        let out = render_text_body(&mut compare, &palette);
        let texts = collect_texts(&out.shapes);
        assert_eq!(
            texts.iter().filter(|t| t.as_str() == "line 01").count(),
            2,
            "expected \"line 01\" painted once per pane after Down, got {texts:?}"
        );
    }

    /// T156 headless UI: a filler row paints `diff_filler`, and a `Diff` row
    /// paints `diff_line` - F37.5's own worked example (`a\nb\nc\n` vs
    /// `a\nX\nb\nc\n`), where the inserted `X` row has no left-side line at
    /// all.
    #[test]
    fn filler_and_diff_rows_paint_their_own_backgrounds() {
        let mut compare =
            compare_with_alignment(3, b"a\nb\nc\n".to_vec(), b"a\nX\nb\nc\n".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let colors = diff_colors(&palette);
        let out = render_text_body(&mut compare, &palette);
        let fills = collect_rect_fills(&out.shapes);
        assert!(
            fills.iter().any(|(_, c)| *c == colors.line),
            "expected a diff_line background painted"
        );
        assert!(
            fills.iter().any(|(_, c)| *c == colors.filler),
            "expected a diff_filler background painted"
        );
    }

    /// T156 fix round 1 (ux-review + code review MAJOR): `Comparing... <p>%`
    /// must not be drawn while the Text job is `Running` but the page does
    /// not yet reach the end of the compared part - the bug both reviewers
    /// converged on, which used to draw it right after whatever row the
    /// page's own height stopped at, reading as the comparison being stuck
    /// a few rows in on a long file scrolled to the top.
    #[test]
    fn comparing_message_is_hidden_until_the_page_reaches_the_end() {
        let mut text_content = String::new();
        for n in 0..100u32 {
            text_content.push_str(&format!("line {n:02}\n"));
        }
        let bytes = text_content.into_bytes();
        let len = bytes.len() as u64;
        let mut alignment = Alignment::new();
        alignment.push(Region {
            left: 0..len,
            right: 0..len,
            kind: RegionKind::Equal,
        });
        let text = ModeState::test_only(alignment, CompareStatus::Running { done: 0 });
        let left_render = FileSource::new(Box::new(std::io::Cursor::new(bytes.clone())), len);
        let right_render = FileSource::new(Box::new(std::io::Cursor::new(bytes)), len);
        let mut compare = Compare::test_only(
            5,
            PathBuf::from("left.txt"),
            PathBuf::from("right.txt"),
            left_render,
            right_render,
            text,
        );

        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_text_body(&mut compare, &palette);
        assert!(
            !compare.text.layout.end_visible,
            "sanity: a 100-line file must not already show its own end"
        );
        let texts = collect_texts(&out.shapes);
        assert!(
            !texts.iter().any(|t| t.starts_with("Comparing...")),
            "must not show the comparing message while more compared content exists below \
             the visible page, got {texts:?}"
        );
    }

    /// T156 fix round 1: once the page *does* reach the end of the compared
    /// part, `Comparing... <p>%` is drawn with a full row's own height
    /// reserved for it - its own natural bottom edge must stay within the
    /// window, never past it (the geometric signature of the clipped-sliver
    /// bug: drawing it at `page.bottom_y` with no reserve could put the
    /// glyph's own bottom edge below the window, clipped away by the pane's
    /// own clip rect).
    #[test]
    fn comparing_message_is_drawn_unclipped_once_the_page_reaches_the_end() {
        let bytes = b"line0\nline1\n".to_vec();
        let len = bytes.len() as u64;
        let mut alignment = Alignment::new();
        alignment.push(Region {
            left: 0..len,
            right: 0..len,
            kind: RegionKind::Equal,
        });
        let text = ModeState::test_only(alignment, CompareStatus::Running { done: 0 });
        let left_render = FileSource::new(Box::new(std::io::Cursor::new(bytes.clone())), len);
        let right_render = FileSource::new(Box::new(std::io::Cursor::new(bytes)), len);
        let mut compare = Compare::test_only(
            6,
            PathBuf::from("left.txt"),
            PathBuf::from("right.txt"),
            left_render,
            right_render,
            text,
        );

        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_text_body(&mut compare, &palette);
        assert!(
            compare.text.layout.end_visible,
            "sanity: this tiny file must fit entirely in the window"
        );

        let shapes = collect_text_shapes(&out.shapes);
        let message_shape = shapes
            .iter()
            .find(|s| s.galley.job.text.starts_with("Comparing..."))
            .expect("the comparing message is painted");
        let bottom_edge = message_shape.pos.y + message_shape.galley.rect.height();
        assert!(
            bottom_edge <= 720.0 + 1.0,
            "the comparing message's own bottom edge must stay inside the 720px-tall \
             window, got {bottom_edge}"
        );

        // T156 fix round 2 (code review MAJOR): the message must sit right
        // after the actual last rendered row (here, row 1 of a 2-row
        // fixture), not unconditionally at the pane's own bottom - which,
        // for a file this short in a 720px window, would float hundreds of
        // pixels below the real content, disconnected from it.
        let last_row_shape = shapes
            .iter()
            .find(|s| s.galley.job.text == "line1")
            .expect("the last real row (\"line1\") is painted");
        let last_row_bottom = last_row_shape.pos.y + last_row_shape.galley.rect.height();
        assert!(
            (message_shape.pos.y - last_row_bottom).abs() <= 1.0,
            "the comparing message must start right after the last real row: message.y={}, \
             last row's own bottom={last_row_bottom}",
            message_shape.pos.y
        );
        // Same X position (the padded text column) every row's own text
        // uses, not the pane's raw, unpadded edge (ux-review MINOR, same
        // fix round).
        assert!(
            (message_shape.pos.x - last_row_shape.pos.x).abs() <= 0.5,
            "the comparing message must align with the padded text column: message.x={}, \
             row's own x={}",
            message_shape.pos.x,
            last_row_shape.pos.x
        );
    }

    /// T156 headless UI: a line longer than a pane wraps inside its own pane
    /// (F37.6: "Lines wrap to the pane's width, and there is no horizontal
    /// scrolling"), rather than overflowing it or being truncated.
    #[test]
    fn long_lines_wrap_inside_their_own_pane() {
        let mut content = "a".repeat(1000);
        content.push('\n');
        let bytes = content.into_bytes();
        let mut compare = compare_with_alignment(4, bytes.clone(), bytes);
        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_text_body(&mut compare, &palette);
        let shapes = collect_text_shapes(&out.shapes);
        let wrapped = shapes
            .iter()
            .find(|s| s.galley.job.text.starts_with("aaaa"))
            .expect("the long line is painted");
        assert!(
            wrapped.galley.rows.len() > 1,
            "expected the long line to wrap onto more than one row"
        );
    }

    /// T156 fix round 1 (code review MAJOR): a render-time read failure on
    /// the *right* render source must name `right_path`, not `left_path`,
    /// in F37.9's `Cannot read "<path>": <reason>` message - `left_line`/
    /// `right_line` (split out of the former single `row_lines` call in
    /// `layout_compare_page`) are what let this be tagged correctly.
    #[test]
    fn a_right_side_render_read_failure_names_the_right_path_not_the_left() {
        use crate::compare::diff::{run, Alignment, DiffEvent, Limits};
        use std::io::Cursor;
        use std::sync::atomic::AtomicBool;

        struct FailingReader;
        impl std::io::Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("synthetic right-side failure"))
            }
        }
        impl std::io::Seek for FailingReader {
            fn seek(&mut self, _pos: std::io::SeekFrom) -> std::io::Result<u64> {
                Err(std::io::Error::other("synthetic right-side failure"))
            }
        }

        let content = b"line0\nline1\n".to_vec();
        let len = content.len() as u64;

        // A real alignment over two (here, identical) sides - only the
        // *render* right source below is ever made to fail; the content
        // itself doesn't matter beyond there being at least one row whose
        // right line is actually read.
        let mut left_for_run = FileSource::new(Box::new(Cursor::new(content.clone())), len);
        let mut right_for_run = FileSource::new(Box::new(Cursor::new(content.clone())), len);
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_for_run,
            &mut right_for_run,
            ViewMode::Text,
            &Limits::DEFAULT,
            &cancel,
            &mut |event| {
                if let DiffEvent::Regions(regions) = event {
                    for region in regions {
                        alignment.push(region);
                    }
                }
            },
        )
        .expect("run");

        let left_render = FileSource::new(Box::new(Cursor::new(content)), len);
        let right_render = FileSource::new(Box::new(FailingReader), len);
        let text = ModeState::test_only(alignment, CompareStatus::Identical);
        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.txt"),
            PathBuf::from("right.txt"),
            left_render,
            right_render,
            text,
        );

        let palette = Palette::from(&crate::theme::LIGHT);
        let _ = render_text_body(&mut compare, &palette);

        let message = compare
            .text
            .error
            .as_deref()
            .expect("a render-time read error must be set");
        assert!(
            message.contains("right.txt"),
            "expected the right path in the message, got {message:?}"
        );
        assert!(
            !message.contains("left.txt"),
            "must not blame the left path for a right-side failure, got {message:?}"
        );
    }

    /// T156 fix round 2 (ux-review MAJOR): the pane header's own text must
    /// line up with the body's own padded text column, not the pane's raw
    /// edge - without `PANE_TEXT_PADDING` on the header rects too, the
    /// header text started 6px left of where every content row's text
    /// actually starts, and (the bigger symptom) the left header's size
    /// label ran right up against the right header's path text across the
    /// pane boundary.
    #[test]
    fn pane_header_text_aligns_with_the_body_text_column() {
        let mut state = state_with_no_compares();
        let (_dir, compare) = compare_over_identical_files(50);
        state.compares.push(compare);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let mut out = ctx.run_ui(windowed_input(), |_ui| {
                    show_windows(&ctx, &mut state, &mut theme_sync);
                });
                out.textures_delta.clear();
                if collect_texts(&out.shapes).iter().any(|t| t == "hello") {
                    break out;
                }
                assert!(
                    Instant::now() < deadline,
                    "the Text comparison never finished"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        let shapes = collect_text_shapes(&out.shapes);
        let mut body_rows: Vec<_> = shapes
            .iter()
            .filter(|s| s.galley.job.text == "hello")
            .collect();
        body_rows.sort_by(|a, b| a.pos.x.partial_cmp(&b.pos.x).unwrap());
        let left_body_row = body_rows.first().expect("the body's left row is painted");

        let header_path = shapes
            .iter()
            .find(|s| s.galley.job.text.ends_with("left.txt"))
            .expect("the left header's path label is painted");

        // Not exact equality: the path label sits in its own nested
        // `left_to_right` sub-layout *inside* the header's outer
        // `right_to_left` one (`show_pane_header`'s own shape, unchanged
        // since T155), so it picks up one `ui.spacing().item_spacing.x` gap
        // (egui's own default, 8px) after the size label that comes before
        // it in that same flow, on top of `PANE_TEXT_PADDING`'s own shrink
        // of the header's `max_rect` - so with the fix in place, `diff` is
        // exactly that 8px item-spacing gap (confirmed empirically), not
        // `PANE_TEXT_PADDING` itself. Narrowed to `7.0..=9.0` (code review,
        // T156 fix round 3): the previous `0.0..=9.0` was wide enough that
        // removing the `PANE_TEXT_PADDING` shrink from `show_pane_headers`
        // entirely (reopening the bug this test guards) still passed, since
        // the header's own left edge then sits `PANE_TEXT_PADDING` (6px)
        // *closer* to the body's own, still-padded text column, leaving
        // `diff` at the item-spacing gap minus that 6px - measured 2px,
        // comfortably inside `0.0..=9.0` but well outside this tighter
        // range.
        let diff = header_path.pos.x - left_body_row.pos.x;
        assert!(
            (7.0..=9.0).contains(&diff),
            "the header's path text must sit at the body's own text column plus the \
             layout's own item-spacing gap, not drifted back toward the pane's raw edge: \
             header.x={}, body.x={}, diff={diff}",
            header_path.pos.x,
            left_body_row.pos.x
        );
    }

    /// T156 fix round 2 (code review MINOR): the F37.9 error message must
    /// also sit at the padded text column, not the pane's raw edge, for the
    /// same reason as every row's own text and the comparing message.
    #[test]
    fn error_message_aligns_with_the_padded_text_column() {
        struct FailingReader;
        impl std::io::Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("synthetic failure"))
            }
        }
        impl std::io::Seek for FailingReader {
            fn seek(&mut self, _pos: std::io::SeekFrom) -> std::io::Result<u64> {
                Err(std::io::Error::other("synthetic failure"))
            }
        }

        let palette = Palette::from(&crate::theme::LIGHT);

        // The reference X: a normal render's own row text.
        let mut good = compare_with_alignment(70, b"hello\n".to_vec(), b"hello\n".to_vec());
        let good_out = render_text_body(&mut good, &palette);
        let row_x = collect_text_shapes(&good_out.shapes)
            .iter()
            .find(|s| s.galley.job.text == "hello")
            .expect("the row is painted")
            .pos
            .x;

        // A left-side render failure.
        let mut alignment = Alignment::new();
        alignment.push(Region {
            left: 0..6,
            right: 0..6,
            kind: RegionKind::Equal,
        });
        let text = ModeState::test_only(alignment, CompareStatus::Identical);
        let left_render = FileSource::new(Box::new(FailingReader), 6);
        let right_render = FileSource::new(Box::new(std::io::Cursor::new(b"hello\n".to_vec())), 6);
        let mut bad = Compare::test_only(
            71,
            PathBuf::from("left.txt"),
            PathBuf::from("right.txt"),
            left_render,
            right_render,
            text,
        );
        let bad_out = render_text_body(&mut bad, &palette);
        let message = bad
            .text
            .error
            .clone()
            .expect("a render-time read error must be set");
        let error_x = collect_text_shapes(&bad_out.shapes)
            .iter()
            .find(|s| s.galley.job.text == message)
            .expect("the error message is painted")
            .pos
            .x;

        assert!(
            (error_x - row_x).abs() <= 0.5,
            "the error message must align with the padded text column: error.x={error_x}, \
             row.x={row_x}"
        );
    }

    /// An `EditedSource` pair of 64 MiB with one byte changed in the middle:
    /// once the (synchronously-computed, for test speed) alignment is in
    /// hand, `Bottom` (F37.10's End) followed by one render hands out less
    /// than 2 MiB from the *render* `FileSource`s - counted on a fresh pair,
    /// separate from the one `diff::run` itself consumed, through a plain
    /// counting `Read` wrapper.
    #[test]
    fn large_edited_source_pair_end_then_render_stays_under_two_mebibytes() {
        use crate::compare::diff::{run, Alignment, DiffEvent, Edit, EditedSource, Limits};
        use std::cell::Cell;
        use std::rc::Rc;
        use std::sync::atomic::AtomicBool;

        const LEN: u64 = 64 * 1024 * 1024;
        const EDIT_AT: u64 = LEN / 2;

        let mut left_for_run = FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
        let mut right_for_run = FileSource::new(
            Box::new(EditedSource::new(LEN, vec![(EDIT_AT, Edit::Replace(b'!'))])),
            LEN,
        );
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_for_run,
            &mut right_for_run,
            ViewMode::Text,
            &Limits::DEFAULT,
            &cancel,
            &mut |event| {
                if let DiffEvent::Regions(regions) = event {
                    for region in regions {
                        alignment.push(region);
                    }
                }
            },
        )
        .expect("run");
        assert!(
            !alignment.diff_indices().is_empty(),
            "sanity: the edit must produce a difference"
        );

        struct CountingReader<R> {
            inner: R,
            bytes_read: Rc<Cell<u64>>,
        }
        impl<R: std::io::Read> std::io::Read for CountingReader<R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.bytes_read.set(self.bytes_read.get() + n as u64);
                Ok(n)
            }
        }
        impl<R: std::io::Seek> std::io::Seek for CountingReader<R> {
            fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        let left_bytes_read = Rc::new(Cell::new(0u64));
        let right_bytes_read = Rc::new(Cell::new(0u64));
        let left_render = FileSource::new(
            Box::new(CountingReader {
                inner: EditedSource::new(LEN, Vec::new()),
                bytes_read: left_bytes_read.clone(),
            }),
            LEN,
        );
        let right_render = FileSource::new(
            Box::new(CountingReader {
                inner: EditedSource::new(LEN, vec![(EDIT_AT, Edit::Replace(b'!'))]),
                bytes_read: right_bytes_read.clone(),
            }),
            LEN,
        );

        let text =
            ModeState::test_only(alignment, CompareStatus::Differences { approximate: false });
        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            left_render,
            right_render,
            text,
        );

        let last_region_idx = compare.text.alignment.regions().len() - 1;

        compare.apply(CompareAction::Bottom, Arc::new(|| {}));
        // Code review MINOR (T156 fix round 1): confirm `Bottom` actually
        // reached the alignment's own last region rather than silently
        // failing (which would leave `top` at row 0 and `text.error` set -
        // rendering row 0 would then read only ~64 KiB and pass the bound
        // below trivially, without ever exercising it).
        assert!(
            compare.text.error.is_none(),
            "Bottom must not fail: {:?}",
            compare.text.error
        );
        assert_eq!(
            compare.text.top.region, last_region_idx,
            "Bottom must reach the alignment's own last region"
        );

        let palette = Palette::from(&crate::theme::LIGHT);
        let _ = render_text_body(&mut compare, &palette);
        assert!(
            compare.text.layout.end_visible,
            "the render must reach the end of the compared part from Bottom"
        );

        let total = left_bytes_read.get() + right_bytes_read.get();
        assert!(
            total < 2 * 1024 * 1024,
            "expected under 2 MiB handed out by the render sources, got {total}"
        );
    }

    /// Builds a `Compare` already in `ViewMode::Hex`, with its own `hex`
    /// `Alignment` computed synchronously (`diff::run`, no background
    /// thread, no real file) over `left_bytes`/`right_bytes` - the T158
    /// rendering tests below's own counterpart to [`compare_with_alignment`].
    fn compare_with_hex_alignment(id: u64, left_bytes: Vec<u8>, right_bytes: Vec<u8>) -> Compare {
        use crate::compare::diff::{run, Alignment, DiffEvent, Limits};
        use std::io::Cursor;
        use std::sync::atomic::AtomicBool;

        let left_len = left_bytes.len() as u64;
        let right_len = right_bytes.len() as u64;

        let mut left_for_run = FileSource::new(Box::new(Cursor::new(left_bytes.clone())), left_len);
        let mut right_for_run =
            FileSource::new(Box::new(Cursor::new(right_bytes.clone())), right_len);
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_for_run,
            &mut right_for_run,
            ViewMode::Hex,
            &Limits::DEFAULT,
            &cancel,
            &mut |event| {
                if let DiffEvent::Regions(regions) = event {
                    for region in regions {
                        alignment.push(region);
                    }
                }
            },
        )
        .expect("run");
        let status = if alignment.diff_indices().is_empty() {
            CompareStatus::Identical
        } else {
            CompareStatus::Differences { approximate: false }
        };

        let left_render = FileSource::new(Box::new(Cursor::new(left_bytes)), left_len);
        let right_render = FileSource::new(Box::new(Cursor::new(right_bytes)), right_len);
        let mut compare = Compare::test_only(
            id,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            left_render,
            right_render,
            ModeState::test_only(Alignment::new(), CompareStatus::Identical),
        );
        compare.mode = ViewMode::Hex;
        compare.hex = Some(ModeState::test_only(alignment, status));
        compare
    }

    /// Renders `show_hex_body` alone, straight on a `CentralPanel`, no
    /// window chrome - mirrors [`render_text_body`]'s own "call the render
    /// function directly" pattern.
    fn render_hex_body(compare: &mut Compare, palette: &Palette) -> egui::FullOutput {
        render_hex_body_with_input(compare, palette, windowed_input())
    }

    /// [`render_hex_body`]'s own parameterized form, for the horizontal
    /// position indicator's own tests below, which need a window wider
    /// than the default 1200px to confirm the indicator is hidden once a
    /// row actually fits.
    fn render_hex_body_with_input(
        compare: &mut Compare,
        palette: &Palette,
        input: egui::RawInput,
    ) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_hex_body(ui, compare, palette, Arc::new(|| {}))
            });
        });
        out.textures_delta.clear();
        out
    }

    /// T158 headless UI (code review MAJOR, round 1): at the default
    /// 1200x720 window size, a full 76-column Hex row (`hex_rows::
    /// row_char_width`) does not fit one pane's own text area - the
    /// horizontal position indicator (same visual as
    /// `scroll::byte_scroll_bar`'s own resting thumb: a `palette.
    /// muted_text` rect) must be painted so there is some on-screen hint
    /// that Right/Shift+wheel would reveal more.
    #[test]
    fn hex_body_shows_a_horizontal_position_indicator_when_a_row_does_not_fit() {
        let mut compare = compare_with_hex_alignment(32, vec![b'a'; 64], vec![b'b'; 64]);
        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_hex_body(&mut compare, &palette);
        let fills = collect_rect_fills(&out.shapes);
        assert!(
            fills.iter().any(|(_, c)| *c == palette.muted_text),
            "expected the horizontal indicator's own thumb to be painted at 1200px width"
        );
    }

    /// The same pair, in a window wide enough for a full row to fit (so
    /// `needs_h_indicator` is false) - no indicator thumb is painted at
    /// all.
    #[test]
    fn hex_body_hides_the_horizontal_position_indicator_once_a_row_fits() {
        let mut compare = compare_with_hex_alignment(33, vec![b'a'; 64], vec![b'b'; 64]);
        let palette = Palette::from(&crate::theme::LIGHT);
        let wide_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(2400.0, 720.0),
            )),
            ..Default::default()
        };
        let out = render_hex_body_with_input(&mut compare, &palette, wide_input);
        let fills = collect_rect_fills(&out.shapes);
        assert!(
            !fills.iter().any(|(_, c)| *c == palette.muted_text),
            "no indicator thumb must be painted once the row actually fits"
        );
    }

    /// ux-review MINOR, round 2: a *short* file (F37.5's own `abbb`/`bbb`
    /// worked example, every byte already visible in 4 cells) must not
    /// show the horizontal indicator at all, even at the default 1200px
    /// width - unlike the 64-byte (4-row) pair above, this one real row
    /// never needs the full 16-cell width `format_side` pads a short row
    /// out to with blank filler, so there is nothing actually hidden to
    /// hint at.
    #[test]
    fn hex_body_hides_the_indicator_for_a_short_file_even_though_it_would_show_for_a_full_row() {
        let mut compare = compare_with_hex_alignment(34, b"abbb".to_vec(), b"bbb".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let out = render_hex_body(&mut compare, &palette); // default 1200x720.
        let fills = collect_rect_fills(&out.shapes);
        assert!(
            !fills.iter().any(|(_, c)| *c == palette.muted_text),
            "a short file's own single, partly-empty row must not show the indicator"
        );
    }

    /// T158 headless UI (F37.5/F37.15): F37.5's own `abbb`/`bbb` Hex worked
    /// example - the left row starts with its own offset and bytes
    /// (`00000000  61 62 62 62`), the right row starts with the same
    /// offset, a gap, then the shared `bbb` bytes (`00000000     62 62
    /// 62`), cell 0 on the left carries a `diff_char` background, and the
    /// gap cell on the right carries a `diff_filler` one.
    #[test]
    fn hex_body_first_row_starts_with_offset_and_gap_cell_paints_diff_filler() {
        let mut compare = compare_with_hex_alignment(30, b"abbb".to_vec(), b"bbb".to_vec());
        let palette = Palette::from(&crate::theme::LIGHT);
        let colors = diff_colors(&palette);
        let out = render_hex_body(&mut compare, &palette);
        let shapes = collect_text_shapes(&out.shapes);

        let left_shape = shapes
            .iter()
            .find(|s| s.galley.job.text.starts_with("00000000  61 62 62 62"))
            .unwrap_or_else(|| {
                panic!(
                    "the left row must start with its own offset and bytes, got {:?}",
                    shapes
                        .iter()
                        .map(|s| &s.galley.job.text)
                        .collect::<Vec<_>>()
                )
            });
        assert!(
            highlighted_x_range(left_shape, colors.char).is_some(),
            "cell 0 ('a') must carry a diff_char background"
        );

        let right_shape = shapes
            .iter()
            .find(|s| s.galley.job.text.starts_with("00000000     62 62 62"))
            .unwrap_or_else(|| {
                panic!(
                    "the right row must start with its own offset, a gap, then the shared \
                     bytes, got {:?}",
                    shapes
                        .iter()
                        .map(|s| &s.galley.job.text)
                        .collect::<Vec<_>>()
                )
            });
        assert!(
            highlighted_x_range(right_shape, colors.filler).is_some(),
            "the gap cell must carry a diff_filler background"
        );
    }

    /// T158 headless UI (F37.1/F37.12): a real `Compare::open`, F2 pressed
    /// once - the status bar shows `Hex`, and the first row's own offset
    /// column (`00000000  `) is painted.
    #[test]
    fn f2_shows_hex_and_paints_the_first_row_offset() {
        let mut state = state_with_no_compares();
        let (_dir, compare) = compare_over_identical_files(31);
        state.compares.push(compare);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        // One further render to let the (near-instant) Hex job finish and
        // the first real row get painted.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
            if texts.iter().any(|t| t.starts_with("00000000  ")) {
                assert!(texts.iter().any(|t| t == "Hex"), "got {texts:?}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the first Hex row never showed its own offset, got {texts:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// An `EditedSource` pair of 64 MiB with one byte *inserted* in the
    /// middle (code review MINOR, round 1: an earlier version used
    /// `Edit::Replace`, which never exercises the gap/offset-drift path a
    /// real insertion takes - the design's own task text asks for "one
    /// inserted byte" specifically), in Hex mode: once the (synchronously-
    /// computed, for test speed) alignment is in hand, `Bottom` (F37.10's
    /// End) followed by one render hands out less than 2 MiB from the
    /// *render* `FileSource`s - mirrors
    /// `large_edited_source_pair_end_then_render_stays_under_two_mebibytes`
    /// exactly, `ViewMode::Hex`/[`render_hex_body`] in place of
    /// `ViewMode::Text`/[`render_text_body`].
    #[test]
    fn large_edited_source_pair_hex_end_then_render_stays_under_two_mebibytes() {
        use crate::compare::diff::{run, Alignment, DiffEvent, Edit, EditedSource, Limits};
        use std::cell::Cell;
        use std::rc::Rc;
        use std::sync::atomic::AtomicBool;

        const LEN: u64 = 64 * 1024 * 1024;
        const EDIT_AT: u64 = LEN / 2;

        let right_source_for_run =
            EditedSource::new(LEN, vec![(EDIT_AT, Edit::Insert(vec![b'!']))]);
        let right_len = right_source_for_run.len();
        assert_eq!(right_len, LEN + 1, "one inserted byte, one byte longer");

        let mut left_for_run = FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
        let mut right_for_run = FileSource::new(Box::new(right_source_for_run), right_len);
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_for_run,
            &mut right_for_run,
            ViewMode::Hex,
            &Limits::DEFAULT,
            &cancel,
            &mut |event| {
                if let DiffEvent::Regions(regions) = event {
                    for region in regions {
                        alignment.push(region);
                    }
                }
            },
        )
        .expect("run");
        assert!(
            !alignment.diff_indices().is_empty(),
            "sanity: the edit must produce a difference"
        );

        struct CountingReader<R> {
            inner: R,
            bytes_read: Rc<Cell<u64>>,
        }
        impl<R: std::io::Read> std::io::Read for CountingReader<R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.bytes_read.set(self.bytes_read.get() + n as u64);
                Ok(n)
            }
        }
        impl<R: std::io::Seek> std::io::Seek for CountingReader<R> {
            fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        let left_bytes_read = Rc::new(Cell::new(0u64));
        let right_bytes_read = Rc::new(Cell::new(0u64));
        let left_render = FileSource::new(
            Box::new(CountingReader {
                inner: EditedSource::new(LEN, Vec::new()),
                bytes_read: left_bytes_read.clone(),
            }),
            LEN,
        );
        let right_render = FileSource::new(
            Box::new(CountingReader {
                inner: EditedSource::new(LEN, vec![(EDIT_AT, Edit::Insert(vec![b'!']))]),
                bytes_read: right_bytes_read.clone(),
            }),
            right_len,
        );

        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            left_render,
            right_render,
            ModeState::test_only(Alignment::new(), CompareStatus::Identical),
        );
        compare.mode = ViewMode::Hex;
        let hex_status = CompareStatus::Differences { approximate: false };
        compare.hex = Some(ModeState::test_only(alignment, hex_status));

        compare.apply(CompareAction::Bottom, Arc::new(|| {}));
        assert_eq!(
            compare.hex.as_ref().unwrap().top.region,
            0,
            "Hex's own TextPos.region is always 0 (ModeState's own doc comment)"
        );
        assert!(
            compare.hex.as_ref().unwrap().top.at > 0,
            "Bottom must move away from row 0 for a 64 MiB pair, got {:?}",
            compare.hex.as_ref().unwrap().top
        );

        let palette = Palette::from(&crate::theme::LIGHT);
        let _ = render_hex_body(&mut compare, &palette);
        assert!(
            compare.hex.as_ref().unwrap().layout.end_visible,
            "the render must reach the end of the compared part from Bottom"
        );

        let total = left_bytes_read.get() + right_bytes_read.get();
        assert!(
            total < 2 * 1024 * 1024,
            "expected under 2 MiB handed out by the render sources, got {total}"
        );
    }
}
