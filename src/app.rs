//! `AppState`: the egui-free application state (two panels, which one is
//! active, and the current modal dialog, if any) plus `dispatch`, which
//! turns a [`Command`] into the corresponding change (F1.8-F1.10, F1.12).
//!
//! This module intentionally has no `egui` dependency, so it can be
//! unit-tested without a window (DESIGN.md section 5, T6). `jobs: JobQueue`
//! and the `Dialog::Transfer`/`Dialog::ConfirmDelete` variants are added in
//! later tasks once `ops/mod.rs::OpKind` (T13) and `jobs.rs::JobQueue` (T12)
//! exist; until then `Command::MkDir`/`Copy`/`Move`/`Delete` are no-op stubs
//! in `dispatch`.

use std::path::PathBuf;

use crate::command::Command;
use crate::panel::PanelState;

/// Which panel is active. The active panel receives navigation/marking
/// commands and draws the cursor (F1.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// A modal, in-app dialog. Only `MkDir` and `Error` are constructible as of
/// T6; `Transfer` (F3/F4) and `ConfirmDelete` (F5) are added in T10/T11+
/// alongside `ops::OpKind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    MkDir { text: String, error: Option<String> },
    Error { message: String },
}

/// The whole application's state: both panels, which one is active, and the
/// current dialog (at most one at a time - all dialogs in this app are
/// modal).
pub struct AppState {
    pub left: PanelState,
    pub right: PanelState,
    pub active: Side,
    pub dialog: Option<Dialog>,
    pub page_rows: usize,
}

/// A reasonable default page size for PageUp/PageDown before `ui/panel_view.rs`
/// (T7) measures the real visible row count from the panel's height.
const DEFAULT_PAGE_ROWS: usize = 20;

impl AppState {
    /// Builds the initial app state from two already-opened panels (F1.1):
    /// left active, no dialog open.
    pub fn new(left: PanelState, right: PanelState) -> Self {
        Self {
            left,
            right,
            active: Side::Left,
            dialog: None,
            page_rows: DEFAULT_PAGE_ROWS,
        }
    }

    /// The currently active panel.
    pub fn active_panel(&self) -> &PanelState {
        match self.active {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    /// The currently active panel, mutably.
    pub fn active_panel_mut(&mut self) -> &mut PanelState {
        match self.active {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }

    /// Applies one command to the active panel (or, for `SwitchPanel`, to
    /// `self.active`). Ignored entirely while a dialog is open, per the
    /// "Keyboard" rule in DESIGN.md section 5 (while a dialog is open only
    /// the dialog gets input).
    pub fn dispatch(&mut self, cmd: Command) {
        if self.dialog.is_some() {
            return;
        }

        match cmd {
            Command::CursorUp => self.active_panel_mut().move_cursor(-1),
            Command::CursorDown => self.active_panel_mut().move_cursor(1),
            Command::PageUp => {
                let page = self.page_rows as isize;
                self.active_panel_mut().move_cursor(-page);
            }
            Command::PageDown => {
                let page = self.page_rows as isize;
                self.active_panel_mut().move_cursor(page);
            }
            Command::Home => self.active_panel_mut().cursor_home(),
            Command::End => self.active_panel_mut().cursor_end(),
            Command::SwitchPanel => {
                // F1.9: switching panels never touches either panel's
                // cursor, only which one is active.
                self.active = match self.active {
                    Side::Left => Side::Right,
                    Side::Right => Side::Left,
                };
            }
            Command::Enter => {
                if let Err(e) = self.active_panel_mut().enter() {
                    self.dialog = Some(Dialog::Error {
                        message: e.to_string(),
                    });
                }
            }
            Command::GoUp => {
                if let Err(e) = self.active_panel_mut().go_up() {
                    self.dialog = Some(Dialog::Error {
                        message: e.to_string(),
                    });
                }
            }
            Command::ToggleMark => self.active_panel_mut().toggle_mark(),
            Command::ToggleMarkAndDown => {
                let panel = self.active_panel_mut();
                panel.toggle_mark();
                panel.move_cursor(1);
            }
            // Wired up in later tasks: MkDir/T11, Copy/T16, Move/T18,
            // Delete/T20. No-op stubs here per the T6 task description.
            Command::MkDir | Command::Copy | Command::Move | Command::Delete => {}
        }
    }

    /// A panel `side`'s `PanelState`, mutably, regardless of which one is
    /// currently active (used by the mouse handlers below, which can act on
    /// either panel, not just the active one).
    fn panel_mut(&mut self, side: Side) -> &mut PanelState {
        match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }

    /// Plain click on row `row` of `side`'s panel (`ui/panel_view.rs`'s
    /// `PanelClick::Cursor`): moves that panel's cursor there and makes it
    /// the active panel (F1.10, Q3: "click = cursor + activate panel").
    /// Ignored while a dialog is open, like all other input.
    pub fn click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        self.active = side;
        let panel = self.panel_mut(side);
        if !panel.entries.is_empty() {
            panel.cursor = row.min(panel.entries.len() - 1);
        }
    }

    /// Ctrl+click on row `row` of `side`'s panel (`PanelClick::CtrlMark`):
    /// toggles that row's mark without moving the cursor or changing which
    /// panel is active (F1.12, Q3).
    pub fn ctrl_click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        self.panel_mut(side).toggle_mark_at(row);
    }

    /// Double-click on row `row` of `side`'s panel (`PanelClick::Open`): acts
    /// like Enter (F1.10, Q3). First applies the same cursor-move +
    /// activate as a plain click (a double-click's first click already did
    /// this in practice, but this keeps the two panels' state consistent
    /// even if a caller ever invokes this directly), then opens the row the
    /// same way keyboard Enter does, including F1.11 error handling.
    pub fn double_click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        self.click_row(side, row);
        if let Err(e) = self.active_panel_mut().enter() {
            self.dialog = Some(Dialog::Error {
                message: e.to_string(),
            });
        }
    }

    /// Drive-combo selection on `side`'s panel (F1.15, `ui/panel_view.rs`'s
    /// `PanelOutput::drive_selected`): activates that panel (like a row
    /// click, Q3) and navigates it to `root` via `PanelState::change_dir`,
    /// the same method regular directory navigation (`enter`/`go_up`)
    /// already uses. A failed navigation (for example, a removable drive
    /// that was ejected between listing the combo and picking it) shows
    /// `Dialog::Error`, consistent with how `dispatch`'s `Enter`/`GoUp` and
    /// `double_click_row` already report F1.11 errors. Ignored while a
    /// dialog is open, like all other mouse input (`click_row`,
    /// `ctrl_click_row`, `double_click_row`).
    pub fn select_drive(&mut self, side: Side, root: PathBuf) {
        if self.dialog.is_some() {
            return;
        }
        self.active = side;
        let panel = self.panel_mut(side);
        if let Err(e) = panel.change_dir(root) {
            self.dialog = Some(Dialog::Error {
                message: e.to_string(),
            });
        }
    }

    /// OK / Yes on the current dialog. A no-op if none is open. For
    /// `Dialog::MkDir`, this mirrors F2.4 ("empty or whitespace-only name
    /// leaves OK disabled, and Enter does nothing"): confirming does
    /// nothing at all while [`mkdir_ok_enabled`] says no, so the dialog
    /// stays open with whatever the user typed. When the name *is* usable,
    /// T10 only closes the dialog - actually creating the directory
    /// (calling `ops::mkdir::create_directory`, refreshing the panels,
    /// F2.2/F2.5-F2.7) is T11's job.
    pub fn confirm_dialog(&mut self) {
        match &self.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                if mkdir_ok_enabled(text) {
                    self.dialog = None;
                }
            }
            Some(Dialog::Error { .. }) => self.dialog = None,
            None => {}
        }
    }

    /// Cancel / No / Esc on the current dialog. A no-op if none is open.
    /// Unlike `confirm_dialog`, this always closes whatever dialog is open
    /// (F2.3: "Esc or Cancel closes the dialog without touching the file
    /// system") and never has side effects.
    pub fn cancel_dialog(&mut self) {
        self.dialog = None;
    }
}

/// Whether `Dialog::MkDir`'s OK button/Enter should be active for the
/// current text field contents (F2.4): anything other than empty or
/// whitespace-only. A free function (rather than a method on `Dialog`) so
/// both `AppState::confirm_dialog` (Enter/OK doing nothing) and
/// `ui/dialogs.rs` (greying out the OK button) share the exact same rule
/// without `ui/dialogs.rs` needing an `egui`-free `Dialog::MkDir` variant
/// binding of its own.
pub fn mkdir_ok_enabled(text: &str) -> bool {
    !text.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mkdir_ok_enabled_examples() {
        assert!(!mkdir_ok_enabled(""));
        assert!(!mkdir_ok_enabled("   "));
        assert!(!mkdir_ok_enabled("\t\n"));
        assert!(mkdir_ok_enabled("newdir"));
        assert!(mkdir_ok_enabled("  newdir  "));
    }
}
