//! T226 (F44, deferred follow-up filed during T224's tester pass): row-by-row
//! spot-check tests for the 4 `KEY_HELP` sections that, at the time, had no
//! `ui/keys.rs` mapper and so were entirely `Chords::Unchecked` - Settings
//! window, Dialogs, Path field and Queue window. `has_mapper` in
//! `src/ui/key_help.rs`'s own coverage test excluded these 4 sections by
//! construction (there was no mapper to check them against), so before this
//! file nothing verified that their displayed text actually matched
//! DESIGN.md 5.23 - confirmed by hand during T224's tester pass: swapping
//! Settings' `Enter`/`Esc` text left `cargo test` green.
//!
//! T221 (F44 deferred follow-up, landed after this file) gave each of these
//! 4 sections its own `ui/keys.rs::map_*` function and turned their Enter/
//! Esc(/Tab) rows into checked chords, so `src/ui/key_help.rs`'s coverage
//! test now covers their chords too (`has_mapper` no longer excludes them).
//! This file's own job is unchanged by that and still worth keeping: it only
//! ever compared *text* (`row.keys`/`row.action`), which the coverage test
//! still does not check at all - a swapped action string with a correct
//! chord would still pass `coverage_every_checked_section_matches_its_mapper_
//! exactly` silently, exactly the gap T226 originally closed.
//!
//! This mirrors the `row_texts`-style exact-text comparison
//! `tests/key_help_t218_acceptance.rs` already uses for the History popup,
//! Bookmark popup and Viewer sections (chosen there, and here, over the
//! chord-including `row_full` helper used for Panels/Command line, because
//! at the time every row in all 4 of these sections was `Chords::Unchecked` -
//! there were no chords to compare; still used here rather than switching to
//! `row_full` now, since this file's purpose is text-only coverage, not a
//! second copy of the chord checks `src/ui/key_help.rs`'s own test already
//! does).

use commander::ui::key_help::{HelpContext, KEY_HELP};

/// The exact `(keys, action)` text pairs, in order, of a section's rows -
/// for comparing against DESIGN.md 5.23's own table text by hand. Identical
/// in spirit to `tests/key_help_t218_acceptance.rs`'s own `row_texts` helper;
/// duplicated locally rather than shared because integration test binaries
/// in `tests/` cannot import from one another.
fn row_texts(context: HelpContext) -> Vec<(&'static str, &'static str)> {
    KEY_HELP
        .iter()
        .find(|s| s.context == context)
        .unwrap_or_else(|| panic!("KEY_HELP has a {context:?} section"))
        .rows
        .iter()
        .map(|r| (r.keys, r.action))
        .collect()
}

/// Spot-check (DESIGN.md 5.23, section 8 "Path field (click a panel's
/// path)"): every row's exact `(keys, action)`, transcribed by hand from the
/// design doc's table.
#[test]
fn path_field_rows_match_design_doc_5_23_section_8() {
    assert_eq!(
        row_texts(HelpContext::PathField),
        vec![
            ("Enter", "Go to the typed path"),
            ("Esc", "Cancel"),
            ("Tab", "Cancel and switch to the other panel"),
        ]
    );
}

/// Spot-check (DESIGN.md 5.23, section 9 "Dialogs").
#[test]
fn dialogs_rows_match_design_doc_5_23_section_9() {
    assert_eq!(
        row_texts(HelpContext::Dialogs),
        vec![
            ("Enter", "Press the default button"),
            ("Esc", "Cancel"),
            ("Tab / Shift+Tab", "Next / previous button or field"),
            (
                "Up / Down",
                "In the Pack dialog's compression level: lower / raise the level"
            ),
        ]
    );
}

/// Spot-check (DESIGN.md 5.23, section 10 "Settings window") - this is the
/// exact section T224's tester swapped `Enter`/`Esc` text on by hand to prove
/// the gap T226 closes was real.
#[test]
fn settings_window_rows_match_design_doc_5_23_section_10() {
    assert_eq!(
        row_texts(HelpContext::Settings),
        vec![
            ("Enter", "Save and close (OK)"),
            ("Esc", "Close without saving (Cancel)"),
            ("Tab / Shift+Tab", "Next / previous control"),
        ]
    );
}

/// Spot-check (DESIGN.md 5.23, section 11 "Queue window").
#[test]
fn queue_window_rows_match_design_doc_5_23_section_11() {
    assert_eq!(row_texts(HelpContext::Queue), vec![("Esc", "Close")]);
}
