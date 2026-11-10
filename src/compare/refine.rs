//! Character-level highlighting inside a Text-mode difference (F37.6/F37.7,
//! T157): entirely egui-free, with no dependency on anything in `ui/` - this
//! sits on top of `super::diff`'s own `RegionKind::Diff` (one call per
//! region, not per display line - F37.7: "the diff runs over the whole
//! difference, all its left lines against all its right lines, not line by
//! line") the same way `text_rows.rs` sits on top of `Alignment` itself.
//!
//! [`tokenize`] turns one side's raw bytes - a `Diff` region's own `left`/
//! `right` byte range, terminators included, read in one piece - into
//! F37.7's own tokens (a valid UTF-8 `char`, one byte of an invalid sequence
//! on its own, or a line terminator: LF or CRLF as one token, a lone CR left
//! as an ordinary `char`). [`refine`] then diffs the two sides' own token
//! sequences - by the *bytes* each token covers, not by position -
//! with `similar::capture_diff_slices_deadline` and `Algorithm::RawMyers`
//! (the same choice `compare::diff`'s own doc comment explains:
//! `Algorithm::Myers` is *not* minimal here, a hard-won T153 correction this
//! task repeats on purpose rather than relearning it), and reports the
//! changed byte ranges on each side. `ui/compare_view.rs`'s renderer turns
//! those into `diff_char` sections (T157's own task text).
//!
//! [`RefineCache`] is the small LRU `Compare` keeps of already-refined
//! regions, keyed by region index - `ui/compare_view.rs` fills it lazily,
//! the first time a region is actually drawn, and `Compare::apply`'s
//! `ToggleMode` drops it ([`RefineCache::clear`]).
//!
//! `clippy::single_range_in_vec_init` is disabled module-wide: every
//! `Vec<Range<u64>>` here genuinely is a *collection of changed byte
//! ranges* that just happens to sometimes hold exactly one of them, never a
//! `Range` whose own `.collect()` the lint assumes was intended instead.

#![allow(clippy::single_range_in_vec_init)]

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::time::{Duration, Instant};

use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};

/// [`refine`]'s own cap (F37.7): a difference over this many bytes on
/// *either* side gets no character highlighting at all - the row keeps its
/// `diff_line` tint only (F37.6).
pub const REFINE_MAX_BYTES: usize = 64 * 1024;

/// How long [`refine`]'s own token-level `RawMyers` run is allowed before
/// giving up and returning `None` (F37.7).
const REFINE_DEADLINE: Duration = Duration::from_millis(20);

/// [`refine`]'s own successful result: the changed byte ranges on the left
/// side, then the right (F37.7) - one range per non-`Equal` edit op, in the
/// order `RawMyers` emitted them (so already sorted by `start` and
/// non-overlapping, but *not* merged: two touching ranges from two separate
/// ops are kept as two entries, not coalesced into one - callers that only
/// ever need an overlap test, like `ui/compare_view.rs`'s renderer, cannot
/// tell the difference either way), both in absolute file-offset terms
/// (the same ones `left_base`/`right_base` are). `refine`/[`RefineCache`]
/// use a plain `Option<Refined>` for the "no highlighting" case (over
/// [`REFINE_MAX_BYTES`], or the deadline was hit), so this alias only needs
/// to name the `Some` case.
pub type Refined = (Vec<Range<u64>>, Vec<Range<u64>>);

/// One token [`tokenize`] splits a side's bytes into (F37.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// One valid UTF-8 character - including a lone CR, which F37.7 keeps
    /// as an ordinary character rather than a terminator.
    Char,
    /// One byte of a maximal invalid UTF-8 sequence, on its own - unlike
    /// `viewer::text::decode_line_mapped`'s own per-*sequence* `CharSpan`,
    /// F37.7's own token list says "each byte of an invalid sequence, on
    /// its own": `FF` next to `FE` (each independently invalid) compares
    /// byte for byte, so each gets its own token.
    InvalidByte,
    /// A line terminator: LF, or CRLF together, as one token.
    Eol,
}

/// Splits `bytes` into F37.7's own tokens, each paired with its absolute
/// byte range (`base` added to every offset, so a caller can tokenize a
/// difference's two sides independently and still compare the results in
/// one shared, file-wide coordinate space). Mirrors `viewer::text::
/// decode_line_mapped`'s own valid/invalid chunking (via `str::from_utf8`'s
/// `valid_up_to`/`error_len`, not `String::from_utf8_lossy` itself, for the
/// same reason that function's own doc comment gives: nothing public
/// exposes *where* each lossy replacement came from otherwise) with two
/// differences: every byte of an invalid sequence becomes its own token
/// (not one per maximal sequence, [`TokenKind::InvalidByte`]'s own doc
/// comment), and `\n`/`\r\n` inside a valid run become one [`TokenKind::Eol`]
/// token rather than an ordinary character.
pub fn tokenize(bytes: &[u8], base: u64) -> Vec<(Range<u64>, TokenKind)> {
    let mut tokens = Vec::new();
    let mut offset = 0usize;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                push_char_tokens(valid, offset, base, &mut tokens);
                break;
            }
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                if valid_up_to > 0 {
                    let valid = std::str::from_utf8(&remaining[..valid_up_to]).unwrap_or("");
                    push_char_tokens(valid, offset, base, &mut tokens);
                }
                let error_len = error.error_len().unwrap_or(remaining.len() - valid_up_to);
                let bad_start = offset + valid_up_to;
                for k in 0..error_len {
                    let start = base + (bad_start + k) as u64;
                    tokens.push((start..start + 1, TokenKind::InvalidByte));
                }
                let consumed = valid_up_to + error_len;
                offset += consumed;
                remaining = &remaining[consumed..];
            }
        }
    }
    tokens
}

/// [`tokenize`]'s own loop over one maximal *valid* UTF-8 run, splitting it
/// into `Char`/`Eol` tokens - `base_offset` is where `valid` starts within
/// `tokenize`'s own input `bytes` (`str::from_utf8` already guarantees every
/// `char` boundary here is real, so no UTF-8 validity check is needed here,
/// only the CRLF/LF/lone-CR classification F37.7's own token list gives).
fn push_char_tokens(
    valid: &str,
    base_offset: usize,
    base: u64,
    tokens: &mut Vec<(Range<u64>, TokenKind)>,
) {
    let bytes = valid.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let start = base + (base_offset + i) as u64;
            tokens.push((start..start + 1, TokenKind::Eol));
            i += 1;
        } else if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            let start = base + (base_offset + i) as u64;
            tokens.push((start..start + 2, TokenKind::Eol));
            i += 2;
        } else {
            let char_len = valid[i..].chars().next().map_or(1, char::len_utf8);
            let start = base + (base_offset + i) as u64;
            tokens.push((start..start + char_len as u64, TokenKind::Char));
            i += char_len;
        }
    }
}

/// F37.7's own character-level diff of one Text-mode difference: `left`/
/// `right` are that difference's *whole* raw bytes on each side (every one
/// of its lines, terminators included - "the diff runs over the whole
/// difference ... not line by line"), `left_base`/`right_base` their own
/// absolute file offsets. Returns the changed byte ranges on each side, in
/// the same absolute terms, or `None` when either side is over
/// [`REFINE_MAX_BYTES`] or the token-level `RawMyers` run did not finish
/// within [`REFINE_DEADLINE`] (F37.7's own cap - the row then keeps
/// `diff_line`'s tint only, F37.6).
///
/// When one side has no bytes at all (a pure insertion or deletion, F37.5's
/// own "either part may be empty"), the other side is reported changed in
/// full, with no diff run at all - there is nothing to align it against.
pub fn refine(left: &[u8], left_base: u64, right: &[u8], right_base: u64) -> Option<Refined> {
    if left.len() > REFINE_MAX_BYTES || right.len() > REFINE_MAX_BYTES {
        return None;
    }
    if left.is_empty() || right.is_empty() {
        return Some((whole_range(left, left_base), whole_range(right, right_base)));
    }

    let left_tokens = tokenize(left, left_base);
    let right_tokens = tokenize(right, right_base);
    let left_slices: Vec<&[u8]> = left_tokens
        .iter()
        .map(|(r, _)| &left[(r.start - left_base) as usize..(r.end - left_base) as usize])
        .collect();
    let right_slices: Vec<&[u8]> = right_tokens
        .iter()
        .map(|(r, _)| &right[(r.start - right_base) as usize..(r.end - right_base) as usize])
        .collect();

    let deadline = Instant::now() + REFINE_DEADLINE;
    let ops = capture_diff_slices_deadline(
        Algorithm::RawMyers,
        &left_slices,
        &right_slices,
        Some(deadline),
    );
    if Instant::now() >= deadline {
        return None;
    }

    let mut left_ranges = Vec::new();
    let mut right_ranges = Vec::new();
    for op in &ops {
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        if let Some(r) = token_span(&left_tokens, op.old_range()) {
            left_ranges.push(r);
        }
        if let Some(r) = token_span(&right_tokens, op.new_range()) {
            right_ranges.push(r);
        }
    }
    Some((left_ranges, right_ranges))
}

/// One side's own whole non-empty range, as [`refine`]'s own single-sided
/// shortcut reports it - empty when `bytes` itself is empty.
fn whole_range(bytes: &[u8], base: u64) -> Vec<Range<u64>> {
    if bytes.is_empty() {
        Vec::new()
    } else {
        vec![base..base + bytes.len() as u64]
    }
}

/// The absolute byte range `tokens[idx_range]` covers, or `None` for an
/// empty `idx_range` (an `Insert`'s own empty `old_range`, or a `Delete`'s
/// own empty `new_range` - [`DiffOp::old_range`]/[`DiffOp::new_range`]'s own
/// doc comment).
fn token_span(tokens: &[(Range<u64>, TokenKind)], idx_range: Range<usize>) -> Option<Range<u64>> {
    if idx_range.is_empty() {
        return None;
    }
    let start = tokens[idx_range.start].0.start;
    let end = tokens[idx_range.end - 1].0.end;
    Some(start..end)
}

/// `Compare`'s own LRU of already-[`refine`]d regions (F37.7), keyed by
/// region index: at most [`RefineCache::CAPACITY`] entries, the
/// least-recently-used one evicted first. An entry's own value is
/// `refine`'s own `Option<Refined>` - so "not yet computed" (no entry) and
/// "computed, but `refine` itself returned `None`" (an entry whose value is
/// `None`) stay distinguishable, letting [`RefineCache::get`] tell
/// `ui/compare_view.rs`'s renderer which case it has without recomputing
/// anything.
#[derive(Debug, Default)]
pub struct RefineCache {
    entries: HashMap<usize, Option<Refined>>,
    order: VecDeque<usize>,
}

impl RefineCache {
    /// F37.7's own task text: "an LRU of 64 refined regions".
    const CAPACITY: usize = 64;

    pub fn new() -> Self {
        Self::default()
    }

    /// The cached result for `idx`, if any - bumps `idx` to the
    /// most-recently-used end of the eviction order on a hit.
    pub fn get(&mut self, idx: usize) -> Option<&Option<Refined>> {
        if self.entries.contains_key(&idx) {
            self.touch(idx);
        }
        self.entries.get(&idx)
    }

    /// Inserts `idx`'s own result, evicting the least-recently-used entry
    /// first whenever the cache is already at [`RefineCache::CAPACITY`] and
    /// `idx` itself is new.
    pub fn insert(&mut self, idx: usize, value: Option<Refined>) {
        match self.entries.entry(idx) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                e.insert(value);
                self.touch(idx);
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(value);
                if self.order.len() >= Self::CAPACITY {
                    if let Some(oldest) = self.order.pop_front() {
                        self.entries.remove(&oldest);
                    }
                }
                self.order.push_back(idx);
            }
        }
    }

    fn touch(&mut self, idx: usize) {
        if let Some(pos) = self.order.iter().position(|&i| i == idx) {
            self.order.remove(pos);
        }
        self.order.push_back(idx);
    }

    /// Drops every cached result (`Compare::apply`'s `ToggleMode`, F37.7:
    /// "dropped on mode switch").
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F37.7's own worked example: `abbb` (left) vs `bbb` (right) marks only
    /// the leading `a` changed, never a trailing `b` instead (the
    /// minimal-edit-script guarantee, F37.5).
    #[test]
    fn abbb_vs_bbb_marks_only_the_leading_a() {
        let (left, right) = refine(b"abbb", 0, b"bbb", 0).expect("under the cap");
        assert_eq!(left, vec![0..1]);
        assert_eq!(right, Vec::<Range<u64>>::new());
    }

    /// `abc` vs `axc`: the single substituted character is highlighted on
    /// both sides, at the same byte position.
    #[test]
    fn abc_vs_axc_marks_the_substituted_character_on_both_sides() {
        let (left, right) = refine(b"abc", 0, b"axc", 0).expect("under the cap");
        assert_eq!(left, vec![1..2]);
        assert_eq!(right, vec![1..2]);
    }

    /// `a\r\n` vs `a\n`: both terminator tokens - CRLF on the left, LF on
    /// the right - are changed, even though the leading `a` is not.
    #[test]
    fn crlf_vs_lf_terminator_tokens_are_both_changed() {
        let (left, right) = refine(b"a\r\n", 0, b"a\n", 0).expect("under the cap");
        assert_eq!(left, vec![1..3]);
        assert_eq!(right, vec![1..2]);
    }

    /// `FF` vs `FE`: two invalid bytes that each decode to their own U+FFFD
    /// still compare by their own byte value, so they are a change.
    #[test]
    fn ff_vs_fe_invalid_bytes_are_changed() {
        let (left, right) = refine(&[0xFF], 0, &[0xFE], 0).expect("under the cap");
        assert_eq!(left, vec![0..1]);
        assert_eq!(right, vec![0..1]);
    }

    /// `é` (2 bytes, C3 A9) vs `e` (1 byte): highlighting never covers half
    /// a character - the left side is the whole 2-byte `é`, never just its
    /// first byte.
    #[test]
    fn multi_byte_character_is_highlighted_whole_never_half() {
        let (left, right) = refine(&[0xC3, 0xA9], 0, b"e", 0).expect("under the cap");
        assert_eq!(left, vec![0..2]);
        assert_eq!(right, vec![0..1]);
    }

    /// F37.7's own cross-line-break example: `ab\ncd\n` vs `a\nbcd\n` moves
    /// the line break rather than rewriting everything after it - exactly 2
    /// tokens changed in total (one on each side), found only because the
    /// diff runs over the whole difference at once, not line by line.
    #[test]
    fn moved_line_break_highlights_exactly_two_tokens_in_total() {
        let (left, right) = refine(b"ab\ncd\n", 0, b"a\nbcd\n", 0).expect("under the cap");
        let total: usize = left
            .iter()
            .map(|r| (r.end - r.start) as usize)
            .sum::<usize>()
            + right
                .iter()
                .map(|r| (r.end - r.start) as usize)
                .sum::<usize>();
        assert_eq!(
            total, 2,
            "expected exactly 2 changed bytes/tokens in total, got left={left:?} right={right:?}"
        );
    }

    /// A side over [`REFINE_MAX_BYTES`] (64 KiB) gives `None`, regardless of
    /// what the other side looks like.
    #[test]
    fn a_side_over_the_cap_gives_none() {
        let big = vec![b'a'; 70 * 1024];
        assert_eq!(refine(&big, 0, b"a", 0), None);
        assert_eq!(refine(b"a", 0, &big, 0), None);
    }

    /// A pure insertion (empty left side) marks the whole right side
    /// changed, with no diff run at all.
    #[test]
    fn pure_insertion_marks_the_whole_other_side() {
        let (left, right) = refine(b"", 0, b"new text", 10).expect("under the cap");
        assert_eq!(left, Vec::<Range<u64>>::new());
        assert_eq!(right, vec![10..18]);
    }

    /// Non-overlapping absolute offsets (`left_base`/`right_base`) are
    /// carried through into the returned ranges correctly.
    #[test]
    fn absolute_bases_are_carried_through() {
        let (left, right) = refine(b"abbb", 100, b"bbb", 200).expect("under the cap");
        assert_eq!(left, vec![100..101]);
        assert_eq!(right, Vec::<Range<u64>>::new());
    }

    #[test]
    fn cache_distinguishes_uncomputed_from_computed_none() {
        let mut cache = RefineCache::new();
        assert_eq!(cache.get(0), None, "nothing computed yet");
        cache.insert(0, None);
        assert_eq!(
            cache.get(0),
            Some(&None),
            "computed, but refine itself returned None"
        );
        cache.insert(1, Some((vec![0..1], vec![])));
        assert_eq!(cache.get(1), Some(&Some((vec![0..1], vec![]))));
    }

    #[test]
    fn cache_evicts_the_least_recently_used_entry_past_capacity() {
        let mut cache = RefineCache::new();
        for i in 0..RefineCache::CAPACITY {
            cache.insert(i, None);
        }
        // Touch region 0 so it is no longer the least-recently-used entry.
        let _ = cache.get(0);
        cache.insert(RefineCache::CAPACITY, None);
        assert!(
            cache.get(0).is_some(),
            "the just-touched region 0 must survive the eviction"
        );
        assert!(
            cache.get(1).is_none(),
            "region 1 must be the one evicted, as the real least-recently-used entry"
        );
    }

    #[test]
    fn clear_drops_every_cached_entry() {
        let mut cache = RefineCache::new();
        cache.insert(0, None);
        cache.insert(1, Some((vec![0..1], vec![])));
        cache.clear();
        assert_eq!(cache.get(0), None);
        assert_eq!(cache.get(1), None);
    }

    /// Tester regression (T157 confirmation pass): `refine`'s own worked
    /// examples above are all tiny (3-6 bytes per side), which - exactly as
    /// `compare::diff`'s own `minimality_property_holds_at_low_thousands_scale`
    /// doc comment already warns, from the real T153 history - is nowhere
    /// near large enough to catch a regression from `Algorithm::RawMyers`
    /// back to `Algorithm::Myers`: reverting that one line in `refine`
    /// leaves every other test in this module green. `similar`'s
    /// `Algorithm::Myers` only takes its "Git-style bounded, non-minimal"
    /// shortcut on inputs this size often enough to be worth checking, so
    /// this mirrors `compare::diff`'s own property test's technique (the
    /// same `n + m - 2 * LCS` minimality check, the same 4-letter alphabet)
    /// at a *smaller* scale chosen to fit under `refine`'s own hard-coded
    /// 20 ms `REFINE_DEADLINE` (unlike `compare::diff`'s own test, `refine`
    /// does not take an injectable deadline, so this cannot simply reuse a
    /// 10 s one): 1000 bytes/side measured at ~9-11 ms for the correct
    /// `RawMyers` on the development machine, comfortably under the 20 ms
    /// cap, and diverges from `Myers` on roughly half of random seeds at
    /// that size - 24 independent seeds then keeps the chance that every
    /// single one happens to land in the "Myers agrees with RawMyers by
    /// luck" half below 1 in 10 million, while still tolerating the
    /// occasional `None` (deadline hit) on a slower machine without
    /// spuriously failing.
    #[test]
    fn minimality_property_holds_at_one_thousand_bytes_scale() {
        fn lcs_len(a: &[u8], b: &[u8]) -> usize {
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

        let alphabet = *b"abcd";
        let n = 1000usize;
        let mut checked = 0usize;
        for seed in 0u64..24 {
            let mut state = 0x1234_5678_9abc_def0u64 ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut next = || {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) as u32
            };
            // No `\n`/`\r` in the alphabet, so `tokenize` emits exactly one
            // `Char` token per byte - token count and byte count coincide,
            // so the plain-byte LCS formula applies directly to `refine`'s
            // own byte-range output.
            let a: Vec<u8> = (0..n).map(|_| alphabet[(next() % 4) as usize]).collect();
            let b: Vec<u8> = (0..n).map(|_| alphabet[(next() % 4) as usize]).collect();

            let Some((left, right)) = refine(&a, 0, &b, 0) else {
                continue; // The 20 ms deadline was hit on this machine/seed - skip, not a failure.
            };
            checked += 1;
            let changed_bytes: u64 = left
                .iter()
                .chain(right.iter())
                .map(|r| r.end - r.start)
                .sum();
            let expected = a.len() as u64 + b.len() as u64 - 2 * lcs_len(&a, &b) as u64;
            assert_eq!(
                changed_bytes, expected,
                "seed {seed}: expected {expected} changed bytes, got {changed_bytes} - \
                 Algorithm::Myers would not be minimal here; refine must use Algorithm::RawMyers"
            );
        }
        assert!(
            checked >= 12,
            "expected at least half of the 24 seeds to finish within the 20 ms deadline, \
             only {checked} did - the deadline may be too tight on this machine for this test \
             to still be meaningful"
        );
    }
}
