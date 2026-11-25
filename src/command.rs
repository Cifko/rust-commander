//! `Command`: the egui-free set of actions the keyboard (`ui/keys.rs`) can
//! produce and `AppState::dispatch` (`app.rs`) can act on. Kept separate from
//! `egui` types so both the mapping and the dispatch logic are unit-testable
//! without a window (DESIGN.md section 5, T6).

use crate::app::Side;
use crate::fs::SortColumn;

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
    /// F22.1/F22.2, F36.1 (T131): F3 opens the cursor's file - in the
    /// built-in viewer (F3, a new OS window, read-only, Text/Hex) when the
    /// `Viewer` setting is empty, or in that `Viewer` program otherwise
    /// (F22.4/F22.8). `ui/keys.rs::map_key` maps plain F3 to this from T64
    /// onward. Marks are ignored (Q77).
    View,
    /// F22.1/F22.2: F4 opens the cursor's file in the editor (the `Editor`
    /// setting, or its Windows file association when that is empty). Maps
    /// plain F4 from T64 onward, like `View`.
    Edit,
    /// F24.1: Ctrl+D, toggles the bookmark popup on the active panel - open
    /// (highlighting the bookmark for the panel's current folder, or 0) if
    /// none is open, or closes the popup if one is already open.
    /// `ui/keys.rs::map_key`/`map_command_line_key` map Ctrl+D to this from
    /// T77 onward, next to the F20 drive-menu keys this command is
    /// explicitly modeled on (5.10).
    BookmarkMenu,
    /// F24.3: Up/Down/Home/End move the highlight in the open bookmark
    /// popup, clamped to the list with no wrap-around (an empty list leaves
    /// `highlighted` untouched). Ignored while no popup is open.
    BookmarkUp,
    BookmarkDown,
    BookmarkHome,
    BookmarkEnd,
    /// F24.4: Enter (or a click on a row, T78) goes to the highlighted
    /// bookmark (`AppState::jump_to_bookmark`), closing the popup. With no
    /// bookmarks it does nothing and the popup stays open. Ignored while no
    /// popup is open.
    BookmarkJump,
    /// F24.3/F24.8: Esc closes the open bookmark popup with no other
    /// change (`AppState::close_bookmark_menu`). Ignored while no popup is
    /// open.
    BookmarkClose,
    /// F24.5: Insert adds the panel's current folder to the bookmark list
    /// (appended and highlighted, then saved), unless it is already
    /// bookmarked, in which case the existing entry is highlighted instead
    /// and nothing is saved. Ignored while no popup is open.
    BookmarkAdd,
    /// F24.6: Delete removes the highlighted bookmark at once (no
    /// confirmation, Q107), then saves. With no bookmarks it does nothing.
    /// Ignored while no popup is open.
    BookmarkRemove,
    /// F24.6: Ctrl+Up/Ctrl+Down swap the highlighted bookmark with its
    /// neighbour above/below (doing nothing at that edge), then save.
    /// Ignored while no popup is open.
    BookmarkMoveUp,
    BookmarkMoveDown,
    /// F41.17 (Q230, task T208): Ctrl+P toggles a saved password for the
    /// highlighted remote bookmark, keyed by its scheme, user, host and
    /// port (never the bookmark text) and using the session credentials
    /// already authenticated for that server - never a new prompt.
    /// `AppState::toggle_bookmark_password` sets the popup's own error line
    /// (shared with F24.7's save-error line) to one of F41.17/F41.22's exact
    /// texts on anything but a plain success. Ignored while no popup is
    /// open. `ui/keys.rs::map_bookmark_menu_key` maps Ctrl+P to this.
    BookmarkTogglePassword,
    /// F28.2: Ctrl+F3/F4/F5/F6 sort the active panel by Name/Ext/Date/Size.
    /// The key of the column the panel is already sorted by reverses the
    /// direction; the key of another column switches to that column,
    /// ascending (`SortOrder::toggled`). `ui/keys.rs::map_key`/
    /// `map_command_line_key` map these from T98 onward; nothing else
    /// produces it yet.
    SortBy(SortColumn),
    /// F30.3: Ctrl+Up/Ctrl+Down while the history popup is closed. Opens it
    /// (`AppState::history_menu`), filtered by the command line's current
    /// text (F30.5), with the newest matching entry highlighted. Dispatch
    /// ignores it while the popup is already open - but `ui/keys.rs::map_key`/
    /// `map_command_line_key` map Ctrl+Up/Ctrl+Down to this command either
    /// way. While the popup is open, `ui/mod.rs`'s keyboard routing sends
    /// Up/Down/Enter/Esc through `map_history_menu_key` instead of reaching
    /// this command via `map_key`/`map_command_line_key` (T102).
    HistoryMenu,
    /// F30.6: Up/Ctrl+Up and Down/Ctrl+Down while the history popup is open
    /// move the highlight to the previous/next entry of
    /// `AppState::history_matches()` (the row above/below), stopping at the
    /// oldest/newest entry (no wrap-around). Ignored while no popup is open.
    HistoryOlder,
    HistoryNewer,
    /// F30.7: Enter while the history popup is open (or a click on a row,
    /// T102) chooses the highlighted entry (`AppState::choose_history`),
    /// closing the popup and putting the entry's text into the command
    /// line. With nothing highlighted, does nothing and the popup stays
    /// open. Ignored while no popup is open.
    HistoryChoose,
    /// F30.6/F30.8: Esc closes the open history popup
    /// (`AppState::close_history_menu`) with no other change. Ignored while
    /// no popup is open.
    HistoryClose,
    /// F34: Ctrl+Shift+Enter copies the full path of the active panel's
    /// cursor entry to the OS clipboard - the cursor row regardless of
    /// marks. `ui/keys.rs::map_key` maps Ctrl+Shift+Enter to this from T126
    /// onward; nothing else produces it yet. `AppState::dispatch` resolves
    /// the path (joining the entry's name for `Dir`/`File`, the resolved
    /// parent for `Parent`, or the panel's own path for `Parent` at a root or
    /// an empty panel) and stores its `Display`-formatted text in
    /// `pending_clipboard_text`, drained by `ui/mod.rs` into
    /// `egui::Context::copy_text`.
    CopyCurrentPath,
    /// F35: Ctrl+ArrowLeft/Ctrl+ArrowRight sync one panel's path to the
    /// other. The `Side` is the *destination* panel - the one whose path
    /// changes - so `ui/keys.rs::map_key` maps Ctrl+ArrowLeft to
    /// `SyncPanelPath(Side::Left)` and Ctrl+ArrowRight to
    /// `SyncPanelPath(Side::Right)` from T127 onward; nothing else produces
    /// it yet. `AppState::dispatch` copies the *source* (the opposite side's)
    /// current path into `dest` - unless the source is also the active
    /// panel, in which case its cursor's directory (via `PanelState::
    /// plan_enter`, including the resolved parent for `..`) is used instead,
    /// falling back to the source's own path when `plan_enter` gives `None`
    /// (a file, an empty panel, or `..` at a root). `self.active` is left
    /// untouched either way. A navigation failure shows `Dialog::Error` and
    /// leaves `dest`'s panel untouched, exactly like `navigate_plan`. When
    /// the source is a share-list panel (F23.14, `share_list_server`),
    /// `plan_enter`/`navigate` are bypassed entirely: an active source with
    /// its cursor on a share row goes through `open_unc` (the same path
    /// `enter_row` uses to enter a share), and every other case goes through
    /// `open_server`, mirroring the source's own share-list state on `dest`.
    SyncPanelPath(Side),
    /// F37.1/F43.1: Shift+F2 (exact Shift) opens a new compare window (F37)
    /// on the active panel's first two marked files, or else (0 or 1 marked,
    /// Q245) the left panel's cursor file and the right panel's cursor
    /// file, with the left panel's file always in the left pane, whichever
    /// panel is active (Q180). Marks are otherwise ignored, like `View`/
    /// `Edit`. `ui/keys.rs::map_key` maps Shift+F2 to this from T155
    /// onward; `map_command_line_key` does not map it (Q179), so the
    /// command line keeps the key while it has focus. Not added to
    /// `is_blocked_in_share_list`: `AppState::open_compare` has its own
    /// F37.2 share-list check, covering *both* panels rather than only the
    /// active one (Q180), for cursor mode; marked mode never reads the
    /// inactive panel (F43.1).
    Compare,
    /// F44.1: plain F1 (exact `Modifiers::NONE`) opens the (non-modal)
    /// Keyboard shortcuts window (`AppState::key_help_window`), or - if it is
    /// already open - brings it to the front (`AppState::
    /// key_help_focus_request`), mirroring `Command::OpenSettings`'s own
    /// "already open -> focus request" shape (F10.3). `ui/keys.rs::map_key`/
    /// `map_command_line_key` map plain F1 to this from T217 onward; the
    /// viewer, compare, Settings and Queue windows (T220) call
    /// `AppState::open_key_help` directly instead of going through a
    /// `Command` (5.23 "Dispatch (F44)").
    ShowKeyHelp,
    /// F45.1: Alt+F5 packs the active panel's targets (F1.13) into a new
    /// `.zip` file in the other panel's folder. `ui/keys.rs::map_key` maps
    /// Alt+F5 to this from T236 onward - this task (T235) only adds the
    /// variant and `AppState::dispatch`'s arm; nothing produces it yet, so
    /// no user-reachable path opens `Dialog::Pack`'s still-unrendered
    /// `ui/dialogs.rs::show` arm before then. `AppState::dispatch` opens the
    /// (modal) Pack dialog (`Dialog::Pack`, F45.3) after F45.2's refusals,
    /// or shows one of F45.2's Error messages, or does nothing at all for
    /// an empty target set, exactly as F5/F6 do for `Command::Copy`/
    /// `Command::Move`.
    Pack,
    /// F49.1: Num+ (exact `Modifiers::NONE`, the keypad key only, Q286).
    /// `ui/keys.rs::map_key` maps it from T250 onward. `AppState::dispatch`
    /// opens `Dialog::MarkGroup { mark: true, .. }` (the `Mark files`
    /// dialog, F49.3) prefilled with `last_group_mask` (F49.7), after
    /// F49.2's share-list refusal.
    MarkGroup,
    /// F49.1: Num- (Q286's keypad-or-US-main-row key). The same as
    /// `MarkGroup`, but opens `Dialog::MarkGroup { mark: false, .. }` (the
    /// `Unmark files` dialog).
    UnmarkGroup,
    /// F50.1: Alt+F7 (exact `Modifiers::ALT`) opens the (non-modal) Find
    /// Files window (`AppState::find`), or - if it is already open - brings
    /// it to the front (`AppState::find_focus_request`) and changes nothing
    /// else in it (Q290), mirroring `Command::OpenSettings`'s own "already
    /// open -> focus request" shape (F10.3). Works in every panel kind,
    /// including archive, remote and share-list panels (F50.1) - not added
    /// to `is_blocked_in_share_list`/`is_blocked_in_archive`, since what can
    /// actually be searched is only ever checked on Start (F50.5), not on
    /// opening the window. `ui/keys.rs::map_key`/`map_command_line_key` map
    /// Alt+F7 to this from T256 onward; the command line keeps its text
    /// either way (Q306).
    FindFiles,
    /// F51.4: the Connecting view's `Cancel` button, or Esc while the active
    /// panel shows the view (`ui/keys.rs`, F51.8). Calls
    /// `AppState::cancel_connect(active)` - a no-op when that panel has no
    /// request showing the view. `ui/keys.rs::map_key` maps this from T270
    /// onward; this task (T269) only adds the variant and `AppState::
    /// dispatch`'s arm.
    CancelConnect,
}

impl Command {
    /// F51.8 (Q322): whether this command only ever reads/changes the
    /// active panel's listing, cursor or marks - exactly the set that must
    /// do nothing while that panel shows the Connecting view (F51.1), since
    /// the listing underneath is not what the user currently sees. Every
    /// other command (navigation that replaces the pending request, Tab,
    /// the global commands, and - deliberately - `CancelConnect` itself)
    /// stays live; `AppState::dispatch`/`context_click` are the only two
    /// callers (5.28 "The `Command` guard").
    ///
    /// This `match` has **no `_` arm on purpose**: a new `Command` variant
    /// that is not explicitly classified here fails to compile, rather than
    /// silently defaulting to either answer.
    pub fn reads_listing(&self) -> bool {
        match self {
            // Cursor and page moves, Home/End.
            Command::CursorUp
            | Command::CursorDown
            | Command::PageUp
            | Command::PageDown
            | Command::Home
            | Command::End => true,
            // Marking: Insert/Space, Shift sweeps, Num+/Num-.
            Command::ToggleMark
            | Command::ToggleMarkAndDown
            | Command::SelectUp
            | Command::SelectDown
            | Command::SelectPageUp
            | Command::SelectPageDown
            | Command::MarkGroup
            | Command::UnmarkGroup => true,
            // Quick search.
            Command::QuickSearchType(_)
            | Command::QuickSearchBackspace
            | Command::QuickSearchNext
            | Command::QuickSearchPrev
            | Command::QuickSearchClose => true,
            // Enter/Ctrl+PageDown (both map to this one variant).
            Command::Enter => true,
            // F3/F4/F5/F6/F8/Alt+F5.
            Command::View
            | Command::Edit
            | Command::Copy
            | Command::Move
            | Command::Delete
            | Command::Pack => true,
            // Shift+F2.
            Command::Compare => true,
            // Everything else: navigation that replaces the pending request
            // (`GoUp`/`GoRoot`), Tab, the global commands, and every other
            // command F51.8 does not list - including `CancelConnect`
            // itself, which must stay live precisely while the guard would
            // otherwise apply.
            Command::SwitchPanel
            | Command::GoUp
            | Command::GoRoot
            | Command::MkDir
            | Command::OpenSettings
            | Command::DriveMenu(_)
            | Command::DriveMenuUp
            | Command::DriveMenuDown
            | Command::DriveMenuHome
            | Command::DriveMenuEnd
            | Command::DriveMenuChoose
            | Command::DriveMenuClose
            | Command::DriveMenuLetter(_)
            | Command::BookmarkMenu
            | Command::BookmarkUp
            | Command::BookmarkDown
            | Command::BookmarkHome
            | Command::BookmarkEnd
            | Command::BookmarkJump
            | Command::BookmarkClose
            | Command::BookmarkAdd
            | Command::BookmarkRemove
            | Command::BookmarkMoveUp
            | Command::BookmarkMoveDown
            | Command::BookmarkTogglePassword
            | Command::SortBy(_)
            | Command::HistoryMenu
            | Command::HistoryOlder
            | Command::HistoryNewer
            | Command::HistoryChoose
            | Command::HistoryClose
            | Command::CopyCurrentPath
            | Command::SyncPanelPath(_)
            | Command::ShowKeyHelp
            | Command::FindFiles
            | Command::CancelConnect => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::SortColumn;

    /// T269's own sanity check for `reads_listing` (5.28 "The `Command`
    /// guard"): calls it for one sample of every `Command` variant and
    /// checks nothing panics. The actual exhaustiveness guarantee is the
    /// `match` itself, which has no `_` arm - a new variant left
    /// unclassified fails to *compile*, not just this test, and this list
    /// must then be extended too so the new variant is still exercised here.
    #[test]
    fn reads_listing_handles_every_command_variant() {
        let samples = [
            Command::CursorUp,
            Command::CursorDown,
            Command::PageUp,
            Command::PageDown,
            Command::Home,
            Command::End,
            Command::SwitchPanel,
            Command::Enter,
            Command::GoUp,
            Command::GoRoot,
            Command::ToggleMark,
            Command::ToggleMarkAndDown,
            Command::MkDir,
            Command::Copy,
            Command::Move,
            Command::Delete,
            Command::OpenSettings,
            Command::SelectUp,
            Command::SelectDown,
            Command::SelectPageUp,
            Command::SelectPageDown,
            Command::QuickSearchType('a'),
            Command::QuickSearchBackspace,
            Command::QuickSearchNext,
            Command::QuickSearchPrev,
            Command::QuickSearchClose,
            Command::DriveMenu(Side::Left),
            Command::DriveMenuUp,
            Command::DriveMenuDown,
            Command::DriveMenuHome,
            Command::DriveMenuEnd,
            Command::DriveMenuChoose,
            Command::DriveMenuClose,
            Command::DriveMenuLetter('A'),
            Command::View,
            Command::Edit,
            Command::BookmarkMenu,
            Command::BookmarkUp,
            Command::BookmarkDown,
            Command::BookmarkHome,
            Command::BookmarkEnd,
            Command::BookmarkJump,
            Command::BookmarkClose,
            Command::BookmarkAdd,
            Command::BookmarkRemove,
            Command::BookmarkMoveUp,
            Command::BookmarkMoveDown,
            Command::BookmarkTogglePassword,
            Command::SortBy(SortColumn::Name),
            Command::HistoryMenu,
            Command::HistoryOlder,
            Command::HistoryNewer,
            Command::HistoryChoose,
            Command::HistoryClose,
            Command::CopyCurrentPath,
            Command::SyncPanelPath(Side::Left),
            Command::Compare,
            Command::ShowKeyHelp,
            Command::Pack,
            Command::MarkGroup,
            Command::UnmarkGroup,
            Command::FindFiles,
            Command::CancelConnect,
        ];
        for cmd in samples {
            // Just must not panic - see the doc comment above.
            let _ = cmd.reads_listing();
        }

        // F51.8's inert set must come back `true`; everything that stays
        // live while the guard applies must come back `false` - a wrong
        // classification here would otherwise still pass the loop above.
        for cmd in [
            Command::CancelConnect,
            Command::SwitchPanel,
            Command::GoUp,
            Command::GoRoot,
            Command::FindFiles,
            Command::ShowKeyHelp,
        ] {
            assert!(!cmd.reads_listing(), "{cmd:?} must stay live");
        }
        for cmd in [
            Command::CursorDown,
            Command::ToggleMark,
            Command::QuickSearchType('a'),
            Command::Enter,
            Command::Delete,
            Command::Compare,
            Command::Pack,
        ] {
            assert!(cmd.reads_listing(), "{cmd:?} must be inert");
        }
    }
}
