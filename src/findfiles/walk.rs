//! The Find Files walker (F50.8, F50.12, F50.13): [`run`] is synchronous: the
//! worker thread (`worker::FindJob`, T256) calls it from a background thread,
//! and tests call it directly, with no window or thread of their own
//! (CLAUDE.md's headless rule).
//!
//! It is iterative, not recursive: an explicit stack of folders still to
//! enter, so a deep tree (untrusted archive trees especially) can never
//! overflow the stack. [`search_archive`] (F50.12, T255) walks one archive's
//! own internal tree the same way, with its own separate stack, rather than
//! recursing into it from the real-folder loop.
//!
//! See docs/DESIGN.md section 5.27, "`walk::run`" and its "Root step"/
//! "Listing a real folder"/"Per folder, in order"/"Searching an archive"/
//! "Cancel" rules.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::app::archive_path;
use crate::archive::{self, ArchiveIndex, InnerError};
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

/// Runs one search (F50.8, F50.12, F50.13), from `q.root`. `cancel` is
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
    // Built once, not per file: `ContentMatcher::new` compiles a regex, which
    // for a long needle is expensive enough that doing it again for every
    // single file checked would be a real cost over a large tree.
    let matcher = q
        .content
        .as_ref()
        .map(|needle| ContentMatcher::new(needle, q.ansi));

    // Root step (F50.13): a root that is itself an archive, or sits inside
    // one, is searched from there - whatever `q.archives` says (F50.13's own
    // wording) - never falling through to the plain-folder failure texts
    // below.
    let (archive_file, archive_inner) = match classify_root(&q.root) {
        RootKind::Folder => (None, Vec::new()),
        RootKind::Archive { file, inner } => (Some(file), inner),
        RootKind::NotAFolder => {
            return Err(FindEnd::Failed(format!(
                "\"{}\" is not a folder.",
                q.root_shown
            )));
        }
        RootKind::IoError(e) => {
            return Err(FindEnd::Failed(format!(
                "Cannot open \"{}\": {e}",
                q.root_shown
            )));
        }
    };
    if let Some(file) = archive_file {
        return search_archive_root(&file, archive_inner, q, &matcher, cancel, sink);
    }

    let mut stats = FindStats::default();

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

            // F50.12: with `Search in archives` on, every `.zip`/`.7z` file
            // (any case, `archive::format_of_name`) also has its own members
            // searched, right after this row - whether or not the archive's
            // own name matched the mask above. An archive that cannot even
            // be opened just counts as unreadable (F50.8); it never fails
            // the whole search (only the root itself, F50.13, does that).
            if q.archives && archive::format_of_name(&entry.name).is_some() {
                let file_path = dir_path.join(&entry.name);
                match archive::read_index(&file_path) {
                    Ok(ix) => {
                        search_archive(
                            &ix,
                            Vec::new(),
                            true,
                            q,
                            &matcher,
                            cancel,
                            &mut stats,
                            sink,
                        )?;
                    }
                    Err(_) => {
                        stats.unreadable += 1;
                        sink(WalkEvent::Stats(stats));
                    }
                }
            }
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

/// What [`classify_root`] found `q.root` to be (F50.13's "Root step").
enum RootKind {
    /// `std::fs::metadata` succeeded and it is a directory.
    Folder,
    /// Either `root` itself names an archive file (`inner` empty), or some
    /// prefix of it does and that prefix really exists as a file on disk
    /// (`archive_candidates`' shortest candidate).
    Archive { file: PathBuf, inner: Vec<String> },
    /// `root` exists (`metadata` succeeded) but is a plain file, and no
    /// prefix of it is a real archive file either.
    NotAFolder,
    /// `metadata` itself failed, and no prefix of `root` is a real archive
    /// file either.
    IoError(std::io::Error),
}

/// F50.13's "Root step", steps 1-4 in order:
/// 1. a directory is [`RootKind::Folder`];
/// 2. an existing file whose own name passes [`archive::format_of_name`] is
///    an archive with `inner` empty;
/// 3. otherwise, the first (shortest) [`archive::archive_candidates`] entry
///    whose file really exists on disk is an archive with that `inner`;
/// 4. otherwise, the metadata result from step 1 decides which of the two
///    failure texts applies.
///
/// This runs whatever `q.archives` says (F50.13: "This works whatever Search
/// in archives says").
fn classify_root(root: &Path) -> RootKind {
    match fs::metadata(root) {
        Ok(meta) if meta.is_dir() => RootKind::Folder,
        Ok(_) => {
            let is_archive_name = root
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(archive::format_of_name)
                .is_some();
            if is_archive_name {
                RootKind::Archive {
                    file: root.to_path_buf(),
                    inner: Vec::new(),
                }
            } else if let Some((file, inner)) = first_real_archive_candidate(root) {
                RootKind::Archive { file, inner }
            } else {
                RootKind::NotAFolder
            }
        }
        Err(e) => {
            if let Some((file, inner)) = first_real_archive_candidate(root) {
                RootKind::Archive { file, inner }
            } else {
                RootKind::IoError(e)
            }
        }
    }
}

/// `archive_candidates(root)`'s candidates, shortest first, tried the exact
/// same way `worker::locate` does (F50.13 step 3: "the archive is found as
/// F40 finds a typed path"): a candidate whose file really exists (`is_file`)
/// is used; a candidate that turns out to be a real directory is not the
/// archive, so the next (deeper) candidate is tried instead; and a candidate
/// whose metadata check fails outright (nothing there) stops the search
/// right there, giving up rather than trying any deeper candidate.
fn first_real_archive_candidate(root: &Path) -> Option<(PathBuf, Vec<String>)> {
    for (file, inner) in archive::archive_candidates(root) {
        match fs::metadata(&file) {
            Ok(meta) if meta.is_file() => return Some((file, inner)),
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    None
}

/// The whole search when `q.root` is itself an archive file, or sits inside
/// one (F50.13). Reads the archive once, validates `inner` resolves to a
/// real folder or file there (the only point where a *first* listing failure
/// means anything - every further one `search_archive` hits while walking
/// the rest of the tree can only be a defensive "can't happen", see that
/// function's own doc comment), then hands off to [`search_archive`] with
/// `always_full_depth: false` - `q.subfolders` applies inside the archive
/// exactly as it would for a real folder root (F50.13's own "Q299" note),
/// unlike an archive discovered *while* walking real folders (T255's other
/// call site), which is always walked in full.
fn search_archive_root(
    file: &Path,
    inner: Vec<String>,
    q: &FindQuery,
    matcher: &Option<ContentMatcher>,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(WalkEvent<'_>),
) -> Result<FindStats, FindEnd> {
    let ix = archive::read_index(file).map_err(|e| {
        FindEnd::Failed(format!(
            "Cannot open \"{}\": {}",
            file.display(),
            e.reason()
        ))
    })?;
    ix.list(&inner).map_err(|e| match e {
        InnerError::NotFound => FindEnd::Failed(format!(
            "The directory \"{}\" does not exist.",
            q.root_shown
        )),
        InnerError::NotDir => FindEnd::Failed(format!("\"{}\" is not a directory.", q.root_shown)),
    })?;
    // The archive's own spelling (F40.4), so every shown path below uses the
    // case actually stored in the archive rather than whatever case the user
    // typed - the same thing `AppState::navigate` does for an archive target.
    let resolved = ix.resolve(&inner).unwrap_or(inner);

    let mut stats = FindStats::default();
    search_archive(&ix, resolved, false, q, matcher, cancel, &mut stats, sink)?;
    Ok(stats)
}

/// Walks one archive's own internal tree, from `start_inner` down (F50.12),
/// with its own explicit stack - never recursing into the real-folder loop
/// above, or into itself. Folders and files inside use the very same
/// per-folder rules as [`run`] (F50.8): matching folders first (only while
/// `content` is `None`), then matching files, then subfolders pushed for
/// later entry.
///
/// `always_full_depth` is `true` for an archive discovered *as a file*
/// candidate while walking real folders (always searched in full,
/// regardless of `q.subfolders` - F50.12's "one file of its folder" rule),
/// and `false` for [`search_archive_root`] (where `q.subfolders` applies
/// inside the archive exactly as it would for a real folder root).
///
/// With content on, a matching file's own content is not read here: its
/// member index is collected into `wanted` instead (skipping an
/// already-known-encrypted member straight into `unreadable`, per F50.12's
/// "no password is ever asked for"), and every wanted member is streamed in
/// one [`archive::extract_members`] pass after the whole subtree has been
/// walked - so a `Found` event for a content match can arrive in the
/// archive's own member order, which can differ from the name-sorted order
/// used above it and below it (5.27's own note). Nested archives are never
/// opened: a member file is only ever tested by name/content here, never
/// handed to [`archive::read_index`].
///
/// A listing failure on anything other than the very first folder
/// (`start_inner`, already validated by [`search_archive_root`] before this
/// is ever called; trivially `Ok` for the always-`[]` start used by the
/// other call site) should not be reachable at all - the archive's own tree
/// is static and every subfolder pushed here came from iterating that same
/// tree - but is still handled the same defensive way as a real folder that
/// fails to list, rather than assumed away: counted in `unreadable`, and the
/// walk goes on.
#[allow(clippy::too_many_arguments)]
fn search_archive(
    ix: &ArchiveIndex,
    start_inner: Vec<String>,
    always_full_depth: bool,
    q: &FindQuery,
    matcher: &Option<ContentMatcher>,
    cancel: &AtomicBool,
    stats: &mut FindStats,
    sink: &mut dyn FnMut(WalkEvent<'_>),
) -> Result<(), FindEnd> {
    let enter_children = always_full_depth || q.subfolders;
    let mut folder_stack: Vec<Vec<String>> = vec![start_inner];
    let mut wanted: BTreeSet<usize> = BTreeSet::new();
    let mut pending: HashMap<usize, FoundItem> = HashMap::new();

    while let Some(inner) = folder_stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FindEnd::Stopped(*stats));
        }
        let dir_shown = archive_dir_shown(&ix.file, &inner);
        sink(WalkEvent::Entering(&dir_shown));

        let mut entries = match ix.list(&inner) {
            Ok(entries) => entries,
            Err(_) => {
                stats.unreadable += 1;
                sink(WalkEvent::Stats(*stats));
                continue;
            }
        };
        // `list` always inserts the Parent (`..`) row first (F40.3); it is
        // never a search candidate.
        entries.retain(|e| e.kind != EntryKind::Parent);
        sort_entries(&mut entries);

        // 1. Matching folders (only while there is no content criterion,
        //    F50.8: folders have no content).
        if q.content.is_none() {
            for entry in entries.iter().filter(|e| e.kind == EntryKind::Dir) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FindEnd::Stopped(*stats));
                }
                if q.names.is_match(&entry.name) {
                    stats.found += 1;
                    sink(WalkEvent::Found(FoundItem {
                        folder: archive_path(&ix.file, &inner),
                        name: entry.name.clone(),
                        is_dir: true,
                        shown: format!(
                            "{}{SEP}",
                            archive_dir_shown(&ix.file, &child_inner(&inner, &entry.name))
                        ),
                    }));
                    sink(WalkEvent::Stats(*stats));
                }
            }
        }

        // 2. Matching files: `checked` counts every member file whose name
        //    was tested (F50.8).
        for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
            if cancel.load(Ordering::Relaxed) {
                return Err(FindEnd::Stopped(*stats));
            }
            stats.checked += 1;
            if q.names.is_match(&entry.name) {
                let parts = child_inner(&inner, &entry.name);
                match matcher {
                    None => {
                        stats.found += 1;
                        sink(WalkEvent::Found(FoundItem {
                            folder: archive_path(&ix.file, &inner),
                            name: entry.name.clone(),
                            is_dir: false,
                            shown: archive_dir_shown(&ix.file, &parts),
                        }));
                    }
                    Some(_) => {
                        // Collected for the single `extract_members` pass
                        // below, never opened one member at a time here.
                        if let Some(member) = ix.member(&parts) {
                            if member.encrypted {
                                // F50.12: "no password is ever asked for" -
                                // an encrypted member is unreadable without
                                // ever being handed to `extract_members`.
                                stats.unreadable += 1;
                            } else {
                                wanted.insert(member.member);
                                pending.insert(
                                    member.member,
                                    FoundItem {
                                        folder: archive_path(&ix.file, &inner),
                                        name: entry.name.clone(),
                                        is_dir: false,
                                        shown: archive_dir_shown(&ix.file, &parts),
                                    },
                                );
                            }
                        }
                    }
                }
            }
            sink(WalkEvent::Stats(*stats));
        }

        // 3. Push the subfolders that may be entered, in reverse so they pop
        //    - and so are entered - in F1.2's sorted order (same as a real
        //    folder). Nested archives among the *files* above are never
        //    opened (F50.12); this only ever pushes directory entries.
        if enter_children {
            for entry in entries.iter().rev().filter(|e| e.kind == EntryKind::Dir) {
                folder_stack.push(child_inner(&inner, &entry.name));
            }
        }
    }

    if let Some(matcher) = matcher {
        if !wanted.is_empty() {
            let mut cancelled = false;
            // Two disjoint local counters rather than one shared field,
            // since `visit` and `on_error` are two separate closures that
            // `extract_members` can call interleaved with each other - each
            // touches only what it alone captures, so neither needs a
            // conflicting second mutable borrow of the same outer state.
            let mut io_unreadable: u64 = 0;
            let mut backend_unreadable: u64 = 0;
            let open_result = archive::extract_members(
                &ix.file,
                ix.format,
                &wanted,
                &mut |idx, reader| match matcher.contains(reader, cancel) {
                    Ok(true) => {
                        if let Some(item) = pending.remove(&idx) {
                            stats.found += 1;
                            sink(WalkEvent::Found(item));
                            sink(WalkEvent::Stats(*stats));
                        }
                        Ok(true)
                    }
                    Ok(false) => Ok(true),
                    Err(ContentError::Cancelled) => {
                        cancelled = true;
                        Ok(false)
                    }
                    Err(ContentError::Io(_)) => {
                        io_unreadable += 1;
                        Ok(true)
                    }
                },
                &mut |_idx, _err| {
                    backend_unreadable += 1;
                },
            );
            stats.unreadable += io_unreadable + backend_unreadable;
            if open_result.is_err() {
                // The archive was readable moments ago (`read_index`
                // succeeded); a failure to even reopen it here (e.g. it was
                // deleted or replaced concurrently) is treated the same as
                // any other "archive that cannot be opened" (F50.8),
                // never aborting the rest of the search.
                stats.unreadable += 1;
            }
            sink(WalkEvent::Stats(*stats));
            if cancelled {
                return Err(FindEnd::Stopped(*stats));
            }
        }
    }

    Ok(())
}

/// `file`'s own shown path with `inner`'s parts joined on (F40.6), used as
/// an archive folder's `Entering` text and as the basis for a member's own
/// `shown`/`folder` fields. Never [`Path::join`] on a member name - built via
/// [`archive_path`], the same helper (and the same "not `Path::join`"
/// guarantee) `AppState::navigate` already uses for an archive target.
fn archive_dir_shown(file: &Path, inner: &[String]) -> String {
    archive_path(file, inner).display().to_string()
}

/// `parent`'s inner path with one more child name appended.
fn child_inner(parent: &[String], name: &str) -> Vec<String> {
    let mut parts = parent.to_vec();
    parts.push(name.to_string());
    parts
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
