//! Quick search (F8): [`Matcher`] compiles one query into a prefix/substring/
//! regex test (F8.4), and [`find`] scans a panel's entries for the next
//! matching row, wrapping around (F8.5, F8.7). Both are `egui`-free so they
//! can be exercised without a window; see `tests/search.rs` (T25).
//!
//! See docs/DESIGN.md section 5.1's `search.rs` signatures and section 5.2
//! "Regex safety" for the exact rules this module follows.

use regex::{Regex, RegexBuilder};

use crate::fs::{Entry, EntryKind};
use crate::settings::MatchMode;

/// About 1 MiB, per 5.2 "Regex safety": a build error of any kind (invalid
/// syntax, or a compiled program over this size) counts as
/// [`SearchError::InvalidPattern`] (F8.6 "invalid pattern").
const REGEX_SIZE_LIMIT: usize = 1024 * 1024;

/// Why [`Matcher::new`] failed. Today this is only ever a regex build error
/// (F8.6): prefix and substring queries never fail to compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    InvalidPattern(String),
}

/// A compiled quick-search query (F8.4), rebuilt from scratch on every query
/// change (5.2: "the regex is rebuilt on every query change").
#[derive(Debug)]
pub struct Matcher {
    inner: MatcherKind,
}

#[derive(Debug)]
enum MatcherKind {
    /// The query, lowercased with Unicode-aware [`str::to_lowercase`] (F8.4:
    /// "case-insensitive ... using Unicode lowercase").
    Prefix(String),
    Substring(String),
    /// Unanchored (`^`/`$` still anchor within it), case-insensitive,
    /// size-limited regex (5.2).
    Regex(Regex),
}

impl Matcher {
    /// Compiles `query` for `mode`. Prefix and substring queries always
    /// succeed; a regex query fails with [`SearchError::InvalidPattern`] if
    /// it is not valid syntax or would compile to a program over the 5.2
    /// size limit (both are build errors from the `regex` crate).
    pub fn new(mode: MatchMode, query: &str) -> Result<Matcher, SearchError> {
        let inner = match mode {
            MatchMode::Prefix => MatcherKind::Prefix(query.to_lowercase()),
            MatchMode::Substring => MatcherKind::Substring(query.to_lowercase()),
            MatchMode::Regex => {
                let regex = RegexBuilder::new(query)
                    .case_insensitive(true)
                    .size_limit(REGEX_SIZE_LIMIT)
                    .build()
                    .map_err(|e| SearchError::InvalidPattern(e.to_string()))?;
                MatcherKind::Regex(regex)
            }
        };
        Ok(Matcher { inner })
    }

    /// Whether `name` (an entry's full name with extension, F8.4) matches.
    /// Case-insensitive in every mode. Callers are responsible for never
    /// calling this for `[..]` (F8.4: "`[..]` never matches") - [`find`]
    /// enforces that by skipping [`EntryKind::Parent`] entries entirely.
    pub fn is_match(&self, name: &str) -> bool {
        match &self.inner {
            MatcherKind::Prefix(query) => name.to_lowercase().starts_with(query.as_str()),
            MatcherKind::Substring(query) => name.to_lowercase().contains(query.as_str()),
            MatcherKind::Regex(regex) => regex.is_match(name),
        }
    }
}

/// The direction [`find`] scans in: forward for F8.5 (typing/Down) and
/// backward for F8.7's Up (previous match).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDir {
    Forward,
    Backward,
}

/// Scans `entries` starting at `from` in direction `dir`, wrapping around the
/// end of the list, and returns the index of the first row whose name
/// matches `m`. `include_from` says whether `from` itself is tested: `true`
/// for F8.5 (a query change re-tests the cursor row first, so it can stay
/// put), `false` for F8.7 (Down/Up always look past the cursor row). `[..]`
/// (`EntryKind::Parent`) is never tested, matching or not (F8.4). Returns
/// `None` if no row matches (including an empty `entries` list).
pub fn find(
    entries: &[Entry],
    from: usize,
    dir: SearchDir,
    include_from: bool,
    m: &Matcher,
) -> Option<usize> {
    let len = entries.len();
    if len == 0 {
        return None;
    }
    let from = from % len;
    let start_offset = usize::from(!include_from);
    for offset in start_offset..len {
        let idx = match dir {
            SearchDir::Forward => (from + offset) % len,
            SearchDir::Backward => (from + len - offset) % len,
        };
        let entry = &entries[idx];
        if entry.kind != EntryKind::Parent && m.is_match(&entry.name) {
            return Some(idx);
        }
    }
    None
}
