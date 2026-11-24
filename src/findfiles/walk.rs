//! The Find Files walker (F50.8, F50.13 for real folders; F40.12/F50.12's
//! archive branch is T255's job). [`run`] is synchronous: the worker thread
//! (`worker::FindJob`, T256) calls it from a background thread, and tests
//! call it directly, with no window or thread of their own (CLAUDE.md's
//! headless rule).
//!
//! It is iterative, not recursive: an explicit stack of folders still to
//! enter, so a deep tree (untrusted archive trees especially, once T255
//! adds them) can never overflow the stack.
//!
//! See docs/DESIGN.md section 5.27, "`walk::run`" and its "Root step"/
//! "Listing a real folder"/"Per folder, in order"/"Cancel" rules.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::fs::{listing::dir_kind_from_attributes, sort_entries, Entry, EntryKind};

use super::{ContentError, ContentMatcher, FindEnd, FindQuery, FindStats, FoundItem};

/// One thing the walker reports as it goes; `run`'s caller (a batching sink
/// on the worker thread, or a test) decides what to do with each.
pub enum WalkEvent<'a> {
    Found(FoundItem),
    /// Emitted right before a folder is listed, with its shown path.
    Entering(&'a str),
    /// The running totals, after every change (F50.15's progress).
    Stats(FindStats),
}

/// Runs one search over real folders (F50.8), from `q.root`. `cancel` is
/// checked before each folder and before each directory entry (and inside
/// `ContentMatcher::contains`, before every read); seeing it set gives
/// `Err(FindEnd::Stopped(stats))`. A root failure (F50.13) gives
/// `Err(FindEnd::Failed(text))` before anything is searched. Never panics on
/// I/O: every per-item failure is counted in `unreadable` and the walk goes
/// on.
pub fn run(
    q: &FindQuery,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(WalkEvent<'_>),
) -> Result<FindStats, FindEnd> {
    let mut stats = FindStats::default();

    // Root step (F50.13): archives are T255's job, so a root that exists but
    // is not a folder always fails here for now, even if it names a `.zip`/
    // `.7z` file.
    let root_meta = fs::metadata(&q.root)
        .map_err(|e| FindEnd::Failed(format!("Cannot open \"{}\": {e}", q.root_shown)))?;
    if !root_meta.is_dir() {
        return Err(FindEnd::Failed(format!(
            "\"{}\" is not a folder.",
            q.root_shown
        )));
    }

    // Built once, not per file: `ContentMatcher::new` compiles a regex, which
    // for a long needle is expensive enough that doing it again for every
    // single file checked would be a real cost over a large tree.
    let matcher = q
        .content
        .as_ref()
        .map(|needle| ContentMatcher::new(needle, q.ansi));

    // Seeded from the *resolved* root (never `q.root_shown`, which is kept
    // only for the two `Failed` texts above): a root typed with `..` or `/`
    // must still produce clean, resolved shown paths for every result.
    let mut stack: Vec<(PathBuf, String)> = vec![(q.root.clone(), q.root.display().to_string())];

    while let Some((dir_path, dir_shown)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FindEnd::Stopped(stats));
        }
        sink(WalkEvent::Entering(&dir_shown));

        let read_dir = match fs::read_dir(&dir_path) {
            Ok(rd) => rd,
            Err(_) => {
                // "A folder that fails to list adds 1 to `unreadable` and
                // the walk continues" - never fails the whole search.
                stats.unreadable += 1;
                sink(WalkEvent::Stats(stats));
                continue;
            }
        };

        // Build `fs::Entry` values (for `sort_entries`, F1.2's order) and,
        // in parallel, whether each directory entry is a *real* folder
        // (safe to enter later) rather than a symlink/junction (a name
        // candidate only, per Q12) - keyed by name, which is unique within
        // one real directory listing.
        let mut entries: Vec<Entry> = Vec::new();
        let mut enterable: HashMap<String, bool> = HashMap::new();
        for item in read_dir {
            if cancel.load(Ordering::Relaxed) {
                return Err(FindEnd::Stopped(stats));
            }
            let item = match item {
                Ok(item) => item,
                Err(_) => {
                    stats.unreadable += 1;
                    continue;
                }
            };
            let name = item.file_name().to_string_lossy().into_owned();
            let sym_meta = match item.metadata() {
                Ok(m) => m,
                Err(_) => {
                    stats.unreadable += 1;
                    continue;
                }
            };

            let (kind, real_dir) = if sym_meta.file_type().is_symlink() {
                match fs::metadata(item.path()) {
                    // A directory symlink/junction: a candidate by name, but
                    // never entered (Q12).
                    Ok(target_meta) => {
                        let kind = if target_meta.is_dir() {
                            EntryKind::Dir
                        } else {
                            EntryKind::File
                        };
                        (kind, false)
                    }
                    // A dangling link: classified by its own attributes.
                    Err(_) => (dir_kind_from_attributes(&sym_meta), false),
                }
            } else {
                let kind = if sym_meta.is_dir() {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                };
                (kind, kind == EntryKind::Dir)
            };

            enterable.insert(name.clone(), real_dir);
            entries.push(Entry {
                name,
                kind,
                size: 0,
                modified: None,
                hidden: false,
            });
        }

        sort_entries(&mut entries);

        // 1. Matching subfolders are reported, only while there is no
        //    content criterion (folders have no content, F50.8).
        if q.content.is_none() {
            for entry in entries.iter().filter(|e| e.kind == EntryKind::Dir) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FindEnd::Stopped(stats));
                }
                if q.names.is_match(&entry.name) {
                    stats.found += 1;
                    sink(WalkEvent::Found(FoundItem {
                        folder: dir_path.clone(),
                        name: entry.name.clone(),
                        is_dir: true,
                        shown: format!("{}{}", join_shown(&dir_shown, &entry.name), SEP),
                    }));
                    sink(WalkEvent::Stats(stats));
                }
            }
        }

        // 2. Matching files: `checked` counts every file whose name was
        //    tested.
        for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
            if cancel.load(Ordering::Relaxed) {
                return Err(FindEnd::Stopped(stats));
            }
            stats.checked += 1;
            if q.names.is_match(&entry.name) {
                let found = match &matcher {
                    None => true,
                    Some(matcher) => {
                        let file_path = dir_path.join(&entry.name);
                        match fs::File::open(&file_path) {
                            Ok(mut file) => match matcher.contains(&mut file, cancel) {
                                Ok(hit) => hit,
                                Err(ContentError::Cancelled) => {
                                    return Err(FindEnd::Stopped(stats));
                                }
                                Err(ContentError::Io(_)) => {
                                    stats.unreadable += 1;
                                    false
                                }
                            },
                            Err(_) => {
                                stats.unreadable += 1;
                                false
                            }
                        }
                    }
                };
                if found {
                    stats.found += 1;
                    sink(WalkEvent::Found(FoundItem {
                        folder: dir_path.clone(),
                        name: entry.name.clone(),
                        is_dir: false,
                        shown: join_shown(&dir_shown, &entry.name),
                    }));
                }
            }
            sink(WalkEvent::Stats(stats));
        }

        // 3. Push the subfolders that may be entered: real folders only,
        //    never links, and only while `subfolders` is on (the root
        //    itself was already pushed, unconditionally, before this loop
        //    started). Pushed in reverse so they pop - and so are entered -
        //    in F1.2's sorted order.
        if q.subfolders {
            for entry in entries.iter().rev().filter(|e| e.kind == EntryKind::Dir) {
                if *enterable.get(&entry.name).unwrap_or(&false) {
                    let child_path = dir_path.join(&entry.name);
                    let child_shown = join_shown(&dir_shown, &entry.name);
                    stack.push((child_path, child_shown));
                }
            }
        }
    }

    Ok(stats)
}

/// The path separator used when building a shown path (F50.14): the
/// platform's own (`\` on Windows, F50.19).
const SEP: char = std::path::MAIN_SEPARATOR;

/// `parent` (a folder's own shown path, with or without a trailing
/// separator - a bare drive/share root already has one) joined with one
/// child name.
fn join_shown(parent: &str, name: &str) -> String {
    if parent.ends_with(['\\', '/']) {
        format!("{parent}{name}")
    } else {
        format!("{parent}{SEP}{name}")
    }
}

// Full walk/junction/ACL/cancel/root-failure scenario coverage lives in
// `tests/findfiles.rs` (the integration file, per T254's own task entry) -
// not duplicated here. Only `join_shown`, a private helper with no public
// test surface of its own, is covered inline.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_shown_without_trailing_separator_inserts_one() {
        assert_eq!(
            join_shown(&format!("C:{SEP}t"), "a.txt"),
            format!("C:{SEP}t{SEP}a.txt")
        );
    }

    #[test]
    fn join_shown_with_trailing_separator_does_not_double_it() {
        assert_eq!(
            join_shown(&format!("C:{SEP}"), "a.txt"),
            format!("C:{SEP}a.txt")
        );
    }
}
