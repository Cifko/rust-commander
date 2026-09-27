//! Integration tests for `search.rs` (F8), per docs/DESIGN.md T25.
//!
//! Covers the F8.4 matching examples (including the `.claude`/`cla`
//! prefix-mode edge case and the "Z with caron" / "zlty.txt" Unicode
//! case-folding example), the F8.5 and F8.7 worked examples on the F8
//! example listing (section 4), invalid regex patterns, and an empty entry
//! list.

use commander::fs::{Entry, EntryKind};
use commander::search::{find, Matcher, SearchDir, SearchError};
use commander::settings::MatchMode;

fn entry(name: &str, kind: EntryKind) -> Entry {
    Entry {
        name: name.to_string(),
        kind,
        size: 0,
        modified: None,
        hidden: false,
    }
}

/// The F8 example listing (section 4): rows
/// `0:[..] 1:[.claude] 2:[docs] 3:[reference] 4:CLAUDE.md 5:copy.png 6:SPEC.md`.
fn example_listing() -> Vec<Entry> {
    vec![
        entry("..", EntryKind::Parent),
        entry(".claude", EntryKind::Dir),
        entry("docs", EntryKind::Dir),
        entry("reference", EntryKind::Dir),
        entry("CLAUDE.md", EntryKind::File),
        entry("copy.png", EntryKind::File),
        entry("SPEC.md", EntryKind::File),
    ]
}

// ---- F8.4: what matches, and case-insensitivity ------------------------

#[test]
fn prefix_cla_matches_claude_md_but_not_dot_claude() {
    // F8.4: "Prefix: the name starts with the query. `cla` matches
    // `CLAUDE.md` and does not match `.claude`." (".claude" starts with
    // ".", not "c", so prefix mode must reject it even though a leading-dot
    // name is otherwise never split, F1.4.)
    let m = Matcher::new(MatchMode::Prefix, "cla").expect("valid prefix query");
    assert!(m.is_match("CLAUDE.md"));
    assert!(!m.is_match(".claude"));
}

#[test]
fn substring_cla_matches_both_claude_md_and_dot_claude() {
    // F8.4: "Substring: the name contains the query. `cla` matches
    // `.claude` and `CLAUDE.md`."
    let m = Matcher::new(MatchMode::Substring, "cla").expect("valid substring query");
    assert!(m.is_match(".claude"));
    assert!(m.is_match("CLAUDE.md"));
}

#[test]
fn regex_dollar_anchor_matches_md_suffix() {
    // F8.4: "`\.md$` matches `CLAUDE.md` and `SPEC.md`".
    let m = Matcher::new(MatchMode::Regex, r"\.md$").expect("valid regex");
    assert!(m.is_match("CLAUDE.md"));
    assert!(m.is_match("SPEC.md"));
    assert!(!m.is_match("copy.png"));
}

#[test]
fn regex_caret_and_dollar_anchor_both_ends() {
    // F8.4: "`^s.*\.md$` matches `SPEC.md`" (and not `CLAUDE.md`, since `^`
    // anchors to the start).
    let m = Matcher::new(MatchMode::Regex, r"^s.*\.md$").expect("valid regex");
    assert!(m.is_match("SPEC.md"));
    assert!(!m.is_match("CLAUDE.md"));
}

#[test]
fn regex_without_anchors_matches_anywhere_in_name() {
    // F8.4: "Regex: `regex`-crate syntax, unanchored (`^` and `$` anchor)."
    // A pattern with no anchors must match a substring in the middle of the
    // name, not just at the start (unlike Prefix mode), and stay
    // case-insensitive.
    let m = Matcher::new(MatchMode::Regex, "OPY").expect("valid regex");
    assert!(m.is_match("copy.png"));
    assert!(!m.is_match("CLAUDE.md"));
}

#[test]
fn regex_matching_is_case_insensitive() {
    let m = Matcher::new(MatchMode::Regex, r"^spec\.md$").expect("valid regex");
    assert!(m.is_match("SPEC.md"));
}

#[test]
fn unicode_case_folding_example() {
    // F8.4's non-ASCII example: "the query `Z` (with caron) matches
    // `zlty.txt` in Prefix mode." Written with escapes to keep this file
    // plain ASCII: U+017D = "Z with caron" (uppercase), U+017E = "z with
    // caron" (lowercase), U+00FD = "y with acute".
    let query_upper_z_caron = "\u{17d}";
    let name = "\u{17e}lt\u{fd}.txt"; // "zlty.txt" with the caron/acute letters
    let m = Matcher::new(MatchMode::Prefix, query_upper_z_caron).expect("valid prefix query");
    assert!(m.is_match(name));

    // Rust's Unicode-aware `to_lowercase` is what makes this work (an
    // ASCII-only lowercasing would leave the caron's case untouched and
    // this would fail to match).
    assert_eq!(query_upper_z_caron.to_lowercase(), "\u{17e}");
}

#[test]
fn regex_unicode_case_folding_example() {
    // Same example as `unicode_case_folding_example` above, adapted to
    // regex mode: `RegexBuilder::case_insensitive(true)` must fold
    // non-ASCII letters (Unicode simple case folding), not just ASCII, so
    // a future change that disabled Unicode support or default features on
    // the `regex` crate would be caught here.
    let query_upper_z_caron_anchored = "^\u{17d}"; // "^Z with caron"
    let name = "\u{17e}lt\u{fd}.txt"; // "zlty.txt" with the caron/acute letters
    let m = Matcher::new(MatchMode::Regex, query_upper_z_caron_anchored).expect("valid regex");
    assert!(m.is_match(name));
    assert!(!m.is_match("other.txt"));
}

#[test]
fn matching_uses_full_name_not_display_name() {
    // F8.4: "never on the bracketed display form" - and files are matched
    // on the full name including the extension, not the split Name column.
    let m = Matcher::new(MatchMode::Substring, "claude.md").expect("valid substring query");
    assert!(m.is_match("CLAUDE.md"));
}

#[test]
fn is_match_has_no_parent_special_case() {
    let parent_name = "..";
    for mode in [MatchMode::Prefix, MatchMode::Substring] {
        // A literal query of ".." matches the text ".." under `is_match`
        // itself: `is_match` has no special case for the parent entry.
        // `find` (not `is_match`) is what is responsible for excluding
        // `[..]` (F8.4), which is exercised through `find` in the tests
        // below (`find_never_returns_the_parent_row`,
        // `find_returns_none_when_only_row_is_parent`).
        let m = Matcher::new(mode, "..").expect("valid query");
        assert!(m.is_match(parent_name));
    }
}

// ---- Invalid patterns (F8.6) -------------------------------------------

#[test]
fn unterminated_bracket_is_invalid_pattern() {
    let err = Matcher::new(MatchMode::Regex, "[").expect_err("unterminated class is invalid");
    assert!(matches!(err, SearchError::InvalidPattern(_)));
}

#[test]
fn unterminated_paren_is_invalid_pattern() {
    let err = Matcher::new(MatchMode::Regex, "(").expect_err("unterminated group is invalid");
    assert!(matches!(err, SearchError::InvalidPattern(_)));
}

#[test]
fn pattern_becomes_valid_again_once_completed() {
    // F8.6: "Once the pattern is valid again (for example `[a]`), matching
    // resumes as normal."
    let m = Matcher::new(MatchMode::Regex, "[a]").expect("valid once closed");
    assert!(m.is_match("a"));
    assert!(!m.is_match("b"));
}

// ---- F8.5: find() with include_from = true, forward, wraps -------------

#[test]
fn find_f85_alt_c_from_row_0_lands_on_claude_md() {
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Prefix, "c").expect("valid query");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), Some(4));
}

#[test]
fn find_f85_co_no_longer_matches_row_4_moves_to_row_5() {
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Prefix, "co").expect("valid query");
    // The cursor is now on row 4 from the previous keystroke; the search
    // re-starts there, including it (F8.5: "if the cursor row still
    // matches, the cursor stays").
    assert_eq!(find(&entries, 4, SearchDir::Forward, true, &m), Some(5));
}

#[test]
fn find_f85_backspace_to_c_row_5_still_matches_so_cursor_stays() {
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Prefix, "c").expect("valid query");
    assert_eq!(find(&entries, 5, SearchDir::Forward, true, &m), Some(5));
}

#[test]
fn find_f85_substring_cla_from_row_0_lands_on_dot_claude() {
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Substring, "cla").expect("valid query");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), Some(1));
}

#[test]
fn find_f85_regex_md_dollar_from_row_0_lands_on_claude_md() {
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Regex, r"\.md$").expect("valid regex");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), Some(4));
}

// ---- F8.7: find() with include_from = false, both directions, wraps ----

#[test]
fn find_f87_prefix_c_down_from_row_5_wraps_to_row_4() {
    // F8.7: "Prefix `c` on row 5, Down gives 4 (wrapping through 6, 0, 1,
    // 2, 3)."
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Prefix, "c").expect("valid query");
    assert_eq!(find(&entries, 5, SearchDir::Forward, false, &m), Some(4));
}

#[test]
fn find_f87_regex_md_dollar_down_down_up_cycle() {
    // F8.7: "Regex `\.md$` on row 4, Down gives 6, then Down gives 4 again
    // (wrap), then Up gives 6."
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Regex, r"\.md$").expect("valid regex");
    assert_eq!(find(&entries, 4, SearchDir::Forward, false, &m), Some(6));
    assert_eq!(find(&entries, 6, SearchDir::Forward, false, &m), Some(4));
    assert_eq!(find(&entries, 4, SearchDir::Backward, false, &m), Some(6));
}

#[test]
fn find_f87_cursor_row_itself_is_skipped_when_it_is_the_only_match() {
    // "The cursor row itself is skipped ... If no other row matches, the
    // cursor stays" (checked at the caller; here `find` correctly reports
    // no match so the caller knows to leave the cursor where it is).
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Substring, "reference").expect("valid query");
    assert_eq!(find(&entries, 3, SearchDir::Forward, false, &m), None);
    assert_eq!(find(&entries, 3, SearchDir::Backward, false, &m), None);
}

// ---- [..] is never matched, even by a query that would match it --------

#[test]
fn find_never_returns_the_parent_row() {
    let entries = example_listing();
    // An empty prefix query would match every literal name including "..",
    // but `find` must still skip row 0 and land on the next real match.
    let m = Matcher::new(MatchMode::Prefix, "").expect("valid query");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), Some(1));
}

#[test]
fn find_returns_none_when_only_row_is_parent() {
    let entries = vec![entry("..", EntryKind::Parent)];
    let m = Matcher::new(MatchMode::Prefix, "").expect("valid query");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), None);
}

// ---- No match, and an empty entry list ---------------------------------

#[test]
fn find_returns_none_when_nothing_matches() {
    let entries = example_listing();
    let m = Matcher::new(MatchMode::Prefix, "zzz").expect("valid query");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), None);
}

#[test]
fn find_on_empty_entry_list_returns_none_without_panicking() {
    let entries: Vec<Entry> = Vec::new();
    let m = Matcher::new(MatchMode::Prefix, "a").expect("valid query");
    assert_eq!(find(&entries, 0, SearchDir::Forward, true, &m), None);
    assert_eq!(find(&entries, 0, SearchDir::Backward, false, &m), None);
    assert_eq!(find(&entries, 5, SearchDir::Forward, false, &m), None);
}
