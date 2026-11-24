//! Name matching for Find Files (F50): [`NameMatcher`] wraps either a
//! [`WildcardMask`] (F50.6, the default dialect) or F8's own
//! [`crate::search::Matcher`] in regex mode (F50.7, Q293). Both are tested
//! against an item's full name (extension included), never its path.
//!
//! This is a *different*, slightly richer wildcard dialect than F49's
//! hand-written matcher in `src/mask.rs` (empty-area click / mask marking):
//! F50.6 adds the `*.*` and bare-word conventions that `src/mask.rs` does
//! not have. The two are intentionally not unified here; see docs/DESIGN.md
//! section 5.27 and its numbering note for that possible future follow-up.

use regex::RegexBuilder;

use crate::search::Matcher;
use crate::settings::MatchMode;

/// F50.5 step 1's exact inline-error text, shared by both a regex-mode mask
/// that fails to compile and a wildcard mask whose translated regex fails to
/// compile (only possible for an absurdly long mask).
const INVALID_REGEX_TEXT: &str = "The regular expression is not valid.";

/// About 1 MiB, matching F8's "Regex safety" limit (`search::REGEX_SIZE_LIMIT`
/// is private to that module, so this is its own copy).
const REGEX_SIZE_LIMIT: usize = 1024 * 1024;

/// A compiled Find Files name mask: either F50.6's wildcard dialect or F50.7's
/// regex mode (`Regular expression` ticked).
#[derive(Debug)]
pub enum NameMatcher {
    Wildcard(WildcardMask),
    Regex(Matcher),
}

impl NameMatcher {
    /// Compiles `mask` for wildcard mode, or as a regex when `regex` is true.
    /// `Err` only for regex mode: F50.5 step 1's text (a wildcard mask only
    /// fails to compile for an absurdly long mask, and gets the same text).
    pub fn new(mask: &str, regex: bool) -> Result<NameMatcher, String> {
        if regex {
            let matcher =
                Matcher::new(MatchMode::Regex, mask).map_err(|_| INVALID_REGEX_TEXT.to_string())?;
            Ok(NameMatcher::Regex(matcher))
        } else {
            Ok(NameMatcher::Wildcard(WildcardMask::new(mask)?))
        }
    }

    /// Whether `name` (an item's full name, extension included) matches.
    pub fn is_match(&self, name: &str) -> bool {
        match self {
            NameMatcher::Wildcard(w) => w.is_match(name),
            NameMatcher::Regex(m) => m.is_match(name),
        }
    }
}

/// F50.6's wildcard dialect, compiled to one anchored, case-insensitive
/// `regex::Regex`.
#[derive(Debug)]
pub struct WildcardMask {
    regex: regex::Regex,
}

impl WildcardMask {
    /// Splits `mask` at `;`, trims each part and drops empty ones; if nothing
    /// is left, the mask is `*`. Each surviving part becomes one alternative
    /// of `(?is)^(?:p1|p2|..)$`:
    /// - a part that is exactly `*.*` becomes `.*` (matches every name, F50.6);
    /// - a part with no `*` and no `?` becomes `.*<escaped part>.*` (a bare
    ///   substring match);
    /// - otherwise `*` becomes `.*`, `?` becomes `.` (one Unicode scalar
    ///   value, matched by `(?s)`), and every other character is escaped with
    ///   `regex::escape` so it is literal (no character classes).
    ///
    /// Built with `RegexBuilder` and F8's 1 MiB size limit; a build failure
    /// (only possible for an absurdly long mask) gives F50.5 step 1's text.
    pub fn new(mask: &str) -> Result<Self, String> {
        let mut parts: Vec<&str> = mask
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            parts.push("*");
        }
        let alternatives: Vec<String> = parts.into_iter().map(compile_part).collect();
        let pattern = format!("(?is)^(?:{})$", alternatives.join("|"));
        let regex = RegexBuilder::new(&pattern)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|_| INVALID_REGEX_TEXT.to_string())?;
        Ok(WildcardMask { regex })
    }

    pub fn is_match(&self, name: &str) -> bool {
        self.regex.is_match(name)
    }
}

/// Translates one trimmed, non-empty mask part into a regex alternative
/// (without the surrounding anchors, added once by the caller).
fn compile_part(part: &str) -> String {
    if part == "*.*" {
        return ".*".to_string();
    }
    if !part.contains('*') && !part.contains('?') {
        return format!(".*{}.*", regex::escape(part));
    }
    let mut out = String::new();
    for ch in part.chars() {
        match ch {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            _ => out.push_str(&regex::escape(&ch.to_string())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wildcard(mask: &str) -> WildcardMask {
        WildcardMask::new(mask).expect("mask should compile")
    }

    #[test]
    fn star_dot_txt() {
        let m = wildcard("*.txt");
        assert!(m.is_match("a.txt"));
        assert!(m.is_match("b.TXT"));
        assert!(!m.is_match("a.txt.bak"));
        assert!(!m.is_match("txt"));
    }

    #[test]
    fn question_dot_txt() {
        let m = wildcard("?.txt");
        assert!(m.is_match("a.txt"));
        assert!(!m.is_match("ab.txt"));
        assert!(!m.is_match(".txt"));
    }

    #[test]
    fn multi_part_mask() {
        let m = wildcard("*.txt; *.md");
        assert!(m.is_match("f.md"));
        assert!(m.is_match("a.txt"));
        assert!(!m.is_match("f.log"));

        // `;;` and whitespace-only parts act as `*`, and so does an empty mask.
        for mask in [";;", "  ;  ", ""] {
            let m = wildcard(mask);
            assert!(m.is_match("anything.ext"));
            assert!(m.is_match("noext"));
        }
    }

    #[test]
    fn star_dot_star() {
        let m = wildcard("*.*");
        assert!(m.is_match("README"));
        assert!(m.is_match(".gitignore"));
    }

    #[test]
    fn bare_word_is_substring() {
        let m = wildcard("te");
        assert!(m.is_match("Text"));
        assert!(m.is_match("latest.log"));
        assert!(!m.is_match("abc"));
    }

    #[test]
    fn unicode_case_folding() {
        let m = wildcard("Ž*");
        assert!(m.is_match("žltý.txt"));
    }

    #[test]
    fn bare_word_unicode_case_folding() {
        // No `*`/`?` in the mask, so F50.6's bare-word rule applies: `ltý` means
        // `*ltý*`, matched case-insensitively against the Unicode file name.
        let m = wildcard("ltý");
        assert!(m.is_match("žltý.txt"));
        assert!(!m.is_match("abc.txt"));
    }

    #[test]
    fn literal_brackets() {
        let m = wildcard("a[1].txt");
        assert!(m.is_match("a[1].txt"));
        assert!(!m.is_match("a1.txt"));
        assert!(!m.is_match("ab.txt"));
    }

    #[test]
    fn dot_is_literal() {
        let m = wildcard("a.c");
        assert!(m.is_match("a.c"));
        assert!(!m.is_match("abc"));
    }

    #[test]
    fn regex_anchoring_example() {
        let m = NameMatcher::new(r"^[ab]\.", true).expect("regex should compile");
        assert!(m.is_match("b.TXT"));
        assert!(m.is_match("a.txt"));
        assert!(!m.is_match("c.log"));
        // `[ab]` would match the `a` here if the pattern weren't anchored at
        // the start, so this proves the `^` anchor is actually doing something.
        assert!(!m.is_match("xa.txt"));
    }

    #[test]
    fn regex_alternation_example() {
        let m = NameMatcher::new(r"\.(md|log)$", true).expect("regex should compile");
        assert!(m.is_match("c.log"));
        assert!(m.is_match("f.md"));
        assert!(!m.is_match("a.txt"));
    }

    #[test]
    fn regex_invalid_pattern() {
        let err = NameMatcher::new("[", true).expect_err("invalid regex should fail");
        assert_eq!(err, "The regular expression is not valid.");
    }

    #[test]
    fn question_matches_non_ascii_scalar() {
        let m = wildcard("?.txt");
        assert!(m.is_match("ž.txt"));
    }
}
