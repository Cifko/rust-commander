//! Text-mode line splitting and decoding for the built-in viewer (F36.6,
//! T132): pure, egui-free logic over a [`FileSource`] (never the whole file
//! at once, per F36.9) that `viewer/mod.rs::Viewer::apply`/`scroll_to_fraction`
//! and `ui/viewer_view.rs`'s renderer both build on. Every call here reads at
//! most a handful of [`MAX_LINE_BYTES`]-ish bytes, never more - [`line_at`]'s
//! own doc comment has its exact shape (normally [`MAX_LINE_BYTES`] + 1
//! bytes in one read, plus a second, 1-byte read in one narrow CRLF-at-
//! boundary case, T132 fix round 3); [`prev_line_start`]'s is a little wider
//! still (T132 fix round 4's own doc comment) and can in turn call
//! `line_at` once more right near the file's start. (`FileSource::read`
//! itself never asks the underlying reader for more than one
//! [`crate::viewer::PAGE_SIZE`] page at a time, so none of this adds any new
//! I/O shape of its own.)
//!
//! A *display line* ([`DisplayLine`]) is the unit Up/Down and the scroll
//! model (Q171) move by: it ends at an LF (CRLF's CR is dropped, F36.6), at
//! EOF, or - for a run of [`MAX_LINE_BYTES`] bytes with no LF - at a hard
//! split (Q170), never inside a UTF-8 character ([`line_at`]'s own doc
//! comment has the exact rule). [`is_hard_split`] tells that last case apart
//! from the other two so `ui/viewer_view.rs`'s renderer can mark it with a
//! muted `↩` (T141, F36 Finding 40) rather than let it read as a real line
//! break. [`decode_line`] turns one display line's raw bytes into what
//! F36.6 says it shows: lossy UTF-8, a hidden leading BOM, expanded TABs and
//! `·` for the other control characters.

use std::io;
use std::ops::Range;

use super::source::FileSource;

/// A display line is split at this many bytes if no LF is found first
/// (F36.6, Q170): "A line longer than 1024 bytes is split into display lines
/// of at most 1024 bytes each, never inside a UTF-8 character."
pub const MAX_LINE_BYTES: usize = 1024;

/// A TAB expands to the next multiple of this many columns (F36.6).
pub const TAB_WIDTH: usize = 8;

/// One display line's byte range, as returned by [`line_at`]: `[start,
/// content_end)` is what [`decode_line`] shows, and `next` is where the
/// following display line starts. `content_end == next` at a hard split or
/// at EOF with no trailing LF (there is no terminator to skip over);
/// otherwise `next` is one past the LF that ended this line (`content_end`
/// itself already excludes a CRLF's CR, and the LF itself is never shown
/// either, F36.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayLine {
    pub start: u64,
    pub content_end: u64,
    pub next: u64,
}

/// The display line that starts at `start` (F36.6/Q170). Reads up to
/// [`MAX_LINE_BYTES`] + 1 bytes from `start` - that one extra byte is never
/// itself shown, but it is searched for an LF right alongside the first
/// [`MAX_LINE_BYTES`] (T132 fix round 2, code review MINOR: an LF sitting
/// exactly at index [`MAX_LINE_BYTES`] - the content of a line exactly
/// [`MAX_LINE_BYTES`] bytes long, LF-terminated - used to be missed by a
/// search that only covered the first [`MAX_LINE_BYTES`] bytes, spuriously
/// hard-splitting such a line and, worse, spuriously CR-stripping and
/// re-finding that same LF as an extra, blank display line right after it
/// when the line being split was itself a CRLF line one byte shorter). What
/// that one extra byte still *does* let this tell apart without a second
/// read, now purely through how many bytes actually came back rather than
/// through how far the LF search reached, is "the file ends exactly at
/// `start + MAX_LINE_BYTES` with no LF" (the EOF case just below) from "the
/// file keeps going past there with no LF yet" (the hard-split case).
///
/// - If an LF is found within the bytes read (up to [`MAX_LINE_BYTES`] + 1 of
///   them), the line ends there: `content_end` is the LF's position, moved
///   back one if the byte right before it is a CR (so a CRLF's CR is never
///   shown either), and `next` is the byte right after the LF.
/// - Otherwise, if fewer than [`MAX_LINE_BYTES`] + 1 bytes came back, the
///   file ended first: `content_end == next ==` the file's end.
/// - Otherwise, if the byte right at [`MAX_LINE_BYTES`] is a CR, one more
///   byte is read (at `start + MAX_LINE_BYTES + 1`, one past everything read
///   above) to check for the LF it would pair with (T132 fix round 3, code
///   review MINOR): found, the line ends there exactly like any other CRLF
///   line (`content_end == start + MAX_LINE_BYTES`, dropping the CR; `next`
///   is two further, past the LF) instead of being hard-split on top of the
///   CR.
/// - Otherwise (no LF anywhere in the [`MAX_LINE_BYTES`] + 1 bytes read, and
///   the file keeps going), the line is hard-split at `start +
///   MAX_LINE_BYTES`, walked back by at most 3 bytes while the byte right at
///   the candidate split point is a UTF-8 continuation byte (`0b10xx_xxxx`),
///   the standard "round down to a char boundary" check, applied to the one
///   extra byte this read already has in hand, so the split never lands
///   inside a multi-byte character. `content_end == next` here too, since a
///   hard split has no terminator of its own to skip.
pub fn line_at(src: &mut FileSource, start: u64) -> io::Result<DisplayLine> {
    let bytes = src.read(start, MAX_LINE_BYTES + 1)?;
    if let Some(lf_pos) = bytes.iter().position(|&b| b == b'\n') {
        let abs_lf = start + lf_pos as u64;
        let content_end = if lf_pos > 0 && bytes[lf_pos - 1] == b'\r' {
            abs_lf - 1
        } else {
            abs_lf
        };
        let next = abs_lf + 1;
        return Ok(DisplayLine {
            start,
            content_end,
            next,
        });
    }
    if bytes.len() <= MAX_LINE_BYTES {
        let end = start + bytes.len() as u64;
        return Ok(DisplayLine {
            start,
            content_end: end,
            next: end,
        });
    }
    // T132 fix round 3 (code review MINOR): a CRLF whose CR lands exactly at
    // index `MAX_LINE_BYTES` - the very last byte this read covers - has its
    // LF one byte further still, just outside the `MAX_LINE_BYTES + 1` bytes
    // already read above (the same off-by-one shape fix round 2 already
    // fixed for an LF sitting right at that index, just one byte earlier).
    // Check for it with one extra, tiny read rather than hard-splitting
    // right on top of the CR and then re-finding that same LF as a second,
    // spurious, zero-length display line right after it (the hard split
    // would already have consumed the CR, leaving nothing of this line
    // before the LF the very next call would find).
    if bytes[MAX_LINE_BYTES] == b'\r' {
        let probe = src.read(start + MAX_LINE_BYTES as u64 + 1, 1)?;
        if probe.first() == Some(&b'\n') {
            let end = start + MAX_LINE_BYTES as u64;
            return Ok(DisplayLine {
                start,
                content_end: end,
                next: end + 2,
            });
        }
    }
    let mut split = MAX_LINE_BYTES;
    let mut backed = 0u8;
    while backed < 3 && split > 0 && is_utf8_continuation(bytes[split]) {
        split -= 1;
        backed += 1;
    }
    let end = start + split as u64;
    Ok(DisplayLine {
        start,
        content_end: end,
        next: end,
    })
}

/// Whether the display line `line` ended at a 1024-byte hard split rather
/// than a real LF or EOF (T141, F36 Finding 40, Q170) - the mark
/// `ui/viewer_view.rs`'s renderer draws a muted `↩` for, so a long run with
/// no LF (e.g. a minified file) doesn't read like it has real line breaks.
/// `content_end == next` is true of both a hard split and EOF-with-no-
/// trailing-LF (`line_at`'s own doc comment has why - neither has a
/// terminator of its own to skip over); `next < len` tells them apart, since
/// only a hard split still has more file past it. `len` is the file's
/// length at the time `line` was built (not re-read here), the same value
/// the caller's own `line_at` call already had in hand.
pub fn is_hard_split(line: &DisplayLine, len: u64) -> bool {
    line.content_end == line.next && line.next < len
}

/// The start of the display line right before the one that starts at
/// `start` (F36.5's Up/PageUp, Q171). `start` is always itself a display
/// line's own start (an invariant `Viewer` keeps, not checked here).
///
/// 0 always stays 0. Otherwise this searches back from `start - 2` (so an LF
/// right at `start - 1`, which ended the *previous* line and so is not part
/// of it, is skipped) for an LF, through up to 3 + [`MAX_LINE_BYTES`] bytes
/// (T132 fix round 4, code review MINOR: widened from [`MAX_LINE_BYTES`] + 1,
/// round 2's own width - a CRLF line whose content is exactly
/// [`MAX_LINE_BYTES`] long now spans [`MAX_LINE_BYTES`] + 2 bytes, one more
/// than round 2's width accounted for, since round 3 taught [`line_at`] to
/// make one extra, tiny read right past its own [`MAX_LINE_BYTES`] + 1 to
/// find such a line's LF; this stays wide enough to still reach the real LF
/// *before* such a line, one byte further back than round 2's window
/// reached). Found, the result is the byte right after that LF.
///
/// Not found - every byte searched, right back to this call's own `start`,
/// was free of any LF - two different cases:
/// - If the search reached all the way back to byte 0 with nothing found
///   (T132 fix round 4, code review MINOR), the line right before `start`
///   can only be the file's very first line, starting at 0 - but *only* if
///   it actually reaches `start`: [`line_at`] is asked the same question
///   going forward, from 0, and its own `next` is compared against `start`
///   rather than assumed, so this never has to guess (unlike the hard-split
///   fallback just below, which does, and is read when this isn't the case,
///   e.g. `start` sitting at the file's *third* hard-split boundary, two
///   boundaries past the actual, closer-than-`3 + MAX_LINE_BYTES` byte 0).
/// - Otherwise, the result is `start - MAX_LINE_BYTES` moved forward to a
///   UTF-8 boundary (the same split [`line_at`] would have produced, read
///   from the other side - Q170/Q171 accept that a line over
///   [`MAX_LINE_BYTES`] can therefore split at a slightly different point
///   depending on which direction it's reached from), or 0 if that
///   underflows.
pub fn prev_line_start(src: &mut FileSource, start: u64) -> io::Result<u64> {
    if start == 0 {
        return Ok(0);
    }
    let window_start = start.saturating_sub(3 + MAX_LINE_BYTES as u64);
    let window_len = (start - 1).saturating_sub(window_start) as usize;
    if window_len > 0 {
        let bytes = src.read(window_start, window_len)?;
        if let Some(j) = bytes.iter().rposition(|&b| b == b'\n') {
            return Ok(window_start + j as u64 + 1);
        }
    }
    if window_start == 0 {
        // The whole file from byte 0 up to `start` was just searched above
        // with no LF found anywhere in it - the line right before `start`,
        // if there even is a real line boundary there at all rather than an
        // arbitrary hard split, can only be the file's own first line. Ask
        // `line_at` the same question from the other direction instead of
        // guessing a hard-split point below that may not exist for a file
        // this short (T132 fix round 4, code review MINOR: this exact gap -
        // a file whose first line is exactly `MAX_LINE_BYTES` content bytes
        // plus a trailing LF or CRLF - used to fall through to that guess
        // and land 1-2 bytes short of 0).
        if line_at(src, 0)?.next == start {
            return Ok(0);
        }
    }
    let fallback = start.saturating_sub(MAX_LINE_BYTES as u64);
    if fallback == 0 {
        return Ok(0);
    }
    move_forward_to_utf8_boundary(src, fallback)
}

/// The start of the display line that contains byte `offset` - "a LF
/// belongs to the line it ends" (F36.6/T132's own task text), so an LF at
/// `offset` gives the start of the line it terminates, not the line right
/// after it. Implemented as [`prev_line_start`] of `offset + 1`: searching
/// back from `offset + 1 - 2 == offset - 1` for an LF finds the previous
/// line's own terminator when `offset` itself is an LF (giving the start of
/// the line that LF ends), and otherwise the most recent LF at or before
/// `offset` (giving the start of the line `offset` falls inside).
///
/// This inherits [`prev_line_start`]'s own fallback for an `offset` landing
/// deep inside a long LF-less run - more than 3 + [`MAX_LINE_BYTES`] bytes
/// back from the nearest real line start - with no LF to find at all: the
/// line start it returns there is a *backward* hard-split boundary (`offset`
/// rounded down to a UTF-8 boundary near `offset - MAX_LINE_BYTES`), which
/// does not generally equal the boundary a forward hard split from that
/// line's true start would have produced at the same byte distance. Q170/
/// Q171 accept this (a line over [`MAX_LINE_BYTES`] can split at a slightly
/// different point depending on which direction it's reached from) - it is
/// not a bug this function needs to, or can, hide.
pub fn line_start_containing(src: &mut FileSource, offset: u64) -> io::Result<u64> {
    prev_line_start(src, offset + 1)
}

/// Clamps `top` into `0..len` whenever it has landed at or past the file's
/// *current* length - `top` unchanged if it's already `< len`, otherwise the
/// start of the display line containing the file's last byte (0 for an
/// empty file). T132 fix round 4 (code review MINOR): extracted out of
/// `ui/viewer_view.rs::show_text_content`'s own fast path for this exact
/// case (a file that just shrank out from under `top`, discovered by
/// `FileSource` only partway through a read, never up front, F36.9's
/// concurrent-shrink case) so that fast path - jumping straight to the right
/// spot in one bounded step, rather than leaving a caller's own
/// backward-correction loop to crawl there one display line
/// (~[`MAX_LINE_BYTES`] bytes) at a time, which could otherwise take
/// millions of iterations for a file that shrank by gigabytes while `top`
/// was deep into its old, now-gone end - has a focused unit test of its own,
/// independent of `FileSource`'s own, unrelated shrink-convergence behaviour
/// (round 2's own loop-bound test exercised the two tangled together, and so
/// could not tell them apart - this round's own doc comment on that test has
/// why that matters).
pub fn clamp_top_into(src: &mut FileSource, top: u64) -> io::Result<u64> {
    let len = src.len();
    if top < len {
        return Ok(top);
    }
    if len == 0 {
        Ok(0)
    } else {
        line_start_containing(src, len - 1)
    }
}

/// Whether `byte` is a UTF-8 continuation byte (`0b10xx_xxxx`) - never a
/// character's first byte, so a split must never land right on one.
fn is_utf8_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

/// Moves `pos` forward over at most 3 UTF-8 continuation bytes, so a
/// fallback split point that landed inside a multi-byte character (Q170)
/// moves to that character's own first byte instead - the same "round to a
/// boundary" rule [`line_at`]'s hard split uses, read in the other
/// direction. Reads at most 3 bytes (`PAGE_SIZE` is never in reach of this
/// small a request once the first byte's page is cached, so this costs
/// nothing extra in practice).
fn move_forward_to_utf8_boundary(src: &mut FileSource, pos: u64) -> io::Result<u64> {
    let probe = src.read(pos, 3)?;
    let mut shift = 0u64;
    for &byte in &probe {
        if is_utf8_continuation(byte) {
            shift += 1;
        } else {
            break;
        }
    }
    Ok(pos + shift)
}

/// One token [`decode_line_mapped`] turned from input bytes into output
/// characters: `bytes` is that token's range in the *input* `bytes` slice
/// passed to [`decode_line_mapped`] (not shifted by anything the line's own
/// caller might add, e.g. [`DisplayLine::start`]), and `chars` is the range
/// of `char` *positions* (not byte offsets) it became in the output
/// `String` - `out.chars().skip(chars.start).take(chars.len())` is that
/// token's own slice of the output. A BOM's `chars` range is empty (it
/// produces no output at all); a TAB's spans 1-8 (how many columns it
/// expanded to); every other token - one real `char`, or one maximal
/// invalid byte sequence folded to one U+FFFD - spans exactly 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharSpan {
    pub bytes: Range<usize>,
    pub chars: Range<usize>,
}

/// Decodes one display line's raw content bytes into what F36.6 says is
/// shown: a leading UTF-8 BOM (`EF BB BF`) dropped, but only when
/// `at_file_start` (the line's `start == 0`) - a BOM is never hidden
/// anywhere else, since it would just be three ordinary bytes there; the
/// standard `String::from_utf8_lossy` rule for anything that isn't valid
/// UTF-8 (one U+FFFD `�` per maximal invalid byte sequence); a TAB expanded
/// to the next multiple of [`TAB_WIDTH`] columns, counted in characters from
/// the start of the (BOM-stripped) line; and every other C0 control
/// character, DEL (U+007F) and the C1 controls (U+0080-U+009F) shown as `·`
/// (U+00B7). T152 (F37): a thin wrapper around [`decode_line_mapped`], kept
/// around since most callers never need its byte/char mapping.
pub fn decode_line(bytes: &[u8], at_file_start: bool) -> String {
    decode_line_mapped(bytes, at_file_start).0
}

/// [`decode_line`]'s own decoding, plus one [`CharSpan`] per input token
/// mapping its byte range in `bytes` to the range of output `char`s it
/// became (T152, F37 - the file-compare window aligns characters inside a
/// differing region by this same mapping). The returned `String` is always
/// identical to what [`decode_line`] on the same arguments gives - this
/// reimplements `String::from_utf8_lossy`'s own chunking (a maximal valid
/// run, then a maximal invalid run, alternating) via `str::from_utf8`'s
/// `Utf8Error::valid_up_to`/`error_len` rather than calling it directly,
/// since nothing public exposes *where* each lossy replacement came from
/// otherwise.
///
/// Note one easily-missed consequence of "maximal invalid *sequence*": two
/// bytes that are each independently invalid as a lead byte (as opposed to
/// one lead byte followed by too few/wrong continuation bytes) are two
/// separate maximal invalid sequences, not one - `std::str::from_utf8`
/// reports each as its own, length-1 error, so each gets its own `CharSpan`
/// and its own U+FFFD (verified against `String::from_utf8_lossy` itself:
/// `[0xFF, 0xFE]` decodes to *two* U+FFFD, not one).
pub fn decode_line_mapped(bytes: &[u8], at_file_start: bool) -> (String, Vec<CharSpan>) {
    let (bom_len, rest) = if at_file_start && bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (3usize, &bytes[3..])
    } else {
        (0usize, bytes)
    };

    let mut out = String::with_capacity(bytes.len());
    let mut spans = Vec::new();
    if bom_len > 0 {
        spans.push(CharSpan {
            bytes: 0..bom_len,
            chars: 0..0,
        });
    }

    let mut column = 0usize;
    let mut char_count = 0usize;
    let mut offset = 0usize;
    let mut remaining = rest;
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                push_chars(
                    valid,
                    bom_len + offset,
                    &mut out,
                    &mut column,
                    &mut char_count,
                    &mut spans,
                );
                break;
            }
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                if valid_up_to > 0 {
                    let valid = std::str::from_utf8(&remaining[..valid_up_to]).unwrap_or("");
                    push_chars(
                        valid,
                        bom_len + offset,
                        &mut out,
                        &mut column,
                        &mut char_count,
                        &mut spans,
                    );
                }
                let error_len = error.error_len().unwrap_or(remaining.len() - valid_up_to);
                let bad_start = bom_len + offset + valid_up_to;
                out.push('\u{FFFD}');
                spans.push(CharSpan {
                    bytes: bad_start..bad_start + error_len,
                    chars: char_count..char_count + 1,
                });
                char_count += 1;
                column += 1;
                let consumed = valid_up_to + error_len;
                offset += consumed;
                remaining = &remaining[consumed..];
            }
        }
    }
    (out, spans)
}

/// [`decode_line_mapped`]'s own per-char loop over one maximal *valid* UTF-8
/// run: TAB-expands, middle-dot-substitutes or passes each `char` through
/// unchanged exactly like [`decode_line`]'s old direct loop over
/// `decoded.chars()` did, while recording one [`CharSpan`] per char (pushed
/// to `out`/`spans`, `column`/`char_count` threaded through across calls so
/// a TAB right after an invalid-byte run still expands from the right
/// column). `base_byte_offset` is where `valid` starts in
/// [`decode_line_mapped`]'s own input `bytes` (already shifted by a hidden
/// BOM's length, if any).
fn push_chars(
    valid: &str,
    base_byte_offset: usize,
    out: &mut String,
    column: &mut usize,
    char_count: &mut usize,
    spans: &mut Vec<CharSpan>,
) {
    let mut byte_offset = base_byte_offset;
    for ch in valid.chars() {
        let char_len = ch.len_utf8();
        if ch == '\t' {
            let spaces = TAB_WIDTH - (*column % TAB_WIDTH);
            for _ in 0..spaces {
                out.push(' ');
            }
            spans.push(CharSpan {
                bytes: byte_offset..byte_offset + char_len,
                chars: *char_count..*char_count + spaces,
            });
            *char_count += spaces;
            *column += spaces;
        } else if is_shown_as_middle_dot(ch) {
            out.push('\u{B7}');
            spans.push(CharSpan {
                bytes: byte_offset..byte_offset + char_len,
                chars: *char_count..*char_count + 1,
            });
            *char_count += 1;
            *column += 1;
        } else {
            out.push(ch);
            spans.push(CharSpan {
                bytes: byte_offset..byte_offset + char_len,
                chars: *char_count..*char_count + 1,
            });
            *char_count += 1;
            *column += 1;
        }
        byte_offset += char_len;
    }
}

/// F36.6: every C0 control character besides TAB, DEL, and the C1 controls
/// (U+0080-U+009F) - shown as `·` rather than themselves or a U+FFFD.
fn is_shown_as_middle_dot(ch: char) -> bool {
    let code = ch as u32;
    code <= 0x1F || code == 0x7F || (0x80..=0x9F).contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewer::source::{SyntheticSource, PAGE_SIZE};
    use std::io::Cursor;
    use std::path::PathBuf;

    fn source_of(bytes: &[u8]) -> FileSource {
        let len = bytes.len() as u64;
        FileSource::new(Box::new(Cursor::new(bytes.to_vec())), len)
    }

    /// `"a\r\nb\nc"` gives lines `{0,1,3}`, `{3,4,5}`, `{5,6,6}`.
    #[test]
    fn line_at_splits_on_lf_and_drops_a_crlf_cr() {
        let mut source = source_of(b"a\r\nb\nc");
        let len = source.len();
        let first = line_at(&mut source, 0).expect("line_at");
        assert_eq!(
            first,
            DisplayLine {
                start: 0,
                content_end: 1,
                next: 3
            }
        );
        let second = line_at(&mut source, 3).expect("line_at");
        assert_eq!(
            second,
            DisplayLine {
                start: 3,
                content_end: 4,
                next: 5
            }
        );
        assert_eq!(
            line_at(&mut source, 5).expect("line_at"),
            DisplayLine {
                start: 5,
                content_end: 6,
                next: 6
            }
        );
        // T141 (F36 Finding 40): neither an ordinary CRLF line (`first`,
        // dropped CR included) nor an ordinary bare-LF line (`second`) is a
        // hard split - both end at a real line terminator with plenty of
        // file left after them, the opposite of what `is_hard_split` must
        // tell apart from a 1024-byte hard split.
        assert!(!is_hard_split(&first, len), "{first:?}");
        assert!(!is_hard_split(&second, len), "{second:?}");
    }

    /// `prev_line_start` of 5 is 3, of 3 is 0, of 0 is 0.
    #[test]
    fn prev_line_start_walks_back_one_line_at_a_time() {
        let mut source = source_of(b"a\r\nb\nc");
        assert_eq!(prev_line_start(&mut source, 5).expect("prev"), 3);
        assert_eq!(prev_line_start(&mut source, 3).expect("prev"), 0);
        assert_eq!(prev_line_start(&mut source, 0).expect("prev"), 0);
    }

    /// `line_start_containing` of 4 is 3 (byte 4 is the LF ending the "b"
    /// line, which started at 3), and of 1 (the CR) is 0.
    #[test]
    fn line_start_containing_an_lf_gives_the_line_it_ends() {
        let mut source = source_of(b"a\r\nb\nc");
        assert_eq!(line_start_containing(&mut source, 4).expect("lsc"), 3);
        assert_eq!(line_start_containing(&mut source, 1).expect("lsc"), 0);
    }

    /// A BOM is hidden only right at the file's start.
    #[test]
    fn bom_is_hidden_only_at_file_start() {
        let bom_and_text = [0xEFu8, 0xBB, 0xBF, b'h', b'i'];
        assert_eq!(decode_line(&bom_and_text, true), "hi");
        assert_eq!(decode_line(&bom_and_text, false), "\u{FEFF}hi");
    }

    /// `6F 6B 20 FF FE 20 65 6E 64` gives `"ok \u{FFFD}\u{FFFD} end"`, and
    /// `E2 82` at EOF gives one U+FFFD - the standard `from_utf8_lossy` rule.
    #[test]
    fn lossy_decoding_examples() {
        let bytes = [0x6Fu8, 0x6B, 0x20, 0xFF, 0xFE, 0x20, 0x65, 0x6E, 0x64];
        assert_eq!(decode_line(&bytes, false), "ok \u{FFFD}\u{FFFD} end");
        assert_eq!(decode_line(&[0xE2, 0x82], false), "\u{FFFD}");
    }

    /// `"日本語 שלום مرحبا 👍 e\u{301}"` round-trips unchanged.
    #[test]
    fn unicode_text_round_trips() {
        let text = "日本語 שלום مرحبا 👍 e\u{301}";
        assert_eq!(decode_line(text.as_bytes(), false), text);
    }

    /// `"a\tb"` gives `a`, 7 spaces, then `b`; `"12345678\tx"` gives 8 spaces
    /// before `x`.
    #[test]
    fn tabs_expand_to_the_next_multiple_of_eight_columns() {
        assert_eq!(decode_line(b"a\tb", false), "a       b");
        assert_eq!(decode_line(b"12345678\tx", false), "12345678        x");
    }

    /// `00 07 1B 7F` and U+0085 all become `·`.
    #[test]
    fn control_characters_become_middle_dot() {
        assert_eq!(decode_line(&[0x00, 0x07, 0x1B, 0x7F], false), "····");
        assert_eq!(decode_line("\u{85}".as_bytes(), false), "\u{B7}");
    }

    /// T152 (F37): `"a\tb"` gives spans `0..1 -> 0..1` (`a`), `1..2 -> 1..8`
    /// (the TAB's 7 expanded spaces) and `2..3 -> 8..9` (`b`).
    #[test]
    fn decode_line_mapped_tab_spans() {
        let (text, spans) = decode_line_mapped(b"a\tb", false);
        assert_eq!(text, "a       b");
        assert_eq!(
            spans,
            vec![
                CharSpan {
                    bytes: 0..1,
                    chars: 0..1
                },
                CharSpan {
                    bytes: 1..2,
                    chars: 1..8
                },
                CharSpan {
                    bytes: 2..3,
                    chars: 8..9
                },
            ]
        );
    }

    /// T152 (F37): `EF BB BF 61` at the file's start gives the BOM an empty
    /// output range (`0..3 -> 0..0`) and `a` right after it (`3..4 -> 0..1`).
    #[test]
    fn decode_line_mapped_hidden_bom_span_is_empty() {
        let bytes = [0xEFu8, 0xBB, 0xBF, b'a'];
        let (text, spans) = decode_line_mapped(&bytes, true);
        assert_eq!(text, "a");
        assert_eq!(
            spans,
            vec![
                CharSpan {
                    bytes: 0..3,
                    chars: 0..0
                },
                CharSpan {
                    bytes: 3..4,
                    chars: 0..1
                },
            ]
        );
    }

    /// T152 (F37): `é` (`C3 A9`, one valid 2-byte character) gives
    /// `0..2 -> 0..1` - one span, one output `char`, even though it took 2
    /// input bytes.
    #[test]
    fn decode_line_mapped_multi_byte_char_span() {
        let (text, spans) = decode_line_mapped(&[0xC3, 0xA9], false);
        assert_eq!(text, "é");
        assert_eq!(
            spans,
            vec![CharSpan {
                bytes: 0..2,
                chars: 0..1
            }]
        );
    }

    /// T152 (F37): `6F FF FE 20` ("o", then two always-invalid lead bytes,
    /// then a space) gives *two* separate spans for `FF`/`FE`, not one
    /// combined one - verified against `String::from_utf8_lossy` itself
    /// just below, which this function's own `String` half must always
    /// match exactly (`decode_line` is a thin wrapper around it): each of
    /// `0xFF`/`0xFE` is independently invalid as a lead byte (as opposed to
    /// one lead byte followed by too few/wrong continuation bytes), so
    /// `std::str::from_utf8` reports each as its own, length-1 error and so
    /// gets its own U+FFFD - this function's own doc comment has the exact
    /// rule and why.
    #[test]
    fn decode_line_mapped_two_independently_invalid_bytes_get_separate_spans() {
        let bytes = [0x6Fu8, 0xFF, 0xFE, 0x20];
        assert_eq!(
            String::from_utf8_lossy(&bytes).chars().count(),
            4,
            "sanity: two separate U+FFFD, matching this function's own \"String\" half"
        );
        let (text, spans) = decode_line_mapped(&bytes, false);
        assert_eq!(text, "o\u{FFFD}\u{FFFD} ");
        assert_eq!(
            spans,
            vec![
                CharSpan {
                    bytes: 0..1,
                    chars: 0..1
                },
                CharSpan {
                    bytes: 1..2,
                    chars: 1..2
                },
                CharSpan {
                    bytes: 2..3,
                    chars: 2..3
                },
                CharSpan {
                    bytes: 3..4,
                    chars: 3..4
                },
            ]
        );
    }

    /// 3000 bytes of `a` with no LF give lines `0..1024`, `1024..2048`,
    /// `2048..3000`.
    #[test]
    fn a_long_line_with_no_lf_hard_splits_every_1024_bytes() {
        let bytes = vec![b'a'; 3000];
        let mut source = source_of(&bytes);
        assert_eq!(
            line_at(&mut source, 0).expect("line_at"),
            DisplayLine {
                start: 0,
                content_end: 1024,
                next: 1024
            }
        );
        assert_eq!(
            line_at(&mut source, 1024).expect("line_at"),
            DisplayLine {
                start: 1024,
                content_end: 2048,
                next: 2048
            }
        );
        assert_eq!(
            line_at(&mut source, 2048).expect("line_at"),
            DisplayLine {
                start: 2048,
                content_end: 3000,
                next: 3000
            }
        );
    }

    /// T141 (F36 Finding 40): of the same 3000-`a` file's three lines, the
    /// first two (hard-split at 1024 and 2048, with more file past each) are
    /// hard splits; the third (ending at 3000, the file's real end) is not -
    /// even though its own `content_end == next` just the same as a hard
    /// split's, since there, unlike a hard split, nothing is left past it.
    #[test]
    fn is_hard_split_tells_a_hard_split_apart_from_eof() {
        let bytes = vec![b'a'; 3000];
        let mut source = source_of(&bytes);
        let len = source.len();

        let first = line_at(&mut source, 0).expect("line_at");
        let second = line_at(&mut source, first.next).expect("line_at");
        let third = line_at(&mut source, second.next).expect("line_at");

        assert!(is_hard_split(&first, len), "{first:?}");
        assert!(is_hard_split(&second, len), "{second:?}");
        assert!(
            !is_hard_split(&third, len),
            "the last, EOF-ended line must not count as a hard split: {third:?}"
        );
    }

    /// With `€` (3 bytes, `E2 82 AC`) at 1022..1025, the first line ends at
    /// 1022 - the hard split backs off over the two continuation bytes
    /// rather than cutting `€` in half.
    #[test]
    fn a_hard_split_never_lands_inside_a_multi_byte_character() {
        let mut bytes = vec![b'a'; 1022];
        bytes.extend_from_slice(&[0xE2, 0x82, 0xAC]);
        bytes.extend(std::iter::repeat_n(b'b', 200));
        let mut source = source_of(&bytes);
        let line = line_at(&mut source, 0).expect("line_at");
        assert_eq!(line.content_end, 1022);
        assert_eq!(line.next, 1022);
        // The next line picks the whole character back up, uncut.
        let bytes_read = source.read(1022, 3).expect("read");
        assert_eq!(decode_line(&bytes_read, false), "€");
    }

    /// T132 fix round 2 (code review MINOR): a 1023-byte line ending in CRLF
    /// (so its LF sits right at index 1024 - one past the old, too-narrow
    /// search window) must show as exactly one display line, not two, with
    /// no spurious trailing blank line.
    #[test]
    fn a_1023_byte_line_with_crlf_is_one_display_line_not_two() {
        let mut bytes = vec![b'a'; 1023];
        bytes.extend_from_slice(b"\r\n");
        bytes.extend(std::iter::repeat_n(b'b', 50));
        let mut source = source_of(&bytes);
        let line = line_at(&mut source, 0).expect("line_at");
        assert_eq!(
            line,
            DisplayLine {
                start: 0,
                content_end: 1023,
                next: 1025,
            },
            "the CR must be dropped and the LF found, not hard-split"
        );
        // The very next display line is the real second line, not a
        // spurious zero-length one sitting between the hard split and the
        // LF it missed.
        let next_line = line_at(&mut source, line.next).expect("line_at");
        assert_eq!(next_line.start, 1025);
        assert!(
            next_line.content_end > next_line.start,
            "must not be a spurious blank line, got {next_line:?}"
        );
    }

    /// T132 fix round 2 (code review MINOR): a file whose first line is
    /// exactly 1024 content bytes followed by a bare LF must show as one
    /// display line, not be spuriously hard-split one byte early.
    #[test]
    fn a_1024_byte_line_with_lf_is_one_display_line_not_split() {
        let mut bytes = vec![b'a'; 1024];
        bytes.push(b'\n');
        bytes.extend(std::iter::repeat_n(b'b', 50));
        let mut source = source_of(&bytes);
        let line = line_at(&mut source, 0).expect("line_at");
        assert_eq!(
            line,
            DisplayLine {
                start: 0,
                content_end: 1024,
                next: 1025,
            },
            "the LF at index 1024 must be found, not missed by too-narrow a search"
        );
    }

    /// T132 fix round 3 (code review MINOR): a 1024-byte line ending in
    /// CRLF, with the CR landing exactly at index 1024 (the last byte the
    /// `MAX_LINE_BYTES + 1`-byte read covers) and the LF one byte past that
    /// read, must show as exactly one display line, not be hard-split on
    /// top of the CR with a spurious blank line (the LF, re-found as its
    /// own zero-length line) right after it.
    #[test]
    fn a_1024_byte_line_with_crlf_split_exactly_at_the_cr_is_one_display_line() {
        let mut bytes = vec![b'a'; 1024];
        bytes.extend_from_slice(b"\r\n");
        bytes.extend(std::iter::repeat_n(b'b', 50));
        let mut source = source_of(&bytes);
        let len = source.len();
        let line = line_at(&mut source, 0).expect("line_at");
        assert_eq!(
            line,
            DisplayLine {
                start: 0,
                content_end: 1024,
                next: 1026,
            },
            "the CR at index 1024 must be dropped and the LF just past the \
             1025-byte read found, not hard-split"
        );
        // T141 (F36 Finding 40): despite `content_end` landing right on the
        // `MAX_LINE_BYTES` boundary - the same byte offset a real hard split
        // would end at - this line ended at a real CRLF, with plenty of
        // file left after it, so it must not read as one.
        assert!(!is_hard_split(&line, len), "{line:?}");
        let next_line = line_at(&mut source, line.next).expect("line_at");
        assert_eq!(next_line.start, 1026);
        assert!(
            next_line.content_end > next_line.start,
            "must not be a spurious blank line, got {next_line:?}"
        );
    }

    /// T132 fix round 4 (code review MINOR, case 1): a file whose first line
    /// is exactly 1024 content bytes followed by a bare LF, then more text -
    /// `prev_line_start` of the second line's own start must land exactly on
    /// 0, the first line's own start, not 1 byte into it.
    #[test]
    fn prev_line_start_of_a_1024_byte_lf_lines_next_is_exactly_zero() {
        let mut bytes = vec![b'a'; 1024];
        bytes.push(b'\n');
        bytes.extend_from_slice(b"bbb");
        let mut source = source_of(&bytes);
        assert_eq!(prev_line_start(&mut source, 1025).expect("prev"), 0);
    }

    /// T132 fix round 4 (code review MINOR, case 2): a file whose first line
    /// is exactly 1023 content bytes followed by a CRLF, then more text -
    /// `prev_line_start` of the second line's own start must land exactly on
    /// 0.
    #[test]
    fn prev_line_start_of_a_1023_byte_crlf_lines_next_is_exactly_zero() {
        let mut bytes = vec![b'a'; 1023];
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"bbb");
        let mut source = source_of(&bytes);
        assert_eq!(prev_line_start(&mut source, 1025).expect("prev"), 0);
    }

    /// T132 fix round 4 (code review MINOR, case 3): a file that is
    /// *exactly* 1024 content bytes followed by a bare trailing LF, with
    /// nothing after it - `line_start_containing` of the LF's own byte
    /// position must land on 0, the line it ends, not 1 byte into it
    /// (`Bottom` with `page_lines == 1` reads this exact case: the last
    /// line's own start).
    #[test]
    fn line_start_containing_of_a_1024_byte_lf_lines_own_lf_is_exactly_zero() {
        let mut bytes = vec![b'a'; 1024];
        bytes.push(b'\n');
        let mut source = source_of(&bytes);
        assert_eq!(line_start_containing(&mut source, 1024).expect("lsc"), 0);
    }

    /// T132 fix round 4 (code review MINOR, case 4 - new in round 3's own
    /// CRLF-at-boundary fix): a short first line, then a second line of
    /// exactly 1024 content bytes ending in CRLF (so it spans 1026 bytes,
    /// one more than round 2's own search window reached), then more text -
    /// `prev_line_start` of the third line's own start must land exactly on
    /// the second line's own start, not 1-2 bytes into it.
    #[test]
    fn prev_line_start_reaches_past_a_1026_byte_crlf_line_to_the_lf_before_it() {
        let mut bytes = b"x\n".to_vec();
        bytes.extend(std::iter::repeat_n(b'a', 1024));
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"bbb");
        let mut source = source_of(&bytes);
        assert_eq!(prev_line_start(&mut source, 1028).expect("prev"), 2);
    }

    /// A `ReadSeek` wrapper that counts every `read`/`seek` call made on it -
    /// used by the [`clamp_top_into`] test just below to check it resolves
    /// in a small, bounded number of underlying calls, independent of how
    /// far past the file's length `top` is (T132 fix round 4, code review
    /// MINOR).
    struct CountingReader {
        inner: Cursor<Vec<u8>>,
        calls: std::rc::Rc<std::cell::Cell<u32>>,
    }

    impl io::Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.calls.set(self.calls.get() + 1);
            io::Read::read(&mut self.inner, buf)
        }
    }

    impl io::Seek for CountingReader {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            self.calls.set(self.calls.get() + 1);
            io::Seek::seek(&mut self.inner, pos)
        }
    }

    /// T132 fix round 4 (code review MINOR): a focused, standalone unit
    /// test of [`clamp_top_into`] itself, isolated from `FileSource`'s own,
    /// unrelated shrink-convergence behaviour (which already converges
    /// `len` to the real end in one step on its own, T130) - the gap
    /// `ui/viewer_view.rs`'s own `a_file_shrunk_far_past_tops_old_position_
    /// corrects_in_a_bounded_number_of_calls` test could not close on its
    /// own, since that test's low reader-call count is satisfied by
    /// `FileSource`'s own convergence regardless of whether this function's
    /// own fast path exists at all.
    ///
    /// Here `len` is already the small, real length (standing in for
    /// `FileSource` having already converged, as it would have by the time
    /// `ui/viewer_view.rs::show_text_content` calls this, right after its
    /// own first read of `top`) - so this isolates exactly the question of
    /// whether `clamp_top_into` itself costs a call count that depends on
    /// how far `top` overshot `len`, by comparing two wildly different
    /// overshoots and checking the call count does not grow with it:
    /// `line_start_containing(len - 1)`'s own cost depends only on `len`,
    /// never on `top`'s own magnitude - unlike the old backward-correction
    /// loop (`prev_line_start`, walked one display line at a time starting
    /// from `top` itself), which this regression-tests against by checking
    /// the call count stays flat (and small) even as `top` grows from just
    /// past `len` to right next to `u64::MAX`.
    #[test]
    fn clamp_top_into_resolves_in_a_bounded_number_of_calls_regardless_of_overshoot() {
        let real_bytes = b"line a\nline b\nline c\n".to_vec();
        let real_len = real_bytes.len() as u64;

        let calls_near = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let mut source_near = FileSource::new(
            Box::new(CountingReader {
                inner: Cursor::new(real_bytes.clone()),
                calls: calls_near.clone(),
            }),
            real_len,
        );
        let clamped_near =
            clamp_top_into(&mut source_near, real_len + 10).expect("clamp near overshoot");

        let calls_far = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let mut source_far = FileSource::new(
            Box::new(CountingReader {
                inner: Cursor::new(real_bytes),
                calls: calls_far.clone(),
            }),
            real_len,
        );
        let clamped_far =
            clamp_top_into(&mut source_far, u64::MAX - 1).expect("clamp huge overshoot");

        assert_eq!(
            clamped_near, clamped_far,
            "the result must not depend on how far `top` overshot `len`"
        );
        assert!(
            clamped_near < real_len,
            "must land inside the real file, got {clamped_near}"
        );
        assert!(
            calls_far.get() < 20,
            "must resolve in a small, bounded number of calls, got {}",
            calls_far.get()
        );
        assert_eq!(
            calls_near.get(),
            calls_far.get(),
            "the call count must not grow with how far `top` overshot `len` - a modest \
             overshoot ({}) and one right next to `u64::MAX` ({}) must cost the same",
            calls_near.get(),
            calls_far.get()
        );
    }

    /// An 8 GiB `SyntheticSource` (64-byte lines, F36.9): laying out 60
    /// lines, jumping to `Bottom` through the real [`Viewer::apply`] (T132
    /// fix round 2, code review MINOR: this used to hand-roll the expected
    /// `top` via direct `line_start_containing`/`prev_line_start` calls
    /// instead, so a bug in `Viewer::bottom_target`/`apply` itself would
    /// never have been caught here) and laying out 60 more never reads more
    /// than a handful of pages, and every line start this walk reaches
    /// lands on a true 64-byte line boundary.
    #[test]
    fn eight_gib_synthetic_source_stays_within_the_paging_budget() {
        let len = 8u64 * 1024 * 1024 * 1024;
        let synth = SyntheticSource::new(len);
        let stats = synth.stats();
        let source = FileSource::new(Box::new(synth), len);
        let mut viewer =
            crate::viewer::Viewer::from_source(1, PathBuf::from(r"D:\x\synthetic.bin"), source);

        let mut top = 0u64;
        for _ in 0..60 {
            let line = line_at(&mut viewer.source, top).expect("line_at");
            top = line.next;
        }
        assert_eq!(top % 64, 0, "top must land on a 64-byte line boundary");
        viewer.note_layout(60, top, false);

        viewer.apply(crate::viewer::ViewerAction::Bottom);
        assert!(viewer.error.is_none(), "Bottom must not fail");
        assert_eq!(
            viewer.top % 64,
            0,
            "Bottom must also land on a line boundary"
        );
        assert_eq!(viewer.top, len - 60 * 64, "Bottom's own target formula");

        let mut top2 = viewer.top;
        for _ in 0..60 {
            let line = line_at(&mut viewer.source, top2).expect("line_at");
            top2 = line.next;
        }

        assert!(
            stats.bytes_read.get() < 1024 * 1024,
            "handed out {} bytes, expected under 1 MiB",
            stats.bytes_read.get()
        );
        assert!(stats.max_single_read.get() <= PAGE_SIZE);
    }
}
