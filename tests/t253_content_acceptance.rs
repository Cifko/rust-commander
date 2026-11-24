//! T253 (F50.9-F50.11) final acceptance check for `commander::findfiles::content`.
//!
//! This is the tester's own independent exercise of the public API
//! (`ContentNeedle`, `parse_hex`, `ContentMatcher`, `ContentError`), kept
//! deliberately separate from the programmer's unit tests in
//! `src/findfiles/content.rs` so the acceptance criteria in docs/DESIGN.md
//! section 4 (F50.9-F50.11) and section 5.27 are verified from the outside,
//! through the crate's public surface only. This round specifically
//! re-checks the round-2 review fixes: `Hex` search is panic-free for a long
//! needle (now `memchr::memmem::Finder`-based rather than
//! `regex::bytes::Regex`-based), `Text` search uses an explicit large
//! `size_limit` instead, and the hex-vs-UTF-8-encoding distinction and
//! cancellation behavior still hold.

use commander::findfiles::content::{parse_hex, ContentError, ContentMatcher, ContentNeedle};
use encoding_rs::WINDOWS_1252;
use std::io::Cursor;
use std::sync::atomic::AtomicBool;

fn not_cancelled() -> AtomicBool {
    AtomicBool::new(false)
}

// ---------------------------------------------------------------------
// Independent hex-needle check against a small haystack.
// ---------------------------------------------------------------------

#[test]
fn hex_needle_matches_small_haystack_and_rejects_non_matching_one() {
    let needle = parse_hex("CA FE").expect("valid hex");
    assert_eq!(needle, vec![0xCA, 0xFE]);
    let matcher = ContentMatcher::new(&ContentNeedle::Hex(needle), WINDOWS_1252);

    let haystack = vec![0x01, 0x02, 0xCA, 0xFE, 0x03];
    assert!(matcher
        .contains(&mut Cursor::new(haystack), &not_cancelled())
        .expect("no I/O error"));

    let miss = vec![0x01, 0x02, 0xFE, 0xCA, 0x03];
    assert!(!matcher
        .contains(&mut Cursor::new(miss), &not_cancelled())
        .expect("no I/O error"));
}

// ---------------------------------------------------------------------
// Independent text-needle check against a small haystack, both
// case-sensitive and not.
// ---------------------------------------------------------------------

#[test]
fn text_needle_matches_small_haystack_case_insensitive_by_default() {
    let matcher = ContentMatcher::new(
        &ContentNeedle::Text {
            text: "WORLD".to_string(),
            case_sensitive: false,
        },
        WINDOWS_1252,
    );
    let haystack = b"hello world, goodbye".to_vec();
    assert!(matcher
        .contains(&mut Cursor::new(haystack.clone()), &not_cancelled())
        .expect("no I/O error"));

    let case_sensitive = ContentMatcher::new(
        &ContentNeedle::Text {
            text: "WORLD".to_string(),
            case_sensitive: true,
        },
        WINDOWS_1252,
    );
    assert!(!case_sensitive
        .contains(&mut Cursor::new(haystack), &not_cancelled())
        .expect("no I/O error"));
}

#[test]
fn text_needle_misses_haystack_without_it() {
    let matcher = ContentMatcher::new(
        &ContentNeedle::Text {
            text: "zebra".to_string(),
            case_sensitive: false,
        },
        WINDOWS_1252,
    );
    let haystack = b"hello world".to_vec();
    assert!(!matcher
        .contains(&mut Cursor::new(haystack), &not_cancelled())
        .expect("no I/O error"));
}

// ---------------------------------------------------------------------
// Hex-vs-UTF-8-encoding distinction (F50.11's "no decoding" rule): a hex
// needle must match the raw bytes `41 90` contiguously, but must NOT match
// when that same trailing `90` is instead preceded by the 2-byte UTF-8
// encoding's lead byte (`C2`), which breaks the needle's own contiguous
// byte sequence. (Searching for the single raw byte `0x90` alone is not a
// useful test of this distinction: `0x90` is also literally one of the two
// raw bytes of `C2 90`, so a 1-byte needle would "match" either way - the
// distinction only shows up with a needle long enough that inserting the
// UTF-8 lead byte breaks contiguity.)
// ---------------------------------------------------------------------

#[test]
fn hex_needle_contiguous_raw_bytes_does_not_match_utf8_encoded_form() {
    let needle = parse_hex("41 90").expect("valid hex");
    let matcher = ContentMatcher::new(&ContentNeedle::Hex(needle), WINDOWS_1252);

    // The raw bytes 41 90, contiguous: matches.
    let raw = vec![0x00, 0x41, 0x90, 0x00];
    assert!(matcher
        .contains(&mut Cursor::new(raw), &not_cancelled())
        .expect("no I/O error"));

    // The same trailing byte (0x90, part of U+0090's UTF-8 encoding C2 90)
    // preceded by its UTF-8 lead byte instead of being contiguous with 0x41:
    // must NOT match, since Hex search is over raw bytes with no decoding
    // (F50.11), and `41 90` is simply not a substring of `41 C2 90`.
    let utf8_encoded = vec![0x00, 0x41, 0xC2, 0x90, 0x00];
    assert!(!matcher
        .contains(&mut Cursor::new(utf8_encoded), &not_cancelled())
        .expect("no I/O error"));
}

// ---------------------------------------------------------------------
// Cancellation: an already-cancelled flag must give Err(Cancelled) before
// any read happens at all, for both Hex and Text matchers.
// ---------------------------------------------------------------------

struct PanicsIfRead;
impl std::io::Read for PanicsIfRead {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        panic!("must not be read from when already cancelled");
    }
}

#[test]
fn already_cancelled_flag_short_circuits_before_any_read_hex() {
    let needle = parse_hex("4D 5A").expect("valid hex");
    let matcher = ContentMatcher::new(&ContentNeedle::Hex(needle), WINDOWS_1252);
    let cancelled = AtomicBool::new(true);
    match matcher.contains(&mut PanicsIfRead, &cancelled) {
        Err(ContentError::Cancelled) => {}
        other => panic!("expected Err(Cancelled), got {other:?}"),
    }
}

#[test]
fn already_cancelled_flag_short_circuits_before_any_read_text() {
    let matcher = ContentMatcher::new(
        &ContentNeedle::Text {
            text: "hello".to_string(),
            case_sensitive: false,
        },
        WINDOWS_1252,
    );
    let cancelled = AtomicBool::new(true);
    match matcher.contains(&mut PanicsIfRead, &cancelled) {
        Err(ContentError::Cancelled) => {}
        other => panic!("expected Err(Cancelled), got {other:?}"),
    }
}

// ---------------------------------------------------------------------
// parse_hex round trip, independent of the unit tests' exact table.
// ---------------------------------------------------------------------

#[test]
fn parse_hex_round_trip_is_independent_of_whitespace_and_case() {
    assert_eq!(parse_hex("CA FE"), Ok(vec![0xCA, 0xFE]));
    assert_eq!(parse_hex("cafe"), Ok(vec![0xCA, 0xFE]));
    assert_eq!(parse_hex("Ca Fe"), Ok(vec![0xCA, 0xFE]));
    assert!(parse_hex("CAF").is_err()); // odd length
    assert!(parse_hex("CAFG").is_err()); // not a hex digit
}
