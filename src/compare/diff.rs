//! The file-compare diff core (F37.5/F37.8, T153): entirely egui-free, with
//! no dependency on anything in `ui/` - [`run`] takes two
//! [`crate::viewer::FileSource`]s and reports the result as a stream of
//! [`DiffEvent`]s through a plain callback, so a later task can drive it
//! from a background thread with no `egui` type anywhere in its call chain.
//!
//! The result is an *alignment* ([`Alignment`]): an ordered list of
//! [`Region`]s, each either [`RegionKind::Equal`] or [`RegionKind::Diff`]
//! (F37.5). [`run`] finds it in four steps (F37.8):
//! 1. the identical prefix, emitted in pieces as it is found;
//! 2. the identical suffix (found now, emitted once the rest is done);
//! 3. the part in between, in bounded windows diffed with Myers
//!    (`similar::capture_diff_slices_deadline`, Q181), each window either
//!    committed, carried into the next window, or resynced past a span
//!    neither side can align locally;
//! 4. the suffix, then [`DiffEvent::Done`].
//!
//! Units are display lines (`crate::viewer::text::line_at`, hashed with
//! `std::hash::DefaultHasher` - Q182's accepted ~2^-64 collision chance) in
//! [`crate::viewer::ViewMode::Text`], or raw bytes in
//! [`crate::viewer::ViewMode::Hex`].

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};

use crate::viewer::source::{FileSource, PAGE_SIZE};
use crate::viewer::text;
use crate::viewer::ViewMode;

/// How many bytes a progressively-emitted identical-prefix piece holds at
/// most (F37.8's own task text: "in pieces of at most 64 MiB").
const PREFIX_PIECE_BYTES: u64 = 64 * 1024 * 1024;

/// How many times [`take_anchor_hex`]/[`take_anchor_text`] will skip past a
/// degenerate anchor (F37.8's resync: "moving forward at most 16 times").
const MAX_ANCHOR_SKIPS: u32 = 16;

/// How many times [`find_suffix`]'s own backward scan will restart after a
/// shrink is discovered mid-scan (T153 round 5 CHANGES_REQUESTED MAJOR: a
/// defense-in-depth backstop, not expected to ever actually bind - a
/// restart only happens when a length has genuinely gone down, which is
/// itself now checked separately, but this caps the cost of a pathological
/// reader that keeps shrinking a little further on every single attempt).
const MAX_SUFFIX_RESTARTS: u32 = 64;

/// One region of an [`Alignment`] (F37.5): either the same bytes on both
/// sides, or a difference whose left and right parts tile their own file
/// exactly (one part may be empty, e.g. a pure insertion or deletion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub left: Range<u64>,
    pub right: Range<u64>,
    pub kind: RegionKind,
}

/// [`Region`]'s own two kinds (F37.5). The line counts and marks in
/// [`RegionKind::Diff`] are meaningful in [`ViewMode::Text`] only - always 0
/// and empty in [`ViewMode::Hex`], where bytes are the only unit (Q184).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionKind {
    Equal,
    Diff {
        left_lines: u64,
        right_lines: u64,
        /// The start offsets of this side's display lines 0, 64, 128, ...
        /// counted from the start of this `Diff` region - a checkpoint
        /// every 64 lines so a later lookup (T156) never needs more than 63
        /// `line_at` steps from the nearest one.
        left_marks: Vec<u64>,
        right_marks: Vec<u64>,
    },
}

/// What [`run`] reports as it goes, through its `sink` callback.
#[derive(Debug, Clone)]
pub enum DiffEvent {
    Regions(Vec<Region>),
    Progress { done: u64 },
    Approximate,
    Stopped,
    Done,
}

/// The bounds [`run`] works within (F37.8). [`Limits::DEFAULT`] is F37.8's
/// own numbers; tests use smaller ones so the window/resync/anchor machinery
/// can be exercised on tiny fixtures.
#[derive(Debug, Clone)]
pub struct Limits {
    text_window_lines: usize,
    hex_window_bytes: usize,
    deadline: Duration,
    short_deadline: Duration,
    resync_lines: u64,
    resync_bytes: u64,
    anchor_lines: usize,
    anchor_bytes: usize,
    max_differences: usize,
}

impl Limits {
    /// F37.8's own numbers: a window of 65,536 display lines (Text) or
    /// 256 KiB (Hex) per side; a 250 ms deadline, 25 ms right after a window
    /// that hit it; a resync range of 1,000,000 lines or 64 MiB, searched
    /// with a 4-line or 64-byte anchor; and a cap of 100,000 differences.
    pub const DEFAULT: Limits = Limits {
        text_window_lines: 65_536,
        hex_window_bytes: 256 * 1024,
        deadline: Duration::from_millis(250),
        short_deadline: Duration::from_millis(25),
        resync_lines: 1_000_000,
        resync_bytes: 64 * 1024 * 1024,
        anchor_lines: 4,
        anchor_bytes: 64,
        max_differences: 100_000,
    };
}

/// A region's weight (F37.10): `max(left.len(), right.len())`, the scroll
/// bar's own measure - also Hex mode's own cell count, since there a region
/// is exactly that many aligned cells.
fn region_weight(region: &Region) -> u64 {
    let left_len = region.left.end - region.left.start;
    let right_len = region.right.end - region.right.start;
    left_len.max(right_len)
}

/// The ordered list of [`Region`]s a caller accumulates from [`run`]'s
/// [`DiffEvent::Regions`] batches (T153's own tests do this directly; later
/// tasks' `Compare`/`ModeState` do the same from a background worker's
/// events). [`push`](Alignment::push) merges adjacent regions of the same
/// kind, since [`run`] does not promise that every `Equal`-`Equal` or
/// `Diff`-`Diff` pair it emits across two different events is already
/// combined.
#[derive(Debug, Clone, Default)]
pub struct Alignment {
    regions: Vec<Region>,
    /// `weight_starts[i]` is the sum of `region_weight` over
    /// `regions[0..i]` - `regions[i]`'s own start along the scroll bar's
    /// measure (F37.10).
    weight_starts: Vec<u64>,
    total_weight: u64,
}

impl Alignment {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    pub fn total_weight(&self) -> u64 {
        self.total_weight
    }

    /// Appends `region`, merging it into the last region when both are
    /// `Equal`, or both are `Diff` (line counts added, marks concatenated).
    ///
    /// *Correction (T153 code review round 2):* `run` itself now never
    /// *emits* two adjacent `Diff` regions in the first place - it keeps one
    /// pending `Diff` open across a window boundary, a resync and the
    /// one-sided "middle used up" case alike, and computes that pending
    /// `Diff`'s marks correctly placed (at the real global every-64-lines
    /// boundaries) as it goes, since it still has every unit's own offset in
    /// hand at that point. So this Diff+Diff branch is only ever a
    /// defensive fallback for a caller that pushes two already-separate
    /// `Diff` regions itself (as this module's own tests sometimes do to
    /// exercise `push` directly) - unlike the previous round's attempt, it
    /// must never silently drop marks (a lookup that trusts an incomplete
    /// `*_marks` could need an unbounded number of `line_at` steps instead
    /// of the promised at most 63), so it simply concatenates them. Doing
    /// that can leave the merged region's marks spaced somewhat unevenly
    /// right around the merge point when the first region's own line count
    /// was not itself a multiple of 64 - a real but minor cost (at most one
    /// lookup near that one seam needs more than 63 steps) that only this
    /// fallback path, not `run`'s own output, can ever incur.
    pub fn push(&mut self, region: Region) {
        let merge = match (self.regions.last(), &region.kind) {
            (Some(last), RegionKind::Equal) => matches!(last.kind, RegionKind::Equal),
            (Some(last), RegionKind::Diff { .. }) => matches!(last.kind, RegionKind::Diff { .. }),
            (None, _) => false,
        };
        if !merge {
            self.weight_starts.push(self.total_weight);
            self.total_weight += region_weight(&region);
            self.regions.push(region);
            return;
        }
        let idx = self.regions.len() - 1;
        let last = &mut self.regions[idx];
        last.left.end = region.left.end;
        last.right.end = region.right.end;
        if let RegionKind::Diff {
            left_lines: new_left_lines,
            right_lines: new_right_lines,
            left_marks: new_left_marks,
            right_marks: new_right_marks,
        } = region.kind
        {
            if let RegionKind::Diff {
                left_lines,
                right_lines,
                left_marks,
                right_marks,
            } = &mut last.kind
            {
                *left_lines += new_left_lines;
                *right_lines += new_right_lines;
                left_marks.extend(new_left_marks);
                right_marks.extend(new_right_marks);
            }
        }
        self.total_weight = self.weight_starts[idx] + region_weight(&self.regions[idx]);
    }

    /// Indices of every `Diff` region, in order (F37.13's N/P build on this).
    pub fn diff_indices(&self) -> Vec<usize> {
        self.regions
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r.kind, RegionKind::Diff { .. }))
            .map(|(i, _)| i)
            .collect()
    }

    /// The index of the region that owns weight `w` (F37.10): the largest
    /// index whose own weight-start is `<= w`, found by binary search.
    pub fn region_at_weight(&self, w: u64) -> Option<usize> {
        if self.regions.is_empty() {
            return None;
        }
        match self.weight_starts.binary_search(&w) {
            Ok(i) => Some(i),
            Err(0) => Some(0),
            Err(i) => Some(i - 1),
        }
    }

    /// Region `idx`'s own weight-start (F37.10) - the sum of every earlier
    /// region's own weight, already kept (not recomputed) in
    /// `weight_starts`, [`Alignment::push`]'s own running tally. `idx` past
    /// the end gives [`Alignment::total_weight`] (T156, `compare::
    /// text_rows`'s own callers, review finding: avoids every caller
    /// re-summing `regions()[..idx]` from scratch, which would otherwise
    /// cost `O(idx)` on every call, up to `O(max_differences)`).
    pub fn weight_start(&self, idx: usize) -> u64 {
        self.weight_starts
            .get(idx)
            .copied()
            .unwrap_or(self.total_weight)
    }
}

/// Outcome of the middle phase (T153's internal control flow only, not part
/// of the public API): distinguishes "the caller cancelled" (no further
/// events, including no suffix/`Done`) from "the cap was hit" (`Stopped`
/// already sent) from a normal finish (suffix/`Done` still to come).
/// `Completed` carries the `(left_pos, right_pos)` the middle phase actually
/// stopped at - not necessarily the `suffix_start` `run` originally passed
/// in, since F37.9's "a file that shrinks is treated as ending at its new
/// end" (T153 code review round 3, MAJOR) means the middle phase may have
/// had to clamp that boundary downward if either source shrank mid-compare;
/// `run`'s own final suffix `Equal` must start from here, not from the
/// original (possibly now-stale) `suffix_start`.
enum MiddleOutcome {
    Completed {
        left_pos: u64,
        right_pos: u64,
        pending: PendingTail,
    },
    Cancelled,
    StoppedAtCap,
}

/// The middle phase's own still-open `Diff` accumulator (if any), carried
/// out of [`run_middle_hex`]/[`run_middle_text`] *unflushed* and handed to
/// [`emit_final_suffix`] (T153 round 5 MINOR fix) rather than being flushed
/// as a `Region` right there. Flushing it inside the middle phase and then
/// letting `emit_final_suffix` separately emit its own trailing `Diff` -
/// found during a shrink's mismatched-content case, or the final suffix's
/// one-sided leftover - would otherwise: violate `run`'s own "never two
/// adjacent `Diff` regions" contract in the raw event stream (not merged
/// until some later `Alignment::push`, if ever); restart that trailing
/// `Diff`'s own marks from line 0 instead of continuing the real running
/// count the middle phase had already reached; and never count that
/// trailing piece against `max_differences` at all. Carrying it open lets
/// `emit_final_suffix` call the exact same `extend_*_pending`/
/// `flush_*_pending` pair the middle phase itself uses, so whichever piece
/// it needs to add - if any - becomes part of the *same* accumulator
/// instead of a second one.
enum PendingTail {
    Hex(Option<PendingDiffHex>),
    Text(Option<PendingDiffText>),
}

/// The outcome of a scan that can run for a long time with no caller-visible
/// progress in between - a resync search (bounded by `resync_lines`/
/// `resync_bytes`) or a one-sided Text line count (bounded only by the
/// file's own remaining length, F37.14) - and so must check `cancel` itself,
/// at least once per page (Hex) or every line (Text), rather than only
/// between whole windows (Q187, T153 code review round 2: found as a real,
/// reproducible non-cancelling loop, not a hypothetical). `Done` carries
/// whatever the scan actually produces (a match or `None`, for a search; a
/// line count, for `count_lines_between`, which has no "not found" case of
/// its own); `Cancelled` means it stopped early, with no further reads,
/// because `cancel` was seen set.
#[derive(Debug)]
enum Scan<T> {
    Done(T),
    Cancelled,
}

/// Runs F37.8's comparison of `left` against `right` in `mode`, reporting
/// progress and the result through `sink`. Checks `cancel` before every read
/// and every window, returning `Ok(())` with no further events as soon as it
/// is seen set. A read error from either source is returned as `Err`
/// straight away (F37.9's caller turns it into its own message).
pub fn run(
    left: &mut FileSource,
    right: &mut FileSource,
    mode: ViewMode,
    limits: &Limits,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    let prefix_end = match find_prefix(left, right, mode, cancel, sink)? {
        Some(p) => p,
        None => return Ok(()),
    };

    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    let suffix_start = match find_suffix(left, right, mode, prefix_end, cancel)? {
        Some(s) => s,
        None => return Ok(()),
    };

    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    let outcome = match mode {
        ViewMode::Hex => {
            run_middle_hex(left, right, limits, prefix_end, suffix_start, cancel, sink)?
        }
        ViewMode::Text => {
            run_middle_text(left, right, limits, prefix_end, suffix_start, cancel, sink)?
        }
    };
    let (final_left_pos, final_right_pos, pending) = match outcome {
        MiddleOutcome::Cancelled | MiddleOutcome::StoppedAtCap => return Ok(()),
        MiddleOutcome::Completed {
            left_pos,
            right_pos,
            pending,
        } => (left_pos, right_pos, pending),
    };

    // F37.9: "a file that shrinks is treated as ending at its new end" -
    // read each length fresh here, rather than trusting a snapshot taken
    // before the middle phase ran. T153 round 5 architectural fix: if
    // `pending` is already open, its own end *is* `final_left_pos`/
    // `final_right_pos` (the middle phase always keeps the two in lock
    // step - see [`PendingTail`]'s own doc comment) - already-committed
    // data that real reads once confirmed, which a *further* shrink
    // discovered only this late must not un-commit by letting either
    // `left_len`/`right_len` or the final position fall back below it
    // (the same "never move backward" rule `run_middle_hex`'s own doc
    // comment explains, applied at this phase boundary too - the actual
    // MAJOR this round: a 400,000-byte repro with a shrink discovered on
    // read 4, after the first page was already committed into `pending`).
    // A further shrink past that floor then just means there is nothing
    // left over for `emit_final_suffix` to add on that side, not that
    // something already committed stops existing.
    let (pending_left_floor, pending_right_floor) = match &pending {
        PendingTail::Hex(Some(p)) => (p.left_end, p.right_end),
        PendingTail::Text(Some(p)) => (p.left_end, p.right_end),
        PendingTail::Hex(None) | PendingTail::Text(None) => (0, 0),
    };
    let left_len = left.len().max(pending_left_floor);
    let right_len = right.len().max(pending_right_floor);
    let final_left_pos = final_left_pos.min(left_len).max(pending_left_floor);
    let final_right_pos = final_right_pos.min(right_len).max(pending_right_floor);

    let mut differences = 0usize;
    if !emit_final_suffix(
        left,
        right,
        final_left_pos,
        final_right_pos,
        left_len,
        right_len,
        pending,
        &mut differences,
        cancel,
        sink,
    )? {
        return Ok(());
    }
    sink(DiffEvent::Done);
    Ok(())
}

/// Dispatches to [`emit_final_suffix_hex`]/[`emit_final_suffix_text`]
/// (T153 round 5 architectural fix: `pending` is mode-specific, carried as
/// [`PendingTail`], so this just unwraps it and hands off). See either of
/// those two for the actual logic, which is identical in shape between the
/// two modes; `differences` is updated for whatever this call itself
/// flushes, the same contract as `commit_ops_hex`/`commit_ops_text`'s own
/// `differences` parameter.
#[allow(clippy::too_many_arguments)]
fn emit_final_suffix(
    left: &mut FileSource,
    right: &mut FileSource,
    final_left_pos: u64,
    final_right_pos: u64,
    left_len: u64,
    right_len: u64,
    pending: PendingTail,
    differences: &mut usize,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<bool> {
    match pending {
        PendingTail::Hex(pending) => emit_final_suffix_hex(
            left,
            right,
            final_left_pos,
            final_right_pos,
            left_len,
            right_len,
            pending,
            differences,
            cancel,
            sink,
        ),
        PendingTail::Text(pending) => emit_final_suffix_text(
            left,
            right,
            final_left_pos,
            final_right_pos,
            left_len,
            right_len,
            pending,
            differences,
            cancel,
            sink,
        ),
    }
}

/// Emits F37.8's final suffix `Equal` for [`ViewMode::Hex`], correctly
/// handling the case where the two sides' own independently-clamped
/// remaining lengths differ (T153 round 4 MAJOR fix: a shrink during the
/// suffix scan or the middle phase can leave the two sides with different
/// amounts left over, which must not be papered over by emitting
/// `final_left_pos..left_len` against `final_right_pos..right_len` as one
/// `Equal` regardless - [`Region`]'s own contract is that an `Equal`
/// region's two sides are the *same bytes*, which requires them to be the
/// same length too). The overwhelmingly common case - nothing shrank, so
/// the two remaining lengths already agree - costs no extra reads at all:
/// `find_suffix` already confirmed this exact span matches, byte for byte,
/// when it first found it, and a pure shrink cannot change the value of a
/// byte that still exists, only remove trailing ones - so re-reading it
/// all again here would just double the cost of every ordinary comparison
/// for no benefit. Only once the two lengths actually differ is there
/// anything to reconcile: the common minimum length is re-verified (in
/// bounded, at-most-one-page-at-a-time chunks, since unlike the normal
/// case this span was never previously confirmed as a whole) before being
/// emitted as `Equal`, then a single one-sided `Diff` covers whatever is
/// left over on the longer side.
///
/// `pending` - the middle phase's own still-open `Diff`, if any (T153
/// round 5 MINOR fix) - is always *extended* with whatever this function
/// itself needs to add on top, via the exact same `extend_hex_pending`/
/// `flush_hex_pending` pair the middle phase uses, rather than a second
/// `Diff` being sunk separately: that was the previous round's own bug,
/// which both violated "never two adjacent `Diff`s" in the raw event
/// stream and left this trailing piece uncounted against
/// `max_differences`. Whenever this function's own next step is an
/// `Equal` instead (the common-case fast path, or the verified-common-
/// prefix piece below it), `pending` is flushed *first*, so the wire order
/// still reads Diff-then-Equal. Returns `Ok(false)` if `cancel` was seen
/// set partway through (the caller must not emit `Done` in that case).
#[allow(clippy::too_many_arguments)]
fn emit_final_suffix_hex(
    left: &mut FileSource,
    right: &mut FileSource,
    final_left_pos: u64,
    final_right_pos: u64,
    left_len: u64,
    right_len: u64,
    mut pending: Option<PendingDiffHex>,
    differences: &mut usize,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<bool> {
    let left_remaining = left_len - final_left_pos;
    let right_remaining = right_len - final_right_pos;

    if left_remaining == right_remaining {
        flush_hex_pending(&mut pending, differences, sink);
        if left_remaining > 0 {
            sink(DiffEvent::Regions(vec![Region {
                left: final_left_pos..left_len,
                right: final_right_pos..right_len,
                kind: RegionKind::Equal,
            }]));
        }
        return Ok(true);
    }

    let common = left_remaining.min(right_remaining);

    let mut common_matches = true;
    let mut offset = 0u64;
    while offset < common {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let chunk = (common - offset).min(PAGE_SIZE as u64) as usize;
        let lb = left.read(final_left_pos + offset, chunk)?;
        let rb = right.read(final_right_pos + offset, chunk)?;
        if lb.len() != chunk || rb.len() != chunk || lb != rb {
            common_matches = false;
            break;
        }
        offset += chunk as u64;
    }

    if !common_matches {
        // Rare: the content actually differs (not just a pure shrink)
        // somewhere in what should have been the already-confirmed
        // matching suffix. Treat the whole remainder as one Diff - part of
        // `pending` if it was already open - rather than an Equal plus a
        // separately-computed mismatched piece, both to stay correct and
        // to avoid ever emitting two adjacent Diffs.
        if left_remaining > 0 || right_remaining > 0 {
            extend_hex_pending(
                &mut pending,
                final_left_pos..left_len,
                final_right_pos..right_len,
            );
        }
        flush_hex_pending(&mut pending, differences, sink);
        return Ok(true);
    }

    // T153 round 5 CHANGES_REQUESTED MAJOR fix: `pending` is flushed here,
    // separately from the leftover handled below, *only* when there is
    // a real `Equal` about to separate the two - if `common == 0` (no
    // `Equal` at all), flushing `pending` now and then building a *new*
    // one for the leftover below would emit two adjacent `Diff`s with
    // nothing between them. Leaving `pending` open here instead lets the
    // leftover's own `extend_*_pending` call below fold into this same
    // accumulator, so the two merge into one `Diff` exactly like any
    // other adjacent non-`Equal` pieces do.
    if common > 0 {
        flush_hex_pending(&mut pending, differences, sink);
        sink(DiffEvent::Regions(vec![Region {
            left: final_left_pos..final_left_pos + common,
            right: final_right_pos..final_right_pos + common,
            kind: RegionKind::Equal,
        }]));
    }

    if left_remaining > common {
        extend_hex_pending(
            &mut pending,
            final_left_pos + common..left_len,
            right_len..right_len,
        );
        flush_hex_pending(&mut pending, differences, sink);
    } else if right_remaining > common {
        extend_hex_pending(
            &mut pending,
            left_len..left_len,
            final_right_pos + common..right_len,
        );
        flush_hex_pending(&mut pending, differences, sink);
    }

    Ok(true)
}

/// The Text counterpart of [`emit_final_suffix_hex`] - identical shape,
/// but every `Diff` piece this function itself adds also needs its own
/// line count and marks, continuing whatever running count `pending`
/// already had (T153 round 5 MINOR fix: the previous round's
/// `text_lines_or_zero` always started a fresh count from line 0, even
/// when extending an already-open `pending` whose own marks must land at
/// the *real* every-64-lines boundary, not one restarted from 0 at the
/// seam) - and using the position [`count_lines_between`] actually
/// *reached*, not the `end` it was asked for, to build each `Region`'s own
/// range (same round's own fix to the one place this had been missed: a
/// shrink discovered mid-count here must shorten the emitted range too,
/// not just the line count within it).
#[allow(clippy::too_many_arguments)]
fn emit_final_suffix_text(
    left: &mut FileSource,
    right: &mut FileSource,
    final_left_pos: u64,
    final_right_pos: u64,
    left_len: u64,
    right_len: u64,
    mut pending: Option<PendingDiffText>,
    differences: &mut usize,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<bool> {
    let left_remaining = left_len - final_left_pos;
    let right_remaining = right_len - final_right_pos;

    if left_remaining == right_remaining {
        flush_text_pending(&mut pending, differences, sink);
        if left_remaining > 0 {
            sink(DiffEvent::Regions(vec![Region {
                left: final_left_pos..left_len,
                right: final_right_pos..right_len,
                kind: RegionKind::Equal,
            }]));
        }
        return Ok(true);
    }

    let common = left_remaining.min(right_remaining);

    let mut common_matches = true;
    let mut offset = 0u64;
    while offset < common {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let chunk = (common - offset).min(PAGE_SIZE as u64) as usize;
        let lb = left.read(final_left_pos + offset, chunk)?;
        let rb = right.read(final_right_pos + offset, chunk)?;
        if lb.len() != chunk || rb.len() != chunk || lb != rb {
            common_matches = false;
            break;
        }
        offset += chunk as u64;
    }

    if !common_matches {
        if left_remaining > 0 || right_remaining > 0 {
            let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
            let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
            let (left_lines, left_marks, left_reached) =
                match count_lines_between(left, running_left, final_left_pos, left_len, cancel)? {
                    Scan::Cancelled => return Ok(false),
                    Scan::Done(v) => v,
                };
            let (right_lines, right_marks, right_reached) = match count_lines_between(
                right,
                running_right,
                final_right_pos,
                right_len,
                cancel,
            )? {
                Scan::Cancelled => return Ok(false),
                Scan::Done(v) => v,
            };
            extend_text_pending(
                &mut pending,
                TextSpan {
                    range: final_left_pos..left_reached,
                    lines: left_lines,
                    marks: left_marks,
                },
                TextSpan {
                    range: final_right_pos..right_reached,
                    lines: right_lines,
                    marks: right_marks,
                },
            );
        }
        flush_text_pending(&mut pending, differences, sink);
        return Ok(true);
    }

    // T153 round 5 CHANGES_REQUESTED MAJOR fix - see `emit_final_suffix_hex`'s
    // own matching comment for why `pending` is only flushed here when
    // there is a real `Equal` about to separate it from the leftover
    // handled below.
    if common > 0 {
        flush_text_pending(&mut pending, differences, sink);
        sink(DiffEvent::Regions(vec![Region {
            left: final_left_pos..final_left_pos + common,
            right: final_right_pos..final_right_pos + common,
            kind: RegionKind::Equal,
        }]));
    }

    if left_remaining > common {
        let start = final_left_pos + common;
        // T153 round 5 CHANGES_REQUESTED MAJOR fix: this leftover can now
        // extend an already-open `pending` (the `common == 0` case just
        // above), not only ever start a brand new one the way it always
        // did when `pending` was unconditionally flushed first - so its
        // own running count must continue from `pending`'s, not restart
        // at 0 (the same bug class as the `!common_matches` branch's own
        // fix above, in a second spot).
        let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
        let (lines, marks, reached) =
            match count_lines_between(left, running_left, start, left_len, cancel)? {
                Scan::Cancelled => return Ok(false),
                Scan::Done(v) => v,
            };
        extend_text_pending(
            &mut pending,
            TextSpan {
                range: start..reached,
                lines,
                marks,
            },
            TextSpan {
                range: right_len..right_len,
                lines: 0,
                marks: Vec::new(),
            },
        );
        flush_text_pending(&mut pending, differences, sink);
    } else if right_remaining > common {
        let start = final_right_pos + common;
        let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
        let (lines, marks, reached) =
            match count_lines_between(right, running_right, start, right_len, cancel)? {
                Scan::Cancelled => return Ok(false),
                Scan::Done(v) => v,
            };
        extend_text_pending(
            &mut pending,
            TextSpan {
                range: left_len..left_len,
                lines: 0,
                marks: Vec::new(),
            },
            TextSpan {
                range: start..reached,
                lines,
                marks,
            },
        );
        flush_text_pending(&mut pending, differences, sink);
    }

    Ok(true)
}

/// Hashes `bytes` with `std::hash::DefaultHasher` (Q182).
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

// ---------------------------------------------------------------------
// Step 1: the identical prefix.
// ---------------------------------------------------------------------

/// Scans forward from byte 0 on both sides for where they start to differ
/// (F37.8), emitting the confirmed-identical start as `Equal` in pieces of
/// at most [`PREFIX_PIECE_BYTES`] as it goes. Returns `None` if `cancel` was
/// seen set (no further events sent). In [`ViewMode::Text`], every emitted
/// piece - the final one included - ends just after an LF, so the middle
/// phase that follows always starts on a line boundary; a piece is held
/// back past the size cap until one appears.
fn find_prefix(
    left: &mut FileSource,
    right: &mut FileSource,
    mode: ViewMode,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<Option<(u64, u64)>> {
    let max_pos = left.len().min(right.len());
    let mut pos = 0u64;
    let mut emitted = 0u64;
    let mut last_lf_end = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        if pos >= max_pos {
            break;
        }
        let chunk_len = (max_pos - pos).min(PAGE_SIZE as u64) as usize;
        let lb = left.read(pos, chunk_len)?;
        let rb = right.read(pos, chunk_len)?;
        let n = lb.len().min(rb.len());
        if lb[..n] == rb[..n] {
            if mode == ViewMode::Text {
                if let Some(rel) = lb[..n].iter().rposition(|&b| b == b'\n') {
                    last_lf_end = pos + rel as u64 + 1;
                }
            }
            pos += n as u64;
            if lb.len() < chunk_len || rb.len() < chunk_len {
                break;
            }
        } else {
            let common = lb[..n]
                .iter()
                .zip(rb[..n].iter())
                .take_while(|(a, b)| a == b)
                .count();
            if mode == ViewMode::Text {
                if let Some(rel) = lb[..common].iter().rposition(|&b| b == b'\n') {
                    last_lf_end = pos + rel as u64 + 1;
                }
            }
            pos += common as u64;
            break;
        }

        let candidate_end = if mode == ViewMode::Text {
            last_lf_end
        } else {
            pos
        };
        if candidate_end > emitted && pos - emitted >= PREFIX_PIECE_BYTES {
            sink(DiffEvent::Regions(vec![Region {
                left: emitted..candidate_end,
                right: emitted..candidate_end,
                kind: RegionKind::Equal,
            }]));
            emitted = candidate_end;
        }
    }

    let final_end = if mode == ViewMode::Text {
        last_lf_end
    } else {
        pos
    };
    if final_end > emitted {
        sink(DiffEvent::Regions(vec![Region {
            left: emitted..final_end,
            right: emitted..final_end,
            kind: RegionKind::Equal,
        }]));
    }
    Ok(Some((final_end, final_end)))
}

// ---------------------------------------------------------------------
// Step 2: the identical suffix.
// ---------------------------------------------------------------------

/// Scans backward from both ends for where the files stop differing
/// (F37.8), never past `prefix_end`. Returns `None` if `cancel` was seen
/// set. In [`ViewMode::Text`], the raw identical suffix is moved forward to
/// just after its first LF, so it borders a whole line; with no LF in it at
/// all, there is no usable suffix.
fn find_suffix(
    left: &mut FileSource,
    right: &mut FileSource,
    mode: ViewMode,
    prefix_end: (u64, u64),
    cancel: &AtomicBool,
) -> io::Result<Option<(u64, u64)>> {
    // T153 round 5 architectural fix: this used to take a single
    // `left_len`/`right_len` snapshot once, accumulate `k` (bytes
    // confirmed equal, scanning backward from the end) against it across
    // the *whole* backward scan, and - on discovering a shrink mid-scan
    // via a short read - just stop extending `k` any further without
    // restarting anything. That is not enough: every chunk that had
    // already contributed to `k` was read at an absolute position derived
    // from the *old* (now-stale) length (`left_len - k - chunk_len`), so
    // once the length changes, `k` no longer means "how many of the
    // *current* file's own trailing bytes match" at all - it is a genuine
    // run of equal bytes, but one anchored to an end position that no
    // longer applies. The old code then combined that stale `k` with the
    // *fresh*, post-shrink length anyway (`raw_right = right_len_new - k`),
    // computing a position with no relationship to where those bytes
    // actually were - which could go on to emit an `Equal` suffix whose
    // two sides are not even the same length, let alone the same content
    // (T153 round 5 review, MAJOR: a 10-page repro with the shrink
    // discovered on the 3rd page, not the 1st, which the existing
    // shrink-on-first-read test could not have caught).
    //
    // The fix: a shrink discovered mid-scan restarts the whole backward
    // scan from scratch - fresh `left_len`/`right_len`, `k` reset to `0` -
    // so every chunk that ever contributes to the *final* `k` is always
    // read at a position derived from the same length used to interpret
    // it afterwards.
    //
    // *Correction (T153 round 5 CHANGES_REQUESTED, MAJOR):* restarting
    // unconditionally on every short read assumed that a short read always
    // means `len()` itself just went down - true for `FileSource`'s own
    // happy path, but not guaranteed by the trait it reads through:
    // `ensure_page` (`src/viewer/source.rs`) only lowers `self.len` based
    // on what the underlying reader's own `seek(SeekFrom::End)` reports,
    // and a reader whose `seek(End)` keeps reporting its *original* length
    // even once reads near the end start coming back short (realistic on a
    // network share, or a file truncated then rewritten mid-comparison)
    // means `len()` never actually decreases. Restarting anyway would
    // re-read the exact same short page, see the exact same unchanged
    // `len()`, and restart again - forever, a 100%-CPU busy-loop with no
    // further I/O and no path to `Done` (the reviewer's own deterministic
    // repro: 5+ seconds until a watchdog cancelled it). So a restart now
    // only happens once a *fresh* query of `left.len()`/`right.len()`
    // confirms one of them has genuinely gone down since this attempt's
    // own snapshot - otherwise, `k` as already found is trusted exactly
    // like the "no shrink at all" case: every chunk that contributed to it
    // was read under this same, unchanged length, so it is still fully
    // self-consistent. [`MAX_SUFFIX_RESTARTS`] is a defense-in-depth cap on
    // top of that, in case some future reader shape finds another way to
    // keep reporting a (genuinely, if only slightly) lower length forever.
    let mut restarts = 0u32;
    let (left_len, right_len, k) = loop {
        let left_len = left.len();
        let right_len = right.len();
        // `saturating_sub`, not `-` (T153 code review round 3, found while
        // testing the shrink-mid-compare fix): if either source already
        // shrank *during* `find_prefix`, enough that its current length is
        // now less than `prefix_end` itself, there is no usable suffix at
        // all (`0`, not a panic) - `run_middle_*`'s own per-iteration
        // clamping (F37.9) then clamps `prefix_end` itself down in turn.
        let max_suffix = left_len
            .saturating_sub(prefix_end.0)
            .min(right_len.saturating_sub(prefix_end.1));
        let mut k = 0u64;
        let mut shrank = false;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if k >= max_suffix {
                break;
            }
            let chunk_len = (max_suffix - k).min(PAGE_SIZE as u64) as usize;
            let lstart = left_len - k - chunk_len as u64;
            let rstart = right_len - k - chunk_len as u64;
            let lb = left.read(lstart, chunk_len)?;
            let rb = right.read(rstart, chunk_len)?;
            // A short read here only happens if a shrink raced ahead of
            // this attempt's own `left_len`/`right_len` - restart the
            // whole scan (the outer `loop`) rather than trust this
            // attempt's own now-inconsistent `k` combined with a fresh
            // length.
            if lb.len() != chunk_len || rb.len() != chunk_len {
                shrank = true;
                break;
            }
            if lb == rb {
                k += chunk_len as u64;
            } else {
                let common = lb
                    .iter()
                    .rev()
                    .zip(rb.iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                k += common as u64;
                break;
            }
        }

        if !shrank {
            break (left_len, right_len, k);
        }
        restarts += 1;
        let genuinely_shrank = left.len() < left_len || right.len() < right_len;
        if !genuinely_shrank || restarts >= MAX_SUFFIX_RESTARTS {
            // Either `len()` didn't actually move (the short read was a
            // red herring - stale/non-decreasing `seek(End)` info, not a
            // real shrink) or the defense-in-depth cap was hit: trust
            // this attempt's own `k`, the same as if nothing had shrunk.
            break (left_len, right_len, k);
        }
    };

    let raw_left = left_len.saturating_sub(k);
    let raw_right = right_len.saturating_sub(k);
    if mode == ViewMode::Hex || k == 0 {
        return Ok(Some((raw_left, raw_right)));
    }

    let mut pos = raw_left;
    let mut found = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        // Re-clamped every pass, same reason as everywhere else in this
        // file now - a further shrink could in principle be discovered
        // partway through this scan too.
        let current_left_len = left_len.min(left.len());
        if pos >= current_left_len {
            break;
        }
        let chunk_len = (current_left_len - pos).min(PAGE_SIZE as u64) as usize;
        let bytes = left.read(pos, chunk_len)?;
        if let Some(rel) = bytes.iter().position(|&b| b == b'\n') {
            found = Some(pos + rel as u64 + 1);
            break;
        }
        let read = bytes.len() as u64;
        if read == 0 {
            break;
        }
        pos += read;
    }
    let left_len = left_len.min(left.len());
    let right_len = right_len.min(right.len());

    match found {
        Some(lf_end) => {
            let delta = (lf_end - raw_left).min(left_len.saturating_sub(raw_left));
            Ok(Some((raw_left + delta, raw_right + delta)))
        }
        None => Ok(Some((left_len, right_len))),
    }
}

// ---------------------------------------------------------------------
// Step 3: the middle, in windows - Hex (bytes).
// ---------------------------------------------------------------------

fn read_hex_bytes(
    source: &mut FileSource,
    pos: u64,
    limit: u64,
    max_len: usize,
) -> io::Result<Vec<u8>> {
    let avail = limit.saturating_sub(pos) as usize;
    let take = avail.min(max_len);
    if take == 0 {
        return Ok(Vec::new());
    }
    source.read(pos, take)
}

/// The last `Equal` op's own index, if committing everything up to and
/// including it moves at least one side's cursor forward by `window / 4` or
/// more from the window's own start (the commit rule's threshold, F37.8).
///
/// *Correction (T153 code review round 2):* this is the position the kept
/// ops actually advance each side's cursor *to* - `ops[idx]`'s own
/// `old_range().end`/`new_range().end` - not the last `Equal` op's own
/// length, which the first round wrongly used instead. A window with
/// several small, scattered edits and no single large equal run must still
/// commit by this rule, as long as the edits together leave enough total
/// equal ground covered; the first round's bug rejected such a window every
/// time, however far it had otherwise already advanced.
fn commit_split(ops: &[DiffOp], window: usize) -> Option<usize> {
    let idx = ops
        .iter()
        .rposition(|op| matches!(op, DiffOp::Equal { .. }))?;
    let committed_left_len = ops[idx].old_range().end;
    let committed_right_len = ops[idx].new_range().end;
    if committed_left_len
        .max(committed_right_len)
        .saturating_mul(4)
        >= window
    {
        Some(idx)
    } else {
        None
    }
}

/// The Hex middle phase's own single open `Diff` accumulator (F37's
/// `Alignment` correction, T153 code review round 2): `run` never emits two
/// adjacent `Diff` regions, so every Diff-shaped piece a window's ops, a
/// resync or the one-sided "middle used up" case produces is merged into
/// this one accumulator instead of being turned into a `Region` right away.
/// [`flush_hex_pending`] is the only place one actually reaches `sink`.
struct PendingDiffHex {
    left_start: u64,
    right_start: u64,
    left_end: u64,
    right_end: u64,
}

/// Extends `pending` to cover `left`/`right` too, starting a new one if
/// there isn't one open yet. `left`/`right` must themselves already be
/// contiguous with `pending`'s own end - `left.start == pending's own
/// left_end` and likewise for `right` (every call site reads forward
/// only, with no gap) - checked with a `debug_assert` (T153 round 5
/// architectural fix, strengthened round 6 CHANGES_REQUESTED: the
/// original version only checked the new end did not move *backward*,
/// which is necessary but not the actual "contiguous" contract this
/// comment claims - a call that skipped some already-committed ground
/// entirely, or overlapped back into it, would still pass that weaker
/// check). A cursor that has already been folded into `pending` must
/// never move backward in particular, since `pending` has already
/// committed to a `left_start`/`right_start` that an earlier end than
/// that would then fall behind, producing a reversed range that panics
/// (debug) or silently miscounts (release) the moment [`region_weight`]
/// subtracts its own `start` from its own `end`. The `None` branch below
/// (opening a fresh `pending`) checks `start <= end` for the same reason,
/// one step earlier.
fn extend_hex_pending(pending: &mut Option<PendingDiffHex>, left: Range<u64>, right: Range<u64>) {
    match pending {
        Some(p) => {
            debug_assert!(
                left.start == p.left_end && right.start == p.right_end,
                "a pending Diff's own extension must be contiguous with its current end, \
                 never backward nor skipping ground: left end {} vs new start {}, \
                 right end {} vs new start {}",
                p.left_end,
                left.start,
                p.right_end,
                right.start
            );
            p.left_end = left.end;
            p.right_end = right.end;
        }
        None => {
            debug_assert!(
                left.start <= left.end && right.start <= right.end,
                "a freshly-opened pending Diff's own range must not already be reversed: \
                 left {:?}, right {:?}",
                left,
                right
            );
            *pending = Some(PendingDiffHex {
                left_start: left.start,
                right_start: right.start,
                left_end: left.end,
                right_end: right.end,
            });
        }
    }
}

/// Emits `pending`'s own `Region` through `sink` and counts it as one
/// difference (so `max_differences` counts one region per human-visible
/// difference, never per contributing window/resync piece - T153 code
/// review round 2), then clears it. A no-op when nothing is pending.
fn flush_hex_pending(
    pending: &mut Option<PendingDiffHex>,
    differences: &mut usize,
    sink: &mut dyn FnMut(DiffEvent),
) {
    if let Some(p) = pending.take() {
        *differences += 1;
        sink(DiffEvent::Regions(vec![Region {
            left: p.left_start..p.left_end,
            right: p.right_start..p.right_end,
            kind: RegionKind::Diff {
                left_lines: 0,
                right_lines: 0,
                left_marks: Vec::new(),
                right_marks: Vec::new(),
            },
        }]));
    }
}

/// Walks `ops` (already decided to be committed in full), extending
/// `pending` for every non-`Equal` op and flushing it (then emitting the
/// `Equal` itself) for every `Equal` op - so consecutive non-`Equal` ops
/// (e.g. a `Replace`, or a `Delete` immediately followed by an `Insert`)
/// end up in one `Diff`, since F37.5's regions are maximal runs, the same as
/// two separate windows' worth of uninterrupted `Diff` content now do too.
/// Stops early, before processing every op, the moment `max_differences` is
/// reached, returning `true` in that case (the caller's cue to emit
/// `Stopped` and give up immediately, so whatever position it would
/// otherwise have advanced `left_pos`/`right_pos` to no longer matters).
fn commit_ops_hex(
    ops: &[DiffOp],
    left_base: u64,
    right_base: u64,
    pending: &mut Option<PendingDiffHex>,
    differences: &mut usize,
    limits: &Limits,
    sink: &mut dyn FnMut(DiffEvent),
) -> bool {
    for op in ops {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = *op
        {
            flush_hex_pending(pending, differences, sink);
            if *differences >= limits.max_differences {
                return true;
            }
            sink(DiffEvent::Regions(vec![Region {
                left: left_base + old_index as u64..left_base + (old_index + len) as u64,
                right: right_base + new_index as u64..right_base + (new_index + len) as u64,
                kind: RegionKind::Equal,
            }]));
        } else {
            let old_range = op.old_range();
            let new_range = op.new_range();
            extend_hex_pending(
                pending,
                left_base + old_range.start as u64..left_base + old_range.end as u64,
                right_base + new_range.start as u64..right_base + new_range.end as u64,
            );
        }
    }
    false
}

fn is_degenerate(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| b == bytes[0])
}

/// The anchor used by a Hex resync (F37.8): up to `anchor_len` bytes
/// starting at `pos`, skipped forward past up to [`MAX_ANCHOR_SKIPS`]
/// degenerate (single repeated byte) runs when there is room to. Returns
/// `None` when `pos` is already at `limit` (no anchor available at all).
fn take_anchor_hex(
    source: &mut FileSource,
    mut pos: u64,
    limit: u64,
    anchor_len: usize,
) -> io::Result<Option<(u64, Vec<u8>)>> {
    if pos >= limit {
        return Ok(None);
    }
    let mut attempts = 0u32;
    loop {
        let len = ((limit - pos) as usize).min(anchor_len);
        let bytes = source.read(pos, len)?;
        let room_for_another = pos + (len as u64) * 2 <= limit;
        if is_degenerate(&bytes) && attempts < MAX_ANCHOR_SKIPS && room_for_another {
            pos += len as u64;
            attempts += 1;
            continue;
        }
        return Ok(Some((pos, bytes)));
    }
}

/// Searches for `needle` inside `[start, limit)` - never past `limit`
/// (T153 code review round 2, BLOCKER: a resync search must never cross
/// into the already-found identical suffix on the side it searches, the
/// same as the prefix/suffix scan itself; the caller passes `suffix_left`/
/// `suffix_right` here, not `source.len()`). Pages through `source` one
/// `FileSource` page at a time rather than one big read of the whole
/// `resync_bytes` range, carrying the last `needle.len() - 1` bytes of each
/// page forward into the next so a match straddling a page boundary is
/// still found, and checks `cancel` once per page.
fn search_hex(
    source: &mut FileSource,
    start: u64,
    limit: u64,
    needle: &[u8],
    cancel: &AtomicBool,
) -> io::Result<Scan<Option<u64>>> {
    if needle.is_empty() || start >= limit {
        return Ok(Scan::Done(None));
    }
    let overlap = needle.len() - 1;
    let mut carry: Vec<u8> = Vec::new();
    let mut carry_start = start;
    let mut pos = start;
    while pos < limit {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Scan::Cancelled);
        }
        let want = (limit - pos).min(PAGE_SIZE as u64) as usize;
        let page = source.read(pos, want)?;
        if page.is_empty() {
            break;
        }
        let mut buf = carry.clone();
        buf.extend_from_slice(&page);
        if buf.len() >= needle.len() {
            if let Some(p) = buf.windows(needle.len()).position(|w| w == needle) {
                return Ok(Scan::Done(Some(carry_start + p as u64)));
            }
        }
        pos += page.len() as u64;
        if buf.len() > overlap {
            carry_start = pos - overlap as u64;
            carry = buf[buf.len() - overlap..].to_vec();
        } else {
            carry_start = pos - buf.len() as u64;
            carry = buf;
        }
    }
    Ok(Scan::Done(None))
}

/// Wraps [`search_hex`] with F37.8's "distance 0" rule (T153 round 2
/// correction): a match found exactly at `zero_at` (the search's own start,
/// when the anchor itself was not shifted by a degenerate-anchor skip
/// either - "the window's own current position already matches") only
/// rules out *that* occurrence, not the whole search - skipping nothing
/// would just re-diff the same window forever, but a *later* occurrence in
/// range is a perfectly real match. So this resumes right past it rather
/// than giving up. `zero_at` is `u64::MAX` (never a real match position) to
/// mean "no distance-0 position applies here at all".
fn search_hex_past_distance_zero(
    source: &mut FileSource,
    mut start: u64,
    limit: u64,
    needle: &[u8],
    zero_at: u64,
    cancel: &AtomicBool,
) -> io::Result<Scan<Option<u64>>> {
    loop {
        match search_hex(source, start, limit, needle, cancel)? {
            Scan::Done(Some(m)) if m == zero_at => {
                start = m + 1;
                if start >= limit {
                    return Ok(Scan::Done(None));
                }
            }
            done => return Ok(done),
        }
    }
}

/// F37.8's resync: searches for the anchor at `left_pos` inside the right
/// side, and the anchor at `right_pos` inside the left side, and returns
/// whichever match is nearer (the smaller skip) - never crossing into
/// `limit.0`/`limit.1` (the already-found identical suffix, T153 round 2's
/// own `search_hex` fix) - or `None` if neither anchor was found within
/// `limits.resync_bytes`. Searches past a "distance 0" hit for a later,
/// real occurrence instead of giving up on the first sight of one (T153
/// round 2's own correction to F37.8, via
/// [`search_hex_past_distance_zero`]).
fn try_resync_hex(
    left: &mut FileSource,
    right: &mut FileSource,
    pos: (u64, u64),
    limit: (u64, u64),
    limits: &Limits,
    cancel: &AtomicBool,
) -> io::Result<Scan<Option<(u64, u64)>>> {
    let (left_pos, right_pos) = pos;
    let (left_limit, right_limit) = limit;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Scan::Cancelled);
    }

    let a = take_anchor_hex(left, left_pos, left_limit, limits.anchor_bytes)?;
    let candidate_a = if let Some((anchor_pos, anchor)) = &a {
        let bound = right_pos
            .saturating_add(limits.resync_bytes)
            .min(right_limit);
        // Only right_pos itself is a "distance 0" position here, and only
        // if the anchor wasn't already shifted off left_pos by a
        // degenerate-anchor skip (otherwise the left side already moves,
        // so a match at right_pos is a perfectly real, non-degenerate
        // result, not "nothing to skip").
        let zero_at = if *anchor_pos == left_pos {
            right_pos
        } else {
            u64::MAX
        };
        match search_hex_past_distance_zero(right, right_pos, bound, anchor, zero_at, cancel)? {
            Scan::Cancelled => return Ok(Scan::Cancelled),
            Scan::Done(m) => m.map(|m| (*anchor_pos, m, m - right_pos)),
        }
    } else {
        None
    };

    let b = take_anchor_hex(right, right_pos, right_limit, limits.anchor_bytes)?;
    let candidate_b = if let Some((anchor_pos, anchor)) = &b {
        let bound = left_pos.saturating_add(limits.resync_bytes).min(left_limit);
        let zero_at = if *anchor_pos == right_pos {
            left_pos
        } else {
            u64::MAX
        };
        match search_hex_past_distance_zero(left, left_pos, bound, anchor, zero_at, cancel)? {
            Scan::Cancelled => return Ok(Scan::Cancelled),
            Scan::Done(m) => m.map(|m| (m, *anchor_pos, m - left_pos)),
        }
    } else {
        None
    };

    Ok(Scan::Done(pick_nearer(candidate_a, candidate_b)))
}

fn pick_nearer(a: Option<(u64, u64, u64)>, b: Option<(u64, u64, u64)>) -> Option<(u64, u64)> {
    match (a, b) {
        (Some((la, ra, da)), Some((lb, rb, db))) => {
            if da <= db {
                Some((la, ra))
            } else {
                Some((lb, rb))
            }
        }
        (Some((la, ra, _)), None) => Some((la, ra)),
        (None, Some((lb, rb, _))) => Some((lb, rb)),
        (None, None) => None,
    }
}

fn run_middle_hex(
    left: &mut FileSource,
    right: &mut FileSource,
    limits: &Limits,
    prefix_end: (u64, u64),
    suffix_start: (u64, u64),
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<MiddleOutcome> {
    // `mut`: F37.9 "a file that shrinks is treated as ending at its new
    // end" (T153 code review round 3, MAJOR) - `suffix_left`/`suffix_right`
    // are clamped down to each source's own *current* length every
    // iteration, never trusted as a fixed snapshot taken before the loop
    // started, since either source can shrink underneath the comparison at
    // any time. Without this, once a shrink makes both sides' reads come
    // back empty mid-loop, nothing ever advances again: resync finds no
    // match, backoff adds nothing, and `Approximate`/`Progress` fire
    // forever with no `Done` (the reviewer's own repro: a 3 MiB source
    // truncated to 100 KB after 4 reads hangs 60+ s instead of finishing in
    // a fraction of a second).
    let (mut suffix_left, mut suffix_right) = suffix_start;
    let mut left_pos = prefix_end.0;
    let mut right_pos = prefix_end.1;
    // T153 round 5 architectural fix: unlike `suffix_left`/`suffix_right`,
    // `left_pos`/`right_pos` themselves are *never* clamped down to a
    // shrunk length, even though an earlier round did exactly that
    // ("in case either has already overshot a boundary that just moved
    // down"). That clamp was itself the bug: once a cursor has advanced to
    // some position, that position has already been folded into `pending`
    // (or sent as a real `Region`) as that side's own committed end -
    // pulling the *cursor* back down to a freshly-shrunk `suffix_left`
    // directly (rather than just recognising, via `left_has_more` below,
    // that there is nothing more to read past it) then fed that smaller
    // number straight into `pending`'s own end next, silently rewinding it
    // behind its own already-fixed start - a reversed range that panics on
    // `region_weight`'s subtraction in debug, or wraps to a garbage total
    // weight in release (T153 round 5 review, MAJOR: a 400,000-byte repro
    // with edits at both ends and a shrink discovered on read 4, after the
    // first page was already committed). `left_pos`/`right_pos` are only
    // ever written to by a value an actual read has already confirmed
    // exists (see every assignment below), so they are monotonically
    // non-decreasing by construction once this clamp is gone - checked
    // with a `debug_assert` each iteration, just below, as a cheap
    // permanent guard against a future regression of the same kind.
    let mut prev_left_pos = left_pos;
    let mut prev_right_pos = right_pos;
    let mut carry_left: Vec<u8> = Vec::new();
    let mut carry_right: Vec<u8> = Vec::new();
    let mut deadline_dur = limits.deadline;
    let mut differences = 0usize;
    let mut pending: Option<PendingDiffHex> = None;
    // F37.8's resync backoff (T153 code review round 2, BLOCKER): after 3
    // consecutive failed resyncs (no match, or only the distance-0 "match"),
    // resync is skipped entirely - each such window is simply committed as
    // part of `pending` directly - until a window's own ops contain an
    // `Equal` again, which resets this to 0. Without it, two totally
    // dissimilar files would re-run a full `resync_*`-sized search on every
    // window, far outside Q182's "about one read of each file" budget.
    let mut consecutive_failed_resyncs = 0u32;

    macro_rules! stop_if_capped {
        () => {
            if differences >= limits.max_differences {
                sink(DiffEvent::Stopped);
                return Ok(MiddleOutcome::StoppedAtCap);
            }
        };
    }

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(MiddleOutcome::Cancelled);
        }

        debug_assert!(
            left_pos >= prev_left_pos && right_pos >= prev_right_pos,
            "left_pos/right_pos must never move backward: left {prev_left_pos} -> {left_pos}, right {prev_right_pos} -> {right_pos}"
        );
        prev_left_pos = left_pos;
        prev_right_pos = right_pos;

        // Re-read each source's *current* length every iteration (never a
        // cached one) and clamp the suffix boundary to it, so a shrink is
        // always caught before it can leave this loop with nothing left to
        // do but nothing that ever says so. `left_pos`/`right_pos`
        // themselves are deliberately *not* clamped here any more - see
        // this function's own doc comment, just above the cursors'
        // declaration, for why.
        suffix_left = suffix_left.min(left.len());
        suffix_right = suffix_right.min(right.len());

        let left_has_more = left_pos < suffix_left;
        let right_has_more = right_pos < suffix_right;

        if !left_has_more && !right_has_more && carry_left.is_empty() && carry_right.is_empty() {
            break;
        }

        if !left_has_more && right_has_more {
            extend_hex_pending(&mut pending, left_pos..left_pos, right_pos..suffix_right);
            right_pos = suffix_right;
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            break;
        }
        if !right_has_more && left_has_more {
            extend_hex_pending(&mut pending, left_pos..suffix_left, right_pos..right_pos);
            left_pos = suffix_left;
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            break;
        }

        // Real bug found while testing item 3 (T153 code review round 2):
        // after a partial commit that advanced `left_pos`/`right_pos` by
        // *different* amounts (an asymmetric commit: an insert or delete
        // inside the window), the leftover `carry_*` already covers
        // `[left_pos, left_pos + carry_left.len())` - a fresh read must
        // continue *after* that, not re-read from `left_pos` itself, or it
        // duplicates whatever the carry already holds.
        let window = limits.hex_window_bytes;
        let fresh_left_max = window.saturating_sub(carry_left.len());
        let fresh_right_max = window.saturating_sub(carry_right.len());
        let fresh_left = read_hex_bytes(
            left,
            left_pos + carry_left.len() as u64,
            suffix_left,
            fresh_left_max,
        )?;
        let fresh_right = read_hex_bytes(
            right,
            right_pos + carry_right.len() as u64,
            suffix_right,
            fresh_right_max,
        )?;

        let mut left_units = std::mem::take(&mut carry_left);
        left_units.extend_from_slice(&fresh_left);
        let mut right_units = std::mem::take(&mut carry_right);
        right_units.extend_from_slice(&fresh_right);

        if left_units.is_empty() && right_units.is_empty() {
            // Both sides' own fresh read came back with nothing, even
            // though `left_has_more`/`right_has_more` said there should be
            // more - a shrink raced past this iteration's own clamping
            // above (F37.9, T153 round 3). Treat both as finished here
            // rather than spinning on a window that can never produce
            // anything; the top of the next iteration clamps the suffix
            // down to match and the "nothing to do" check then exits.
            suffix_left = left_pos;
            suffix_right = right_pos;
            continue;
        }

        let is_last_window = left_pos + left_units.len() as u64 >= suffix_left
            && right_pos + right_units.len() as u64 >= suffix_right;

        let deadline_instant = Instant::now() + deadline_dur;
        let ops = capture_diff_slices_deadline(
            Algorithm::RawMyers,
            &left_units,
            &right_units,
            Some(deadline_instant),
        );
        let hit_deadline = Instant::now() >= deadline_instant;
        deadline_dur = if hit_deadline {
            sink(DiffEvent::Approximate);
            limits.short_deadline
        } else {
            limits.deadline
        };

        if ops.iter().any(|op| matches!(op, DiffOp::Equal { .. })) {
            consecutive_failed_resyncs = 0;
        }

        let commit_idx = if is_last_window {
            Some(ops.len() - 1)
        } else {
            commit_split(&ops, window)
        };

        if let Some(idx) = commit_idx {
            let committed = &ops[..=idx];
            let committed_left_len = committed.last().map(|op| op.old_range().end).unwrap_or(0);
            let committed_right_len = committed.last().map(|op| op.new_range().end).unwrap_or(0);
            let capped = commit_ops_hex(
                committed,
                left_pos,
                right_pos,
                &mut pending,
                &mut differences,
                limits,
                sink,
            );
            if capped {
                sink(DiffEvent::Stopped);
                return Ok(MiddleOutcome::StoppedAtCap);
            }
            left_pos += committed_left_len as u64;
            right_pos += committed_right_len as u64;
            carry_left = left_units[committed_left_len..].to_vec();
            carry_right = right_units[committed_right_len..].to_vec();
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            continue;
        }

        if consecutive_failed_resyncs >= 3 {
            // Backoff: skip the resync attempt entirely and commit this
            // window as part of `pending` directly.
            sink(DiffEvent::Approximate);
            let new_left_pos = left_pos + left_units.len() as u64;
            let new_right_pos = right_pos + right_units.len() as u64;
            extend_hex_pending(
                &mut pending,
                left_pos..new_left_pos,
                right_pos..new_right_pos,
            );
            left_pos = new_left_pos;
            right_pos = new_right_pos;
            carry_left.clear();
            carry_right.clear();
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            continue;
        }

        match try_resync_hex(
            left,
            right,
            (left_pos, right_pos),
            (suffix_left, suffix_right),
            limits,
            cancel,
        )? {
            Scan::Cancelled => return Ok(MiddleOutcome::Cancelled),
            Scan::Done(Some((new_left_pos, new_right_pos))) => {
                sink(DiffEvent::Approximate);
                consecutive_failed_resyncs = 0;
                extend_hex_pending(
                    &mut pending,
                    left_pos..new_left_pos,
                    right_pos..new_right_pos,
                );
                left_pos = new_left_pos;
                right_pos = new_right_pos;
                carry_left.clear();
                carry_right.clear();
                sink(DiffEvent::Progress {
                    done: left_pos + right_pos,
                });
            }
            Scan::Done(None) => {
                sink(DiffEvent::Approximate);
                consecutive_failed_resyncs += 1;
                let new_left_pos = left_pos + left_units.len() as u64;
                let new_right_pos = right_pos + right_units.len() as u64;
                extend_hex_pending(
                    &mut pending,
                    left_pos..new_left_pos,
                    right_pos..new_right_pos,
                );
                left_pos = new_left_pos;
                right_pos = new_right_pos;
                carry_left.clear();
                carry_right.clear();
                sink(DiffEvent::Progress {
                    done: left_pos + right_pos,
                });
            }
        }
    }

    stop_if_capped!();
    // `pending` is handed off open, *not* flushed here (T153 round 5 MINOR
    // fix) - see [`PendingTail`]'s own doc comment for why: flushing it now
    // would make `emit_final_suffix`'s own trailing `Diff`, if it needs
    // one, a second and separately-counted one right after it instead of
    // one combined `Diff` extending this one.
    Ok(MiddleOutcome::Completed {
        left_pos,
        right_pos,
        pending: PendingTail::Hex(pending),
    })
}

// ---------------------------------------------------------------------
// Step 3: the middle, in windows - Text (display lines).
// ---------------------------------------------------------------------

/// One display line read during the middle phase: its hash (the unit
/// `similar` actually diffs) plus its own byte range, needed afterwards to
/// turn `DiffOp` index ranges back into file offsets and to build marks.
#[derive(Clone, Copy)]
struct TextUnit {
    hash: u64,
    start: u64,
    next: u64,
}

/// Reads up to `max_count` display lines starting at `pos`, never past
/// `limit`. T153 round 4's own BLOCKER fix (see `count_lines_between`'s
/// own doc comment for the full explanation, which applies identically
/// here): `limit` can itself be stale if the source shrank since it was
/// computed, and `text::line_at` at or past the source's real end returns
/// `next == pos` (no progress) rather than erroring - so `limit` is
/// re-clamped to the source's *current* `len()` every pass, and the loop
/// also stops the moment a line makes no progress, whichever comes first.
/// The caller already derives "how far this actually got" from the
/// returned `Vec`'s own last unit (`.next`), same as it always has.
fn read_text_units(
    source: &mut FileSource,
    mut pos: u64,
    limit: u64,
    max_count: usize,
) -> io::Result<Vec<TextUnit>> {
    let mut units = Vec::new();
    while units.len() < max_count {
        let current_limit = limit.min(source.len());
        if pos >= current_limit {
            break;
        }
        let line = text::line_at(source, pos)?;
        if line.next <= pos {
            break;
        }
        let len = (line.next - line.start) as usize;
        let bytes = source.read(line.start, len)?;
        units.push(TextUnit {
            hash: hash_bytes(&bytes),
            start: line.start,
            next: line.next,
        });
        pos = line.next;
    }
    Ok(units)
}

/// Counts the display lines in `[start, end)`, without keeping every one of
/// them in memory (F37.8: "Text mode's line checkpoints for differences, at
/// 8 bytes per 64 changed lines") - a mark is kept for every line whose
/// index, counted from `start_count` (the running total of lines already
/// in whatever `Diff` this call's result is about to extend, not from 0),
/// lands on a multiple of 64 - so the result always has a correctly-placed
/// mark every 64 lines, even when it is being appended to a pending `Diff`
/// that already has some lines of its own (T153 code review round 2's own
/// fix for marks that used to be dropped, rather than placed, at exactly
/// this kind of boundary). Used both for "one side's middle is used up"
/// (F37.8) and for sizing a resync's skipped span. Checks `cancel` every
/// line (Q187, T153 round 2 BLOCKER: this can otherwise scan an entire huge
/// file with no cancel check at all).
///
/// Returns the position it actually reached as a third element - T153 round
/// 4's own BLOCKER fix: `end` can itself be stale (past the source's
/// *current* `len()`, if the source shrank after `end` was computed), and
/// `text::line_at` at or past the real end returns `next == pos` (no
/// progress) rather than erroring, so a loop that only checked `pos < end`
/// against the original, now-too-large `end` would spin forever, pushing a
/// mark and incrementing `count` every 64th pass the whole time. `end` is
/// re-clamped to the source's current `len()` on every pass (never trusted
/// as a fixed snapshot), and the loop stops the moment a line makes no
/// progress, whichever comes first - the caller must use the returned
/// position, not its own original `end`, as the real end of whatever range
/// this was counting.
fn count_lines_between(
    source: &mut FileSource,
    start_count: u64,
    start: u64,
    end: u64,
    cancel: &AtomicBool,
) -> io::Result<Scan<(u64, Vec<u64>, u64)>> {
    let mut pos = start;
    let mut count = 0u64;
    let mut marks = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Scan::Cancelled);
        }
        let current_end = end.min(source.len());
        if pos >= current_end {
            break;
        }
        let line = text::line_at(source, pos)?;
        if line.next <= pos {
            // No progress possible (at or past the source's real end,
            // discovered mid-scan) - stop here rather than spin forever.
            // T153 round 6 MAJOR fix: this check must come *before* the
            // mark-boundary check below, not after - otherwise a mark for
            // `pos` could be pushed for a line that turns out not to
            // exist at all (`count` never incremented for it), a phantom
            // mark with no corresponding line (found via the fuzz
            // harness's new `StaleEndReader` variant: a source whose own
            // `len()` never corrects down means this exact "no progress"
            // case can be hit repeatedly, at whatever running count
            // happens to land on a 64-line boundary).
            break;
        }
        if (start_count + count).is_multiple_of(64) {
            marks.push(pos);
        }
        pos = line.next;
        count += 1;
    }
    Ok(Scan::Done((count, marks, pos)))
}

fn boundary_offset_text(units: &[TextUnit], idx: usize, base: u64) -> u64 {
    if idx < units.len() {
        units[idx].start
    } else if units.is_empty() {
        base
    } else {
        units[units.len() - 1].next
    }
}

/// The Text middle phase's own single open `Diff` accumulator - the exact
/// counterpart of [`PendingDiffHex`], with the line counts and marks Text
/// mode also needs. Every extension always supplies both sides' own range,
/// line count and marks at once (one of them may be empty, e.g. a pure
/// insertion), so a brand new `pending`'s own start is always known
/// up front and a mark is always placed at the real, correct
/// every-64-lines boundary - never dropped, unlike `Alignment::push`'s own
/// Diff+Diff merge fallback has to accept (that function's own doc comment
/// has why).
struct PendingDiffText {
    left_start: u64,
    right_start: u64,
    left_end: u64,
    right_end: u64,
    left_lines: u64,
    right_lines: u64,
    left_marks: Vec<u64>,
    right_marks: Vec<u64>,
}

/// One side's own contribution to a single extension of a [`PendingDiffText`]:
/// `range` always given, `lines`/`marks` already placed at the correct
/// boundary for wherever this side's own running count currently stands.
struct TextSpan {
    range: Range<u64>,
    lines: u64,
    marks: Vec<u64>,
}

impl TextSpan {
    /// `units` is a (possibly empty) *sub*-slice of some larger
    /// `TextUnit` array - `empty_at` is the absolute position this span
    /// sits at within the file if `units` turns out to be empty (an empty
    /// sub-slice knows nothing about its own position on its own, unlike a
    /// non-empty one, which can always read it straight off its own first
    /// unit); the caller computes it from the *full* array and this
    /// sub-slice's own starting index, via [`boundary_offset_text`].
    fn from_units(units: &[TextUnit], running_lines: u64, empty_at: u64) -> Self {
        let range = match units {
            [] => empty_at..empty_at,
            _ => units[0].start..units[units.len() - 1].next,
        };
        let marks = units
            .iter()
            .enumerate()
            .filter(|(i, _)| (running_lines + *i as u64).is_multiple_of(64))
            .map(|(_, u)| u.start)
            .collect();
        Self {
            range,
            lines: units.len() as u64,
            marks,
        }
    }
}

fn extend_text_pending(pending: &mut Option<PendingDiffText>, left: TextSpan, right: TextSpan) {
    let p = pending.get_or_insert_with(|| PendingDiffText {
        left_start: left.range.start,
        right_start: right.range.start,
        left_end: left.range.start,
        right_end: right.range.start,
        left_lines: 0,
        right_lines: 0,
        left_marks: Vec::new(),
        right_marks: Vec::new(),
    });
    // T153 round 5 architectural fix, strengthened round 6
    // CHANGES_REQUESTED - see `extend_hex_pending`'s own matching
    // `debug_assert`s for why both of these must hold. `p.left_end`/
    // `p.right_end` are `left.range.start`/`right.range.start` themselves
    // on a freshly-opened `pending` (the `get_or_insert_with` above), so
    // the contiguity check holds trivially there too - no special-casing
    // needed between "already open" and "just opened."
    debug_assert!(
        left.range.start == p.left_end && right.range.start == p.right_end,
        "a pending Diff's own extension must be contiguous with its current end, never \
         backward nor skipping ground: left end {} vs new start {}, right end {} vs new start {}",
        p.left_end,
        left.range.start,
        p.right_end,
        right.range.start
    );
    debug_assert!(
        left.range.start <= left.range.end && right.range.start <= right.range.end,
        "a pending Diff's own extension must not already be reversed: left {:?}, right {:?}",
        left.range,
        right.range
    );
    p.left_marks.extend(left.marks);
    p.left_lines += left.lines;
    p.left_end = left.range.end;
    p.right_marks.extend(right.marks);
    p.right_lines += right.lines;
    p.right_end = right.range.end;
}

fn flush_text_pending(
    pending: &mut Option<PendingDiffText>,
    differences: &mut usize,
    sink: &mut dyn FnMut(DiffEvent),
) {
    if let Some(p) = pending.take() {
        *differences += 1;
        sink(DiffEvent::Regions(vec![Region {
            left: p.left_start..p.left_end,
            right: p.right_start..p.right_end,
            kind: RegionKind::Diff {
                left_lines: p.left_lines,
                right_lines: p.right_lines,
                left_marks: p.left_marks,
                right_marks: p.right_marks,
            },
        }]));
    }
}

/// The Text counterpart of [`commit_ops_hex`]: walks `ops`, extending
/// `pending` for the gap before every `Equal` op (covering however many
/// non-`Equal` ops made it up, via [`TextSpan::from_units`] slices of
/// `left_units`/`right_units`), flushing it and then emitting the `Equal`
/// itself. Returns `true` the moment `max_differences` is reached, the same
/// early-stop contract as `commit_ops_hex`.
fn commit_ops_text(
    ops: &[DiffOp],
    units: (&[TextUnit], &[TextUnit]),
    base: (u64, u64),
    pending: &mut Option<PendingDiffText>,
    differences: &mut usize,
    limits: &Limits,
    sink: &mut dyn FnMut(DiffEvent),
) -> bool {
    let (left_units, right_units) = units;
    let (left_base, right_base) = base;
    let mut left_idx = 0usize;
    let mut right_idx = 0usize;
    for op in ops {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = *op
        {
            if old_index > left_idx || new_index > right_idx {
                let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
                let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
                let left_span = TextSpan::from_units(
                    &left_units[left_idx..old_index],
                    running_left,
                    boundary_offset_text(left_units, left_idx, left_base),
                );
                let right_span = TextSpan::from_units(
                    &right_units[right_idx..new_index],
                    running_right,
                    boundary_offset_text(right_units, right_idx, right_base),
                );
                extend_text_pending(pending, left_span, right_span);
            }
            flush_text_pending(pending, differences, sink);
            if *differences >= limits.max_differences {
                return true;
            }
            let left_start = boundary_offset_text(left_units, old_index, left_base);
            let left_end = boundary_offset_text(left_units, old_index + len, left_base);
            let right_start = boundary_offset_text(right_units, new_index, right_base);
            let right_end = boundary_offset_text(right_units, new_index + len, right_base);
            sink(DiffEvent::Regions(vec![Region {
                left: left_start..left_end,
                right: right_start..right_end,
                kind: RegionKind::Equal,
            }]));
            left_idx = old_index + len;
            right_idx = new_index + len;
        }
    }
    if left_idx < left_units.len() || right_idx < right_units.len() {
        let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
        let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
        let left_span = TextSpan::from_units(
            &left_units[left_idx..],
            running_left,
            boundary_offset_text(left_units, left_idx, left_base),
        );
        let right_span = TextSpan::from_units(
            &right_units[right_idx..],
            running_right,
            boundary_offset_text(right_units, right_idx, right_base),
        );
        extend_text_pending(pending, left_span, right_span);
    }
    false
}

fn take_anchor_text(
    source: &mut FileSource,
    mut pos: u64,
    limit: u64,
    anchor_lines: usize,
) -> io::Result<Option<(u64, Vec<u64>)>> {
    if pos >= limit {
        return Ok(None);
    }
    let mut attempts = 0u32;
    loop {
        let units = read_text_units(source, pos, limit, anchor_lines)?;
        if units.is_empty() {
            return Ok(None);
        }
        let hashes: Vec<u64> = units.iter().map(|u| u.hash).collect();
        let degenerate = hashes.len() > 1 && hashes.iter().all(|&h| h == hashes[0]);
        let next_pos = units.last().expect("non-empty").next;
        if degenerate && attempts < MAX_ANCHOR_SKIPS && next_pos < limit {
            pos = next_pos;
            attempts += 1;
            continue;
        }
        return Ok(Some((pos, hashes)));
    }
}

/// Searches for `needle` (a sequence of line hashes) inside `[start,
/// search_limit)`, scanning at most `max_lines` display lines - never past
/// `search_limit` (the already-found identical suffix, same `search_hex`
/// fix). Checks `cancel` every line (Q187, T153 round 2 BLOCKER: up to
/// 1,000,000 lines with no cancel check at all otherwise).
///
/// `search_limit` is re-clamped to the source's *current* `len()` every
/// pass, and the loop also stops the moment a line makes no progress,
/// whichever comes first (T153 round 4 BLOCKER - same fix, and same
/// reason, as `count_lines_between`'s and `read_text_units`'s own doc
/// comments: a stale `search_limit` past a shrink would otherwise spin
/// forever instead of ever returning). The `u64` alongside the match (or
/// `None`) is how many lines this call itself actually scanned -
/// [`search_text_past_distance_zero`] needs it to keep the *total* scanned
/// across every retry bounded by the original `max_lines`.
fn search_text(
    source: &mut FileSource,
    start: u64,
    max_lines: u64,
    search_limit: u64,
    needle: &[u64],
    cancel: &AtomicBool,
) -> io::Result<Scan<(Option<u64>, u64)>> {
    if needle.is_empty() {
        return Ok(Scan::Done((None, 0)));
    }
    let mut window: VecDeque<(u64, u64)> = VecDeque::with_capacity(needle.len());
    let mut pos = start;
    let mut scanned = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Scan::Cancelled);
        }
        let current_limit = search_limit.min(source.len());
        if pos >= current_limit || scanned >= max_lines {
            break;
        }
        let line = text::line_at(source, pos)?;
        if line.next <= pos {
            break;
        }
        let len = (line.next - line.start) as usize;
        let bytes = source.read(line.start, len)?;
        let hash = hash_bytes(&bytes);
        window.push_back((hash, line.start));
        if window.len() > needle.len() {
            window.pop_front();
        }
        scanned += 1;
        if window.len() == needle.len() && window.iter().map(|(h, _)| *h).eq(needle.iter().copied())
        {
            return Ok(Scan::Done((Some(window[0].1), scanned)));
        }
        pos = line.next;
    }
    Ok(Scan::Done((None, scanned)))
}

/// The Text counterpart of [`search_hex_past_distance_zero`]: a match found
/// exactly at `zero_at` only rules out that one occurrence, not the whole
/// search - resumes right after the line that matched (not just past its
/// first byte, so the next attempt still starts on a line boundary) rather
/// than giving up (T153 round 2's own correction to F37.8).
///
/// T153 round 4 MINOR fix: tracks how many lines each retry actually
/// scanned (`search_text`'s own second return value) and shrinks the
/// budget passed to the next one accordingly, so the *total* scanned
/// across every retry stays bounded by the original `max_lines` - without
/// this, each retry got the full `max_lines` again, so skipping even one
/// distance-0 hit let the total reach `max_lines + 1`.
fn search_text_past_distance_zero(
    source: &mut FileSource,
    mut start: u64,
    max_lines: u64,
    search_limit: u64,
    needle: &[u64],
    zero_at: u64,
    cancel: &AtomicBool,
) -> io::Result<Scan<Option<u64>>> {
    let mut lines_used = 0u64;
    loop {
        let remaining = max_lines.saturating_sub(lines_used);
        if remaining == 0 {
            return Ok(Scan::Done(None));
        }
        match search_text(source, start, remaining, search_limit, needle, cancel)? {
            Scan::Cancelled => return Ok(Scan::Cancelled),
            Scan::Done((Some(m), scanned)) if m == zero_at => {
                lines_used += scanned;
                let next = text::line_at(source, m)?.next;
                if next >= search_limit {
                    return Ok(Scan::Done(None));
                }
                start = next;
            }
            Scan::Done((m, _)) => return Ok(Scan::Done(m)),
        }
    }
}

/// The Text counterpart of [`try_resync_hex`]: same resync rule (nearer
/// match wins, never crosses into `limit.0`/`limit.1`, searches past a
/// distance-0 hit for a later real match via
/// [`search_text_past_distance_zero`]).
fn try_resync_text(
    left: &mut FileSource,
    right: &mut FileSource,
    pos: (u64, u64),
    limit: (u64, u64),
    limits: &Limits,
    cancel: &AtomicBool,
) -> io::Result<Scan<Option<(u64, u64)>>> {
    let (left_pos, right_pos) = pos;
    let (left_limit, right_limit) = limit;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Scan::Cancelled);
    }

    let a = take_anchor_text(left, left_pos, left_limit, limits.anchor_lines)?;
    let candidate_a = if let Some((anchor_pos, hashes)) = &a {
        let zero_at = if *anchor_pos == left_pos {
            right_pos
        } else {
            u64::MAX
        };
        match search_text_past_distance_zero(
            right,
            right_pos,
            limits.resync_lines,
            right_limit,
            hashes,
            zero_at,
            cancel,
        )? {
            Scan::Cancelled => return Ok(Scan::Cancelled),
            Scan::Done(m) => m.map(|m| (*anchor_pos, m, m - right_pos)),
        }
    } else {
        None
    };

    let b = take_anchor_text(right, right_pos, right_limit, limits.anchor_lines)?;
    let candidate_b = if let Some((anchor_pos, hashes)) = &b {
        let zero_at = if *anchor_pos == right_pos {
            left_pos
        } else {
            u64::MAX
        };
        match search_text_past_distance_zero(
            left,
            left_pos,
            limits.resync_lines,
            left_limit,
            hashes,
            zero_at,
            cancel,
        )? {
            Scan::Cancelled => return Ok(Scan::Cancelled),
            Scan::Done(m) => m.map(|m| (m, *anchor_pos, m - left_pos)),
        }
    } else {
        None
    };

    Ok(Scan::Done(pick_nearer(candidate_a, candidate_b)))
}

fn run_middle_text(
    left: &mut FileSource,
    right: &mut FileSource,
    limits: &Limits,
    prefix_end: (u64, u64),
    suffix_start: (u64, u64),
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DiffEvent),
) -> io::Result<MiddleOutcome> {
    // `mut`: F37.9's shrink-handling fix - see `run_middle_hex`'s own
    // matching field for the full explanation (T153 code review round 3,
    // MAJOR). `left_pos`/`right_pos` are never clamped down to a shrunk
    // length, only `suffix_left`/`suffix_right` are - see `run_middle_hex`'s
    // own doc comment, just above its matching cursors, for why (T153
    // round 5 architectural fix).
    let (mut suffix_left, mut suffix_right) = suffix_start;
    let mut left_pos = prefix_end.0;
    let mut right_pos = prefix_end.1;
    let mut prev_left_pos = left_pos;
    let mut prev_right_pos = right_pos;
    let mut carry_left: Vec<TextUnit> = Vec::new();
    let mut carry_right: Vec<TextUnit> = Vec::new();
    let mut deadline_dur = limits.deadline;
    let mut differences = 0usize;
    let mut pending: Option<PendingDiffText> = None;
    // F37.8's resync backoff (T153 code review round 2, BLOCKER) - see
    // `run_middle_hex`'s own matching field for the full explanation.
    let mut consecutive_failed_resyncs = 0u32;

    macro_rules! stop_if_capped {
        () => {
            if differences >= limits.max_differences {
                sink(DiffEvent::Stopped);
                return Ok(MiddleOutcome::StoppedAtCap);
            }
        };
    }

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(MiddleOutcome::Cancelled);
        }

        debug_assert!(
            left_pos >= prev_left_pos && right_pos >= prev_right_pos,
            "left_pos/right_pos must never move backward: left {prev_left_pos} -> {left_pos}, right {prev_right_pos} -> {right_pos}"
        );
        prev_left_pos = left_pos;
        prev_right_pos = right_pos;

        // Re-read each source's current length and clamp every iteration -
        // see `run_middle_hex`'s own matching comment for why `left_pos`/
        // `right_pos` themselves are not clamped here too.
        suffix_left = suffix_left.min(left.len());
        suffix_right = suffix_right.min(right.len());

        let left_has_more = left_pos < suffix_left;
        let right_has_more = right_pos < suffix_right;

        if !left_has_more && !right_has_more && carry_left.is_empty() && carry_right.is_empty() {
            break;
        }

        if !left_has_more && right_has_more {
            // F37.8: "when one side's middle is used up, the other side's
            // rest is one Diff. Text mode reads it only to count its lines
            // and marks." Left contributes nothing (an empty span at
            // `left_pos`); right is whatever carry is already in hand plus
            // everything still unread up to `suffix_right`, counted (not
            // kept in memory) via `count_lines_between`.
            let empty_left = || TextSpan {
                range: left_pos..left_pos,
                lines: 0,
                marks: Vec::new(),
            };
            let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
            let carry_span = TextSpan::from_units(&carry_right, running_right, right_pos);
            let remainder_start = carry_right.last().map(|u| u.next).unwrap_or(right_pos);
            extend_text_pending(&mut pending, empty_left(), carry_span);
            let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
            let reached = match count_lines_between(
                right,
                running_right,
                remainder_start,
                suffix_right,
                cancel,
            )? {
                Scan::Cancelled => return Ok(MiddleOutcome::Cancelled),
                Scan::Done((lines, marks, reached)) => {
                    let right_span = TextSpan {
                        range: remainder_start..reached,
                        lines,
                        marks,
                    };
                    extend_text_pending(&mut pending, empty_left(), right_span);
                    reached
                }
            };
            right_pos = reached;
            carry_right.clear();
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            break;
        }
        if !right_has_more && left_has_more {
            let empty_right = || TextSpan {
                range: right_pos..right_pos,
                lines: 0,
                marks: Vec::new(),
            };
            let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
            let carry_span = TextSpan::from_units(&carry_left, running_left, left_pos);
            let remainder_start = carry_left.last().map(|u| u.next).unwrap_or(left_pos);
            extend_text_pending(&mut pending, carry_span, empty_right());
            let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
            let reached = match count_lines_between(
                left,
                running_left,
                remainder_start,
                suffix_left,
                cancel,
            )? {
                Scan::Cancelled => return Ok(MiddleOutcome::Cancelled),
                Scan::Done((lines, marks, reached)) => {
                    let left_span = TextSpan {
                        range: remainder_start..reached,
                        lines,
                        marks,
                    };
                    extend_text_pending(&mut pending, left_span, empty_right());
                    reached
                }
            };
            left_pos = reached;
            carry_left.clear();
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            break;
        }

        // Same real bug as `run_middle_hex`'s own fix, found while testing
        // item 3: a fresh read must continue after whatever the carry
        // already holds, not from `left_pos`/`right_pos` again, once an
        // asymmetric commit has left behind a carry on only one side.
        let window = limits.text_window_lines;
        let fresh_left_max = window.saturating_sub(carry_left.len());
        let fresh_right_max = window.saturating_sub(carry_right.len());
        let left_read_start = carry_left.last().map(|u| u.next).unwrap_or(left_pos);
        let right_read_start = carry_right.last().map(|u| u.next).unwrap_or(right_pos);
        let fresh_left = read_text_units(left, left_read_start, suffix_left, fresh_left_max)?;
        let fresh_right = read_text_units(right, right_read_start, suffix_right, fresh_right_max)?;

        let mut left_units = std::mem::take(&mut carry_left);
        left_units.extend(fresh_left);
        let mut right_units = std::mem::take(&mut carry_right);
        right_units.extend(fresh_right);

        if left_units.is_empty() && right_units.is_empty() {
            // A shrink raced past this iteration's own clamping above - see
            // `run_middle_hex`'s own matching check for why.
            suffix_left = left_pos;
            suffix_right = right_pos;
            continue;
        }

        let left_next = left_units.last().map(|u| u.next).unwrap_or(left_pos);
        let right_next = right_units.last().map(|u| u.next).unwrap_or(right_pos);
        let is_last_window = left_next >= suffix_left && right_next >= suffix_right;

        let left_hashes: Vec<u64> = left_units.iter().map(|u| u.hash).collect();
        let right_hashes: Vec<u64> = right_units.iter().map(|u| u.hash).collect();

        let deadline_instant = Instant::now() + deadline_dur;
        let ops = capture_diff_slices_deadline(
            Algorithm::RawMyers,
            &left_hashes,
            &right_hashes,
            Some(deadline_instant),
        );
        let hit_deadline = Instant::now() >= deadline_instant;
        deadline_dur = if hit_deadline {
            sink(DiffEvent::Approximate);
            limits.short_deadline
        } else {
            limits.deadline
        };

        if ops.iter().any(|op| matches!(op, DiffOp::Equal { .. })) {
            consecutive_failed_resyncs = 0;
        }

        let commit_idx = if is_last_window {
            Some(ops.len() - 1)
        } else {
            commit_split(&ops, window)
        };

        if let Some(idx) = commit_idx {
            let committed = &ops[..=idx];
            let committed_left_len = committed.last().map(|op| op.old_range().end).unwrap_or(0);
            let committed_right_len = committed.last().map(|op| op.new_range().end).unwrap_or(0);
            // BLOCKER (T153 code review round 3): only the actually-
            // committed slices, matching `commit_ops_hex`'s own shape -
            // `commit_ops_text`'s "trailing tail" step would otherwise see
            // the window's *uncommitted* remainder too (since `committed`
            // can end before `left_units`/`right_units`'s own end on a
            // partial commit) and extend `pending` with it a second time,
            // on top of it being carried forward and re-diffed with the
            // next window as `carry_left`/`carry_right` normally would -
            // double-counting it and breaking tiling.
            let capped = commit_ops_text(
                committed,
                (
                    &left_units[..committed_left_len],
                    &right_units[..committed_right_len],
                ),
                (left_pos, right_pos),
                &mut pending,
                &mut differences,
                limits,
                sink,
            );
            if capped {
                sink(DiffEvent::Stopped);
                return Ok(MiddleOutcome::StoppedAtCap);
            }
            left_pos += left_units[..committed_left_len]
                .last()
                .map(|u| u.next - left_pos)
                .unwrap_or(0);
            right_pos += right_units[..committed_right_len]
                .last()
                .map(|u| u.next - right_pos)
                .unwrap_or(0);
            carry_left = left_units[committed_left_len..].to_vec();
            carry_right = right_units[committed_right_len..].to_vec();
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            continue;
        }

        if consecutive_failed_resyncs >= 3 {
            sink(DiffEvent::Approximate);
            let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
            let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
            let left_span = TextSpan::from_units(&left_units, running_left, left_pos);
            let right_span = TextSpan::from_units(&right_units, running_right, right_pos);
            let new_left_pos = left_span.range.end;
            let new_right_pos = right_span.range.end;
            extend_text_pending(&mut pending, left_span, right_span);
            left_pos = new_left_pos;
            right_pos = new_right_pos;
            carry_left.clear();
            carry_right.clear();
            sink(DiffEvent::Progress {
                done: left_pos + right_pos,
            });
            continue;
        }

        match try_resync_text(
            left,
            right,
            (left_pos, right_pos),
            (suffix_left, suffix_right),
            limits,
            cancel,
        )? {
            Scan::Cancelled => return Ok(MiddleOutcome::Cancelled),
            Scan::Done(Some((new_left_pos, new_right_pos))) => {
                sink(DiffEvent::Approximate);
                consecutive_failed_resyncs = 0;
                let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
                let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
                let (left_reached, right_reached) = match (
                    count_lines_between(left, running_left, left_pos, new_left_pos, cancel)?,
                    count_lines_between(right, running_right, right_pos, new_right_pos, cancel)?,
                ) {
                    (
                        Scan::Done((left_lines, left_marks, left_reached)),
                        Scan::Done((right_lines, right_marks, right_reached)),
                    ) => {
                        extend_text_pending(
                            &mut pending,
                            TextSpan {
                                range: left_pos..left_reached,
                                lines: left_lines,
                                marks: left_marks,
                            },
                            TextSpan {
                                range: right_pos..right_reached,
                                lines: right_lines,
                                marks: right_marks,
                            },
                        );
                        (left_reached, right_reached)
                    }
                    _ => return Ok(MiddleOutcome::Cancelled),
                };
                // Use the position `count_lines_between` actually reached,
                // not the resync's own target - a shrink discovered mid-
                // count (T153 round 4 BLOCKER) means they can differ.
                left_pos = left_reached;
                right_pos = right_reached;
                carry_left.clear();
                carry_right.clear();
                sink(DiffEvent::Progress {
                    done: left_pos + right_pos,
                });
            }
            Scan::Done(None) => {
                sink(DiffEvent::Approximate);
                consecutive_failed_resyncs += 1;
                let running_left = pending.as_ref().map_or(0, |p| p.left_lines);
                let running_right = pending.as_ref().map_or(0, |p| p.right_lines);
                let left_span = TextSpan::from_units(&left_units, running_left, left_pos);
                let right_span = TextSpan::from_units(&right_units, running_right, right_pos);
                let new_left_pos = left_span.range.end;
                let new_right_pos = right_span.range.end;
                extend_text_pending(&mut pending, left_span, right_span);
                left_pos = new_left_pos;
                right_pos = new_right_pos;
                carry_left.clear();
                carry_right.clear();
                sink(DiffEvent::Progress {
                    done: left_pos + right_pos,
                });
            }
        }
    }

    stop_if_capped!();
    // `pending` is handed off open, *not* flushed here - see
    // `run_middle_hex`'s own matching comment, and [`PendingTail`]'s own
    // doc comment, for why (T153 round 5 MINOR fix).
    Ok(MiddleOutcome::Completed {
        left_pos,
        right_pos,
        pending: PendingTail::Text(pending),
    })
}

// ---------------------------------------------------------------------
// Test-only helpers shared with later tasks (T156/T158): `EditedSource`.
// ---------------------------------------------------------------------

/// One edit [`EditedSource`] applies at some base offset (T153 code review
/// round 2: the first round's own `EditedSource` only supported a
/// same-length byte replacement; T158's own test plan needs a real
/// `Insert`/`Delete` too, e.g. one inserted byte in a 64 MiB pair).
#[cfg(test)]
pub(crate) enum Edit {
    /// Inserts these bytes at the offset, pushing everything at or after it
    /// forward by their length.
    Insert(Vec<u8>),
    /// Deletes this many base bytes starting at the offset, pulling
    /// everything after them back by that many bytes.
    Delete(u64),
    /// Replaces the single base byte at the offset with this one, with no
    /// change in length.
    Replace(u8),
}

/// One piece of [`EditedSource`]'s own precomputed output sequence (built
/// once, in [`EditedSource::new`], from its base length and edit list):
/// either a passthrough run of the base's own computed bytes, or literal
/// bytes an `Insert`/`Replace` contributed - either way, `read` just needs
/// to know which segment a position falls in and where within it, never the
/// whole edit list again.
#[cfg(test)]
enum EditSegment {
    Base { base_start: u64, len: u64 },
    Literal { bytes: Vec<u8> },
}

#[cfg(test)]
impl EditSegment {
    fn len(&self) -> u64 {
        match self {
            EditSegment::Base { len, .. } => *len,
            EditSegment::Literal { bytes } => bytes.len() as u64,
        }
    }
}

/// A `Read + Seek` wrapper over a [`crate::viewer::source::SyntheticSource`]
/// that overlays a short list of [`Edit`]s on top of the base's own computed
/// bytes - a cheap way to build a multi-GiB test fixture that differs from
/// another `SyntheticSource` at a few exact places, with no real per-byte
/// memory cost (shared by this task's own "Large" test and later tasks
/// T156/T158). Computes its own output-position-to-segment mapping once, up
/// front, rather than re-walking the edit list on every read.
#[cfg(test)]
pub(crate) struct EditedSource {
    base: crate::viewer::source::SyntheticSource,
    /// `(output_start, segment)`, sorted by `output_start`, covering the
    /// whole output with no gaps.
    segments: Vec<(u64, EditSegment)>,
    total_len: u64,
    pos: u64,
}

#[cfg(test)]
impl EditedSource {
    pub(crate) fn new(len: u64, mut edits: Vec<(u64, Edit)>) -> Self {
        edits.sort_by_key(|(offset, _)| *offset);
        let mut segments = Vec::new();
        let mut output_len = 0u64;
        let mut base_pos = 0u64;
        let mut push = |output_len: &mut u64, seg: EditSegment| {
            let seg_len = seg.len();
            if seg_len > 0 {
                segments.push((*output_len, seg));
                *output_len += seg_len;
            }
        };
        for (offset, edit) in edits {
            if offset > base_pos {
                push(
                    &mut output_len,
                    EditSegment::Base {
                        base_start: base_pos,
                        len: offset - base_pos,
                    },
                );
                base_pos = offset;
            }
            match edit {
                Edit::Insert(bytes) => push(&mut output_len, EditSegment::Literal { bytes }),
                Edit::Delete(n) => base_pos += n,
                Edit::Replace(byte) => {
                    push(&mut output_len, EditSegment::Literal { bytes: vec![byte] });
                    base_pos += 1;
                }
            }
        }
        if base_pos < len {
            push(
                &mut output_len,
                EditSegment::Base {
                    base_start: base_pos,
                    len: len - base_pos,
                },
            );
        }
        Self {
            base: crate::viewer::source::SyntheticSource::new(len),
            segments,
            total_len: output_len,
            pos: 0,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.total_len
    }

    /// The index of the segment `pos` falls in, and `pos`'s own offset
    /// within it - `None` once `pos` has reached the end.
    fn locate(&self, pos: u64) -> Option<(usize, u64)> {
        if pos >= self.total_len {
            return None;
        }
        let idx = match self
            .segments
            .binary_search_by_key(&pos, |(start, _)| *start)
        {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        Some((idx, pos - self.segments[idx].0))
    }
}

#[cfg(test)]
impl io::Read for EditedSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let Some((idx, offset_in_seg)) = self.locate(self.pos) else {
            return Ok(0);
        };
        let (_, seg) = &self.segments[idx];
        let remaining_in_seg = seg.len() - offset_in_seg;
        let to_copy = (buf.len() as u64).min(remaining_in_seg) as usize;
        let n = match seg {
            EditSegment::Base { base_start, .. } => {
                io::Seek::seek(
                    &mut self.base,
                    io::SeekFrom::Start(base_start + offset_in_seg),
                )?;
                io::Read::read(&mut self.base, &mut buf[..to_copy])?
            }
            EditSegment::Literal { bytes } => {
                let start = offset_in_seg as usize;
                buf[..to_copy].copy_from_slice(&bytes[start..start + to_copy]);
                to_copy
            }
        };
        self.pos += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
impl io::Seek for EditedSource {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        let new_pos = match pos {
            io::SeekFrom::Start(p) => p as i64,
            io::SeekFrom::End(p) => self.total_len as i64 + p,
            io::SeekFrom::Current(p) => self.pos as i64 + p,
        };
        if new_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek to a negative position",
            ));
        }
        self.pos = new_pos as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn source_of(bytes: &[u8]) -> FileSource {
        FileSource::new(Box::new(Cursor::new(bytes.to_vec())), bytes.len() as u64)
    }

    fn small_limits() -> Limits {
        Limits {
            text_window_lines: 8,
            hex_window_bytes: 16,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 64,
            resync_bytes: 256,
            anchor_lines: 2,
            anchor_bytes: 4,
            max_differences: 100_000,
        }
    }

    fn run_to_regions(
        left: &mut FileSource,
        right: &mut FileSource,
        mode: ViewMode,
        limits: &Limits,
    ) -> (Vec<DiffEvent>, Alignment) {
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        run(left, right, mode, limits, &cancel, &mut |e| events.push(e)).expect("run");
        let mut alignment = Alignment::new();
        for event in &events {
            if let DiffEvent::Regions(regions) = event {
                for region in regions.clone() {
                    alignment.push(region);
                }
            }
        }
        (events, alignment)
    }

    /// The raw `Region`s `run` actually emitted, one event's worth at a
    /// time, in order - *before* any `Alignment::push` merging (T153 code
    /// review round 3: `push` already merges adjacent same-kind regions on
    /// its own, so a test built on the merged `Alignment` cannot tell "run
    /// never emits two adjacent Diffs" apart from "push merges them after
    /// the fact" - checks that must distinguish the two need this instead).
    fn raw_regions(events: &[DiffEvent]) -> Vec<Region> {
        events
            .iter()
            .filter_map(|e| match e {
                DiffEvent::Regions(regions) => Some(regions.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// Asserts the left ranges tile `[0, left_len)`, the right ranges tile
    /// `[0, right_len)`, and every `Equal` region's bytes are identical -
    /// applied in every test (T153's own task text). The "tile all the way
    /// to the end" half only holds for a *complete* alignment; the one test
    /// that stops early at `max_differences` (`Stopped`) checks the no-gap
    /// and `Equal`-content halves through [`check_tiling_prefix`] instead,
    /// since its own alignment legitimately covers only a prefix of each
    /// file.
    fn check_tiling(alignment: &Alignment, left: &mut FileSource, right: &mut FileSource) {
        let (left_pos, right_pos) = check_tiling_prefix(alignment, left, right);
        assert_eq!(
            left_pos,
            left.len(),
            "left ranges must tile all the way to the end"
        );
        assert_eq!(
            right_pos,
            right.len(),
            "right ranges must tile all the way to the end"
        );
    }

    fn check_tiling_prefix(
        alignment: &Alignment,
        left: &mut FileSource,
        right: &mut FileSource,
    ) -> (u64, u64) {
        let mut left_pos = 0u64;
        let mut right_pos = 0u64;
        for region in alignment.regions() {
            assert_eq!(
                region.left.start, left_pos,
                "left ranges must tile with no gap"
            );
            assert_eq!(
                region.right.start, right_pos,
                "right ranges must tile with no gap"
            );
            assert!(region.left.start <= region.left.end);
            assert!(region.right.start <= region.right.end);
            if matches!(region.kind, RegionKind::Equal) {
                let left_len = (region.left.end - region.left.start) as usize;
                let right_len = (region.right.end - region.right.start) as usize;
                assert_eq!(
                    left_len, right_len,
                    "an Equal region must be the same length both sides"
                );
                let lb = left.read(region.left.start, left_len).expect("read");
                let rb = right.read(region.right.start, right_len).expect("read");
                assert_eq!(lb, rb, "an Equal region's bytes must be identical");
            }
            left_pos = region.left.end;
            right_pos = region.right.end;
        }
        (left_pos, right_pos)
    }

    #[test]
    fn abbb_vs_bbb_hex() {
        let mut left = source_of(b"abbb");
        let mut right = source_of(b"bbb");
        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Hex, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        assert_eq!(
            alignment.regions(),
            &[
                Region {
                    left: 0..1,
                    right: 0..0,
                    kind: RegionKind::Diff {
                        left_lines: 0,
                        right_lines: 0,
                        left_marks: vec![],
                        right_marks: vec![],
                    },
                },
                Region {
                    left: 1..4,
                    right: 0..3,
                    kind: RegionKind::Equal,
                },
            ]
        );
    }

    #[test]
    fn abbb_vs_bbb_text_is_one_diff_one_line_each() {
        let mut left = source_of(b"abbb");
        let mut right = source_of(b"bbb");
        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Text, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        assert_eq!(alignment.regions().len(), 1);
        match &alignment.regions()[0].kind {
            RegionKind::Diff {
                left_lines,
                right_lines,
                ..
            } => {
                assert_eq!(*left_lines, 1);
                assert_eq!(*right_lines, 1);
            }
            RegionKind::Equal => panic!("expected a Diff"),
        }
    }

    #[test]
    fn abc_vs_axc_hex() {
        let mut left = source_of(b"abc");
        let mut right = source_of(b"axc");
        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Hex, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        assert_eq!(
            alignment.regions(),
            &[
                Region {
                    left: 0..1,
                    right: 0..1,
                    kind: RegionKind::Equal,
                },
                Region {
                    left: 1..2,
                    right: 1..2,
                    kind: RegionKind::Diff {
                        left_lines: 0,
                        right_lines: 0,
                        left_marks: vec![],
                        right_marks: vec![],
                    },
                },
                Region {
                    left: 2..3,
                    right: 2..3,
                    kind: RegionKind::Equal,
                },
            ]
        );
    }

    #[test]
    fn line_insert_gives_zero_left_lines_one_right_line() {
        let mut left = source_of(b"a\nb\nc\n");
        let mut right = source_of(b"a\nX\nb\nc\n");
        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Text, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        let diff_idx = alignment.diff_indices();
        assert_eq!(diff_idx.len(), 1);
        match &alignment.regions()[diff_idx[0]].kind {
            RegionKind::Diff {
                left_lines,
                right_lines,
                ..
            } => {
                assert_eq!(*left_lines, 0);
                assert_eq!(*right_lines, 1);
            }
            RegionKind::Equal => unreachable!(),
        }
    }

    #[test]
    fn crlf_vs_lf_is_one_diff_one_line_each() {
        let mut left = source_of(b"a\r\n");
        let mut right = source_of(b"a\n");
        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Text, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        assert_eq!(alignment.regions().len(), 1);
        match &alignment.regions()[0].kind {
            RegionKind::Diff {
                left_lines,
                right_lines,
                ..
            } => {
                assert_eq!(*left_lines, 1);
                assert_eq!(*right_lines, 1);
            }
            RegionKind::Equal => panic!("expected a Diff"),
        }
    }

    #[test]
    fn text_prefix_and_suffix_snap_to_line_boundaries() {
        let mut left = source_of(b"x\nsame\nA\nsame2\n");
        let mut right = source_of(b"x\nsame\nB\nsame2\n");
        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Text, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        let diff_idx = alignment.diff_indices();
        assert_eq!(diff_idx.len(), 1);
        let region = &alignment.regions()[diff_idx[0]];
        assert_eq!(region.left, 7..9);
        assert_eq!(region.right, 7..9);
    }

    #[test]
    fn identical_files_give_one_equal_region() {
        let mut left = source_of(b"hello\nworld\n");
        let mut right = source_of(b"hello\nworld\n");
        for mode in [ViewMode::Hex, ViewMode::Text] {
            let (_events, alignment) =
                run_to_regions(&mut left, &mut right, mode, &Limits::DEFAULT);
            check_tiling(&alignment, &mut left, &mut right);
            assert_eq!(alignment.regions().len(), 1, "mode {mode:?}");
            assert!(matches!(alignment.regions()[0].kind, RegionKind::Equal));
        }
    }

    #[test]
    fn both_empty_give_no_regions() {
        let mut left = source_of(b"");
        let mut right = source_of(b"");
        for mode in [ViewMode::Hex, ViewMode::Text] {
            let (events, alignment) = run_to_regions(&mut left, &mut right, mode, &Limits::DEFAULT);
            check_tiling(&alignment, &mut left, &mut right);
            assert!(alignment.regions().is_empty(), "mode {mode:?}");
            assert!(events.iter().any(|e| matches!(e, DiffEvent::Done)));
        }
    }

    #[test]
    fn empty_vs_non_empty_gives_one_pure_insertion() {
        let mut left = source_of(b"");
        let mut right = source_of(b"abc");
        for mode in [ViewMode::Hex, ViewMode::Text] {
            let (_events, alignment) =
                run_to_regions(&mut left, &mut right, mode, &Limits::DEFAULT);
            check_tiling(&alignment, &mut left, &mut right);
            assert_eq!(alignment.regions().len(), 1, "mode {mode:?}");
            assert!(matches!(
                alignment.regions()[0].kind,
                RegionKind::Diff { .. }
            ));
            assert_eq!(alignment.regions()[0].left, 0..0);
            assert_eq!(alignment.regions()[0].right, 0..3);
        }
    }

    #[test]
    fn non_empty_vs_empty_gives_one_pure_deletion() {
        let mut left = source_of(b"abc");
        let mut right = source_of(b"");
        for mode in [ViewMode::Hex, ViewMode::Text] {
            let (_events, alignment) =
                run_to_regions(&mut left, &mut right, mode, &Limits::DEFAULT);
            check_tiling(&alignment, &mut left, &mut right);
            assert_eq!(alignment.regions().len(), 1, "mode {mode:?}");
            assert!(matches!(
                alignment.regions()[0].kind,
                RegionKind::Diff { .. }
            ));
            assert_eq!(alignment.regions()[0].left, 0..3);
            assert_eq!(alignment.regions()[0].right, 0..0);
        }
    }

    /// 500 random `{a, b, c}` pairs, lengths 0-40, in Hex with a window of
    /// at least 64: the total bytes marked as `Diff` must equal `n + m - 2 *
    /// LCS(left, right)` (F37.5), with LCS from a brute-force DP table.
    #[test]
    fn minimality_property_matches_n_plus_m_minus_two_lcs() {
        fn lcs(a: &[u8], b: &[u8]) -> usize {
            let n = a.len();
            let m = b.len();
            let mut dp = vec![vec![0usize; m + 1]; n + 1];
            for i in 1..=n {
                for j in 1..=m {
                    dp[i][j] = if a[i - 1] == b[j - 1] {
                        dp[i - 1][j - 1] + 1
                    } else {
                        dp[i - 1][j].max(dp[i][j - 1])
                    };
                }
            }
            dp[n][m]
        }

        // A tiny, fixed-seed LCG - deterministic, no new crate.
        let mut state = 0x1357_9BDF_2468_ACE0u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u32
        };

        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 64,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 64 * 1024,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };

        for case in 0..500 {
            let len_a = (next() % 41) as usize;
            let len_b = (next() % 41) as usize;
            let alphabet = *b"abc";
            let a: Vec<u8> = (0..len_a)
                .map(|_| alphabet[(next() % 3) as usize])
                .collect();
            let b: Vec<u8> = (0..len_b)
                .map(|_| alphabet[(next() % 3) as usize])
                .collect();

            let mut left = source_of(&a);
            let mut right = source_of(&b);
            let (_events, alignment) =
                run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
            check_tiling(&alignment, &mut left, &mut right);

            let diff_bytes: u64 = alignment
                .regions()
                .iter()
                .filter(|r| matches!(r.kind, RegionKind::Diff { .. }))
                .map(|r| (r.left.end - r.left.start) + (r.right.end - r.right.start))
                .sum();
            let expected = a.len() as u64 + b.len() as u64 - 2 * lcs(&a, &b) as u64;
            assert_eq!(
                diff_bytes, expected,
                "case {case}: a={a:?} b={b:?} expected {expected} got {diff_bytes}"
            );
        }
    }

    /// BLOCKER (T153 code review round 2): `similar` 3.2.0 changed what
    /// `Algorithm::Myers` does - it now takes "Git-style bounded,
    /// non-minimal splits on expensive searches" instead of always finding
    /// the shortest edit script - so the small-scale property test just
    /// above (inputs of at most 40 bytes) is not enough to catch a
    /// regression back to it: the reviewer's own repro needed 3-6k item
    /// inputs to see `Myers` actually diverge from `Algorithm::RawMyers` (4
    /// of 40 such pairs). This mirrors that scale directly - a single
    /// window (`hex_window_bytes` far bigger than either input, so no
    /// windowing/resync effects of their own could mask a non-minimal
    /// result) - over a 4-letter alphabet, checking the exact same
    /// `n + m - 2 * LCS` property, with an O(min(n, m)) rolling LCS (a full
    /// `n * m` table at this scale would be tens of megabytes per case).
    #[test]
    fn minimality_property_holds_at_low_thousands_scale() {
        fn lcs_len(a: &[u8], b: &[u8]) -> usize {
            // Rolling 1-D LCS table: `prev`/`curr` only ever hold one row at
            // a time, each sized to the *shorter* input.
            let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
            let mut prev = vec![0usize; short.len() + 1];
            let mut curr = vec![0usize; short.len() + 1];
            for &lb in long {
                for (j, &sb) in short.iter().enumerate() {
                    curr[j + 1] = if lb == sb {
                        prev[j] + 1
                    } else {
                        prev[j + 1].max(curr[j])
                    };
                }
                std::mem::swap(&mut prev, &mut curr);
            }
            prev[short.len()]
        }

        let mut state = 0x0F1E_2D3C_4B5A_6978u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u32
        };

        // A generous deadline, not F37.8's own 250 ms: this test checks
        // minimality itself, which the 250 ms deadline is *expected* to
        // give up on at this input size (F37.8's own documented, accepted
        // trade-off) - a plain correctness check has no reason to race it.
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 1 << 20,
            deadline: Duration::from_secs(10),
            short_deadline: Duration::from_secs(10),
            resync_lines: 1_000_000,
            resync_bytes: 64 * 1024,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };

        let alphabet = *b"abcd";
        for case in 0..10 {
            let len_a = 3000 + (next() % 3001) as usize;
            let len_b = 3000 + (next() % 3001) as usize;
            let a: Vec<u8> = (0..len_a)
                .map(|_| alphabet[(next() % 4) as usize])
                .collect();
            let b: Vec<u8> = (0..len_b)
                .map(|_| alphabet[(next() % 4) as usize])
                .collect();

            let mut left = source_of(&a);
            let mut right = source_of(&b);
            let (_events, alignment) =
                run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
            check_tiling(&alignment, &mut left, &mut right);

            let diff_bytes: u64 = alignment
                .regions()
                .iter()
                .filter(|r| matches!(r.kind, RegionKind::Diff { .. }))
                .map(|r| (r.left.end - r.left.start) + (r.right.end - r.right.start))
                .sum();
            let expected = a.len() as u64 + b.len() as u64 - 2 * lcs_len(&a, &b) as u64;
            assert_eq!(
                diff_bytes,
                expected,
                "case {case}: len_a={} len_b={} expected {expected} got {diff_bytes} - \
                 Algorithm::Myers would not be minimal here; this must use Algorithm::RawMyers",
                a.len(),
                b.len()
            );
        }
    }

    /// Counts the display lines actually in `[range.start, range.end)` by
    /// walking `text::line_at` directly (independent of anything
    /// `commit_ops_text`/`extend_text_pending` computed), and asserts both
    /// that count and `marks` (every 64th line's own start, which this
    /// recomputes the same way) match what the region under test claims -
    /// the property test's own ground truth for "are this `Diff`'s line
    /// count and marks actually correct", used on both sides of every
    /// `Diff` region it finds.
    fn verify_line_bookkeeping(
        src: &mut FileSource,
        range: Range<u64>,
        claimed_lines: u64,
        marks: &[u64],
        context: &str,
    ) {
        let mut starts = Vec::new();
        let mut pos = range.start;
        while pos < range.end {
            starts.push(pos);
            let line = text::line_at(src, pos).expect("line_at");
            assert!(
                line.next > pos,
                "{context}: line_at made no progress at {pos}"
            );
            pos = line.next;
        }
        assert_eq!(
            pos, range.end,
            "{context}: lines in [{}, {}) do not end exactly at the region's own end",
            range.start, range.end
        );
        assert_eq!(
            starts.len() as u64,
            claimed_lines,
            "{context}: claimed {claimed_lines} lines, actually counted {}",
            starts.len()
        );
        let expected_marks: Vec<u64> = starts
            .iter()
            .enumerate()
            .filter(|(i, _)| i.is_multiple_of(64))
            .map(|(_, &s)| s)
            .collect();
        assert_eq!(
            marks,
            expected_marks.as_slice(),
            "{context}: marks mismatch"
        );
    }

    /// Fixed-seed property/fuzz test (T153 code review round 3): the
    /// reviewer's own version of this - checking tiling, `Equal`-content
    /// correctness, no two adjacent raw `Diff` events, and Text mode's own
    /// line counts/marks, all against many random small byte pairs under
    /// tiny `Limits` that force heavy window/carry/resync/one-sided-remainder
    /// activity - caught BLOCKER 1 (the Text partial-commit double-counting
    /// bug) when none of this file's other, handwritten cases did. Ported
    /// here so this whole class of bug - anything that breaks tiling,
    /// `Equal` correctness, emits two adjacent raw `Diff` regions, or
    /// miscounts/misplaces Text mode's line bookkeeping - stays covered by
    /// many random shapes rather than depending on a human happening to
    /// think of the exact right handwritten case (which has now twice
    /// failed to catch a real tiling bug - this is deliberately not
    /// reducible to "just add one more handwritten test").
    #[test]
    fn property_random_pairs_never_break_tiling_adjacency_or_text_bookkeeping() {
        let mut state = 0xA5A5_1234_5678_9ABCu64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u32
        };

        let hex_limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 8,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 32,
            anchor_lines: 4,
            anchor_bytes: 2,
            max_differences: 100_000,
        };
        let text_limits = Limits {
            text_window_lines: 3,
            hex_window_bytes: 256 * 1024,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 20,
            anchor_lines: 2,
            resync_bytes: 4096,
            anchor_bytes: 8,
            max_differences: 100_000,
        };

        let alphabet = *b"ab\n";
        for case in 0..200 {
            let len_a = (next() % 50) as usize;
            let len_b = (next() % 50) as usize;
            let a: Vec<u8> = (0..len_a)
                .map(|_| alphabet[(next() % 3) as usize])
                .collect();
            let b: Vec<u8> = (0..len_b)
                .map(|_| alphabet[(next() % 3) as usize])
                .collect();

            // Hex: tiling and Equal-content correctness (both via
            // check_tiling) and no adjacent raw Diffs. Deliberately *not*
            // the minimality property here: `hex_window_bytes: 8` is small
            // enough, relative to these ~0-50 byte inputs, to trigger
            // real windowing/resync/backoff - and Q182's own accepted
            // trade-off is that minimality only holds *within* a window,
            // not of the whole comparison, once that machinery is
            // actually exercised (the dedicated minimality tests elsewhere
            // in this file use a window at least as big as the whole
            // input precisely to avoid this and check minimality in
            // isolation).
            {
                let mut left = source_of(&a);
                let mut right = source_of(&b);
                let (events, alignment) =
                    run_to_regions(&mut left, &mut right, ViewMode::Hex, &hex_limits);
                check_tiling(&alignment, &mut left, &mut right);
                assert_no_adjacent_diffs(&raw_regions(&events));
            }

            // Text: tiling, Equal-content correctness, no adjacent raw
            // Diffs, and every Diff's own left_lines/right_lines/marks
            // checked against an independent recount.
            {
                let mut left = source_of(&a);
                let mut right = source_of(&b);
                let (events, alignment) =
                    run_to_regions(&mut left, &mut right, ViewMode::Text, &text_limits);
                check_tiling(&alignment, &mut left, &mut right);
                assert_no_adjacent_diffs(&raw_regions(&events));
                for (idx, region) in alignment.regions().iter().enumerate() {
                    if let RegionKind::Diff {
                        left_lines,
                        right_lines,
                        left_marks,
                        right_marks,
                    } = &region.kind
                    {
                        verify_line_bookkeeping(
                            &mut left,
                            region.left.clone(),
                            *left_lines,
                            left_marks,
                            &format!("case {case} text region {idx} left: a={a:?} b={b:?}"),
                        );
                        verify_line_bookkeeping(
                            &mut right,
                            region.right.clone(),
                            *right_lines,
                            right_marks,
                            &format!("case {case} text region {idx} right: a={a:?} b={b:?}"),
                        );
                    }
                }
            }
        }
    }

    /// Permanent port of the round-5 reviewer's own fuzz harness: varies
    /// shrink *timing* (how many of a side's own underlying page reads are
    /// served in full before it shrinks) and shrink *position*, across
    /// both modes, on top of this file's own existing random-pair fuzzing
    /// just above (which never shrinks anything). This is the class of bug
    /// three straight review rounds' worth of handwritten repros kept
    /// missing one new instance of at a time (a stale `k`, a reversed
    /// cursor, an uncounted/misplaced trailing `Diff`...) - the reviewer's
    /// own fuzz harness caught each one immediately, where the handwritten
    /// cases had not. Checks the same properties the property test above
    /// does (tiling with no gap/overlap, `Equal` content correctness, no
    /// two adjacent raw `Diff`s, Text mode's own line/mark bookkeeping)
    /// plus the two rules specific to a shrinking source: the final tiled
    /// position must never fall *short* of either side's own post-shrink
    /// `len()` (though it may legitimately end up a little past it, if
    /// real data was already committed before a very late shrink was ever
    /// discovered - see `run`'s own `pending_left_floor`/
    /// `pending_right_floor` comment for why that is correct, not a bug),
    /// nor past the largest length either side was ever declared to have.
    /// Wrapped in the same watchdog-thread pattern as this file's other
    /// hang regressions, since a hang is exactly as real a failure here as
    /// a wrong answer.
    #[test]
    fn fuzz_shrinking_sources_never_hang_panic_or_break_tiling() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut state = 0xDEAD_BEEF_1234_5678u64;
            let mut next = || {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) as u32
            };

            let page = PAGE_SIZE as u64;
            for case in 0..150 {
                let mode = if next() % 2 == 0 {
                    ViewMode::Hex
                } else {
                    ViewMode::Text
                };
                let full_len = page + (next() as u64 % page); // 1-2 pages.
                let alphabet: &[u8] = if mode == ViewMode::Text {
                    b"ab\n"
                } else {
                    b"ab"
                };
                let left_data: Vec<u8> = (0..full_len)
                    .map(|_| alphabet[(next() % alphabet.len() as u32) as usize])
                    .collect();
                // `right` starts as a mutated copy of `left`, so the two
                // sides have real differences for the middle phase to
                // work on, not just a shrink.
                let mut right_data = left_data.clone();
                let edits = next() % 5;
                for _ in 0..edits {
                    if right_data.is_empty() {
                        break;
                    }
                    let i = (next() as u64 % right_data.len() as u64) as usize;
                    right_data[i] = alphabet[(next() % alphabet.len() as u32) as usize];
                }

                let limits = Limits {
                    text_window_lines: 16,
                    hex_window_bytes: 4096,
                    deadline: Duration::from_millis(100),
                    short_deadline: Duration::from_millis(10),
                    resync_lines: 200,
                    resync_bytes: 8192,
                    anchor_lines: 2,
                    anchor_bytes: 4,
                    max_differences: 100_000,
                };

                // Which side (if either) shrinks, when (how many of its
                // own underlying page reads are served in full first,
                // covering an immediate, mid-scan and never-visibly-
                // discovered shrink alike), to what new length, and via
                // which reader shape - `ShrinkAfterReads` (a real shrink:
                // `seek(End)` reports the new, shorter length once it
                // takes effect) or `StaleEndReader` (T153 round 5
                // CHANGES_REQUESTED MAJOR: `seek(End)` keeps reporting the
                // *original* length forever, even past the point reads
                // start coming back short - the one shape the previous
                // version of this harness could not produce at all,
                // since `ShrinkAfterReads`'s own `seek(End)` always
                // matches what it actually returns from reads).
                let shrink_side = next() % 3; // 0 = none, 1 = left, 2 = right.
                let full_reads_left = next() % 6;
                let shrink_to = next() as u64 % (full_len + 1);
                let use_stale_end = next() % 2 == 0;

                let mut left: FileSource = if shrink_side == 1 {
                    if use_stale_end {
                        FileSource::new(
                            Box::new(StaleEndReader {
                                data: left_data,
                                readable_to: shrink_to,
                                pos: 0,
                            }),
                            full_len,
                        )
                    } else {
                        FileSource::new(
                            Box::new(ShrinkAfterReads {
                                data: left_data,
                                shrink_to,
                                full_reads_left,
                                shrunk: false,
                                pos: 0,
                            }),
                            full_len,
                        )
                    }
                } else {
                    source_of(&left_data)
                };
                let mut right: FileSource = if shrink_side == 2 {
                    if use_stale_end {
                        FileSource::new(
                            Box::new(StaleEndReader {
                                data: right_data,
                                readable_to: shrink_to,
                                pos: 0,
                            }),
                            full_len,
                        )
                    } else {
                        FileSource::new(
                            Box::new(ShrinkAfterReads {
                                data: right_data,
                                shrink_to,
                                full_reads_left,
                                shrunk: false,
                                pos: 0,
                            }),
                            full_len,
                        )
                    }
                } else {
                    source_of(&right_data)
                };

                let cancel = AtomicBool::new(false);
                let mut events = Vec::new();
                run(&mut left, &mut right, mode, &limits, &cancel, &mut |e| {
                    events.push(e)
                })
                .unwrap_or_else(|e| panic!("case {case}: run returned an error: {e}"));

                let raw = raw_regions(&events);
                assert_no_adjacent_diffs(&raw);

                let mut alignment = Alignment::new();
                let mut left_pos = 0u64;
                let mut right_pos = 0u64;
                for region in &raw {
                    assert!(
                        region.left.start == left_pos && region.right.start == right_pos,
                        "case {case}: region {region:?} does not connect to \
                         ({left_pos}, {right_pos})"
                    );
                    assert!(region.left.start <= region.left.end);
                    assert!(region.right.start <= region.right.end);
                    if matches!(region.kind, RegionKind::Equal) {
                        let ll = (region.left.end - region.left.start) as usize;
                        let rl = (region.right.end - region.right.start) as usize;
                        assert_eq!(
                            ll, rl,
                            "case {case}: Equal region {region:?} has mismatched side lengths"
                        );
                        // Skip re-reading a region that reaches past either
                        // side's own *current* `len()` - exactly the
                        // already-accepted "stale snapshot" allowance
                        // `a_file_that_shrinks_mid_compare_finishes_instead_
                        // of_hanging`'s own doc comment spells out: a piece
                        // `find_prefix` already confirmed and sent to the
                        // caller *before* a shrink was first discovered
                        // anywhere stays part of the result even once that
                        // discovery means `FileSource::read` itself can no
                        // longer reproduce every byte of it (it clips to
                        // the now-shorter `len()`) - not a bug to flag
                        // here, just something no longer re-verifiable
                        // after the fact.
                        if region.left.end > left.len() || region.right.end > right.len() {
                            left_pos = region.left.end;
                            right_pos = region.right.end;
                            alignment.push(region.clone());
                            continue;
                        }
                        let lb = left.read(region.left.start, ll).expect("read");
                        let rb = right.read(region.right.start, rl).expect("read");
                        assert_eq!(
                            lb, rb,
                            "case {case}: Equal region {region:?} has mismatched content"
                        );
                    }
                    left_pos = region.left.end;
                    right_pos = region.right.end;
                    alignment.push(region.clone());
                }
                // `StaleEndReader`'s own `len()` never actually reflects
                // its real readable boundary (that is the whole point of
                // it), so "must tile at least to len()" is not a sound
                // invariant whenever it is in play - unlike
                // `ShrinkAfterReads`, where `len()` eventually *does*
                // become the true, correct floor once discovered.
                if !(use_stale_end && shrink_side != 0) {
                    assert!(
                        left_pos >= left.len() && right_pos >= right.len(),
                        "case {case}: must tile at least to each side's own post-shrink \
                         length - left {left_pos} vs {}, right {right_pos} vs {}",
                        left.len(),
                        right.len()
                    );
                }
                // Never *more* than the largest length either side was
                // ever declared to have, either.
                assert!(
                    left_pos <= full_len && right_pos <= full_len,
                    "case {case}: must never tile past the original length - left {left_pos}, \
                     right {right_pos}, full_len {full_len}"
                );

                if mode == ViewMode::Text {
                    for region in alignment.regions() {
                        if let RegionKind::Diff {
                            left_lines,
                            right_lines,
                            left_marks,
                            right_marks,
                        } = &region.kind
                        {
                            verify_line_bookkeeping(
                                &mut left,
                                region.left.clone(),
                                *left_lines,
                                left_marks,
                                &format!("case {case} left"),
                            );
                            verify_line_bookkeeping(
                                &mut right,
                                region.right.clone(),
                                *right_lines,
                                right_marks,
                                &format!("case {case} right"),
                            );
                        }
                    }
                }
            }
            let _ = tx.send(());
        });
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(()) => {}
            Err(_) => panic!(
                "fuzz_shrinking_sources_never_hang_panic_or_break_tiling did not finish \
                 within 30s - a hang has regressed"
            ),
        }
    }

    #[test]
    fn carry_over_five_scattered_single_byte_edits() {
        let a = vec![b'x'; 1000];
        let mut b = a.clone();
        for &pos in &[50usize, 250, 450, 650, 850] {
            b[pos] = b'Y';
        }
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 16,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 64 * 1024 * 1024,
            anchor_lines: 4,
            anchor_bytes: 64,
            max_differences: 100_000,
        };
        let mut left = source_of(&a);
        let mut right = source_of(&b);
        let (_events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
        check_tiling(&alignment, &mut left, &mut right);
        let diffs: Vec<&Region> = alignment
            .regions()
            .iter()
            .filter(|r| matches!(r.kind, RegionKind::Diff { .. }))
            .collect();
        assert_eq!(diffs.len(), 5, "{diffs:?}");
        for region in diffs {
            assert_eq!(region.left.end - region.left.start, 1);
            assert_eq!(region.right.end - region.right.start, 1);
        }
    }

    /// T153 tester pass (mutation spot-check): pins the commit rule's own
    /// literal divisor - `window / 4`, not some other fraction - directly
    /// against `commit_split`, independent of whatever a full `run()`
    /// window happens to produce. A 100-unit window with a single `Equal`
    /// op advancing both sides by `len`:
    /// - 24 units (`24 * 4 == 96 < 100`) must *not* commit;
    /// - 25 units (`25 * 4 == 100 >= 100`) must commit - the exact
    ///   boundary, where any divisor other than 4 gets at least one of
    ///   these three cases wrong (a looser one, e.g. `/5`, wrongly commits
    ///   24; a stricter one, e.g. `/3` or `/2`, wrongly rejects 25 and 30).
    /// - 30 units must also commit, comfortably above `window / 4` but
    ///   still well below `window / 2`, so this is the case that would
    ///   catch a regression to `window / 2` specifically (confirmed by
    ///   hand: reverting `commit_split`'s `saturating_mul(4)` to
    ///   `saturating_mul(2)` makes this assertion fail, with the whole
    ///   rest of this module's suite still green).
    #[test]
    fn commit_split_uses_the_window_over_four_threshold_exactly() {
        let window = 100usize;

        let below = [DiffOp::Equal {
            old_index: 0,
            new_index: 0,
            len: 24,
        }];
        assert_eq!(
            commit_split(&below, window),
            None,
            "24 units out of a 100-unit window (24 * 4 == 96 < 100) must not commit"
        );

        let at = [DiffOp::Equal {
            old_index: 0,
            new_index: 0,
            len: 25,
        }];
        assert_eq!(
            commit_split(&at, window),
            Some(0),
            "25 units out of a 100-unit window (25 * 4 == 100 >= 100) must commit"
        );

        let above = [DiffOp::Equal {
            old_index: 0,
            new_index: 0,
            len: 30,
        }];
        assert_eq!(
            commit_split(&above, window),
            Some(0),
            "30 units out of a 100-unit window must commit (and would not under a \
             window / 2 threshold: 30 * 2 == 60 < 100)"
        );
    }

    /// BLOCKER (T153 code review round 2): the commit rule must accept a
    /// window with several small, scattered edits and no single large
    /// equal run, as long as the *committed prefix* - up to and including
    /// the window's last `Equal` op - still advances a side by `window / 4`
    /// or more. The first round's bug measured the last `Equal` op's own
    /// length instead, so this exact window (a 40-byte window whose first
    /// 35 bytes hold 4 edits with short equal runs between them, and whose
    /// very last `Equal` op is only 2 bytes long) used to be wrongly
    /// rejected - falling through to resync - even though the committed
    /// prefix it was about to reject reaches the *entire* 40-byte window.
    #[test]
    fn dense_scattered_edits_in_one_window_commit_without_a_resync() {
        let base: Vec<u8> = (0..200u32).map(|i| (i % 97) as u8).collect();
        let mut edited = base.clone();
        let edit_positions = [5usize, 15, 25, 35, 42, 150];
        for &pos in &edit_positions {
            edited[pos] = edited[pos].wrapping_add(50);
        }
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 40,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let mut left = source_of(&base);
        let mut right = source_of(&edited);
        let (events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
        check_tiling(&alignment, &mut left, &mut right);
        assert!(
            !events.iter().any(|e| matches!(e, DiffEvent::Approximate)),
            "every window must commit normally, with no resync and so no Approximate: {events:?}"
        );
        let diffs: Vec<&Region> = alignment
            .regions()
            .iter()
            .filter(|r| matches!(r.kind, RegionKind::Diff { .. }))
            .collect();
        assert_eq!(
            diffs.len(),
            edit_positions.len(),
            "each scattered edit must be its own 1-byte Diff, not merged into one big window-wide Diff by a wrongly-triggered resync: {diffs:?}"
        );
        for region in &diffs {
            assert_eq!(region.left.end - region.left.start, 1);
            assert_eq!(region.right.end - region.right.start, 1);
        }
    }

    /// Checked against a flat `Region` list - critically, the *raw* event
    /// stream (via [`raw_regions`]), never the merged `Alignment`: `push`
    /// already merges any adjacent Diff+Diff pair itself (that is its own,
    /// separate, defensive-fallback job, documented on `push` itself), so
    /// checking the merged `Alignment` cannot tell "`run` never emits two
    /// adjacent Diffs" apart from "`push` quietly merged them after the
    /// fact" - and so can never actually fail even if `run` regressed
    /// (T153 code review round 3, MINOR).
    fn assert_no_adjacent_diffs(regions: &[Region]) {
        for pair in regions.windows(2) {
            assert!(
                !(matches!(pair[0].kind, RegionKind::Diff { .. })
                    && matches!(pair[1].kind, RegionKind::Diff { .. })),
                "two adjacent Diff regions found, which a human would see as one: {:?} then {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    /// MAJOR (T153 code review round 2): `run` must never *emit* two
    /// adjacent `Diff` regions - it keeps one pending `Diff` open across a
    /// window boundary, a resync and the one-sided "middle used up" case
    /// alike, closing it only once it can emit an `Equal`. Exercises several
    /// of this module's own multi-window/multi-resync scenarios (Hex and
    /// Text alike), each of which risks exactly this if `run` ever flushed
    /// a `Diff` prematurely at one of those internal boundaries. Checked
    /// against the *raw* `DiffEvent::Regions` stream (T153 round 3 fix -
    /// see `assert_no_adjacent_diffs`'s own doc comment for why the merged
    /// `Alignment` cannot actually catch a regression here).
    #[test]
    fn no_two_adjacent_regions_are_both_diff() {
        // Hex: five scattered single-byte edits, one window each.
        {
            let a = vec![b'x'; 1000];
            let mut b = a.clone();
            for &pos in &[50usize, 250, 450, 650, 850] {
                b[pos] = b'Y';
            }
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 64 * 1024 * 1024,
                anchor_lines: 4,
                anchor_bytes: 64,
                max_differences: 100_000,
            };
            let mut left = source_of(&a);
            let mut right = source_of(&b);
            let (events, _alignment) =
                run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
            assert_no_adjacent_diffs(&raw_regions(&events));
        }
        // Hex: a resync-found insertion, which commits a resync-skip `Diff`
        // immediately followed by further window commits.
        {
            let (left_bytes, right_bytes) =
                insertion_with_no_matching_global_suffix(1000, 300, 100);
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines: 4,
                anchor_bytes: 64,
                max_differences: 100_000,
            };
            let mut left = source_of(&left_bytes);
            let mut right = source_of(&right_bytes);
            let (events, _alignment) =
                run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
            assert_no_adjacent_diffs(&raw_regions(&events));
        }
        // Text: every line differs, forcing many consecutive windows with
        // no committable progress (no resync match possible either, since
        // no two lines anywhere are equal) into one long-growing pending
        // `Diff`, then a few genuinely matching lines, then more all-different
        // lines - two separate `Diff` regions with an `Equal` between them,
        // and no adjacent pair of `Diff`s.
        {
            let mut left_text = String::new();
            let mut right_text = String::new();
            for i in 0..100 {
                left_text.push_str(&format!("left{i}\n"));
                right_text.push_str(&format!("right{i}\n"));
            }
            for i in 0..10 {
                left_text.push_str(&format!("same{i}\n"));
                right_text.push_str(&format!("same{i}\n"));
            }
            for i in 0..100 {
                left_text.push_str(&format!("tail-left{i}\n"));
                right_text.push_str(&format!("tail-right{i}\n"));
            }
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines: 4,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let mut left = source_of(left_text.as_bytes());
            let mut right = source_of(right_text.as_bytes());
            let (events, alignment) =
                run_to_regions(&mut left, &mut right, ViewMode::Text, &limits);
            check_tiling(&alignment, &mut left, &mut right);
            assert_no_adjacent_diffs(&raw_regions(&events));
            assert_eq!(
                alignment.diff_indices().len(),
                2,
                "the two all-different stretches must be exactly 2 Diffs, not merged \
                 with each other nor split into more than one each: {:?}",
                alignment.regions()
            );
        }
    }

    /// BLOCKER (T153 code review round 3): the reviewer's own repro - a
    /// window (`text_window_lines: 4`) whose commit is *partial* (ends
    /// before the window's own end, leaving a non-empty carry) used to have
    /// `commit_ops_text`'s "trailing tail" step see the window's full,
    /// uncommitted-remainder-included arrays rather than just the committed
    /// slice, extending `pending` with that remainder *again* on top of it
    /// also being carried forward into the next window's own commit -
    /// double-counting it, inflating `*_lines`, misplacing marks, and
    /// making `check_tiling` see overlapping/backwards ranges. Checked
    /// against the raw event stream directly (not just the merged
    /// `Alignment`, which could in principle paper over an overlap by
    /// merging it away) as well as `check_tiling` itself.
    #[test]
    fn text_partial_commit_does_not_double_count_the_carried_tail() {
        let left_text = "x\n1\n2\nP\nQ\n4\n5\n6\n7\nz\n";
        let right_text = "y\n1\n2\nR\n4\n5\n6\n7\nw\n";
        let limits = Limits {
            text_window_lines: 4,
            hex_window_bytes: 256 * 1024,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let mut left = source_of(left_text.as_bytes());
        let mut right = source_of(right_text.as_bytes());
        let (events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Text, &limits);

        // The raw stream itself must already tile with no overlap/gap -
        // checked region by region, in emission order, which is a strictly
        // stronger check than `check_tiling` on the post-merge `Alignment`
        // alone (merging two overlapping regions could otherwise mask the
        // overlap instead of exposing it).
        let mut left_pos = 0u64;
        let mut right_pos = 0u64;
        for region in raw_regions(&events) {
            assert!(
                region.left.start >= left_pos && region.right.start >= right_pos,
                "region {region:?} overlaps or goes backwards from ({left_pos}, {right_pos})"
            );
            left_pos = region.left.end;
            right_pos = region.right.end;
        }

        check_tiling(&alignment, &mut left, &mut right);
        for region in alignment.regions() {
            if let RegionKind::Diff {
                left_lines,
                right_lines,
                ..
            } = &region.kind
            {
                let left_len = region.left.end - region.left.start;
                let right_len = region.right.end - region.right.start;
                assert!(
                    *left_lines <= left_len && *right_lines <= right_len,
                    "region {region:?} claims more lines than it has bytes for - the tell-tale \
                     sign of the carried tail being double-counted"
                );
            }
        }
    }

    /// MAJOR (T153 code review round 2): mark density must stay at a
    /// checkpoint every 64 lines - so a lookup never needs more than 63
    /// `line_at` steps from the nearest one - even for a single `Diff` that
    /// `run` built up across many separate windows (T153's own fix:
    /// `extend_text_pending`/`TextSpan::from_units` place each mark using
    /// the pending `Diff`'s own *running* line count, never a fresh local
    /// count that would misplace them after the first window's worth).
    #[test]
    fn mark_density_stays_bounded_across_many_window_boundaries() {
        let mut left_text = String::new();
        let mut right_text = String::new();
        for i in 0..300 {
            left_text.push_str(&format!("left{i}\n"));
            right_text.push_str(&format!("right{i}\n"));
        }
        let limits = Limits {
            text_window_lines: 7, // deliberately not a divisor of 64.
            hex_window_bytes: 256 * 1024,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let mut left = source_of(left_text.as_bytes());
        let mut right = source_of(right_text.as_bytes());
        let (_events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Text, &limits);
        check_tiling(&alignment, &mut left, &mut right);
        assert_eq!(alignment.regions().len(), 1, "{:?}", alignment.regions());
        match &alignment.regions()[0].kind {
            RegionKind::Diff {
                left_lines,
                left_marks,
                ..
            } => {
                assert_eq!(*left_lines, 300);
                assert_eq!(left_marks.len(), 300usize.div_ceil(64));
                let mut line_of_mark = 0u64;
                for &mark_offset in left_marks {
                    // Marks are strictly increasing byte offsets, one every
                    // 64 lines, each exactly 6 + digit-count bytes apart in
                    // this fixture ("leftN\n") - rather than re-deriving
                    // that, just check each mark's own line index directly
                    // by counting lines up to it.
                    let (count, _, _) = match count_lines_between(
                        &mut left,
                        0,
                        0,
                        mark_offset,
                        &AtomicBool::new(false),
                    )
                    .expect("ok")
                    {
                        Scan::Done(result) => result,
                        Scan::Cancelled => unreachable!(),
                    };
                    assert_eq!(
                        count, line_of_mark,
                        "mark at offset {mark_offset} must be exactly line {line_of_mark}"
                    );
                    line_of_mark += 64;
                }
            }
            RegionKind::Equal => panic!("expected one Diff spanning all 300 lines"),
        }
    }

    /// BLOCKER (T153 code review round 2): a precise, direct test of
    /// `try_resync_hex`'s own "distance 0" rule - both sides already share
    /// the anchor exactly at `(left_pos, right_pos)`, so the search finds
    /// it immediately, at distance 0, and there is no *other* occurrence of
    /// it anywhere else in range either. That must be discarded (nothing to
    /// skip), not returned as a real match, since committing it would make
    /// no progress and re-diff the very same window forever.
    #[test]
    fn try_resync_hex_discards_a_distance_zero_match_with_no_other_occurrence() {
        let left_bytes = b"AB1111111111".to_vec();
        let right_bytes = b"AB2222222222".to_vec();
        let len = left_bytes.len() as u64;
        let mut left = source_of(&left_bytes);
        let mut right = source_of(&right_bytes);
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 16,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 256,
            anchor_lines: 4,
            anchor_bytes: 2,
            max_differences: 100_000,
        };
        let cancel = AtomicBool::new(false);
        let result = try_resync_hex(&mut left, &mut right, (0, 0), (len, len), &limits, &cancel)
            .expect("ok");
        match result {
            Scan::Done(None) => {}
            Scan::Done(Some(m)) => {
                panic!("expected the distance-0 match to be discarded, got {m:?}")
            }
            Scan::Cancelled => panic!("unexpected cancel"),
        }
    }

    /// MINOR (T153 code review round 2, DESIGN.md F37.8 correction): a
    /// distance-0 hit only rules out *that* occurrence - the search must
    /// keep going for a later, real one in range rather than giving up the
    /// whole search on the spot. The anchor "AB" appears twice in `right`:
    /// once at `right_pos` itself (distance 0, must be skipped past) and
    /// once further along (a real match, which must be found and used).
    #[test]
    fn try_resync_hex_finds_a_later_real_match_past_a_distance_zero_hit() {
        let left_bytes = b"AB111111".to_vec();
        let right_bytes = b"AB2222AB3333".to_vec();
        let left_len = left_bytes.len() as u64;
        let right_len = right_bytes.len() as u64;
        let mut left = source_of(&left_bytes);
        let mut right = source_of(&right_bytes);
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 16,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 256,
            anchor_lines: 4,
            anchor_bytes: 2,
            max_differences: 100_000,
        };
        let cancel = AtomicBool::new(false);
        let result = try_resync_hex(
            &mut left,
            &mut right,
            (0, 0),
            (left_len, right_len),
            &limits,
            &cancel,
        )
        .expect("ok");
        match result {
            Scan::Done(Some((new_left, new_right))) => {
                assert_eq!(new_left, 0, "the left anchor itself was not shifted");
                assert_eq!(
                    new_right, 6,
                    "must land on the second \"AB\", not the first"
                );
            }
            other => panic!("expected the later real match at right offset 6, got {other:?}"),
        }
    }

    /// MAJOR/defense-in-depth (T153 code review round 2): the reviewer's
    /// own repro of the distance-0 livelock hung for 53 s on a 1 MiB file
    /// with edits every 1000 bytes. This is the same general shape at a
    /// smaller scale, wrapped in a hard timeout so a regression of *any*
    /// kind that stops `run` from making progress fails fast instead of
    /// hanging the whole test suite - [`try_resync_hex_discards_a_distance_zero_match`]
    /// just above is the precise, targeted test of the actual fix.
    #[test]
    fn resync_distance_zero_match_does_not_livelock() {
        let window = 16usize;
        let repeats = 64; // 64 * window = 1024 bytes per side.
        let mut left = Vec::new();
        let mut right = Vec::new();
        for i in 0..repeats {
            left.extend_from_slice(b"AB");
            right.extend_from_slice(b"AB");
            for k in 0..(window - 2) {
                left.push(b'L');
                right.push(b'a' + ((i * 7 + k) % 26) as u8);
            }
        }
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: window,
            deadline: Duration::from_millis(50),
            short_deadline: Duration::from_millis(10),
            resync_lines: 1_000_000,
            resync_bytes: 256,
            anchor_lines: 4,
            anchor_bytes: 2,
            max_differences: 100_000,
        };

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut left_src = source_of(&left);
            let mut right_src = source_of(&right);
            let cancel = AtomicBool::new(false);
            let mut events = Vec::new();
            let result = run(
                &mut left_src,
                &mut right_src,
                ViewMode::Hex,
                &limits,
                &cancel,
                &mut |e| events.push(e),
            );
            let _ = tx.send((result.is_ok(), events.len()));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok((ok, event_count)) => {
                assert!(ok, "run must finish without error");
                assert!(event_count > 0, "run must have produced some events");
            }
            Err(_) => panic!(
                "run did not finish within 10s - the distance-0 resync livelock has regressed"
            ),
        }
    }

    /// MINOR (T153 code review round 4): `search_text_past_distance_zero`'s
    /// retry budget must shrink by what the previous retry actually
    /// scanned, not restart at the full `max_lines` every time - otherwise
    /// skipping one distance-zero hit lets the *total* lines scanned
    /// exceed `max_lines`. One "ANCHOR\n" line sits at the very start (the
    /// distance-zero hit to skip past, which itself uses up 1 of the 5
    /// total lines allowed), then 4 filler lines, then a second
    /// "ANCHOR\n" (the "real" match) that only an over-budget retry -
    /// restarting at the full 5 instead of the 4 remaining - could ever
    /// reach.
    #[test]
    fn search_text_past_distance_zero_keeps_the_total_scan_bounded() {
        let mut text = String::new();
        text.push_str("ANCHOR\n");
        for _ in 0..4 {
            text.push_str("filler\n");
        }
        text.push_str("ANCHOR\n");
        text.push_str("tail\n");
        let bytes = text.into_bytes();
        let mut source = source_of(&bytes);

        // The needle is the hash of a single "ANCHOR\n" line, read the
        // same way `search_text` itself reads a line's bytes.
        let line = text::line_at(&mut source, 0).expect("read line");
        let line_bytes = source
            .read(line.start, (line.next - line.start) as usize)
            .expect("read bytes");
        let needle = vec![hash_bytes(&line_bytes)];

        let cancel = AtomicBool::new(false);
        let result = search_text_past_distance_zero(
            &mut source,
            0,
            5, // total budget, shared across the distance-zero hit and its retry.
            bytes.len() as u64,
            &needle,
            0, // zero_at: the match at position 0 is the one to skip past.
            &cancel,
        )
        .expect("ok");
        assert!(
            matches!(result, Scan::Done(None)),
            "the second \"ANCHOR\" is 5 scanned lines past the start, but \
             only 4 lines remain once the distance-zero hit's own line is \
             subtracted from the 5-line budget - it must not be found, got {result:?}"
        );
    }

    /// A `Read + Seek` over a full-length in-memory buffer that serves it
    /// faithfully for its first `full_reads` underlying `read` calls, then
    /// permanently behaves as if the file had been truncated to
    /// `shrink_to` bytes (any offset at or past it reads as EOF) - used by
    /// the MAJOR shrink-mid-compare test below to simulate F37.9's "a file
    /// that changes during ... the comparison" without needing a real
    /// filesystem file to truncate out from under the test.
    struct ShrinkAfterReads {
        data: Vec<u8>,
        shrink_to: u64,
        full_reads_left: u32,
        shrunk: bool,
        pos: u64,
    }
    impl io::Read for ShrinkAfterReads {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.shrunk {
                if self.full_reads_left == 0 {
                    self.shrunk = true;
                } else {
                    self.full_reads_left -= 1;
                }
            }
            let effective_len = if self.shrunk {
                self.shrink_to
            } else {
                self.data.len() as u64
            };
            if self.pos >= effective_len {
                return Ok(0);
            }
            let avail = ((effective_len - self.pos) as usize).min(buf.len());
            let start = self.pos as usize;
            buf[..avail].copy_from_slice(&self.data[start..start + avail]);
            self.pos += avail as u64;
            Ok(avail)
        }
    }
    impl io::Seek for ShrinkAfterReads {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            let len = if self.shrunk {
                self.shrink_to
            } else {
                self.data.len() as u64
            };
            let new_pos = match pos {
                io::SeekFrom::Start(p) => p as i64,
                io::SeekFrom::End(p) => len as i64 + p,
                io::SeekFrom::Current(p) => self.pos as i64 + p,
            };
            if new_pos < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "seek to a negative position",
                ));
            }
            self.pos = new_pos as u64;
            Ok(self.pos)
        }
    }

    /// A `Read + Seek` reader that simulates "`seek(End)` reports stale,
    /// larger-than-readable length info" (T153 round 5 CHANGES_REQUESTED
    /// MAJOR): reads at or past `readable_to` come back short or empty,
    /// exactly like a real shrink - but unlike [`ShrinkAfterReads`],
    /// `seek(SeekFrom::End)` always reports the *original*, full
    /// `data.len()`, never the smaller `readable_to` - modelling a reader
    /// (a network share, or a file truncated then rewritten mid-
    /// comparison) whose own "how long is this really" answer never
    /// catches up with what its reads actually return.
    /// `FileSource::ensure_page`'s own shrink-correction
    /// (`src/viewer/source.rs`) takes exactly this `seek(End)` value as
    /// ground truth, so under this reader `len()` never actually
    /// decreases no matter how many short reads happen.
    struct StaleEndReader {
        data: Vec<u8>,
        readable_to: u64,
        pos: u64,
    }
    impl io::Read for StaleEndReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.readable_to {
                return Ok(0);
            }
            let avail = ((self.readable_to - self.pos) as usize).min(buf.len());
            let start = self.pos as usize;
            buf[..avail].copy_from_slice(&self.data[start..start + avail]);
            self.pos += avail as u64;
            Ok(avail)
        }
    }
    impl io::Seek for StaleEndReader {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            // Always the *original* length - the one piece of stale info
            // this reader models, regardless of `readable_to`.
            let len = self.data.len() as u64;
            let new_pos = match pos {
                io::SeekFrom::Start(p) => p as i64,
                io::SeekFrom::End(p) => len as i64 + p,
                io::SeekFrom::Current(p) => self.pos as i64 + p,
            };
            if new_pos < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "seek to a negative position",
                ));
            }
            self.pos = new_pos as u64;
            Ok(self.pos)
        }
    }

    /// MAJOR (T153 round 5 CHANGES_REQUESTED): `find_suffix`'s own restart
    /// loop must only restart when a length has *genuinely* gone down -
    /// `left.len() < left_len || right.len() < right_len`, freshly
    /// checked - not merely because a read came back short. Under
    /// `StaleEndReader`, `left`'s very first backward-scan chunk (closest
    /// to the declared end) always comes back short, but `len()` never
    /// actually moves, so an unconditional restart would re-read the exact
    /// same short chunk and restart again forever - a 100%-CPU busy-loop
    /// with no further I/O and no path back to the caller. Wrapped in the
    /// same watchdog pattern as this file's other hang regressions.
    #[test]
    fn find_suffix_does_not_busy_loop_when_len_never_actually_decreases() {
        let full_len = 200_000u64;
        let readable_to = 150_000u64; // less than full_len: every backward
                                      // chunk starting at or after this point comes back short, forever.
        let left_data: Vec<u8> = (0..full_len).map(|i| (i % 253) as u8).collect();
        let right_data = left_data.clone();

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut left = FileSource::new(
                Box::new(StaleEndReader {
                    data: left_data,
                    readable_to,
                    pos: 0,
                }),
                full_len,
            );
            let mut right = source_of(&right_data);
            let cancel = AtomicBool::new(false);
            let result = find_suffix(&mut left, &mut right, ViewMode::Hex, (0, 0), &cancel);
            let _ = tx.send(result);
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(Some((raw_left, raw_right)))) => {
                // `k` must stay `0`: the very first chunk is already
                // short under a `len()` that never moves, so there is
                // nothing to confirm as a real suffix - safe (if
                // conservative), never a hang.
                assert_eq!(raw_left, full_len);
                assert_eq!(raw_right, full_len);
            }
            Ok(Ok(None)) => panic!("unexpected cancel"),
            Ok(Err(e)) => panic!("find_suffix returned an error: {e}"),
            Err(_) => panic!(
                "did not finish within 10s - find_suffix is busy-looping on a len() that \
                 never actually decreases"
            ),
        }
    }

    /// MAJOR (T153 code review round 3): F37.9 says "a file that shrinks is
    /// treated as ending at its new end" - but `suffix_left`/`suffix_right`
    /// used to be captured once from the original (pre-shrink) lengths and
    /// never reconciled, so once a shrink made both sides' reads come back
    /// empty mid-loop, nothing ever advanced again and the comparison hung
    /// forever (no `Done`, just `Approximate`/`Progress` on repeat). Both
    /// sources here report 3 MiB up front but actually truncate to 1 MiB
    /// (a whole number of `FileSource` pages, so the shrink is discovered
    /// cleanly on a page boundary rather than partway through one) after a
    /// handful of reads - identical content throughout, so once the shrink
    /// is correctly accounted for, the whole thing is just `Identical` over
    /// whatever length both sides agree on. Wrapped in the same
    /// hard-timeout pattern as the distance-0 livelock test, since a
    /// regression here is exactly another hang, not a wrong answer. Checks
    /// finish-with-`Done` and that the raw stream still tiles with no
    /// gap/overlap - not a specific "must end exactly at 1 MiB" bound,
    /// since F37.9 also allows "stale" content already read and compared
    /// before a shrink was ever noticed to legitimately stay part of the
    /// snapshot.
    #[test]
    fn a_file_that_shrinks_mid_compare_finishes_instead_of_hanging() {
        let full_len = 3 * 1024 * 1024u64;
        let shrink_to = 1024 * 1024u64; // a whole number of 64 KiB pages.
        let data: Vec<u8> = (0..full_len).map(|i| (i % 253) as u8).collect();
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 256 * 1024,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 64 * 1024,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };

        for mode in [ViewMode::Hex, ViewMode::Text] {
            let data = data.clone();
            let limits = limits.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut left = FileSource::new(
                    Box::new(ShrinkAfterReads {
                        data: data.clone(),
                        shrink_to,
                        full_reads_left: 4,
                        shrunk: false,
                        pos: 0,
                    }),
                    full_len,
                );
                let mut right = FileSource::new(
                    Box::new(ShrinkAfterReads {
                        data,
                        shrink_to,
                        full_reads_left: 4,
                        shrunk: false,
                        pos: 0,
                    }),
                    full_len,
                );
                let cancel = AtomicBool::new(false);
                let mut events = Vec::new();
                let result = run(&mut left, &mut right, mode, &limits, &cancel, &mut |e| {
                    events.push(e)
                });
                let _ = tx.send(result.map(|()| events));
            });
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok(events)) => {
                    assert!(
                        events.iter().any(|e| matches!(e, DiffEvent::Done)),
                        "mode {mode:?}: must actually finish with Done, not just emit \
                         Approximate/Progress forever"
                    );
                    let mut left_pos = 0u64;
                    let mut right_pos = 0u64;
                    for region in raw_regions(&events) {
                        assert!(
                            region.left.start == left_pos && region.right.start == right_pos,
                            "mode {mode:?}: region {region:?} does not connect to \
                             ({left_pos}, {right_pos}) - a gap or an overlap"
                        );
                        left_pos = region.left.end;
                        right_pos = region.right.end;
                    }
                }
                Ok(Err(e)) => panic!("mode {mode:?}: run returned an error: {e}"),
                Err(_) => panic!(
                    "mode {mode:?}: did not finish within 10s - the shrink-mid-compare hang has \
                     regressed"
                ),
            }
        }
    }

    /// MAJOR (T153 code review round 3), precise version: a direct test of
    /// `run_middle_hex`/`run_middle_text`'s own per-iteration clamping,
    /// without relying on `find_prefix`/`find_suffix`'s own scans to
    /// happen to discover a shrink first (which the test just above showed
    /// they often do, for a *pure* shrink with no other difference - this
    /// pins down the middle phase's own fix in isolation instead). Builds
    /// each `FileSource` with a `len` far larger than what the underlying
    /// reader actually has - exactly the shape of a `suffix_start` that
    /// was computed before a shrink happened and is now stale - and a
    /// small window, so several real windows commit normally first before
    /// the loop runs into the "file" ending far short of where it was told
    /// `suffix_start` would be.
    #[test]
    fn run_middle_clamps_a_stale_suffix_instead_of_hanging() {
        let real_len = 1000u64;
        let declared_len = 1_000_000u64;
        let data = vec![7u8; real_len as usize];

        // Hex.
        {
            let data = data.clone();
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 64,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines: 4,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut left = FileSource::new(Box::new(Cursor::new(data.clone())), declared_len);
                let mut right = FileSource::new(Box::new(Cursor::new(data)), declared_len);
                let cancel = AtomicBool::new(false);
                let mut events = Vec::new();
                let outcome = run_middle_hex(
                    &mut left,
                    &mut right,
                    &limits,
                    (0, 0),
                    (declared_len, declared_len),
                    &cancel,
                    &mut |e| events.push(e),
                );
                // `run_middle_hex` now hands its own trailing `pending`
                // back unflushed (T153 round 5 MINOR fix - see
                // `PendingTail`'s own doc comment) rather than flushing it
                // itself, so a direct caller testing it in isolation (as
                // this test does, bypassing `run`'s own `emit_final_suffix`
                // hand-off) must flush it the same way `run` would.
                let result = outcome.map(|o| match o {
                    MiddleOutcome::Completed {
                        pending: PendingTail::Hex(mut p),
                        ..
                    } => {
                        let mut differences = 0usize;
                        flush_hex_pending(&mut p, &mut differences, &mut |e| events.push(e));
                        true
                    }
                    _ => false,
                });
                let _ =
                    tx.send(result.map(|completed| (completed, events, left.len(), right.len())));
            });
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok((completed, events, left_len, right_len))) => {
                    assert!(completed, "Hex: must complete, not cancel or hit the cap");
                    assert_eq!(
                        left_len, real_len,
                        "Hex: FileSource's own len must converge"
                    );
                    assert_eq!(right_len, real_len);
                    let mut left_pos = 0u64;
                    let mut right_pos = 0u64;
                    for region in raw_regions(&events) {
                        assert!(
                            region.left.start == left_pos && region.right.start == right_pos,
                            "Hex: region {region:?} does not connect to ({left_pos}, {right_pos})"
                        );
                        left_pos = region.left.end;
                        right_pos = region.right.end;
                    }
                    assert_eq!(
                        left_pos, real_len,
                        "Hex: must tile all the way to the real end"
                    );
                    assert_eq!(right_pos, real_len);
                }
                Ok(Err(e)) => panic!("Hex: run_middle_hex returned an error: {e}"),
                Err(_) => panic!(
                    "Hex: did not finish within 10s - a stale suffix_start hangs run_middle_hex"
                ),
            }
        }

        // Text.
        {
            let data = data.clone();
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines: 4,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut left = FileSource::new(Box::new(Cursor::new(data.clone())), declared_len);
                let mut right = FileSource::new(Box::new(Cursor::new(data)), declared_len);
                let cancel = AtomicBool::new(false);
                let mut events = Vec::new();
                let outcome = run_middle_text(
                    &mut left,
                    &mut right,
                    &limits,
                    (0, 0),
                    (declared_len, declared_len),
                    &cancel,
                    &mut |e| events.push(e),
                );
                // Same reason as the Hex case just above: flush the
                // trailing `pending` `run_middle_text` now hands back open.
                let result = outcome.map(|o| match o {
                    MiddleOutcome::Completed {
                        pending: PendingTail::Text(mut p),
                        ..
                    } => {
                        let mut differences = 0usize;
                        flush_text_pending(&mut p, &mut differences, &mut |e| events.push(e));
                        true
                    }
                    _ => false,
                });
                let _ =
                    tx.send(result.map(|completed| (completed, events, left.len(), right.len())));
            });
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok((completed, events, left_len, right_len))) => {
                    assert!(completed, "Text: must complete, not cancel or hit the cap");
                    assert_eq!(
                        left_len, real_len,
                        "Text: FileSource's own len must converge"
                    );
                    assert_eq!(right_len, real_len);
                    let mut left_pos = 0u64;
                    let mut right_pos = 0u64;
                    for region in raw_regions(&events) {
                        assert!(
                            region.left.start == left_pos && region.right.start == right_pos,
                            "Text: region {region:?} does not connect to ({left_pos}, {right_pos})"
                        );
                        left_pos = region.left.end;
                        right_pos = region.right.end;
                    }
                    assert_eq!(
                        left_pos, real_len,
                        "Text: must tile all the way to the real end"
                    );
                    assert_eq!(right_pos, real_len);
                }
                Ok(Err(e)) => panic!("Text: run_middle_text returned an error: {e}"),
                Err(_) => panic!(
                    "Text: did not finish within 10s - a stale suffix_start hangs run_middle_text"
                ),
            }
        }
    }

    /// MAJOR (T153 code review round 5, finding 2 - the panic): a cursor
    /// that has already been folded into `pending` must never move
    /// backward, or `region_weight`'s own subtraction overflows (debug) /
    /// wraps to a garbage `total_weight` (release) the moment that
    /// corrupted `pending` is eventually flushed. The round-4 fix's own
    /// `left_pos = left_pos.min(suffix_left)` / `right_pos =
    /// right_pos.min(suffix_right)` clamp (removed this round) was exactly
    /// this bug: once a shrink pulled `suffix_right` down below a
    /// `right_pos` that several already-committed windows' worth of
    /// `pending` had already advanced past, that same clamp fed the
    /// smaller, backward-moved `right_pos` straight into the next
    /// `extend_hex_pending` call, silently rewinding `pending`'s own end
    /// behind its already-fixed start.
    ///
    /// Fully dissimilar content on both sides (so every window fails to
    /// resync and backoff - `resync_bytes` is deliberately small - keeps
    /// `pending` open across several windows instead of flushing it as a
    /// fresh `Diff` on every one) means real data is already committed
    /// into `pending` well before `right`'s own shrink (to 50,000 bytes,
    /// on its 4th underlying read: pages 0-2 served in full, each one
    /// covering several 16 KiB windows) is ever discovered.
    #[test]
    fn a_shrink_after_pending_is_already_open_does_not_reverse_its_range() {
        let full_len = 400_000u64;
        let shrink_to = 50_000u64;
        let left_data: Vec<u8> = (0..full_len).map(|i| (i % 253) as u8).collect();
        let right_data: Vec<u8> = (0..full_len).map(|i| ((i * 37 + 11) % 251) as u8).collect();
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 16 * 1024,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut left = source_of(&left_data);
            let mut right = FileSource::new(
                Box::new(ShrinkAfterReads {
                    data: right_data,
                    shrink_to,
                    full_reads_left: 3,
                    shrunk: false,
                    pos: 0,
                }),
                full_len,
            );
            let cancel = AtomicBool::new(false);
            let mut events = Vec::new();
            let outcome = run_middle_hex(
                &mut left,
                &mut right,
                &limits,
                (0, 0),
                (full_len, full_len),
                &cancel,
                &mut |e| events.push(e),
            );
            let result = outcome.map(|o| match o {
                MiddleOutcome::Completed {
                    left_pos,
                    right_pos,
                    pending: PendingTail::Hex(mut p),
                } => {
                    let mut differences = 0usize;
                    flush_hex_pending(&mut p, &mut differences, &mut |e| events.push(e));
                    Some((left_pos, right_pos))
                }
                _ => None,
            });
            let _ = tx.send(result.map(|final_pos| (final_pos, events)));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok((final_pos, events))) => {
                let (final_left_pos, final_right_pos) =
                    final_pos.expect("must complete, not cancel or hit the cap");
                // The real assertion: building an `Alignment` from these
                // events - which calls `region_weight` on every one of
                // them - must not panic (the very bug this finding is
                // about), and the raw stream must still tile with no gap
                // or overlap, all the way to whatever position
                // `run_middle_hex` itself reports as final - not
                // necessarily each side's *current* `len()`, since a
                // cursor that has already advanced past data a real read
                // once confirmed is allowed to end up ahead of a length
                // that has since shrunk further (the same "never move
                // backward" rule, applied to this test's own expectation
                // too - `run`'s own `emit_final_suffix` hand-off is what
                // reconciles this gap afterward, covered by its own tests).
                let mut alignment = Alignment::new();
                let mut left_pos = 0u64;
                let mut right_pos = 0u64;
                for region in raw_regions(&events) {
                    assert!(
                        region.left.start == left_pos && region.right.start == right_pos,
                        "region {region:?} does not connect to ({left_pos}, {right_pos})"
                    );
                    left_pos = region.left.end;
                    right_pos = region.right.end;
                    alignment.push(region);
                }
                assert_eq!(
                    left_pos, final_left_pos,
                    "must tile exactly to the reported left_pos"
                );
                assert_eq!(
                    right_pos, final_right_pos,
                    "must tile exactly to the reported right_pos"
                );
            }
            Ok(Err(e)) => panic!("run_middle_hex returned an error: {e}"),
            Err(_) => panic!("did not finish within 10s"),
        }
    }

    /// MAJOR (T153 code review round 4), precise version: a direct test of
    /// `count_lines_between`'s own fix for a shrink discovered *during* its
    /// own scan (not just before it starts, which the previous round's
    /// `run_middle_clamps_a_stale_suffix_instead_of_hanging` already
    /// covers) - `text::line_at` at or past the source's real end returns
    /// `next == pos` (no progress), so a loop that only checked `pos < end`
    /// against the original, now-stale `end` would spin forever, pushing a
    /// mark and incrementing `count` every 64th pass the whole time.
    /// Mirrors the reviewer's own repro shape: `end` (2,088,892) far past
    /// where the source actually shrinks to (327,780) partway through.
    #[test]
    fn count_lines_between_handles_a_mid_scan_shrink_instead_of_hanging() {
        let full_len = 2_088_892u64;
        let shrink_to = 327_780u64;
        let mut data = Vec::with_capacity(full_len as usize);
        while (data.len() as u64) < full_len {
            data.extend_from_slice(b"line\n");
        }
        data.truncate(full_len as usize);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut source = FileSource::new(
                Box::new(ShrinkAfterReads {
                    data,
                    shrink_to,
                    full_reads_left: 2,
                    shrunk: false,
                    pos: 0,
                }),
                full_len,
            );
            let cancel = AtomicBool::new(false);
            let result = count_lines_between(&mut source, 0, 0, full_len, &cancel);
            let _ = tx.send(result.map(|r| match r {
                Scan::Done((_, _, reached)) => Some(reached),
                Scan::Cancelled => None,
            }));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(Some(reached))) => {
                assert!(
                    reached <= shrink_to,
                    "must not claim to have reached past the real shrunk end: {reached} > {shrink_to}"
                );
            }
            Ok(Ok(None)) => panic!("unexpected Cancelled"),
            Ok(Err(e)) => panic!("count_lines_between returned an error: {e}"),
            Err(_) => {
                panic!("count_lines_between did not finish within 10s - a mid-scan shrink hangs it")
            }
        }
    }

    /// MAJOR (T153 round 6 CHANGES_REQUESTED): `count_lines_between` used
    /// to check "is this a mark boundary" *before* confirming a real line
    /// actually exists at `pos` - so if the very next `text::line_at` call
    /// turns out to make no progress at all (at or past the source's real
    /// end), a mark for that position was already pushed, even though no
    /// line was ever counted there (`count` stays `0`, but `marks` is
    /// non-empty). Found via the fuzz harness's own `StaleEndReader`
    /// variant: a source whose `len()` never corrects down means this
    /// exact "about to add a mark, then discover there's nothing there"
    /// case is hit deterministically and repeatably, not just as a rare
    /// coincidence. `start_count = 0` here makes the very first position
    /// checked (`count == 0`, trivially a multiple of 64) land exactly on
    /// `readable_to` - where `StaleEndReader` has nothing left to give,
    /// even though its own stale `len()` (unlike a real shrink) never
    /// says so.
    #[test]
    fn count_lines_between_never_marks_a_line_that_does_not_exist() {
        let full_len = 10_000u64;
        let readable_to = 5_000u64;
        let data: Vec<u8> = (0..full_len)
            .map(|i| if i % 10 == 9 { b'\n' } else { b'x' })
            .collect();
        let mut source = FileSource::new(
            Box::new(StaleEndReader {
                data,
                readable_to,
                pos: 0,
            }),
            full_len,
        );
        let cancel = AtomicBool::new(false);
        let (lines, marks, reached) = match count_lines_between(
            &mut source,
            0,
            readable_to,
            full_len,
            &cancel,
        )
        .expect("ok")
        {
            Scan::Done(v) => v,
            Scan::Cancelled => panic!("unexpected cancel"),
        };
        assert_eq!(lines, 0, "nothing exists past readable_to to count");
        assert_eq!(
            reached, readable_to,
            "must not claim to have reached anywhere past where it actually started"
        );
        assert!(
            marks.is_empty(),
            "must never mark a line that was never actually counted: {marks:?}"
        );
    }

    /// MAJOR (T153 code review round 4), precise version: the same fix,
    /// for `read_text_units` this time (the other callee the reviewer
    /// named as having this exact pattern).
    #[test]
    fn read_text_units_handles_a_mid_scan_shrink_instead_of_hanging() {
        let full_len = 2_088_892u64;
        let shrink_to = 327_780u64;
        let mut data = Vec::with_capacity(full_len as usize);
        while (data.len() as u64) < full_len {
            data.extend_from_slice(b"line\n");
        }
        data.truncate(full_len as usize);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut source = FileSource::new(
                Box::new(ShrinkAfterReads {
                    data,
                    shrink_to,
                    full_reads_left: 2,
                    shrunk: false,
                    pos: 0,
                }),
                full_len,
            );
            // `max_count` far bigger than how many lines could possibly
            // exist even in the unshrunk file, so the only thing that can
            // stop this loop is running out of source, not the count cap.
            let result = read_text_units(&mut source, 0, full_len, usize::MAX);
            let _ = tx.send(result.map(|units| units.last().map(|u| u.next)));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(reached)) => {
                let reached = reached.unwrap_or(0);
                assert!(
                    reached <= shrink_to,
                    "must not claim to have reached past the real shrunk end: {reached} > {shrink_to}"
                );
            }
            Ok(Err(e)) => panic!("read_text_units returned an error: {e}"),
            Err(_) => {
                panic!("read_text_units did not finish within 10s - a mid-scan shrink hangs it")
            }
        }
    }

    /// MAJOR (T153 code review round 4): the reviewer's own second repro -
    /// both sides shrink, at different points, found first in
    /// `read_text_units` and then in `count_lines_between` on the same
    /// run. A real end-to-end `run()` exercising the whole pipeline with
    /// both failure points live at once, not just one callee in isolation.
    #[test]
    fn a_file_that_shrinks_twice_on_both_sides_finishes_instead_of_hanging() {
        let full_len = 2_088_892u64;
        let left_shrink_to = 327_780u64;
        let right_shrink_to = 500_000u64;
        let mut left_data = Vec::with_capacity(full_len as usize);
        while (left_data.len() as u64) < full_len {
            left_data.extend_from_slice(b"left-line\n");
        }
        left_data.truncate(full_len as usize);
        let mut right_data = Vec::with_capacity(full_len as usize);
        while (right_data.len() as u64) < full_len {
            right_data.extend_from_slice(b"right-line\n");
        }
        right_data.truncate(full_len as usize);

        let limits = Limits {
            text_window_lines: 8,
            hex_window_bytes: 256 * 1024,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 64 * 1024,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut left = FileSource::new(
                Box::new(ShrinkAfterReads {
                    data: left_data,
                    shrink_to: left_shrink_to,
                    full_reads_left: 2,
                    shrunk: false,
                    pos: 0,
                }),
                full_len,
            );
            let mut right = FileSource::new(
                Box::new(ShrinkAfterReads {
                    data: right_data,
                    shrink_to: right_shrink_to,
                    full_reads_left: 3,
                    shrunk: false,
                    pos: 0,
                }),
                full_len,
            );
            let cancel = AtomicBool::new(false);
            let mut events = Vec::new();
            let result = run(
                &mut left,
                &mut right,
                ViewMode::Text,
                &limits,
                &cancel,
                &mut |e| events.push(e),
            );
            let _ = tx.send(result.map(|()| events));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(events)) => {
                assert!(
                    events.iter().any(|e| matches!(e, DiffEvent::Done)),
                    "must actually finish with Done, not hang"
                );
                let mut left_pos = 0u64;
                let mut right_pos = 0u64;
                for region in raw_regions(&events) {
                    assert!(
                        region.left.start == left_pos && region.right.start == right_pos,
                        "region {region:?} does not connect to ({left_pos}, {right_pos})"
                    );
                    left_pos = region.left.end;
                    right_pos = region.right.end;
                }
            }
            Ok(Err(e)) => panic!("run returned an error: {e}"),
            Err(_) => panic!(
                "did not finish within 10s - shrinking on both sides at different points hangs"
            ),
        }
    }

    /// Builds a `(left_data, right_data)` pair for the shrink-during-
    /// suffix-scan tests below, deliberately periodic with a period equal
    /// to `shrink_gap` (the number of bytes `right` is about to lose) -
    /// `left_data[x] == left_data[x + shrink_gap]` for every valid `x`. A
    /// non-periodic (or `i % 97`-style) fixture would not actually
    /// distinguish the fix from its absence: with `right`'s own short read
    /// landing at a *different* offset than `left`'s full one, comparing
    /// `[lb, rb]` reversed (the old, buggy behaviour) happens to diverge
    /// immediately anyway unless the two windows are this kind of
    /// genuinely self-similar, in which case the old code would instead
    /// find a long run of spurious matches and wrongly advance `k`.
    fn periodic_shrink_test_data(full_len: u64, shrink_gap: u64) -> (Vec<u8>, Vec<u8>) {
        let period: Vec<u8> = (0..shrink_gap).map(|i| (i % 256) as u8).collect();
        let mut left_data: Vec<u8> = (0..full_len)
            .map(|i| period[(i % shrink_gap) as usize])
            .collect();
        let right_data = left_data.clone();
        left_data[0] = left_data[0].wrapping_add(1); // forces prefix_end to 0.
        (left_data, right_data)
    }

    /// MAJOR (T153 code review round 4, superseded by round 5's
    /// architectural fix - see the updated assertion below): a direct test
    /// of `find_suffix`'s own handling of a shrink discovered *during its
    /// own scan* - the reviewer's repro shape, "right shrinks by 1000 bytes
    /// on its first suffix read". `right`'s `ShrinkAfterReads` is tuned
    /// (`full_reads_left: 1`) so its one prefix-scan read (content differs
    /// at byte 0, so `find_prefix` only ever needs one chunk from each
    /// side) is served in full, and the shrink only takes effect from
    /// `find_suffix`'s own first read onward.
    #[test]
    fn find_suffix_handles_a_shrink_during_its_own_scan() {
        let full_len = 600_000u64;
        let shrink_gap = 1000u64;
        let shrink_to = full_len - shrink_gap;
        let (left_data, right_data) = periodic_shrink_test_data(full_len, shrink_gap);

        let mut left = source_of(&left_data);
        let mut right = FileSource::new(
            Box::new(ShrinkAfterReads {
                data: right_data,
                shrink_to,
                full_reads_left: 1,
                shrunk: false,
                pos: 0,
            }),
            full_len,
        );
        let cancel = AtomicBool::new(false);

        // `find_prefix` first, exactly as `run` would, so `right`'s single
        // "full" read is spent exactly where the reviewer's repro spends
        // it - then `find_suffix`, whose own first read is the one that
        // discovers the shrink.
        let mut events = Vec::new();
        let prefix_end = find_prefix(&mut left, &mut right, ViewMode::Hex, &cancel, &mut |e| {
            events.push(e)
        })
        .expect("ok")
        .expect("not cancelled");
        assert_eq!(prefix_end, (0, 0));

        let suffix_start = find_suffix(&mut left, &mut right, ViewMode::Hex, prefix_end, &cancel)
            .expect("ok")
            .expect("not cancelled");
        // T153 round 5 architectural fix: round 4's own fix just stopped
        // extending `k` the moment a shrink was discovered, reporting an
        // *empty* suffix (`(full_len, shrink_to)`) here even though - by
        // this fixture's own periodic construction (`shrink_gap` =
        // `shrink_gap`, so `left[x] == left[x + shrink_gap]` for every
        // valid `x`, and `right` is `left` itself, truncated) -
        // `left[shrink_gap..full_len)` is *genuinely, exactly* equal to
        // `right[0..shrink_to)`, byte for byte: a real, confirmable
        // identical suffix that round 4's own conservative "just stop"
        // fix missed entirely. Round 5 restarts the whole backward scan
        // with fresh lengths instead of trusting a stale `k`, which lets
        // it find this genuine match: `(shrink_gap, 0)`, not an empty
        // suffix - exact, not just bounded, since a restart-based fix that
        // merely avoided the round-4 MAJOR without actually recovering the
        // real suffix would also pass a looser check.
        assert_eq!(
            suffix_start,
            (shrink_gap, 0),
            "a shrink discovered during find_suffix's own scan must restart with fresh \
             lengths and find the real, fully-confirmed suffix - not just stop short with \
             a stale k, nor extend a stale k using a bogus reversed comparison"
        );
    }

    /// MAJOR (T153 code review round 5, finding 1): the precise repro the
    /// reviewer's own fuzz harness found that the round-4 fix (and the test
    /// just above, which only covers a shrink on `find_suffix`'s *first*
    /// read) could not catch: 10 pages of periodic data, with `right`'s
    /// shrink only taking effect on its *third* underlying read, after two
    /// whole chunks have already matched legitimately (under the stale,
    /// pre-shrink length) and been folded into `k`. The round-4 fix would
    /// stop extending `k` the moment the third chunk came back short, but
    /// then combine that already-stale `k = 131072` with the newly-
    /// corrected `right_len` anyway, reporting a suffix whose two sides are
    /// not even the same length (never mind content) - exactly
    /// `emit_final_suffix`'s own fast path would need to trust blindly.
    /// The round 5 fix restarts the whole scan instead, discarding that
    /// stale `k` and finding the real, fully self-consistent suffix.
    #[test]
    fn find_suffix_restarts_when_a_shrink_is_discovered_after_two_already_matched_chunks() {
        let full_len = 10 * PAGE_SIZE as u64; // 655,360: "10 pages".
        let shrink_gap = 155_360u64; // > 2 * PAGE_SIZE, so two whole 64 KiB
                                     // chunks (the scan's first two) sit
                                     // entirely in the removed tail and can
                                     // be served "full" (fictionally, from
                                     // the still-intact backing `Vec`)
                                     // before the third chunk's own read is
                                     // the first to actually come up short.
        let shrink_to = full_len - shrink_gap;
        let (left_data, right_data) = periodic_shrink_test_data(full_len, shrink_gap);

        let mut left = source_of(&left_data);
        let mut right = FileSource::new(
            Box::new(ShrinkAfterReads {
                data: right_data,
                shrink_to,
                // Two full reads (the scan's first two chunks) before the
                // third one is the first to see the shrink - not the
                // first read, unlike the test just above.
                full_reads_left: 2,
                shrunk: false,
                pos: 0,
            }),
            full_len,
        );
        let cancel = AtomicBool::new(false);
        // `find_prefix` is skipped (content differs only at byte 0, which
        // only `find_suffix`'s own scan here needs to know about) so every
        // one of `right`'s own reads is accounted for precisely by
        // `full_reads_left` alone, with nothing spent on a prefix scan
        // first.
        let prefix_end = (0u64, 0u64);

        let suffix_start = find_suffix(&mut left, &mut right, ViewMode::Hex, prefix_end, &cancel)
            .expect("ok")
            .expect("not cancelled");
        // Exact, for the same reason as the test above: `left[shrink_gap..
        // full_len)` is genuinely, exactly equal to `right[0..shrink_to)`
        // by this fixture's own periodic construction, regardless of
        // which underlying read happened to be the one that first revealed
        // the shrink.
        assert_eq!(
            suffix_start,
            (shrink_gap, 0),
            "a shrink discovered on the third read (after two chunks already matched under \
             the stale length) must still restart and find the real suffix, not combine a \
             stale k with the freshly-corrected length"
        );
    }

    /// MAJOR (T153 code review round 4): the reviewer's own end-to-end
    /// check - every emitted `Equal`'s two sides must have the same length
    /// AND the same content, even when a shrink happens during the suffix
    /// scan itself. A single, large-enough `hex_window_bytes` keeps the
    /// middle phase to one window, so this stays fast.
    #[test]
    fn a_shrink_during_the_suffix_scan_never_produces_a_mismatched_equal() {
        let full_len = 600_000u64;
        let shrink_to = full_len - 1000;
        let (left_data, right_data) = periodic_shrink_test_data(full_len, 1000);

        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: full_len as usize + 1,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 64 * 1024,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };

        let mut left = source_of(&left_data);
        let mut right = FileSource::new(
            Box::new(ShrinkAfterReads {
                data: right_data,
                shrink_to,
                full_reads_left: 1,
                shrunk: false,
                pos: 0,
            }),
            full_len,
        );
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        run(
            &mut left,
            &mut right,
            ViewMode::Hex,
            &limits,
            &cancel,
            &mut |e| events.push(e),
        )
        .expect("run");
        assert!(events.iter().any(|e| matches!(e, DiffEvent::Done)));

        for region in raw_regions(&events) {
            if matches!(region.kind, RegionKind::Equal) {
                let left_len = region.left.end - region.left.start;
                let right_len = region.right.end - region.right.start;
                assert_eq!(
                    left_len, right_len,
                    "Equal region {region:?} has mismatched side lengths"
                );
                let lb = left
                    .read(region.left.start, left_len as usize)
                    .expect("read");
                let rb = right
                    .read(region.right.start, right_len as usize)
                    .expect("read");
                assert_eq!(lb, rb, "Equal region {region:?} has mismatched content");
            }
        }
    }

    /// MINOR (T153 code review round 5, findings 3 and 5): `emit_final_suffix`
    /// must *extend* the middle phase's own still-open `pending` - not
    /// ignore it and sink a second, separate `Diff` right after it (which
    /// `run_middle_text`'s own round-4 behaviour of flushing `pending`
    /// itself, before handing off, would otherwise produce: two adjacent
    /// `Diff`s in the raw stream) - and the line count it continues from
    /// must be `pending`'s own running count, not restarted from line 0
    /// (which would place marks at the wrong boundary and, worse, miss the
    /// one that should have been there). `pending` already has 100 lines
    /// on the left (so the next mark lands at local line 28, i.e. absolute
    /// line 128) and 90 on the right (so the next mark - at local line 38 -
    /// falls past this call's own 30 right-side lines and never appears);
    /// `left`'s and `right`'s own real content past `pending`'s end is
    /// made to mismatch deliberately (`"L\n"` vs `"R\n"`), to land on
    /// exactly the branch both findings are about.
    #[test]
    fn emit_final_suffix_extends_pending_and_continues_its_running_line_count() {
        let mut left_data = vec![b'x'; 1000];
        left_data.extend(b"L\n".repeat(40));
        let left_len = left_data.len() as u64;
        let final_left_pos = 1000u64;

        let mut right_data = vec![b'x'; 800];
        right_data.extend(b"R\n".repeat(30));
        let right_len = right_data.len() as u64;
        let final_right_pos = 800u64;

        let mut left = source_of(&left_data);
        let mut right = source_of(&right_data);
        let cancel = AtomicBool::new(false);

        let pending = PendingTail::Text(Some(PendingDiffText {
            left_start: 0,
            right_start: 0,
            left_end: final_left_pos,
            right_end: final_right_pos,
            left_lines: 100,
            right_lines: 90,
            left_marks: Vec::new(),
            right_marks: Vec::new(),
        }));

        let mut differences = 0usize;
        let mut events = Vec::new();
        let ok = emit_final_suffix(
            &mut left,
            &mut right,
            final_left_pos,
            final_right_pos,
            left_len,
            right_len,
            pending,
            &mut differences,
            &cancel,
            &mut |e| events.push(e),
        )
        .expect("ok");
        assert!(ok, "must not report cancelled");

        let regions = raw_regions(&events);
        assert_eq!(
            regions.len(),
            1,
            "must extend the existing pending Diff into exactly one Region, not a second \
             separate one: {regions:?}"
        );
        assert_eq!(differences, 1, "must count as exactly one difference");
        match &regions[0].kind {
            RegionKind::Diff {
                left_lines,
                right_lines,
                left_marks,
                right_marks,
            } => {
                assert_eq!(*left_lines, 140, "100 already pending + 40 new");
                assert_eq!(*right_lines, 120, "90 already pending + 30 new");
                assert_eq!(
                    left_marks,
                    &vec![1000 + 28 * 2],
                    "the mark must land at local line 28 (continuing from the pending \
                     100, not restarted from 0 - which would wrongly mark local line 0)"
                );
                assert!(
                    right_marks.is_empty(),
                    "continuing from 90, the next mark (local line 38) falls past this \
                     call's own 30 lines - restarting from 0 would wrongly produce one \
                     at local line 0 instead"
                );
            }
            other => panic!("expected a Diff region, got {other:?}"),
        }
    }

    /// MAJOR (T153 round 6 CHANGES_REQUESTED): a second, distinct instance
    /// of the same "two adjacent `Diff`s" bug class the round-5 fix above
    /// was already about, found this round by the fuzz harness once the
    /// `StaleEndReader` variant was added - `emit_final_suffix_text`
    /// itself still had its own copy: when the two remaining lengths
    /// differ and the *shorter* side has nothing left at all (`common ==
    /// 0`, so there is no `Equal` to separate anything), it used to flush
    /// the already-open `pending` unconditionally before computing the
    /// longer side's own leftover, which then opened and flushed a
    /// *second*, separate `Diff` right after it - two adjacent `Diff`s
    /// with nothing between them. `pending` already has 20 lines on the
    /// left (90..110, 90 right) with nothing left over on the right at
    /// all (`right_remaining == 0`), so `common == 0` here and the left
    /// leftover (64 more lines) must fold into the *same* accumulator.
    #[test]
    fn emit_final_suffix_merges_a_common_zero_leftover_into_the_open_pending() {
        let mut left_data = vec![b'x'; 110];
        left_data.extend(b"y\n".repeat(64));
        let left_len = left_data.len() as u64;
        let final_left_pos = 110u64;

        let right_data = vec![b'x'; 90];
        let right_len = right_data.len() as u64;
        let final_right_pos = 90u64; // right_remaining == 0.

        let mut left = source_of(&left_data);
        let mut right = source_of(&right_data);
        let cancel = AtomicBool::new(false);

        let pending = PendingTail::Text(Some(PendingDiffText {
            left_start: 0,
            right_start: 0,
            left_end: final_left_pos,
            right_end: final_right_pos,
            left_lines: 20,
            right_lines: 15,
            left_marks: Vec::new(),
            right_marks: Vec::new(),
        }));

        let mut differences = 0usize;
        let mut events = Vec::new();
        let ok = emit_final_suffix(
            &mut left,
            &mut right,
            final_left_pos,
            final_right_pos,
            left_len,
            right_len,
            pending,
            &mut differences,
            &cancel,
            &mut |e| events.push(e),
        )
        .expect("ok");
        assert!(ok);

        let regions = raw_regions(&events);
        assert_eq!(
            regions.len(),
            1,
            "a common-zero leftover must merge into the one already-open pending Diff, \
             not a second separate one: {regions:?}"
        );
        assert_eq!(differences, 1);
        match &regions[0].kind {
            RegionKind::Diff {
                left_lines,
                right_lines,
                ..
            } => {
                assert_eq!(*left_lines, 20 + 64);
                assert_eq!(*right_lines, 15);
            }
            other => panic!("expected a Diff region, got {other:?}"),
        }
    }

    /// The Hex counterpart of
    /// `emit_final_suffix_merges_a_common_zero_leftover_into_the_open_pending`,
    /// since `emit_final_suffix_hex` has the identical shape and needed
    /// the identical fix.
    #[test]
    fn emit_final_suffix_hex_merges_a_common_zero_leftover_into_the_open_pending() {
        let left_data = vec![b'x'; 174]; // 110 + 64 leftover bytes.
        let left_len = left_data.len() as u64;
        let final_left_pos = 110u64;

        let right_data = vec![b'x'; 90];
        let right_len = right_data.len() as u64;
        let final_right_pos = 90u64; // right_remaining == 0.

        let mut left = source_of(&left_data);
        let mut right = source_of(&right_data);
        let cancel = AtomicBool::new(false);

        let pending = PendingTail::Hex(Some(PendingDiffHex {
            left_start: 0,
            right_start: 0,
            left_end: final_left_pos,
            right_end: final_right_pos,
        }));

        let mut differences = 0usize;
        let mut events = Vec::new();
        let ok = emit_final_suffix(
            &mut left,
            &mut right,
            final_left_pos,
            final_right_pos,
            left_len,
            right_len,
            pending,
            &mut differences,
            &cancel,
            &mut |e| events.push(e),
        )
        .expect("ok");
        assert!(ok);

        let regions = raw_regions(&events);
        assert_eq!(
            regions.len(),
            1,
            "a common-zero leftover must merge into the one already-open pending Diff, \
             not a second separate one: {regions:?}"
        );
        assert_eq!(differences, 1);
        assert_eq!(regions[0].left, 0..left_len);
        assert_eq!(regions[0].right, 0..right_len);
    }

    /// MAJOR (T153 code review round 2): the resync backoff must kick in
    /// for two files with no near match anywhere, keeping total bytes read
    /// close to a small constant multiple of the file size - not the
    /// `~2 * resync_bytes / hex_window_bytes` amplification (hundreds of
    /// times the file size at F37.8's own default `Limits`) a resync
    /// attempted on every single window would cost.
    #[test]
    fn backoff_bounds_total_reads_for_totally_dissimilar_files() {
        struct CountingReader<R> {
            inner: R,
            bytes: std::rc::Rc<std::cell::Cell<u64>>,
        }
        impl<R: io::Read> io::Read for CountingReader<R> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.bytes.set(self.bytes.get() + n as u64);
                Ok(n)
            }
        }
        impl<R: io::Seek> io::Seek for CountingReader<R> {
            fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        // `resync_bytes` below is deliberately bigger than `FileSource`'s
        // own 1 MiB page cache (16 x 64 KiB), so a repeated resync scan over
        // overlapping ground cannot be served from that cache alone - it
        // must really cost fresh underlying reads each time, the same as it
        // would against a real file.
        let len = 2 * 1024 * 1024u64;
        // Disjoint byte ranges (0-127 vs 128-255): no anchor from either
        // side can ever be found in the other, so every resync attempt
        // that is not backed off genuinely scans its full range.
        let left_bytes: Vec<u8> = (0..len).map(|i| (i % 128) as u8).collect();
        let right_bytes: Vec<u8> = (0..len).map(|i| 128 + (i % 128) as u8).collect();
        let left_reads = std::rc::Rc::new(std::cell::Cell::new(0u64));
        let right_reads = std::rc::Rc::new(std::cell::Cell::new(0u64));
        let mut left = FileSource::new(
            Box::new(CountingReader {
                inner: Cursor::new(left_bytes),
                bytes: left_reads.clone(),
            }),
            len,
        );
        let mut right = FileSource::new(
            Box::new(CountingReader {
                inner: Cursor::new(right_bytes),
                bytes: right_reads.clone(),
            }),
            len,
        );

        // A short deadline, not F37.8's own 250 ms: every window here is
        // maximally dissimilar, which `Algorithm::RawMyers` (correctly,
        // per Q182's own accepted trade-off) can spend its *entire*
        // deadline on - this test is about resync's own read amplification,
        // not that cost, so it keeps the per-window Myers budget small.
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 16 * 1024,
            deadline: Duration::from_millis(5),
            short_deadline: Duration::from_millis(2),
            resync_lines: 1_000_000,
            resync_bytes: 2 * 1024 * 1024,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        run(
            &mut left,
            &mut right,
            ViewMode::Hex,
            &limits,
            &cancel,
            &mut |e| events.push(e),
        )
        .expect("run");
        assert!(events.iter().any(|e| matches!(e, DiffEvent::Approximate)));

        // Without backoff, a resync attempted on every window would read on
        // the order of `2 * resync_bytes / hex_window_bytes` times the file
        // (4096x at these limits). With it, only the first 3 windows' worth
        // of failed resyncs cost a full scan each - total reads stay within
        // a small constant multiple of the file size.
        let budget = 20 * len;
        assert!(
            left_reads.get() <= budget,
            "left reads {} exceeded budget {budget} - backoff is not bounding resync cost",
            left_reads.get()
        );
        assert!(
            right_reads.get() <= budget,
            "right reads {} exceeded budget {budget} - backoff is not bounding resync cost",
            right_reads.get()
        );
    }

    /// Builds `(left, right)` where `right` is `left` with `insert_len`
    /// bytes inserted at `insert_at`, *and* right's own very last byte is
    /// then changed too - so the global backward (suffix) scan never
    /// reaches all the way back past the insertion on its own (it stops at
    /// that last-byte mismatch first), forcing the insertion itself to be
    /// found by the windowed middle phase's own resync rather than by the
    /// prefix/suffix shortcut alone. Varied (non-repeating) content, so an
    /// anchor is never degenerate and a window's own trailing equal run
    /// never accidentally extends past where it should.
    fn insertion_with_no_matching_global_suffix(
        base_len: usize,
        insert_at: usize,
        insert_len: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        let base: Vec<u8> = (0..base_len as u32).map(|i| (i % 253) as u8).collect();
        let insert: Vec<u8> = (0..insert_len as u32)
            .map(|i| (200 + i % 53) as u8)
            .collect();
        let mut right = base[..insert_at].to_vec();
        right.extend(insert);
        right.extend(&base[insert_at..]);
        let last = right.len() - 1;
        right[last] = right[last].wrapping_add(1);
        (base, right)
    }

    #[test]
    fn resync_finds_an_insertion_within_range() {
        let (left_bytes, right_bytes) = insertion_with_no_matching_global_suffix(1000, 300, 100);
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 16,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 64,
            max_differences: 100_000,
        };
        let mut left = source_of(&left_bytes);
        let mut right = source_of(&right_bytes);
        let (events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
        check_tiling(&alignment, &mut left, &mut right);
        assert!(events.iter().any(|e| matches!(e, DiffEvent::Approximate)));
        // The resync itself must find the insertion exactly: the region
        // right after the initial Equal prefix is a pure, 100-byte
        // insertion aligning the files back up at (300, 400).
        assert_eq!(alignment.regions()[0].left, 0..300);
        assert_eq!(alignment.regions()[0].right, 0..300);
        assert!(matches!(alignment.regions()[0].kind, RegionKind::Equal));
        assert_eq!(alignment.regions()[1].left, 300..300);
        assert_eq!(alignment.regions()[1].right, 300..400);
        assert!(matches!(
            alignment.regions()[1].kind,
            RegionKind::Diff { .. }
        ));
        // Only one more difference (the final, deliberately changed byte)
        // follows - the resync did not lose track of the rest.
        assert_eq!(alignment.diff_indices().len(), 2);
    }

    #[test]
    fn resync_out_of_range_still_tiles_and_marks_approximate() {
        let (left_bytes, right_bytes) = insertion_with_no_matching_global_suffix(1000, 300, 8000);
        let limits = small_limits();
        let mut left = source_of(&left_bytes);
        let mut right = source_of(&right_bytes);
        let (events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
        check_tiling(&alignment, &mut left, &mut right);
        assert!(events.iter().any(|e| matches!(e, DiffEvent::Approximate)));
        assert!(!alignment.diff_indices().is_empty());
    }

    /// A `Read + Seek` wrapper that sets a shared `cancel` flag once a given
    /// number of `read` calls have happened - used by the MAJOR cancel
    /// tests below to prove a long-running scan really does check `cancel`
    /// *during* its own work, not just before starting, by letting some
    /// real progress happen first and then confirming it stops promptly
    /// rather than running to completion.
    struct CancelAfterReads<R> {
        inner: R,
        reads_left: u32,
        cancel: std::rc::Rc<AtomicBool>,
        read_calls: std::rc::Rc<std::cell::Cell<u32>>,
    }
    impl<R: io::Read> io::Read for CancelAfterReads<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read_calls.set(self.read_calls.get() + 1);
            if self.reads_left == 0 {
                self.cancel.store(true, Ordering::Relaxed);
            } else {
                self.reads_left -= 1;
            }
            Ok(n)
        }
    }
    impl<R: io::Seek> io::Seek for CancelAfterReads<R> {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    /// MAJOR (T153 code review round 2): `search_hex` pages through
    /// `FileSource` one page at a time and must check `cancel` once per
    /// page - not just once before starting - so a cancellation partway
    /// through a multi-page scan stops it well short of the full
    /// `resync_bytes` range. The needle here only exists in the third page,
    /// so running to completion would need (at least) three page reads;
    /// cancelling after the first must stop it at exactly one.
    #[test]
    fn search_hex_checks_cancel_mid_scan_and_stops_promptly() {
        let mut bytes = vec![b'.'; PAGE_SIZE * 3];
        bytes[PAGE_SIZE * 2 + 5..PAGE_SIZE * 2 + 11].copy_from_slice(b"NEEDLE");
        let len = bytes.len() as u64;
        let cancel = std::rc::Rc::new(AtomicBool::new(false));
        let read_calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let mut source = FileSource::new(
            Box::new(CancelAfterReads {
                inner: Cursor::new(bytes),
                reads_left: 0,
                cancel: cancel.clone(),
                read_calls: read_calls.clone(),
            }),
            len,
        );
        match search_hex(&mut source, 0, len, b"NEEDLE", &cancel).expect("ok") {
            Scan::Cancelled => {}
            other => panic!("expected Cancelled, got {other:?}"),
        }
        assert_eq!(
            read_calls.get(),
            1,
            "must stop right after the page whose own read set cancel, not scan further pages"
        );
    }

    /// MAJOR (T153 code review round 2): `search_text` must check `cancel`
    /// every line, not just once before starting - up to 1,000,000 lines
    /// otherwise, with no cancel check at all. Many short lines here, with
    /// the needle (a 2-line sequence) only appearing right at the very end;
    /// cancelling after a couple of lines' worth of reads must stop well
    /// short of scanning all of them.
    #[test]
    fn search_text_checks_cancel_mid_scan_and_stops_promptly() {
        // `FileSource` caches whatever page it has already loaded, so a
        // small fixture would let every line past the first be served
        // without ever calling the underlying reader again, and
        // `CancelAfterReads`, which only counts those calls, would never
        // see enough of them to set `cancel` at all. Large enough to span
        // many pages, so cancelling after a handful of page loads still
        // stops it well short of the many thousands of lines it would
        // otherwise take to reach the needle.
        let mut bytes = Vec::with_capacity(300_000 * 5);
        for _ in 0..300_000 {
            bytes.extend_from_slice(b"same\n");
        }
        bytes.extend_from_slice(b"needle1\nneedle2\n");
        let len = bytes.len() as u64;
        let cancel = std::rc::Rc::new(AtomicBool::new(false));
        let read_calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let mut source = FileSource::new(
            Box::new(CancelAfterReads {
                inner: Cursor::new(bytes),
                reads_left: 3,
                cancel: cancel.clone(),
                read_calls: read_calls.clone(),
            }),
            len,
        );
        let needle = [hash_bytes(b"needle1\n"), hash_bytes(b"needle2\n")];
        match search_text(&mut source, 0, 1_000_000, len, &needle, &cancel).expect("ok") {
            Scan::Cancelled => {}
            other => panic!("expected Cancelled, got {other:?}"),
        }
        assert!(
            read_calls.get() < 20,
            "must stop after a handful of page loads, not scan all the way to the needle: {} reads",
            read_calls.get()
        );
    }

    /// MAJOR (T153 code review round 2): `count_lines_between` (F37.14's
    /// one-sided Text remainder) must check `cancel` every line too - it
    /// can otherwise scan an entire huge file with no cancel check at all.
    #[test]
    fn count_lines_between_checks_cancel_mid_scan_and_stops_promptly() {
        // Large enough to span many pages - see
        // `search_text_checks_cancel_mid_scan_and_stops_promptly`'s own
        // comment for why a small fixture would never trigger `cancel` at
        // all once `FileSource`'s page cache starts serving later lines.
        let mut bytes = Vec::with_capacity(300_000 * 5);
        for _ in 0..300_000 {
            bytes.extend_from_slice(b"line\n");
        }
        let len = bytes.len() as u64;
        let cancel = std::rc::Rc::new(AtomicBool::new(false));
        let read_calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let mut source = FileSource::new(
            Box::new(CancelAfterReads {
                inner: Cursor::new(bytes),
                reads_left: 3,
                cancel: cancel.clone(),
                read_calls: read_calls.clone(),
            }),
            len,
        );
        match count_lines_between(&mut source, 0, 0, len, &cancel).expect("ok") {
            Scan::Cancelled => {}
            other => panic!("expected Cancelled, got {other:?}"),
        }
        assert!(
            read_calls.get() < 20,
            "must stop after a handful of page loads, not scan all 300,000 lines: {} reads",
            read_calls.get()
        );
    }

    /// BLOCKER (T153 code review round 2): the needle appears twice here -
    /// once before `limit`, which must be found, and once only after it,
    /// which must not be (the already-found identical suffix, which a
    /// resync's search must never cross into - the reviewer reproduced the
    /// consequence of not bounding this as a region order where the right
    /// side's offset goes backwards).
    #[test]
    fn search_hex_never_reports_a_match_at_or_past_limit() {
        let mut bytes = vec![b'.'; 40];
        bytes[10..16].copy_from_slice(b"NEEDLE");
        bytes[30..36].copy_from_slice(b"NEEDLE");
        let mut source = source_of(&bytes);
        let cancel = AtomicBool::new(false);

        // `limit` of 20 only reaches the first occurrence.
        match search_hex(&mut source, 0, 20, b"NEEDLE", &cancel).expect("ok") {
            Scan::Done(Some(pos)) => assert_eq!(pos, 10),
            other => panic!("expected the in-range match at 10, got {other:?}"),
        }

        // `limit` of 20 starting just past the first occurrence must not
        // find the second one at 30, even though it is well within
        // `source`'s own length (40).
        match search_hex(&mut source, 16, 20, b"NEEDLE", &cancel).expect("ok") {
            Scan::Done(None) => {}
            other => panic!("expected no match within [16, 20), got {other:?}"),
        }

        // Widening `limit` to reach the second occurrence finds it.
        match search_hex(&mut source, 16, 40, b"NEEDLE", &cancel).expect("ok") {
            Scan::Done(Some(pos)) => assert_eq!(pos, 30),
            other => panic!("expected the in-range match at 30, got {other:?}"),
        }
    }

    /// Renamed (T153 code review round 3, MINOR): this was originally
    /// written as a resync/suffix-boundary regression test, but the
    /// reviewer's own hand-trace showed this exact fixture's first window
    /// actually commits normally (`Delete`/`Equal`/`Insert`, an
    /// *asymmetric* commit - `Delete` consumes 7 more left units than
    /// right) and never triggers a resync at all - removing either the
    /// suffix bound or the `resync_bytes` cap in `try_resync_hex` still
    /// passes it, so it was never really exercising either. What it
    /// *does* genuinely exercise (and catch, when disabled) is the
    /// asymmetric-commit carry-duplication bug found while first building
    /// it (see the "fresh read must continue after the carry" fix/comment
    /// in `run_middle_hex`): a repeated 20-byte block with a 7-byte
    /// deletion gives exactly this kind of unequal-length commit, and a
    /// final-byte tweak keeps the global suffix scan from swallowing the
    /// whole thing before the middle phase ever runs.
    #[test]
    fn asymmetric_commit_with_a_repeated_block_does_not_duplicate_the_carry() {
        let block = (0u8..20).collect::<Vec<u8>>();
        let mut left = Vec::new();
        for _ in 0..40 {
            left.extend_from_slice(&block);
        }
        // Delete 7 bytes (not a multiple of the 20-byte block) at a block
        // boundary, then perturb the very last byte - without that, this
        // pure deletion would already be fully resolved by prefix/suffix
        // alone (any single isolated edit with nothing else different
        // always is), never reaching resync at all.
        let cut_at = 400;
        let mut right = left[..cut_at].to_vec();
        right.extend_from_slice(&left[cut_at + 7..]);
        let last = right.len() - 1;
        right[last] = right[last].wrapping_add(1);

        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 24,
            deadline: Duration::from_millis(250),
            short_deadline: Duration::from_millis(25),
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let mut left_src = source_of(&left);
        let mut right_src = source_of(&right);
        let (_events, alignment) =
            run_to_regions(&mut left_src, &mut right_src, ViewMode::Hex, &limits);
        // The real assertion: this must tile correctly (no gap, no
        // backwards-going offset) rather than panic inside `check_tiling`.
        check_tiling(&alignment, &mut left_src, &mut right_src);
        // It also finds the exact, minimal alignment: the 7-byte deletion,
        // then one long matching run, then the single perturbed last byte.
        assert_eq!(
            alignment.regions(),
            &[
                Region {
                    left: 0..400,
                    right: 0..400,
                    kind: RegionKind::Equal,
                },
                Region {
                    left: 400..407,
                    right: 400..400,
                    kind: RegionKind::Diff {
                        left_lines: 0,
                        right_lines: 0,
                        left_marks: vec![],
                        right_marks: vec![],
                    },
                },
                Region {
                    left: 407..799,
                    right: 400..792,
                    kind: RegionKind::Equal,
                },
                Region {
                    left: 799..800,
                    right: 792..793,
                    kind: RegionKind::Diff {
                        left_lines: 0,
                        right_lines: 0,
                        left_marks: vec![],
                        right_marks: vec![],
                    },
                },
            ]
        );
    }

    /// MINOR (T153 code review round 3): a genuine, direct test of both
    /// caps `try_resync_hex` is supposed to respect - removing either one
    /// in the implementation still passes all of round 2's own 36 tests,
    /// so neither was actually being exercised (see the renamed test just
    /// above, which turned out to test something else entirely). The
    /// anchor ("ANCH") genuinely exists further along in `right` in both
    /// cases; the only question is whether the search stops at the given
    /// boundary before reaching it.
    #[test]
    fn try_resync_hex_respects_both_the_suffix_boundary_and_resync_bytes() {
        let anchor_bytes = 4;
        // `left`'s own anchor (taken from `left_pos` itself, direction A)
        // is "WXYZ". The degenerate run at the front of `right` is
        // deliberately longer than `MAX_ANCHOR_SKIPS * anchor_bytes` (16 *
        // 4 = 64) so `take_anchor_hex` on `right_pos` (direction B)
        // exhausts its skip budget still inside it and ends up with a
        // degenerate "qqqq" anchor - which, having no 'q' anywhere in
        // `left`, never finds a match. Without this, direction B's own
        // search (in `left`, which starts with "WXYZ" right at position 0)
        // would trivially "find" a match at distance 0 regardless of
        // either bound under test, masking whether direction A's own
        // bound-respecting is actually doing anything.
        let mut left = b"WXYZ".to_vec();
        left.extend(std::iter::repeat_n(b'L', 60));
        let left_len = left.len() as u64;

        // "WXYZ" (the real match) sits at position 200 in `right`.
        let mut right = vec![b'q'; 200];
        right.extend_from_slice(b"WXYZ");
        right.extend(std::iter::repeat_n(b'r', 20));
        let right_len = right.len() as u64;

        let mut left_src = source_of(&left);
        let mut right_src = source_of(&right);
        let cancel = AtomicBool::new(false);

        // Bound 1: the suffix boundary (`limit.1`) sits *before* the real
        // match at 200, even though `resync_bytes` is generous - must not
        // cross into the already-found identical suffix.
        {
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 1000,
                anchor_lines: 4,
                anchor_bytes,
                max_differences: 100_000,
            };
            let result = try_resync_hex(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, 30),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond the suffix boundary must not be returned, got {result:?}"
            );
        }

        // Bound 2: the suffix boundary is generous (covers all of `right`),
        // but `resync_bytes` is too small to reach the real match at 200 -
        // must not exceed it.
        {
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 10,
                anchor_lines: 4,
                anchor_bytes,
                max_differences: 100_000,
            };
            let result = try_resync_hex(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond resync_bytes must not be returned, got {result:?}"
            );
        }

        // Control: with both bounds generous, the real match at 200 is found.
        {
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 1000,
                anchor_lines: 4,
                anchor_bytes,
                max_differences: 100_000,
            };
            let result = try_resync_hex(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            match result {
                Scan::Done(Some((new_left, new_right))) => {
                    assert_eq!(new_left, 0);
                    assert_eq!(new_right, 200);
                }
                other => {
                    panic!("expected the real match at 200 with generous bounds, got {other:?}")
                }
            }
        }
    }

    /// MINOR (T153 code review round 4): the direction-B mirror of
    /// `try_resync_hex_respects_both_the_suffix_boundary_and_resync_bytes`
    /// just above - that test only ever exercised direction A's own
    /// `.min(right_limit)`/`resync_bytes` bound (the anchor taken from
    /// `left_pos`, searched in `right`). Removing direction B's own
    /// `.min(left_limit)` or `resync_bytes` term still passed every
    /// existing test, so this pins those down too: now the anchor is
    /// taken from `right_pos`, searched in `left`, with `left`'s own
    /// degenerate run keeping direction A from finding anything of its
    /// own and so masking whether direction B's bounds matter.
    #[test]
    fn try_resync_hex_direction_b_respects_both_the_suffix_boundary_and_resync_bytes() {
        let anchor_bytes = 4;
        let mut right = b"WXYZ".to_vec();
        right.extend(std::iter::repeat_n(b'L', 60));
        let right_len = right.len() as u64;

        // "WXYZ" (the real match) sits at position 200 in `left`.
        let mut left = vec![b'q'; 200];
        left.extend_from_slice(b"WXYZ");
        left.extend(std::iter::repeat_n(b'r', 20));
        let left_len = left.len() as u64;

        let mut left_src = source_of(&left);
        let mut right_src = source_of(&right);
        let cancel = AtomicBool::new(false);

        // Bound 1: the suffix boundary (`limit.0`) sits before the real
        // match at 200 in `left`, even though `resync_bytes` is generous.
        {
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 1000,
                anchor_lines: 4,
                anchor_bytes,
                max_differences: 100_000,
            };
            let result = try_resync_hex(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (30, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond the suffix boundary must not be returned, got {result:?}"
            );
        }

        // Bound 2: the suffix boundary is generous, but `resync_bytes` is
        // too small to reach the real match at 200.
        {
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 10,
                anchor_lines: 4,
                anchor_bytes,
                max_differences: 100_000,
            };
            let result = try_resync_hex(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond resync_bytes must not be returned, got {result:?}"
            );
        }

        // Control: with both bounds generous, the real match at 200 is found.
        {
            let limits = Limits {
                text_window_lines: 65_536,
                hex_window_bytes: 16,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 1000,
                anchor_lines: 4,
                anchor_bytes,
                max_differences: 100_000,
            };
            let result = try_resync_hex(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            match result {
                Scan::Done(Some((new_left, new_right))) => {
                    assert_eq!(new_left, 200);
                    assert_eq!(new_right, 0);
                }
                other => {
                    panic!("expected the real match at 200 with generous bounds, got {other:?}")
                }
            }
        }
    }

    /// MINOR (T153 code review round 4): the Text counterpart of
    /// `try_resync_hex_respects_both_the_suffix_boundary_and_resync_bytes`,
    /// since `try_resync_text`'s own suffix-limit and `resync_lines` bounds
    /// had zero coverage (replacing either with `u64::MAX` still passed
    /// every existing test). Lines instead of bytes, otherwise the same
    /// shape: `left`'s own anchor ("WXYZ-a\nWXYZ-b\n") sits immediately at
    /// `left_pos` with no degenerate run to skip through, while `right`'s
    /// 60 "filler\n" lines keep direction B (the anchor taken from
    /// `right_pos`, searched in `left`) from finding anything of its own
    /// that could mask whether direction A's bounds matter.
    #[test]
    fn try_resync_text_respects_both_the_suffix_boundary_and_resync_lines() {
        let anchor_lines = 2;
        // `left`'s own anchor (direction A, taken from `left_pos` itself)
        // is "WXYZ-a\nWXYZ-b\n" directly, with no degenerate run in front
        // of it to skip through - unlike the Hex mirror test, the
        // degenerate run that neutralizes direction B belongs on `right`'s
        // own side (right_pos), not here.
        let left_text = "WXYZ-a\nWXYZ-b\ntail\n".to_string();
        let left_bytes = left_text.into_bytes();
        let left_len = left_bytes.len() as u64;

        let mut right_text = String::new();
        for _ in 0..60 {
            right_text.push_str("filler\n");
        }
        right_text.push_str("WXYZ-a\nWXYZ-b\n");
        right_text.push_str("tail\n");
        // The real match ("WXYZ-a\nWXYZ-b\n") sits at line 60 in `right`
        // (after the 60 "filler\n" lines) - find its own byte offset.
        let real_match_right = right_text.find("WXYZ-a").expect("present") as u64;
        let right_bytes = right_text.into_bytes();
        let right_len = right_bytes.len() as u64;

        let mut left_src = source_of(&left_bytes);
        let mut right_src = source_of(&right_bytes);
        let cancel = AtomicBool::new(false);

        // Bound 1: the suffix boundary (`limit.1`) sits before the real
        // match in `right`, even though `resync_lines` is generous.
        {
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let result = try_resync_text(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, real_match_right - 1),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond the suffix boundary must not be returned, got {result:?}"
            );
        }

        // Bound 2: the suffix boundary is generous, but `resync_lines` is
        // too small (fewer than the 60 filler lines) to reach the match.
        {
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 5,
                resync_bytes: 4096,
                anchor_lines,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let result = try_resync_text(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond resync_lines must not be returned, got {result:?}"
            );
        }

        // Control: with both bounds generous, the real match is found.
        {
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let result = try_resync_text(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            match result {
                Scan::Done(Some((new_left, new_right))) => {
                    assert_eq!(new_left, 0);
                    assert_eq!(new_right, real_match_right);
                }
                other => panic!("expected the real match with generous bounds, got {other:?}"),
            }
        }
    }

    /// MINOR (T153 code review round 5, finding 4): the direction-B mirror
    /// of `try_resync_text_respects_both_the_suffix_boundary_and_resync_lines`
    /// just above - that test only ever exercised direction A's own bounds
    /// (the anchor taken from `left_pos`, searched in `right`). Direction
    /// B (the anchor taken from `right_pos`, searched in `left`) had zero
    /// coverage of its own - replacing either `left_limit` or
    /// `resync_lines` in that half of `try_resync_text` with `u64::MAX`
    /// still passed every existing test. Swaps the roles from the test
    /// above: `right`'s own anchor ("WXYZ-a\nWXYZ-b\n") sits immediately
    /// at `right_pos` with nothing to skip through, while `left`'s 60
    /// "filler\n" lines keep direction A from finding anything of its own.
    #[test]
    fn try_resync_text_direction_b_respects_both_the_suffix_boundary_and_resync_lines() {
        let anchor_lines = 2;
        let right_text = "WXYZ-a\nWXYZ-b\ntail\n".to_string();
        let right_bytes = right_text.into_bytes();
        let right_len = right_bytes.len() as u64;

        let mut left_text = String::new();
        for _ in 0..60 {
            left_text.push_str("filler\n");
        }
        left_text.push_str("WXYZ-a\nWXYZ-b\n");
        left_text.push_str("tail\n");
        // The real match ("WXYZ-a\nWXYZ-b\n") sits at line 60 in `left`
        // (after the 60 "filler\n" lines) - find its own byte offset.
        let real_match_left = left_text.find("WXYZ-a").expect("present") as u64;
        let left_bytes = left_text.into_bytes();
        let left_len = left_bytes.len() as u64;

        let mut left_src = source_of(&left_bytes);
        let mut right_src = source_of(&right_bytes);
        let cancel = AtomicBool::new(false);

        // Bound 1: the suffix boundary (`limit.0`) sits before the real
        // match in `left`, even though `resync_lines` is generous.
        {
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let result = try_resync_text(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (real_match_left - 1, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond the suffix boundary must not be returned, got {result:?}"
            );
        }

        // Bound 2: the suffix boundary is generous, but `resync_lines` is
        // too small (fewer than the 60 filler lines) to reach the match.
        {
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 5,
                resync_bytes: 4096,
                anchor_lines,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let result = try_resync_text(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            assert!(
                matches!(result, Scan::Done(None)),
                "a match beyond resync_lines must not be returned, got {result:?}"
            );
        }

        // Control: with both bounds generous, the real match is found.
        {
            let limits = Limits {
                text_window_lines: 8,
                hex_window_bytes: 256 * 1024,
                deadline: Duration::from_millis(250),
                short_deadline: Duration::from_millis(25),
                resync_lines: 1_000_000,
                resync_bytes: 4096,
                anchor_lines,
                anchor_bytes: 8,
                max_differences: 100_000,
            };
            let result = try_resync_text(
                &mut left_src,
                &mut right_src,
                (0, 0),
                (left_len, right_len),
                &limits,
                &cancel,
            )
            .expect("ok");
            match result {
                Scan::Done(Some((new_left, new_right))) => {
                    assert_eq!(new_left, real_match_left);
                    assert_eq!(new_right, 0);
                }
                other => panic!("expected the real match with generous bounds, got {other:?}"),
            }
        }
    }

    #[test]
    fn zero_deadline_still_tiles_and_marks_approximate() {
        let a: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let b: Vec<u8> = (0..2000u32).map(|i| ((i + 7) % 251) as u8).collect();
        let limits = Limits {
            text_window_lines: 65_536,
            hex_window_bytes: 64,
            deadline: Duration::ZERO,
            short_deadline: Duration::ZERO,
            resync_lines: 1_000_000,
            resync_bytes: 4096,
            anchor_lines: 4,
            anchor_bytes: 8,
            max_differences: 100_000,
        };
        let mut left = source_of(&a);
        let mut right = source_of(&b);
        let (events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
        check_tiling(&alignment, &mut left, &mut right);
        assert!(events.iter().any(|e| matches!(e, DiffEvent::Approximate)));
    }

    #[test]
    fn cap_stops_after_exactly_three_differences() {
        let a = vec![b'x'; 500];
        let b_edits = [50usize, 150, 250, 350, 450];
        let mut b = a.clone();
        for &pos in &b_edits {
            b[pos] = b'Y';
        }
        let mut limits = small_limits();
        limits.hex_window_bytes = 16;
        limits.max_differences = 3;
        let mut left = source_of(&a);
        let mut right = source_of(&b);
        let (events, alignment) = run_to_regions(&mut left, &mut right, ViewMode::Hex, &limits);
        // `Stopped` legitimately leaves the alignment covering only a
        // prefix of each file, so this checks the no-gap/`Equal`-content
        // half of `check_tiling` without its "reaches the end" half.
        check_tiling_prefix(&alignment, &mut left, &mut right);
        let diffs = alignment.diff_indices().len();
        assert_eq!(diffs, 3, "{:?}", alignment.regions());
        assert!(events.iter().any(|e| matches!(e, DiffEvent::Stopped)));
        assert!(!events.iter().any(|e| matches!(e, DiffEvent::Done)));
    }

    #[test]
    fn cancel_before_the_call_returns_with_at_most_one_read_per_side() {
        use crate::viewer::source::SyntheticStats;

        struct CountingSource {
            inner: crate::viewer::source::SyntheticSource,
            reads: std::rc::Rc<std::cell::Cell<u32>>,
        }
        impl io::Read for CountingSource {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.reads.set(self.reads.get() + 1);
                io::Read::read(&mut self.inner, buf)
            }
        }
        impl io::Seek for CountingSource {
            fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
                io::Seek::seek(&mut self.inner, pos)
            }
        }
        let _ = SyntheticStats::default();

        let left_reads = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let right_reads = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let len = 1024u64;
        let mut left = FileSource::new(
            Box::new(CountingSource {
                inner: crate::viewer::source::SyntheticSource::new(len),
                reads: left_reads.clone(),
            }),
            len,
        );
        let mut right = FileSource::new(
            Box::new(CountingSource {
                inner: crate::viewer::source::SyntheticSource::new(len),
                reads: right_reads.clone(),
            }),
            len,
        );

        let cancel = AtomicBool::new(true);
        let mut events = Vec::new();
        run(
            &mut left,
            &mut right,
            ViewMode::Hex,
            &Limits::DEFAULT,
            &cancel,
            &mut |e| events.push(e),
        )
        .expect("run");
        assert!(events.is_empty());
        assert!(left_reads.get() <= 1);
        assert!(right_reads.get() <= 1);
    }

    #[test]
    fn large_identical_sources_give_one_equal_region() {
        let len = 64u64 * 1024 * 1024;
        let left_synth = crate::viewer::source::SyntheticSource::new(len);
        let left_stats = left_synth.stats();
        let right_synth = crate::viewer::source::SyntheticSource::new(len);
        let right_stats = right_synth.stats();
        let mut left = FileSource::new(Box::new(left_synth), len);
        let mut right = FileSource::new(Box::new(right_synth), len);

        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Hex, &Limits::DEFAULT);
        assert_eq!(alignment.regions().len(), 1);
        assert!(matches!(alignment.regions()[0].kind, RegionKind::Equal));
        assert!(left_stats.max_single_read.get() <= PAGE_SIZE);
        assert!(right_stats.max_single_read.get() <= PAGE_SIZE);
        let budget = 2 * len + 1024 * 1024;
        assert!(left_stats.bytes_read.get() <= budget);
        assert!(right_stats.bytes_read.get() <= budget);
    }

    #[test]
    fn large_one_byte_replaced_at_32_mib() {
        let len = 64u64 * 1024 * 1024;
        let edit_at = 32 * 1024 * 1024;
        let left_synth = crate::viewer::source::SyntheticSource::new(len);
        let left_stats = left_synth.stats();
        let right_source = EditedSource::new(len, vec![(edit_at, Edit::Replace(b'!'))]);
        let mut left = FileSource::new(Box::new(left_synth), len);
        let mut right = FileSource::new(Box::new(right_source), len);

        let (_events, alignment) =
            run_to_regions(&mut left, &mut right, ViewMode::Hex, &Limits::DEFAULT);
        check_tiling(&alignment, &mut left, &mut right);
        assert_eq!(alignment.regions().len(), 3, "{:?}", alignment.regions());
        assert!(matches!(alignment.regions()[0].kind, RegionKind::Equal));
        match &alignment.regions()[1].kind {
            RegionKind::Diff { .. } => {
                assert_eq!(alignment.regions()[1].left, edit_at..edit_at + 1);
                assert_eq!(alignment.regions()[1].right, edit_at..edit_at + 1);
            }
            RegionKind::Equal => panic!("expected a 1-byte Diff"),
        }
        assert!(matches!(alignment.regions()[2].kind, RegionKind::Equal));
        assert!(left_stats.max_single_read.get() <= PAGE_SIZE);
        let budget = 2 * len + 1024 * 1024;
        assert!(left_stats.bytes_read.get() <= budget);
    }

    /// Reads `source` fully into a `Vec<u8>`, one byte-of-margin read calls
    /// at a time wouldn't matter either way here - this is a test-only
    /// helper, not something the diff engine itself ever does.
    fn read_all(source: &mut EditedSource) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 7];
        loop {
            let n = io::Read::read(source, &mut buf).expect("read");
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        out
    }

    fn synthetic_bytes(len: u64) -> Vec<u8> {
        let mut base = crate::viewer::source::SyntheticSource::new(len);
        let mut out = vec![0u8; len as usize];
        io::Read::read_exact(&mut base, &mut out).expect("read");
        out
    }

    #[test]
    fn edited_source_replace_overlays_a_single_byte_with_no_length_change() {
        let mut source = EditedSource::new(
            100,
            vec![(10, Edit::Replace(b'Z')), (50, Edit::Replace(b'Q'))],
        );
        assert_eq!(source.len(), 100);
        let base = synthetic_bytes(100);
        let got = read_all(&mut source);
        assert_eq!(got.len(), 100);
        let mut expected = base;
        expected[10] = b'Z';
        expected[50] = b'Q';
        assert_eq!(got, expected);
    }

    #[test]
    fn edited_source_insert_shifts_everything_after_it_forward() {
        let base = synthetic_bytes(20);
        let mut source = EditedSource::new(20, vec![(5, Edit::Insert(vec![b'X', b'Y', b'Z']))]);
        assert_eq!(source.len(), 23);
        let got = read_all(&mut source);
        let mut expected = base[..5].to_vec();
        expected.extend_from_slice(b"XYZ");
        expected.extend_from_slice(&base[5..]);
        assert_eq!(got, expected);
    }

    #[test]
    fn edited_source_delete_pulls_everything_after_it_back() {
        let base = synthetic_bytes(20);
        let mut source = EditedSource::new(20, vec![(5, Edit::Delete(3))]);
        assert_eq!(source.len(), 17);
        let got = read_all(&mut source);
        let mut expected = base[..5].to_vec();
        expected.extend_from_slice(&base[8..]);
        assert_eq!(got, expected);
    }

    #[test]
    fn edited_source_several_edits_of_different_kinds_compose_left_to_right() {
        let base = synthetic_bytes(40);
        let mut source = EditedSource::new(
            40,
            vec![
                (5, Edit::Insert(vec![b'I', b'I'])),
                (10, Edit::Delete(4)),
                (30, Edit::Replace(b'R')),
            ],
        );
        // +2 (insert) - 4 (delete) + 0 (replace) = 38.
        assert_eq!(source.len(), 38);
        let got = read_all(&mut source);
        let mut expected = base[..5].to_vec();
        expected.extend_from_slice(b"II");
        expected.extend_from_slice(&base[5..10]);
        expected.extend_from_slice(&base[14..30]);
        expected.push(b'R');
        expected.extend_from_slice(&base[31..]);
        assert_eq!(got, expected);
    }

    #[test]
    fn edited_source_seek_lands_on_the_right_byte_after_an_insert() {
        let base = synthetic_bytes(20);
        let mut source = EditedSource::new(20, vec![(5, Edit::Insert(vec![b'X', b'Y', b'Z']))]);
        io::Seek::seek(&mut source, io::SeekFrom::Start(6)).expect("seek");
        let mut one = [0u8; 1];
        io::Read::read_exact(&mut source, &mut one).expect("read");
        assert_eq!(one[0], b'Y');
        io::Seek::seek(&mut source, io::SeekFrom::Start(8)).expect("seek");
        io::Read::read_exact(&mut source, &mut one).expect("read");
        assert_eq!(one[0], base[5]);
    }
}
