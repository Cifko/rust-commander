//! `PanelState`: one panel's current directory, listing, cursor and marks,
//! plus the navigation (F1.8, F1.10, F1.11, F1.16) and marking (F1.12-F1.14)
//! operations that change them.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::archive::ArchiveIndex;
use crate::dirsize::{self, DirSizeHandle, DirSizeMessage, DirSizePoll};
use crate::format::PanelSummary;
use crate::fs::{read_dir, sort_entries_by, Entry, EntryKind, ListError, SortOrder};
use crate::mask::NameMask;
use crate::remote::{RemoteLoc, SkipKind};

/// F52.2: one entry's cached/in-progress directory-size result, keyed by
/// name in [`PanelState`]'s own cache. There is no `Failed` variant (F52.7):
/// a calculation that can't report anything simply never reaches `Done` and
/// the row is left showing `<DIR>`, as if it had never started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirSize {
    Calculating,
    Done(u64),
}

/// Where the cursor goes after a listing is applied (F1.10, F1.16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing {
    /// Row 0, and the marks are cleared (a move into another folder).
    Top,
    /// The row with this name (exact case first, then ignoring case; row 0 on
    /// a miss), and the marks are cleared (going up lands on the folder just
    /// left).
    Focus(String),
    /// F1.16's refresh rules: the cursor stays on the same name, or on the same
    /// index clamped to the new list, and marks on names that are gone are
    /// dropped.
    Keep,
}

/// One panel's directory, listing, cursor and marks.
pub struct PanelState {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    /// Marked item names, stored by name (not index) since indices shift on
    /// refresh/resort.
    marked: BTreeSet<String>,
    /// The share root this panel may not leave (F23.4), or `None` for a
    /// local folder. Set by the app when a network listing is applied.
    pub floor: Option<PathBuf>,
    /// `Some` exactly while this panel shows a folder inside an archive
    /// (F40, 5.20 "Where \"inside an archive\" lives"), the parallel of
    /// `floor` above: an archive listing sets this to `Some(index)`, every
    /// other listing (local, network, share list) sets it back to `None`.
    /// While it is `Some`, `path` is `index.file` joined with the inner
    /// parts, in the archive's own spelling. Set by the app, except for
    /// `go_to` below, which clears it for every local navigation the same
    /// way it clears `floor`.
    pub archive: Option<Arc<ArchiveIndex>>,
    /// `Some` exactly while this panel shows a remote (SFTP/SCP/FTPS)
    /// folder (F41, Q218, the parallel of `archive` above): a remote
    /// listing sets this to `Some(loc)`, every other listing sets it back
    /// to `None`. While it is `Some`, `path` holds `PathBuf::from(loc.
    /// shown())` - a display value only; no remote branch ever reads it
    /// back, every remote branch uses `loc` instead (5.21 "Where \"remote\"
    /// lives"). Set by the app, except for `go_to` below, which clears it
    /// for every local navigation the same way it clears `floor`/`archive`.
    pub remote: Option<RemoteLoc>,
    /// F41.19/F41.20 (T207): how many rows the current remote listing left
    /// out, and why - mirrored from `RemoteListing::skipped`/`skipped_kind`
    /// whenever a remote listing is applied (the same moment `remote` above
    /// is set to `Some`). `(0, SkipKind::None)` for a local, share or
    /// archive panel, or for a remote listing that left nothing out; the
    /// app resets it alongside every `remote = None` assignment, and `go_to`
    /// below resets it for every local navigation the same way it resets
    /// `floor`/`archive`/`remote`. `ui::panel_view::show` appends the
    /// matching F41.19/F41.20 suffix to F1.14's status line while this is
    /// nonzero.
    pub remote_skipped: (usize, SkipKind),
    /// This panel's own sort order (F28.1): a column and a direction, kept
    /// for the rest of the session and never read from or written to the
    /// settings file (Q135). `apply_listing` sorts every incoming listing by
    /// it, so it applies to every route in F28.5 with no change to any of
    /// their callers.
    sort_order: SortOrder,
    /// F52.2/F52.6: per-entry-name directory size cache for the *current*
    /// listing - cleared in full, alongside `dir_size_pending` below,
    /// whenever `entries` is replaced (`apply_listing`).
    dir_sizes: HashMap<String, DirSize>,
    /// F52.5/F52.6: one outstanding background calculation per entry name
    /// still `Calculating`, paired with the `listing_generation` it was
    /// started against so a result that arrives after the listing has moved
    /// on can be told apart and discarded (F52.6) rather than applied to a
    /// same-named entry in a newer listing. Never joined/waited on (Q334) -
    /// `poll_dir_sizes` only ever polls or drops a handle.
    dir_size_pending: HashMap<String, (u64, DirSizeHandle)>,
    /// F52.6: bumped every time `entries` is replaced. Tied to the cache's
    /// lifetime rather than `path`'s, so a refresh of the very same folder
    /// (F1.16, F5) still invalidates every outstanding calculation, exactly
    /// like navigating elsewhere. Private: nothing outside this module ever
    /// needs to write it, only read it via [`PanelState::listing_generation`].
    listing_generation: u64,
}

impl PanelState {
    /// Opens `path` as a fresh panel, with the cursor on row 0 (F1.1).
    pub fn open(path: PathBuf) -> Result<Self, ListError> {
        let entries = read_dir(&path)?;
        Ok(Self {
            path,
            entries,
            cursor: 0,
            marked: BTreeSet::new(),
            floor: None,
            archive: None,
            remote: None,
            remote_skipped: (0, SkipKind::None),
            sort_order: SortOrder::default(),
            dir_sizes: HashMap::new(),
            dir_size_pending: HashMap::new(),
            listing_generation: 0,
        })
    }

    /// This panel's current sort order (F28.1).
    pub fn sort_order(&self) -> SortOrder {
        self.sort_order
    }

    /// Changes this panel's sort order (F28.4): records `order` and re-sorts
    /// `entries` in place with it. The cursor follows its entry by exact
    /// name (names within one listing are unique), landing on row 0 with an
    /// empty panel. Marks are stored by name (see `marked` above), so they
    /// need no special handling - they survive the reorder on their own.
    /// This never reads the disk and never touches `path` or `floor`.
    pub fn set_sort_order(&mut self, order: SortOrder) {
        let old_name = self.entries.get(self.cursor).map(|e| e.name.clone());

        self.sort_order = order;
        sort_entries_by(&mut self.entries, order);

        self.cursor = old_name
            .and_then(|name| self.entries.iter().position(|e| e.name == name))
            .unwrap_or(0);
    }

    /// Moves the cursor by `delta` rows, clamped to the first/last row with
    /// no wrap-around (F1.8). Used for Up/Down (`delta` = +/-1) and
    /// PageUp/PageDown (`delta` = +/- a page size chosen by the caller).
    pub fn move_cursor(&mut self, delta: isize) {
        if self.entries.is_empty() {
            self.cursor = 0;
            return;
        }
        let max = (self.entries.len() - 1) as isize;
        let target = (self.cursor as isize).saturating_add(delta);
        self.cursor = target.clamp(0, max) as usize;
    }

    /// Jumps to the first row (F1.8).
    pub fn cursor_home(&mut self) {
        self.cursor = 0;
    }

    /// Jumps to the last row (F1.8).
    pub fn cursor_end(&mut self) {
        self.cursor = self.entries.len().saturating_sub(1);
    }

    /// Enter on the cursor row (F1.10 / Q15): opens a directory (cursor goes
    /// to row 0, marks cleared), goes to the parent for `..`, and does
    /// nothing for a file.
    pub fn enter(&mut self) -> Result<(), ListError> {
        match self.plan_enter() {
            Some((path, landing)) => self.go_to(path, landing),
            None => Ok(()),
        }
    }

    /// Where Enter on the cursor row goes (F1.10), without touching the disk:
    /// `None` for a file, an empty panel, or `..` where there is no parent.
    /// A directory gives `Top`; `..` gives [`PanelState::plan_up`].
    pub fn plan_enter(&self) -> Option<(PathBuf, Landing)> {
        let entry = self.entries.get(self.cursor)?;
        match entry.kind {
            EntryKind::Parent => self.plan_up(),
            EntryKind::Dir => Some((self.child_path(&entry.name), Landing::Top)),
            EntryKind::File => None,
        }
    }

    /// `name`'s path under this panel's current folder (T184 review MAJOR):
    /// built through `archive_path` as text when the panel is inside an
    /// archive (`self.archive.is_some()`), never through `Path::join` on a
    /// name that came from an archive member - a drive-prefixed member name
    /// such as `C:calc.exe` makes `Path::join` discard `self.path` entirely
    /// and return the drive-relative name on its own, which could navigate
    /// (or, for a file, open) a real path outside the archive. Resolving
    /// that name back through the archive's own tree (`archive_target`/
    /// `ArchiveIndex::list`) turns a mid-path drive-prefixed part into a
    /// plain `Normal` component instead, so it can never escape. Outside an
    /// archive, this is exactly `self.path.join(name)` as before.
    pub fn child_path(&self, name: &str) -> PathBuf {
        match &self.archive {
            Some(ix) => {
                let mut inner = crate::app::relative_parts(&self.path, &ix.file);
                inner.push(name.to_string());
                crate::app::archive_path(&ix.file, &inner)
            }
            None => match &self.remote {
                // Review MAJOR (round 3): built with `/` (`RemoteLoc::
                // shown`), never `Path::join`, which inserts a `\` on
                // Windows - `app.rs::display_file_name`'s own
                // `rsplit('/')` depends on every separator in a remote
                // child path being a real `/`, so a POSIX name's own
                // literal `\` (legal there, never a real separator on the
                // server) is never mistaken for one.
                Some(loc) => PathBuf::from(
                    RemoteLoc {
                        server: loc.server.clone(),
                        path: loc.path.child(name),
                    }
                    .shown(),
                ),
                None => self.path.join(name),
            },
        }
    }

    /// Where going to the parent goes (F1.10), without touching the disk: the
    /// parent, with the directory just left as the landing. `None` at a drive
    /// root (F1.3), and at the share root `floor` (F23.4).
    pub fn plan_up(&self) -> Option<(PathBuf, Landing)> {
        if self.at_floor() {
            return None;
        }
        // No parent at a drive root, which is what makes this a no-op there (F1.3).
        let parent = self.path.parent()?.to_path_buf();
        let landing = match self.path.file_name() {
            Some(name) => Landing::Focus(name.to_string_lossy().into_owned()),
            None => Landing::Top,
        };
        Some((parent, landing))
    }

    /// Goes to the parent directory, with the cursor landing on the
    /// directory just left (F1.10). A no-op at a drive root, which has no
    /// parent (F1.3).
    pub fn go_up(&mut self) -> Result<(), ListError> {
        match self.plan_up() {
            Some((path, landing)) => self.go_to(path, landing),
            None => Ok(()),
        }
    }

    /// True when the panel is at its share root `floor` (F23.4).
    fn at_floor(&self) -> bool {
        self.floor.as_deref() == Some(self.path.as_path())
    }

    /// The root that `plan_root` goes to: `floor` when the panel is in a share,
    /// otherwise the drive root (F11.6, F23.4).
    fn root_target(&self) -> Option<PathBuf> {
        match &self.floor {
            Some(floor) => Some(floor.clone()),
            None => self.path.ancestors().last().map(Path::to_path_buf),
        }
    }

    /// Where Ctrl+\ goes (F11.6): the root (`floor` in a share, else the drive
    /// root). `None` when already there. Landing on the directory just left
    /// when the root is its direct parent, otherwise row 0.
    pub fn plan_root(&self) -> Option<(PathBuf, Landing)> {
        let root = self.root_target()?;
        if self.path == root {
            return None;
        }
        let landing = if self.path.parent() == Some(root.as_path()) {
            match self.path.file_name() {
                Some(name) => Landing::Focus(name.to_string_lossy().into_owned()),
                None => Landing::Top,
            }
        } else {
            Landing::Top
        };
        Some((root, landing))
    }

    /// Reads `path` and applies it with `landing`. On failure (F1.11) `self`
    /// is left untouched.
    fn go_to(&mut self, path: PathBuf, landing: Landing) -> Result<(), ListError> {
        let entries = read_dir(&path)?;
        // A local folder has no share root (F23.4), is never inside an
        // archive (F40, 5.20), and is never remote (F41, Q218).
        self.floor = None;
        self.archive = None;
        self.remote = None;
        self.remote_skipped = (0, SkipKind::None);
        self.apply_listing(path, entries, landing);
        Ok(())
    }

    /// Replaces the panel's directory and listing, and places the cursor and
    /// marks as `landing` says (F1.10, F1.16). Used by the local navigation
    /// methods here and by the app when a background read finishes (F23.9).
    /// `floor` is not touched. `entries` is sorted by this panel's own
    /// `sort_order` (F28.5) before the cursor is placed, so every route that
    /// goes through this method - entering/leaving a folder, `cd`, the drive
    /// selector and menu, a bookmark, the path field, a refresh, and a
    /// network/share-list read in the background - lands on the panel's
    /// chosen order with no change needed in any of those callers.
    pub fn apply_listing(&mut self, path: PathBuf, mut entries: Vec<Entry>, landing: Landing) {
        let old_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        let old_cursor = self.cursor;

        sort_entries_by(&mut entries, self.sort_order);

        self.path = path;
        self.entries = entries;
        // F52.6: the listing is being replaced, so the whole size cache (and
        // every calculation still outstanding for the listing just left) is
        // dropped; bumping `listing_generation` also means a result that
        // arrives later for one of those dropped calculations is discarded
        // by `poll_dir_sizes` even in the (otherwise harmless) case where a
        // freshly started calculation already reused the same entry name.
        self.dir_sizes.clear();
        self.dir_size_pending.clear();
        self.listing_generation = self.listing_generation.wrapping_add(1);
        match landing {
            Landing::Top => {
                self.cursor = 0;
                self.marked.clear();
            }
            Landing::Focus(name) => {
                self.cursor = 0;
                self.marked.clear();
                self.focus_name_ignore_case(&name);
            }
            Landing::Keep => {
                self.cursor = old_name
                    .and_then(|name| self.entries.iter().position(|e| e.name == name))
                    .unwrap_or_else(|| old_cursor.min(self.entries.len().saturating_sub(1)));

                let existing: BTreeSet<&str> =
                    self.entries.iter().map(|e| e.name.as_str()).collect();
                self.marked.retain(|name| existing.contains(name.as_str()));
            }
        }
    }

    /// Goes to the root of the panel's drive (F11.6, Ctrl+\), exactly as
    /// `cd \` does: a no-op at a drive root (no error); `go_up`'s "cursor on
    /// the directory just left" landing when the root is the direct parent
    /// of the current directory; otherwise `change_dir(root)`'s
    /// cursor-on-row-0 landing. Marks are cleared either way (via `go_up`/
    /// `change_dir`). On failure (F1.11) `self` is left untouched, like
    /// `go_up`/`change_dir`.
    pub fn go_root(&mut self) -> Result<(), ListError> {
        match self.plan_root() {
            Some((path, landing)) => self.go_to(path, landing),
            None => Ok(()),
        }
    }

    /// Navigates directly to `path` (used by `enter`/`go_up`, and later by
    /// T8's drive selector). On success the cursor goes to row 0 and marks
    /// are cleared, like `open`. On failure (F1.11) `self` is left
    /// untouched and the error is returned to the caller.
    pub fn change_dir(&mut self, path: PathBuf) -> Result<(), ListError> {
        self.go_to(path, Landing::Top)
    }

    /// Re-reads the current directory (F1.16). The cursor stays on the same
    /// name if it still exists, otherwise on the same index clamped to the
    /// new list's length. Marks on names that no longer exist are dropped;
    /// marks on names that are still present survive (unlike `change_dir`,
    /// which clears all marks because it moves to a different directory). On
    /// failure (F1.11) `self` is left untouched.
    pub fn refresh(&mut self) -> Result<(), ListError> {
        let path = self.path.clone();
        self.go_to(path, Landing::Keep)
    }

    /// Moves the cursor to the row named `name`, if present (used after
    /// mkdir). No-op if `name` is not in the current listing.
    pub fn focus_name(&mut self, name: &str) {
        if let Some(idx) = self.entries.iter().position(|e| e.name == name) {
            self.cursor = idx;
        }
    }

    /// Moves the cursor to the row named `name`, trying an exact-case match
    /// first and falling back to a case-insensitive match on a miss (used by
    /// `go_up` above, and by `AppState::run_command_line`'s `cd ..`
    /// handling). The fallback matters because the panel's stored path (and
    /// so the name derived from it of the directory just left) can be cased
    /// differently from the real on-disk entry - e.g. after a `cd` that
    /// preserves the user-typed case (F12.6) - in which case an exact-case
    /// lookup would miss the real entry and leave the cursor on row 0. No-op
    /// if `name` is not found in the current listing either way.
    pub fn focus_name_ignore_case(&mut self, name: &str) {
        let exact = self.entries.iter().position(|e| e.name == name);
        let found = exact.or_else(|| {
            let lower = name.to_lowercase();
            self.entries
                .iter()
                .position(|e| e.name.to_lowercase() == lower)
        });
        if let Some(idx) = found {
            self.cursor = idx;
        }
    }

    /// Toggles the mark on the cursor row, without moving the cursor
    /// (F1.12). `..` (`EntryKind::Parent`) can never be marked, so this is a
    /// no-op when the cursor is on it. Space and Insert (T6) both build on
    /// this primitive; Insert additionally moves the cursor down afterwards.
    pub fn toggle_mark(&mut self) {
        self.toggle_mark_at(self.cursor);
    }

    /// Toggles the mark on row `idx`, without moving the cursor (used by
    /// Ctrl+click, F1.12/Q3, and by `toggle_mark` for the cursor row). `..`
    /// can never be marked, and an out-of-range index is a no-op.
    pub fn toggle_mark_at(&mut self, idx: usize) {
        let Some(entry) = self.entries.get(idx) else {
            return;
        };
        if entry.kind == EntryKind::Parent {
            return;
        }
        if !self.marked.remove(&entry.name) {
            self.marked.insert(entry.name.clone());
        }
    }

    /// Directly sets (rather than toggles) the mark state of the row at
    /// `idx` (F7's "Row r gets s" rule, used by `mark_and_move` below).
    /// `..` (`EntryKind::Parent`) can never be marked, and an out-of-range
    /// index is a no-op - the same guards `toggle_mark_at` uses.
    pub fn set_mark_at(&mut self, idx: usize, marked: bool) {
        let Some(entry) = self.entries.get(idx) else {
            return;
        };
        if entry.kind == EntryKind::Parent {
            return;
        }
        if marked {
            self.marked.insert(entry.name.clone());
        } else {
            self.marked.remove(&entry.name);
        }
    }

    /// F48.1: marks every row from `min(a, b)` to `max(a, b)`, both
    /// included, via `set_mark_at`, which already skips `[..]` and any
    /// out-of-range index on its own (the same guards `mark_and_move` relies
    /// on), so a range over `[..]` or past the end of the listing is safe
    /// as-is. Rows are only ever set to marked, never toggled or unmarked -
    /// a row already marked (inside or outside the range) stays marked
    /// (F48.1/Q277). Never moves the cursor; the caller (`AppState::
    /// shift_click_row`) does that itself.
    pub fn mark_range(&mut self, a: usize, b: usize) {
        if self.entries.is_empty() {
            return;
        }
        let lo = a.min(b);
        let hi = a.max(b).min(self.entries.len() - 1);
        for row in lo..=hi {
            self.set_mark_at(row, true);
        }
    }

    /// F49.6: sets (not toggles) the mark on every row that is a file
    /// (`EntryKind::File`) and whose name matches `mask`, to `marked`.
    /// Folders and `[..]` are never touched (Q284), and only the rows
    /// currently listed are considered - subfolders are not looked into and
    /// the file system is not read (Q285). Marks on rows that do not match
    /// are left exactly as they were. Never moves the cursor. Returns how
    /// many rows matched (for tests only; nothing in the UI shows it).
    pub fn set_marks_matching(&mut self, mask: &NameMask, marked: bool) -> usize {
        let matching: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind == EntryKind::File && mask.matches(&entry.name))
            .map(|(idx, _)| idx)
            .collect();
        for idx in &matching {
            self.set_mark_at(*idx, marked);
        }
        matching.len()
    }

    /// Applies one Shift+movement key press's sweep step (F7.1-F7.3) to the
    /// active panel and then moves the cursor exactly like
    /// `move_cursor(delta)` (clamped, no wrap-around, F1.8): every row the
    /// cursor passes over - the starting row included, the destination row
    /// excluded - is set (not toggled) to `marked` via `set_mark_at`, which
    /// already skips `..` on its own (F7's "the `[..]` row is always
    /// skipped" rule), so the cursor can still move onto and across it
    /// normally. `delta` picks the direction and page size the same way
    /// `move_cursor` already does: `-1`/`+1` for Shift+Up/Down, `-page`/
    /// `+page` for Shift+PageUp/PageDown (F7.3). When the cursor is already
    /// at the boundary `delta` points toward (so `move_cursor` would leave
    /// it unchanged), the starting row still gets `marked` on its own
    /// (F7.1's/F7.3's "if `t == c`" case). `marked` (F7's `s`) is decided by
    /// the caller (`AppState`'s shift-sweep state, F7.4) - this method only
    /// ever applies a value it's given, it never inspects or toggles
    /// per-row marks itself.
    pub fn mark_and_move(&mut self, delta: isize, marked: bool) {
        if self.entries.is_empty() {
            return;
        }
        let start = self.cursor;
        let last = self.entries.len() - 1;
        let target = (start as isize)
            .saturating_add(delta)
            .clamp(0, last as isize) as usize;

        if delta < 0 {
            // Shift+Up/Shift+PageUp (F7.2/F7.3): rows `target+1..=start` get
            // `marked`, or just `start` when the cursor can't move any
            // further up (`target == start`).
            let from = if target == start { start } else { target + 1 };
            for row in from..=start {
                self.set_mark_at(row, marked);
            }
        } else {
            // Shift+Down/Shift+PageDown (F7.1/F7.3): rows `start..target` get
            // `marked`, or just `start` when the cursor can't move any
            // further down (`target == start`).
            let to = if target == start { start + 1 } else { target };
            for row in start..to {
                self.set_mark_at(row, marked);
            }
        }

        self.cursor = target;
    }

    /// Clears the mark on `name`, if it is currently marked (F3.11/F1.16:
    /// `AppState::on_job_events`, T15, uses this to unmark sources a job
    /// completed successfully - a copy's source stays listed afterwards, so
    /// unlike a moved/deleted item, `refresh`'s own "prune marks on names
    /// that no longer exist" rule doesn't clear it on its own). A no-op if
    /// `name` isn't marked (or was never present).
    pub fn clear_mark(&mut self, name: &str) {
        self.marked.remove(name);
    }

    /// Reports whether the row at `idx` is marked.
    pub fn is_marked(&self, idx: usize) -> bool {
        self.entries
            .get(idx)
            .is_some_and(|e| self.marked.contains(&e.name))
    }

    /// The marked rows, in shown order (top to bottom) - the walk shared by
    /// `targets()` (F1.13) and `marked_files()` (F43, T216). Empty when
    /// nothing is marked.
    fn marked_entries(&self) -> impl Iterator<Item = &Entry> + '_ {
        self.entries
            .iter()
            .filter(|e| self.marked.contains(&e.name))
    }

    /// Operation targets (F1.13): every marked item's full path if the panel
    /// has at least one mark, otherwise the cursor item, unless the cursor is
    /// on `..` or the panel is empty, in which case there is no target.
    ///
    /// T184 review MAJOR: built through `child_path` (never a bare
    /// `Path::join`), so a target inside an archive never risks the
    /// drive-prefixed-member-name escape, even though the archive-specific
    /// handling of these targets (F40.7/F40.9/F40.10) is T185's own job.
    pub fn targets(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            return self
                .marked_entries()
                .map(|e| self.child_path(&e.name))
                .collect();
        }
        match self.entries.get(self.cursor) {
            Some(entry) if entry.kind != EntryKind::Parent => vec![self.child_path(&entry.name)],
            _ => Vec::new(),
        }
    }

    /// `targets()`'s own names, in the same order (T200 review BLOCKER
    /// B4): every marked item's name if the panel has at least one mark,
    /// otherwise the cursor item's, under the exact same "no `..`, no
    /// target in an empty panel" rule `targets()` already follows. Used
    /// wherever a remote item's exact name needs its own bytes - never
    /// re-derived from `targets()`'s own `PathBuf`s via `Path::file_name()`,
    /// which mis-parses a literal `\` inside a Unix file name (legal there,
    /// a path separator on Windows) as a path component, or returns `None`
    /// for a name ending in `..`.
    pub fn target_names(&self) -> Vec<String> {
        if !self.marked.is_empty() {
            return self.marked_entries().map(|e| e.name.clone()).collect();
        }
        match self.entries.get(self.cursor) {
            Some(entry) if entry.kind != EntryKind::Parent => vec![entry.name.clone()],
            _ => Vec::new(),
        }
    }

    /// F43 (Q244, T216): the active panel's marked *files* (`EntryKind::
    /// File`), in shown order - the same walk `targets()` uses (F1.13), minus
    /// directories (Q243). Paths via `child_path`, like `targets()`.
    /// `open_compare` (`app.rs`) calls this on the active panel only; the
    /// inactive panel's marks are never read.
    pub fn marked_files(&self) -> Vec<PathBuf> {
        self.marked_entries()
            .filter(|e| e.kind == EntryKind::File)
            .map(|e| self.child_path(&e.name))
            .collect()
    }

    /// F52.2: this entry's cached/in-progress size, if any. `None` means
    /// `<DIR>` is shown exactly as today - no calculation was ever started
    /// for `name` in the current listing.
    pub fn dir_size(&self, name: &str) -> Option<DirSize> {
        self.dir_sizes.get(name).copied()
    }

    /// Whether any calculation is still outstanding for this panel's
    /// current listing - used by the caller (T280) to decide whether to
    /// keep requesting repaints while one finishes.
    pub fn is_calculating_dir_sizes(&self) -> bool {
        !self.dir_size_pending.is_empty()
    }

    /// F52.6: the generation the cache/every outstanding calculation is
    /// currently tagged with, bumped every time `entries` is replaced. Read
    /// by tests that need to mimic a stale-generation result arriving after
    /// a listing has moved on; nothing outside this module ever needs to
    /// set it.
    pub fn listing_generation(&self) -> u64 {
        self.listing_generation
    }

    /// F52.1: starts a background size calculation for the entry named
    /// `name`, unless it isn't eligible:
    /// - the entry doesn't exist, or isn't a plain `Dir` (never `Parent`,
    ///   never `File`);
    /// - the panel's current listing isn't local (F52.4: inside a remote/
    ///   archive/network-share listing, `..`/`Space`/`Insert` only mark it,
    ///   same as today). `PanelState` has no access to `AppState`'s
    ///   `Mounts`, so the caller must tell us via `is_network` whether this
    ///   panel's current path is a network mount - a Windows UNC path
    ///   (`\\srv\share`) *or* a locally-mounted share such as a Linux gvfs
    ///   SMB mount (`/run/user/1000/gvfs/smb-share:server=...`), both of
    ///   which are opened as plain paths through `std::fs` with `archive`
    ///   and `remote` staying `None`, so neither is caught by the checks
    ///   above. The caller must pass whether the panel's current path is a
    ///   network mount (`src/app.rs`'s `start_dir_size_if_turned_on` is the
    ///   real caller, computing this via `AppState`'s
    ///   `Mounts::is_network(&panel.path)`). We additionally keep our own
    ///   cheap `is_unc_path` check below for the
    ///   Windows-UNC-without-a-recorded-mount case, but it is no longer the
    ///   only network check;
    /// - the cache already has an entry for `name`, calculating or done
    ///   (Q330: marking it again never restarts the walk - F52.6 already
    ///   covers getting a fresh number via refresh/navigation).
    ///
    /// Unmarking never calls this (F52.1's "unmarking never starts or stops
    /// a calculation") - that rule lives entirely in the caller (T280),
    /// which only calls this after marking an entry *on*.
    pub fn start_dir_size(&mut self, name: &str, is_network: bool) {
        if self.dir_sizes.contains_key(name) {
            return;
        }
        if self.archive.is_some()
            || self.remote.is_some()
            || is_network
            || crate::net::is_unc_path(&self.path)
        {
            return;
        }
        let Some(entry) = self.entries.iter().find(|e| e.name == name) else {
            return;
        };
        if entry.kind != EntryKind::Dir {
            return;
        }

        let root = self.child_path(name);
        let handle = dirsize::start(root);
        self.dir_sizes
            .insert(name.to_string(), DirSize::Calculating);
        self.dir_size_pending
            .insert(name.to_string(), (self.listing_generation, handle));
    }

    /// F52.6: drains every outstanding calculation's channel without
    /// blocking (never joined/waited on, Q334). A `Done` result is applied
    /// to the cache only if it still belongs to the listing current when it
    /// arrives; a result for a generation `entries` has since moved past is
    /// discarded unapplied - never shown - mirroring F51.5's "a late result
    /// changes nothing" rule.
    ///
    /// A calculation whose background thread exited without ever sending
    /// anything (`DirSizePoll::Disconnected` - F52.7: an unreadable root, or
    /// a root that is itself a skipped directory symlink/junction, notably
    /// including an ordinary junction/reparse point, which `fs::listing::
    /// read_dir` lists as kind `Dir` so Space on one starts a walk exactly
    /// like any other directory) is removed from both `dir_size_pending` and
    /// `dir_sizes` here, reverting the row to showing plain `<DIR>` as if it
    /// had never been started - otherwise it would stay `Calculating`
    /// forever, since `Pending` (still running) and `Disconnected` (nothing
    /// is ever coming) would otherwise be indistinguishable.
    ///
    /// Meant to be called once per frame by the caller (T280).
    pub fn poll_dir_sizes(&mut self) {
        let mut finished: Vec<(String, u64, u64)> = Vec::new();
        let mut disconnected: Vec<String> = Vec::new();
        for (name, (generation, handle)) in &self.dir_size_pending {
            match handle.try_recv() {
                DirSizePoll::Done(DirSizeMessage::Done(bytes)) => {
                    finished.push((name.clone(), *generation, bytes));
                }
                DirSizePoll::Disconnected => disconnected.push(name.clone()),
                DirSizePoll::Pending => {}
            }
        }
        for (name, generation, bytes) in finished {
            self.dir_size_pending.remove(&name);
            if generation == self.listing_generation {
                self.dir_sizes.insert(name, DirSize::Done(bytes));
            }
        }
        for name in disconnected {
            self.dir_size_pending.remove(&name);
            self.dir_sizes.remove(&name);
        }
    }

    /// Computes the marked/total byte and item counts behind the status line
    /// (F1.14); `format::format_status` turns this into the display string.
    /// `..` is never counted, and only files contribute bytes (a marked
    /// directory adds 0 bytes, per Q9).
    pub fn summary(&self) -> PanelSummary {
        let mut summary = PanelSummary::default();
        for entry in &self.entries {
            let is_marked = self.marked.contains(&entry.name);
            match entry.kind {
                EntryKind::Parent => continue,
                EntryKind::File => {
                    summary.total_files += 1;
                    summary.total_bytes += entry.size;
                    if is_marked {
                        summary.marked_files += 1;
                        summary.marked_bytes += entry.size;
                    }
                }
                EntryKind::Dir => {
                    summary.total_dirs += 1;
                    if is_marked {
                        summary.marked_dirs += 1;
                    }
                }
            }
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn open_empty() -> (tempfile::TempDir, PanelState) {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        (dir, panel)
    }

    fn file_entry(name: &str) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::File,
            size: 0,
            modified: None,
            hidden: false,
        }
    }

    fn parent_entry() -> Entry {
        Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        }
    }

    fn dir_entry(name: &str) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: false,
        }
    }

    /// F48.1: `mark_range` marks every row in `a..=b` when `a < b`, and
    /// leaves marks outside the range untouched.
    #[test]
    fn mark_range_marks_forward() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![
            file_entry("a.txt"),
            file_entry("b.txt"),
            file_entry("c.txt"),
            file_entry("d.txt"),
        ];
        panel.cursor = 1;

        panel.mark_range(1, 3);

        assert!(!panel.is_marked(0));
        assert!(panel.is_marked(1));
        assert!(panel.is_marked(2));
        assert!(panel.is_marked(3));
        assert_eq!(panel.cursor, 1, "mark_range never moves the cursor");
    }

    /// F48.1: the same, given the endpoints in the other order (`a > b`) -
    /// `mark_range` marks `min(a, b)..=max(a, b)` either way.
    #[test]
    fn mark_range_marks_backward() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![
            file_entry("a.txt"),
            file_entry("b.txt"),
            file_entry("c.txt"),
            file_entry("d.txt"),
        ];
        panel.cursor = 2;

        panel.mark_range(3, 1);

        assert!(!panel.is_marked(0));
        assert!(panel.is_marked(1));
        assert!(panel.is_marked(2));
        assert!(panel.is_marked(3));
        assert_eq!(panel.cursor, 2, "mark_range never moves the cursor");
    }

    /// F48.1's "Shift+click on the cursor row itself marks that row only":
    /// `a == b` marks exactly that one row.
    #[test]
    fn mark_range_with_equal_endpoints_marks_one_row() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![file_entry("a.txt"), file_entry("b.txt")];

        panel.mark_range(1, 1);

        assert!(!panel.is_marked(0));
        assert!(panel.is_marked(1));
    }

    /// F48.1's "`[..]` is skipped. It never gets marked": a range that
    /// includes row 0 (`[..]`) marks every other row in range but not it.
    #[test]
    fn mark_range_skips_the_parent_row() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![parent_entry(), file_entry("a.txt"), file_entry("b.txt")];

        panel.mark_range(0, 2);

        assert!(!panel.is_marked(0));
        assert!(panel.is_marked(1));
        assert!(panel.is_marked(2));
    }

    /// An end past the last row is simply clamped away by `set_mark_at`'s
    /// own out-of-range guard - no panic, and every in-range row still gets
    /// marked.
    #[test]
    fn mark_range_with_an_out_of_range_end_marks_only_the_rows_that_exist() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![file_entry("a.txt"), file_entry("b.txt")];

        panel.mark_range(0, 50);

        assert!(panel.is_marked(0));
        assert!(panel.is_marked(1));
    }

    /// An empty panel has no rows to mark: `mark_range` is a no-op, not a
    /// panic.
    #[test]
    fn mark_range_on_an_empty_panel_does_nothing() {
        let (_dir, mut panel) = open_empty();
        panel.entries.clear();
        assert!(panel.entries.is_empty());

        panel.mark_range(0, 3);

        assert_eq!(panel.cursor, 0);
    }

    /// F49.6/F49.8: `*.jpg` marks every matching file, is case-insensitive,
    /// never touches folders or `[..]`, leaves non-matching files alone, and
    /// never moves the cursor.
    #[test]
    fn set_marks_matching_marks_only_matching_files() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![
            parent_entry(),
            dir_entry("docs"),
            file_entry("a.txt"),
            file_entry("b.jpg"),
            file_entry("c.JPG"),
            file_entry("d.png"),
            file_entry("e"),
            file_entry("photo[1].jpg"),
        ];
        panel.cursor = 2;

        let mask = NameMask::parse("*.jpg").expect("valid mask");
        let n = panel.set_marks_matching(&mask, true);

        assert_eq!(n, 3);
        assert!(!panel.is_marked(0), "[..] is never marked");
        assert!(!panel.is_marked(1), "folders are never marked");
        assert!(!panel.is_marked(2));
        assert!(panel.is_marked(3));
        assert!(panel.is_marked(4), "matching is case-insensitive");
        assert!(!panel.is_marked(5));
        assert!(!panel.is_marked(6));
        assert!(panel.is_marked(7));
        assert_eq!(panel.cursor, 2, "set_marks_matching never moves the cursor");
    }

    /// F49.6's "set, not toggled": unmarking only clears the rows that
    /// match, and leaves rows that are marked but don't match (such as a
    /// folder marked by Insert) untouched.
    #[test]
    fn set_marks_matching_unmarks_only_matching_files_and_leaves_others() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![dir_entry("docs"), file_entry("a.txt"), file_entry("b.jpg")];
        panel.set_mark_at(0, true);
        panel.set_mark_at(1, true);
        panel.set_mark_at(2, true);

        let mask = NameMask::parse("*.jpg").expect("valid mask");
        let n = panel.set_marks_matching(&mask, false);

        assert_eq!(n, 1);
        assert!(panel.is_marked(0), "the folder's own mark is untouched");
        assert!(
            panel.is_marked(1),
            "a non-matching file's mark is untouched"
        );
        assert!(!panel.is_marked(2));
    }

    /// F49.6's "set, not toggled" also holds across two separate calls with
    /// different masks: marking `*.txt` and then marking `*.jpg` leaves both
    /// groups marked (the second call never clears what the first one set),
    /// and a third call re-marking `*.txt` - now matching an additional file
    /// that did not exist/match at the time of the first call (F49.6's "only
    /// the rows the panel lists now" - a later refresh can add rows) - still
    /// never unmarks the `*.jpg` group, because `set_marks_matching` only
    /// ever touches rows that match its own mask.
    #[test]
    fn set_marks_matching_twice_with_different_masks_is_not_cumulative_toggling() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![file_entry("a.txt"), file_entry("b.jpg")];

        let txt_mask = NameMask::parse("*.txt").expect("valid mask");
        let jpg_mask = NameMask::parse("*.jpg").expect("valid mask");

        assert_eq!(panel.set_marks_matching(&txt_mask, true), 1);
        assert!(panel.is_marked(0), "a.txt matched *.txt");
        assert!(!panel.is_marked(1));

        assert_eq!(panel.set_marks_matching(&jpg_mask, true), 1);
        assert!(panel.is_marked(0), "marking *.jpg must not unmark a.txt");
        assert!(panel.is_marked(1), "b.jpg matched *.jpg");

        // A later refresh adds c.txt, which did not exist for the first
        // *.txt call. Re-running *.txt now also matches it, but must not
        // touch b.jpg's mark from the *.jpg call in between.
        panel.entries.push(file_entry("c.txt"));
        assert_eq!(panel.set_marks_matching(&txt_mask, true), 2);
        assert!(panel.is_marked(0), "still marked from the first *.txt call");
        assert!(panel.is_marked(1), "*.jpg's mark must survive a *.txt call");
        assert!(panel.is_marked(2), "c.txt now matches *.txt too");
    }

    /// No match: nothing changes (F49.6's "no match: nothing changes").
    #[test]
    fn set_marks_matching_with_no_match_changes_nothing() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![file_entry("a.txt"), file_entry("b.jpg")];

        let mask = NameMask::parse("docs").expect("valid mask");
        let n = panel.set_marks_matching(&mask, true);

        assert_eq!(n, 0);
        assert!(!panel.is_marked(0));
        assert!(!panel.is_marked(1));
    }

    /// T200 review BLOCKER B4: `target_names()` must give back a tricky
    /// remote name's own exact bytes, never something re-derived by
    /// parsing `targets()`'s own `PathBuf` - `Path::file_name()` reads a
    /// literal `\` inside a Unix file name (legal there, a path separator
    /// on Windows) as a path component, and returns `None` entirely for a
    /// name ending in `..`, which `app.rs` code built on `file_name()`
    /// alone used to fall back to an empty name for - `RemotePath::
    /// child("")` on a non-root parent resolves to the parent folder
    /// *itself*, silently making it a transfer/delete target.
    #[cfg(windows)]
    #[test]
    fn target_names_gives_back_the_cursor_entrys_exact_name_with_a_backslash_or_trailing_dotdot() {
        let (_dir, mut panel) = open_empty();

        panel.entries = vec![file_entry(r"a\b")];
        panel.cursor = 0;
        assert_eq!(panel.target_names(), vec![r"a\b".to_string()]);
        // What `target_names()` avoids: `targets()`'s own `PathBuf`
        // (`self.path.join(r"a\b")`, Windows reads `\` as a separator)
        // does not give the real name back through `file_name()`.
        assert_ne!(
            panel.targets()[0].file_name().and_then(|n| n.to_str()),
            Some(r"a\b")
        );

        panel.entries = vec![file_entry(r"a\..")];
        panel.cursor = 0;
        assert_eq!(panel.target_names(), vec![r"a\..".to_string()]);
        assert_eq!(
            panel.targets()[0].file_name(),
            None,
            "Path::file_name() is None for a path ending in `..` - target_names() never is"
        );
    }

    /// `target_names()` mirrors `targets()`'s own marked-vs-cursor rule
    /// (F1.13) exactly, in the same order.
    #[test]
    fn target_names_mirrors_targets_marked_rows_in_listing_order() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![
            file_entry("m.txt"),
            file_entry("a.txt"),
            file_entry("z.txt"),
        ];
        panel.toggle_mark_at(2);
        panel.toggle_mark_at(0);

        assert_eq!(
            panel.target_names(),
            vec!["m.txt".to_string(), "z.txt".to_string()]
        );
    }

    // ---- T207 independent tester pass: `remote_skipped` reset sites ----

    /// A fixed [`RemoteLoc`] for the tests below (T207), matching
    /// `ui/panel_view.rs`'s own `remote_loc_fixture`.
    fn remote_loc_fixture() -> RemoteLoc {
        RemoteLoc {
            server: crate::remote::ServerKey {
                scheme: crate::remote::Scheme::Sftp,
                user: "bob".to_string(),
                host: "srv".to_string(),
                host_shown: "srv".to_string(),
                port: crate::remote::Scheme::Sftp.default_port(),
            },
            path: crate::remote::RemotePath::root().child("home").child("bob"),
        }
    }

    /// T207 independent acceptance (criterion 3, the `PanelState::open`
    /// constructor reset site): a freshly opened panel always starts with
    /// no skipped entries at all, regardless of any earlier state of
    /// whatever `PanelState` value it happens to replace (a plain
    /// regression guard against the `(0, SkipKind::None)` literal in
    /// `open`'s own struct literal ever drifting from `go_to`'s own reset).
    #[test]
    fn fresh_panel_state_open_starts_with_no_skipped_entries_and_no_remote() {
        let (_dir, panel) = open_empty();
        assert_eq!(panel.remote, None);
        assert_eq!(panel.remote_skipped, (0, SkipKind::None));
    }

    /// T207 independent acceptance (criterion 3, the `go_to` reset site, via
    /// its `change_dir` wrapper): a remote panel that is then pointed at a
    /// real local folder through `change_dir` (the path field/`cd`'s own
    /// route, F23.2/F12.6) must drop `remote` *and* `remote_skipped`
    /// together - mirroring `app.rs`'s own
    /// `navigating_away_from_a_remote_panel_clears_remote_skipped`, but
    /// exercised directly against `PanelState::change_dir` rather than
    /// `AppState::navigate`'s local branch, which is a distinct call path
    /// into the very same `go_to` method.
    #[test]
    fn change_dir_away_from_a_remote_panel_clears_remote_skipped() {
        let (_dir, mut panel) = open_empty();
        panel.remote = Some(remote_loc_fixture());
        panel.remote_skipped = (7, SkipKind::LineBreaks);

        let target = tempfile::tempdir().expect("tempdir");
        panel
            .change_dir(target.path().to_path_buf())
            .expect("change_dir to a real local folder");

        assert_eq!(panel.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            panel.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) \
             alongside remote itself (F41.19/F41.20, T207)"
        );
    }

    /// T207 independent acceptance (criterion 3, the `go_to` reset site, via
    /// its `refresh` wrapper): a panel refresh (F1.16, F5's own re-read of
    /// the same folder) must reset `remote`/`remote_skipped` just the same,
    /// even though the panel ends up back on the very same path it started
    /// on - the reset must not be conditioned on the path actually changing.
    #[test]
    fn refresh_on_a_remote_panel_clears_remote_skipped() {
        let (_dir, mut panel) = open_empty();
        panel.remote = Some(remote_loc_fixture());
        panel.remote_skipped = (3, SkipKind::UnparsableLines);

        panel.refresh().expect("refresh");

        assert_eq!(panel.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            panel.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) by \
             a refresh too, not only by a path change (F41.19/F41.20, T207)"
        );
    }

    // ---- F52 (T279): directory-size cache/generation/start_dir_size ----

    /// Polls `panel.poll_dir_sizes()` until `name`'s cache entry is `Done`
    /// (or `timeout` passes), the same bounded-poll pattern
    /// `dirsize::tests::recv_within` uses - there is no blocking wait on a
    /// calculation by design (Q334).
    fn wait_for_dir_size_done(
        panel: &mut PanelState,
        name: &str,
        timeout: Duration,
    ) -> Option<DirSize> {
        let start = Instant::now();
        loop {
            panel.poll_dir_sizes();
            match panel.dir_size(name) {
                Some(DirSize::Done(bytes)) => return Some(DirSize::Done(bytes)),
                _ => {
                    if start.elapsed() >= timeout {
                        return panel.dir_size(name);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// F52.1/F52.2/F52.3: starting a calculation on a real `Dir` entry
    /// caches `Calculating` immediately, then eventually settles on `Done`
    /// with the correct recursive byte total over a real nested tempdir
    /// tree.
    #[test]
    fn start_dir_size_on_a_dir_caches_calculating_then_done_with_the_right_total() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        std::fs::create_dir_all(base.join("sub")).expect("create_dir_all");
        std::fs::write(base.join("sub").join("a.txt"), b"12345").expect("write a.txt");
        std::fs::write(base.join("sub").join("b.txt"), b"1234567").expect("write b.txt");

        let mut panel = PanelState::open(base.to_path_buf()).expect("open");
        assert_eq!(
            panel.dir_size("sub"),
            None,
            "nothing cached before starting"
        );

        panel.start_dir_size("sub", false);
        assert_eq!(
            panel.dir_size("sub"),
            Some(DirSize::Calculating),
            "F52.2: Calculating is cached immediately"
        );
        assert!(panel.is_calculating_dir_sizes());

        let result = wait_for_dir_size_done(&mut panel, "sub", Duration::from_secs(5));
        assert_eq!(result, Some(DirSize::Done(12)));
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.1: starting a calculation on a `File` entry is a no-op - no
    /// cache entry is created at all.
    #[test]
    fn start_dir_size_on_a_file_is_a_no_op() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"hello").expect("write a.txt");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        panel.start_dir_size("a.txt", false);

        assert_eq!(panel.dir_size("a.txt"), None);
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.1: starting a calculation on the `..` (`Parent`) row is a no-op,
    /// just like `File`.
    #[test]
    fn start_dir_size_on_parent_is_a_no_op() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("create_dir_all");
        let mut panel = PanelState::open(sub).expect("open");

        panel.start_dir_size("..", false);

        assert_eq!(panel.dir_size(".."), None);
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.4: starting a calculation inside an archive listing is a no-op -
    /// no cache entry is created and no background calculation starts, even
    /// though the entry itself is a plain `Dir` row.
    #[test]
    fn start_dir_size_inside_an_archive_listing_is_a_no_op() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![dir_entry("sub")];
        panel.archive = Some(Arc::new(crate::archive::ArchiveIndex::from_members(
            PathBuf::from("archive.zip"),
            crate::archive::ArchiveFormat::Zip,
            Vec::new(),
        )));

        panel.start_dir_size("sub", false);

        assert_eq!(panel.dir_size("sub"), None);
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.4: starting a calculation inside a remote (SFTP/SCP/FTPS) listing
    /// is a no-op, same as inside an archive.
    #[test]
    fn start_dir_size_inside_a_remote_listing_is_a_no_op() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![dir_entry("sub")];
        panel.remote = Some(remote_loc_fixture());

        panel.start_dir_size("sub", false);

        assert_eq!(panel.dir_size("sub"), None);
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.4 (reviewer MAJOR 3): an SMB share is opened as a plain UNC path
    /// through `std::fs`, with both `archive` and `remote` staying `None`
    /// (unlike the archive/remote cases above) - so `start_dir_size` must
    /// check `path` itself for the UNC form, or Space on an SMB share would
    /// start a real recursive walk over the network.
    #[test]
    fn start_dir_size_on_a_unc_path_panel_is_a_no_op() {
        let (_dir, mut panel) = open_empty();
        panel.path = PathBuf::from(r"\\srv\share\docs");
        panel.entries = vec![dir_entry("sub")];

        panel.start_dir_size("sub", false);

        assert_eq!(panel.dir_size("sub"), None);
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.4 (reviewer MAJOR, round 2): a locally-mounted network share
    /// (e.g. a Linux gvfs SMB mount under `/run/user/<uid>/gvfs/smb-share:
    /// ...`) has neither `archive` nor `remote` set, and its path does not
    /// start with `\\`, so none of the other checks in `start_dir_size`
    /// catch it. `PanelState` cannot consult `AppState`'s `Mounts` itself,
    /// so the caller must pass `is_network: true` for such a path; this
    /// test proves the flag alone is honored regardless of what `path`,
    /// `archive`, or `remote` otherwise look like (an ordinary local-looking
    /// path is enough to demonstrate it).
    #[test]
    fn start_dir_size_with_is_network_true_is_a_no_op() {
        let (_dir, mut panel) = open_empty();
        panel.entries = vec![dir_entry("sub")];

        panel.start_dir_size("sub", true);

        assert_eq!(panel.dir_size("sub"), None);
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// Reviewer MAJOR 2: `fs::listing::read_dir` lists a junction/directory
    /// symlink AS kind `Dir` (it shows the target's kind, same as any other
    /// row) - so Space on an ordinary junction starts a walk that, by design
    /// (F52.3: symlinks/junctions are never followed), sends nothing. Before
    /// the fix this left the row stuck on `Calculating` forever, because
    /// `poll_dir_sizes` could not tell "still running" apart from
    /// "disconnected, nothing will ever arrive". This must settle cleanly
    /// back to `<DIR>` (`dir_size` returns `None`) instead.
    #[cfg(windows)]
    #[test]
    fn start_dir_size_on_a_junction_settles_to_none_not_stuck_calculating() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let target = base.join("target");
        std::fs::create_dir_all(&target).expect("create_dir_all");
        std::fs::write(target.join("inside.txt"), b"irrelevant").expect("write");

        let root = base.join("root");
        std::fs::create_dir_all(&root).expect("create_dir_all");
        let link = root.join("link_to_target");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let mut panel = PanelState::open(root).expect("open");
        // Sanity: the junction is listed as an ordinary `Dir` row, exactly
        // the case F52.4 expects Space to work on without knowing it is a
        // junction at all.
        let entry = panel
            .entries
            .iter()
            .find(|e| e.name == "link_to_target")
            .expect("junction entry listed");
        assert_eq!(entry.kind, EntryKind::Dir);

        panel.start_dir_size("link_to_target", false);
        assert_eq!(panel.dir_size("link_to_target"), Some(DirSize::Calculating));
        assert!(panel.is_calculating_dir_sizes());

        let timeout = Duration::from_secs(5);
        let start = Instant::now();
        while panel.is_calculating_dir_sizes() {
            assert!(
                start.elapsed() < timeout,
                "a junction root must settle (to None), not stay \
                 Calculating forever"
            );
            panel.poll_dir_sizes();
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            panel.dir_size("link_to_target"),
            None,
            "must revert to showing <DIR>, as if never started (F52.7)"
        );
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// Q330: starting a calculation twice on the same name never restarts
    /// it - the second call is a no-op while the first is still
    /// `Calculating` (and, by the same cache rule, once it is `Done` too).
    #[test]
    fn start_dir_size_twice_on_the_same_name_does_not_restart_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).expect("create_dir_all");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        panel.start_dir_size("sub", false);
        assert_eq!(panel.dir_size_pending.len(), 1);

        panel.start_dir_size("sub", false);
        assert_eq!(
            panel.dir_size_pending.len(),
            1,
            "a second start_dir_size call while still Calculating must not \
             start a second background calculation"
        );

        let result = wait_for_dir_size_done(&mut panel, "sub", Duration::from_secs(5));
        assert_eq!(result, Some(DirSize::Done(0)));

        panel.start_dir_size("sub", false);
        assert_eq!(
            panel.dir_size("sub"),
            Some(DirSize::Done(0)),
            "starting again once Done must not restart it either"
        );
        assert!(!panel.is_calculating_dir_sizes());
    }

    /// F52.6: replacing `entries` (here via `refresh`) clears the whole
    /// cache and bumps `listing_generation`, even though the panel lands
    /// back on the very same path.
    #[test]
    fn replacing_entries_clears_the_cache_and_bumps_the_generation() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).expect("create_dir_all");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        panel.start_dir_size("sub", false);
        assert_eq!(panel.dir_size("sub"), Some(DirSize::Calculating));
        let generation_before = panel.listing_generation;

        panel.refresh().expect("refresh");

        assert_eq!(
            panel.dir_size("sub"),
            None,
            "F52.6: the cache is cleared in full when the listing is replaced"
        );
        assert!(!panel.is_calculating_dir_sizes());
        assert_ne!(
            panel.listing_generation, generation_before,
            "listing_generation must be bumped when entries is replaced"
        );
    }

    /// F52.6: a result tagged with a generation the panel has since moved
    /// past is discarded on arrival, never applied - exercised directly
    /// against `poll_dir_sizes`'s explicit generation check (rather than
    /// relying only on the handle having been dropped by the listing
    /// replacement, which already covers the common case on its own).
    ///
    /// Waits for `is_calculating_dir_sizes()` to go back to `false` (proving
    /// `poll_dir_sizes` actually drained a result off the injected handle
    /// and removed it from `dir_size_pending`) rather than a fixed sleep -
    /// a fixed sleep would also pass vacuously if the injected thread never
    /// sent anything at all, since the final assertion (`dir_size("sub") ==
    /// None`) looks the same either way. The bounded loop still fails fast,
    /// via the `assert!` inside it, if a real regression left the
    /// calculation stuck.
    #[test]
    fn a_result_tagged_with_a_stale_generation_is_never_applied() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).expect("create_dir_all");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        panel.start_dir_size("sub", false);
        let stale_generation = panel.listing_generation();

        panel.refresh().expect("refresh");
        assert_ne!(panel.listing_generation(), stale_generation);

        // Simulate a result arriving for the old generation after the
        // listing moved on, bypassing the (already-cleared) pending map so
        // the explicit generation guard in `poll_dir_sizes` is exercised
        // directly rather than relying on the handle having been dropped.
        panel.dir_size_pending.insert(
            "sub".to_string(),
            (stale_generation, dirsize::start(dir.path().join("sub"))),
        );

        let timeout = Duration::from_secs(5);
        let start = Instant::now();
        while panel.is_calculating_dir_sizes() {
            assert!(
                start.elapsed() < timeout,
                "the stale-generation result never arrived/was never drained \
                 within {timeout:?}"
            );
            panel.poll_dir_sizes();
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            panel.dir_size("sub"),
            None,
            "a Done result tagged with a stale generation must never be \
             applied to the cache"
        );
    }
}
