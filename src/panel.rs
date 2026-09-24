//! `PanelState`: one panel's current directory, listing and cursor, plus the
//! navigation operations that change them (F1.8, F1.10, F1.11, F1.16).
//!
//! Marking (`toggle_mark`, `is_marked`, `targets`, `summary`) is added in T5;
//! the `marked` field exists now only because it is part of the struct's
//! shape from `docs/DESIGN.md` section 5, and is left empty by every method
//! in this file.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::fs::{read_dir, Entry, EntryKind, ListError};

/// One panel's directory, listing and cursor.
pub struct PanelState {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    /// Marked item names (T5). Always empty until T5 implements marking.
    #[allow(dead_code)]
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
    /// new list's length. On failure (F1.11) `self` is left untouched.
    pub fn refresh(&mut self) -> Result<(), ListError> {
        let entries = read_dir(&self.path)?;
        let old_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        let old_cursor = self.cursor;

        self.entries = entries;
        self.cursor = old_name
            .and_then(|name| self.entries.iter().position(|e| e.name == name))
            .unwrap_or_else(|| old_cursor.min(self.entries.len().saturating_sub(1)));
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
}
