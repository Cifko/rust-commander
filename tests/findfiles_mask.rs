//! Tester verification for T252 (F50): `findfiles::mask::{NameMatcher,
//! WildcardMask}`, exercised directly against the public API per
//! docs/DESIGN.md F50.6/F50.7's acceptance criteria.
//!
//! These are independent of the unit tests already embedded in
//! `src/findfiles/mask.rs`: they re-derive the same examples from the design
//! text as an integration-level sanity check, plus a few extra edge cases
//! (`{`/`|` literal characters, a leaked-error-text check, and a direct
//! A/B of the anchoring example with and without `^`).

use commander::findfiles::mask::{NameMatcher, WildcardMask};

fn wc(mask: &str) -> WildcardMask {
    WildcardMask::new(mask).expect("mask should compile")
}

// ---- F50.6: wildcard mode ----

#[test]
fn star_dot_txt_matches_and_rejects() {
    let m = wc("*.txt");
    assert!(m.is_match("a.txt"));
    assert!(m.is_match("b.TXT")); // case-insensitive
    assert!(!m.is_match("a.txt.bak"));
    assert!(!m.is_match("txt"));
}

#[test]
fn question_mark_matches_exactly_one_char() {
    let m = wc("?.txt");
    assert!(m.is_match("a.txt"));
    assert!(!m.is_match("ab.txt"));
    assert!(!m.is_match(".txt"));
    // F50.6 last bullet: `?` matches one Unicode scalar value, not just ASCII.
    assert!(m.is_match("ž.txt"));
}

#[test]
fn star_dot_star_matches_names_without_a_dot() {
    let m = wc("*.*");
    assert!(m.is_match("README")); // no dot at all
    assert!(m.is_match(".gitignore"));
    assert!(m.is_match("a.txt"));
}

#[test]
fn bare_word_matches_as_substring_case_insensitively() {
    // The reviewer nit this re-verifies: a bare word (no `*`/`?`) must be
    // tested as a genuine substring (`*te*`), not just a whole-match or
    // prefix check. "Text" alone wouldn't distinguish a substring match from
    // a prefix match, so also check a name where "te" only occurs mid-string.
    let m = wc("te");
    assert!(m.is_match("Text")); // substring at the start, case-insensitive
    assert!(m.is_match("latest.log")); // substring in the middle - proves it
                                       // isn't anchored to the start
    assert!(!m.is_match("abc"));
}

#[test]
fn literal_special_characters_are_not_treated_as_regex_syntax() {
    // `[`, `]`, `{`, `|`, `.` must all be literal in wildcard mode - F50.6
    // explicitly calls out "There are no character classes."
    let m = wc("a[1].txt");
    assert!(m.is_match("a[1].txt"));
    assert!(!m.is_match("a1.txt"));
    assert!(!m.is_match("ab.txt"));

    // `.` is literal, not "any character": "a.c" must not match "abc".
    let dot = wc("a.c");
    assert!(dot.is_match("a.c"));
    assert!(!dot.is_match("abc"));

    // `{` and `|` are regex metacharacters if ever leaked unescaped; confirm
    // they are literal here too (bare-word substring rule, since neither
    // mask below contains `*`/`?`).
    let brace = wc("{a}");
    assert!(brace.is_match("x{a}y"));
    assert!(!brace.is_match("xay"));

    let pipe = wc("a|b");
    assert!(pipe.is_match("a|b.txt"));
    assert!(!pipe.is_match("a.txt"));
    assert!(!pipe.is_match("b.txt"));
}

#[test]
fn unicode_case_insensitivity() {
    let m = wc("Ž*");
    assert!(m.is_match("žltý.txt"));
    // And the bare-word path folds case for non-ASCII too.
    let bare = wc("ltý");
    assert!(bare.is_match("žltý.txt"));
    assert!(!bare.is_match("abc.txt"));
}

#[test]
fn multi_part_mask_and_empty_part_conventions() {
    let m = wc("*.txt; *.md");
    assert!(m.is_match("a.txt"));
    assert!(m.is_match("f.md"));
    assert!(!m.is_match("f.log"));

    for empty_like in ["", ";;", "  ;  "] {
        let m = wc(empty_like);
        assert!(
            m.is_match("anything.ext"),
            "mask {empty_like:?} should act as *"
        );
        assert!(m.is_match("noext"), "mask {empty_like:?} should act as *");
    }
}

// ---- F50.7: regex mode ----

#[test]
fn regex_mode_reuses_search_matcher_semantics() {
    // Case-insensitive even without an inline flag.
    let m = NameMatcher::new("readme", true).expect("should compile");
    assert!(m.is_match("README.txt"));
    assert!(m.is_match("a-readme-b"));

    // Unanchored unless the pattern itself anchors: a bare fragment matches
    // anywhere in the name.
    let frag = NameMatcher::new("txt", true).expect("should compile");
    assert!(frag.is_match("a.txt"));
    assert!(frag.is_match("txtfile"));
}

#[test]
fn regex_mode_examples_from_design() {
    let starts_ab = NameMatcher::new(r"^[ab]\.", true).expect("should compile");
    assert!(starts_ab.is_match("a.txt"));
    assert!(starts_ab.is_match("b.TXT"));
    assert!(!starts_ab.is_match("c.log"));

    let ends_md_log = NameMatcher::new(r"\.(md|log)$", true).expect("should compile");
    assert!(ends_md_log.is_match("c.log"));
    assert!(ends_md_log.is_match("f.md"));
    assert!(!ends_md_log.is_match("a.txt"));
}

#[test]
fn regex_anchor_actually_matters() {
    // Without the `^` anchor, "[ab]\." would match "xa.txt" via the embedded
    // "a.". With the anchor, it must not - this is the fixed anchoring
    // assertion from the review round, re-verified independently here.
    let anchored = NameMatcher::new(r"^[ab]\.", true).expect("should compile");
    assert!(!anchored.is_match("xa.txt"));

    let unanchored = NameMatcher::new(r"[ab]\.", true).expect("should compile");
    assert!(unanchored.is_match("xa.txt"));
}

#[test]
fn invalid_regex_gives_exact_text_with_no_leaked_internals() {
    let err = NameMatcher::new("[", true).expect_err("invalid regex should fail");
    assert_eq!(err, "The regular expression is not valid.");
    // Make sure nothing from the regex crate's own Display impl (which
    // mentions the pattern, column numbers, "error:", etc.) leaked through.
    assert!(!err.contains("error"));
    assert!(!err.contains("regex parse"));
    assert!(!err.contains('['));
}

#[test]
fn semicolon_has_no_special_meaning_in_regex_mode() {
    // Unlike wildcard mode, `;` is not a part separator in regex mode.
    let m = NameMatcher::new(r"a;b", true).expect("should compile");
    assert!(m.is_match("a;b.txt"));
    assert!(!m.is_match("a.txt"));
}
