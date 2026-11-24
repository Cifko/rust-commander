//! T251 (F50.10) final acceptance check for `commander::textenc`.
//!
//! This is the tester's own independent exercise of the public API
//! (`detect`, `detect_with`, `system_ansi`, `Detected`, `SAMPLE_LEN`), kept
//! deliberately separate from the programmer's unit tests in
//! `src/textenc.rs` so the acceptance criteria in docs/DESIGN.md section 4
//! (F50.10) and section 5.27 are verified from the outside, through the
//! crate's public surface only.

use commander::textenc::{self, Detected, SAMPLE_LEN};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1250, WINDOWS_1252};

// ---------------------------------------------------------------------
// Rule 1: BOM detection for all three encodings.
// ---------------------------------------------------------------------

#[test]
fn bom_utf8_is_detected_with_3_byte_bom() {
    let sample = [0xEF, 0xBB, 0xBF, b'h', b'i'];
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(
        got,
        Detected {
            encoding: UTF_8,
            bom_len: 3,
        }
    );
}

#[test]
fn bom_utf16le_is_detected_with_2_byte_bom() {
    let sample = [0xFF, 0xFE, b'h', 0x00, b'i', 0x00];
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(
        got,
        Detected {
            encoding: UTF_16LE,
            bom_len: 2,
        }
    );
}

#[test]
fn bom_utf16be_is_detected_with_2_byte_bom() {
    let sample = [0xFE, 0xFF, 0x00, b'h', 0x00, b'i'];
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(
        got,
        Detected {
            encoding: UTF_16BE,
            bom_len: 2,
        }
    );
}

#[test]
fn bom_wins_over_the_ansi_fallback_regardless_of_which_ansi_is_injected() {
    // Sanity: the BOM rule must not be influenced by the `ansi` parameter at
    // all - try two very different fallbacks and confirm both give UTF-8.
    let sample = [0xEF, 0xBB, 0xBF, b'x'];
    for ansi in [WINDOWS_1252, WINDOWS_1250] {
        let got = textenc::detect_with(&sample, false, ansi);
        assert_eq!(got.encoding, UTF_8);
        assert_eq!(got.bom_len, 3);
    }
}

// ---------------------------------------------------------------------
// Rule 2: BOM-less UTF-16 heuristic, boundary behaviour.
// ---------------------------------------------------------------------

/// Builds a sample of exactly `pairs` byte pairs, where `le_pairs` of them
/// are (non-zero, zero), `be_pairs` are (zero, non-zero), and the rest are
/// plain ASCII pairs that match neither pattern.
fn mixed_pairs(pairs: usize, le_pairs: usize, be_pairs: usize) -> Vec<u8> {
    assert!(le_pairs + be_pairs <= pairs);
    let mut sample = Vec::with_capacity(pairs * 2);
    for i in 0..pairs {
        if i < le_pairs {
            sample.extend_from_slice(&[b'A', 0]);
        } else if i < le_pairs + be_pairs {
            sample.extend_from_slice(&[0, b'A']);
        } else {
            sample.extend_from_slice(b"AB");
        }
    }
    sample
}

#[test]
fn utf16_heuristic_just_below_40_percent_does_not_fire() {
    // 100 pairs, 39 LE-shaped: just under the 40% cutoff.
    let sample = mixed_pairs(100, 39, 0);
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_ne!(got.encoding, UTF_16LE);
    assert_ne!(got.encoding, UTF_16BE);
}

#[test]
fn utf16_heuristic_just_at_40_percent_fires_as_le() {
    // 100 pairs, exactly 40 LE-shaped, 0 BE-shaped: at the cutoff, `>=` means
    // this must fire.
    let sample = mixed_pairs(100, 40, 0);
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(got.encoding, UTF_16LE);
    assert_eq!(got.bom_len, 0);
}

#[test]
fn utf16_heuristic_just_above_5_percent_mirror_does_not_fire() {
    // 100 pairs: 41 LE-shaped (over 40%) but 6 BE-shaped (just over the 5%
    // mirror threshold) - the mirror threshold should veto rule 2 entirely.
    let sample = mixed_pairs(100, 41, 6);
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_ne!(got.encoding, UTF_16LE);
    assert_ne!(got.encoding, UTF_16BE);
}

#[test]
fn utf16_heuristic_just_at_5_percent_mirror_fires() {
    // 100 pairs: 41 LE-shaped, exactly 5 BE-shaped - at the mirror cutoff,
    // `<=` means this must still fire as UTF-16LE.
    let sample = mixed_pairs(100, 41, 5);
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(got.encoding, UTF_16LE);
}

/// Independent boundary sample built directly by this test (not reusing the
/// programmer's helper): exactly 40% of the pairs are (non-zero, zero) and
/// 0% are (zero, non-zero), built over a realistic 64 KiB-ish sample size
/// rather than a tiny 100-pair toy, to double-check the `>=` cutoff holds at
/// scale too.
#[test]
fn independent_40_percent_le_0_percent_be_sample_detects_as_utf16le() {
    let pairs = 10_000;
    let le_pairs = (pairs as f64 * 0.40) as usize; // exactly 4000
    assert_eq!(le_pairs, 4000);
    let mut sample = Vec::with_capacity(pairs * 2);
    for i in 0..pairs {
        if i < le_pairs {
            // (non-zero, zero): one "half" of a UTF-16LE ASCII character.
            sample.extend_from_slice(&[b'Z', 0x00]);
        } else {
            // Neither (non-zero, zero) nor (zero, non-zero): both bytes
            // non-zero, so this never counts toward either fraction.
            sample.extend_from_slice(b"xy");
        }
    }
    assert_eq!(sample.len(), pairs * 2);
    let got = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(got.encoding, UTF_16LE);
    assert_eq!(got.bom_len, 0);
}

#[test]
fn bomless_utf16_mirror_image_is_be_and_byte_swap_is_le() {
    // F50.10's own worked example: `Ahoj svet` as BOM-less UTF-16LE (18
    // bytes), and its byte-swapped form as UTF-16BE.
    let le: Vec<u8> = b"Ahoj svet".iter().flat_map(|&b| [b, 0]).collect();
    assert_eq!(le.len(), 18);
    let got_le = textenc::detect_with(&le, false, WINDOWS_1252);
    assert_eq!(got_le.encoding, UTF_16LE);
    assert_eq!(got_le.bom_len, 0);

    let be: Vec<u8> = le.chunks(2).flat_map(|p| [p[1], p[0]]).collect();
    let got_be = textenc::detect_with(&be, false, WINDOWS_1252);
    assert_eq!(got_be.encoding, UTF_16BE);
    assert_eq!(got_be.bom_len, 0);
}

#[test]
fn bomless_utf16_below_16_bytes_never_fires_rule_2() {
    // Same 9-character text, byte-swapped down to 14 bytes: below the
    // 16-byte minimum sample size, so rule 2 cannot apply no matter how
    // clean the NUL pattern is; it falls through to UTF-8 (ASCII + NULs is
    // valid UTF-8).
    let le: Vec<u8> = b"Ahoj svet".iter().flat_map(|&b| [b, 0]).collect();
    let short = &le[..14];
    assert_eq!(short.len(), 14);
    let got = textenc::detect_with(short, false, WINDOWS_1252);
    assert_eq!(got.encoding, UTF_8);
}

// ---------------------------------------------------------------------
// Rule 3: UTF-8 fallback, including `more_follows`.
// ---------------------------------------------------------------------

#[test]
fn plain_ascii_and_multibyte_utf8_and_empty_sample_are_utf8() {
    for sample in [&b"hello world"[..], "héllo".as_bytes(), &[][..]] {
        let got = textenc::detect_with(sample, false, WINDOWS_1252);
        assert_eq!(got.encoding, UTF_8);
        assert_eq!(got.bom_len, 0);
    }
}

#[test]
fn sample_ending_mid_character_is_utf8_only_when_more_follows() {
    // `SAMPLE_LEN` bytes of ASCII followed by the lead byte of `é` (0xC3)
    // with its continuation byte (0xA9) not present - a sample that "ends
    // mid-character" exactly as the acceptance criteria describe.
    let mut sample = vec![b'a'; SAMPLE_LEN - 1];
    sample.push(0xC3);
    assert_eq!(sample.len(), SAMPLE_LEN);

    let with_more = textenc::detect_with(&sample, true, WINDOWS_1252);
    assert_eq!(with_more.encoding, UTF_8);
    assert_eq!(with_more.bom_len, 0);

    let without_more = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(without_more.encoding, WINDOWS_1252);
    assert_eq!(without_more.bom_len, 0);
}

#[test]
fn an_actually_invalid_utf8_sequence_is_never_rescued_by_more_follows() {
    // 0xFF is not a valid UTF-8 lead byte under any continuation, so
    // `more_follows = true` must not rescue it - this is a genuine encoding
    // error, not a truncated sample.
    let sample = [b'h', b'i', 0xFF, b'!'];
    for more_follows in [false, true] {
        let got = textenc::detect_with(&sample, more_follows, WINDOWS_1252);
        assert_eq!(got.encoding, WINDOWS_1252);
    }
}

// ---------------------------------------------------------------------
// Rule 4: ANSI fallback for genuinely binary/non-UTF content.
// ---------------------------------------------------------------------

#[test]
fn mz_dos_header_falls_back_to_ansi() {
    // F50.10's own `d.bin` example: too short for rule 2, `0x90` alone is
    // not valid UTF-8, so rule 4 (ansi) applies and decodes `4D 5A` as `MZ`.
    let sample = [0x4D, 0x5A, 0x90, 0x00, 0x00, 0x00];
    let got = textenc::detect_with(&sample, false, WINDOWS_1250);
    assert_eq!(got.encoding, WINDOWS_1250);
    assert_eq!(got.bom_len, 0);
    let (decoded, _enc, _had_errors) = got.encoding.decode(&sample[..2]);
    assert_eq!(decoded, "MZ");
}

#[test]
fn genuinely_binary_content_with_many_non_zero_bytes_is_ansi() {
    // A pseudo-random byte soup, deliberately avoiding NUL bytes so rule 2
    // cannot fire, and deliberately invalid as UTF-8 (lone high bytes with
    // no valid continuation structure).
    let mut sample = Vec::with_capacity(256);
    for i in 0u8..=255 {
        if i != 0 {
            sample.push(i);
        }
    }
    // Front-load some bytes that are invalid UTF-8 continuations to force a
    // rule-3 failure early in the sample.
    let mut full = vec![0x80, 0x81, 0x82, 0xFF, 0xFE, 0xC0, 0xC1];
    full.extend(sample);
    let got = textenc::detect_with(&full, false, WINDOWS_1252);
    assert_eq!(got.encoding, WINDOWS_1252);
}

#[test]
fn ansi_fallback_uses_whichever_encoding_is_injected() {
    // The same undecodable sample, with two different injected ANSI
    // fallbacks, must each come back as exactly that fallback - confirming
    // rule 4 is a pure passthrough of its `ansi` parameter.
    let sample = [0x68, 0xE9, 0x6C, 0x6C, 0x6F]; // 'h' + invalid lead + 'llo'
    let got_1252 = textenc::detect_with(&sample, false, WINDOWS_1252);
    assert_eq!(got_1252.encoding, WINDOWS_1252);
    let got_1250 = textenc::detect_with(&sample, false, WINDOWS_1250);
    assert_eq!(got_1250.encoding, WINDOWS_1250);
}

// ---------------------------------------------------------------------
// `system_ansi()`: real, sane, non-panicking, consistent across calls.
// ---------------------------------------------------------------------

#[test]
fn system_ansi_does_not_panic_and_is_consistent_across_calls() {
    let first = textenc::system_ansi();
    let second = textenc::system_ansi();
    // Same `&'static Encoding` both times (the `OnceLock` cache), and a real
    // encoding usable for decoding (not some sentinel/null value).
    assert_eq!(first, second);
    let (decoded, _had_errors) = first.decode_without_bom_handling(b"A");
    assert_eq!(decoded, "A");
}

#[test]
fn system_ansi_is_windows_1252_off_windows() {
    if !cfg!(windows) {
        assert_eq!(textenc::system_ansi(), WINDOWS_1252);
    }
}

#[test]
fn system_ansi_is_single_or_double_byte_known_encoding() {
    // Whatever `system_ansi()` returns, it must be one of the encodings
    // F50.10 rule 4 / 5.27's table names, confirming `detect`'s real
    // (non-`_with`) path also produces something sane end to end.
    let ansi = textenc::system_ansi();
    let known: &[&'static Encoding] = &[
        encoding_rs::WINDOWS_874,
        encoding_rs::WINDOWS_1250,
        encoding_rs::WINDOWS_1251,
        WINDOWS_1252,
        encoding_rs::WINDOWS_1253,
        encoding_rs::WINDOWS_1254,
        encoding_rs::WINDOWS_1255,
        encoding_rs::WINDOWS_1256,
        encoding_rs::WINDOWS_1257,
        encoding_rs::WINDOWS_1258,
        encoding_rs::SHIFT_JIS,
        encoding_rs::GBK,
        encoding_rs::EUC_KR,
        encoding_rs::BIG5,
        UTF_8,
    ];
    assert!(
        known.contains(&ansi),
        "system_ansi() returned an unexpected encoding: {ansi:?}"
    );
}

#[test]
fn detect_public_entry_point_uses_system_ansi_for_rule_4() {
    // Exercise `detect` itself (not just the `detect_with` test seam) end to
    // end: a sample that must fall through to rule 4 should come back as
    // exactly `system_ansi()`.
    let sample = [0x68, 0xE9, 0x6C, 0x6C, 0x6F];
    let got = textenc::detect(&sample, false);
    assert_eq!(got.encoding, textenc::system_ansi());
    assert_eq!(got.bom_len, 0);
}

#[test]
fn detect_public_entry_point_still_finds_a_bom_without_touching_system_ansi() {
    let sample = [0xEF, 0xBB, 0xBF, b'x'];
    let got = textenc::detect(&sample, false);
    assert_eq!(got.encoding, UTF_8);
    assert_eq!(got.bom_len, 3);
}
