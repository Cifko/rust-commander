//! `Command`: the egui-free set of actions the keyboard (`ui/keys.rs`) can
//! produce and `AppState::dispatch` (`app.rs`) can act on. Kept separate from
//! `egui` types so both the mapping and the dispatch logic are unit-testable
//! without a window (DESIGN.md section 5, T6).

use crate::app::Side;

/// One user action, independent of how it was triggered (currently only the
/// keyboard, per `ui/keys.rs::map_key`; mouse input is wired in T7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    CursorUp,
    CursorDown,
    PageUp,
    PageDown,
    Home,
    End,
    SwitchPanel,
    Enter,
    GoUp,
    /// F11.6: Ctrl+\. Goes to the root of the active panel's drive, exactly
    /// as `cd \` does (F12.6, F12.7): a no-op at a drive root, `GoUp`'s
    /// "cursor on the directory just left" landing when the root is the
    /// parent, otherwise `PanelState::change_dir`'s cursor-on-row-0 landing.
    /// `ui/keys.rs::map_key` maps Ctrl+\ to this from T33 onward.
    GoRoot,
    ToggleMark,
    ToggleMarkAndDown,
    MkDir,
    Copy,
    Move,
    Delete,
    /// F6.1/F10.1/F10.3: opens the (non-modal) Settings window
    /// (`AppState::settings_window`) with a draft copy of the current
    /// settings, or - if it is already open - brings it to the front
    /// (`AppState::settings_focus_request`) and keeps its draft. `ui/keys.rs::
    /// map_key` maps Ctrl+, to this from T23 onward; nothing else produces
    /// it yet.
    OpenSettings,
    /// F7: Shift+Up/Down/PageUp/PageDown. `ui/keys.rs::map_key` maps these
    /// from T24 onward. `AppState::dispatch` applies each one to the active
    /// panel's `PanelState::mark_and_move` with the same delta its
    /// non-Shift counterpart (`CursorUp`/`CursorDown`/`PageUp`/`PageDown`)
    /// uses, and the sweep's mark state `s` (F7.4) fixed by
    /// `AppState`'s own sweep state, not carried on the command itself.
    SelectUp,
    SelectDown,
    SelectPageUp,
    SelectPageDown,
    /// F8.1/F8.2: adds one typed character to the active panel's quick
    /// search, opening it first (with `c` as the whole query) if none is
    /// currently open. `ui/keys.rs`/`ui/mod.rs::handle_keyboard` produce this
    /// from T27 onward, for every character typed while Alt is held (or,
    /// with the search already open, any character at all - F8.2).
    QuickSearchType(char),
    /// F8.8: removes the last character of the query and searches again. A
    /// no-op when the query is already empty (the search stays open and the
    /// panel never falls through to `GoUp`, even though Backspace/`GoUp`
    /// share a physical key).
    QuickSearchBackspace,
    /// F8.7: while the search is open, moves to the next/previous match
    /// (the cursor row itself is skipped, and the search wraps).
    QuickSearchNext,
    QuickSearchPrev,
    /// F8.9: Esc closes the search. The cursor stays wherever the search
    /// left it, and marks are untouched.
    QuickSearchClose,
    /// F20.1: Alt+F1 = `Left`, Alt+F2 = `Right`. Opens that panel's drive
    /// menu, closes it if it is already open on that panel, or moves it to
    /// that panel. `ui/keys.rs::map_key` maps these from T60 onward.
    DriveMenu(Side),
    /// F20.3: Up/Down/Home/End move the highlight in the open drive menu.
    /// Ignored while no menu is open.
    DriveMenuUp,
    DriveMenuDown,
    DriveMenuHome,
    DriveMenuEnd,
    /// F20.3/F20.4: Enter chooses the highlighted entry of the open drive menu.
    DriveMenuChoose,
    /// F20.3: Esc closes the open drive menu and changes nothing else.
    DriveMenuClose,
    /// F20.3: a plain letter `A`-`Z` chooses the drive with that letter, if
    /// the open menu lists it (case-insensitive). Ignored otherwise.
    DriveMenuLetter(char),
    /// F22.1/F22.2: F3 opens the cursor's file in the viewer (the `Viewer`
    /// setting, or its Windows file association when that is empty).
    /// `ui/keys.rs::map_key` maps plain F3 to this from T64 onward. Marks are
    /// ignored (Q77).
    View,
    /// F22.1/F22.2: F4 opens the cursor's file in the editor (the `Editor`
    /// setting, or its Windows file association when that is empty). Maps
    /// plain F4 from T64 onward, like `View`.
    Edit,
}
