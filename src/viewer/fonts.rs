//! T134 (F36.10, Q177): locates the Windows system font files the built-in
//! viewer installs as Unicode fallbacks of egui's Monospace family - see
//! `ui/viewer_view.rs::install_viewer_fonts` for the (`#[cfg(windows)]`-only)
//! installation itself, the sole caller of [`fallback_font_files`].
//! Deliberately egui-free and free of any OS-specific API beyond plain
//! environment/filesystem lookups, so [`fallback_font_files`]'s own unit
//! tests, below, need no `#[cfg(windows)]` guard and never touch the real
//! `%WINDIR%\Fonts` - only `install_viewer_fonts`'s own real-font test does
//! that.
//!
//! T129 (UX review Finding 36) reuses [`fonts_dir`] unchanged for the same
//! purpose on the *main window*'s own Proportional and Monospace families,
//! Proportional for the panel listing and every other label that shows a
//! file or folder name, Monospace for the F37 compare view's
//! `TextStyle::Monospace` text, and (as a side effect `ui/mod.rs::
//! install_main_window_fonts`'s own doc comment explains in full) so that
//! `install_viewer_fonts`'s *own* later Monospace install of these same
//! bare file names is not silently dropped by `egui::Context::add_font`'s
//! name-collision check - see [`main_window_fallback_font_files`]'s own doc
//! comment for its own list, and `ui/mod.rs::install_main_window_fonts` for
//! that installation side.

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

/// Shared by [`fallback_font_files`] and [`main_window_fallback_font_files`]:
/// given an ordered list of candidate names - each itself a list of
/// alternatives, the first of which that exists under `dir` wins (the same
/// "`.ttc` over `.ttf`" preference both lists need for Nirmala) - returns
/// the `(path, face index 0)` pairs for every candidate that resolves to a
/// real file, in the candidates' own order. A candidate with no existing
/// alternative under `dir` is simply skipped (checked, and dropped, in
/// place rather than filtered afterwards), so the relative order of
/// whichever candidates *do* resolve is preserved exactly as given.
fn resolve_fallback_fonts(dir: &Path, candidates: &[&[&str]]) -> Vec<(PathBuf, u32)> {
    let mut files = Vec::new();
    for alternatives in candidates {
        for name in *alternatives {
            let path = dir.join(name);
            if path.is_file() {
                files.push((path, 0));
                break;
            }
        }
    }
    files
}

/// Q177's fallback-font list, in its own stated order, each paired with the
/// font face index `ui/viewer_view.rs::install_viewer_fonts` passes straight
/// to `FontData`: `segoeui.ttf` (Hebrew, Arabic, extended Latin),
/// `seguisym.ttf` (symbols), `msyh.ttc` face 0 (CJK), `malgun.ttf` (Hangul),
/// and `Nirmala.ttc` face 0 - or, if that `.ttc` isn't present, `Nirmala.ttf`
/// instead (Indic scripts).
pub fn fallback_font_files(dir: &Path) -> Vec<(PathBuf, u32)> {
    resolve_fallback_fonts(
        dir,
        &[
            &["segoeui.ttf"],
            &["seguisym.ttf"],
            &["msyh.ttc"],
            &["malgun.ttf"],
            &["Nirmala.ttc", "Nirmala.ttf"],
        ],
    )
}

/// T129 (UX review Finding 36)'s own fallback list for the main window's
/// Proportional *and* Monospace families (code review round 2 MAJOR: both,
/// not Proportional alone - the F37 compare view renders file content in
/// `TextStyle::Monospace`, and installing into Monospace here also keeps
/// `install_viewer_fonts`'s own later Monospace install of these same bare
/// file names from being silently dropped by egui's name-collision check -
/// see `ui/mod.rs::install_main_window_fonts`'s own doc comment for the full
/// explanation), installed by `ui/mod.rs::install_main_window_fonts`.
/// Finding 36's own "Proposed fix" text (and T129's checkbox) names Segoe UI
/// (`segoeui.ttf`), Microsoft YaHei (`msyh.ttc`), Yu Gothic (`YuGothR.ttc`),
/// Malgun Gothic (`malgun.ttf`) and Nirmala UI (`Nirmala.ttc`/`Nirmala.ttf`).
/// Deliberately reconciled against [`fallback_font_files`] above rather
/// than reused as-is, because the two lists disagree on two entries:
///
/// - No `seguisym.ttf`: a file *name* is far less likely than arbitrary file
///   *content* (what the viewer's own Monospace list is for) to need the
///   Symbols block, and Finding 36/T129's own text never mentions it.
/// - Has `YuGothR.ttc`, which [`fallback_font_files`] above does not - see
///   the "T161 fix round 1" paragraph below for why it's back.
///
/// *T161 (UX review Finding 51) round 1:* dropped `YuGothR.ttc` (Yu Gothic,
/// T129's original text above, ~13.8MB on this machine) from this list
/// entirely, reasoning that `msyh.ttc` alone already had real glyphs for
/// Hiragana, Katakana *and* Kanji
/// (`ui/mod.rs::install_main_window_fonts_tests::
/// msyh_alone_covers_hiragana_katakana_and_kanji`) and so Yu Gothic never
/// added any coverage `msyh.ttc` didn't already have.
///
/// *T161 fix round 1 (ux review MAJOR):* that premise only held for the
/// handful of basic Hiragana/Katakana/Kanji samples it was actually checked
/// against - a full `egui::Fonts::has_glyphs` sweep of every codepoint
/// U+0020-U+3FFFF against the real font chain found 1,087 codepoints in the
/// Proportional family (1,022 in Monospace) that `msyh.ttc` does *not*
/// cover but `YuGothR.ttc` does, including everyday-use kanji encoded only
/// in CJK Extension B (e.g. 𠮟 U+20B9F, 𠮷 U+20BB7 - as in 𠮷野家 and many
/// real surnames), 80 CJK
/// Compatibility Ideographs used in real Japanese person/place names (e.g.
/// 塚 U+FA10, 神 U+FA19, 福 U+FA1B), and 226 Enclosed CJK/Compatibility
/// characters including business-name marks (㈲ U+3232), era signs (㍻
/// U+337B) and circled katakana (㋐-㋾). Filenames exercising these
/// (`𠮷野家メニュー.txt`, `㈲山田商店.txt`, `塚本.txt`) rendered with tofu
/// boxes in the main-window listing with Yu Gothic dropped, at every ppp, in
/// both panels, restored to zero missing glyphs with it back. `YuGothR.ttc`
/// is therefore restored here, right after `msyh.ttc` - the same relative
/// order T129 originally had it in - so `msyh.ttc` still wins for every
/// glyph it does cover (per T129's original priority intent) and Yu Gothic
/// only fills the real gaps it doesn't, rather than being dead weight for
/// the handful of samples a narrow check happened to look at.
pub fn main_window_fallback_font_files(dir: &Path) -> Vec<(PathBuf, u32)> {
    resolve_fallback_fonts(
        dir,
        &[
            &["segoeui.ttf"],
            &["msyh.ttc"],
            &["YuGothR.ttc"],
            &["malgun.ttf"],
            &["Nirmala.ttc", "Nirmala.ttf"],
        ],
    )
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

    /// T129's own task text: "a headless check that the font set includes
    /// the fallback when the file exists" - on a temp dir holding only
    /// `YuGothR.ttc`, that one file comes back, at face index 0.
    #[test]
    fn main_window_fallback_font_files_includes_a_fallback_that_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("YuGothR.ttc"), b"fake yu gothic").expect("write");

        let files = main_window_fallback_font_files(dir.path());

        assert_eq!(files, vec![(dir.path().join("YuGothR.ttc"), 0)]);
    }

    /// T129's own task text: "... and starts cleanly when it does not" - an
    /// empty dir (no fallback files at all) must not panic or error, just
    /// return an empty list.
    #[test]
    fn main_window_fallback_font_files_on_an_empty_dir_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(main_window_fallback_font_files(dir.path()).is_empty());
    }

    /// Same Nirmala `.ttc`-over-`.ttf` preference as `fallback_font_files`.
    #[test]
    fn main_window_fallback_font_files_prefers_the_ttc_over_the_ttf_for_nirmala() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Nirmala.ttc"), b"fake ttc").expect("write");
        std::fs::write(dir.path().join("Nirmala.ttf"), b"fake ttf").expect("write");

        let files = main_window_fallback_font_files(dir.path());

        assert_eq!(files, vec![(dir.path().join("Nirmala.ttc"), 0)]);
    }

    /// Every file present gives back the whole T129 list, in order -
    /// `seguisym.ttf` (present here too, but not part of this list) left
    /// out, `YuGothR.ttc` (restored by T161 fix round 1/Finding 51 - see
    /// this module's own doc comment on [`main_window_fallback_font_files`])
    /// included, right after `msyh.ttc`.
    #[test]
    fn main_window_fallback_font_files_with_every_file_present_returns_the_whole_t129_list_in_order(
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in [
            "segoeui.ttf",
            "seguisym.ttf",
            "msyh.ttc",
            "YuGothR.ttc",
            "malgun.ttf",
            "Nirmala.ttc",
        ] {
            std::fs::write(dir.path().join(name), b"fake").expect("write");
        }

        let files = main_window_fallback_font_files(dir.path());

        assert_eq!(
            files,
            vec![
                (dir.path().join("segoeui.ttf"), 0),
                (dir.path().join("msyh.ttc"), 0),
                (dir.path().join("YuGothR.ttc"), 0),
                (dir.path().join("malgun.ttf"), 0),
                (dir.path().join("Nirmala.ttc"), 0),
            ]
        );
    }

    /// T161 fix round 1 (ux review MAJOR, Finding 51): `YuGothR.ttc` is
    /// restored to [`main_window_fallback_font_files`] (right after
    /// `msyh.ttc`, same relative order T129 originally had it in) once a
    /// full codepoint sweep showed dropping it lost real glyph coverage
    /// `msyh.ttc` doesn't have on its own - see this module's own doc
    /// comment on [`main_window_fallback_font_files`] for the measurement.
    /// The two lists' remaining, deliberate disagreement is now two-way:
    /// `fallback_font_files` (T134, Monospace) picks up `seguisym.ttf` but
    /// not `YuGothR.ttc`; `main_window_fallback_font_files` (T129,
    /// Proportional) picks up `YuGothR.ttc` but not `seguisym.ttf`.
    #[test]
    fn the_two_lists_disagree_on_symbols_and_yu_gothic_in_opposite_directions() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["seguisym.ttf", "YuGothR.ttc"] {
            std::fs::write(dir.path().join(name), b"fake").expect("write");
        }

        let viewer_list = fallback_font_files(dir.path());
        let main_window_list = main_window_fallback_font_files(dir.path());

        assert!(
            !viewer_list.contains(&(dir.path().join("YuGothR.ttc"), 0)),
            "the viewer's Monospace list must not pick up Yu Gothic"
        );
        assert!(
            viewer_list.contains(&(dir.path().join("seguisym.ttf"), 0)),
            "the viewer's Monospace list must still pick up Symbols"
        );
        assert!(
            main_window_list.contains(&(dir.path().join("YuGothR.ttc"), 0)),
            "the main window's Proportional list must pick up Yu Gothic, \
             restored by T161 fix round 1"
        );
        assert!(
            !main_window_list.contains(&(dir.path().join("seguisym.ttf"), 0)),
            "the main window's Proportional list must not pick up Symbols"
        );
    }
}
