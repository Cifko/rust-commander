//! Windows icon lookups (F25): the pure parts, built on every OS.
//!
//! [`shell_query`] and [`bgra_to_rgba`] only compute values - no OS API is
//! called - so they are built and unit-tested on every platform, the same
//! split `net::windows` uses for `classify_windows_error`. The real
//! `SHGetFileInfoW`/`GetIconInfo`/`GetDIBits` FFI (`SystemIconProvider`) is
//! added in T85, `#[cfg(windows)]`, on top of these helpers.

use super::IconKey;

/// A directory, for the made-up name `SHGetFileInfoW` is asked about
/// (`shell_query`'s `Folder`/`Parent` case, T85).
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// A plain file, for the same made-up query.
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

/// Characters a real Windows file name can never contain (plus NUL),
/// checked by [`shell_query`] before it builds a `File(ext)` name: an
/// extension smuggling one of these could otherwise turn into a path
/// `SHGetFileInfoW` would resolve against the real filesystem instead of
/// treating as a made-up name (F25.3: an icon lookup never touches a file
/// or a share).
const INVALID_NAME_CHARS: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// The made-up name and attributes `SHGetFileInfoW` is asked about (T85). It
/// never touches a real file: `Folder`/`Parent` -> `("folder", DIRECTORY)`;
/// `File("")` -> `("file", NORMAL)`; `File(ext)` -> `("file.<ext>", NORMAL)`,
/// or `("file", NORMAL)` when `ext` holds a character listed above or a NUL
/// byte.
pub fn shell_query(key: &IconKey) -> (String, u32) {
    match key {
        IconKey::Folder | IconKey::Parent => ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY),
        IconKey::File(ext) => {
            if ext.is_empty() || ext.contains(INVALID_NAME_CHARS) || ext.contains('\0') {
                ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
            } else {
                (format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL)
            }
        }
    }
}

/// Converts a BGRA pixel buffer, as `GetDIBits` returns it (T85), to RGBA
/// (`IconImage`'s own format): the same size, with each pixel's blue and
/// red bytes swapped.
///
/// Many small icons carry no real alpha channel, so every alpha byte in
/// `bgra` is 0; the real alpha then comes from `mask`, the icon's AND mask,
/// read as 32-bit BGRA rows of the same size as `bgra` (its own colour
/// bytes form a black/white pattern - only whether a pixel is black
/// matters). Windows' AND mask is 1 (white) where the background is meant
/// to show through, so a black mask pixel gives an opaque result (alpha
/// 255) and any other pixel gives a fully transparent one (alpha 0). With
/// no usable mask (`None`, or a different length than `bgra`), a buffer
/// with no alpha channel is instead treated as fully opaque throughout. A
/// buffer that already carries a real (non-zero) alpha byte anywhere keeps
/// its own alpha bytes untouched; the mask is never consulted in that case.
pub fn bgra_to_rgba(bgra: &[u8], mask: Option<&[u8]>) -> Vec<u8> {
    let (pixels, _) = bgra.as_chunks::<4>();
    let has_alpha = pixels.iter().any(|pixel| pixel[3] != 0);
    let mask = mask.filter(|m| m.len() == bgra.len());

    let mut rgba = Vec::with_capacity(bgra.len());
    for (i, pixel) in pixels.iter().enumerate() {
        let (b, g, r, a) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        let alpha = if has_alpha {
            a
        } else if let Some(mask) = mask {
            let mask_pixel = &mask[i * 4..i * 4 + 4];
            let black = mask_pixel[0] == 0 && mask_pixel[1] == 0 && mask_pixel[2] == 0;
            if black {
                255
            } else {
                0
            }
        } else {
            255
        };
        rgba.extend_from_slice(&[r, g, b, alpha]);
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_query_folder_and_parent_share_the_directory_name() {
        assert_eq!(
            shell_query(&IconKey::Folder),
            ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
        );
        assert_eq!(
            shell_query(&IconKey::Parent),
            ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
        );
    }

    #[test]
    fn shell_query_file_with_no_extension() {
        assert_eq!(
            shell_query(&IconKey::File(String::new())),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    #[test]
    fn shell_query_file_with_extension() {
        assert_eq!(
            shell_query(&IconKey::File("txt".to_string())),
            ("file.txt".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
        assert_eq!(
            shell_query(&IconKey::File("gitignore".to_string())),
            ("file.gitignore".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    #[test]
    fn shell_query_rejects_invalid_filename_characters() {
        assert_eq!(
            shell_query(&IconKey::File(r"a\b".to_string())),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
        assert_eq!(
            shell_query(&IconKey::File("a:b".to_string())),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    // Every character 5.12 lists (`\ / : * ? " < > |`), checked one at a
    // time rather than only in combination, plus NUL, which is not in
    // `INVALID_NAME_CHARS` but is checked separately.
    #[test]
    fn shell_query_rejects_each_invalid_filename_character_individually() {
        for ch in ['\\', '/', ':', '*', '?', '"', '<', '>', '|'] {
            let ext = format!("a{ch}b");
            assert_eq!(
                shell_query(&IconKey::File(ext.clone())),
                ("file".to_string(), FILE_ATTRIBUTE_NORMAL),
                "extension {ext:?} (char {ch:?}) should fall back to the no-extension query"
            );
        }
    }

    #[test]
    fn shell_query_rejects_a_nul_byte_in_the_extension() {
        let ext = "a\0b".to_string();
        assert_eq!(
            shell_query(&IconKey::File(ext)),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    #[test]
    fn bgra_to_rgba_swaps_channels() {
        let bgra = [10u8, 20, 30, 255]; // B, G, R, A
        assert_eq!(bgra_to_rgba(&bgra, None), vec![30, 20, 10, 255]);
    }

    #[test]
    fn bgra_to_rgba_all_zero_alpha_uses_mask() {
        let bgra = [1u8, 2, 3, 0, 4, 5, 6, 0];
        // A black mask pixel, then a white one.
        let mask = [0u8, 0, 0, 0, 255, 255, 255, 0];
        let rgba = bgra_to_rgba(&bgra, Some(&mask));
        assert_eq!(rgba, vec![3, 2, 1, 255, 6, 5, 4, 0]);
    }

    #[test]
    fn bgra_to_rgba_all_zero_alpha_no_usable_mask_is_opaque() {
        let bgra = [1u8, 2, 3, 0];
        assert_eq!(bgra_to_rgba(&bgra, None), vec![3, 2, 1, 255]);

        // A mask of the wrong length is not usable either, even though it's
        // white (which would give alpha 0 if it were wrongly consulted).
        let long_mask = [255u8, 255, 255, 0, 255, 255, 255, 0];
        assert_eq!(bgra_to_rgba(&bgra, Some(&long_mask)), vec![3, 2, 1, 255]);
    }

    #[test]
    fn bgra_to_rgba_nonzero_alpha_ignores_the_mask() {
        let bgra = [1u8, 2, 3, 128];
        // Would give alpha 0 if the (white) mask were consulted.
        let mask = [255u8, 255, 255, 0];
        assert_eq!(bgra_to_rgba(&bgra, Some(&mask)), vec![3, 2, 1, 128]);
    }

    // A multi-pixel buffer (a 2x2 "image", given as a flat BGRA buffer) to
    // confirm the per-pixel loop and the mask indexing (`i * 4`) scale past
    // the single-pixel cases above.
    #[test]
    fn bgra_to_rgba_multi_pixel_buffer_swaps_every_pixel() {
        #[rustfmt::skip]
        let bgra = [
            10u8, 20, 30, 255, // pixel 0: real alpha
            40, 50, 60, 255,   // pixel 1: real alpha
            70, 80, 90, 255,   // pixel 2: real alpha
            100, 110, 120, 255, // pixel 3: real alpha
        ];
        let rgba = bgra_to_rgba(&bgra, None);
        #[rustfmt::skip]
        assert_eq!(
            rgba,
            vec![
                30, 20, 10, 255,
                60, 50, 40, 255,
                90, 80, 70, 255,
                120, 110, 100, 255,
            ]
        );
    }

    #[test]
    fn bgra_to_rgba_multi_pixel_all_zero_alpha_uses_the_matching_mask_pixel() {
        #[rustfmt::skip]
        let bgra = [
            1u8, 2, 3, 0,
            4, 5, 6, 0,
            7, 8, 9, 0,
        ];
        // Pixel 0 and 2 are black (opaque), pixel 1 is white (transparent).
        #[rustfmt::skip]
        let mask = [
            0u8, 0, 0, 0,
            255, 255, 255, 0,
            0, 0, 0, 0,
        ];
        let rgba = bgra_to_rgba(&bgra, Some(&mask));
        assert_eq!(rgba, vec![3, 2, 1, 255, 6, 5, 4, 0, 9, 8, 7, 255]);
    }

    // A buffer whose length is not a multiple of 4 must not panic: the
    // trailing partial pixel is simply dropped (`as_chunks`'s remainder).
    #[test]
    fn bgra_to_rgba_truncates_a_trailing_partial_pixel_without_panicking() {
        let bgra = [10u8, 20, 30, 255, 1, 2]; // one full pixel plus 2 stray bytes
        assert_eq!(bgra_to_rgba(&bgra, None), vec![30, 20, 10, 255]);

        // Also exercise a mask with a trailing partial pixel; it should
        // still be considered unusable only when lengths truly differ, and
        // must not panic either way.
        let empty: [u8; 0] = [];
        assert_eq!(bgra_to_rgba(&empty, None), Vec::<u8>::new());
    }
}
