//! Wildcard name masks for F49 (Num+/Num-): [`NameMask::parse`] compiles one
//! or more `;`-separated `*`/`?` masks, and [`NameMask::matches`] tests an
//! entry's full name against them. Egui-free, no `regex` (section 3 "Tech
//! choices" / Q288: a hand-written matcher is simpler and smaller than
//! translating a mask to a regex or pulling in a glob crate).
//!
//! See docs/DESIGN.md section 5.26 for the `NameMask` interface and F49.5 in
//! section 4 for the exact mask syntax this follows.

/// F49.5. One or more `;`-separated wildcard masks, already lowercased
/// (Unicode, as F8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameMask {
    parts: Vec<Part>,
}

/// One trimmed, non-empty part of the mask text, already lowercased.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// The literal part `*.*`: matches every name, including names with no
    /// dot (F49.5's Windows convention). A lone `*` already matches every
    /// name through [`glob_match`], so it needs no special case here.
    All,
    /// Every other part, matched with [`glob_match`]: `*` is any run of
    /// characters (including none), `?` is exactly one character, and every
    /// other character (including `[`, `]`, `{`, `}`, `.` and `|`) matches
    /// only itself.
    Glob(Vec<char>),
}

impl NameMask {
    /// Splits `text` at `;`, trims each part of surrounding whitespace, and
    /// drops empty parts. Returns `None` when no part is left (F49.4: OK is
    /// disabled then). Never fails otherwise: there is no invalid syntax in
    /// this dialect, every character means something.
    pub fn parse(text: &str) -> Option<NameMask> {
        let parts: Vec<Part> = text
            .split(';')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(|part| {
                if part == "*.*" {
                    Part::All
                } else {
                    Part::Glob(part.to_lowercase().chars().collect())
                }
            })
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(NameMask { parts })
        }
    }

    /// Whole-name, case-insensitive (Unicode lowercase, as F8.4) match
    /// against any part. `name` is the entry's full name including its
    /// extension, never the bracketed or split display form (F49.5).
    pub fn matches(&self, name: &str) -> bool {
        let lowered: Vec<char> = name.to_lowercase().chars().collect();
        self.parts.iter().any(|part| match part {
            Part::All => true,
            Part::Glob(pattern) => glob_match(pattern, &lowered),
        })
    }
}

/// The classic two-index wildcard match (Q288): `pattern` against the whole
/// of `name`, where `*` matches any run of characters (including none) and
/// `?` matches exactly one character. On a `*`, it remembers where the star
/// and the name position were and only ever advances that single
/// remembered match forward, so it is linear in `pattern.len() *
/// name.len()` and never backtracks exponentially, unlike a naive recursive
/// matcher.
fn glob_match(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<usize> = None;
    let mut resume = 0;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            resume = n;
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if let Some(star_pos) = star {
            p = star_pos + 1;
            resume += 1;
            n = resume;
        } else {
            return false;
        }
    }
    while pattern.get(p) == Some(&'*') {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::NameMask;

    fn matches(mask: &str, name: &str) -> bool {
        NameMask::parse(mask).expect("valid mask").matches(name)
    }

    #[test]
    fn star_dot_ext_matches_by_extension_case_insensitively() {
        assert!(matches("*.jpg", "b.jpg"));
        assert!(matches("*.jpg", "c.JPG"));
        assert!(!matches("*.jpg", "b.jpeg"));
        assert!(!matches("*.jpg", "jpg"));
    }

    #[test]
    fn star_dot_star_and_bare_star_match_everything_including_no_dot_names() {
        for mask in ["*.*", "*"] {
            assert!(matches(mask, "e"));
            assert!(matches(mask, "README"));
            assert!(matches(mask, "a.txt"));
            assert!(matches(mask, ".gitignore"));
        }
    }

    #[test]
    fn star_dot_is_literal_and_needs_a_trailing_dot() {
        assert!(matches("*.", "x."));
        assert!(!matches("*.", "x"));
    }

    #[test]
    fn question_mark_matches_exactly_one_character() {
        assert!(matches("?.txt", "a.txt"));
        assert!(!matches("?.txt", "ab.txt"));
        assert!(!matches("?.txt", ".txt"));
    }

    #[test]
    fn stars_between_literals() {
        assert!(matches("a*b*c", "abc"));
        assert!(matches("a*b*c", "aXbYc"));
        assert!(matches("a*b*c", "abbc"));
        assert!(!matches("a*b*c", "acb"));
    }

    #[test]
    fn star_in_pattern_is_wildcard_even_when_name_has_a_literal_star_there() {
        // Regression: a `*` in the mask must always be treated as the
        // wildcard, never as "coincidentally matches a literal `*` in the
        // name at this position" - the latter would skip remembering the
        // star position, leaving nothing to backtrack to on a later
        // mismatch. Windows names can't contain `*`, but remote (SFTP/SCP/
        // FTPS) listings can.
        assert!(matches("*.txt", "*a.txt"));
        assert!(matches("*a", "*ba"));
    }

    #[test]
    fn literal_star_in_name_matches_generally() {
        assert!(matches("*", "*"));
        assert!(matches("a*c", "a*c"));
        assert!(matches("a*c", "a*b*c"));
        assert!(!matches("a*c", "a*b*d"));
        assert!(matches("?*", "*x"));
    }

    #[test]
    fn brackets_braces_and_pipe_are_literal() {
        assert!(matches("photo[1].jpg", "photo[1].jpg"));
        assert!(!matches("photo[1].jpg", "photo1.jpg"));
        assert!(matches("{a}", "{a}"));
        assert!(!matches("{a}", "a"));
        assert!(matches("a|b", "a|b"));
        assert!(!matches("a|b", "a"));
        assert!(!matches("a|b", "b"));
    }

    #[test]
    fn parts_are_split_at_semicolon_and_trimmed() {
        let mask = NameMask::parse(" *.png ; ; *.JPG ").expect("valid mask");
        assert!(mask.matches("d.png"));
        assert!(mask.matches("b.jpg"));
        assert!(!mask.matches("e.gif"));
    }

    #[test]
    fn empty_or_whitespace_or_semicolon_only_text_gives_none() {
        assert_eq!(NameMask::parse(""), None);
        assert_eq!(NameMask::parse("   "), None);
        assert_eq!(NameMask::parse(";"), None);
        assert_eq!(NameMask::parse(" ; ; "), None);
    }

    #[test]
    fn unicode_lowercase_as_in_f8_4() {
        assert!(matches("Ž*", "žltý.txt"));
    }

    #[test]
    fn long_name_against_pathological_pattern_returns_promptly() {
        let long_name = "a".repeat(50_000);
        let mask = NameMask::parse("*a*a*a*a*b").expect("valid mask");
        // No exponential backtracking: this must finish, and quickly, even
        // though the name never ends in `b` and so never matches.
        assert!(!mask.matches(&long_name));
    }
}
