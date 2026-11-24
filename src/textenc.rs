//! Text encoding detection for content search's text mode (F50.10, 5.27;
//! Q295). Egui-free, and shared so the F36 viewer could adopt it later
//! (Q295) - it only answers "what encoding is this sample", never decodes a
//! whole file itself; `findfiles::content` does that with the `encoding_rs`
//! `Decoder` this points at.
//!
//! [`detect`] applies F50.10's four rules in order (BOM, the BOM-less UTF-16
//! NUL-pattern heuristic, UTF-8 validity, then the system ANSI code page) to
//! a sample of up to [`SAMPLE_LEN`] bytes - the same 64 KiB page size as
//! `viewer::source::PAGE_SIZE` (F36's own chunk size). [`detect_with`] is the
//! test seam: rule 4 takes its ANSI fallback as a parameter instead of
//! calling [`system_ansi`], so tests never depend on the real machine's code
//! page.
//!
//! [`system_ansi`] is the one OS-specific piece (5.27 "Platforms", Q81): on
//! Windows it reads `GetACP()` through a one-function `extern "system"`
//! block private to this module (the Q83/Q119 pattern `fs::volume` and
//! others already use - `kernel32` is already linked by `ops/copy.rs`), and
//! maps the result through the table F50.10 rule 4 and this module's own
//! doc comments describe. Off Windows, and for any code page that table does
//! not name, it is Windows-1252. The lookup is cached in a `OnceLock`: the
//! system's code page cannot change while this process runs, so `GetACP()`
//! is only ever called once.

use std::sync::OnceLock;

use encoding_rs::{
    Encoding, BIG5, EUC_KR, GBK, SHIFT_JIS, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252,
};

/// The sample size [`detect`]/[`detect_with`] look at: F36's own page size
/// (`viewer::source::PAGE_SIZE`, 64 KiB), so content search and the viewer
/// agree on how much of a file "detection" means (5.27).
pub const SAMPLE_LEN: usize = crate::viewer::source::PAGE_SIZE;

/// F50.10's detection result: the encoding to decode the rest of the file
/// with, and how many bytes of `sample` were its BOM (0 when there was
/// none) - those bytes are not part of the searched text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    pub encoding: &'static Encoding,
    pub bom_len: usize,
}

/// F50.10's rules 1-4, using [`system_ansi`] for rule 4's fallback.
pub fn detect(sample: &[u8], more_follows: bool) -> Detected {
    detect_with(sample, more_follows, system_ansi())
}

/// [`detect`] with rule 4's ANSI fallback injected, rather than read from
/// [`system_ansi`] - the test seam F50.10's examples are checked through.
pub fn detect_with(sample: &[u8], more_follows: bool, ansi: &'static Encoding) -> Detected {
    // Rule 1: BOM. `Encoding::for_bom` already returns exactly the three
    // (encoding, length) pairs F50.10 rule 1 lists.
    if let Some((encoding, bom_len)) = Encoding::for_bom(sample) {
        return Detected { encoding, bom_len };
    }

    // Rule 2: BOM-less UTF-16, by NUL pattern.
    if let Some(encoding) = utf16_by_nul_pattern(sample) {
        return Detected {
            encoding,
            bom_len: 0,
        };
    }

    // Rule 3: UTF-8 validity, allowing a trailing incomplete sequence only
    // when the sample does not cover the whole file (`more_follows`).
    if is_valid_utf8_sample(sample, more_follows) {
        return Detected {
            encoding: UTF_8,
            bom_len: 0,
        };
    }

    // Rule 4: the system ANSI code page (or the injected stand-in).
    Detected {
        encoding: ansi,
        bom_len: 0,
    }
}

/// F50.10 rule 2: `sample` as byte pairs, only once there are at least 16
/// bytes to look at. At least 40% (non-zero, zero) pairs and at most 5%
/// (zero, non-zero) pairs means UTF-16LE; the mirror image means UTF-16BE.
/// A trailing odd byte (if `sample.len()` is odd) is not part of any pair
/// and is ignored.
fn utf16_by_nul_pattern(sample: &[u8]) -> Option<&'static Encoding> {
    if sample.len() < 16 {
        return None;
    }
    let pairs = sample.len() / 2;
    let mut non_zero_then_zero = 0usize;
    let mut zero_then_non_zero = 0usize;
    for i in 0..pairs {
        let a = sample[2 * i];
        let b = sample[2 * i + 1];
        if a != 0 && b == 0 {
            non_zero_then_zero += 1;
        } else if a == 0 && b != 0 {
            zero_then_non_zero += 1;
        }
    }
    let total = pairs as f64;
    let le_fraction = non_zero_then_zero as f64 / total;
    let be_fraction = zero_then_non_zero as f64 / total;
    if le_fraction >= 0.40 && be_fraction <= 0.05 {
        Some(UTF_16LE)
    } else if be_fraction >= 0.40 && le_fraction <= 0.05 {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// F50.10 rule 3: `sample` is valid UTF-8 on its own, or its only problem is
/// an incomplete (not invalid) sequence at the very end *and* `more_follows`
/// says the bytes that would complete it are still to come. An empty sample
/// is valid UTF-8 (the empty string).
fn is_valid_utf8_sample(sample: &[u8], more_follows: bool) -> bool {
    match std::str::from_utf8(sample) {
        Ok(_) => true,
        Err(e) => more_follows && e.error_len().is_none(),
    }
}

/// F50.10 rule 4 (5.27 "Platforms", Q81): the system's own ANSI code page.
/// On Windows, `GetACP()` mapped through the table below, cached after the
/// first call since it cannot change within a process's lifetime. Off
/// Windows, always Windows-1252.
pub fn system_ansi() -> &'static Encoding {
    static CACHE: OnceLock<&'static Encoding> = OnceLock::new();
    CACHE.get_or_init(|| {
        #[cfg(windows)]
        {
            encoding_for_code_page(win::get_acp())
        }
        #[cfg(not(windows))]
        {
            WINDOWS_1252
        }
    })
}

/// `GetACP()`'s return value mapped to an `encoding_rs` encoding (5.27
/// "`system_ansi`"): the Central European/Baltic/Cyrillic/Western/Turkish/
/// Hebrew/Arabic/Vietnamese single-byte pages (1250-1258), Thai (874), the
/// CJK double-byte pages (932 Shift_JIS, 936 GBK, 949 EUC-KR, 950 Big5), and
/// UTF-8 (65001). Anything else falls back to Windows-1252.
#[cfg_attr(not(windows), allow(dead_code))]
fn encoding_for_code_page(code_page: u32) -> &'static Encoding {
    match code_page {
        874 => encoding_rs::WINDOWS_874,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        932 => SHIFT_JIS,
        936 => GBK,
        949 => EUC_KR,
        950 => BIG5,
        65001 => UTF_8,
        _ => WINDOWS_1252,
    }
}

/// The Win32 FFI itself (5.27 "`system_ansi`", Q83/Q119): `kernel32`'s
/// `GetACP`, in a local `extern "system"` block kept private to this module;
/// [`system_ansi`] is the only way the rest of the crate reaches it.
#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetACP() -> u32;
    }

    /// `GetACP()` itself: no arguments, and Microsoft's own documentation
    /// does not describe any failure mode for it.
    pub(super) fn get_acp() -> u32 {
        // SAFETY: `GetACP` takes no arguments and has no documented failure
        // mode, so there is nothing for the caller to uphold or check.
        unsafe { GetACP() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSI: &Encoding = WINDOWS_1252;

    #[test]
    fn bom_utf8() {
        let got = detect_with(&[0xEF, 0xBB, 0xBF, 0x41], false, ANSI);
        assert_eq!(
            got,
            Detected {
                encoding: UTF_8,
                bom_len: 3
            }
        );
    }

    #[test]
    fn bom_utf16le() {
        let got = detect_with(&[0xFF, 0xFE, 0x41, 0x00], false, ANSI);
        assert_eq!(
            got,
            Detected {
                encoding: UTF_16LE,
                bom_len: 2
            }
        );
    }

    #[test]
    fn bom_utf16be() {
        let got = detect_with(&[0xFE, 0xFF, 0x00, 0x41], false, ANSI);
        assert_eq!(
            got,
            Detected {
                encoding: UTF_16BE,
                bom_len: 2
            }
        );
    }

    /// `A\0h\0o\0j\0 \0s\0v\0e\0t\0` (18 bytes): BOM-less UTF-16LE by the
    /// NUL-pattern heuristic.
    fn ahoj_svet_le() -> Vec<u8> {
        b"Ahoj svet"
            .iter()
            .flat_map(|&b| [b, 0])
            .collect::<Vec<u8>>()
    }

    #[test]
    fn bomless_utf16le_by_nul_pattern() {
        let sample = ahoj_svet_le();
        assert_eq!(sample.len(), 18);
        let got = detect_with(&sample, false, ANSI);
        assert_eq!(
            got,
            Detected {
                encoding: UTF_16LE,
                bom_len: 0
            }
        );
    }

    #[test]
    fn bomless_utf16be_by_nul_pattern() {
        // The byte-swapped form of the UTF-16LE sample above.
        let sample: Vec<u8> = ahoj_svet_le()
            .chunks(2)
            .flat_map(|pair| [pair[1], pair[0]])
            .collect();
        let got = detect_with(&sample, false, ANSI);
        assert_eq!(
            got,
            Detected {
                encoding: UTF_16BE,
                bom_len: 0
            }
        );
    }

    #[test]
    fn bomless_utf16_needs_at_least_16_bytes() {
        // 14 bytes is below rule 2's 16-byte minimum, so this falls through
        // to rule 3: ASCII plus NULs is valid UTF-8.
        let sample = &ahoj_svet_le()[..14];
        assert_eq!(sample.len(), 14);
        let got = detect_with(sample, false, ANSI);
        assert_eq!(got.encoding, UTF_8);
    }

    #[test]
    fn mz_header_is_ansi() {
        // `00 4D 5A 90 00 FF`: too short for rule 2 (6 bytes), `0x90` alone
        // is not valid UTF-8, so rule 4 (ansi) applies.
        let got = detect_with(&[0x00, 0x4D, 0x5A, 0x90, 0x00, 0xFF], false, ANSI);
        assert_eq!(got.encoding, ANSI);
        assert_eq!(got.bom_len, 0);
    }

    #[test]
    fn ascii_and_valid_utf8_and_empty_are_utf8() {
        for sample in [&b"plain ascii"[..], &[0x68, 0xC3, 0xA9][..], &[][..]] {
            let got = detect_with(sample, false, ANSI);
            assert_eq!(got.encoding, UTF_8);
            assert_eq!(got.bom_len, 0);
        }
    }

    #[test]
    fn invalid_utf8_falls_back_to_ansi() {
        // `h` + 0xE9 (a lead byte) + `l` (not a valid continuation byte).
        let got = detect_with(&[0x68, 0xE9, 0x6C, 0x6C, 0x6F], false, ANSI);
        assert_eq!(got.encoding, ANSI);
        assert_eq!(got.bom_len, 0);
    }

    /// 65,536 valid UTF-8 bytes, ending in the first byte of `é` (`0xC3`
    /// alone, with its continuation byte `0xA9` not included in the
    /// sample).
    fn truncated_e_acute_sample() -> Vec<u8> {
        let mut sample = vec![b'a'; SAMPLE_LEN - 1];
        sample.push(0xC3);
        assert_eq!(sample.len(), SAMPLE_LEN);
        sample
    }

    #[test]
    fn more_follows_true_accepts_trailing_partial_char_as_utf8() {
        let sample = truncated_e_acute_sample();
        let got = detect_with(&sample, true, ANSI);
        assert_eq!(got.encoding, UTF_8);
        assert_eq!(got.bom_len, 0);
    }

    #[test]
    fn more_follows_false_rejects_trailing_partial_char_as_ansi() {
        let sample = truncated_e_acute_sample();
        let got = detect_with(&sample, false, ANSI);
        assert_eq!(got.encoding, ANSI);
        assert_eq!(got.bom_len, 0);
    }

    /// Builds a [`SAMPLE_LEN`]-byte sample made of `le_pct`% (non-zero,
    /// zero) pairs followed by `be_pct`% (zero, non-zero) pairs, with the
    /// remainder plain ASCII pairs - the shape the 40%/5% UTF-16 heuristic
    /// (rule 2) tests below probe at various thresholds.
    fn utf16_mixed_sample(le_pct: f64, be_pct: f64) -> Vec<u8> {
        let pairs = SAMPLE_LEN / 2;
        let le_pairs = (pairs as f64 * le_pct) as usize;
        let be_pairs = (pairs as f64 * be_pct) as usize;
        let mut sample = Vec::with_capacity(SAMPLE_LEN);
        for i in 0..pairs {
            if i < le_pairs {
                sample.extend_from_slice(&[b'a', 0]);
            } else if i < le_pairs + be_pairs {
                sample.extend_from_slice(&[0, b'a']);
            } else {
                sample.extend_from_slice(b"ab");
            }
        }
        sample
    }

    /// A 64 KiB sample whose pairs are 30% (non-zero, zero): below the 40%
    /// threshold, so rule 2 does not fire.
    #[test]
    fn utf16_below_40_percent_threshold_is_not_utf16() {
        let sample = utf16_mixed_sample(0.30, 0.0);
        let got = detect_with(&sample, false, ANSI);
        assert_ne!(got.encoding, UTF_16LE);
        assert_ne!(got.encoding, UTF_16BE);
    }

    /// A 64 KiB sample that is 41% (non-zero, zero) but 6% (zero,
    /// non-zero): over the 40% threshold but also over the 5% mirror
    /// threshold, so rule 2 still does not fire.
    #[test]
    fn utf16_over_5_percent_mirror_threshold_is_not_utf16() {
        let sample = utf16_mixed_sample(0.41, 0.06);
        let got = detect_with(&sample, false, ANSI);
        assert_ne!(got.encoding, UTF_16LE);
        assert_ne!(got.encoding, UTF_16BE);
    }

    /// A 64 KiB sample that is 41% (non-zero, zero) and 0% (zero,
    /// non-zero): over the 40% threshold and well under the 5% mirror
    /// threshold, so rule 2 fires and pins UTF-16LE as the detected
    /// encoding (not just "not ANSI/UTF-8").
    #[test]
    fn utf16_over_40_percent_threshold_is_utf16le() {
        let sample = utf16_mixed_sample(0.41, 0.0);
        let got = detect_with(&sample, false, ANSI);
        assert_eq!(got.encoding, UTF_16LE);
    }

    /// A 64 KiB sample that is 41% (non-zero, zero) and exactly 5% (zero,
    /// non-zero): right at the 5% mirror threshold. Pins that the 5%
    /// comparison is `<=`, not `<` - if it were `<`, this sample would wrongly
    /// fail to be detected as UTF-16.
    #[test]
    fn utf16_at_5_percent_mirror_threshold_is_utf16le() {
        let sample = utf16_mixed_sample(0.41, 0.05);
        let got = detect_with(&sample, false, ANSI);
        assert_eq!(got.encoding, UTF_16LE);
    }

    #[test]
    fn system_ansi_is_one_of_the_table_or_windows_1252() {
        let ansi = system_ansi();
        let table: &[&Encoding] = &[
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
            SHIFT_JIS,
            GBK,
            EUC_KR,
            BIG5,
            UTF_8,
        ];
        assert!(table.contains(&ansi));
        if !cfg!(windows) {
            assert_eq!(ansi, WINDOWS_1252);
        }
    }
}
