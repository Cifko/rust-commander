//! T134 (F36.10, Q177): locates the Windows system font files the built-in
//! viewer installs as Unicode fallbacks of egui's Monospace family - see
//! `ui/viewer_view.rs::install_viewer_fonts` for the (`#[cfg(windows)]`-only)
//! installation itself, the sole caller of this module. Deliberately
//! egui-free and free of any OS-specific API beyond plain environment/
//! filesystem lookups, so [`fallback_font_files`]'s own unit tests, below,
//! need no `#[cfg(windows)]` guard and never touch the real `%WINDIR%\Fonts`
//! - only `install_viewer_fonts`'s own real-font test does that.

use std::path::{Path, PathBuf};

/// `%WINDIR%\Fonts` - the directory [`fallback_font_files`] looks in.
/// `WINDIR` is read from the environment, falling back to `C:\Windows`
/// (Q177) when it is unset or empty.
pub fn fonts_dir() -> PathBuf {
    let windir = std::env::var_os("WINDIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    windir.join("Fonts")
}

/// Q177's fallback-font list, in its own stated order, each paired with the
/// font face index `ui/viewer_view.rs::install_viewer_fonts` passes straight
/// to `FontData`: `segoeui.ttf` (Hebrew, Arabic, extended Latin),
/// `seguisym.ttf` (symbols), `msyh.ttc` face 0 (CJK), `malgun.ttf` (Hangul),
/// and `Nirmala.ttc` face 0 - or, if that `.ttc` isn't present, `Nirmala.ttf`
/// instead (Indic scripts). A file that doesn't exist under `dir` is simply
/// skipped (checked, and dropped, in place rather than filtered afterwards),
/// so the relative order of whichever files *do* exist is preserved exactly
/// as Q177 states it, with every entry's face index at `0`.
pub fn fallback_font_files(dir: &Path) -> Vec<(PathBuf, u32)> {
    let mut files = Vec::new();
    for name in ["segoeui.ttf", "seguisym.ttf", "msyh.ttc", "malgun.ttf"] {
        let path = dir.join(name);
        if path.is_file() {
            files.push((path, 0));
        }
    }
    let ttc = dir.join("Nirmala.ttc");
    if ttc.is_file() {
        files.push((ttc, 0));
    } else {
        let ttf = dir.join("Nirmala.ttf");
        if ttf.is_file() {
            files.push((ttf, 0));
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T134's own task text: on a temp dir holding only `msyh.ttc` and
    /// `Nirmala.ttf`, returns exactly those two, in Q177's order, with face
    /// index 0.
    #[test]
    fn fallback_font_files_keeps_only_existing_files_in_q177_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("msyh.ttc"), b"fake msyh").expect("write");
        std::fs::write(dir.path().join("Nirmala.ttf"), b"fake nirmala").expect("write");

        let files = fallback_font_files(dir.path());

        assert_eq!(
            files,
            vec![
                (dir.path().join("msyh.ttc"), 0),
                (dir.path().join("Nirmala.ttf"), 0),
            ]
        );
    }

    #[test]
    fn fallback_font_files_on_an_empty_dir_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(fallback_font_files(dir.path()).is_empty());
    }

    /// Q177: "`Nirmala.ttc` face 0 (or `Nirmala.ttf` ...)" - the `.ttc` wins
    /// when both are present.
    #[test]
    fn fallback_font_files_prefers_the_ttc_over_the_ttf_for_nirmala() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Nirmala.ttc"), b"fake ttc").expect("write");
        std::fs::write(dir.path().join("Nirmala.ttf"), b"fake ttf").expect("write");

        let files = fallback_font_files(dir.path());

        assert_eq!(files, vec![(dir.path().join("Nirmala.ttc"), 0)]);
    }

    /// Every file present gives back the whole Q177 list, in order.
    #[test]
    fn fallback_font_files_with_every_file_present_returns_the_whole_q177_list_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in [
            "segoeui.ttf",
            "seguisym.ttf",
            "msyh.ttc",
            "malgun.ttf",
            "Nirmala.ttc",
        ] {
            std::fs::write(dir.path().join(name), b"fake").expect("write");
        }

        let files = fallback_font_files(dir.path());

        assert_eq!(
            files,
            vec![
                (dir.path().join("segoeui.ttf"), 0),
                (dir.path().join("seguisym.ttf"), 0),
                (dir.path().join("msyh.ttc"), 0),
                (dir.path().join("malgun.ttf"), 0),
                (dir.path().join("Nirmala.ttc"), 0),
            ]
        );
    }

    /// `fonts_dir` always ends in `Fonts`, whatever `WINDIR` resolves to -
    /// this reads the real environment variable (never mutates it: doing so
    /// in a test would race every other test running in the same process).
    #[test]
    fn fonts_dir_ends_in_fonts() {
        let dir = fonts_dir();
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("Fonts"));
    }
}
