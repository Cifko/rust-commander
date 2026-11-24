//! Content search for Find Files (F50.9-F50.11, 5.27): [`ContentNeedle`] is
//! what the user typed (Text or Hex), [`parse_hex`] turns the Hex field's
//! text into bytes (F50.11), and [`ContentMatcher`] does the actual search
//! over a file (or archive member) opened by the caller.
//!
//! [`ContentMatcher::contains`] reads its source from the start in
//! [`SAMPLE_LEN`] (64 KiB, F36's page size) chunks, until the first match or
//! EOF (F50.9), checking `cancel` before every read. A match spanning two
//! chunks is still found: the search keeps a carried-over overlap between
//! one chunk and the next, sized so a match straddling the boundary is
//! always covered entirely by one combined (carry + chunk) haystack.
//!
//! - **Hex** (F50.11) searches the raw bytes with a plain
//!   [`memchr::memmem::Finder`] byte substring search - infallible for any
//!   needle length, so [`ContentMatcher::new`] never fails for it, and with
//!   no regex involved there is no Unicode-vs-byte-literal pitfall to work
//!   around. The overlap is `needle.len() - 1` bytes, the most a match can
//!   have already "used up" before the boundary.
//! - **Text** (F50.10) detects the file's own encoding from its first chunk
//!   with [`crate::textenc::detect_with`], then decodes incrementally with
//!   an `encoding_rs` streaming [`encoding_rs::Decoder`] (so a multi-byte or
//!   multi-code-unit character split exactly at a chunk boundary still
//!   decodes correctly) and searches the decoded text with a `regex::Regex`
//!   of the escaped needle, `(?i)` unless `case_sensitive` is set (Unicode
//!   simple case folding, as F8.4). The regex is built with a large explicit
//!   `size_limit`, since the pattern is always an escaped literal (never
//!   adversarial regex syntax) - only its length can make it large. The
//!   overlap is the needle's own character count, kept on a `char_indices`
//!   boundary.
//!
//! See docs/DESIGN.md section 5.27's `findfiles/content.rs` interface sketch
//! and F50.9-F50.11.

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};

use encoding_rs::Encoding;
use memchr::memmem;
use regex::{Regex, RegexBuilder};

use crate::textenc::{self, SAMPLE_LEN};

/// A large explicit compiled-size limit for the Text-mode regex (F50.10),
/// well above the `regex` crate's 10 MiB default. The pattern is always
/// `regex::escape(needle)` (optionally wrapped in `(?i)`), never
/// user-supplied regex syntax, so an arbitrarily long needle is still just a
/// literal - it should never realistically need much memory to compile, but
/// the default limit is sized for typical hand-written patterns and a
/// very long needle can exceed it (unlike F8's general regex mode in
/// `search.rs`, which keeps a much smaller limit because its pattern can be
/// adversarial).
const TEXT_REGEX_SIZE_LIMIT: usize = usize::MAX;

/// What `Containing:` searches for (F50.3/F50.10/F50.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentNeedle {
    /// Literal text, matched after decoding each file with its own detected
    /// encoding (F50.10).
    Text { text: String, case_sensitive: bool },
    /// A raw byte sequence, matched against the file's bytes with no
    /// decoding (F50.11).
    Hex(Vec<u8>),
}

/// Parses the Hex field's text into bytes (F50.11): all whitespace is
/// removed first, and what remains must be a non-empty, even-length run of
/// hex digits (either case), read two digits per byte. `Err(())` otherwise -
/// callers map that to F50.5 step 8's inline text.
#[allow(clippy::result_unit_err)] // the exact signature 5.27 specifies
pub fn parse_hex(text: &str) -> Result<Vec<u8>, ()> {
    let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(2) {
        return Err(());
    }
    if !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(());
    }
    let digits = cleaned.as_bytes();
    let mut bytes = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks(2) {
        // `pair` is two ASCII hex-digit bytes, checked above, so this is
        // always valid UTF-8 and always parses.
        let s = std::str::from_utf8(pair).map_err(|_| ())?;
        let byte = u8::from_str_radix(s, 16).map_err(|_| ())?;
        bytes.push(byte);
    }
    Ok(bytes)
}

/// Why [`ContentMatcher::contains`] could not finish.
#[derive(Debug)]
pub enum ContentError {
    Io(io::Error),
    Cancelled,
}

/// A compiled content search (F50.9-F50.11), ready to run against any
/// number of sources.
pub struct ContentMatcher {
    kind: MatcherKind,
}

enum MatcherKind {
    Hex {
        finder: Box<memmem::Finder<'static>>,
        /// `needle.len() - 1`: the most bytes of a match that could already
        /// be sitting at the end of the previous chunk.
        overlap: usize,
    },
    Text {
        regex: Regex,
        /// The needle's own character count, kept as overlap between one
        /// decoded chunk and the next.
        char_overlap: usize,
        ansi: &'static Encoding,
    },
}

impl ContentMatcher {
    /// Compiles `needle` (F50.10/F50.11). `ansi` is the fallback encoding
    /// for Text mode's rule 4 (`textenc::system_ansi()` outside tests).
    pub fn new(needle: &ContentNeedle, ansi: &'static Encoding) -> ContentMatcher {
        let kind = match needle {
            ContentNeedle::Hex(bytes) => {
                // A plain byte substring search: no regex, no
                // Unicode-vs-byte-literal pitfall, and infallible for any
                // needle length (F50.11).
                let finder = Box::new(memmem::Finder::new(bytes).into_owned());
                MatcherKind::Hex {
                    finder,
                    overlap: bytes.len().saturating_sub(1),
                }
            }
            ContentNeedle::Text {
                text,
                case_sensitive,
            } => {
                let escaped = regex::escape(text);
                let pattern = if *case_sensitive {
                    escaped
                } else {
                    format!("(?i){escaped}")
                };
                let regex = RegexBuilder::new(&pattern)
                    .size_limit(TEXT_REGEX_SIZE_LIMIT)
                    .build()
                    .expect("an escaped literal needle is always a valid regex");
                MatcherKind::Text {
                    regex,
                    char_overlap: text.chars().count(),
                    ansi,
                }
            }
        };
        ContentMatcher { kind }
    }

    /// F50.9-F50.11: reads `src` in [`SAMPLE_LEN`] chunks, from the start,
    /// until the first match or EOF. Checks `cancel` before every read, so
    /// an already-cancelled flag gives `Err(Cancelled)` before any read, and
    /// a large file stops within one chunk's read. `Ok(true)` means `src`
    /// contains the needle; an empty source never matches.
    pub fn contains(&self, src: &mut dyn Read, cancel: &AtomicBool) -> Result<bool, ContentError> {
        match &self.kind {
            MatcherKind::Hex { finder, overlap } => contains_hex(src, cancel, finder, *overlap),
            MatcherKind::Text {
                regex,
                char_overlap,
                ansi,
            } => contains_text(src, cancel, regex, *char_overlap, ansi),
        }
    }
}

/// Reads one [`SAMPLE_LEN`]-sized chunk from `src`, looping over short reads
/// (a reader may return as little as one byte per call) until the buffer is
/// full or EOF. Returns the number of bytes actually filled, which is less
/// than `buf.len()` only at EOF.
fn read_chunk(src: &mut dyn Read, buf: &mut [u8]) -> Result<usize, ContentError> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = src.read(&mut buf[filled..]).map_err(ContentError::Io)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

/// F50.11's raw byte search, with a carried-over byte overlap between
/// chunks so a match spanning a chunk boundary is still found.
fn contains_hex(
    src: &mut dyn Read,
    cancel: &AtomicBool,
    finder: &memmem::Finder<'static>,
    overlap: usize,
) -> Result<bool, ContentError> {
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; SAMPLE_LEN];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ContentError::Cancelled);
        }
        let n = read_chunk(src, &mut buf)?;
        if n == 0 {
            return Ok(false);
        }

        let mut haystack = std::mem::take(&mut carry);
        haystack.extend_from_slice(&buf[..n]);
        if finder.find(&haystack).is_some() {
            return Ok(true);
        }

        let is_last = n < buf.len();
        if is_last {
            return Ok(false);
        }

        let keep_from = haystack.len().saturating_sub(overlap);
        carry = haystack[keep_from..].to_vec();
    }
}

/// F50.10's text search: detects the encoding from the first chunk, decodes
/// incrementally with a streaming [`encoding_rs::Decoder`] (so a character
/// split exactly at a chunk boundary still decodes correctly), and keeps the
/// needle's own character count as overlap between one decoded chunk and
/// the next.
fn contains_text(
    src: &mut dyn Read,
    cancel: &AtomicBool,
    regex: &Regex,
    char_overlap: usize,
    ansi: &'static Encoding,
) -> Result<bool, ContentError> {
    let mut carry = String::new();
    let mut decoder: Option<encoding_rs::Decoder> = None;
    let mut buf = vec![0u8; SAMPLE_LEN];

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ContentError::Cancelled);
        }
        let n = read_chunk(src, &mut buf)?;
        if n == 0 {
            // EOF with no new bytes. If a decoder already exists, the
            // previous chunk may have been exactly `SAMPLE_LEN` bytes long
            // (so it was fed with `last = false`, in case more data really
            // followed) even though this now proves there was none. Flush
            // the decoder once to pick up any trailing replacement
            // character that flush can produce.
            if let Some(dec) = decoder.as_mut() {
                let mut flushed = String::new();
                // `decode_to_string` needs spare capacity to write a
                // trailing replacement character into on flush; with none
                // (a fresh `String::new()`), it returns `OutputFull` and the
                // replacement character is silently dropped instead.
                flushed.reserve(dec.max_utf8_buffer_length(0).unwrap_or(16));
                let _ = dec.decode_to_string(&[], &mut flushed, true);
                if !flushed.is_empty() {
                    let combined = carry + &flushed;
                    if regex.is_match(&combined) {
                        return Ok(true);
                    }
                }
            }
            return Ok(false);
        }

        let mut chunk = &buf[..n];
        let is_last = n < buf.len();

        if decoder.is_none() {
            // The first chunk: detect the encoding from its raw bytes
            // (BOM included), then skip the BOM itself before decoding.
            let more_follows = !is_last;
            let detected = textenc::detect_with(chunk, more_follows, ansi);
            decoder = Some(detected.encoding.new_decoder_without_bom_handling());
            chunk = &chunk[detected.bom_len..];
        }
        let dec = decoder.as_mut().expect("decoder is set just above");

        let mut decoded = String::new();
        if let Some(cap) = dec.max_utf8_buffer_length(chunk.len()) {
            decoded.reserve(cap);
        }
        let _ = dec.decode_to_string(chunk, &mut decoded, is_last);

        let combined = carry + &decoded;
        if regex.is_match(&combined) {
            return Ok(true);
        }
        if is_last {
            return Ok(false);
        }

        let char_count = combined.chars().count();
        let skip = char_count.saturating_sub(char_overlap);
        carry = combined.chars().skip(skip).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    use encoding_rs::{WINDOWS_1250, WINDOWS_1252};

    // --- parse_hex ---------------------------------------------------

    #[test]
    fn parse_hex_valid_forms_agree() {
        let want = vec![0x4D, 0x5A, 0x90];
        assert_eq!(parse_hex("4D 5A 90"), Ok(want.clone()));
        assert_eq!(parse_hex("4d5a90"), Ok(want.clone()));
        assert_eq!(parse_hex("4D5A 90"), Ok(want));
    }

    #[test]
    fn parse_hex_invalid() {
        for bad in ["4D 5", "4G", "0x4D", "4D,5A", "", "   "] {
            assert_eq!(parse_hex(bad), Err(()), "{bad:?} should be invalid");
        }
    }

    // --- a reader that only ever returns a few bytes per call --------

    /// Returns between 1 and 7 bytes per `read` call (never 0 until truly
    /// exhausted), to shake out chunk-boundary bugs that a reader filling
    /// its whole buffer in one call would hide.
    struct Trickle {
        data: Vec<u8>,
        pos: usize,
    }

    impl Trickle {
        fn new(data: Vec<u8>) -> Self {
            Trickle { data, pos: 0 }
        }
    }

    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let remaining = self.data.len() - self.pos;
            if remaining == 0 {
                return Ok(0);
            }
            // A pseudo-random-ish, deterministic step in 1..=7.
            let step = 1 + (self.pos % 7);
            let n = step.min(remaining).min(buf.len());
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    struct ErroringReader;
    impl Read for ErroringReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("boom"))
        }
    }

    fn hex_matcher(hex: &str) -> ContentMatcher {
        let bytes = parse_hex(hex).expect("valid hex");
        ContentMatcher::new(&ContentNeedle::Hex(bytes), WINDOWS_1252)
    }

    fn text_matcher(text: &str, case_sensitive: bool, ansi: &'static Encoding) -> ContentMatcher {
        ContentMatcher::new(
            &ContentNeedle::Text {
                text: text.to_string(),
                case_sensitive,
            },
            ansi,
        )
    }

    fn not_cancelled() -> AtomicBool {
        AtomicBool::new(false)
    }

    // --- Hex search ----------------------------------------------------

    #[test]
    fn hex_search_in_d_bin() {
        let data = vec![0x00, 0x4D, 0x5A, 0x90, 0x00, 0xFF];
        let m = hex_matcher("4D 5A 90");
        assert!(m
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(m
            .contains(&mut Trickle::new(data.clone()), &not_cancelled())
            .unwrap());

        let m2 = hex_matcher("5A 4D");
        assert!(!m2
            .contains(&mut Cursor::new(data), &not_cancelled())
            .unwrap());
    }

    /// `90` is a raw byte, not the UTF-8 2-byte encoding of U+0090 (`C2
    /// 90`): searching for `4D 5A 90` must not match `4D 5A C2 90`.
    #[test]
    fn hex_search_wants_the_raw_byte_not_its_utf8_encoding() {
        let data = vec![0x4D, 0x5A, 0xC2, 0x90];
        let m = hex_matcher("4D 5A 90");
        assert!(!m
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(!m
            .contains(&mut Trickle::new(data), &not_cancelled())
            .unwrap());
    }

    /// A 600,000-byte Hex needle must not panic to build (the old
    /// `regex::bytes::Regex`-based approach exceeded the `regex` crate's
    /// 10 MiB compiled-size limit well before this), and must still find a
    /// haystack containing it.
    #[test]
    fn hex_search_very_long_needle_does_not_panic() {
        let needle: Vec<u8> = (0..600_000u32).map(|i| (i % 256) as u8).collect();
        let mut data = b"prefix-".to_vec();
        data.extend_from_slice(&needle);
        data.extend_from_slice(b"-suffix");

        let m = ContentMatcher::new(&ContentNeedle::Hex(needle), WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data), &not_cancelled())
            .unwrap());
    }

    // --- F50.10 examples -------------------------------------------------

    /// `C:\t\a.txt`: `"Hello World"`, UTF-8 without a BOM.
    #[test]
    fn text_utf8_hello_case_insensitive_and_sensitive() {
        let data = b"Hello World".to_vec();

        let insensitive = text_matcher("HELLO", false, WINDOWS_1252);
        assert!(insensitive
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());

        let sensitive = text_matcher("HELLO", true, WINDOWS_1252);
        assert!(!sensitive
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());

        let sensitive_hit = text_matcher("Hello", true, WINDOWS_1252);
        assert!(sensitive_hit
            .contains(&mut Cursor::new(data), &not_cancelled())
            .unwrap());
    }

    /// `C:\t\b.TXT`: `FF FE`, then `"Ahoj svet"` in UTF-16LE.
    fn ahoj_svet_utf16le_with_bom() -> Vec<u8> {
        let mut data = vec![0xFF, 0xFE];
        data.extend(b"Ahoj svet".iter().flat_map(|&b| [b, 0]));
        data
    }

    /// The same text with no BOM: still detected as UTF-16LE by the
    /// NUL-pattern heuristic (needs at least 16 bytes).
    fn ahoj_svet_utf16le_no_bom() -> Vec<u8> {
        b"Ahoj svet".iter().flat_map(|&b| [b, 0]).collect()
    }

    #[test]
    fn text_utf16le_svet_with_and_without_bom() {
        let m = text_matcher("svet", false, WINDOWS_1252);
        assert!(m
            .contains(
                &mut Cursor::new(ahoj_svet_utf16le_with_bom()),
                &not_cancelled()
            )
            .unwrap());
        assert!(m
            .contains(
                &mut Cursor::new(ahoj_svet_utf16le_no_bom()),
                &not_cancelled()
            )
            .unwrap());
    }

    /// `C:\t\c.log`: `9E 6C 74 FD 20 6B F4 F2` ("žltý kôň" in Windows-1250).
    fn c_log_bytes() -> Vec<u8> {
        vec![0x9E, 0x6C, 0x74, 0xFD, 0x20, 0x6B, 0xF4, 0xF2]
    }

    #[test]
    fn text_kon_true_in_1250_false_in_1252() {
        let in_1250 = text_matcher("kôň", false, WINDOWS_1250);
        assert!(in_1250
            .contains(&mut Cursor::new(c_log_bytes()), &not_cancelled())
            .unwrap());

        let in_1252 = text_matcher("kôň", false, WINDOWS_1252);
        assert!(!in_1252
            .contains(&mut Cursor::new(c_log_bytes()), &not_cancelled())
            .unwrap());
    }

    /// `C:\t\d.bin`: `00 4D 5A 90 00 FF`. Too short for the UTF-16 rule,
    /// `0x90` is not valid UTF-8 on its own, so it is ANSI; ANSI decodes
    /// `4D 5A` as `MZ`.
    #[test]
    fn text_mz_in_d_bin() {
        let data = vec![0x00, 0x4D, 0x5A, 0x90, 0x00, 0xFF];
        let m = text_matcher("MZ", false, WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data), &not_cancelled())
            .unwrap());
    }

    /// `KÔŇ` (not case sensitive) finds `kôň`, with Unicode case folding.
    #[test]
    fn text_kon_case_insensitive_unicode_folding() {
        let m = text_matcher("KÔŇ", false, WINDOWS_1250);
        assert!(m
            .contains(&mut Cursor::new(c_log_bytes()), &not_cancelled())
            .unwrap());
    }

    /// A 26-letter cycle, not a single repeated character: a literal this
    /// long made of one repeated byte is (independently of this task's fix)
    /// a worst case for `regex`'s literal matching, taking minutes instead
    /// of seconds; a cycle keeps the test's own runtime reasonable while
    /// still exercising a needle this long.
    fn cycled_letters(n: usize, upper: bool) -> String {
        (0..n)
            .map(|i| {
                let c = (b'a' + (i % 26) as u8) as char;
                if upper {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect()
    }

    /// A 200,000-character case-insensitive Text needle must not panic to
    /// build (the default `regex` compiled-size limit of 10 MiB is too
    /// small for a case-insensitive literal this long), and must still find
    /// a haystack containing it, spanning several `SAMPLE_LEN` chunks.
    #[test]
    fn text_search_very_long_needle_does_not_panic() {
        let needle = cycled_letters(200_000, true);
        let mut data = b"prefix-".to_vec();
        data.extend_from_slice(cycled_letters(200_000, false).as_bytes());
        data.extend_from_slice(b"-suffix");

        let m = text_matcher(&needle, false, WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data), &not_cancelled())
            .unwrap());
    }

    // --- chunk-boundary straddling matches ------------------------------

    #[test]
    fn hex_and_text_match_straddling_the_chunk_boundary() {
        let mut data = vec![b'x'; SAMPLE_LEN - 2];
        data.extend_from_slice(b"needle");
        assert_eq!(data.len(), SAMPLE_LEN + 4);

        let hex = hex_matcher("6E 65 65 64 6C 65"); // "needle"
        assert!(hex
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(hex
            .contains(&mut Trickle::new(data.clone()), &not_cancelled())
            .unwrap());

        let text = text_matcher("needle", false, WINDOWS_1252);
        assert!(text
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(text
            .contains(&mut Trickle::new(data), &not_cancelled())
            .unwrap());
    }

    /// A UTF-16LE file whose needle's own bytes straddle the `SAMPLE_LEN`
    /// (65,536) boundary: its first code unit (`n`) lands in the first
    /// chunk and the rest (`eedle`) in the second, so the match is only
    /// found through the carried-over overlap between chunks. (A 2-byte
    /// BOM plus an even chunk size means a code unit itself - 2 bytes - can
    /// never be split exactly in half here; what this exercises is the
    /// needle as a whole spanning the boundary.)
    #[test]
    fn utf16le_needle_straddles_chunk_boundary() {
        let mut data = vec![0xFF, 0xFE]; // BOM -> UTF-16LE
        let prefix_chars = (SAMPLE_LEN - 4) / 2;
        data.extend(std::iter::repeat_n([b'x', 0u8], prefix_chars).flatten());
        let needle_start = data.len();
        data.extend(b"needle".iter().flat_map(|&b| [b, 0]));
        assert_eq!(needle_start, SAMPLE_LEN - 2);
        assert!(
            needle_start < SAMPLE_LEN && SAMPLE_LEN < data.len(),
            "the needle's bytes must straddle the SAMPLE_LEN boundary"
        );

        let m = text_matcher("needle", false, WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(m
            .contains(&mut Trickle::new(data), &not_cancelled())
            .unwrap());
    }

    /// A UTF-8 two-byte character (`ô`, `C3 B4`) split exactly at the
    /// `SAMPLE_LEN` chunk boundary still decodes, and is found, correctly.
    #[test]
    fn utf8_character_split_at_chunk_boundary() {
        let mut data = vec![b'x'; SAMPLE_LEN - 1];
        data.extend_from_slice("ô".as_bytes()); // C3 B4, split across the boundary
        data.extend_from_slice(b"end");
        assert_eq!(data[SAMPLE_LEN - 1], 0xC3);
        assert_eq!(data[SAMPLE_LEN], 0xB4);

        let m = text_matcher("ôend", false, WINDOWS_1250);
        assert!(m
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(m
            .contains(&mut Trickle::new(data), &not_cancelled())
            .unwrap());
    }

    // --- lossy UTF-8 -----------------------------------------------------

    /// 70,000 `a` bytes, then `FF`, then `"end"`: UTF-8 by rule 3 (the first
    /// 64 KiB is plain ASCII), `FF` becomes U+FFFD, and `end` still finds
    /// it.
    #[test]
    fn lossy_utf8_end_is_found() {
        let mut data = vec![b'a'; 70_000];
        data.push(0xFF);
        data.extend_from_slice(b"end");

        let m = text_matcher("end", false, WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(m
            .contains(&mut Trickle::new(data), &not_cancelled())
            .unwrap());
    }

    /// Documents what a needle containing U+FFFD itself gives: it is not
    /// special-cased (F50.10), so it can match the replacement character
    /// the lossy decode produced, here as the literal sequence
    /// `a\u{FFFD}e` straddling the invalid byte.
    #[test]
    fn needle_containing_replacement_char_matches_the_decoded_replacement() {
        let mut data = vec![b'a'; 70_000];
        data.push(0xFF);
        data.extend_from_slice(b"end");

        let m = text_matcher("a\u{FFFD}e", false, WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data), &not_cancelled())
            .unwrap());
    }

    /// A UTF-8 file of exactly `SAMPLE_LEN` bytes, ending in an incomplete
    /// multi-byte lead byte (`C3`, the start of a two-byte sequence with no
    /// continuation byte at all): the EOF flush must still produce the
    /// trailing U+FFFD rather than silently dropping it.
    #[test]
    fn eof_flush_produces_trailing_replacement_char() {
        let mut data = vec![b'x'; SAMPLE_LEN - 1];
        data.push(0xC3); // an incomplete two-byte UTF-8 lead byte, at EOF
        assert_eq!(data.len(), SAMPLE_LEN);

        let m = text_matcher("x\u{FFFD}", false, WINDOWS_1252);
        assert!(m
            .contains(&mut Cursor::new(data.clone()), &not_cancelled())
            .unwrap());
        assert!(m
            .contains(&mut Trickle::new(data), &not_cancelled())
            .unwrap());
    }

    // --- empty / cancelled / I/O error -----------------------------------

    #[test]
    fn empty_reader_never_matches() {
        let hex = hex_matcher("4D 5A");
        assert!(!hex
            .contains(&mut Cursor::new(Vec::new()), &not_cancelled())
            .unwrap());

        let text = text_matcher("x", false, WINDOWS_1252);
        assert!(!text
            .contains(&mut Cursor::new(Vec::new()), &not_cancelled())
            .unwrap());
    }

    #[test]
    fn already_cancelled_before_any_read() {
        let m = hex_matcher("4D 5A");
        let cancel = AtomicBool::new(true);
        let mut reader = ErroringReader; // would error if ever read from
        match m.contains(&mut reader, &cancel) {
            Err(ContentError::Cancelled) => {}
            other => panic!("expected Err(Cancelled), got {other:?}"),
        }
    }

    #[test]
    fn io_error_is_reported() {
        let m = hex_matcher("4D 5A");
        match m.contains(&mut ErroringReader, &not_cancelled()) {
            Err(ContentError::Io(_)) => {}
            other => panic!("expected Err(Io(_)), got {other:?}"),
        }

        let text = text_matcher("x", false, WINDOWS_1252);
        match text.contains(&mut ErroringReader, &not_cancelled()) {
            Err(ContentError::Io(_)) => {}
            other => panic!("expected Err(Io(_)), got {other:?}"),
        }
    }
}
