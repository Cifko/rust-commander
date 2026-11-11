//! File compare (F37, Shift+F2): a side-by-side, synced-scroll diff viewer
//! for the two files under the main window's panel cursors. This module
//! tree is built task by task (T152-T159).
//!
//! `diff.rs` (T153) is the egui-free diff core: [`diff::run`] compares two
//! [`crate::viewer::FileSource`]s and reports the result as a stream of
//! [`diff::DiffEvent`]s, so it can run on a background thread (F37.8/F37.9)
//! with no dependency on `egui` or any UI type.
//!
//! `worker.rs` (T154) runs [`diff::run`] on its own thread, one [`worker::Job`]
//! per compare window and mode (Q187). This file (T154) adds the
//! window-facing model on top of both: [`Compare`], one per open compare
//! window, and [`ModeState`], one per mode (Text always built by
//! [`Compare::open`]; Hex only once [`Compare::ensure_hex`] is first
//! called, F37.12's lazy build) - still with no `egui` dependency; T155
//! onward adds the window shell and the rest of the UI on top of this.
//!
//! `refine.rs` (T157) is Text mode's own character-level diff (F37.7), on
//! top of a `Diff` region's bytes rather than `diff::run`'s own display
//! lines: [`ModeState::refine_cache`] is the LRU `ui/compare_view.rs`'s
//! renderer fills lazily, one region at a time, as it draws them.

pub mod diff;
pub mod hex_rows;
pub mod refine;
pub mod text_rows;
pub mod worker;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::viewer::hex::BYTES_PER_ROW;
use crate::viewer::source::FileSource;
use crate::viewer::text;
use crate::viewer::ViewMode;

use diff::{Alignment, DiffEvent, Region, RegionKind};
use refine::RefineCache;
use text_rows::TextPos;
use worker::{Job, JobMsg};

/// The keyboard actions a compare window understands (F37.10), mapped from a
/// key event by `ui/keys.rs::map_compare_key` - `Compare`'s own counterpart
/// to `viewer::ViewerAction` (T131), extended with `NextDiff`/`PrevDiff`
/// (F37.13, Q186) and `ScrollLeft`/`ScrollRight` (F37.10's Hex-only sideways
/// scroll). `Close` is applied by the caller (`ui/compare_view.rs`), not by
/// any method on `Compare` - closing a compare window means dropping its
/// `Compare` (and so its two render `FileSource`s and any still-running
/// `Job`), which `AppState::close_compare` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareAction {
    ToggleMode,
    Close,
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
    NextDiff,
    PrevDiff,
    ScrollLeft,
    ScrollRight,
}

/// One compare window's state (F37.1/F37.3): both sides' render
/// [`FileSource`]s (F37.9 - distinct from the worker's own, opened again
/// inside its own thread, F37.9's "the worker opens its own `FileSource`
/// for each side"), the pane mode and each mode's own comparison progress.
pub struct Compare {
    pub id: u64,
    pub left_path: PathBuf,
    pub right_path: PathBuf,
    pub mode: ViewMode,
    pub left: FileSource,
    pub right: FileSource,
    pub text: ModeState,
    pub hex: Option<ModeState>,
    /// Set on construction (F37.1: "gets keyboard focus when it opens"),
    /// the same one-shot-flag convention `viewer::Viewer::focus_pending`
    /// already uses.
    pub focus_pending: bool,
    /// Whether `left_path`/`right_path` are the same file (Q189:
    /// `std::fs::canonicalize` equal) - decided once, in [`Compare::open`],
    /// and reused by [`Compare::ensure_hex`] so Hex mode gets the same
    /// instant `Identical` with no job, rather than re-running (and
    /// potentially disagreeing with, if the file was renamed in between)
    /// the canonicalize check.
    same_file: bool,
    /// F37.13's own status-bar state: `Some(i)` is the index (into the
    /// *current mode's* `Alignment::diff_indices()`, at the moment `N`/`P`
    /// last moved `top`) the status bar shows as `Difference <i+1> of <n>`
    /// in place of the ordinary `<n> differences` text
    /// (`ui/compare_view.rs::mode_state_text`). `None` otherwise. Set by
    /// [`Compare::apply`]'s `NextDiff`/`PrevDiff` handling whenever either
    /// actually moves `top` (left unchanged on a no-op, F37.13: "Either does
    /// nothing when there is no such difference" - "nothing" includes the
    /// status, not just `top`), and cleared by every other action
    /// (`Compare::apply`'s own top, before its match) and by the scroll-bar
    /// drag (`Compare::scroll_to_weight_fraction`/`scroll_to_row_fraction`,
    /// which `ui/compare_view.rs`'s drag handling calls directly rather than
    /// through `apply`). This is on `Compare`, not `ModeState`, since F37.13
    /// gives it one meaning *for the window*, not independently per mode -
    /// switching Text/Hex (`ToggleMode`, itself one of the "every other
    /// movement" actions `apply`'s own top clears for) always starts over,
    /// since the two modes' own `Alignment`s - and so their own
    /// `diff_indices()` - are entirely independent.
    current_diff: Option<usize>,
}

/// One mode's (Text or Hex) own comparison progress (F37.5/F37.8): the
/// alignment built so far, the status it implies, and the background
/// [`Job`] computing it, if one is still running.
///
/// T156 (F37.4/F37.10) adds the Text-mode scroll/view state: `top`, `layout`,
/// `error`, `action_error_pending` and `wheel_remainder`, following
/// `viewer::Viewer`'s own T132 fields and rules exactly (see each field's own
/// doc comment for the mapping). These same fields exist on a Hex `ModeState`
/// too (`ModeState` is one type for both modes); T158 gives them their own
/// Hex meaning: `top`/`layout.page_end` reuse [`TextPos`] with `region`
/// always 0 and `at` a weight-cell offset (always a multiple of
/// [`BYTES_PER_ROW`]) rather than a region-relative row, since Hex has no
/// per-region addressing to track (`hex_rows::cells_for_row`'s own doc
/// comment) - simpler, per this task's own text, "fixed-width rows, no
/// variable line lengths". `h_offset`/`h_wheel_remainder` (T158) are new,
/// Hex-only fields for F37.10's sideways scroll.
pub struct ModeState {
    pub alignment: Alignment,
    pub status: CompareStatus,
    /// Whether any [`DiffEvent::Approximate`] has arrived yet (F37.8:
    /// "whenever a deadline was hit or a resync ran, the status adds
    /// ` (approximate)`") - sticky until `Done`, since a window earlier in
    /// the file that needed a resync or hit its deadline must still mark
    /// the final result, even once later windows go back to committing
    /// normally.
    approximate: bool,
    job: Option<Job>,
    /// The top row shown (F37.4), mirroring `Viewer::top`'s own "always a
    /// display-line start" invariant - here, always a valid [`TextPos`] into
    /// `alignment` (or `TextPos::default()`, region 0 row 0, before anything
    /// has been laid out or for an empty alignment).
    pub top: TextPos,
    /// What the renderer last measured about the page it drew from `top`
    /// (`Viewer::layout`'s own doc comment, T132) - set through
    /// [`ModeState::note_layout`].
    pub layout: TextLayout,
    /// Mirrors `Viewer::error` (F37.9): set when a read made while moving
    /// `top` or rendering the current page fails. A later successful move or
    /// render clears it.
    pub error: Option<String>,
    /// Mirrors `Viewer::action_error_pending` (T132 fix round 3/4's rule,
    /// F37.9): `true` on a fresh *movement*-origin error, so that same
    /// frame's own trivial render of the still-unchanged `top` cannot
    /// clobber it before the next movement that actually succeeds.
    pub action_error_pending: bool,
    /// Mirrors `Viewer::wheel_remainder` (F36.5/T132): the leftover fraction
    /// of a `Point`-unit wheel delta, carried to the next event.
    pub wheel_remainder: f32,
    /// Hex only (T158, F37.10): the shared horizontal scroll offset, in
    /// character columns - both panes draw with this same offset, since
    /// there is no per-pane `ScrollArea` (`hex_rows::clamp_h_offset`'s own
    /// doc comment has the clamp rule). Always 0 in Text mode, where Left/
    /// Right do nothing (F37.10: "lines wrap").
    pub h_offset: u64,
    /// Hex only (T158): the leftover fraction of a `Point`-unit Shift+wheel
    /// delta, carried to the next event - the horizontal counterpart of
    /// `wheel_remainder`, kept separate so accumulating one axis's
    /// fractional scroll never bleeds into the other's.
    pub h_wheel_remainder: f32,
    /// F37.7's own LRU of already-[`refine::refine`]d `Diff` regions, keyed
    /// by region index (`refine::RefineCache`'s own doc comment) -
    /// `ui/compare_view.rs`'s renderer fills it lazily, the first time a
    /// region is actually drawn, and [`Compare::apply`]'s `ToggleMode` drops
    /// it. Always present, but only ever filled in `ViewMode::Text` - a Hex
    /// `ModeState` (T158 on) simply never draws into it.
    pub refine_cache: RefineCache,
    /// F37.12's "no progress at all yet" case (code review MAJOR, round 1,
    /// corrected design text): a target byte position from the *other*
    /// mode's own top, set by [`Compare::apply`]'s `ToggleMode` handling
    /// only when this mode's own job had made literally no progress at the
    /// moment of the switch (`alignment.total_weight() == 0`) - resolving
    /// to row 0 right then, rather than waiting, would be wrong far more
    /// often than not, since `ensure_hex`'s job is only ever spawned in
    /// that very same frame. [`Compare::poll`] resolves it (through
    /// [`Compare::resolve_pending_targets`]) the first later frame
    /// [`hex_rows::left_covers`]/[`right_covers`] says this mode's
    /// alignment actually reaches it; any user-driven movement clears it
    /// instead (every `apply_*_movement`/`apply_hex_scroll_delta`/
    /// `scroll_to_*_fraction`), so a later resolution can never yank the
    /// view out from under somewhere the user has since moved to.
    pending_target: Option<PendingTarget>,
}

/// [`ModeState::pending_target`]'s own type: a byte offset on one side (the
/// side that had a real byte at the old top row - F37.12's own "when the
/// left side has only filler or gaps in that row, the right side's byte is
/// used" rule, `Compare::hex_top_from_text`/`Compare::text_top_from_hex`'s
/// own doc comments), waiting for the *other* mode's alignment to compute
/// far enough to turn it into a real row.
#[derive(Debug, Clone, Copy)]
struct PendingTarget {
    byte_offset: u64,
    use_left: bool,
}

/// [`ModeState::layout`]'s own type (T156): the Text-mode counterpart of
/// `viewer::PageLayout` (T132), with [`TextPos`] in place of a plain byte
/// offset for `page_end`, since a compare row's own "next" position can only
/// be expressed through [`text_rows::next_row`], not arithmetic alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextLayout {
    /// The fully shown rows on the last rendered page - at least 1 (F37.6's
    /// own "a first line taller than the area is still drawn, clipped, and
    /// counts as 1", mirroring F36.6).
    pub page_rows: usize,
    /// The row right after the last fully shown one - where `PageDown` moves
    /// `top` to.
    pub page_end: TextPos,
    /// Whether the last rendered page's last row reached the end of what has
    /// been compared so far (F37.10: "Scrolling down stops once the end of
    /// the compared part is fully visible") - not necessarily the real end
    /// of the file while the comparison is still running.
    pub end_visible: bool,
    /// Hex only (T158): how many character columns of one pane's own F36.7
    /// row text fit at the last render - [`hex_rows::clamp_h_offset`]'s own
    /// "the pane's" half of F37.10's sideways-scroll clamp. 0 before Hex
    /// has ever been rendered - *not* the same as clamping to offset 0
    /// (code review MINOR, round 1: an earlier version of this comment
    /// claimed that); `clamp_h_offset(_, width, 0)` only clamps down to
    /// `row_char_width(width)`, the row's own *full* width, since `0`
    /// visible columns subtracts nothing from it. Harmless in practice (the
    /// very next real render re-clamps to the actual, much narrower, pane
    /// width before anything is painted), but worth being accurate about.
    pub visible_columns: usize,
}

impl Default for TextLayout {
    fn default() -> Self {
        Self {
            page_rows: 1,
            page_end: TextPos::default(),
            end_visible: false,
            visible_columns: 0,
        }
    }
}

/// A mode's comparison status (F37.5/F37.8/F37.9), shown in the status bar
/// (F37.11, a later task). `Identical` is reached either instantly, for
/// the same-file shortcut (Q189), or at `Done` once a real comparison
/// finds no `Diff` region at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareStatus {
    Running { done: u64 },
    Identical,
    Differences { approximate: bool },
    Stopped,
    Failed(String),
}

impl ModeState {
    /// The same-file shortcut (Q189): one `Equal` region spanning the
    /// whole file, `Identical`, no job.
    fn identical(len: u64) -> Self {
        let mut alignment = Alignment::new();
        if len > 0 {
            alignment.push(Region {
                left: 0..len,
                right: 0..len,
                kind: RegionKind::Equal,
            });
        }
        ModeState {
            alignment,
            status: CompareStatus::Identical,
            approximate: false,
            job: None,
            top: TextPos::default(),
            layout: TextLayout::default(),
            error: None,
            action_error_pending: false,
            wheel_remainder: 0.0,
            h_offset: 0,
            h_wheel_remainder: 0.0,
            refine_cache: RefineCache::new(),
            pending_target: None,
        }
    }

    /// A freshly spawned comparison: an empty alignment, `Running { done: 0 }`.
    fn running(job: Job) -> Self {
        ModeState {
            alignment: Alignment::new(),
            status: CompareStatus::Running { done: 0 },
            approximate: false,
            job: Some(job),
            top: TextPos::default(),
            layout: TextLayout::default(),
            error: None,
            action_error_pending: false,
            wheel_remainder: 0.0,
            h_offset: 0,
            h_wheel_remainder: 0.0,
            refine_cache: RefineCache::new(),
            pending_target: None,
        }
    }

    /// Records what the renderer just measured about the page it drew from
    /// `top` (mirrors `Viewer::note_layout`, T132) - read back by
    /// `Compare`'s own `PageUp`/`PageDown`/`Bottom` and the status bar's `%`.
    /// `visible_columns` (T158, Hex only) is left unchanged - a Text render
    /// never measures it, and a Hex render sets it separately through
    /// [`ModeState::set_visible_columns`], called once up front rather than
    /// threaded through every call site of this function (most of which,
    /// mirroring `viewer::Viewer::note_layout`'s own shape, predate Hex
    /// having any use for it at all).
    pub fn note_layout(&mut self, page_rows: usize, page_end: TextPos, end_visible: bool) {
        self.layout = TextLayout {
            page_rows: page_rows.max(1),
            page_end,
            end_visible,
            visible_columns: self.layout.visible_columns,
        };
    }

    /// Hex only (T158): records how many character columns fit in one pane
    /// at the last render - [`TextLayout::visible_columns`]'s own doc
    /// comment.
    pub fn set_visible_columns(&mut self, visible_columns: usize) {
        self.layout.visible_columns = visible_columns;
    }

    /// Drains `job`'s channel into `alignment`/`status`/`approximate`
    /// ([`Compare::poll`]'s own per-mode work). Does nothing once `job` is
    /// already `None` - no comparison running, either the same-file
    /// shortcut or one that already finished.
    ///
    /// If the channel comes back disconnected with no terminal message of
    /// its own (`Stopped`/`Done`/`Failed`) having arrived in this same
    /// batch, the worker thread exited early - most plausibly a panic,
    /// since a normal finish always sends one of those first (review
    /// finding 1, T154). Without this, `status` would otherwise stay
    /// stuck at whatever `Running { .. }` it last saw, forever, since
    /// nothing would ever again call `job.drain()` for new messages that
    /// are never coming.
    fn poll(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let (messages, disconnected) = job.drain();
        let mut finished = false;
        for msg in messages {
            match msg {
                JobMsg::Event(DiffEvent::Regions(regions)) => {
                    for region in regions {
                        self.alignment.push(region);
                    }
                }
                JobMsg::Event(DiffEvent::Progress { done }) => {
                    if matches!(self.status, CompareStatus::Running { .. }) {
                        self.status = CompareStatus::Running { done };
                    }
                }
                JobMsg::Event(DiffEvent::Approximate) => {
                    self.approximate = true;
                }
                JobMsg::Event(DiffEvent::Stopped) => {
                    self.status = CompareStatus::Stopped;
                    finished = true;
                }
                JobMsg::Event(DiffEvent::Done) => {
                    self.status = if self.alignment.diff_indices().is_empty() {
                        CompareStatus::Identical
                    } else {
                        CompareStatus::Differences {
                            approximate: self.approximate,
                        }
                    };
                    finished = true;
                }
                JobMsg::Failed(message) => {
                    self.status = CompareStatus::Failed(message);
                    finished = true;
                }
            }
        }
        if disconnected && !finished {
            self.status = CompareStatus::Failed("comparison stopped unexpectedly".to_string());
            finished = true;
        }
        if finished {
            self.job = None;
        }
    }
}

impl Compare {
    /// Opens `left_path`/`right_path` (F37.1): both render [`FileSource`]s,
    /// left first - the `Err` carries whichever path failed to open, for
    /// the caller to turn into F37.2's message. If the two paths are the
    /// same file (Q189), Text mode starts `Identical` with no job;
    /// otherwise it spawns the Text comparison right away.
    pub fn open(
        id: u64,
        left_path: PathBuf,
        right_path: PathBuf,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Compare, (PathBuf, io::Error)> {
        let left = FileSource::open(&left_path).map_err(|e| (left_path.clone(), e))?;
        let right = FileSource::open(&right_path).map_err(|e| (right_path.clone(), e))?;

        let same_file = canonicalize_eq(&left_path, &right_path);
        let text = if same_file {
            ModeState::identical(left.len())
        } else {
            ModeState::running(Job::spawn(
                left_path.clone(),
                right_path.clone(),
                ViewMode::Text,
                repaint,
            ))
        };

        Ok(Compare {
            id,
            left_path,
            right_path,
            mode: ViewMode::Text,
            left,
            right,
            text,
            hex: None,
            focus_pending: true,
            same_file,
            current_diff: None,
        })
    }

    /// Drains both modes' channels into their `Alignment`/`status`
    /// ([`ModeState::poll`]). Called once per frame.
    pub fn poll(&mut self) {
        self.text.poll();
        if let Some(hex) = &mut self.hex {
            hex.poll();
        }
        self.resolve_pending_targets();
    }

    /// Resolves each mode's own [`ModeState::pending_target`], if any, once
    /// its alignment has computed far enough to actually cover it
    /// (F37.12's own "no progress at all yet" case, [`ModeState::
    /// pending_target`]'s own doc comment) - called every frame from
    /// [`Compare::poll`], right after both modes' jobs have had a chance to
    /// add whatever regions they just produced. Needs `&mut self.left`/
    /// `&mut self.right` (the Text side's own [`hex_rows::text_pos_at_byte`]
    /// reads a real display line to snap to), unlike
    /// [`ModeState::poll`] itself, which is why this lives on `Compare`
    /// rather than on `ModeState`.
    ///
    /// *Corrected (code review MAJOR, round 2):* a target the job will
    /// *never* actually reach - `Stopped` (F37.8's 100,000-difference cap),
    /// `Failed`, or a shrink that moves the alignment's own end short of
    /// the old offset - used to leave `pending_target` set forever, parking
    /// the view at row 0 indefinitely instead of ever falling back to
    /// F37.12's own "the top is the last row compared so far" rule. Now,
    /// once that mode's own `job` has become `None` (finished, one way or
    /// another) with the target still not covered, this resolves to the
    /// last row actually compared ([`Compare::text_last_row`] for Text,
    /// `row_count(total) - 1` for Hex) and clears `pending_target`, instead
    /// of waiting on coverage that is never coming.
    fn resolve_pending_targets(&mut self) {
        if let Some(pending) = self.text.pending_target {
            let covered = if pending.use_left {
                hex_rows::left_covers(&self.text.alignment, pending.byte_offset)
            } else {
                hex_rows::right_covers(&self.text.alignment, pending.byte_offset)
            };
            if covered {
                let result = if pending.use_left {
                    hex_rows::text_pos_at_byte(
                        &self.text.alignment,
                        pending.byte_offset,
                        true,
                        &mut self.left,
                    )
                } else {
                    hex_rows::text_pos_at_byte(
                        &self.text.alignment,
                        pending.byte_offset,
                        false,
                        &mut self.right,
                    )
                };
                self.text.pending_target = None;
                match result {
                    Ok(Some(pos)) => self.text.top = pos,
                    Ok(None) => {}
                    Err(e) => {
                        self.text.error = Some(self.conversion_error_message(pending.use_left, &e))
                    }
                }
            } else if self.text.job.is_none() {
                // The job is done (or never ran) and still never reached
                // it - fall back rather than staying pending forever.
                match self.text_last_row() {
                    Ok(pos) => self.text.top = pos,
                    Err(e) => {
                        self.text.error = Some(self.conversion_error_message(pending.use_left, &e))
                    }
                }
                self.text.pending_target = None;
            }
        }
        if let Some(hex) = self.hex.as_mut() {
            if let Some(pending) = hex.pending_target {
                let covered = if pending.use_left {
                    hex_rows::left_covers(&hex.alignment, pending.byte_offset)
                } else {
                    hex_rows::right_covers(&hex.alignment, pending.byte_offset)
                };
                if covered {
                    let cell = if pending.use_left {
                        hex_rows::cell_at_left_byte(&hex.alignment, pending.byte_offset)
                    } else {
                        hex_rows::cell_at_right_byte(&hex.alignment, pending.byte_offset)
                    };
                    if let Some(cell) = cell {
                        let total = hex.alignment.total_weight();
                        let rows = hex_rows::row_count(total);
                        let row = (cell / BYTES_PER_ROW).min(rows.saturating_sub(1));
                        hex.top = TextPos {
                            region: 0,
                            at: row * BYTES_PER_ROW,
                        };
                    }
                    hex.pending_target = None;
                } else if hex.job.is_none() {
                    // The job is done (or never ran) and still never
                    // reached it - fall back rather than staying pending
                    // forever.
                    let total = hex.alignment.total_weight();
                    let rows = hex_rows::row_count(total);
                    hex.top = TextPos {
                        region: 0,
                        at: rows.saturating_sub(1) * BYTES_PER_ROW,
                    };
                    hex.pending_target = None;
                }
            }
        }
    }

    /// Starts the Hex comparison the first time it is needed (F37.12: Text
    /// is always compared right away since the window opens in it, but Hex
    /// only once the user actually switches to it). Builds the same
    /// instant `Identical` state [`Compare::open`] did for Text, with no
    /// job, when the two paths are the same file (Q189).
    pub fn ensure_hex(&mut self, repaint: Arc<dyn Fn() + Send + Sync>) {
        if self.hex.is_some() {
            return;
        }
        let state = if self.same_file {
            ModeState::identical(self.left.len())
        } else {
            ModeState::running(Job::spawn(
                self.left_path.clone(),
                self.right_path.clone(),
                ViewMode::Hex,
                repaint,
            ))
        };
        self.hex = Some(state);
    }

    /// F37.13's own status-bar hook: [`Compare::current_diff`]'s own doc
    /// comment has the full rule. Read by `ui/compare_view.rs::
    /// mode_state_text`, which lives in a different module and so cannot
    /// reach the private field directly.
    pub fn current_diff(&self) -> Option<usize> {
        self.current_diff
    }

    /// Applies one [`CompareAction`] (T156/T158/T159). `ToggleMode` flips
    /// `mode`, starts the Hex comparison the first time it lands on `Hex`
    /// ([`Compare::ensure_hex`], F37.12's lazy build), and then moves the
    /// *new* mode's own `top` to F37.12's "keep the place" position
    /// ([`Compare::hex_top_from_text`]/[`Compare::text_top_from_hex`]) -
    /// moved here from `ui/compare_view.rs`'s own former
    /// `apply_compare_action` (T155), now alongside the movement actions,
    /// the same single-`apply`-method shape `viewer::Viewer::apply` already
    /// has. `Close` is handled by the caller (`ui/compare_view.rs`), not
    /// here, mirroring `Viewer::apply`'s own doc comment on why. The six
    /// movement actions move `top` in whichever mode is current
    /// (`Compare::apply_text_movement`/[`Compare::apply_hex_movement`]).
    /// `ScrollLeft`/`ScrollRight` (T158) move `hex.h_offset` by F37.10's ±4
    /// columns, a no-op in Text mode ("lines wrap"). `NextDiff`/`PrevDiff`
    /// (F37.13, T159) are [`Compare::apply_next_diff`]/[`Compare::
    /// apply_prev_diff`].
    ///
    /// F37.13: "After N or P, the status shows `Difference <i> of <n>`. Any
    /// other movement brings back `<n> differences`." - every action other
    /// than `NextDiff`/`PrevDiff` themselves clears [`Compare::current_diff`]
    /// here, up front, before the match below even runs (including
    /// `ToggleMode`: the two modes' own `Alignment`s are independent, so an
    /// index into one's `diff_indices()` means nothing in the other's). The
    /// scroll bar's drag (`Compare::scroll_to_weight_fraction`/
    /// `scroll_to_row_fraction`) and the Hex sideways wheel/`ScrollLeft`/
    /// `ScrollRight` path (`Compare::apply_hex_scroll_delta`) do not run
    /// through this method at all (`ui/compare_view.rs` calls them
    /// directly), so each clears `current_diff` itself too.
    pub fn apply(&mut self, action: CompareAction, repaint: Arc<dyn Fn() + Send + Sync>) {
        if !matches!(action, CompareAction::NextDiff | CompareAction::PrevDiff) {
            self.current_diff = None;
        }
        match action {
            CompareAction::ToggleMode => {
                let old_mode = self.mode;
                self.mode = match self.mode {
                    ViewMode::Text => ViewMode::Hex,
                    ViewMode::Hex => ViewMode::Text,
                };
                match (old_mode, self.mode) {
                    (ViewMode::Text, ViewMode::Hex) => {
                        self.ensure_hex(repaint);
                        self.hex_top_from_text();
                    }
                    (ViewMode::Hex, ViewMode::Text) => {
                        self.text_top_from_hex();
                    }
                    (ViewMode::Text, ViewMode::Text) | (ViewMode::Hex, ViewMode::Hex) => {
                        unreachable!("ToggleMode always flips mode just above")
                    }
                }
                // F37.7: "dropped on mode switch" - every switch, either
                // direction, rather than only away from Text, since the
                // cache's own value is only ever meaningful while Text mode
                // is actually what is on screen.
                self.text.refine_cache.clear();
            }
            CompareAction::Close => {}
            CompareAction::LineUp
            | CompareAction::LineDown
            | CompareAction::PageUp
            | CompareAction::PageDown
            | CompareAction::Top
            | CompareAction::Bottom => match self.mode {
                ViewMode::Text => {
                    // `TextMovement::from_action` can only return `None` for
                    // the other six `CompareAction` variants, all already
                    // handled by this match's other arms - never reachable
                    // here, but expressed this way (mirroring
                    // `viewer::TextMovement::from_action`'s own doc comment)
                    // so the compiler, not a runtime catch-all, is what
                    // checks that.
                    if let Some(movement) = TextMovement::from_action(action) {
                        self.apply_text_movement(movement);
                    }
                }
                ViewMode::Hex => {
                    if let Some(movement) = HexMovement::from_action(action) {
                        self.apply_hex_movement(movement);
                    }
                }
            },
            CompareAction::NextDiff => self.apply_next_diff(),
            CompareAction::PrevDiff => self.apply_prev_diff(),
            CompareAction::ScrollLeft | CompareAction::ScrollRight => {
                if self.mode == ViewMode::Hex {
                    let delta: i64 = if action == CompareAction::ScrollRight {
                        4
                    } else {
                        -4
                    };
                    self.apply_hex_scroll_delta(delta);
                }
            }
        }
    }

    /// F37.13's `N` (`CompareAction::NextDiff`): [`Compare::
    /// apply_text_next_diff`] or [`Compare::apply_hex_next_diff`], whichever
    /// mode is current.
    fn apply_next_diff(&mut self) {
        match self.mode {
            ViewMode::Text => self.apply_text_next_diff(),
            ViewMode::Hex => self.apply_hex_next_diff(),
        }
    }

    /// [`Compare::apply_next_diff`]'s own mirror for `P`
    /// (`CompareAction::PrevDiff`).
    fn apply_prev_diff(&mut self) {
        match self.mode {
            ViewMode::Text => self.apply_text_prev_diff(),
            ViewMode::Hex => self.apply_hex_prev_diff(),
        }
    }

    /// F37.13's `N` in Text mode: moves `top` to the first row of the first
    /// difference whose own first row (`Alignment::diff_indices()`'s own
    /// index, turned into `TextPos { region: idx, at: 0 }` - every such
    /// index is a `Diff` region, whose own first row this task's own text
    /// gives as exactly that) is strictly after `top`, comparing
    /// `(region, at)` pairs - a valid total order matching document order:
    /// across two different regions it is exactly the regions' own
    /// sequential order, and within the *same* region (only possible here
    /// when `top` is already inside the very `Diff` region being tested)
    /// both `at` values share that one region's own meaning, so comparing
    /// them directly is still correct.
    ///
    /// Clamped to [`Compare::text_bottom_target`] - "the move is clamped by
    /// whatever `Bottom`'s own target already is" (this task's own text,
    /// reusing rather than reimplementing it) - matching F37.13's own
    /// 100-line/20-row-window example's third `N` ("gives 80 (End's
    /// limit)", not the real difference's own row 90). Does nothing at
    /// all (no change to `top`, `current_diff`, or anything else) when
    /// there is no such difference (F37.13: "Either does nothing").
    fn apply_text_next_diff(&mut self) {
        let diffs = self.text.alignment.diff_indices();
        let top_region = self.text.top.region;
        let Some((index, &region_idx)) =
            diffs.iter().enumerate().find(|(_, &idx)| idx > top_region)
        else {
            return;
        };
        self.goto_text_diff(
            index,
            TextPos {
                region: region_idx,
                at: 0,
            },
        );
    }

    /// F37.13's `P` in Text mode: the mirror of [`Compare::
    /// apply_text_next_diff`] - the *last* difference whose own first row
    /// is strictly before `top`. Unlike `N`, this can land on the very
    /// region `top` is already inside: if `top` is itself partway through a
    /// `Diff` region (`top.at > 0`), that region's own first row (`at: 0`)
    /// is still strictly before `top` by F37.13's own literal wording ("the
    /// last difference that starts above the current top row"), so `P`
    /// from the middle of a difference jumps to that same difference's own
    /// start rather than skipping over it to an earlier one.
    fn apply_text_prev_diff(&mut self) {
        let diffs = self.text.alignment.diff_indices();
        let top = self.text.top;
        let found = diffs
            .iter()
            .enumerate()
            .rev()
            .find(|&(_, &idx)| idx < top.region || (idx == top.region && top.at > 0));
        let Some((index, &region_idx)) = found else {
            return;
        };
        self.goto_text_diff(
            index,
            TextPos {
                region: region_idx,
                at: 0,
            },
        );
    }

    /// Shared by [`Compare::apply_text_next_diff`]/[`Compare::
    /// apply_text_prev_diff`]: moves `top` to `candidate`, clamped to
    /// [`Compare::text_bottom_target`], and records `index` (`candidate`'s
    /// own position within `diff_indices()`) as [`Compare::current_diff`]
    /// for the status bar - through [`Compare::finish_text_move`] for the
    /// same pending-target/error handling every other Text movement already
    /// has. A read error while computing the clamp target is reported the
    /// same way any other failed Text movement is, and leaves
    /// `current_diff` untouched (the move itself did not happen).
    fn goto_text_diff(&mut self, index: usize, candidate: TextPos) {
        let bottom = match self.text_bottom_target() {
            Ok(bottom) => bottom,
            Err(e) => {
                self.finish_text_move(Err(e));
                return;
            }
        };
        let new_top = if (candidate.region, candidate.at) > (bottom.region, bottom.at) {
            bottom
        } else {
            candidate
        };
        self.finish_text_move(Ok(Some(new_top)));
        self.current_diff = Some(index);
    }

    /// F37.13's `N` in Hex mode: the mirror of [`Compare::
    /// apply_text_next_diff`] over Hex's own row-level granularity - "Hex:
    /// the cell start / 16" (this task's own text): a difference's own
    /// first row is `alignment.weight_start(idx) / BYTES_PER_ROW`, compared
    /// against `top`'s own row (`top.at / BYTES_PER_ROW` - Hex's own
    /// `TextPos` always has `region: 0`, `ModeState`'s own doc comment). A
    /// no-op if `self.hex` is not yet built (mirrors [`Compare::
    /// apply_hex_movement`]'s own doc comment on why that is not reachable
    /// in practice) or there is no such row.
    fn apply_hex_next_diff(&mut self) {
        let Some(hex) = self.hex.as_ref() else {
            return;
        };
        let current_row = hex.top.at / BYTES_PER_ROW;
        let found = hex
            .alignment
            .diff_indices()
            .iter()
            .enumerate()
            .find_map(|(i, &idx)| {
                let row = hex.alignment.weight_start(idx) / BYTES_PER_ROW;
                (row > current_row).then_some((i, row))
            });
        let Some((index, row)) = found else {
            return;
        };
        self.goto_hex_diff(index, row);
    }

    /// [`Compare::apply_hex_next_diff`]'s own mirror for `P` - the *last*
    /// difference whose own first row is strictly before `top`'s row.
    /// Unlike Text mode's own [`Compare::apply_text_prev_diff`], there is no
    /// "already inside this very difference, but not at its own first row"
    /// case to consider here: Hex's own `top` is always a whole row's own
    /// start, and a difference's own first row either *is* that same row
    /// (excluded, same as `N`) or a different one - a `Diff` region's own
    /// cells do not individually carry a row index the way a Text `Diff`
    /// region's lines do, so there is no analogous "row 0 of this same
    /// difference" position for `top` to be already past.
    fn apply_hex_prev_diff(&mut self) {
        let Some(hex) = self.hex.as_ref() else {
            return;
        };
        let current_row = hex.top.at / BYTES_PER_ROW;
        let found = hex
            .alignment
            .diff_indices()
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, &idx)| {
                let row = hex.alignment.weight_start(idx) / BYTES_PER_ROW;
                (row < current_row).then_some((i, row))
            });
        let Some((index, row)) = found else {
            return;
        };
        self.goto_hex_diff(index, row);
    }

    /// Shared by [`Compare::apply_hex_next_diff`]/[`Compare::
    /// apply_hex_prev_diff`]: moves `hex.top` to `row`, clamped to
    /// [`hex_rows::max_top_row`] - the same bound [`Compare::
    /// apply_hex_movement`]'s own `Bottom` uses - and records `index` as
    /// [`Compare::current_diff`].
    fn goto_hex_diff(&mut self, index: usize, row: u64) {
        let Some(hex) = self.hex.as_mut() else {
            return;
        };
        let total = hex.alignment.total_weight();
        let page_rows = hex.layout.page_rows.max(1) as u64;
        let max_row = hex_rows::max_top_row(total, page_rows);
        hex.top = TextPos {
            region: 0,
            at: row.min(max_row) * BYTES_PER_ROW,
        };
        hex.error = None;
        hex.action_error_pending = false;
        hex.pending_target = None;
        self.current_diff = Some(index);
    }

    /// The six movement actions' Text-mode rules (F37.10), mirroring
    /// `viewer::Viewer::apply_text_movement`'s own shape with
    /// [`text_rows::next_row`]/[`text_rows::prev_row`] in place of
    /// `text::line_at`/`text::prev_line_start` directly: `LineDown`/
    /// `PageDown` do nothing once `text.layout.end_visible` (F37.10:
    /// "Scrolling down stops once the end of the compared part is fully
    /// visible"); `LineUp`/`PageUp` walk back with `prev_row` (`PageUp`
    /// `layout.page_rows` times); `Top` is region 0's own first row; `Bottom`
    /// is [`Compare::text_bottom_target`]. `next_row`/`prev_row` returning
    /// `None` (already at the respective bound) leaves `top` unchanged,
    /// which is not itself an error - mirrors `Viewer`'s own "hitting a
    /// bound is a successful no-op, not a failure" rule (e.g.
    /// `prev_line_start`'s 0-stays-0 case).
    fn apply_text_movement(&mut self, movement: TextMovement) {
        let top = self.text.top;
        let result: io::Result<Option<TextPos>> = match movement {
            TextMovement::LineDown => {
                if self.text.layout.end_visible {
                    Ok(None)
                } else {
                    text_rows::next_row(top, &self.text.alignment, &mut self.left)
                }
            }
            TextMovement::LineUp => text_rows::prev_row(top, &self.text.alignment, &mut self.left),
            TextMovement::PageDown => {
                if self.text.layout.end_visible {
                    Ok(None)
                } else {
                    Ok(Some(self.text.layout.page_end))
                }
            }
            TextMovement::PageUp => {
                let page_rows = self.text.layout.page_rows.max(1);
                let mut pos = top;
                let mut moved = false;
                let mut err = None;
                for _ in 0..page_rows {
                    match text_rows::prev_row(pos, &self.text.alignment, &mut self.left) {
                        Ok(Some(p)) => {
                            pos = p;
                            moved = true;
                        }
                        Ok(None) => break,
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                }
                match err {
                    Some(e) => Err(e),
                    None => Ok(moved.then_some(pos)),
                }
            }
            TextMovement::Top => Ok(Some(TextPos { region: 0, at: 0 })),
            TextMovement::Bottom => self.text_bottom_target().map(Some),
        };
        self.finish_text_move(result);
    }

    /// The alignment's very last row (region `regions.len() - 1`'s own
    /// last row) - `TextPos::default()` (region 0, row/offset 0) for an
    /// empty alignment (F37.14: two empty files). Shared (code review
    /// MAJOR, round 2) by [`Compare::text_bottom_target`] (which steps
    /// back `layout.page_rows - 1` further, F37.10's own "whole window-
    /// full") and [`Compare::resolve_pending_targets`]'s own F37.12 "the
    /// top is the last row compared so far" fallback for a pending target
    /// the job will never actually reach.
    fn text_last_row(&mut self) -> io::Result<TextPos> {
        let regions = self.text.alignment.regions();
        if regions.is_empty() {
            return Ok(TextPos::default());
        }
        let last_idx = regions.len() - 1;
        let last_region = &regions[last_idx];
        let pos = match &last_region.kind {
            RegionKind::Equal => {
                let left_end = last_region.left.end;
                let left_start = last_region.left.start;
                let at = text::prev_line_start(&mut self.left, left_end)?;
                TextPos {
                    region: last_idx,
                    at: at.max(left_start),
                }
            }
            RegionKind::Diff {
                left_lines,
                right_lines,
                ..
            } => TextPos {
                region: last_idx,
                at: (*left_lines).max(*right_lines).max(1) - 1,
            },
        };
        Ok(pos)
    }

    /// `Bottom`'s target (F37.10's End/Ctrl+End: "the last window-full of
    /// what has been compared so far") - [`Compare::text_last_row`],
    /// stepped back `layout.page_rows - 1` more times with
    /// [`text_rows::prev_row`] so the whole last window-full ends up on
    /// screen, mirroring `Viewer::bottom_target`.
    fn text_bottom_target(&mut self) -> io::Result<TextPos> {
        let mut pos = self.text_last_row()?;
        let page_rows = self.text.layout.page_rows.max(1);
        for _ in 0..page_rows.saturating_sub(1) {
            match text_rows::prev_row(pos, &self.text.alignment, &mut self.left)? {
                Some(p) => pos = p,
                None => break,
            }
        }
        Ok(pos)
    }

    /// Jumps to the [`TextPos`] at fraction `f` (0.0-1.0) of F37.10's own
    /// scroll measure (T156) - the compare window's own counterpart to
    /// `Viewer::scroll_to_fraction` (T132), for `ui/compare_view.rs`'s
    /// scroll-bar drag. `f >= 1.0` is [`Compare::text_bottom_target`]'s own
    /// target, exactly like `Viewer::scroll_to_fraction`'s `f >= 1.0` case;
    /// otherwise [`text_rows::pos_at_weight`] on `floor(f * total_weight)`,
    /// clamped below `total_weight` (0 for an empty alignment, so this never
    /// divides by, or indexes, nothing). Uses [`Compare::finish_text_move`]
    /// for the same error-handling rule every other Text movement has.
    ///
    /// F37.13 (code review/ux-review, T159 fix round 1, a real MAJOR bug):
    /// this is called directly from `ui/compare_view.rs`'s own Text-mode
    /// scroll-bar drag handling, bypassing [`Compare::apply`]'s own
    /// up-front `current_diff = None` - so, unlike every movement that
    /// goes through `apply`, a drag used to leave a stale `Difference <i>
    /// of <n>` on screen, pointing at content the drag had actually
    /// scrolled away from. Cleared here directly, before either branch
    /// below, mirroring [`Compare::scroll_to_row_fraction`]'s own Hex
    /// counterpart (which already did this) - and so that even a drag to
    /// `f >= 1.0`/an empty alignment (a trivial, no-op-ish move) still
    /// counts as "any other movement" for F37.13's own purposes, the same
    /// way `finish_text_move`'s own `pending_target` clearing is
    /// unconditional regardless of the move's own outcome.
    pub fn scroll_to_weight_fraction(&mut self, f: f64) {
        self.current_diff = None;
        let result = if f >= 1.0 {
            self.text_bottom_target().map(Some)
        } else {
            let total = self.text.alignment.total_weight();
            if total == 0 {
                Ok(Some(TextPos::default()))
            } else {
                let w = (f.max(0.0) * total as f64).floor() as u64;
                text_rows::pos_at_weight(w.min(total - 1), &self.text.alignment, &mut self.left)
            }
        };
        self.finish_text_move(result);
    }

    /// Records a move's outcome (shared by [`Compare::apply_text_movement`]):
    /// `Ok(Some(pos))` moves `text.top` there and clears `text.error`;
    /// `Ok(None)` (already at the bound `next_row`/`prev_row` hit) leaves
    /// `top` unchanged but is still a success, clearing `error` the same
    /// way; `Err` sets `text.error` to F37.9's message and leaves `top`
    /// unchanged. Also maintains `action_error_pending` in step with `error`
    /// itself, mirroring `Viewer::finish_move` (T132 fix round 3's rule).
    fn finish_text_move(&mut self, result: io::Result<Option<TextPos>>) {
        // F37.12 (code review MAJOR, round 1): any user-driven movement -
        // even a no-op one, hitting a bound - clears a still-pending
        // target instead of letting a later `resolve_pending_targets` call
        // yank the view back to wherever the user has since moved away
        // from.
        self.text.pending_target = None;
        match result {
            Ok(pos) => {
                if let Some(pos) = pos {
                    self.text.top = pos;
                }
                self.text.error = None;
                self.text.action_error_pending = false;
            }
            Err(e) => {
                self.text.error = Some(self.read_error_message(&e));
                self.text.action_error_pending = true;
            }
        }
    }

    /// F37.9's error message for a Text-mode movement failure - always
    /// attributed to `left_path`, since every [`text_rows::next_row`]/
    /// [`text_rows::prev_row`]/[`Compare::text_bottom_target`] read is a read
    /// of `self.left` (a position's own place is always defined in left-side
    /// terms, [`TextPos`]'s own doc comment) - mirrors
    /// `Viewer::read_error_message`.
    fn read_error_message(&self, e: &io::Error) -> String {
        format!("Cannot read \"{}\": {e}", self.left_path.display())
    }

    /// F37.9's error message for a read failure during F37.12's own
    /// position conversion (code review MINOR, round 1: an earlier version
    /// of [`Compare::hex_top_from_text`]/[`Compare::text_top_from_hex`]/
    /// [`Compare::resolve_pending_targets`] silently discarded one via
    /// `.ok()`) - attributed to whichever side the read that failed was
    /// actually on.
    fn conversion_error_message(&self, use_left: bool, e: &io::Error) -> String {
        let path = if use_left {
            &self.left_path
        } else {
            &self.right_path
        };
        format!("Cannot read \"{}\": {e}", path.display())
    }

    /// The six movement actions' Hex-mode rules (F37.10, T158): F36's own
    /// T133 arithmetic over `total_cells`/`rows` (`hex_rows::row_count`'s own
    /// doc comment) - simpler than [`Compare::apply_text_movement`], since
    /// every row is the same fixed width and there is nothing to read.
    /// `top`/`layout.page_end` reuse [`TextPos`] with `region` always 0 and
    /// `at` the top row's own weight-cell offset (`ModeState`'s own doc
    /// comment). A no-op if `self.hex` is not yet built (`ensure_hex` always
    /// runs in the same `ToggleMode` step that lands on `Hex`, so this is
    /// not reachable in practice - mirrors [`current_mode_state`]'s own doc
    /// comment in `ui/compare_view.rs`).
    ///
    /// [`current_mode_state`]: crate::ui::compare_view
    fn apply_hex_movement(&mut self, movement: HexMovement) {
        let Some(hex) = self.hex.as_mut() else {
            return;
        };
        let total = hex.alignment.total_weight();
        let page_rows = hex.layout.page_rows.max(1) as u64;
        let max_row = hex_rows::max_top_row(total, page_rows);
        let cur_row = hex.top.at / BYTES_PER_ROW;
        let new_row = match movement {
            HexMovement::LineUp => cur_row.saturating_sub(1),
            HexMovement::LineDown => cur_row.saturating_add(1),
            HexMovement::PageUp => cur_row.saturating_sub(page_rows),
            HexMovement::PageDown => cur_row.saturating_add(page_rows),
            HexMovement::Top => 0,
            HexMovement::Bottom => max_row,
        };
        hex.top = TextPos {
            region: 0,
            at: new_row.min(max_row) * BYTES_PER_ROW,
        };
        hex.error = None;
        hex.action_error_pending = false;
        // F37.12 (code review MAJOR, round 1): see `finish_text_move`'s own
        // doc comment on clearing a still-pending target on any user move.
        hex.pending_target = None;
    }

    /// F37.10's Hex-mode sideways scroll (T158): moves `hex.h_offset` by
    /// `columns` (positive right, negative left), clamped by
    /// [`hex_rows::clamp_h_offset_for`] to the last-rendered pane width
    /// (`layout.visible_columns`) and the alignment's own real row width
    /// (`hex_rows::effective_row_cells`, ux-review MINOR round 2: a short
    /// file's single, partly-empty row must not let this scroll into its
    /// own blank filler) - a no-op if `self.hex` is not yet built (see
    /// [`Compare::apply_hex_movement`]'s own doc comment for why that is
    /// not reachable in practice). `pub` so `ui/compare_view.rs`'s own
    /// Shift+wheel handling (`scroll::shift_wheel_columns`) can apply a raw
    /// column count straight through, rather than being limited to
    /// `CompareAction::ScrollLeft`/`ScrollRight`'s own fixed ±4.
    pub fn apply_hex_scroll_delta(&mut self, columns: i64) {
        let width = crate::viewer::hex::offset_width(self.left.len().max(self.right.len()));
        let Some(hex) = self.hex.as_mut() else {
            return;
        };
        let visible = hex.layout.visible_columns;
        let cell_count = hex_rows::effective_row_cells(hex.alignment.total_weight());
        let row_width = hex_rows::row_char_width_for(width, cell_count);
        let new_offset = if columns >= 0 {
            hex.h_offset.saturating_add(columns as u64)
        } else {
            hex.h_offset.saturating_sub(columns.unsigned_abs())
        };
        hex.h_offset = hex_rows::clamp_h_offset_for(new_offset, row_width, visible);
        // F37.12 (code review MAJOR, round 1): sideways scrolling is still
        // a user move - see `finish_text_move`'s own doc comment.
        hex.pending_target = None;
        // F37.13: a user move other than N/P clears the status bar's
        // `Difference <i> of <n>` - `Compare::apply`'s own doc comment on
        // why this one function clears it itself rather than through
        // `apply`, since the Shift+wheel path calls it directly.
        self.current_diff = None;
    }

    /// Jumps Hex mode's top to row `floor(f * rows)`, clamped - the Hex
    /// counterpart of [`Compare::scroll_to_weight_fraction`], for
    /// `ui/compare_view.rs`'s scroll-bar drag. `f >= 1.0` goes straight to
    /// `max_top_row` (F37.10's End/Ctrl+End target), mirroring
    /// [`Compare::apply_hex_movement`]'s own `Bottom` case.
    pub fn scroll_to_row_fraction(&mut self, f: f64) {
        let Some(hex) = self.hex.as_mut() else {
            return;
        };
        let total = hex.alignment.total_weight();
        let page_rows = hex.layout.page_rows.max(1) as u64;
        let max_row = hex_rows::max_top_row(total, page_rows);
        let rows = hex_rows::row_count(total);
        let row = if f >= 1.0 || rows == 0 {
            max_row
        } else {
            ((f.max(0.0) * rows as f64).floor() as u64).min(max_row)
        };
        hex.top = TextPos {
            region: 0,
            at: row * BYTES_PER_ROW,
        };
        // F37.12 (code review MAJOR, round 1): a scroll-bar drag is still a
        // user move - see `finish_text_move`'s own doc comment.
        hex.pending_target = None;
        // F37.13: see `apply_hex_scroll_delta`'s own doc comment on why
        // this is cleared here directly rather than through `apply`.
        self.current_diff = None;
    }

    /// F37.12's Text -> Hex "keep the place": the top row's own left-side
    /// byte offset (or the right side's, when the left is only filler/gaps
    /// there - F37.12's own rule) through [`text_rows::left_line`]/
    /// [`text_rows::right_line`], turned into a Hex row with
    /// [`hex_rows::cell_at_left_byte`]/[`hex_rows::cell_at_right_byte`] and
    /// clamped to what Hex has compared so far
    /// (`hex.alignment.total_weight()`, F37.12: "If the new mode has not
    /// compared that far yet, the top is the last row compared so far").
    ///
    /// *Corrected (code review MAJOR, round 1):* when Hex's own job has
    /// made *no* progress at all yet (`total_weight() == 0` - the
    /// deterministic common case on a first switch, since `ensure_hex`'s
    /// job is only ever spawned this same frame), the target byte is kept
    /// pending (`ModeState::pending_target`, resolved later by
    /// [`Compare::resolve_pending_targets`]) rather than settling for row 0
    /// right away. `hex.top` is left untouched whenever there is nothing to
    /// translate at all (an empty old-mode row, F37.14's two-empty-files
    /// case) - still its own default (row 0) for a freshly built `hex`.
    ///
    /// A read failure (`text_rows::left_line`/`right_line`, reading
    /// `self.left`/`self.right` at the *old* top) is surfaced as
    /// `self.text.error` (code review MINOR, round 1: no longer silently
    /// discarded via `.ok()`) rather than just falling through to the other
    /// side - mirrors `Viewer`'s own "a failed read is always reported"
    /// rule, even though which position this particular read happened to
    /// be for has already changed by the time it is shown.
    ///
    /// *Corrected (code review MAJOR, round 2):* if Text's own
    /// `pending_target` is still unresolved (an earlier Hex -> Text switch
    /// landed here before Hex ever covered it, so `text.top` was never
    /// actually updated to reflect it), that pending byte - not whatever
    /// stale line `text.top` still happens to point at - is the real
    /// position to carry forward; reading `text.top` directly in that case
    /// would silently jump to wherever `top` was last left (often row 0,
    /// Compare::open's own default), discarding the original position a
    /// rapid Text -> Hex -> Text toggle was trying to preserve.
    fn hex_top_from_text(&mut self) {
        let (byte_offset, use_left) = if let Some(pending) = self.text.pending_target {
            (pending.byte_offset, pending.use_left)
        } else {
            let text_top = self.text.top;
            let left_result = text_rows::left_line(text_top, &self.text.alignment, &mut self.left);
            let right_result =
                text_rows::right_line(text_top, &self.text.alignment, &mut self.right);

            let mut conversion_error = None;
            let left_line = match left_result {
                Ok(v) => v,
                Err(e) => {
                    conversion_error.get_or_insert(self.conversion_error_message(true, &e));
                    None
                }
            };
            let right_line = match right_result {
                Ok(v) => v,
                Err(e) => {
                    conversion_error.get_or_insert(self.conversion_error_message(false, &e));
                    None
                }
            };
            if let Some(message) = conversion_error {
                self.text.error = Some(message);
            }

            match (left_line, right_line) {
                (Some(line), _) => (line.start, true),
                (None, Some(line)) => (line.start, false),
                (None, None) => {
                    // Code review MINOR, round 3: nothing to translate -
                    // either a genuine F37.14 empty-row case, or both
                    // reads just failed above - either way, Hex's own
                    // `pending_target` (if any, left over from an earlier
                    // toggle) must not silently resolve later against a
                    // position this attempt never actually confirmed.
                    if let Some(hex) = self.hex.as_mut() {
                        hex.pending_target = None;
                    }
                    return;
                }
            }
        };

        let Some(hex) = self.hex.as_mut() else {
            return;
        };

        let total = hex.alignment.total_weight();
        if total == 0 {
            hex.pending_target = Some(PendingTarget {
                byte_offset,
                use_left,
            });
            return;
        }
        hex.pending_target = None;

        let cell = if use_left {
            hex_rows::cell_at_left_byte(&hex.alignment, byte_offset)
        } else {
            hex_rows::cell_at_right_byte(&hex.alignment, byte_offset)
        };
        let Some(cell) = cell else {
            return;
        };
        let rows = hex_rows::row_count(total);
        let row = (cell / BYTES_PER_ROW).min(rows.saturating_sub(1));
        hex.top = TextPos {
            region: 0,
            at: row * BYTES_PER_ROW,
        };
    }

    /// F37.12's Hex -> Text "keep the place": the current Hex top row's
    /// first present left byte (or right, when the row is all gaps/filler
    /// on the left - F37.12's own rule) through
    /// [`hex_rows::text_pos_at_byte`] - [`Compare::hex_top_from_text`]'s own
    /// doc comment has the "no progress at all yet" pending case, the
    /// read-error handling, and the "an unresolved pending target from the
    /// old mode wins over its own stale `top`" correction (code review
    /// MAJOR, round 2), all mirrored here exactly, direction reversed.
    /// `self.text.top` is left untouched whenever there is nothing to
    /// translate (Hex not yet built, or the Hex alignment's current top
    /// row happens to have no bytes at all on either side, which
    /// `hex_rows::cells_for_row` never actually produces in practice).
    fn text_top_from_hex(&mut self) {
        let (byte_offset, use_left) =
            if let Some(pending) = self.hex.as_ref().and_then(|h| h.pending_target) {
                (pending.byte_offset, pending.use_left)
            } else {
                let Some(hex) = self.hex.as_ref() else {
                    // Code review MINOR, round 3: mirrors `hex_top_from_
                    // text`'s own fix - a stale `text.pending_target` from
                    // an earlier toggle must not survive to resolve later
                    // against a position this attempt never confirmed.
                    self.text.pending_target = None;
                    return;
                };
                let row = hex.top.at / BYTES_PER_ROW;
                let cells = hex_rows::cells_for_row(&hex.alignment, row);
                let left_byte = cells.iter().find_map(|c| c.left);
                let right_byte = cells.iter().find_map(|c| c.right);

                match (left_byte, right_byte) {
                    (Some(b), _) => (b, true),
                    (None, Some(b)) => (b, false),
                    (None, None) => {
                        self.text.pending_target = None;
                        return;
                    }
                }
            };

        let total = self.text.alignment.total_weight();
        if total == 0 {
            self.text.pending_target = Some(PendingTarget {
                byte_offset,
                use_left,
            });
            return;
        }
        self.text.pending_target = None;

        let result = if use_left {
            hex_rows::text_pos_at_byte(&self.text.alignment, byte_offset, true, &mut self.left)
        } else {
            hex_rows::text_pos_at_byte(&self.text.alignment, byte_offset, false, &mut self.right)
        };
        match result {
            Ok(Some(pos)) => self.text.top = pos,
            Ok(None) => {}
            Err(e) => {
                self.text.error = Some(self.conversion_error_message(use_left, &e));
            }
        }
    }
}

/// [`CompareAction`] without `ToggleMode`/`Close`/`NextDiff`/`PrevDiff`/
/// `ScrollLeft`/`ScrollRight` - the six Text-mode movement actions
/// [`Compare::apply_text_movement`] handles, mirroring
/// `viewer::TextMovement`'s own shape and reason (a type the compiler can
/// check is exhaustive, rather than a runtime catch-all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextMovement {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

impl TextMovement {
    fn from_action(action: CompareAction) -> Option<Self> {
        match action {
            CompareAction::LineUp => Some(Self::LineUp),
            CompareAction::LineDown => Some(Self::LineDown),
            CompareAction::PageUp => Some(Self::PageUp),
            CompareAction::PageDown => Some(Self::PageDown),
            CompareAction::Top => Some(Self::Top),
            CompareAction::Bottom => Some(Self::Bottom),
            CompareAction::ToggleMode
            | CompareAction::Close
            | CompareAction::NextDiff
            | CompareAction::PrevDiff
            | CompareAction::ScrollLeft
            | CompareAction::ScrollRight => None,
        }
    }
}

/// [`CompareAction`] without `ToggleMode`/`Close`/`NextDiff`/`PrevDiff`/
/// `ScrollLeft`/`ScrollRight` - the six Hex-mode movement actions
/// [`Compare::apply_hex_movement`] handles, mirroring [`TextMovement`]'s own
/// shape (a type the compiler can check is exhaustive, rather than a
/// runtime catch-all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HexMovement {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

impl HexMovement {
    fn from_action(action: CompareAction) -> Option<Self> {
        match action {
            CompareAction::LineUp => Some(Self::LineUp),
            CompareAction::LineDown => Some(Self::LineDown),
            CompareAction::PageUp => Some(Self::PageUp),
            CompareAction::PageDown => Some(Self::PageDown),
            CompareAction::Top => Some(Self::Top),
            CompareAction::Bottom => Some(Self::Bottom),
            CompareAction::ToggleMode
            | CompareAction::Close
            | CompareAction::NextDiff
            | CompareAction::PrevDiff
            | CompareAction::ScrollLeft
            | CompareAction::ScrollRight => None,
        }
    }
}

/// Q189: two paths count as the same file when `std::fs::canonicalize`
/// resolves both to the same path. Either failing to canonicalize (e.g. a
/// file removed between opening it and this check) means "not the same
/// file" - [`Compare::open`]'s own [`FileSource::open`] calls just above
/// are what already decide whether the paths are usable at all.
fn canonicalize_eq(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(l), Ok(r)) => l == r,
        _ => false,
    }
}

/// Test-only constructors (T156), `pub(crate)` so `ui/compare_view.rs`'s own
/// tests can reach them too - unlike this module's own tests, which can
/// already build a [`Compare`]/[`ModeState`] struct literal directly (being
/// in the same module as their private fields, e.g. `same_file`/`job`), a
/// test in a different module needs a real constructor. These let a test
/// build a [`Compare`] over already-open render [`FileSource`]s (e.g. a
/// synthetic or `#[cfg(test)]` [`diff::EditedSource`] pair, with no real
/// file and no background job) and a [`ModeState`] whose `alignment`/
/// `status` it controls directly - the same "test seam" shape
/// `worker::Job::spawn_with` and `viewer::Viewer::from_source` already use
/// for their own real counterparts.
#[cfg(test)]
impl ModeState {
    pub(crate) fn test_only(alignment: Alignment, status: CompareStatus) -> Self {
        ModeState {
            alignment,
            status,
            approximate: false,
            job: None,
            top: TextPos::default(),
            layout: TextLayout::default(),
            error: None,
            action_error_pending: false,
            wheel_remainder: 0.0,
            h_offset: 0,
            h_wheel_remainder: 0.0,
            refine_cache: RefineCache::new(),
            pending_target: None,
        }
    }
}

#[cfg(test)]
impl Compare {
    pub(crate) fn test_only(
        id: u64,
        left_path: PathBuf,
        right_path: PathBuf,
        left: FileSource,
        right: FileSource,
        text: ModeState,
    ) -> Self {
        Compare {
            id,
            left_path,
            right_path,
            mode: ViewMode::Text,
            left,
            right,
            text,
            hex: None,
            focus_pending: false,
            same_file: false,
            current_diff: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::io::{Read, Seek, SeekFrom};
    use std::time::{Duration, Instant};

    use super::*;
    use diff::{Edit, EditedSource};

    fn counting_repaint() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    fn poll_until_done(state: &mut ModeState, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            state.poll();
            if state.job.is_none() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "comparison never finished in time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A worker thread that panics (simulated via a panicking `open`)
    /// disconnects the channel with no terminal message of its own - no
    /// `Stopped`/`Done`/`Failed` ever arrives. `ModeState::poll` must
    /// still notice and move on to `Failed`, rather than leaving `status`
    /// stuck at `Running` forever because nothing is ever going to poll
    /// it into a different state again (review finding 1, T154).
    #[test]
    fn a_worker_panic_gives_failed_instead_of_a_stuck_running_status() {
        let job = Job::spawn_with(
            || panic!("simulated worker panic"),
            ViewMode::Hex,
            counting_repaint(),
        );
        let mut state = ModeState::running(job);

        poll_until_done(&mut state, Duration::from_secs(2));

        assert_eq!(
            state.status,
            CompareStatus::Failed("comparison stopped unexpectedly".to_string())
        );
        assert!(state.job.is_none());
    }

    /// F37.5's own worked example, through the real worker: `abbb` (left)
    /// vs `bbb` (right) gives exactly one difference once polled to
    /// completion, in both Text and Hex (`ensure_hex`'s lazy build).
    #[test]
    fn abbb_vs_bbb_gives_one_difference_in_both_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, b"abbb").expect("write left");
        std::fs::write(&right_path, b"bbb").expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");

        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.alignment.diff_indices().len(), 1);
        assert!(matches!(
            compare.text.status,
            CompareStatus::Differences { .. }
        ));

        compare.ensure_hex(counting_repaint());
        poll_until_done(compare.hex.as_mut().expect("hex"), Duration::from_secs(2));
        assert_eq!(
            compare
                .hex
                .as_ref()
                .expect("hex")
                .alignment
                .diff_indices()
                .len(),
            1
        );
    }

    /// T156 (F37.10): `CompareAction::Top` always gives `TextPos { region:
    /// 0, at: 0 }`, and `CompareAction::Bottom` (with `layout.page_rows`
    /// left at its default of 1, since nothing has rendered yet) gives the
    /// alignment's own last line's start.
    #[test]
    fn top_and_bottom_move_to_the_alignment_s_own_bounds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        let content = b"line0\nline1\nline2\nline3\n";
        std::fs::write(&left_path, content).expect("write left");
        std::fs::write(&right_path, content).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.status, CompareStatus::Identical);

        compare.text.top = TextPos { region: 0, at: 12 };
        compare.apply(CompareAction::Top, counting_repaint());
        assert_eq!(compare.text.top, TextPos { region: 0, at: 0 });
        assert!(compare.text.error.is_none());

        compare.apply(CompareAction::Bottom, counting_repaint());
        assert_eq!(
            compare.text.top,
            TextPos { region: 0, at: 18 },
            "the last line (\"line3\\n\") starts at byte 18"
        );
        assert!(compare.text.error.is_none());
    }

    /// F37.13's own worked example, stepped through exactly, in Text mode:
    /// 100-line files ("line 00\n".."line 99\n", 8 bytes each, so a line's
    /// own byte offset is simply `8 * its own number") that differ only at
    /// lines 10, 50 and 90, viewed through a 20-row window.
    #[test]
    fn next_and_prev_diff_follow_f37_13_s_hundred_line_example() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        let mut left_text = String::new();
        let mut right_text = String::new();
        for n in 0..100u32 {
            left_text.push_str(&format!("line {n:02}\n"));
            if matches!(n, 10 | 50 | 90) {
                right_text.push_str(&format!("LINE {n:02}\n"));
            } else {
                right_text.push_str(&format!("line {n:02}\n"));
            }
        }
        std::fs::write(&left_path, &left_text).expect("write left");
        std::fs::write(&right_path, &right_text).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.alignment.diff_indices().len(), 3);

        // F37.13's own example: "in a window 20 rows high".
        compare.text.layout.page_rows = 20;

        fn top_byte_offset(compare: &mut Compare) -> u64 {
            text_rows::left_line(compare.text.top, &compare.text.alignment, &mut compare.left)
                .expect("read")
                .expect("a left line at the current top row")
                .start
        }

        // "from the top, N gives top row 10 and `Difference 1 of 3`".
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(0));
        assert_eq!(top_byte_offset(&mut compare), 10 * 8);

        // "N again gives 50 and `Difference 2 of 3`".
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(1));
        assert_eq!(top_byte_offset(&mut compare), 50 * 8);

        // "N again gives 80 (End's limit) and `Difference 3 of 3`" - not the
        // real difference's own row 90, since F37.10's own End limit (here,
        // a 20-row window over a 100-row file) stops it short.
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(2));
        assert_eq!(
            top_byte_offset(&mut compare),
            80 * 8,
            "clamped by End's own limit, not the real difference's own row 90"
        );

        // "a fourth N does nothing".
        let top_after_third = compare.text.top;
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.text.top, top_after_third);
        assert_eq!(
            compare.current_diff(),
            Some(2),
            "unchanged - a no-op N must not even clear the status text"
        );

        // "P from 80 gives 50".
        compare.apply(CompareAction::PrevDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(1));
        assert_eq!(top_byte_offset(&mut compare), 50 * 8);
    }

    /// The same pattern as [`next_and_prev_diff_follow_f37_13_s_hundred_line_example`],
    /// in Hex mode: a 1600-byte pair (100 rows of 16 bytes) with single-byte
    /// changes at bytes 160, 800 and 1440 - rows 10, 50 and 90 - viewed
    /// through the same 20-row window, so `N`'s third move is clamped to row
    /// 80 (`max_top_row(1600, 20) == 100 - 20 == 80`) exactly as Text mode's
    /// own clamp is.
    #[test]
    fn next_and_prev_diff_in_hex_mode_match_the_same_pattern() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.bin");
        let right_path = dir.path().join("right.bin");
        // Varied, non-repeating content (not all-zero/uniform filler) -
        // otherwise Myers finds an *equally* minimal but differently
        // shaped alignment over the long runs of identical filler bytes
        // either side of a change (e.g. representing it as a one-byte
        // insertion plus a one-byte deletion elsewhere, rather than an
        // in-place substitution), which would shift later bytes' own rows
        // away from their literal offsets and break this test's exact
        // "byte 800 is row 50" arithmetic.
        let left_bytes: Vec<u8> = (0..1600u32).map(|i| (i * 37 + 7) as u8).collect();
        let mut right_bytes = left_bytes.clone();
        for &offset in &[160usize, 800, 1440] {
            right_bytes[offset] ^= 0xFF;
        }
        std::fs::write(&left_path, &left_bytes).expect("write left");
        std::fs::write(&right_path, &right_bytes).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(2));

        compare.ensure_hex(counting_repaint());
        poll_until_done(compare.hex.as_mut().expect("hex"), Duration::from_secs(2));
        assert_eq!(
            compare
                .hex
                .as_ref()
                .expect("hex")
                .alignment
                .diff_indices()
                .len(),
            3
        );

        compare.mode = ViewMode::Hex;
        {
            let hex = compare.hex.as_mut().expect("hex");
            hex.top = TextPos { region: 0, at: 0 };
            hex.layout.page_rows = 20;
        }

        let top_row = |compare: &Compare| compare.hex.as_ref().unwrap().top.at / BYTES_PER_ROW;

        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(0));
        assert_eq!(top_row(&compare), 10);

        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(1));
        assert_eq!(top_row(&compare), 50);

        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(2));
        assert_eq!(
            top_row(&compare),
            80,
            "clamped by End's own limit, not the real difference's own row 90"
        );

        let top_after_third = compare.hex.as_ref().unwrap().top;
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.hex.as_ref().unwrap().top, top_after_third);
        assert_eq!(compare.current_diff(), Some(2));

        compare.apply(CompareAction::PrevDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(1));
        assert_eq!(top_row(&compare), 50);
    }

    /// Code review/ux-review, T159 fix round 1 (a real MAJOR bug):
    /// `Compare::scroll_to_weight_fraction` - the scroll-bar-drag entry
    /// point `ui/compare_view.rs` calls directly, bypassing [`Compare::
    /// apply`]'s own up-front clearing - must still clear `current_diff`
    /// itself, exactly like [`Compare::scroll_to_row_fraction`] (Hex's own
    /// counterpart) already does. Before this fix, `N` followed by a
    /// Text-mode drag left a stale `Difference <i> of <n>` on screen,
    /// pointing at content the drag had actually scrolled away from.
    #[test]
    fn scroll_to_weight_fraction_clears_current_diff() {
        let left = b"a\nb\nc\nd\ne\nf\ng\n".to_vec();
        let right = b"a\nX\nc\nd\nY\nf\nZ\n".to_vec();
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, &left).expect("write left");
        std::fs::write(&right_path, &right).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.alignment.diff_indices().len(), 3);

        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(0));

        compare.scroll_to_weight_fraction(0.5);
        assert_eq!(
            compare.current_diff(),
            None,
            "a scroll-bar drag must clear a stale difference index"
        );
    }

    /// F37.13: "Either does nothing when there is no such difference." - `P`
    /// from the very first row, which is already the one and only
    /// difference's own start (F37.5's `abbb`/`bbb` example: the whole file
    /// differs from the first byte), has no earlier difference to go to.
    #[test]
    fn prev_diff_at_the_top_does_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, b"abbb").expect("write left");
        std::fs::write(&right_path, b"bbb").expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(2));

        let top_before = compare.text.top;
        compare.apply(CompareAction::PrevDiff, counting_repaint());
        assert_eq!(compare.text.top, top_before);
        assert_eq!(compare.current_diff(), None);
    }

    /// F37.13: "Only differences already found count while the comparison
    /// is still running." - a `ModeState` whose `status` is `Running` and
    /// whose `alignment` only has its *first* `Diff` region pushed so far
    /// (standing in for a real background job gated partway through a
    /// larger file - the same "controlled partial state" test seam
    /// `ModeState::test_only`/`Compare::test_only` are already used for
    /// throughout this module and `ui/compare_view.rs`, simpler and far
    /// more deterministic here than choreographing a real gated `Read`
    /// against the real worker's exact window/prefix/suffix read pattern
    /// for a scenario this unit-level): `N` must only ever reach that one
    /// difference, never a second one the alignment does not know about
    /// yet - and once that second `Diff` region "arrives" (pushed, exactly
    /// as `ModeState::poll` would from a real `Job`'s next batch of
    /// `DiffEvent::Regions`), `N` reaches it too.
    #[test]
    fn next_diff_while_running_reaches_only_the_regions_received_so_far() {
        let mut partial = Alignment::new();
        partial.push(Region {
            left: 0..10,
            right: 0..10,
            kind: RegionKind::Equal,
        });
        partial.push(Region {
            left: 10..11,
            right: 10..11,
            kind: RegionKind::Diff {
                left_lines: 1,
                right_lines: 1,
                left_marks: vec![10],
                right_marks: vec![10],
            },
        });
        partial.push(Region {
            left: 11..20,
            right: 11..20,
            kind: RegionKind::Equal,
        });
        // Nothing past byte 20 yet - no second `Diff` region here at all,
        // standing in for "not received so far".

        let text = ModeState::test_only(partial, CompareStatus::Running { done: 20 });
        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left"),
            PathBuf::from("right"),
            FileSource::new(Box::new(Cursor::new(vec![b'a'; 21])), 21),
            FileSource::new(Box::new(Cursor::new(vec![b'a'; 21])), 21),
            text,
        );

        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.current_diff(), Some(0));

        // A second N finds nothing more - the real second difference (if
        // any) simply has not been received yet.
        let top_after_first = compare.text.top;
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(compare.text.top, top_after_first);
        assert_eq!(compare.current_diff(), Some(0), "unchanged - nothing moved");

        // Now the rest of the comparison "arrives": a later `Diff` region
        // past byte 20, exactly as `ModeState::poll` would push it from a
        // real job's next `DiffEvent::Regions` batch.
        compare.text.alignment.push(Region {
            left: 20..21,
            right: 20..21,
            kind: RegionKind::Diff {
                left_lines: 1,
                right_lines: 1,
                left_marks: vec![20],
                right_marks: vec![20],
            },
        });
        compare.apply(CompareAction::NextDiff, counting_repaint());
        assert_eq!(
            compare.current_diff(),
            Some(1),
            "now reachable, now that it has arrived"
        );
    }

    /// Two distinct temp files with identical bytes reach `Identical`
    /// through the real job (not the same-file shortcut: the paths
    /// differ, so a `Job` is actually spawned, confirmed below).
    #[test]
    fn identical_bytes_in_distinct_files_give_identical_via_a_real_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, b"same content").expect("write left");
        std::fs::write(&right_path, b"same content").expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        assert!(
            compare.text.job.is_some(),
            "distinct paths must spawn a real job, not take the same-file shortcut"
        );

        poll_until_done(&mut compare.text, Duration::from_secs(2));
        assert_eq!(compare.text.status, CompareStatus::Identical);
        assert!(compare.text.job.is_none());
    }

    /// The same path given for both sides (Q189) gives `Identical`
    /// instantly, with no job spawned at all.
    #[test]
    fn same_path_twice_gives_identical_with_no_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("file.txt");
        std::fs::write(&path, b"hello").expect("write");

        let compare = Compare::open(1, path.clone(), path, counting_repaint()).expect("open");
        assert_eq!(compare.text.status, CompareStatus::Identical);
        assert!(compare.text.job.is_none());
    }

    /// A missing right file gives `Err` carrying the right path (left is
    /// checked first, but it opens fine here).
    #[test]
    fn missing_right_file_gives_err_with_the_right_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("missing.txt");
        std::fs::write(&left_path, b"hello").expect("write left");

        let err = match Compare::open(1, left_path, right_path.clone(), counting_repaint()) {
            Ok(_) => panic!("missing right file must fail to open"),
            Err(e) => e,
        };
        assert_eq!(err.0, right_path);
    }

    /// A seam source that fails on a read partway through gives `Failed`,
    /// and the regions already received before that failure stay in the
    /// `Alignment` - `ModeState::poll` only ever appends to it and never
    /// clears it on a later `Failed`.
    #[test]
    fn a_read_failure_partway_through_keeps_the_regions_already_received() {
        struct FailOnNthRead {
            inner: Cursor<Vec<u8>>,
            reads: u32,
            fail_on: u32,
        }
        impl Read for FailOnNthRead {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                if self.reads == self.fail_on {
                    return Err(io::Error::other("Cannot read \"right.bin\": seam failure"));
                }
                self.inner.read(buf)
            }
        }
        impl Seek for FailOnNthRead {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        const LEN: usize = 5_000_000;
        let left_bytes = vec![b'a'; LEN];
        let mut right_bytes = vec![b'a'; LEN];
        // A real identical prefix and suffix, with differences spread
        // through the middle - several 256 KiB Hex windows' worth, so
        // more than one gets committed (and so sends a `Regions` batch)
        // before the failing read lands.
        for i in (100_000..LEN - 100_000).step_by(20_000) {
            right_bytes[i] = b'b';
        }

        // Built inside the closure (on the worker thread itself), not
        // captured pre-built: `FileSource`'s `Box<dyn ReadSeek>` has no
        // `Send` bound (`viewer::source::ReadSeek`, shared with `diff.rs`'s
        // own single-threaded `Rc`-based test readers), so a `FileSource`
        // built ahead of time on this thread could not cross into the
        // closure `Job::spawn_with` requires to be `Send`.
        let job = Job::spawn_with(
            move || {
                let left = FileSource::new(Box::new(Cursor::new(left_bytes)), LEN as u64);
                let right = FileSource::new(
                    Box::new(FailOnNthRead {
                        inner: Cursor::new(right_bytes),
                        reads: 0,
                        fail_on: 30,
                    }),
                    LEN as u64,
                );
                Ok((left, right))
            },
            ViewMode::Hex,
            counting_repaint(),
        );
        let mut state = ModeState::running(job);
        poll_until_done(&mut state, Duration::from_secs(5));

        match &state.status {
            CompareStatus::Failed(message) => {
                assert_eq!(message, "Cannot read \"right.bin\": seam failure");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert!(
            !state.alignment.regions().is_empty(),
            "regions received before the failure must be kept"
        );
    }

    /// Dropping a `Compare` while a job runs over two 1 GiB `EditedSource`s
    /// that differ in every page lets the thread finish within 2 s
    /// (F37.8/Q187: `cancel` is checked before every read and every
    /// window) - exercised through `Compare` itself, not just `Job`
    /// directly, so the drop glue (`Compare` -> `ModeState` -> `Job`) is
    /// what is actually under test.
    #[test]
    fn dropping_a_compare_while_a_job_runs_over_large_files_cancels_it_promptly() {
        const LEN: u64 = 1024 * 1024 * 1024;
        const PAGE: u64 = crate::viewer::source::PAGE_SIZE as u64;

        let mut edits = Vec::new();
        let mut offset = 0u64;
        while offset < LEN {
            edits.push((offset, Edit::Replace(b'!')));
            offset += PAGE;
        }

        // Built inside the closure - see the read-failure test above for
        // why a pre-built `FileSource` can't be captured by it instead.
        let job = Job::spawn_with(
            move || {
                let left_source =
                    FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
                let right_source = FileSource::new(Box::new(EditedSource::new(LEN, edits)), LEN);
                Ok((left_source, right_source))
            },
            ViewMode::Hex,
            counting_repaint(),
        );
        std::thread::sleep(Duration::from_millis(20));

        let mut compare = Compare {
            id: 1,
            left_path: PathBuf::from("left"),
            right_path: PathBuf::from("right"),
            mode: ViewMode::Text,
            left: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
            right: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
            text: ModeState::running(job),
            hex: None,
            focus_pending: true,
            same_file: false,
            current_diff: None,
        };

        let handle = compare
            .text
            .job
            .as_mut()
            .expect("job still running")
            .handle
            .take()
            .expect("test handle");
        drop(compare);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if handle.is_finished() {
                handle.join().expect("worker thread panicked");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker thread did not stop within 2s of the Compare being dropped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// F37.3/Q174/T155 (code review MINOR, round 2): the design's own
    /// "closing the main window ... closes every compare window" is not a
    /// separate line of code anywhere - `AppState::on_close_requested`
    /// deliberately never touches `compares` (mirroring the same, already-
    /// settled behaviour for `viewers`, Q174: "nothing in them can be
    /// lost"). The real teardown path is just `AppState::compares: Vec
    /// <Compare>` itself being dropped when the whole `AppState` (and so
    /// the real app's process) goes away - each `Compare`'s own `Drop`
    /// (through `ModeState` to `Job`) is what actually stops a still-running
    /// background comparison, exactly as the single-`Compare` test just
    /// above already proves for one compare window. This test instead
    /// proves it for the *collection* a real `AppState` holds: two
    /// `Compare`s, each with its own real background job over large,
    /// always-differing files, dropped together in one `Vec<Compare>` -
    /// standing in for the whole main window's state going away at once -
    /// both worker threads must still stop within 2s.
    #[test]
    fn dropping_the_whole_compares_vec_at_once_cancels_every_jobs_thread() {
        const LEN: u64 = 1024 * 1024 * 1024;
        const PAGE: u64 = crate::viewer::source::PAGE_SIZE as u64;

        fn big_diffing_job() -> Job {
            let mut edits = Vec::new();
            let mut offset = 0u64;
            while offset < LEN {
                edits.push((offset, Edit::Replace(b'!')));
                offset += PAGE;
            }
            Job::spawn_with(
                move || {
                    let left_source =
                        FileSource::new(Box::new(EditedSource::new(LEN, Vec::new())), LEN);
                    let right_source =
                        FileSource::new(Box::new(EditedSource::new(LEN, edits)), LEN);
                    Ok((left_source, right_source))
                },
                ViewMode::Hex,
                counting_repaint(),
            )
        }

        fn compare_with_job(id: u64, job: Job) -> Compare {
            Compare {
                id,
                left_path: PathBuf::from("left"),
                right_path: PathBuf::from("right"),
                mode: ViewMode::Text,
                left: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
                right: FileSource::new(Box::new(Cursor::new(Vec::<u8>::new())), 0),
                text: ModeState::running(job),
                hex: None,
                focus_pending: true,
                same_file: false,
                current_diff: None,
            }
        }

        let mut compares = vec![
            compare_with_job(1, big_diffing_job()),
            compare_with_job(2, big_diffing_job()),
        ];
        std::thread::sleep(Duration::from_millis(20));

        let handles: Vec<_> = compares
            .iter_mut()
            .map(|compare| {
                compare
                    .text
                    .job
                    .as_mut()
                    .expect("job still running")
                    .handle
                    .take()
                    .expect("test handle")
            })
            .collect();

        // Stands in for the whole main window's state (`AppState::compares`)
        // going away at once - F37.3's own "closes every compare window
        // without asking" - rather than each `Compare` being dropped one at
        // a time.
        drop(compares);

        let deadline = Instant::now() + Duration::from_secs(2);
        for handle in handles {
            loop {
                if handle.is_finished() {
                    handle.join().expect("worker thread panicked");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "a worker thread did not stop within 2s of the whole compares Vec being dropped"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// F37.12's own worked example, both ways: a pair of files whose first
    /// 200 bytes are the same 8-byte lines `line 00`... (each ending in LF),
    /// which then differ. Text at `line 13` (left offset 104) gives Hex row
    /// `00000060`, and the reverse gives Text at `line 12` (mirroring
    /// F36.8: "F2 twice from any Text position lands on a line start, never
    /// past where it began"). Calls [`Compare::hex_top_from_text`]/
    /// [`Compare::text_top_from_hex`] directly (both reachable from this
    /// same module's own test code) rather than through
    /// `CompareAction::ToggleMode`, so the Hex comparison can be polled to
    /// completion *first* - through `ToggleMode` itself, the very first
    /// switch would land on row 0 instead (F37.12's own, separately-tested,
    /// "has not compared that far yet" rule - not what this test is about).
    #[test]
    fn hex_and_text_top_conversions_round_trip_f37_12_line_thirteen_example() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");

        let mut text = String::new();
        for n in 0..30u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let mut left_bytes = text.into_bytes();
        left_bytes.truncate(200);
        let mut right_bytes = left_bytes.clone();
        right_bytes.push(b'!');
        std::fs::write(&left_path, &left_bytes).expect("write left");
        std::fs::write(&right_path, &right_bytes).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(2));
        compare.ensure_hex(counting_repaint());
        poll_until_done(compare.hex.as_mut().expect("hex"), Duration::from_secs(2));

        compare.text.top = TextPos { region: 0, at: 104 }; // "line 13"'s own start.
        compare.hex_top_from_text();
        let hex_top = compare.hex.as_ref().expect("hex").top;
        assert_eq!(
            hex_top,
            TextPos {
                region: 0,
                at: 0x60
            },
            "104 rounds down to row 0x60 (96), the row holding it"
        );
        assert!(
            compare.hex.as_ref().expect("hex").pending_target.is_none(),
            "Hex had already finished comparing, so this must resolve right away"
        );

        compare.text_top_from_hex();
        let text_top = compare.text.top;
        assert_eq!(
            text_top,
            TextPos { region: 0, at: 96 },
            "the reverse from row 0x60 lands on \"line 12\" (offset 96), not back on \"line 13\""
        );
    }

    /// Code review MAJOR, round 1 (corrected design text): the *first*
    /// switch to a mode whose own job has made literally no progress yet
    /// must not settle for row 0 - it must keep the target pending and
    /// resolve it once the job actually gets there, rather than stranding
    /// the view at the very top of a large file. Mirrors the real
    /// `ToggleMode` path through `Compare::apply` (not the direct
    /// `hex_top_from_text`/`poll_until_done` ordering the test just above
    /// uses), over a large-ish real file so the Hex job genuinely has not
    /// produced anything in the same frame `ToggleMode` spawns it.
    #[test]
    fn first_switch_with_no_progress_yet_resolves_once_the_job_catches_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");

        let mut text = String::new();
        for n in 0..20_000u32 {
            text.push_str(&format!("line {n:06}\n"));
        }
        let left_bytes = text.into_bytes();
        let mut right_bytes = left_bytes.clone();
        // A real difference near the very end, so the comparison is not
        // trivially "identical" (Q189's instant shortcut) and the Hex job
        // has real work to do.
        *right_bytes.last_mut().expect("non-empty") = b'!';
        std::fs::write(&left_path, &left_bytes).expect("write left");
        std::fs::write(&right_path, &right_bytes).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        poll_until_done(&mut compare.text, Duration::from_secs(5));

        // Scroll down in Text, away from row 0 - `LineDown` rather than
        // `PageDown` (this module's own task text's literal wording),
        // since `PageDown`'s own target is `text.layout.page_end`, only
        // ever set by a real render (`ui/compare_view.rs::show_text_body`'s
        // own `note_layout` call) that this headless test never runs;
        // `LineDown` moves `top` through `text_rows::next_row` directly,
        // with no such dependency, and is exactly as much "scrolled away
        // from the top" as a `PageDown` would be for this test's own
        // purpose.
        for _ in 0..200 {
            compare.apply(CompareAction::LineDown, counting_repaint());
        }
        let text_top_before = compare.text.top;
        assert_ne!(
            text_top_before,
            TextPos { region: 0, at: 0 },
            "sanity: PageDown must have actually moved the top"
        );
        let left_line =
            text_rows::left_line(text_top_before, &compare.text.alignment, &mut compare.left)
                .expect("left_line")
                .expect("a real line");
        let expected_byte_offset = left_line.start;

        // F2: the Hex job is spawned this very call, so it cannot possibly
        // have made any progress yet.
        compare.apply(CompareAction::ToggleMode, counting_repaint());
        assert_eq!(compare.mode, ViewMode::Hex);
        assert!(
            compare.hex.as_ref().expect("hex").pending_target.is_some(),
            "a brand new job must have made no progress at all yet"
        );
        assert_eq!(
            compare.hex.as_ref().expect("hex").top,
            TextPos { region: 0, at: 0 },
            "still showing its own default row until the pending target resolves"
        );

        // Poll a few frames (mirroring `ui/compare_view.rs::show_one`'s own
        // per-frame `compare.poll()` call) until the Hex job catches up and
        // the pending target resolves.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            compare.poll();
            if compare.hex.as_ref().expect("hex").pending_target.is_none() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the pending target never resolved in time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let hex = compare.hex.as_ref().expect("hex");
        let expected_cell =
            hex_rows::cell_at_left_byte(&hex.alignment, expected_byte_offset).expect("cell");
        let expected_row = expected_cell / BYTES_PER_ROW;
        assert_eq!(
            hex.top,
            TextPos {
                region: 0,
                at: expected_row * BYTES_PER_ROW
            },
            "must end up on the row holding the original byte offset, not stuck at row 0"
        );
    }

    /// F37.10's Hex-mode sideways scroll, through `Compare::apply`: `Left`
    /// at offset 0 does nothing, and `Right` stops at the clamp (the row's
    /// own width minus the last-rendered pane width).
    #[test]
    fn hex_scroll_left_at_zero_does_nothing_and_right_stops_at_the_clamp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.bin");
        let right_path = dir.path().join("right.bin");
        std::fs::write(&left_path, vec![b'a'; 64]).expect("write left");
        std::fs::write(&right_path, vec![b'b'; 64]).expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        compare.apply(CompareAction::ToggleMode, counting_repaint());
        poll_until_done(compare.hex.as_mut().expect("hex"), Duration::from_secs(2));
        // A render would normally call `set_visible_columns`; set directly
        // here so the clamp has a real (narrow) pane width to clamp against.
        compare.hex.as_mut().expect("hex").set_visible_columns(10);

        compare.apply(CompareAction::ScrollLeft, counting_repaint());
        assert_eq!(
            compare.hex.as_ref().expect("hex").h_offset,
            0,
            "Left at offset 0 does nothing"
        );

        for _ in 0..50 {
            compare.apply(CompareAction::ScrollRight, counting_repaint());
        }
        let width = crate::viewer::hex::offset_width(64);
        let max_offset = hex_rows::row_char_width(width) as u64 - 10;
        assert_eq!(
            compare.hex.as_ref().expect("hex").h_offset,
            max_offset,
            "Right stops at the clamp"
        );
    }

    /// Code review MAJOR, round 3: a *short* file (`abbb`/`bbb`, 4 cells)
    /// at a pane width in the range the round-2 fix's own buggy formula
    /// broke (`visible_columns` between the wrong, hex-column-shrunk
    /// total of 27 and the real one of 64) must still show the indicator
    /// (`hex_rows::row_char_width_for` over this real width) and let
    /// `ScrollRight` actually reach the real ASCII tail - not get pinned
    /// to `h_offset == 0` because the old formula thought the whole row
    /// already fit.
    #[test]
    fn hex_scroll_right_reaches_real_content_for_a_short_file_at_a_narrow_pane_width() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_path = dir.path().join("left.txt");
        let right_path = dir.path().join("right.txt");
        std::fs::write(&left_path, b"abbb").expect("write left");
        std::fs::write(&right_path, b"bbb").expect("write right");

        let mut compare =
            Compare::open(1, left_path, right_path, counting_repaint()).expect("open");
        compare.apply(CompareAction::ToggleMode, counting_repaint());
        poll_until_done(compare.hex.as_mut().expect("hex"), Duration::from_secs(2));

        let width = crate::viewer::hex::offset_width(4);
        let real_width = hex_rows::row_char_width_for(width, 4);
        let visible_columns = 40; // Comfortably inside the 28-62 broken range.
        assert!(
            real_width > visible_columns,
            "sanity: the row must not actually fit in {visible_columns} columns, \
             real_width={real_width}"
        );
        compare
            .hex
            .as_mut()
            .expect("hex")
            .set_visible_columns(visible_columns);

        for _ in 0..50 {
            compare.apply(CompareAction::ScrollRight, counting_repaint());
        }
        let expected_max = real_width as u64 - visible_columns as u64;
        assert_eq!(
            compare.hex.as_ref().expect("hex").h_offset,
            expected_max,
            "must be able to scroll into the real ASCII tail, not stay pinned at 0"
        );
        assert!(
            compare.hex.as_ref().expect("hex").h_offset > 0,
            "must not stay stuck at offset 0"
        );
    }

    /// Code review MAJOR, round 2: a pending target the job will *never*
    /// reach (here, a `Stopped` job - `job: None` - whose alignment only
    /// covers the first 64 bytes, four rows, while the pending target
    /// points at byte 1000, well past that) must resolve to the last row
    /// actually compared (`row_count(64) - 1 == 3`) instead of staying
    /// pending forever.
    #[test]
    fn hex_pending_target_the_job_never_reaches_resolves_to_the_last_compared_row() {
        let mut alignment = Alignment::new();
        alignment.push(Region {
            left: 0..64,
            right: 0..64,
            kind: RegionKind::Equal,
        });
        let mut hex_state = ModeState::test_only(alignment, CompareStatus::Stopped);
        hex_state.pending_target = Some(PendingTarget {
            byte_offset: 1000,
            use_left: true,
        });

        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            FileSource::new(Box::new(Cursor::new(vec![0u8; 2000])), 2000),
            FileSource::new(Box::new(Cursor::new(vec![0u8; 2000])), 2000),
            ModeState::test_only(Alignment::new(), CompareStatus::Identical),
        );
        compare.hex = Some(hex_state);

        compare.poll();

        let hex = compare.hex.as_ref().expect("hex");
        assert!(
            hex.pending_target.is_none(),
            "a target the job will never reach must not stay pending forever"
        );
        assert_eq!(
            hex.top,
            TextPos {
                region: 0,
                at: 3 * BYTES_PER_ROW
            },
            "must fall back to the last row actually compared (row 3 of 4), not stay at row 0"
        );
    }

    /// [`hex_pending_target_the_job_never_reaches_resolves_to_the_last_compared_row`]'s
    /// own Text-mode counterpart: a `Failed` job (`job: None`) whose
    /// alignment only covers a 9-byte, 3-line file, with the pending
    /// target pointing at byte 1000 (well past the file) - must resolve to
    /// the last real line (`"cc\n"`, starting at offset 6) instead of
    /// staying pending.
    #[test]
    fn text_pending_target_the_job_never_reaches_resolves_to_the_last_compared_row() {
        let left_bytes = b"aa\nbb\ncc\n".to_vec();
        let mut alignment = Alignment::new();
        alignment.push(Region {
            left: 0..9,
            right: 0..9,
            kind: RegionKind::Equal,
        });
        let mut text_state = ModeState::test_only(alignment, CompareStatus::Failed("x".into()));
        text_state.pending_target = Some(PendingTarget {
            byte_offset: 1000,
            use_left: true,
        });

        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            FileSource::new(
                Box::new(Cursor::new(left_bytes.clone())),
                left_bytes.len() as u64,
            ),
            FileSource::new(
                Box::new(Cursor::new(left_bytes.clone())),
                left_bytes.len() as u64,
            ),
            text_state,
        );

        compare.poll();

        assert!(
            compare.text.pending_target.is_none(),
            "a target the job will never reach must not stay pending forever"
        );
        assert_eq!(
            compare.text.top,
            TextPos { region: 0, at: 6 },
            "must fall back to the last real line (\"cc\\n\", offset 6), not stay at row 0"
        );
    }

    /// Code review MAJOR, round 2: a rapid Text -> Hex -> Text toggle,
    /// where Hex never catches up to the original target in between, must
    /// not lose the original position. Text starts at a real offset;
    /// `ToggleMode` to Hex leaves `hex.pending_target` set (Hex has made no
    /// progress at all yet) and `hex.top` at its own default (row 0);
    /// `ToggleMode` back to Text must read the *pending* target, not
    /// `hex.top` (which never moved), and so land back exactly where Text
    /// started.
    #[test]
    fn toggling_back_before_the_pending_target_resolves_keeps_the_original_position() {
        // `hex.top` is deliberately left at row 0 (as if Hex had made
        // *some* progress - enough to have a non-empty alignment - but not
        // yet enough to cover byte 9, the original target) while
        // `hex.pending_target` still points at byte 9 ("dd\n"'s own
        // start) - the exact mismatch the bug produced: reading `hex.top`
        // directly would resolve to whatever row 0 happens to hold (byte
        // 0, "aa\n"), silently discarding the real target.
        let left_bytes = b"aa\nbb\ncc\ndd\nee\n".to_vec();
        let text = ModeState::identical(left_bytes.len() as u64);

        let mut hex_alignment = Alignment::new();
        hex_alignment.push(Region {
            left: 0..32,
            right: 0..32,
            kind: RegionKind::Equal,
        });
        let mut hex_state = ModeState::test_only(hex_alignment, CompareStatus::Running { done: 0 });
        hex_state.pending_target = Some(PendingTarget {
            byte_offset: 9,
            use_left: true,
        });
        assert_eq!(
            hex_state.top,
            TextPos { region: 0, at: 0 },
            "sanity: top is still at its own default row"
        );

        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            FileSource::new(
                Box::new(Cursor::new(left_bytes.clone())),
                left_bytes.len() as u64,
            ),
            FileSource::new(
                Box::new(Cursor::new(left_bytes.clone())),
                left_bytes.len() as u64,
            ),
            text,
        );
        compare.hex = Some(hex_state);

        compare.text_top_from_hex();

        assert_eq!(
            compare.text.top,
            TextPos { region: 0, at: 9 },
            "must recover the pending target (\"dd\\n\", byte 9), not jump to row 0's own \
             byte (\"aa\\n\", byte 0)"
        );
    }

    /// Code review MINOR, round 3: `hex_top_from_text`'s own early return
    /// when both `left_line`/`right_line` reads fail (so there is nothing
    /// to translate this attempt) must still clear a *stale*
    /// `hex.pending_target` left over from an earlier toggle - otherwise it
    /// could later resolve, once Hex's own job happens to catch up, against
    /// a position this particular attempt never actually confirmed.
    #[test]
    fn hex_top_from_text_clears_a_stale_pending_target_on_a_double_read_error() {
        struct AlwaysFails;
        impl Read for AlwaysFails {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("boom"))
            }
        }
        impl Seek for AlwaysFails {
            fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
                Ok(0)
            }
        }

        let mut text_alignment = Alignment::new();
        text_alignment.push(Region {
            left: 0..10,
            right: 0..10,
            kind: RegionKind::Equal,
        });
        let text = ModeState::test_only(text_alignment, CompareStatus::Identical);

        let mut hex_alignment = Alignment::new();
        hex_alignment.push(Region {
            left: 0..64,
            right: 0..64,
            kind: RegionKind::Equal,
        });
        let mut hex_state = ModeState::test_only(hex_alignment, CompareStatus::Running { done: 0 });
        hex_state.pending_target = Some(PendingTarget {
            byte_offset: 999,
            use_left: true,
        });

        let mut compare = Compare::test_only(
            1,
            PathBuf::from("left.bin"),
            PathBuf::from("right.bin"),
            FileSource::new(Box::new(AlwaysFails), 10),
            FileSource::new(Box::new(AlwaysFails), 10),
            text,
        );
        compare.hex = Some(hex_state);

        compare.hex_top_from_text();

        assert!(
            compare.hex.as_ref().expect("hex").pending_target.is_none(),
            "a stale pending target must be cleared after a double read-error attempt, not \
             left to resolve later against an unconfirmed position"
        );
    }
}
