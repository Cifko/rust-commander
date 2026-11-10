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
pub mod refine;
pub mod text_rows;
pub mod worker;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
}

/// One mode's (Text or Hex) own comparison progress (F37.5/F37.8): the
/// alignment built so far, the status it implies, and the background
/// [`Job`] computing it, if one is still running.
///
/// T156 (F37.4/F37.10) adds the Text-mode scroll/view state: `top`, `layout`,
/// `error`, `action_error_pending` and `wheel_remainder`, following
/// `viewer::Viewer`'s own T132 fields and rules exactly (see each field's own
/// doc comment for the mapping). These same fields exist on a Hex `ModeState`
/// too (`ModeState` is one type for both modes), but stay at their defaults,
/// unused, until T158 gives Hex mode its own movement/rendering.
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
    /// F37.7's own LRU of already-[`refine::refine`]d `Diff` regions, keyed
    /// by region index (`refine::RefineCache`'s own doc comment) -
    /// `ui/compare_view.rs`'s renderer fills it lazily, the first time a
    /// region is actually drawn, and [`Compare::apply`]'s `ToggleMode` drops
    /// it. Always present, but only ever filled in `ViewMode::Text` - a Hex
    /// `ModeState` (T158 on) simply never draws into it.
    pub refine_cache: RefineCache,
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
}

impl Default for TextLayout {
    fn default() -> Self {
        Self {
            page_rows: 1,
            page_end: TextPos::default(),
            end_visible: false,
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
            refine_cache: RefineCache::new(),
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
            refine_cache: RefineCache::new(),
        }
    }

    /// Records what the renderer just measured about the page it drew from
    /// `top` (mirrors `Viewer::note_layout`, T132) - read back by
    /// `Compare`'s own `PageUp`/`PageDown`/`Bottom` and the status bar's `%`.
    pub fn note_layout(&mut self, page_rows: usize, page_end: TextPos, end_visible: bool) {
        self.layout = TextLayout {
            page_rows: page_rows.max(1),
            page_end,
            end_visible,
        };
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
        })
    }

    /// Drains both modes' channels into their `Alignment`/`status`
    /// ([`ModeState::poll`]). Called once per frame.
    pub fn poll(&mut self) {
        self.text.poll();
        if let Some(hex) = &mut self.hex {
            hex.poll();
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

    /// Applies one [`CompareAction`] (T156). `ToggleMode` flips `mode` and,
    /// landing on `Hex`, starts the Hex comparison the first time
    /// ([`Compare::ensure_hex`], F37.12's lazy build) - moved here from
    /// `ui/compare_view.rs`'s own former `apply_compare_action` (T155),
    /// unchanged, now alongside the movement actions this task adds, the
    /// same single-`apply`-method shape `viewer::Viewer::apply` already
    /// has. `Close` is handled by the caller (`ui/compare_view.rs`), not
    /// here, mirroring `Viewer::apply`'s own doc comment on why. The six
    /// movement actions move `text.top` only in [`ViewMode::Text`]
    /// (`Compare::apply_text_movement`); Hex's own arithmetic is T158's.
    /// `NextDiff`/`PrevDiff` (T159) and `ScrollLeft`/`ScrollRight` (T158) are
    /// no-ops for now, exactly as `ui/compare_view.rs`'s own former stub left
    /// them.
    pub fn apply(&mut self, action: CompareAction, repaint: Arc<dyn Fn() + Send + Sync>) {
        match action {
            CompareAction::ToggleMode => {
                self.mode = match self.mode {
                    ViewMode::Text => ViewMode::Hex,
                    ViewMode::Hex => ViewMode::Text,
                };
                if self.mode == ViewMode::Hex {
                    self.ensure_hex(repaint);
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
            | CompareAction::Bottom => {
                if self.mode == ViewMode::Text {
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
                // ViewMode::Hex: T158's own arithmetic.
            }
            CompareAction::NextDiff | CompareAction::PrevDiff => {} // T159.
            CompareAction::ScrollLeft | CompareAction::ScrollRight => {} // T158.
        }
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

    /// `Bottom`'s target (F37.10's End/Ctrl+End: "the last window-full of
    /// what has been compared so far") - the alignment's very last row,
    /// stepped back `layout.page_rows - 1` more times with
    /// [`text_rows::prev_row`] so the whole last window-full ends up on
    /// screen, mirroring `Viewer::bottom_target`. `TextPos::default()` (region
    /// 0, row/offset 0) for an empty alignment (F37.14: two empty files).
    fn text_bottom_target(&mut self) -> io::Result<TextPos> {
        let regions = self.text.alignment.regions();
        if regions.is_empty() {
            return Ok(TextPos::default());
        }
        let last_idx = regions.len() - 1;
        let last_region = &regions[last_idx];
        let mut pos = match &last_region.kind {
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
    pub fn scroll_to_weight_fraction(&mut self, f: f64) {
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
            refine_cache: RefineCache::new(),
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
}
