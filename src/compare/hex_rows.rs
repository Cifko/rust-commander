//! Hex-mode row geometry for the file-compare window (F37.4/F37.6/F37.10/
//! F37.12, T158): entirely egui-free, with no dependency on anything in
//! `ui/` - mirrors `text_rows.rs`'s own shape and naming conventions, but
//! over fixed-width, 16-byte-per-row cells instead of variable-length
//! display lines, and reuses `viewer::hex`'s own F36.7 layout
//! (`offset_width`/`ascii_char`/`BYTES_PER_ROW`) for one side's own hex+
//! ASCII text rather than reinventing it.
//!
//! A row's own position is just a weight-cell offset (always a multiple of
//! [`BYTES_PER_ROW`]) into the alignment's own `total_weight` ("total
//! cells" in Hex mode, F37.5), found through
//! [`super::diff::Alignment::region_at_weight`] the same way T156's
//! `text_rows::TextPos` is - simpler here, since every row is exactly
//! [`BYTES_PER_ROW`] cells wide and there is no variable line length to walk
//! (this module's own task text).
//!
//! [`cells_for_row`] turns one row's weight range into up to
//! [`BYTES_PER_ROW`] [`Cell`]s; [`format_side`] turns those cells (plus one
//! side's own already-read bytes) into F36.7's own row text, with the
//! F37.15 `Changed`/`Gap` highlight ranges over both the hex and ASCII
//! positions. [`cell_at_left_byte`]/[`cell_at_right_byte`] and
//! [`text_pos_at_byte`] are F37.12's own "keep the place" conversions,
//! wired into `Compare::apply`'s `ToggleMode` handling in `compare/mod.rs`.

use std::ops::Range;

use crate::viewer::hex::{ascii_char, BYTES_PER_ROW};
use crate::viewer::source::FileSource;
use crate::viewer::text;

use super::diff::{Alignment, Region, RegionKind};

/// One Hex-mode cell (F37.5): a byte offset on each side that is aligned
/// together, or `None` on the side that has no byte there (a *gap* cell,
/// F37.5's own `abbb`/`bbb` example). `changed` is set for every cell that
/// belongs to a [`RegionKind::Diff`] region (true whenever at least one side
/// is present there, since every such cell's own index is below
/// `max(k, m)`) and clear for a [`RegionKind::Equal`] region's cells, which
/// are always both present and unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub left: Option<u64>,
    pub right: Option<u64>,
    pub changed: bool,
}

/// Which side [`format_side`] is formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// [`format_side`]'s own two highlight kinds (F37.15): `Changed` for a
/// present, differing byte; `Gap` for a cell that has no byte on this side
/// at all (F37.5's own `abbb`/`bbb` example: "right cell 0 is a gap").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    Changed,
    Gap,
}

/// A region's weight (F37.10): `max(left.len(), right.len())` - copied from
/// `super::diff::region_weight` (private there), mirroring
/// `text_rows::region_weight`'s own doc comment on why a second copy here is
/// cheaper than widening `diff.rs`'s own API for it.
fn region_weight(region: &Region) -> u64 {
    let left_len = region.left.end - region.left.start;
    let right_len = region.right.end - region.right.start;
    left_len.max(right_len)
}

/// How many rows the whole alignment needs (F37.10): `ceil(total_cells /
/// 16)`, mirroring `viewer::hex::row_count`.
pub fn row_count(total_cells: u64) -> u64 {
    total_cells.div_ceil(BYTES_PER_ROW)
}

/// Hex mode's own `max_top`, expressed as a *row* rather than a byte offset
/// (mirrors `viewer::hex::max_top`, T133): the largest top row that still
/// leaves a full `page_rows`-row page ending at or before the alignment's
/// own last row, or 0 if everything already fits.
pub fn max_top_row(total_cells: u64, page_rows: u64) -> u64 {
    row_count(total_cells).saturating_sub(page_rows)
}

/// Clamps `row` into `0..=max_top_row(total_cells, page_rows)` - mirrors
/// `viewer::hex::clamp_top`.
pub fn clamp_top_row(row: u64, total_cells: u64, page_rows: u64) -> u64 {
    row.min(max_top_row(total_cells, page_rows))
}

/// The full, 16-slot hex column's own character width (F36.7's layout):
/// 16 two-digit hex cells with a single space between each and one extra
/// after the 8th (`16*2 + 15 + 1`) - always this width, regardless of how
/// few cells a row actually has, since [`format_side`] only ever shrinks
/// the *ASCII* tail for a short row, never the hex column itself (it pads
/// every missing cell with blank space rather than omitting it - code
/// review MAJOR, round 3: an earlier version of [`row_char_width_for`]
/// wrongly shrank this too).
const FULL_HEX_COLUMN: usize = (BYTES_PER_ROW as usize) * 2 + (BYTES_PER_ROW as usize - 1) + 1;

/// One full row's own character width (F36.7's layout, reused verbatim):
/// `width` offset digits, 2 separator spaces, the full 16-slot hex column
/// ([`FULL_HEX_COLUMN`]), 2 more separator spaces, then [`BYTES_PER_ROW`]
/// ASCII characters - the same shape `viewer::hex::format_row`/
/// [`format_side`] themselves build, just measured rather than built. Used
/// by [`clamp_h_offset`] (F37.10's "clamped to the row's width minus the
/// pane's").
pub fn row_char_width(width: usize) -> usize {
    width + 2 + FULL_HEX_COLUMN + 2 + BYTES_PER_ROW as usize
}

/// [`row_char_width`] for a row whose ASCII tail has only `cell_count` real
/// characters (clamped to at most [`BYTES_PER_ROW`]) rather than a full
/// row's worth - [`row_char_width`]'s own total, minus exactly the ASCII
/// characters a short row's own tail does not print
/// (`BYTES_PER_ROW - cell_count`). The hex column itself never shrinks -
/// [`FULL_HEX_COLUMN`]'s own doc comment has why (code review MAJOR, round
/// 3: an earlier version shrank the hex column too, undercounting a short
/// row's real printed width and reintroducing round 1's own "clipped with
/// no on-screen hint" bug for any 1-15-cell row, in the width range
/// between the wrong, too-small total and the real one).
pub fn row_char_width_for(width: usize, cell_count: usize) -> usize {
    let cell_count = cell_count.min(BYTES_PER_ROW as usize);
    row_char_width(width) - (BYTES_PER_ROW as usize - cell_count)
}

/// The number of cells the *widest* row of an alignment with `total_cells`
/// weight actually needs (F37.10, ux-review MINOR, round 2): every row
/// before the last is always a full [`BYTES_PER_ROW`] cells
/// ([`cells_for_row`]'s own doc comment), so only when the *whole*
/// alignment fits in a single row (`row_count(total_cells) <= 1`) does the
/// real width shrink to `total_cells` itself. Without this, a short file
/// like `abbb`/`bbb` (4 cells, F37.5's own worked example) would be
/// measured as if it were a full 16-cell row - padded with blank filler
/// cells `format_side` always prints up to [`BYTES_PER_ROW`] regardless of
/// how few cells a short row actually has - falsely suggesting hidden
/// content past its own last real byte (the horizontal position indicator
/// shown, and Shift+wheel/`ScrollLeft`/`ScrollRight` able to scroll into
/// that blank filler).
pub fn effective_row_cells(total_cells: u64) -> usize {
    if row_count(total_cells) <= 1 {
        total_cells.min(BYTES_PER_ROW) as usize
    } else {
        BYTES_PER_ROW as usize
    }
}

/// F37.10's sideways scroll clamp: `offset` (in columns) into `0..=
/// row_width - visible_columns` (0 if the whole row already fits in
/// `visible_columns`), given an already-measured `row_width` (e.g.
/// [`row_char_width_for`] with [`effective_row_cells`]'s own real cell
/// count, rather than always assuming a full row - ux-review MINOR, round
/// 2).
pub fn clamp_h_offset_for(offset: u64, row_width: usize, visible_columns: usize) -> u64 {
    let row_width = row_width as u64;
    let max_offset = row_width.saturating_sub(visible_columns as u64);
    offset.min(max_offset)
}

/// [`clamp_h_offset_for`] over a full, [`BYTES_PER_ROW`]-cell row's own
/// width (`row_char_width(width)`) - the shape every existing caller before
/// this task's own round 2 used.
pub fn clamp_h_offset(offset: u64, width: usize, visible_columns: usize) -> u64 {
    clamp_h_offset_for(offset, row_char_width(width), visible_columns)
}

/// The cells for row `row` (F37.5/F37.10): at most [`BYTES_PER_ROW`], found
/// by walking every [`Region`] that overlaps the row's own weight range
/// (`row * BYTES_PER_ROW .. (row + 1) * BYTES_PER_ROW`, clamped to
/// `alignment.total_weight()`) through
/// [`super::diff::Alignment::region_at_weight`]. An [`RegionKind::Equal`]
/// region's cells are both present and unchanged; a [`RegionKind::Diff`]
/// region's cell at local index *i* (counted from the region's own start,
/// not the row's) has `left` when *i* is below that region's own left
/// length and `right` when it is below the right length, and is `changed`
/// whenever at least one side is present there. Empty once `row` is at or
/// past [`row_count`].
pub fn cells_for_row(alignment: &Alignment, row: u64) -> Vec<Cell> {
    let start = row * BYTES_PER_ROW;
    let total = alignment.total_weight();
    if start >= total {
        return Vec::new();
    }
    let end = (start + BYTES_PER_ROW).min(total);
    let mut cells = Vec::with_capacity((end - start) as usize);
    let mut offset = start;
    while offset < end {
        let Some(idx) = alignment.region_at_weight(offset) else {
            break;
        };
        let region = &alignment.regions()[idx];
        let region_start = alignment.weight_start(idx);
        let weight = region_weight(region);
        let local = offset - region_start;
        let take = (weight - local).min(end - offset);
        match &region.kind {
            RegionKind::Equal => {
                for i in 0..take {
                    let o = local + i;
                    cells.push(Cell {
                        left: Some(region.left.start + o),
                        right: Some(region.right.start + o),
                        changed: false,
                    });
                }
            }
            RegionKind::Diff { .. } => {
                let left_len = region.left.end - region.left.start;
                let right_len = region.right.end - region.right.start;
                for i in 0..take {
                    let o = local + i;
                    let left = (o < left_len).then_some(region.left.start + o);
                    let right = (o < right_len).then_some(region.right.start + o);
                    cells.push(Cell {
                        left,
                        right,
                        changed: true,
                    });
                }
            }
        }
        offset += take;
    }
    cells
}

/// Turns `cells` (one row's own, [`cells_for_row`]'s output) into one
/// side's F36.7-style row text, plus the F37.15 highlight ranges over it
/// (one entry per hex cell and one per ASCII character that is `Changed` or
/// a `Gap` - never both at once for the same position, since a cell is
/// either present on this side or not). `bytes` is this side's own bytes
/// already read for every cell of `cells` that is present on this side,
/// contiguous and in cell order (always possible: a side's own present
/// cells within one row are never interrupted by an absent one, since
/// `cells_for_row`'s own regions tile the file exactly). `width` is
/// [`crate::viewer::hex::offset_width`] of `max(left len, right len)`
/// (computed by the caller, which alone knows both files' real lengths).
///
/// The offset column shows this side's first present byte, zero-padded to
/// `width` digits, or `width` blank spaces when this side has nothing at
/// all in this row (F37.14's "an empty file vs a 3-line file" edge case,
/// generalised to Hex: "the left side is all gaps").
///
/// `bytes` is trusted to *try* to cover every present cell on this side,
/// but a shrunk file (F37.9: "a file that shrinks is treated as ending at
/// its new end") can make the real [`FileSource::read`] come back short, or
/// even empty - code review MAJOR, round 1: indexing `bytes` directly used
/// to panic in that case. A missing byte (`bytes.get` returning `None`) is
/// shown exactly like a gap cell (blank, `Highlight::Gap`) rather than
/// panicking, since from this side's own point of view there is, in fact,
/// no byte there any more.
pub fn format_side(
    cells: &[Cell],
    side: Side,
    bytes: &[u8],
    width: usize,
) -> (String, Vec<(Range<usize>, Highlight)>) {
    let value_of = |cell: &Cell| match side {
        Side::Left => cell.left,
        Side::Right => cell.right,
    };

    let mut out = String::new();
    let mut highlights = Vec::new();

    match cells.iter().find_map(value_of) {
        Some(offset) => out.push_str(&format!("{offset:0width$X}")),
        None => out.push_str(&" ".repeat(width)),
    }
    out.push_str("  ");

    let mut hex_byte_idx = 0usize;
    for i in 0..BYTES_PER_ROW as usize {
        if i > 0 {
            out.push(' ');
            if i == 8 {
                out.push(' ');
            }
        }
        match cells.get(i) {
            Some(cell) => match value_of(cell) {
                Some(_) => {
                    let byte = bytes.get(hex_byte_idx).copied();
                    hex_byte_idx += 1;
                    let start = out.len();
                    match byte {
                        Some(b) => {
                            out.push_str(&format!("{b:02X}"));
                            if cell.changed {
                                highlights.push((start..out.len(), Highlight::Changed));
                            }
                        }
                        None => {
                            out.push_str("  ");
                            highlights.push((start..out.len(), Highlight::Gap));
                        }
                    }
                }
                None => {
                    let start = out.len();
                    out.push_str("  ");
                    highlights.push((start..out.len(), Highlight::Gap));
                }
            },
            None => out.push_str("  "),
        }
    }
    out.push_str("  ");

    let mut ascii_byte_idx = 0usize;
    for cell in cells {
        let start = out.len();
        match value_of(cell) {
            Some(_) => {
                let byte = bytes.get(ascii_byte_idx).copied();
                ascii_byte_idx += 1;
                match byte {
                    Some(b) => {
                        out.push(ascii_char(b));
                        if cell.changed {
                            highlights.push((start..out.len(), Highlight::Changed));
                        }
                    }
                    None => {
                        out.push(' ');
                        highlights.push((start..out.len(), Highlight::Gap));
                    }
                }
            }
            None => {
                out.push(' ');
                highlights.push((start..out.len(), Highlight::Gap));
            }
        }
    }

    (out, highlights)
}

/// Finds the region whose own `start_of` range contains `byte_offset`
/// (binary search over `start_of(regions[i])`, monotonically
/// non-decreasing since a region's own left - and separately, right - part
/// always tiles its file exactly, one after the other). `None` only for an
/// empty alignment.
fn region_index_for_byte(
    regions: &[Region],
    byte_offset: u64,
    start_of: impl Fn(&Region) -> u64,
) -> Option<usize> {
    if regions.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = regions.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if start_of(&regions[mid]) <= byte_offset {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some(lo)
}

/// F37.12's "no progress at all yet" case (code review MAJOR, round 1,
/// corrected design text): whether `alignment` has computed far enough on
/// its left side to actually cover `byte_offset` - regions tile the left
/// file exactly, in order, from offset 0, so this is just "the last
/// region's own `left.end` is past `byte_offset`" (0 for an empty
/// alignment, so an empty one never covers anything). [`Compare::apply`]'s
/// `ToggleMode` handling (`compare/mod.rs`) uses this (and
/// [`right_covers`]) to tell "not covered yet, so keep the target pending"
/// apart from "covered, but clamped to the last row compared so far" -
/// F37.12's own two different outcomes for "has not compared that far
/// yet".
pub fn left_covers(alignment: &Alignment, byte_offset: u64) -> bool {
    alignment
        .regions()
        .last()
        .is_some_and(|r| r.left.end > byte_offset)
}

/// [`left_covers`]'s own right-side counterpart.
pub fn right_covers(alignment: &Alignment, byte_offset: u64) -> bool {
    alignment
        .regions()
        .last()
        .is_some_and(|r| r.right.end > byte_offset)
}

/// F37.12's Text -> Hex conversion, one side: finds `alignment`'s own region
/// containing `byte_offset` on the left side (binary search over
/// `region.left.start`) and turns it into a weight-cell index
/// (`weight_start(idx) + local`, `local` clamped into the region's own
/// weight so a `byte_offset` right at a region's own end - one past its
/// last real byte - still lands on its last cell rather than one past it).
pub fn cell_at_left_byte(alignment: &Alignment, byte_offset: u64) -> Option<u64> {
    cell_at_byte(alignment, byte_offset, |r| r.left.start)
}

/// [`cell_at_left_byte`]'s own right-side counterpart.
pub fn cell_at_right_byte(alignment: &Alignment, byte_offset: u64) -> Option<u64> {
    cell_at_byte(alignment, byte_offset, |r| r.right.start)
}

fn cell_at_byte(
    alignment: &Alignment,
    byte_offset: u64,
    start_of: impl Fn(&Region) -> u64,
) -> Option<u64> {
    let regions = alignment.regions();
    let idx = region_index_for_byte(regions, byte_offset, &start_of)?;
    let region = &regions[idx];
    let local = byte_offset.saturating_sub(start_of(region));
    let weight = region_weight(region);
    Some(alignment.weight_start(idx) + local.min(weight.saturating_sub(1)))
}

/// F37.12's Hex -> Text conversion: the row (within a [`RegionKind::Diff`]
/// region spanning `[region_start, ..)` with `line_count` lines on this
/// side and a checkpoint every 64 lines in `marks`, mirroring
/// `text_rows::checkpoint_plan`'s own budget) whose own display line
/// contains `byte_offset`. Finds the nearest checkpoint at or before
/// `byte_offset` by binary search over `marks` (each `marks[i]` is this
/// side's own line `i * 64`'s start offset, monotonically increasing), then
/// walks forward with [`text::line_at`] - at most 63 steps past a real
/// checkpoint, the same bound [`text_rows`](super::text_rows)'s own
/// `checkpoint_plan`/`line_in_diff` keep.
fn diff_row_holding_byte(
    src: &mut FileSource,
    region_start: u64,
    marks: &[u64],
    line_count: u64,
    byte_offset: u64,
) -> std::io::Result<u64> {
    let (mut row, mut start) = if marks.is_empty() {
        (0u64, region_start)
    } else {
        let idx = marks
            .partition_point(|&m| m <= byte_offset)
            .saturating_sub(1);
        ((idx as u64) * 64, marks[idx])
    };
    loop {
        if row + 1 >= line_count {
            return Ok(row);
        }
        let line = text::line_at(src, start)?;
        if byte_offset < line.next {
            return Ok(row);
        }
        start = line.next;
        row += 1;
    }
}

/// F37.12's Hex -> Text conversion, in full: `text_alignment`'s own
/// [`super::text_rows::TextPos`] whose row holds `byte_offset`, which came
/// from the left side if `use_left` (read through `src`, which must then
/// be the left [`FileSource`]) or the right side otherwise (`src` the
/// right one). An [`RegionKind::Equal`] region snaps to a real display-line
/// start with [`text::line_start_containing`] - *on the side `byte_offset`
/// itself is in* (code review MAJOR, round 1: an earlier version converted
/// to a left-side offset first and then snapped that raw arithmetic result
/// against `src`, which is the *right* `FileSource` whenever `use_left` is
/// false - scanning the right file at a position that came from an
/// unrelated left-side computation, breaking `TextPos`'s own invariant
/// whenever `region.left.start != region.right.start`) - then mapped to its
/// left-side equivalent afterwards, since `TextPos`'s own `at` is always
/// expressed in left-side terms there, and both sides hold identical bytes
/// within one `Equal` region so no further read is needed for that mapping.
/// A [`RegionKind::Diff`] region uses [`diff_row_holding_byte`] on whichever
/// side `byte_offset` actually came from (a row index pairs the same row on
/// both sides regardless of which side found it, `text_rows::TextPos`'s own
/// doc comment). `None` only for an empty `text_alignment` (F37.14's two-
/// empty-files case).
pub fn text_pos_at_byte(
    text_alignment: &Alignment,
    byte_offset: u64,
    use_left: bool,
    src: &mut FileSource,
) -> std::io::Result<Option<super::text_rows::TextPos>> {
    use super::text_rows::TextPos;

    let regions = text_alignment.regions();
    let start_of = |r: &Region| {
        if use_left {
            r.left.start
        } else {
            r.right.start
        }
    };
    let Some(idx) = region_index_for_byte(regions, byte_offset, start_of) else {
        return Ok(None);
    };
    let region = &regions[idx];
    match &region.kind {
        RegionKind::Equal => {
            let at = if use_left {
                let raw = byte_offset.clamp(
                    region.left.start,
                    region.left.end.saturating_sub(1).max(region.left.start),
                );
                text::line_start_containing(src, raw)?.max(region.left.start)
            } else {
                let raw = byte_offset.clamp(
                    region.right.start,
                    region.right.end.saturating_sub(1).max(region.right.start),
                );
                let snapped_right = text::line_start_containing(src, raw)?.max(region.right.start);
                region.left.start + snapped_right.saturating_sub(region.right.start)
            };
            Ok(Some(TextPos { region: idx, at }))
        }
        RegionKind::Diff {
            left_lines,
            right_lines,
            left_marks,
            right_marks,
        } => {
            let (region_start, marks, line_count) = if use_left {
                (region.left.start, left_marks, *left_lines)
            } else {
                (region.right.start, right_marks, *right_lines)
            };
            let row = diff_row_holding_byte(src, region_start, marks, line_count, byte_offset)?;
            Ok(Some(TextPos {
                region: idx,
                at: row,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::diff::{run, DiffEvent, Limits};
    use crate::viewer::source::FileSource;
    use crate::viewer::ViewMode;
    use std::io::Cursor;
    use std::sync::atomic::AtomicBool;

    fn source_of(bytes: &[u8]) -> FileSource {
        FileSource::new(Box::new(Cursor::new(bytes.to_vec())), bytes.len() as u64)
    }

    fn hex_alignment(left: &[u8], right: &[u8]) -> Alignment {
        let mut left_src = source_of(left);
        let mut right_src = source_of(right);
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_src,
            &mut right_src,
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
        alignment
    }

    fn text_alignment(left: &[u8], right: &[u8]) -> Alignment {
        let mut left_src = source_of(left);
        let mut right_src = source_of(right);
        let cancel = AtomicBool::new(false);
        let mut alignment = Alignment::new();
        run(
            &mut left_src,
            &mut right_src,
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
        alignment
    }

    /// Code review MAJOR, round 1: a shrunk file can make the real render
    /// read come back with fewer bytes than there are present cells on
    /// that side (F37.9: "a file that shrinks is treated as ending at its
    /// new end") - `format_side` must show the missing ones as blank `Gap`
    /// cells instead of panicking on an out-of-bounds index.
    #[test]
    fn format_side_treats_missing_bytes_as_gaps_instead_of_panicking() {
        let cells = vec![
            Cell {
                left: Some(0),
                right: Some(0),
                changed: false,
            },
            Cell {
                left: Some(1),
                right: Some(1),
                changed: false,
            },
            Cell {
                left: Some(2),
                right: Some(2),
                changed: false,
            },
            Cell {
                left: Some(3),
                right: Some(3),
                changed: false,
            },
        ];
        // Only 2 bytes actually came back, for 4 present cells.
        let bytes = [0x41u8, 0x42u8];
        let (text, highlights) = format_side(&cells, Side::Left, &bytes, 8);
        assert!(
            text.starts_with("00000000  41 42"),
            "the bytes that did come back must still show, got {text}"
        );
        assert!(
            highlights.iter().any(|(_, h)| *h == Highlight::Gap),
            "the missing bytes must show as Gap, not panic: {highlights:?}"
        );
        // Every highlight must be `Gap` here (nothing in `cells` is from a
        // `Diff` region), confirming the missing-byte cells were not
        // mistaken for `Changed`.
        assert!(highlights.iter().all(|(_, h)| *h == Highlight::Gap));
    }

    /// Code review MAJOR, round 1: `text_pos_at_byte`'s `Equal`-region
    /// branch must snap on whichever side `byte_offset` actually came
    /// from. Calling it with `use_left = false` on a region whose
    /// `left.start != right.start` (an earlier version snapped a left-
    /// converted offset against the right `FileSource`, scanning the wrong
    /// position) must still land on the real line start, expressed in
    /// left-side terms, and agree with calling it `use_left = true` on the
    /// equivalent left offset. The `Equal` region spans *several* lines
    /// (not just one), so a wrong read-the-other-file-at-the-wrong-position
    /// result lands on a real but different line within the same region -
    /// verifiably wrong, rather than happening to be clamped back to the
    /// right answer by `at.max(region.left.start)` the way a single-line
    /// region's own region-start boundary would (confirmed by hand against
    /// the formula the bug actually used: reverting just this fix locally
    /// and re-running this test gives `5`, not `8`, below).
    #[test]
    fn text_pos_at_byte_right_side_snaps_against_the_right_file_not_the_left() {
        // Left: "x\nline0\nline1\nline2\n" (first line "x", 2 bytes);
        // right: "yyyy\nline0\nline1\nline2\n" (first line "yyyy", 5
        // bytes) - the first line differs (a `Diff` region), and
        // "line0\nline1\nline2\n" is identical but starts at a different
        // offset on each side (left 2, right 5).
        let left = b"x\nline0\nline1\nline2\n";
        let right = b"yyyy\nline0\nline1\nline2\n";
        let alignment = text_alignment(left, right);

        let equal_idx = alignment
            .regions()
            .iter()
            .position(|r| matches!(r.kind, RegionKind::Equal))
            .expect("must have an Equal region for the shared lines");
        let region = &alignment.regions()[equal_idx];
        assert_eq!(region.left.start, 2, "sanity: \"x\\n\" is 2 bytes");
        assert_eq!(region.right.start, 5, "sanity: \"yyyy\\n\" is 5 bytes");

        // "line1"'s own start: right offset 5 + len("line0\n") == 11;
        // left offset 2 + len("line0\n") == 8.
        let right_offset = region.right.start + 6;
        let expected_left_offset = region.left.start + 6;

        let mut right_src = source_of(right);
        let from_right = text_pos_at_byte(&alignment, right_offset, false, &mut right_src)
            .expect("text_pos_at_byte")
            .expect("some");

        let mut left_src = source_of(left);
        let from_left = text_pos_at_byte(&alignment, expected_left_offset, true, &mut left_src)
            .expect("text_pos_at_byte")
            .expect("some");

        assert_eq!(
            from_right, from_left,
            "the same line, found from either side, must agree"
        );
        assert_eq!(
            from_right.at, expected_left_offset,
            "must land on \"line1\"'s own left-side start ({expected_left_offset}), not some \
             unrelated offset read from the right file at the wrong position, got {}",
            from_right.at
        );
    }

    /// F37.5's own worked example: `abbb` (left) vs `bbb` (right), Hex -
    /// row 0 has left cells `61 62 62 62` (ASCII `abbb`), and right cells
    /// *gap*, `62 62 62` (ASCII ` bbb`); only left cell 0 is `Changed`, and
    /// right cell 0 is a `Gap`; both offsets read `00000000`.
    #[test]
    fn abbb_vs_bbb_row_zero_matches_f37_5() {
        let alignment = hex_alignment(b"abbb", b"bbb");
        let cells = cells_for_row(&alignment, 0);
        assert_eq!(cells.len(), 4, "{cells:?}");

        let width = crate::viewer::hex::offset_width(4);
        let left_bytes = b"abbb";
        let (left_text, left_hl) = format_side(&cells, Side::Left, left_bytes, width);
        assert!(
            left_text.starts_with("00000000  61 62 62 62"),
            "{left_text}"
        );
        // Two ranges for cell 0 (hex + ASCII), both `Changed`, and nothing
        // else - cells 1-3 (the "bbb" shared suffix, a separate `Equal`
        // region) are unchanged on both sides.
        assert_eq!(
            left_hl.len(),
            2,
            "cell 0's hex and ASCII positions must both be highlighted: {left_hl:?}"
        );
        assert!(left_hl.iter().all(|(_, h)| *h == Highlight::Changed));

        let right_bytes = b"bbb";
        let (right_text, right_hl) = format_side(&cells, Side::Right, right_bytes, width);
        assert!(
            right_text.starts_with("00000000     62 62 62"),
            "{right_text}"
        );
        assert_eq!(
            right_hl.len(),
            2,
            "cell 0 (the gap)'s hex and ASCII positions must both be highlighted: {right_hl:?}"
        );
        assert!(right_hl.iter().all(|(_, h)| *h == Highlight::Gap));

        // ASCII column: left "abbb", right " bbb" (leading space over the
        // gap).
        assert!(left_text.ends_with("abbb"), "{left_text}");
        assert!(right_text.ends_with(" bbb"), "{right_text}");
    }

    /// A 64-byte left file with one byte inserted at offset 16: 5 rows, and
    /// row 2's offsets are `0000001F` (left) and `00000020` (right).
    #[test]
    fn insertion_at_sixteen_gives_five_rows_with_drifting_offsets_at_row_two() {
        let left: Vec<u8> = (0u8..64).collect();
        let mut right = left[..16].to_vec();
        right.push(0xAA);
        right.extend_from_slice(&left[16..]);
        assert_eq!(right.len(), 65);

        let alignment = hex_alignment(&left, &right);
        assert_eq!(row_count(alignment.total_weight()), 5);

        let cells = cells_for_row(&alignment, 2);
        let width = crate::viewer::hex::offset_width(65);
        let left_bytes: Vec<u8> = cells
            .iter()
            .filter_map(|c| c.left)
            .map(|o| left[o as usize])
            .collect();
        let right_bytes: Vec<u8> = cells
            .iter()
            .filter_map(|c| c.right)
            .map(|o| right[o as usize])
            .collect();
        let (left_text, _) = format_side(&cells, Side::Left, &left_bytes, width);
        let (right_text, _) = format_side(&cells, Side::Right, &right_bytes, width);
        assert!(left_text.starts_with("0000001F"), "{left_text}");
        assert!(right_text.starts_with("00000020"), "{right_text}");
    }

    /// F37.12's own worked example: a pair of files whose first 200 bytes
    /// are the same 8-byte lines `line 00`... (each ending in LF) which
    /// then differ - `cell_at_left_byte(104)` (line 13's own start) lands on
    /// row 6 (`6 * 16 == 96 == 0x60`).
    #[test]
    fn cell_at_left_byte_matches_f37_12_line_thirteen_example() {
        let mut text = String::new();
        for n in 0..30u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let mut bytes = text.into_bytes();
        bytes.truncate(200);
        let mut other = bytes.clone();
        other.push(b'!');

        let alignment = hex_alignment(&bytes, &other);
        let cell = cell_at_left_byte(&alignment, 104).expect("cell");
        assert_eq!(cell / BYTES_PER_ROW, 6, "row must be 0x60 / 16 == 6");
    }

    /// `clamp_h_offset`: offset 0 stays 0 ("Left at offset 0 does nothing"),
    /// and a large requested offset clamps to `row_width - visible_columns`
    /// ("Right stops at the clamp").
    #[test]
    fn clamp_h_offset_examples() {
        let width = 8;
        let row_width = row_char_width(width) as u64;
        assert_eq!(clamp_h_offset(0, width, 40), 0);
        assert_eq!(
            clamp_h_offset(row_width, width, 40),
            row_width - 40,
            "must clamp to the row's own width minus the visible columns"
        );
        assert_eq!(
            clamp_h_offset(1_000_000, width, 40),
            row_width - 40,
            "a huge request still only clamps to the same bound"
        );
    }

    /// Code review MAJOR, round 3: `row_char_width_for(w, n)` must equal
    /// `format_side`'s own *actual* printed length for an `n`-cell row -
    /// an earlier version shrank the hex column along with the ASCII
    /// tail, undercounting the real width (`format_side` always pads all
    /// 16 hex slots, only the ASCII tail is ever actually shorter).
    #[test]
    fn row_char_width_for_matches_format_side_s_actual_output_length() {
        let width = 8;
        for n in 1..=BYTES_PER_ROW as usize {
            let cells: Vec<Cell> = (0..n)
                .map(|i| Cell {
                    left: Some(i as u64),
                    right: Some(i as u64),
                    changed: false,
                })
                .collect();
            let bytes: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let (text, _) = format_side(&cells, Side::Left, &bytes, width);
            assert_eq!(
                text.len(),
                row_char_width_for(width, n),
                "n={n}: format_side printed {} characters, row_char_width_for said {}",
                text.len(),
                row_char_width_for(width, n)
            );
        }
    }

    /// `cells_for_row` past the end of the alignment is empty, and
    /// `row_count`/`max_top_row` agree on a tiny fixed example.
    #[test]
    fn cells_for_row_past_the_end_is_empty() {
        let alignment = hex_alignment(b"abc", b"abc");
        assert_eq!(row_count(alignment.total_weight()), 1);
        assert!(cells_for_row(&alignment, 1).is_empty());
        assert_eq!(max_top_row(alignment.total_weight(), 1), 0);
        assert_eq!(max_top_row(alignment.total_weight(), 10), 0);
    }

    /// `left_covers`/`right_covers`: an empty alignment covers nothing, and
    /// a real one covers every offset strictly below its own last region's
    /// end, but not that end offset itself or anything past it.
    #[test]
    fn left_and_right_covers_examples() {
        let empty = Alignment::new();
        assert!(!left_covers(&empty, 0));
        assert!(!right_covers(&empty, 0));

        let alignment = hex_alignment(b"abbb", b"bbb");
        assert!(left_covers(&alignment, 0));
        assert!(left_covers(&alignment, 3));
        assert!(!left_covers(&alignment, 4), "left is only 4 bytes long");
        assert!(right_covers(&alignment, 2));
        assert!(!right_covers(&alignment, 3), "right is only 3 bytes long");
    }
}
