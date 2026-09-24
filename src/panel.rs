//! `PanelState`: one panel's current directory, listing, cursor and marks,
//! plus the navigation (F1.8, F1.10, F1.11, F1.16) and marking (F1.12-F1.14)
//! operations that change them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::format::PanelSummary;
use crate::fs::{read_dir, Entry, EntryKind, ListError};

/// One panel's directory, listing, cursor and marks.
pub struct PanelState {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    /// Marked item names, stored by name (not index) since indices shift on
    /// refresh/resort.
    marked: BTreeSet<String>,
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
        })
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
        let Some(entry) = self.entries.get(self.cursor) else {
            return Ok(());
        };
        match entry.kind {
            EntryKind::Parent => self.go_up(),
            EntryKind::Dir => {
                let target = self.path.join(&entry.name);
                self.change_dir(target)
            }
            EntryKind::File => Ok(()),
        }
    }

    /// Goes to the parent directory, with the cursor landing on the
    /// directory just left (F1.10). A no-op at a drive root, which has no
    /// parent (F1.3).
    pub fn go_up(&mut self) -> Result<(), ListError> {
        // No parent at a drive root, which is what makes this a no-op there (F1.3).
        let Some(parent) = self.path.parent().map(Path::to_path_buf) else {
            return Ok(());
        };
        let left_name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());

        self.change_dir(parent)?;

        if let Some(name) = left_name {
            // `self.path`'s casing can differ from the on-disk name (e.g. a
            // path built with different case than the real directory entry),
            // in which case an exact-case match finds nothing; fall back to
            // a case-insensitive lookup.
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
        Ok(())
    }

    /// Navigates directly to `path` (used by `enter`/`go_up`, and later by
    /// T8's drive selector). On success the cursor goes to row 0 and marks
    /// are cleared, like `open`. On failure (F1.11) `self` is left
    /// untouched and the error is returned to the caller.
    pub fn change_dir(&mut self, path: PathBuf) -> Result<(), ListError> {
        let entries = read_dir(&path)?;
        self.path = path;
        self.entries = entries;
        self.cursor = 0;
        self.marked.clear();
        Ok(())
    }

    /// Re-reads the current directory (F1.16). The cursor stays on the same
    /// name if it still exists, otherwise on the same index clamped to the
    /// new list's length. Marks on names that no longer exist are dropped;
    /// marks on names that are still present survive (unlike `change_dir`,
    /// which clears all marks because it moves to a different directory). On
    /// failure (F1.11) `self` is left untouched.
    pub fn refresh(&mut self) -> Result<(), ListError> {
        let entries = read_dir(&self.path)?;
        let old_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        let old_cursor = self.cursor;

        self.entries = entries;
        self.cursor = old_name
            .and_then(|name| self.entries.iter().position(|e| e.name == name))
            .unwrap_or_else(|| old_cursor.min(self.entries.len().saturating_sub(1)));

        let existing: BTreeSet<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        self.marked.retain(|name| existing.contains(name.as_str()));
        Ok(())
    }

    /// Moves the cursor to the row named `name`, if present (used after
    /// mkdir, and by `go_up`). No-op if `name` is not in the current
    /// listing.
    pub fn focus_name(&mut self, name: &str) {
        if let Some(idx) = self.entries.iter().position(|e| e.name == name) {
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

    /// Operation targets (F1.13): every marked item's full path if the panel
    /// has at least one mark, otherwise the cursor item, unless the cursor is
    /// on `..` or the panel is empty, in which case there is no target.
    pub fn targets(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            return self
                .entries
                .iter()
                .filter(|e| self.marked.contains(&e.name))
                .map(|e| self.path.join(&e.name))
                .collect();
        }
        match self.entries.get(self.cursor) {
            Some(entry) if entry.kind != EntryKind::Parent => vec![self.path.join(&entry.name)],
            _ => Vec::new(),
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
