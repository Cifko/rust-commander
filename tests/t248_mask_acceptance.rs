//! Tester's independent acceptance pass for T248 (F49.5): `commander::mask::NameMask`.
//!
//! This exercises the public API directly (not the existing `src/mask.rs`
//! unit tests, which the programmer wrote and which a previous review round
//! already covers) against docs/DESIGN.md section 4's F49.5 acceptance
//! criteria and the specific branch-ordering bug ("a `*` in the mask read as
//! a literal when it coincides with a literal `*` character in the name")
//! that the one MAJOR review finding was about.
//!
//! Note: `commander::findfiles` has its own, unrelated `mask` module (T252).
//! This file is only about `commander::mask::NameMask`.

use commander::mask::NameMask;

fn matches(mask: &str, name: &str) -> bool {
    NameMask::parse(mask)
        .unwrap_or_else(|| panic!("expected {mask:?} to parse as a valid mask"))
        .matches(name)
}

// --- The regression the review's one MAJOR finding was about ---------------

#[test]
fn star_mask_still_backtracks_past_a_literal_star_in_the_name() {
    // Before the fix, a `*` in the mask could be consumed as a literal
    // match against a coincidental literal `*` in the name, which skipped
    // remembering the star position and left nothing to backtrack to.
    assert!(matches("*.txt", "*a.txt"));
    assert!(matches("*a", "*ba"));
}

// --- F49.5 spot-checks against the public API, not just existing tests ----

#[test]
fn star_dot_star_matches_names_with_no_dot() {
    assert!(matches("*.*", "README"));
    assert!(matches("*.*", "e"));
    assert!(matches("*.*", "a.txt"));
}

#[test]
fn literal_star_dot_needs_a_trailing_dot() {
    assert!(matches("*.", "x."));
    assert!(!matches("*.", "x"));
}

#[test]
fn bracketed_literal_name_matches_only_itself() {
    assert!(matches("photo[1].jpg", "photo[1].jpg"));
    assert!(!matches("photo[1].jpg", "photo1.jpg"));
}

#[test]
fn matching_is_case_insensitive_with_unicode_lowercase() {
    // F8.4's example: Unicode-aware case folding, not ASCII-only.
    assert!(matches("Ž*", "žltý.txt"));
    assert!(matches("ž*", "ŽLTÝ.TXT"));
}

// --- F49.4's empty/whitespace/`;`-only handling -----------------------------

#[test]
fn empty_whitespace_and_semicolon_only_text_all_give_none() {
    assert_eq!(NameMask::parse(""), None);
    assert_eq!(NameMask::parse("   "), None);
    assert_eq!(NameMask::parse(";"), None);
    assert_eq!(NameMask::parse(" ; ; "), None);
    assert_eq!(NameMask::parse("\t \t"), None);
}

#[test]
fn whitespace_around_a_real_part_still_parses() {
    assert!(NameMask::parse("  *.jpg  ").is_some());
    assert!(matches("  *.jpg  ", "a.jpg"));
}

// --- A couple more F49.8-flavoured examples, straight from section 4 -------

#[test]
fn several_semicolon_masks_with_stray_whitespace_and_empties() {
    let mask = NameMask::parse(" *.png ; ; *.JPG ").expect("valid mask");
    assert!(mask.matches("d.png"));
    assert!(mask.matches("b.jpg"));
    assert!(mask.matches("c.JPG"));
    assert!(!mask.matches("a.txt"));
}

#[test]
fn whole_name_must_match_not_a_piece_of_it() {
    assert!(!matches("jpg", "a.jpg"));
    assert!(matches("jpg", "jpg"));
}
