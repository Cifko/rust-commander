//! Hex-mode formatting and movement arithmetic for the built-in viewer
//! (F36.7, F36.8, T133): pure, egui-free functions over raw bytes/lengths
//! that `viewer/mod.rs::Viewer`'s own Hex-mode movement (`apply_hex_movement`,
//! `scroll_to_fraction`, `toggle_mode`) and `ui/viewer_view.rs::show_hex_content`
//! both build on - mirroring how `text.rs` (T132) backs Text mode. Unlike
//! `text.rs`, nothing in here ever reads from a [`crate::viewer::FileSource`]:
//! a hex row's own position is pure arithmetic over the file's length, since
//! every row is exactly [`BYTES_PER_ROW`] bytes wide and rows never wrap
//! (F36.7, Q172) - only the *bytes shown in* a row ever need an actual read,
//! which the renderer does itself with a plain `FileSource::read`, the same
//! way `text::decode_line`'s caller does.

use std::ops::RangeInclusive;

/// How many bytes one hex row shows (F36.7, Q172): "16 bytes per row,
/// uppercase, a double space after the 8th byte". `top` is always a
/// multiple of this in Hex mode (`Viewer::top`'s own doc comment).
pub const BYTES_PER_ROW: u64 = 16;

/// The printable ASCII range a hex row's right-hand column shows a byte's
/// own character for (F36.7: "0x20-0x7E as itself"); anything outside it
/// shows as `.`.
const PRINTABLE_ASCII: RangeInclusive<u8> = 0x20..=0x7E;

/// How many hex digits a row's offset column needs for a file of `len`
/// bytes (F36.7: "zero-padded to 8 digits, or to as many digits as the
/// file's last offset needs if that is more"). The file's last valid
/// offset is `len - 1` (`saturating_sub`, so `len == 0` doesn't underflow -
/// its own width is never actually used in that case, since an empty file
/// has no rows to format at all, F36.7's own "an empty file has no rows").
pub fn offset_width(len: u64) -> usize {
    let last_offset = len.saturating_sub(1);
    format!("{last_offset:X}").len().max(8)
}

/// How many rows a file of `len` bytes needs (F36.7: "an empty file has no
/// rows"): `ceil(len / BYTES_PER_ROW)`.
pub fn row_count(len: u64) -> u64 {
    len.div_ceil(BYTES_PER_ROW)
}

/// Hex mode's own `max_top` (T133's own task text: "`max_top = rows.
/// saturating_sub(page_lines) * 16`", with `page_lines` read here as a row
/// count instead - [`crate::viewer::PageLayout::page_lines`]'s own doc
/// comment, and this module's own doc comment, have why the field is not
/// renamed): the largest `top` that still leaves a full `page_rows`-row page
/// ending at or before the file's last row, or 0 if the whole file already
/// fits within `page_rows` rows.
pub fn max_top(len: u64, page_rows: u64) -> u64 {
    row_count(len).saturating_sub(page_rows) * BYTES_PER_ROW
}

/// Clamps `top` into `0..=max_top(len, page_rows)` - Hex mode's own
/// counterpart to `text::clamp_top_into` (added during T132's review after a
/// real regression there): unlike that one, this never has to read
/// anything, since every input here is already known precisely (`len` is a
/// plain field read, not a probe that needs re-discovering through a short
/// page the way Text mode's line search does) and the row grid is uniform
/// rather than built from variable-length lines. Used by
/// `ui/viewer_view.rs::show_hex_content` to correct a `top` left stale by a
/// window resize (changing `page_rows`) or a concurrent shrink (F36.9)
/// between renders - the same guard [`Viewer::apply_hex_movement`]
/// (`viewer/mod.rs`) already applies to every movement's own result, so
/// `top` can never actually drift out of bounds in the first place except
/// across a render where neither ran.
///
/// [`Viewer::apply_hex_movement`]: super::Viewer
pub fn clamp_top(top: u64, len: u64, page_rows: u64) -> u64 {
    top.min(max_top(len, page_rows))
}

/// The full, 16-slot hex column's own character width (F36.7's layout): 16
/// two-digit hex cells with a single space between each and one extra after
/// the 8th (`16*2 + 15 + 1`) - always this width, regardless of how few
/// cells a row actually has, since [`format_row`] only ever shrinks the
/// *ASCII* tail for a short row, never the hex column itself (it pads every
/// missing cell with blank space rather than omitting it). Mirrors
/// `compare::hex_rows::FULL_HEX_COLUMN` (T158), which predates this and
/// could not be reused directly (private to that module, over a different
/// unit - weight cells, not a single file's own bytes) - T142 (F36 Finding
/// 41) adds this smaller, single-file copy rather than widening that one's
/// API for it.
const FULL_HEX_COLUMN: usize = (BYTES_PER_ROW as usize) * 2 + (BYTES_PER_ROW as usize - 1) + 1;

/// One full hex row's own character width (F36.7's layout, T142): `width`
/// offset digits, 2 separator spaces, the full 16-slot hex column
/// ([`FULL_HEX_COLUMN`]), 2 more separator spaces, then [`BYTES_PER_ROW`]
/// ASCII characters - the same shape [`format_row`] itself builds, just
/// measured rather than built. Mirrors `compare::hex_rows::row_char_width`.
pub fn row_char_width(width: usize) -> usize {
    width + 2 + FULL_HEX_COLUMN + 2 + BYTES_PER_ROW as usize
}

/// [`row_char_width`] for a row whose ASCII tail has only `cell_count` real
/// characters (clamped to at most [`BYTES_PER_ROW`]) rather than a full
/// row's worth - [`row_char_width`]'s own total, minus exactly the ASCII
/// characters a short row's own tail does not print (`BYTES_PER_ROW -
/// cell_count`). The hex column itself never shrinks ([`FULL_HEX_COLUMN`]'s
/// own doc comment has why). Mirrors `compare::hex_rows::row_char_width_for`.
pub fn row_char_width_for(width: usize, cell_count: usize) -> usize {
    let cell_count = cell_count.min(BYTES_PER_ROW as usize);
    row_char_width(width) - (BYTES_PER_ROW as usize - cell_count)
}

/// The widest row's own real cell count for a file of `len` bytes (T142,
/// mirrors `compare::hex_rows::effective_row_cells`): every row before the
/// last is always a full [`BYTES_PER_ROW`] cells, so only when the *whole*
/// file fits in a single row (`row_count(len) <= 1`) does the real width
/// shrink to `len` itself. Without this, a file shorter than one row would
/// be measured (`row_char_width_for`) as if its one short row were a full
/// 16-cell one - padded with the blank filler cells [`format_row`] always
/// prints up to [`BYTES_PER_ROW`] regardless of how few cells a short row
/// actually has - falsely suggesting hidden content past its own last real
/// byte (showing a horizontal scroll bar, and letting Left/Right/Shift+wheel
/// scroll into that blank filler).
pub fn effective_row_cells(len: u64) -> usize {
    if row_count(len) <= 1 {
        len.min(BYTES_PER_ROW) as usize
    } else {
        BYTES_PER_ROW as usize
    }
}

/// F36 Finding 41's sideways-scroll clamp (T142): `offset` (in character
/// columns) into `0..=row_width - visible_columns` (0 if the whole row
/// already fits in `visible_columns`), given an already-measured `row_width`
/// (e.g. [`row_char_width_for`] with [`effective_row_cells`]'s own real cell
/// count, rather than always assuming a full row). Mirrors
/// `compare::hex_rows::clamp_h_offset_for`.
pub fn clamp_h_offset(offset: u64, row_width: usize, visible_columns: usize) -> u64 {
    let row_width = row_width as u64;
    let max_offset = row_width.saturating_sub(visible_columns as u64);
    offset.min(max_offset)
}

/// `0x20..=0x7E` as itself, anything else as `.` (F36.7).
pub fn ascii_char(byte: u8) -> char {
    if PRINTABLE_ASCII.contains(&byte) {
        byte as char
    } else {
        '.'
    }
}

/// One hex row's exact text (F36.7): the offset in uppercase hex,
/// zero-padded to `width` digits; two spaces; 16 cells of two uppercase hex
/// digits each, one space between cells and one extra space after the 8th
/// cell; a short last row's missing cells shown as spaces (so the ASCII
/// column stays aligned); two more spaces; then one [`ascii_char`] per byte
/// actually present in `bytes`. `bytes.len()` is at most [`BYTES_PER_ROW`] -
/// the caller's own job to ensure (`ui/viewer_view.rs::show_hex_content`
/// never reads more than that many bytes for one row); anything past index
/// [`BYTES_PER_ROW`] is simply never looked at.
pub fn format_row(offset: u64, bytes: &[u8], width: usize) -> String {
    let mut out = format!("{offset:0width$X}");
    out.push_str("  ");
    for i in 0..BYTES_PER_ROW as usize {
        if i > 0 {
            out.push(' ');
            if i == 8 {
                // F36.7: "one more space after the 8th cell".
                out.push(' ');
            }
        }
        match bytes.get(i) {
            Some(byte) => out.push_str(&format!("{byte:02X}")),
            None => out.push_str("  "),
        }
    }
    out.push_str("  ");
    for &byte in bytes.iter().take(BYTES_PER_ROW as usize) {
        out.push(ascii_char(byte));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewer::source::{FileSource, SyntheticSource, PAGE_SIZE};
    use crate::viewer::{text, ViewMode, Viewer, ViewerAction};
    use std::path::PathBuf;

    /// F36.7's first worked example, byte for byte: bytes 00-0F at offset
    /// 0x10.
    #[test]
    fn format_row_example_sixteen_sequential_bytes() {
        let bytes: Vec<u8> = (0u8..16).collect();
        assert_eq!(
            format_row(0x10, &bytes, 8),
            "00000010  00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F  ................"
        );
    }

    /// F36.7's second worked example, byte for byte: `"Hello, world!"` plus
    /// LF (14 bytes) at offset 0 - a short last row, with the two missing
    /// cells shown as 8 spaces total and the ASCII column only as long as
    /// the bytes actually present.
    #[test]
    fn format_row_example_short_last_row() {
        let bytes = b"Hello, world!\n";
        assert_eq!(bytes.len(), 14);
        let row = format_row(0, bytes, 8);
        // The task text's own wording: the two missing cells with their
        // separators, then the usual two trailing spaces, is 8 spaces in
        // total between the last real cell (`0A`) and the ASCII column.
        let prefix = "00000000  48 65 6C 6C 6F 2C 20 77  6F 72 6C 64 21 0A";
        let suffix = "Hello, world!.";
        let expected = format!("{prefix}{}{suffix}", " ".repeat(8));
        assert_eq!(row, expected);
    }

    /// `offset_width` gives 8 for 0, 1 and `0x1_0000_0000`, and 9 for
    /// `0x1_0000_0001` (F36.7's own task text, verbatim).
    #[test]
    fn offset_width_examples() {
        assert_eq!(offset_width(0), 8);
        assert_eq!(offset_width(1), 8);
        assert_eq!(offset_width(0x1_0000_0000), 8);
        assert_eq!(offset_width(0x1_0000_0001), 9);
    }

    /// An empty file has 0 rows, and 17 bytes give 2 rows.
    #[test]
    fn row_count_examples() {
        assert_eq!(row_count(0), 0);
        assert_eq!(row_count(17), 2);
        assert_eq!(row_count(16), 1);
    }

    /// `ascii_char` of 0x7F, 0x80 and 0xFF is `.`.
    #[test]
    fn ascii_char_non_printable_examples() {
        assert_eq!(ascii_char(0x7F), '.');
        assert_eq!(ascii_char(0x80), '.');
        assert_eq!(ascii_char(0xFF), '.');
        assert_eq!(ascii_char(0x20), ' ');
        assert_eq!(ascii_char(0x7E), '~');
    }

    /// T142 (F36 Finding 41): `row_char_width` must equal `format_row`'s own
    /// *actual* printed length for a full 16-byte row, at both an 8-digit
    /// and a wider offset width.
    #[test]
    fn row_char_width_matches_format_row_for_a_full_row() {
        let bytes: Vec<u8> = (0u8..16).collect();
        assert_eq!(row_char_width(8), format_row(0, &bytes, 8).chars().count());
        assert_eq!(row_char_width(9), format_row(0, &bytes, 9).chars().count());
    }

    /// T142: `row_char_width_for` must equal `format_row`'s own actual
    /// printed length for a short last row (F36.7's own 14-byte example),
    /// where only the ASCII tail shrinks, never the hex column.
    #[test]
    fn row_char_width_for_matches_format_row_for_a_short_last_row() {
        let bytes = b"Hello, world!\n";
        assert_eq!(
            row_char_width_for(8, bytes.len()),
            format_row(0, bytes, 8).chars().count()
        );
    }

    /// T142: `effective_row_cells` is the file's own byte count when the
    /// whole file fits in one row, and a full 16 once there is more than one
    /// row - mirrors `compare::hex_rows::effective_row_cells`'s own rule.
    #[test]
    fn effective_row_cells_examples() {
        assert_eq!(effective_row_cells(0), 0);
        assert_eq!(effective_row_cells(4), 4);
        assert_eq!(effective_row_cells(16), 16);
        assert_eq!(
            effective_row_cells(17),
            16,
            "a second, short row is never the widest one"
        );
    }

    /// T142: `clamp_h_offset` - offset 0 stays 0 ("Left at offset 0 does
    /// nothing"), and a large requested offset clamps to `row_width -
    /// visible_columns` ("Right stops at the clamp").
    #[test]
    fn clamp_h_offset_examples() {
        let row_width = row_char_width(8) as u64;
        assert_eq!(clamp_h_offset(0, row_width as usize, 40), 0);
        assert_eq!(
            clamp_h_offset(row_width, row_width as usize, 40),
            row_width - 40,
            "must clamp to the row's own width minus the visible columns"
        );
        assert_eq!(
            clamp_h_offset(1_000_000, row_width as usize, 40),
            row_width - 40,
            "a huge request still only clamps to the same bound"
        );
        assert_eq!(
            clamp_h_offset(5, row_width as usize, 1_000_000),
            0,
            "the whole row already fitting clamps every offset down to 0"
        );
    }

    /// Hex `Bottom` with `page_lines` 10 on a 1000-byte file gives `top`
    /// 848 (63 rows, minus 10, times 16) - T133's own worked example,
    /// through the real `Viewer::apply`.
    #[test]
    fn hex_bottom_example() {
        let source = FileSource::new(Box::new(std::io::Cursor::new(vec![0u8; 1000])), 1000);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.bin"), source);
        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Hex);
        viewer.note_layout(10, 0, false);
        viewer.apply(ViewerAction::Bottom);
        assert_eq!(viewer.top, 848);
    }

    /// `LineDown` at `max_top` does nothing.
    #[test]
    fn hex_line_down_at_max_top_does_nothing() {
        let source = FileSource::new(Box::new(std::io::Cursor::new(vec![0u8; 1000])), 1000);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.bin"), source);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.note_layout(10, 0, false);
        viewer.apply(ViewerAction::Bottom);
        let at_max = viewer.top;
        viewer.apply(ViewerAction::LineDown);
        assert_eq!(viewer.top, at_max);
    }

    /// `max_top`/`clamp_top`: a `top` left stale after the file shrank (so
    /// the real `max_top` is now smaller) is clamped down, not left past
    /// the new end.
    #[test]
    fn clamp_top_pulls_a_stale_top_back_into_bounds() {
        assert_eq!(max_top(1000, 10), 848);
        assert_eq!(clamp_top(900, 1000, 10), 848);
        assert_eq!(
            clamp_top(800, 1000, 10),
            800,
            "already in bounds: unchanged"
        );
        assert_eq!(
            clamp_top(0, 0, 10),
            0,
            "an empty file's only valid top is 0"
        );
    }

    /// F36.8's two worked examples, through the real `Viewer::apply`: for a
    /// file of 8-byte lines `line 00`...`line 99`, each ending in LF, Text
    /// at `line 12` (offset 96) gives Hex row `00000060` (96), and F2 again
    /// gives Text at `line 12`; Text at `line 13` (offset 104) gives Hex row
    /// `00000060` too, and F2 again gives Text at `line 12` (not back to
    /// 104) - and F2 twice from any Text position lands on a line start.
    #[test]
    fn f36_8_worked_examples_round_trip_through_toggle_mode() {
        let mut text = String::new();
        for n in 0..100u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let bytes = text.into_bytes();
        assert_eq!(bytes.len(), 800, "every line must be exactly 8 bytes");

        let mut from_12 = Viewer::from_source(
            1,
            PathBuf::from(r"D:\x\lines.txt"),
            FileSource::new(Box::new(std::io::Cursor::new(bytes.clone())), 800),
        );
        from_12.top = 96;
        from_12.apply(ViewerAction::ToggleMode);
        assert_eq!(from_12.mode, ViewMode::Hex);
        assert_eq!(from_12.top, 96, "already a multiple of 16");
        from_12.apply(ViewerAction::ToggleMode);
        assert_eq!(from_12.mode, ViewMode::Text);
        assert_eq!(from_12.top, 96);

        let mut from_13 = Viewer::from_source(
            2,
            PathBuf::from(r"D:\x\lines.txt"),
            FileSource::new(Box::new(std::io::Cursor::new(bytes)), 800),
        );
        from_13.top = 104; // "line 13"'s own start.
        from_13.apply(ViewerAction::ToggleMode);
        assert_eq!(from_13.mode, ViewMode::Hex);
        assert_eq!(from_13.top, 96, "104 rounds down to 96, the row holding it");
        from_13.apply(ViewerAction::ToggleMode);
        assert_eq!(from_13.mode, ViewMode::Text);
        assert_eq!(
            from_13.top, 96,
            "F2 again from row 96 lands on \"line 12\", not back on \"line 13\""
        );
    }

    /// T133 fix round 2 (code review MINOR): the test above only ever
    /// starts from two positions (96 and 104) in a file whose lines are all
    /// a uniform 8 bytes - too narrow to catch a rounding/line-search
    /// mismatch for irregular line lengths. This instead walks *every* real
    /// display-line start (via [`text::line_at`], following the chain of
    /// `next` offsets from 0 - the source of truth F36.8's own rounding
    /// rule is checked against, rather than any hand-computed offset) in a
    /// file with mixed line lengths, including one long enough to trigger a
    /// 1024-byte hard split (Q170), and checks F36.8's own "F2 twice from
    /// any Text position lands on a line start" rule holds from every one
    /// of them: F2, F2 always lands on one of those real starts, and never
    /// past where it began.
    #[test]
    fn f2_twice_from_every_real_line_start_lands_on_a_line_start_with_mixed_line_lengths() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"short\n");
        bytes.extend_from_slice(b"a bit longer than that one\n");
        bytes.extend(std::iter::repeat_n(b'x', 2050)); // No LF: triggers a hard split.
        bytes.push(b'\n');
        bytes.extend_from_slice(b"tiny\n");
        bytes.extend_from_slice(b"another one here, of medium length\n");
        bytes.push(b'z'); // A final, unterminated line at EOF.
        let len = bytes.len() as u64;

        let mut starts = vec![0u64];
        {
            let mut probe = FileSource::new(Box::new(std::io::Cursor::new(bytes.clone())), len);
            let mut pos = 0u64;
            while pos < len {
                let line = text::line_at(&mut probe, pos).expect("line_at");
                if line.next <= pos {
                    break;
                }
                pos = line.next;
                if pos < len {
                    starts.push(pos);
                }
            }
        }
        assert!(
            starts.len() > 4,
            "fixture must have several real display lines, got {starts:?}"
        );

        for &start in &starts {
            let source = FileSource::new(Box::new(std::io::Cursor::new(bytes.clone())), len);
            let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\mixed.txt"), source);
            viewer.top = start;

            viewer.apply(ViewerAction::ToggleMode);
            assert_eq!(viewer.mode, ViewMode::Hex);
            viewer.apply(ViewerAction::ToggleMode);
            assert_eq!(viewer.mode, ViewMode::Text);

            assert!(
                starts.contains(&viewer.top),
                "F2 twice from {start} must land on a real display-line start, got {}",
                viewer.top
            );
            assert!(
                viewer.top <= start,
                "F2 twice must round down, never up: from {start}, got {}",
                viewer.top
            );
        }
    }

    /// An 8 GiB `SyntheticSource` (64-byte lines, F36.9): opening it,
    /// `Bottom` in Text, switching to Hex, and formatting every row of the
    /// resulting page reads under 2 MiB in total, no single read exceeds
    /// `PAGE_SIZE`, and the last row's own offset is `1FFFFFFF0`.
    #[test]
    fn eight_gib_synthetic_source_bottom_then_hex_stays_within_the_paging_budget() {
        let len = 8u64 * 1024 * 1024 * 1024;
        let synth = SyntheticSource::new(len);
        let stats = synth.stats();
        let source = FileSource::new(Box::new(synth), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\synthetic.bin"), source);

        // 60 lines of 64 bytes each is one window-full (matches `text.rs`'s
        // own sibling test's fixture).
        viewer.note_layout(60, 0, false);
        viewer.apply(ViewerAction::Bottom);
        assert!(viewer.error.is_none(), "Bottom must not fail");
        assert_eq!(viewer.top, len - 60 * 64);

        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Hex);
        assert_eq!(viewer.top, len - 60 * 64, "already a multiple of 16");

        let width = offset_width(len);
        let rows = (60 * 64) / BYTES_PER_ROW; // The same window-full, in rows.
        let mut last_row_text = String::new();
        for i in 0..rows {
            let offset = viewer.top + i * BYTES_PER_ROW;
            let row_len = (len - offset).min(BYTES_PER_ROW) as usize;
            let row_bytes = viewer.source.read(offset, row_len).expect("read");
            last_row_text = format_row(offset, &row_bytes, width);
        }
        assert!(
            last_row_text.starts_with("1FFFFFFF0  "),
            "got {last_row_text:?}"
        );

        assert!(
            stats.bytes_read.get() < 2 * 1024 * 1024,
            "handed out {} bytes, expected under 2 MiB",
            stats.bytes_read.get()
        );
        assert!(stats.max_single_read.get() <= PAGE_SIZE);
    }
}
