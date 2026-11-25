//! `map_key`: the keyboard scheme (Q2, extended by F6.1/Q20 and F11/Q53) as
//! a pure function from an `egui` key event to a [`Command`], with no
//! dependency on an open window or any other egui context. `ui/mod.rs` (T7,
//! extended by T23) is responsible for consuming these keys from
//! `egui::InputState` before building widgets, per the "Keyboard" rule in
//! DESIGN.md section 5, now passing the *real* modifiers through instead of
//! forcing `Modifiers::NONE` (T23).
//!
//! Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
//! coverage test fails otherwise.

use egui::{Key, Modifiers};

use crate::app::Side;
use crate::command::Command;
use crate::compare::CompareAction;
use crate::fs::SortColumn;
use crate::viewer::ViewerAction;

/// Maps one key press to a [`Command`], or `None` if the key has no meaning
/// in the app for the given `mods`. Per DESIGN.md section 5.1's updated
/// signature comment: `Modifiers::NONE` keeps every mapping below unchanged
/// (Q2); **Alt (only) + F1/F2** opens the left/right drive menu (F20.1);
/// **Alt (only) + F5** packs the active panel's targets into a zip file in
/// the other panel (F45.1, T236); **Alt (only) + F7** opens the Find Files
/// window (F50.1, T256; every other Alt key maps to `None`);
/// **Ctrl (only) +
/// Comma** opens Settings (F6.1, Q20); **Ctrl (only) +
/// PageUp/PageDown/\\** goes to the parent, opens the cursor's directory and
/// goes to the drive root respectively (F11, Q53); **Ctrl (only) + D** opens
/// or closes the bookmark popup on the active panel (F24.1, T77); **Ctrl
/// (only) + F3/F4/F5/F6** sorts the active panel by Name/Ext/Date/Size
/// (F28.2, T98); **Ctrl (only) + Up/Down** opens the history popup (F30.3,
/// T101); **Ctrl (only) + Left/Right** syncs one panel's path to the other
/// (F35, T127); **Shift (only)** together with ArrowUp/ArrowDown/PageUp/
/// PageDown marks and moves (F7, T24), and with F2 opens a compare window
/// on the active panel's first two marked files, or else the two panels'
/// cursor files (F37.1, T155; changed by F43, T216); plain F3/F4 view and
/// edit the cursor's file (F22.1); plain F1 opens the Keyboard shortcuts
/// window (F44.1, T217, Q247); **Ctrl+Shift (only) + Enter** copies the
/// active panel's cursor entry's full path to the clipboard (F34, T126);
/// every other modifier combination (Shift+Alt, Ctrl+Alt,
/// Ctrl+Shift-with-anything-else, Ctrl+anything-else,
/// Shift+anything-but-the-four-movement-keys, ...) maps to `None` here -
/// quick search's own key handling (F8) lives in `map_search_key`/
/// `handle_keyboard`, not here.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_key(key: Key, mods: Modifiers) -> Option<Command> {
    // Alt (only): F20.1's drive menus, Alt+F1 for the left panel and Alt+F2
    // for the right, plus F45.1's Alt+F5 (T236) packing the active panel's
    // targets into a zip file in the other panel, and F50.1's Alt+F7 (T256)
    // opening the Find Files window. Every other Alt key stays unmapped
    // here (Q71; Alt+F3/Alt+F4/Alt+F6/Alt+F8 in particular), and
    // `matches_exact` keeps Shift+Alt, Ctrl+Alt (AltGr) and so on out.
    if mods.matches_exact(Modifiers::ALT) {
        return match key {
            Key::F1 => Some(Command::DriveMenu(Side::Left)),
            Key::F2 => Some(Command::DriveMenu(Side::Right)),
            Key::F5 => Some(Command::Pack),
            Key::F7 => Some(Command::FindFiles),
            _ => None,
        };
    }

    // Ctrl (only), regardless of what egui also mirrors into `command` on
    // this platform (`Modifiers::matches_exact` accounts for that) - F6.1's
    // Ctrl+, shortcut (Q20).
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::Comma => Some(Command::OpenSettings),
            // F11: Ctrl+PageUp/Ctrl+PageDown/Ctrl+\ (Q53). AltGr arrives as
            // Ctrl+Alt on Windows, so a `\` typed with AltGr (Slovak, Czech)
            // never reaches this exact-Ctrl branch (F11.4).
            Key::PageUp => Some(Command::GoUp),
            Key::PageDown => Some(Command::Enter),
            Key::Backslash => Some(Command::GoRoot),
            // F24.1: Ctrl+D (only) opens/closes the bookmark popup - a free
            // key (Q96), unlike the four above which double up on an
            // existing meaning. Shift+Ctrl+D and Ctrl+Alt+D (AltGr) fall
            // through to `None` below since this branch is exact-Ctrl only.
            Key::D => Some(Command::BookmarkMenu),
            // F28.2 (T98): Ctrl+F3-Ctrl+F6 sort the active panel by Name/
            // Ext/Date/Size respectively, toggling the direction when the
            // panel is already sorted by that column (`SortOrder::toggled`,
            // via `Command::SortBy`'s own dispatch arm). Plain F3-F6 keep
            // their view/edit/copy/move meaning below; Shift/Alt/Ctrl+Shift/
            // Ctrl+Alt (AltGr) with F3-F6 are not this exact-Ctrl branch, so
            // they still fall through to `None`.
            Key::F3 => Some(Command::SortBy(SortColumn::Name)),
            Key::F4 => Some(Command::SortBy(SortColumn::Ext)),
            Key::F5 => Some(Command::SortBy(SortColumn::Date)),
            Key::F6 => Some(Command::SortBy(SortColumn::Size)),
            // F30.3 (T101): Ctrl+Up/Ctrl+Down (only) open the history popup.
            // Plain Up/Down and Shift+Up/Down keep their own meanings below
            // (F30.3's "Shift+Ctrl and Ctrl+Alt with Up/Down do nothing
            // new").
            Key::ArrowUp => Some(Command::HistoryMenu),
            Key::ArrowDown => Some(Command::HistoryMenu),
            // F35 (T127): Ctrl+Left/Ctrl+Right (only) sync one panel's path
            // to the other - Left sets the left panel's path to match the
            // right's, Right sets the right panel's to match the left's
            // (`Command::SyncPanelPath`'s doc comment has the exact rule).
            // Both keys were previously unmapped here (only Ctrl+Up/Down had
            // a meaning, F30.3).
            Key::ArrowLeft => Some(Command::SyncPanelPath(Side::Left)),
            Key::ArrowRight => Some(Command::SyncPanelPath(Side::Right)),
            _ => None,
        };
    }

    // Shift (only): F7's Select* commands (Shift+Home/End are deliberately
    // not mapped anywhere, F7.7/Q24 - unlike Shift+click, which F48 maps
    // through `click_outcome`/`AppState::shift_click_row`, not through this
    // keyboard function), plus F37.1's Shift+F2 (T155, Q179) - checked
    // against this same branch at HEAD per Q179's own note: only ArrowUp/
    // ArrowDown/PageUp/PageDown were mapped here before, so F2 was genuinely
    // free.
    if mods.matches_exact(Modifiers::SHIFT) {
        return match key {
            Key::ArrowUp => Some(Command::SelectUp),
            Key::ArrowDown => Some(Command::SelectDown),
            Key::PageUp => Some(Command::SelectPageUp),
            Key::PageDown => Some(Command::SelectPageDown),
            Key::F2 => Some(Command::Compare),
            _ => None,
        };
    }

    // Ctrl+Shift (only): F34's Ctrl+Shift+Enter (T126), the only Ctrl+Shift
    // combination `map_key` assigns a meaning to - every other key with this
    // exact combination still falls through to `None` below.
    if mods.matches_exact(Modifiers::CTRL | Modifiers::SHIFT) {
        return match key {
            Key::Enter => Some(Command::CopyCurrentPath),
            _ => None,
        };
    }

    // Every mapping below is the plain, no-modifier scheme (Q2): any other
    // modifier combination (including a lone Alt, or Ctrl/Shift combined
    // with anything else) is deliberately left unmapped here.
    if !mods.is_none() {
        return None;
    }

    match key {
        Key::ArrowUp => Some(Command::CursorUp),
        Key::ArrowDown => Some(Command::CursorDown),
        Key::PageUp => Some(Command::PageUp),
        Key::PageDown => Some(Command::PageDown),
        Key::Home => Some(Command::Home),
        Key::End => Some(Command::End),
        Key::Tab => Some(Command::SwitchPanel),
        Key::Enter => Some(Command::Enter),
        Key::Backspace => Some(Command::GoUp),
        Key::Insert => Some(Command::ToggleMarkAndDown),
        Key::Space => Some(Command::ToggleMark),
        Key::F7 => Some(Command::MkDir),
        Key::F5 => Some(Command::Copy),
        Key::F6 => Some(Command::Move),
        Key::F8 | Key::Delete => Some(Command::Delete),
        // F22.1: F3 views and F4 edits the cursor's file.
        Key::F3 => Some(Command::View),
        Key::F4 => Some(Command::Edit),
        // F44.1 (T217, Q247): plain F1 opens the Keyboard shortcuts window.
        // Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together;
        // its coverage test fails otherwise.
        Key::F1 => Some(Command::ShowKeyHelp),
        // F49.1: Num+/Num- (Q286). `map_key` cannot see the physical key, so
        // it maps every `Key::Plus`/`Key::Minus` press alike - the caller
        // (`ui/mod.rs::handle_panel_keyboard`) only actually dispatches the
        // resulting command when `is_numpad_group_key` confirms the press
        // came from the keypad; otherwise it leaves the key event unconsumed
        // so its `Event::Text` still starts the command line (F12.2), the
        // same way every other key this function maps to `None` would.
        Key::Plus => Some(Command::MarkGroup),
        Key::Minus => Some(Command::UnmarkGroup),
        _ => None,
    }
}

/// F51.8/T270 (5.28, Q322): whether a bare Esc, while the panels have the
/// keyboard (no dialog, drive menu, bookmark popup, path edit or history
/// popup has it - the only case `ui/mod.rs`'s `handle_panel_keyboard`/
/// `handle_command_line_keyboard` ever run) and the active side's Connecting
/// view is shown (`connecting_shown`, `AppState::connecting_view(state.
/// active).is_some()`), cancels the connect right away (`Command::
/// CancelConnect`) rather than being left for `map_key`/`map_command_line_
/// enter_esc_key` (both of which stay exactly as they are: this is not
/// folded into either, since neither has access to `AppState` to know
/// `connecting_shown` or the command line's own text on its own).
/// `command_line_empty` is `state.command_line.is_empty()`: the F12.5
/// "Esc clears the command line text first" rule keeps priority over
/// cancelling while there is text to clear - the caller clears it itself
/// (exactly as it already does today) and does not call this again until a
/// second, later Esc arrives with the command line now empty. Every other
/// key, or a held modifier, returns `None`.
pub fn map_connecting_escape(
    key: Key,
    mods: Modifiers,
    connecting_shown: bool,
    command_line_empty: bool,
) -> Option<Command> {
    (connecting_shown && command_line_empty && key == Key::Escape && mods.is_none())
        .then_some(Command::CancelConnect)
}

/// F49.1, Q286: whether `key`/`physical_key` is genuinely the numeric
/// keypad's `+` or `-`, not the main row's. Egui reports both the keypad's
/// and the main row's `+`/`-` as the same logical [`Key::Plus`]/
/// [`Key::Minus`], but (where the platform supplies a physical key at all)
/// distinguishes them by physical key: the keypad's own physical key is
/// always `Key::Plus`/`Key::Minus` too, while the main row's physical key is
/// whatever sits there on the real layout (`Key::Equals` on a US layout,
/// `Key::Num1` for Czech/Slovak `+`, `Key::Slash` for Slovak/Czech `-`, and
/// so on) - *except* on a US/UK-position layout, where the main row's `-`
/// physically sits exactly where the keypad's does, so the two are
/// indistinguishable there and this also returns `true` for the main row's
/// `-` (an accepted limitation, not a bug - see F49.1's own note). `None`
/// (no physical key reported by this platform) is never a match, so every
/// return is `false` unless both `key` and `physical_key` agree.
pub fn is_numpad_group_key(key: Key, physical_key: Option<Key>) -> bool {
    matches!(
        (key, physical_key),
        (Key::Plus, Some(Key::Plus)) | (Key::Minus, Some(Key::Minus))
    )
}

/// Maps one key press to a [`Command`] while the command line (F12) has
/// keyboard focus, per DESIGN.md 5.4 "Keyboard (F10-F12)" step 3/F12.3: the
/// field keeps every other key for itself (typing, Backspace, Delete, the
/// arrows, Home/End, Space, Insert, the F-keys, and every other Ctrl
/// combination such as Ctrl+A/Ctrl+C/Ctrl+V), so only Tab (F1.9, no
/// modifiers), plain F1 (F44.1, T217, Q247), the F11 Ctrl-only navigation
/// keys/Ctrl+, (F6.1), Ctrl+D (F24.1, T77), Ctrl+F3/F4/F5/F6 (F28.2, T98),
/// Ctrl+Up/Ctrl+Down (F30.3, T101), Ctrl+Shift+Enter (F34, T128),
/// Alt+F1/Alt+F2 (F20.1) and Alt+F7 (F50.1, Q306, T256) are mapped here -
/// the same commands `map_key` already maps those same keys to, kept as a
/// separate
/// function (rather than reusing `map_key` wholesale) because `map_key`'s
/// own no-modifier scheme maps far more keys than these, none of which the
/// command line is supposed to dispatch
/// (e.g. `map_key(Key::Enter, Modifiers::NONE)` is `Some(Command::Enter)`,
/// but Enter while the field has focus must instead run the command line
/// (F12.5) - `ui/mod.rs::handle_command_line_keyboard` handles Enter and Esc
/// itself, not through this function). F37.1/Q179 (T155): Shift+F2 is
/// deliberately *not* among the keys mapped here, like F3/F4 (F22.1) -
/// `map_key`'s own exact-Shift branch maps it to `Command::Compare`, but
/// this function leaves it for the field, so Shift+F2 types nothing (Shift
/// alone does not produce a character) and keeps the field's focus.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_command_line_key(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.matches_exact(Modifiers::NONE) {
        return match key {
            Key::Tab => Some(Command::SwitchPanel),
            // F44.1 (T217, Q247): plain F1 opens the Keyboard shortcuts
            // window - the field keeps its text and its focus
            // (`Command::ShowKeyHelp`'s dispatch arm never touches
            // `command_line`). Listed in `ui/key_help.rs::KEY_HELP` (F44) -
            // change both together; its coverage test fails otherwise.
            Key::F1 => Some(Command::ShowKeyHelp),
            _ => None,
        };
    }
    // F20.1: Alt+F1/Alt+F2 open the drive menus even while the field has
    // focus. The field keeps its text and its focus. F3/F4 are not mapped
    // here (F22.1). F50.1/Q306 (T256): Alt+F7 opens the Find Files window
    // the same way, also keeping the field's text and focus.
    if mods.matches_exact(Modifiers::ALT) {
        return match key {
            Key::F1 => Some(Command::DriveMenu(Side::Left)),
            Key::F2 => Some(Command::DriveMenu(Side::Right)),
            Key::F7 => Some(Command::FindFiles),
            _ => None,
        };
    }
    // F34 (T126/T128, UX review Finding 35): Ctrl+Shift+Enter copies the
    // cursor entry's full path to the clipboard even while the command line
    // has focus, the same as `map_key`'s own Ctrl+Shift (exact) branch. The
    // field keeps its text and its focus - `Command::CopyCurrentPath`'s own
    // dispatch arm only reads the active panel and sets `pending_clipboard_
    // text`, never touching `command_line` or its focus. Checked here before
    // the `Modifiers::CTRL`-only branch just below (`mods.matches_exact` on
    // disjoint modifier sets, so the order between the two never matters) and
    // long before `handle_command_line_keyboard`'s own plain-Enter
    // (`Modifiers::NONE`) arm, which this exact-Ctrl+Shift combination can
    // never reach anyway.
    if mods.matches_exact(Modifiers::CTRL | Modifiers::SHIFT) {
        return match key {
            Key::Enter => Some(Command::CopyCurrentPath),
            _ => None,
        };
    }
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::Comma => Some(Command::OpenSettings),
            Key::PageUp => Some(Command::GoUp),
            Key::PageDown => Some(Command::Enter),
            Key::Backslash => Some(Command::GoRoot),
            // F24.1: "It also works while the command line has focus. The
            // field keeps its text and its focus."
            Key::D => Some(Command::BookmarkMenu),
            // F28.2 (T98): "it also works while the command line has
            // focus. The field keeps its text and its focus" (Q140).
            Key::F3 => Some(Command::SortBy(SortColumn::Name)),
            Key::F4 => Some(Command::SortBy(SortColumn::Ext)),
            Key::F5 => Some(Command::SortBy(SortColumn::Date)),
            Key::F6 => Some(Command::SortBy(SortColumn::Size)),
            // F30.3: "With the command line focused: the field keeps its
            // text and its focus, and the text cursor goes to the end."
            Key::ArrowUp => Some(Command::HistoryMenu),
            Key::ArrowDown => Some(Command::HistoryMenu),
            _ => None,
        };
    }
    None
}

/// What a plain Enter or Esc press means while the command line (F12) has
/// keyboard focus (5.4 "Keyboard (F10-F12)" step 3, F12.5, F21): Enter runs
/// the command line (`cd <path>` changes this panel's folder, anything else
/// runs in a new terminal window), Esc clears it. Kept separate from
/// [`map_command_line_key`] (T221, F44 deferred follow-up) rather than folded
/// into it, because running/clearing the command line is not a plain
/// [`Command`] dispatch - `ui/mod.rs::handle_command_line_keyboard` still
/// decides *when* to actually act on Enter itself (it may defer a same-batch
/// Enter that follows a text edit the field hasn't applied yet, T123) and
/// calls [`crate::app::AppState::run_command_line`]/clears `command_line`
/// directly; this function only answers "which of the two keys is this",
/// exactly matching the `Modifiers::matches_exact(Modifiers::NONE)` guard
/// `handle_command_line_keyboard` always checked these two keys with, even
/// before T221.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandLineEnterEscAction {
    Enter,
    Escape,
}

pub fn map_command_line_enter_esc_key(
    key: Key,
    mods: Modifiers,
) -> Option<CommandLineEnterEscAction> {
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::Enter => Some(CommandLineEnterEscAction::Enter),
        Key::Escape => Some(CommandLineEnterEscAction::Escape),
        _ => None,
    }
}

/// What a plain Enter, Esc or Tab press means while a panel's path field
/// (F23) has keyboard focus (5.9 "Path field", F23.2): Enter confirms the
/// typed path, Esc cancels with no navigation, Tab cancels and switches to
/// the other panel (T221, F44 deferred follow-up). This only answers "which
/// of the three keys is this" - `ui/mod.rs::handle_path_edit_keyboard` still
/// owns *when* to act on Enter (it may defer a same-batch Enter the same way
/// the command line does, T123) and calls
/// [`crate::app::AppState::confirm_path_edit`]/`cancel_path_edit` directly,
/// exactly matching the `Modifiers::matches_exact(Modifiers::NONE)` guard
/// that function always checked these three keys with, even before T221.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathFieldKeyAction {
    Enter,
    Escape,
    Tab,
}

pub fn map_path_field_key(key: Key, mods: Modifiers) -> Option<PathFieldKeyAction> {
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::Enter => Some(PathFieldKeyAction::Enter),
        Key::Escape => Some(PathFieldKeyAction::Escape),
        Key::Tab => Some(PathFieldKeyAction::Tab),
        _ => None,
    }
}

/// What a plain Enter or Esc press means while a modal dialog (5.4
/// "Keyboard") is open: Enter is the dialog's own OK/Yes/whichever button
/// currently has focus, Esc cancels (T221, F44 deferred follow-up). Unlike
/// every other `map_*` function in this module, this is matched the way
/// [`egui::InputState::consume_key`] matches a key -
/// [`Modifiers::matches_logically`], not [`Modifiers::matches_exact`] -
/// because `ui/mod.rs::handle_keyboard`'s dialog step always read these two
/// keys with `input.consume_key(Modifiers::NONE, ..)`, even before T221, and
/// that is what `matches_logically` does: it only requires Ctrl/Command to be
/// unheld, so (unlike every other mapped chord in this app) a dialog's Enter
/// or Esc still fires with Shift and/or Alt also held. This function only
/// answers "which of the two keys is this" - `handle_keyboard` still owns
/// *when* and *how* to act on it (the defer/grace/focused-button logic in
/// its own dialog-open branch is unchanged by this refactor).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKeyAction {
    Enter,
    Escape,
}

pub fn map_dialog_key(key: Key, mods: Modifiers) -> Option<DialogKeyAction> {
    if !mods.matches_logically(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::Enter => Some(DialogKeyAction::Enter),
        Key::Escape => Some(DialogKeyAction::Escape),
        _ => None,
    }
}

/// F45.4's `Up`/`Down` chord, in the Pack dialog (`Dialog::Pack`) only,
/// while its compression-level combo has focus and its own popup is closed
/// (`ui/mod.rs`'s dialog step, 5.24 "Dialog keys", T236): lowers or raises
/// the level by one, saturating at 0/9 with no wrap. `Left`/`Right` keep
/// egui's own focus movement there (Q253) - this function is never
/// consulted for them.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelStep {
    Lower,
    Raise,
}

/// F45.4: exact `Modifiers::NONE` - `ArrowUp` -> [`LevelStep::Lower`],
/// `ArrowDown` -> [`LevelStep::Raise`], everything else `None`.
pub fn map_pack_level_key(key: Key, mods: Modifiers) -> Option<LevelStep> {
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::ArrowUp => Some(LevelStep::Lower),
        Key::ArrowDown => Some(LevelStep::Raise),
        _ => None,
    }
}

/// What a plain Enter or Esc press means while the Settings window (F10) has
/// keyboard focus: Enter means OK, Esc means Cancel (T221, F44 deferred
/// follow-up). Matched the same `Modifiers::matches_logically`
/// ([`map_dialog_key`]'s own doc comment explains why) way
/// `ui/settings_view.rs::show_window` always read these two keys with
/// `input.consume_key(Modifiers::NONE, ..)`, even before T221. This function
/// only answers "which of the two keys is this" - `show_window` still owns
/// *when* and *how* to act on it (the focus-move defer and focused-button
/// logic there is unchanged by this refactor).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsKeyAction {
    Enter,
    Escape,
}

pub fn map_settings_key(key: Key, mods: Modifiers) -> Option<SettingsKeyAction> {
    if !mods.matches_logically(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::Enter => Some(SettingsKeyAction::Enter),
        Key::Escape => Some(SettingsKeyAction::Escape),
        _ => None,
    }
}

/// What a plain Esc press means while the Queue window (F16) has keyboard
/// focus: it closes the window (F16.7, T221, F44 deferred follow-up).
/// Matched the same `Modifiers::matches_logically` ([`map_dialog_key`]'s own
/// doc comment explains why) way `ui/queue_view.rs::show_window` always read
/// this key with `input.consume_key(Modifiers::NONE, Key::Escape)`, even
/// before T221.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueKeyAction {
    Escape,
}

pub fn map_queue_key(key: Key, mods: Modifiers) -> Option<QueueKeyAction> {
    if !mods.matches_logically(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::Escape => Some(QueueKeyAction::Escape),
        _ => None,
    }
}

/// Whether `key`/`mods` arms a quick search (F8.1): Alt held, Ctrl not held,
/// and the key is not Space (Alt+Space is reserved for Windows' own
/// system-menu shortcut, left to run natively - see the call site's own
/// comment for why). T221 (F44 deferred follow-up) extracts this exact,
/// pre-existing condition out of `ui/mod.rs::handle_panel_keyboard` verbatim.
///
/// It is genuinely broader than the `KEY_HELP` row it backs ("Alt+letter,
/// Alt+digit") - not just in the harmless way that it also arms on, say,
/// Alt+F9 or Shift+Alt+Backspace, which then simply never produce a
/// quick-search character ([`alt_fallback_char`] gives `None` for them, and
/// in practice Windows never pairs a `Text` event with one of those either).
/// Alt does *not* suppress text production: Alt+punctuation (Alt+Minus,
/// Alt+Comma, ...) genuinely arms *and* gets a paired `Text` event, visibly
/// starting a quick search with that punctuation character - correct per
/// F8.1's real rule ("a key press that produces a character while Alt is
/// held"), but wider than "letter, digit" the row's own text names. Checking
/// this row would need either narrowing the real condition to match that
/// text (a real behaviour change this task must not make) or a new `Chords`
/// variant for "any key that produces a character" (beyond this refactor's
/// scope), so this row stays `Chords::Unchecked` in `ui/key_help.rs::
/// KEY_HELP` rather than joining the other 5 T221 areas as a checked one;
/// see that row's own comment, and the T221 task report, for the full
/// reasoning.
pub fn is_quick_search_arm_key(key: Key, mods: Modifiers) -> bool {
    mods.alt && !mods.ctrl && key != Key::Space
}

/// Whether `key`/`mods` is exactly plain F1 (`Modifiers::NONE`) - F44.1's
/// "open (or focus) the Keyboard shortcuts window" key. `map_key`/
/// `map_command_line_key` already map it through their own plain-F1 arm
/// (`Command::ShowKeyHelp`); this standalone check is for the other windows
/// (viewer, compare, Settings, Queue, T219/T220), whose own key reading does
/// not go through either of those two functions, and for `map_key_help_key`
/// (T218) to recognise the key the window itself ignores (F44.6).
pub fn is_key_help_key(key: Key, mods: Modifiers) -> bool {
    key == Key::F1 && mods.matches_exact(Modifiers::NONE)
}

/// F44.2 (T220): checks `ctx`'s own input for a plain F1 press
/// (`is_key_help_key`) and consumes it if found, before anything else reads
/// this viewport's input - the viewer, compare, Settings and Queue windows
/// each call this first, ahead of their own key mapper/ad hoc key handling
/// (`map_viewer_key`/`map_compare_key`/Settings' Enter-Esc-Tab reading/
/// Queue's Esc reading), so none of those ever also sees the F1 event, and
/// call [`crate::app::AppState::open_key_help`] directly if this returns
/// `true` - bypassing `AppState::dispatch` entirely, so a modal dialog open
/// in the main window never blocks it (F44.2). Guarded to
/// `ctx.current_pass_index() == 0`, the same guard `viewer_view::
/// viewer_key_actions`/`compare_view::compare_key_actions` already apply to
/// their own key reading (DESIGN.md 5.4 "Repeat passes (F13.4)").
pub fn consume_key_help_key(ctx: &egui::Context) -> bool {
    if ctx.current_pass_index() != 0 {
        return false;
    }
    ctx.input_mut(|input| {
        let mut requested = false;
        input.events.retain(|event| {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if is_key_help_key(*key, *modifiers) {
                    requested = true;
                    return false;
                }
            }
            true
        });
        requested
    })
}

/// What a key press does inside the Keyboard shortcuts window (F44.3/F44.6),
/// read by that window's own input the same way [`map_viewer_key`]/
/// [`map_compare_key`] are - the window takes every key for itself, so there
/// is no further fall-through for `None` here either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyHelpAction {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
    Close,
}

/// Maps one key press to a [`KeyHelpAction`] inside the Keyboard shortcuts
/// window (F44.6, T218), read from that window's own input exactly as
/// [`map_viewer_key`] is. Plain Up/Down scroll by one row, plain PageUp/
/// PageDown by a page, Home/End go to the top/bottom, and Esc closes the
/// window; every other key (Tab, Enter, F1 included, and every modified
/// combination) gives `None` ("Tab, Enter, F1 and every other key do
/// nothing", F44.6).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_key_help_key(key: Key, mods: Modifiers) -> Option<KeyHelpAction> {
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::ArrowUp => Some(KeyHelpAction::LineUp),
        Key::ArrowDown => Some(KeyHelpAction::LineDown),
        Key::PageUp => Some(KeyHelpAction::PageUp),
        Key::PageDown => Some(KeyHelpAction::PageDown),
        Key::Home => Some(KeyHelpAction::Top),
        Key::End => Some(KeyHelpAction::Bottom),
        Key::Escape => Some(KeyHelpAction::Close),
        _ => None,
    }
}

/// Maps one key press to a [`Command`] while a drive menu (F20) is open, per
/// DESIGN.md 5.8 "Keyboard (F20-F22)" step 3 and F20.3. The menu takes every
/// key press and every typed character; this maps only the keys it uses:
/// Up/Down/Home/End move the highlight, Enter chooses, Esc closes, a plain
/// letter `A`-`Z` chooses its drive (returned uppercase), and Alt+F1/Alt+F2
/// open the left/right menu (the menu's own panel's key closes it, the other
/// panel's key moves it). Everything else gives `None`.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_drive_menu_key(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.matches_exact(Modifiers::ALT) {
        return match key {
            Key::F1 => Some(Command::DriveMenu(Side::Left)),
            Key::F2 => Some(Command::DriveMenu(Side::Right)),
            _ => None,
        };
    }
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::ArrowUp => Some(Command::DriveMenuUp),
        Key::ArrowDown => Some(Command::DriveMenuDown),
        Key::Home => Some(Command::DriveMenuHome),
        Key::End => Some(Command::DriveMenuEnd),
        Key::Enter => Some(Command::DriveMenuChoose),
        Key::Escape => Some(Command::DriveMenuClose),
        _ => drive_menu_letter(key).map(Command::DriveMenuLetter),
    }
}

/// The uppercase letter `A`-`Z` a letter key produces, for
/// [`map_drive_menu_key`]'s `DriveMenuLetter`. Digits and every other key
/// give `None`.
fn drive_menu_letter(key: Key) -> Option<char> {
    alt_fallback_char(key)
        .filter(char::is_ascii_lowercase)
        .map(|c| c.to_ascii_uppercase())
}

/// Maps one key press to a [`Command`] while the bookmark popup (F24) is
/// open, per DESIGN.md 5.10's table, mirroring [`map_drive_menu_key`]'s own
/// shape: the popup takes every key press and every typed character, so this
/// maps only the keys it gives a meaning to - Up/Down/Home/End move the
/// highlight, Enter goes to the highlighted bookmark, Esc closes the popup,
/// Insert adds and Delete removes, Ctrl+Up/Ctrl+Down (exact Ctrl, next to
/// Ctrl+D itself, which closes the popup like Esc, F24.1) move the
/// highlighted entry, and Ctrl+P (F41.17, Q230, task T208) toggles its saved
/// password. Unlike the drive menu, there is no letter-to-choose key, no
/// type-to-filter (Q98), and Alt+F1/Alt+F2 are deliberately *not* mapped here
/// (F24.3: "no drive menu" while the popup is open) - every other key,
/// including those two, gives `None`.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_bookmark_menu_key(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::ArrowUp => Some(Command::BookmarkMoveUp),
            Key::ArrowDown => Some(Command::BookmarkMoveDown),
            Key::D => Some(Command::BookmarkMenu),
            Key::P => Some(Command::BookmarkTogglePassword),
            _ => None,
        };
    }
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::ArrowUp => Some(Command::BookmarkUp),
        Key::ArrowDown => Some(Command::BookmarkDown),
        Key::Home => Some(Command::BookmarkHome),
        Key::End => Some(Command::BookmarkEnd),
        Key::Enter => Some(Command::BookmarkJump),
        Key::Escape => Some(Command::BookmarkClose),
        Key::Insert => Some(Command::BookmarkAdd),
        Key::Delete => Some(Command::BookmarkRemove),
        _ => None,
    }
}

/// Maps one key press to a [`Command`] while the history popup (F30) is
/// open, per DESIGN.md 5.17's "Keyboard (F30)" steps, mirroring
/// [`map_drive_menu_key`]/[`map_bookmark_menu_key`]'s own shape: Up and
/// Ctrl+Up highlight the next older matching entry, Down and Ctrl+Down the
/// next newer one (F30.6, no wrap-around, applied by `AppState::dispatch`,
/// not here), Enter chooses the highlighted entry (F30.7) and Esc closes
/// the popup (F30.6/F30.8). Unlike the drive menu and the bookmark popup,
/// there is no letter-to-choose key and no Alt+F1/Alt+F2 (F30.6's "no drive
/// menu").
///
/// Every other key this function gives `None` falls into one of two other
/// buckets once the popup is open, decided by `ui/mod.rs`'s keyboard
/// routing (T102), not here: a key that `map_command_line_key` would
/// otherwise map (Tab, Alt+F1/Alt+F2, Ctrl+D, Ctrl+F3-F6, the F11 Ctrl keys,
/// etc.) is consumed and does nothing while the popup is open; everything
/// else - typed text, Backspace, arrow-left/right, Home/End, and so on - is
/// left queued for the field's own `TextEdit` to handle (F30.5).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_history_menu_key(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.matches_exact(Modifiers::NONE) {
        return match key {
            Key::ArrowUp => Some(Command::HistoryOlder),
            Key::ArrowDown => Some(Command::HistoryNewer),
            Key::Enter => Some(Command::HistoryChoose),
            Key::Escape => Some(Command::HistoryClose),
            _ => None,
        };
    }
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::ArrowUp => Some(Command::HistoryOlder),
            Key::ArrowDown => Some(Command::HistoryNewer),
            _ => None,
        };
    }
    None
}

/// Maps one key press to a [`ViewerAction`] inside a viewer window (F36.5,
/// T131), read from that window's own input (DESIGN.md 5.4 "Windows"), not
/// `ui/mod.rs::handle_keyboard`'s - a viewer takes every key for itself
/// (F36.4: "Keys pressed in a viewer never reach the main window"), so unlike
/// `map_key`'s companions above, there is no further fall-through for
/// anything this returns `None` for. Plain F2 toggles Text/Hex; plain Esc
/// closes the window (F36.4); plain Up/Down move one line/row; plain
/// PageUp/PageDown move one window-full; Home and Ctrl+Home both go to the
/// start, End and Ctrl+End both go to the last window-full (F36.5: "Home or
/// Ctrl+Home", "End or Ctrl+End") - the only two keys mapped under both
/// `Modifiers::NONE` and exact Ctrl. Plain Left/Right map to `ScrollLeft`/
/// `ScrollRight` (T142, F36 Finding 41: Hex-only sideways scroll by one
/// character column - a no-op in Text mode, `Viewer::apply`'s own doc
/// comment, since Home/End keep their current meaning there unchanged).
/// Every other key, including F3/F4 (so F3 never opens a second viewer from
/// inside one, F36.4) and Tab/Enter, gives `None` ("Any other key does
/// nothing", F36.5).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_viewer_key(key: Key, mods: Modifiers) -> Option<ViewerAction> {
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::Home => Some(ViewerAction::Top),
            Key::End => Some(ViewerAction::Bottom),
            _ => None,
        };
    }
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::F2 => Some(ViewerAction::ToggleMode),
        Key::Escape => Some(ViewerAction::Close),
        Key::ArrowUp => Some(ViewerAction::LineUp),
        Key::ArrowDown => Some(ViewerAction::LineDown),
        Key::PageUp => Some(ViewerAction::PageUp),
        Key::PageDown => Some(ViewerAction::PageDown),
        Key::Home => Some(ViewerAction::Top),
        Key::End => Some(ViewerAction::Bottom),
        Key::ArrowLeft => Some(ViewerAction::ScrollLeft),
        Key::ArrowRight => Some(ViewerAction::ScrollRight),
        _ => None,
    }
}

/// Maps one key press to a [`CompareAction`] inside a compare window (F37.10,
/// T155), read from that window's own input exactly as [`map_viewer_key`] is
/// (a compare window takes every key for itself too, F37.3: "Keys pressed in
/// a compare window never reach the main window", so there is no further
/// fall-through for `None` here either). Plain F2, Esc, Up, Down, PageUp,
/// PageDown, Home and End map exactly as [`map_viewer_key`] maps them to the
/// equivalent [`ViewerAction`] (F37.10 reuses the viewer's own movement keys,
/// Q186); Ctrl+Home and Ctrl+End additionally map to `Top`/`Bottom` (F37.10:
/// "Home or Ctrl+Home", "End or Ctrl+End", the same two keys `map_viewer_key`
/// maps under both `Modifiers::NONE` and exact Ctrl); plain N and P map to
/// `NextDiff`/`PrevDiff` (F37.13, Q186); plain Left and Right map to
/// `ScrollLeft`/`ScrollRight` (F37.10's Hex-only sideways scroll - a compare
/// window in Text mode simply never acts on the two actions this maps them
/// to, the same "plain letters, because the window takes every key itself"
/// reasoning Q186 gives). Every other key, including F3/F4/Tab/Shift+F2 (so
/// neither opens a second viewer or compare window from inside one, F37.3)
/// and Enter/Space, gives `None` ("Tab and every other key do nothing",
/// F37.10).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_compare_key(key: Key, mods: Modifiers) -> Option<CompareAction> {
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::Home => Some(CompareAction::Top),
            Key::End => Some(CompareAction::Bottom),
            _ => None,
        };
    }
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::F2 => Some(CompareAction::ToggleMode),
        Key::Escape => Some(CompareAction::Close),
        Key::ArrowUp => Some(CompareAction::LineUp),
        Key::ArrowDown => Some(CompareAction::LineDown),
        Key::PageUp => Some(CompareAction::PageUp),
        Key::PageDown => Some(CompareAction::PageDown),
        Key::Home => Some(CompareAction::Top),
        Key::End => Some(CompareAction::Bottom),
        Key::N => Some(CompareAction::NextDiff),
        Key::P => Some(CompareAction::PrevDiff),
        Key::ArrowLeft => Some(CompareAction::ScrollLeft),
        Key::ArrowRight => Some(CompareAction::ScrollRight),
        _ => None,
    }
}

/// What a plain (`Modifiers::NONE`) key press means in the Find Files
/// window (F50.4), per DESIGN.md 5.27's `ui/keys.rs` interface sketch:
/// `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End` are the results list's own
/// moves (`AppState::find_move_cursor`, only applied while the list itself
/// has focus - `ui/find_view.rs::show_window` decides that, not this
/// function); `Enter` means Start or Go to depending on what has focus in
/// the window (also `show_window`'s own call); `Close` is Esc, read
/// regardless of focus (F50.4: "Esc closes the window from anywhere in
/// it").
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindAction {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Close,
}

/// Maps one key press to a [`FindAction`] for the Find Files window (F50.4),
/// read from that window's own input exactly as [`map_viewer_key`]/
/// [`map_compare_key`] are (DESIGN.md 5.27: "Keys ... read from this
/// viewport's own input, before widgets are built"). Plain (`Modifiers::
/// NONE`) only, per 5.27's own `map_find_key` rule - every modified
/// combination gives `None`.
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_find_key(key: Key, mods: Modifiers) -> Option<FindAction> {
    if !mods.matches_exact(Modifiers::NONE) {
        return None;
    }
    match key {
        Key::ArrowUp => Some(FindAction::Up),
        Key::ArrowDown => Some(FindAction::Down),
        Key::PageUp => Some(FindAction::PageUp),
        Key::PageDown => Some(FindAction::PageDown),
        Key::Home => Some(FindAction::Home),
        Key::End => Some(FindAction::End),
        Key::Enter => Some(FindAction::Enter),
        Key::Escape => Some(FindAction::Close),
        _ => None,
    }
}

/// Maps one key press to a [`Command`] while a quick search (F8) is open, per
/// DESIGN.md section 5.1's signature comment: Alt is ignored (F8.2's "this
/// applies with or without Alt held" - typing can keep Alt held down the
/// whole time, Q25), but Shift or Ctrl held maps to `None` (AltGr is reported
/// as Ctrl+Alt on Windows, Q26 - held Ctrl here must not be mistaken for one
/// of the four keys below). Only Escape/Backspace/ArrowDown/ArrowUp have a
/// search-specific meaning (F8.7-F8.9); every other key (including every
/// plain letter/digit, which `ui/mod.rs::handle_keyboard` instead reads off
/// the accompanying `Event::Text`, F8.2) returns `None` here, so
/// `handle_keyboard` falls through to `map_key` for it (F8.10/F8.11: Enter,
/// Tab, Insert, Home/End, PageUp/PageDown, F5-F8, Delete, Shift+arrows and
/// Ctrl+, all close the search first and then run their own normal command).
///
/// Listed in `ui/key_help.rs::KEY_HELP` (F44) - change both together; its
/// coverage test fails otherwise.
pub fn map_search_key(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.shift || mods.ctrl {
        return None;
    }
    match key {
        Key::Escape => Some(Command::QuickSearchClose),
        Key::Backspace => Some(Command::QuickSearchBackspace),
        Key::ArrowDown => Some(Command::QuickSearchNext),
        Key::ArrowUp => Some(Command::QuickSearchPrev),
        _ => None,
    }
}

/// The character `handle_keyboard` should type into a just-armed quick
/// search when the Alt+letter/digit key press that armed it (F8.1) arrived
/// with no accompanying `Event::Text` this frame - some platforms send no
/// text for an Alt-held combination at all (DESIGN.md section 5.2's
/// "Keyboard (F6-F8)" step 3). Only plain letters (`A`-`Z`, mapped to their
/// lowercase form - matching, F8.4, is case-insensitive anyway, so the exact
/// case here doesn't matter) and digits (`Num0`-`Num9`) have an
/// unambiguous, layout-independent character; every other key (arrows,
/// F-keys, Enter, Tab, Alt+F4, ...) returns `None`, so Alt held with one of
/// those starts nothing (F8.1) and keeps its normal meaning (Alt+F4 still
/// closes the window).
pub fn alt_fallback_char(key: Key) -> Option<char> {
    match key {
        Key::A => Some('a'),
        Key::B => Some('b'),
        Key::C => Some('c'),
        Key::D => Some('d'),
        Key::E => Some('e'),
        Key::F => Some('f'),
        Key::G => Some('g'),
        Key::H => Some('h'),
        Key::I => Some('i'),
        Key::J => Some('j'),
        Key::K => Some('k'),
        Key::L => Some('l'),
        Key::M => Some('m'),
        Key::N => Some('n'),
        Key::O => Some('o'),
        Key::P => Some('p'),
        Key::Q => Some('q'),
        Key::R => Some('r'),
        Key::S => Some('s'),
        Key::T => Some('t'),
        Key::U => Some('u'),
        Key::V => Some('v'),
        Key::W => Some('w'),
        Key::X => Some('x'),
        Key::Y => Some('y'),
        Key::Z => Some('z'),
        Key::Num0 => Some('0'),
        Key::Num1 => Some('1'),
        Key::Num2 => Some('2'),
        Key::Num3 => Some('3'),
        Key::Num4 => Some('4'),
        Key::Num5 => Some('5'),
        Key::Num6 => Some('6'),
        Key::Num7 => Some('7'),
        Key::Num8 => Some('8'),
        Key::Num9 => Some('9'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_every_documented_key() {
        let none = Modifiers::NONE;
        assert_eq!(map_key(Key::ArrowUp, none), Some(Command::CursorUp));
        assert_eq!(map_key(Key::ArrowDown, none), Some(Command::CursorDown));
        assert_eq!(map_key(Key::PageUp, none), Some(Command::PageUp));
        assert_eq!(map_key(Key::PageDown, none), Some(Command::PageDown));
        assert_eq!(map_key(Key::Home, none), Some(Command::Home));
        assert_eq!(map_key(Key::End, none), Some(Command::End));
        assert_eq!(map_key(Key::Tab, none), Some(Command::SwitchPanel));
        assert_eq!(map_key(Key::Enter, none), Some(Command::Enter));
        assert_eq!(map_key(Key::Backspace, none), Some(Command::GoUp));
        assert_eq!(map_key(Key::Insert, none), Some(Command::ToggleMarkAndDown));
        assert_eq!(map_key(Key::Space, none), Some(Command::ToggleMark));
        assert_eq!(map_key(Key::F7, none), Some(Command::MkDir));
        assert_eq!(map_key(Key::F5, none), Some(Command::Copy));
        assert_eq!(map_key(Key::F6, none), Some(Command::Move));
        assert_eq!(map_key(Key::F8, none), Some(Command::Delete));
        assert_eq!(map_key(Key::Delete, none), Some(Command::Delete));
    }

    #[test]
    fn unmapped_keys_return_none() {
        assert_eq!(map_key(Key::A, Modifiers::NONE), None);
        assert_eq!(map_key(Key::Escape, Modifiers::NONE), None);
        // F44.1 (T217): plain F1 is no longer unmapped - it opens the
        // Keyboard shortcuts window. See `plain_f1_opens_key_help` below.
        assert_eq!(
            map_key(Key::F1, Modifiers::NONE),
            Some(Command::ShowKeyHelp)
        );
    }

    /// F51.8/T270 (Q322): `map_connecting_escape`'s own full truth table -
    /// only a bare Esc, with the view shown and the command line already
    /// empty, maps to `Some(Command::CancelConnect)`; every other input
    /// (no view, text still in the command line, a held modifier, or any
    /// other key) maps to `None`, leaving `map_key` to decide as today
    /// (which, per `unmapped_keys_return_none` above, still maps a bare Esc
    /// to `None` on its own).
    #[test]
    fn map_connecting_escape_only_fires_for_a_bare_esc_with_the_view_shown_and_no_text() {
        assert_eq!(
            map_connecting_escape(Key::Escape, Modifiers::NONE, true, true),
            Some(Command::CancelConnect)
        );
        assert_eq!(
            map_connecting_escape(Key::Escape, Modifiers::NONE, false, true),
            None,
            "no view shown"
        );
        assert_eq!(
            map_connecting_escape(Key::Escape, Modifiers::NONE, true, false),
            None,
            "command line still has text - F12.5 clears it first"
        );
        assert_eq!(
            map_connecting_escape(Key::Escape, Modifiers::SHIFT, true, true),
            None,
            "a held modifier"
        );
        assert_eq!(
            map_connecting_escape(Key::A, Modifiers::NONE, true, true),
            None,
            "not Escape"
        );
    }

    /// F6.1/Q20's shortcut, and the task's own worked example: Ctrl (only) +
    /// Comma opens Settings.
    #[test]
    fn ctrl_comma_opens_settings() {
        assert_eq!(
            map_key(Key::Comma, Modifiers::CTRL),
            Some(Command::OpenSettings)
        );
    }

    /// Real Windows Ctrl+, key events carry *both* `ctrl` and `command` set
    /// (egui-winit mirrors ctrl into command on non-macOS platforms), so this
    /// pins the actual real-world modifier combination rather than only the
    /// idealized `Modifiers::CTRL` above - if `matches_exact` were ever
    /// accidentally replaced with a plain equality check, this test would
    /// catch the regression that `ctrl_comma_opens_settings` alone would not.
    #[test]
    fn ctrl_comma_opens_settings_with_mirrored_command_modifier() {
        assert_eq!(
            map_key(Key::Comma, Modifiers::CTRL | Modifiers::COMMAND),
            Some(Command::OpenSettings)
        );
    }

    /// F11/T33/Q53: Ctrl (only) + PageUp/PageDown/\ map to `GoUp`/`Enter`/
    /// `GoRoot` respectively.
    #[test]
    fn ctrl_navigation_keys() {
        let ctrl = Modifiers::CTRL;
        assert_eq!(map_key(Key::PageUp, ctrl), Some(Command::GoUp));
        assert_eq!(map_key(Key::PageDown, ctrl), Some(Command::Enter));
        assert_eq!(map_key(Key::Backslash, ctrl), Some(Command::GoRoot));
    }

    /// Same as `ctrl_navigation_keys`, but with the mirrored Windows form
    /// (`CTRL | COMMAND`) real key events carry, matching
    /// `ctrl_comma_opens_settings_with_mirrored_command_modifier`'s style.
    #[test]
    fn ctrl_navigation_keys_with_mirrored_command_modifier() {
        let mods = Modifiers::CTRL | Modifiers::COMMAND;
        assert_eq!(map_key(Key::PageUp, mods), Some(Command::GoUp));
        assert_eq!(map_key(Key::PageDown, mods), Some(Command::Enter));
        assert_eq!(map_key(Key::Backslash, mods), Some(Command::GoRoot));
    }

    /// F11.4: Ctrl+Shift+PageUp/PageDown/\, Ctrl+Alt+\ (AltGr, Q26/F11.4)
    /// and Alt+PageUp/PageDown/\ do nothing new - none of these is the
    /// exact-Ctrl or exact-Shift combination `map_key` assigns a meaning to.
    #[test]
    fn ctrl_shift_and_alt_navigation_keys_give_none() {
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(map_key(Key::PageUp, ctrl_shift), None);
        assert_eq!(map_key(Key::PageDown, ctrl_shift), None);
        assert_eq!(map_key(Key::Backslash, ctrl_shift), None);
        // AltGr is reported as Ctrl+Alt on Windows (Q26).
        assert_eq!(
            map_key(Key::Backslash, Modifiers::CTRL | Modifiers::ALT),
            None
        );
        assert_eq!(map_key(Key::PageUp, Modifiers::ALT), None);
        assert_eq!(map_key(Key::PageDown, Modifiers::ALT), None);
        assert_eq!(map_key(Key::Backslash, Modifiers::ALT), None);
    }

    /// F11.4: unchanged mappings - a plain `\` is ordinary text (`None`
    /// here, so `handle_keyboard` starts the command line, F12.2); PageUp,
    /// PageDown, Shift+PageUp and Shift+PageDown keep their pre-F11 meaning;
    /// Ctrl+Comma still opens Settings.
    #[test]
    fn f11_4_unchanged_mappings() {
        assert_eq!(map_key(Key::Backslash, Modifiers::NONE), None);
        assert_eq!(map_key(Key::PageUp, Modifiers::NONE), Some(Command::PageUp));
        assert_eq!(
            map_key(Key::PageDown, Modifiers::NONE),
            Some(Command::PageDown)
        );
        assert_eq!(
            map_key(Key::PageUp, Modifiers::SHIFT),
            Some(Command::SelectPageUp)
        );
        assert_eq!(
            map_key(Key::PageDown, Modifiers::SHIFT),
            Some(Command::SelectPageDown)
        );
        assert_eq!(
            map_key(Key::Comma, Modifiers::CTRL),
            Some(Command::OpenSettings)
        );
    }

    /// F30.3 (T101): Ctrl+ArrowUp is *not* the same as a plain ArrowUp - it
    /// opens the history popup rather than silently falling back to
    /// `CursorUp`.
    #[test]
    fn ctrl_arrow_up_opens_the_history_popup() {
        assert_eq!(
            map_key(Key::ArrowUp, Modifiers::CTRL),
            Some(Command::HistoryMenu)
        );
        assert_ne!(
            map_key(Key::ArrowUp, Modifiers::CTRL),
            Some(Command::CursorUp)
        );
    }

    /// F35 (T127): Ctrl+Left/Ctrl+Right (only) map to `SyncPanelPath`, the
    /// `Side` being the *destination* panel - Left syncs the left panel,
    /// Right syncs the right one - and this is independent of a plain
    /// ArrowLeft/ArrowRight, which `map_key` never assigns a meaning to
    /// (there's no plain-key fallback to collide with).
    #[test]
    fn ctrl_arrow_left_right_sync_panel_paths() {
        assert_eq!(
            map_key(Key::ArrowLeft, Modifiers::CTRL),
            Some(Command::SyncPanelPath(Side::Left))
        );
        assert_eq!(
            map_key(Key::ArrowRight, Modifiers::CTRL),
            Some(Command::SyncPanelPath(Side::Right))
        );
        assert_eq!(map_key(Key::ArrowLeft, Modifiers::NONE), None);
        assert_eq!(map_key(Key::ArrowRight, Modifiers::NONE), None);
    }

    /// Ctrl held together with a key other than Comma is still just "Ctrl",
    /// so it must not fall through to a plain-key mapping either.
    #[test]
    fn ctrl_plus_other_keys_give_none() {
        assert_eq!(map_key(Key::Enter, Modifiers::CTRL), None);
        assert_eq!(map_key(Key::A, Modifiers::CTRL), None);
    }

    /// Every other modifier combination the task calls out - including Ctrl
    /// *plus* another modifier on top of Comma - stays unmapped too, since
    /// only "Ctrl and nothing else" is the Settings shortcut.
    #[test]
    fn ctrl_shift_comma_gives_none() {
        assert_eq!(
            map_key(Key::Comma, Modifiers::CTRL | Modifiers::SHIFT),
            None
        );
    }

    /// F34/T126: Ctrl+Shift (only) + Enter copies the active panel's cursor
    /// entry's full path to the clipboard - the one Ctrl+Shift combination
    /// `map_key` assigns a meaning to. Every other key with this exact
    /// combination still gives `None`.
    #[test]
    fn ctrl_shift_enter_copies_current_path_and_other_keys_give_none() {
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(
            map_key(Key::Enter, ctrl_shift),
            Some(Command::CopyCurrentPath)
        );
        assert_eq!(map_key(Key::A, ctrl_shift), None);
        assert_eq!(map_key(Key::Comma, ctrl_shift), None);
    }

    /// Regression check (the task's "existing behaviour is unchanged"
    /// requirement): every previously-mapped key still maps the same way
    /// when pressed with no modifiers at all, and now *also* correctly maps
    /// to `None` when held with a modifier this scheme doesn't assign a
    /// meaning to (Alt alone, or Shift on a key that isn't one of F7's four
    /// movement keys). Before T23, `handle_keyboard` forced
    /// `Modifiers::NONE` into every call here, so `map_key` itself never saw
    /// (and so never had to reject) a held modifier; T23 now passes the real
    /// modifiers through, so `map_key`'s own `!mods.is_none()` check below is
    /// what enforces the "plain keys only" rule that `handle_keyboard`'s
    /// pre-filter used to enforce on `map_key`'s behalf. (Shift+ArrowUp/
    /// ArrowDown/PageUp/PageDown are covered separately, below and in the
    /// `select_*` tests, since T24 gives those a meaning.)
    #[test]
    fn plain_keys_stop_matching_once_an_unmapped_modifier_is_held() {
        assert_eq!(map_key(Key::ArrowDown, Modifiers::ALT), None);
        assert_eq!(map_key(Key::Insert, Modifiers::SHIFT), None);
        assert_eq!(map_key(Key::Tab, Modifiers::SHIFT), None);
    }

    /// F7/T24: Shift (only) + the four movement keys map to the Select*
    /// commands.
    #[test]
    fn shift_plus_movement_keys_give_select_commands() {
        let shift = Modifiers::SHIFT;
        assert_eq!(map_key(Key::ArrowUp, shift), Some(Command::SelectUp));
        assert_eq!(map_key(Key::ArrowDown, shift), Some(Command::SelectDown));
        assert_eq!(map_key(Key::PageUp, shift), Some(Command::SelectPageUp));
        assert_eq!(map_key(Key::PageDown, shift), Some(Command::SelectPageDown));
    }

    /// Real Windows Shift+arrow key events can carry other mirrored bits
    /// depending on platform, but at minimum `matches_exact` must accept
    /// plain `Modifiers::SHIFT` (already covered above); this instead checks
    /// the negative side, that Shift combined with anything else (Ctrl, Alt)
    /// is *not* mistaken for the F7 shortcut.
    #[test]
    fn shift_plus_movement_keys_with_another_modifier_gives_none() {
        assert_eq!(
            map_key(Key::ArrowUp, Modifiers::SHIFT | Modifiers::CTRL),
            None
        );
        assert_eq!(
            map_key(Key::ArrowDown, Modifiers::SHIFT | Modifiers::ALT),
            None
        );
    }

    /// F7.7: Shift+Home, Shift+End and any other Shift+key besides the four
    /// movement keys are deliberately not mapped (Q24).
    #[test]
    fn shift_plus_other_keys_gives_none() {
        assert_eq!(map_key(Key::Home, Modifiers::SHIFT), None);
        assert_eq!(map_key(Key::End, Modifiers::SHIFT), None);
        assert_eq!(map_key(Key::Enter, Modifiers::SHIFT), None);
    }

    /// F49.1 (T250): `map_key`'s two new entries, with no modifiers.
    #[test]
    fn plus_minus_map_to_group_mark_commands() {
        assert_eq!(
            map_key(Key::Plus, Modifiers::NONE),
            Some(Command::MarkGroup)
        );
        assert_eq!(
            map_key(Key::Minus, Modifiers::NONE),
            Some(Command::UnmarkGroup)
        );
    }

    /// F49.1: "Ctrl+Num+, Ctrl+Num-, Shift+Num+ and so on are not mapped
    /// (Q287)" - `map_key` maps `Key::Plus`/`Key::Minus` only in its plain,
    /// no-modifier scheme, so Ctrl or Shift held give `None` the same way
    /// they do for every other key `map_key` only maps with no modifiers.
    #[test]
    fn plus_minus_with_ctrl_or_shift_give_none() {
        assert_eq!(map_key(Key::Plus, Modifiers::CTRL), None);
        assert_eq!(map_key(Key::Minus, Modifiers::CTRL), None);
        assert_eq!(map_key(Key::Plus, Modifiers::SHIFT), None);
        assert_eq!(map_key(Key::Minus, Modifiers::SHIFT), None);
    }

    /// F49.1, Q286: `is_numpad_group_key` is `true` only for the keypad's own
    /// physical key - exactly `(Key::Plus, Some(Key::Plus))` and
    /// `(Key::Minus, Some(Key::Minus))`.
    #[test]
    fn is_numpad_group_key_matches_only_the_keypad_physical_key() {
        assert!(is_numpad_group_key(Key::Plus, Some(Key::Plus)));
        assert!(is_numpad_group_key(Key::Minus, Some(Key::Minus)));
        // Main-row `+` (Shift+`=` on a US layout, physically `Equals`, or
        // the unshifted `+` on a Slovak/Czech layout, physically `Num1`).
        assert!(!is_numpad_group_key(Key::Plus, Some(Key::Equals)));
        assert!(!is_numpad_group_key(Key::Plus, Some(Key::Num1)));
        // Main-row `-` on a layout that puts it elsewhere than the US
        // position (Slovak/Czech/German/French), physically `Slash` here.
        assert!(!is_numpad_group_key(Key::Minus, Some(Key::Slash)));
        // No physical key reported by this platform at all.
        assert!(!is_numpad_group_key(Key::Plus, None));
        assert!(!is_numpad_group_key(Key::Minus, None));
    }

    /// F12.3: `map_command_line_key`'s five mapped keys - Tab (no modifiers)
    /// and the four Ctrl-only keys - each give the same command `map_key`
    /// gives them.
    #[test]
    fn map_command_line_key_maps_the_five_documented_keys() {
        assert_eq!(
            map_command_line_key(Key::Tab, Modifiers::NONE),
            Some(Command::SwitchPanel)
        );
        let ctrl = Modifiers::CTRL;
        assert_eq!(map_command_line_key(Key::PageUp, ctrl), Some(Command::GoUp));
        assert_eq!(
            map_command_line_key(Key::PageDown, ctrl),
            Some(Command::Enter)
        );
        assert_eq!(
            map_command_line_key(Key::Backslash, ctrl),
            Some(Command::GoRoot)
        );
        assert_eq!(
            map_command_line_key(Key::Comma, ctrl),
            Some(Command::OpenSettings)
        );
    }

    /// F12.3: every other key - plain typing, Backspace, Delete, Space,
    /// Insert, Enter (handled separately by `ui/mod.rs`, not through this
    /// function), and Ctrl+A (left entirely to the field) - is unmapped, so
    /// `ui/mod.rs::handle_command_line_keyboard` leaves it for the
    /// `TextEdit`.
    #[test]
    fn map_command_line_key_leaves_everything_else_to_the_field() {
        assert_eq!(map_command_line_key(Key::A, Modifiers::NONE), None);
        assert_eq!(map_command_line_key(Key::Backspace, Modifiers::NONE), None);
        assert_eq!(map_command_line_key(Key::Delete, Modifiers::NONE), None);
        assert_eq!(map_command_line_key(Key::Space, Modifiers::NONE), None);
        assert_eq!(map_command_line_key(Key::Insert, Modifiers::NONE), None);
        assert_eq!(map_command_line_key(Key::Enter, Modifiers::NONE), None);
        assert_eq!(map_command_line_key(Key::A, Modifiers::CTRL), None);
        assert_eq!(
            map_command_line_key(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT),
            None
        );
    }

    /// F8.7-F8.9: `map_search_key`'s four mapped keys, with `Modifiers::NONE`
    /// (the ordinary case, no Alt held).
    #[test]
    fn map_search_key_maps_the_four_documented_keys() {
        let none = Modifiers::NONE;
        assert_eq!(
            map_search_key(Key::Escape, none),
            Some(Command::QuickSearchClose)
        );
        assert_eq!(
            map_search_key(Key::Backspace, none),
            Some(Command::QuickSearchBackspace)
        );
        assert_eq!(
            map_search_key(Key::ArrowDown, none),
            Some(Command::QuickSearchNext)
        );
        assert_eq!(
            map_search_key(Key::ArrowUp, none),
            Some(Command::QuickSearchPrev)
        );
    }

    /// F8.2/Q25: Alt held makes no difference - typing can keep Alt held
    /// down the whole time.
    #[test]
    fn map_search_key_ignores_alt() {
        assert_eq!(
            map_search_key(Key::Escape, Modifiers::ALT),
            Some(Command::QuickSearchClose)
        );
        assert_eq!(
            map_search_key(Key::ArrowDown, Modifiers::ALT),
            Some(Command::QuickSearchNext)
        );
    }

    /// Q26: AltGr is reported as Ctrl+Alt on Windows - held Ctrl here must
    /// not be mistaken for one of the four mapped keys (or anything else).
    #[test]
    fn map_search_key_gives_none_with_shift_or_ctrl_held() {
        assert_eq!(map_search_key(Key::Escape, Modifiers::SHIFT), None);
        assert_eq!(map_search_key(Key::Backspace, Modifiers::CTRL), None);
        assert_eq!(
            map_search_key(Key::ArrowDown, Modifiers::CTRL | Modifiers::ALT),
            None
        );
    }

    /// Every other key (plain letters included - `handle_keyboard` reads
    /// those off `Event::Text` instead) is unmapped here.
    #[test]
    fn map_search_key_gives_none_for_other_keys() {
        assert_eq!(map_search_key(Key::A, Modifiers::NONE), None);
        assert_eq!(map_search_key(Key::Space, Modifiers::NONE), None);
        assert_eq!(map_search_key(Key::Enter, Modifiers::NONE), None);
        assert_eq!(map_search_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_search_key(Key::F4, Modifiers::NONE), None);
    }

    /// `alt_fallback_char`'s documented A-Z/Num0-9 mapping.
    #[test]
    fn alt_fallback_char_maps_letters_and_digits() {
        assert_eq!(alt_fallback_char(Key::A), Some('a'));
        assert_eq!(alt_fallback_char(Key::C), Some('c'));
        assert_eq!(alt_fallback_char(Key::Z), Some('z'));
        assert_eq!(alt_fallback_char(Key::Num0), Some('0'));
        assert_eq!(alt_fallback_char(Key::Num9), Some('9'));
    }

    /// F8.1: Alt with a key that produces no character (arrows, F-keys,
    /// Enter, Tab, Alt+F4) starts nothing.
    #[test]
    fn alt_fallback_char_is_none_for_non_character_keys() {
        assert_eq!(alt_fallback_char(Key::F4), None);
        assert_eq!(alt_fallback_char(Key::ArrowUp), None);
        assert_eq!(alt_fallback_char(Key::Enter), None);
        assert_eq!(alt_fallback_char(Key::Tab), None);
        assert_eq!(alt_fallback_char(Key::Space), None);
    }

    /// F20.1: Alt (only) + F1/F2 open the left/right drive menu, in
    /// `map_key`.
    #[test]
    fn alt_f1_and_alt_f2_open_the_drive_menus() {
        assert_eq!(
            map_key(Key::F1, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Left))
        );
        assert_eq!(
            map_key(Key::F2, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Right))
        );
    }

    /// F20.1: plain F2 (plain F1 now opens the Keyboard shortcuts window,
    /// F44.1/T217 - see `plain_f1_opens_key_help`), Shift+Alt, Ctrl+Alt
    /// (AltGr, Q26) and other Alt keys do nothing - `map_key`'s Alt branch is
    /// exact-Alt only, and Q71 keeps every other Alt key unmapped.
    #[test]
    fn f1_f2_without_exact_alt_and_other_alt_keys_give_none() {
        assert_eq!(
            map_key(Key::F1, Modifiers::NONE),
            Some(Command::ShowKeyHelp)
        );
        assert_eq!(map_key(Key::F2, Modifiers::NONE), None);
        assert_eq!(map_key(Key::F1, Modifiers::SHIFT | Modifiers::ALT), None);
        assert_eq!(map_key(Key::F1, Modifiers::CTRL | Modifiers::ALT), None);
        assert_eq!(map_key(Key::F3, Modifiers::ALT), None);
        assert_eq!(map_key(Key::F4, Modifiers::ALT), None);
    }

    /// F45.1 (T236): Alt+F5 now maps to `Command::Pack` - `map_key`'s Alt
    /// branch gains the `Key::F5 => Some(Command::Pack)` arm this task adds,
    /// replacing T235's placeholder `alt_f5_does_not_map_to_pack_yet`.
    /// Alt+F3, Alt+F4 (the OS close, never routed through `map_key` at all)
    /// and Alt+F6/Alt+F8 stay `None`, exactly as `f1_f2_without_exact_alt_and_
    /// other_alt_keys_give_none` already checks for F3/F4. Alt+F7 no longer
    /// stays `None` - see `alt_f7_maps_to_find_files` (T256).
    #[test]
    fn alt_f5_maps_to_pack() {
        assert_eq!(map_key(Key::F5, Modifiers::ALT), Some(Command::Pack));
        assert_eq!(map_key(Key::F6, Modifiers::ALT), None);
        assert_eq!(map_key(Key::F8, Modifiers::ALT), None);
        // Q259: Shift+Alt, Ctrl+Alt (AltGr) stay `None` for F5 too -
        // `matches_exact(Modifiers::ALT)` only.
        assert_eq!(map_key(Key::F5, Modifiers::SHIFT | Modifiers::ALT), None);
        assert_eq!(map_key(Key::F5, Modifiers::CTRL | Modifiers::ALT), None);
        assert_eq!(
            map_key(Key::F5, Modifiers::CTRL),
            Some(Command::SortBy(SortColumn::Date))
        );
        assert_eq!(map_key(Key::F5, Modifiers::NONE), Some(Command::Copy));
    }

    /// F50.1 (T256): Alt+F7 (exact) now maps to `Command::FindFiles`, in
    /// both `map_key` and `map_command_line_key` (Q306: the command line
    /// keeps its text either way - checked directly against `CommandLine`'s
    /// own text-preservation elsewhere, not here). Shift+Alt+F7, Ctrl+Alt+F7
    /// (AltGr) and the plain F7 mapping (`Command::MkDir`,
    /// `maps_every_documented_key`) are unchanged.
    #[test]
    fn alt_f7_maps_to_find_files() {
        assert_eq!(map_key(Key::F7, Modifiers::ALT), Some(Command::FindFiles));
        assert_eq!(map_key(Key::F7, Modifiers::SHIFT | Modifiers::ALT), None);
        assert_eq!(map_key(Key::F7, Modifiers::CTRL | Modifiers::ALT), None);
        assert_eq!(map_key(Key::F7, Modifiers::NONE), Some(Command::MkDir));

        assert_eq!(
            map_command_line_key(Key::F7, Modifiers::ALT),
            Some(Command::FindFiles)
        );
        assert_eq!(
            map_command_line_key(Key::F7, Modifiers::SHIFT | Modifiers::ALT),
            None
        );
        assert_eq!(
            map_command_line_key(Key::F7, Modifiers::CTRL | Modifiers::ALT),
            None
        );
        assert_eq!(map_command_line_key(Key::F7, Modifiers::NONE), None);
    }

    /// F20.1: `map_command_line_key` maps the same two drive-menu Alt keys,
    /// plus F50.1's Alt+F7 (`alt_f7_maps_to_find_files`, T256) - nothing
    /// else new. Plain F1 now opens the Keyboard shortcuts window (F44.1,
    /// T217) - see `plain_f1_opens_key_help`.
    #[test]
    fn map_command_line_key_maps_alt_f1_and_alt_f2() {
        assert_eq!(
            map_command_line_key(Key::F1, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Left))
        );
        assert_eq!(
            map_command_line_key(Key::F2, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Right))
        );
        assert_eq!(
            map_command_line_key(Key::F1, Modifiers::NONE),
            Some(Command::ShowKeyHelp)
        );
        assert_eq!(map_command_line_key(Key::F2, Modifiers::NONE), None);
        assert_eq!(
            map_command_line_key(Key::F1, Modifiers::SHIFT | Modifiers::ALT),
            None
        );
        assert_eq!(
            map_command_line_key(Key::F1, Modifiers::CTRL | Modifiers::ALT),
            None
        );
        assert_eq!(map_command_line_key(Key::F3, Modifiers::ALT), None);
    }

    /// F44.1 (T217): plain F1 (exact `Modifiers::NONE`) opens the Keyboard
    /// shortcuts window, in both `map_key` and `map_command_line_key`.
    #[test]
    fn plain_f1_opens_key_help() {
        assert_eq!(
            map_key(Key::F1, Modifiers::NONE),
            Some(Command::ShowKeyHelp)
        );
        assert_eq!(
            map_command_line_key(Key::F1, Modifiers::NONE),
            Some(Command::ShowKeyHelp)
        );
    }

    /// F44.1: Shift+F1, Ctrl+F1, Ctrl+Shift+F1 and Ctrl+Alt+F1 (AltGr, Q26)
    /// do nothing, in both `map_key` and `map_command_line_key` - only the
    /// exact-`NONE` and exact-`ALT` combinations give F1 a meaning.
    #[test]
    fn modified_f1_gives_none() {
        let combos = [
            Modifiers::SHIFT,
            Modifiers::CTRL,
            Modifiers::CTRL | Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::ALT,
        ];
        for mods in combos {
            assert_eq!(map_key(Key::F1, mods), None);
            assert_eq!(map_command_line_key(Key::F1, mods), None);
        }
    }

    /// F44.1/F20.1: Alt (only) + F1 still opens the left drive menu, unchanged
    /// by F44 - plain F1 and Alt+F1 are different exact-modifier branches.
    #[test]
    fn alt_f1_still_opens_the_left_drive_menu() {
        assert_eq!(
            map_key(Key::F1, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Left))
        );
    }

    /// F44.1: `is_key_help_key` is true only for plain F1 (exact
    /// `Modifiers::NONE`) - every other key, and F1 with any modifier, is
    /// `false`.
    #[test]
    fn is_key_help_key_matches_only_plain_f1() {
        assert!(is_key_help_key(Key::F1, Modifiers::NONE));
        assert!(!is_key_help_key(Key::F2, Modifiers::NONE));
        assert!(!is_key_help_key(Key::F1, Modifiers::ALT));
        assert!(!is_key_help_key(Key::F1, Modifiers::SHIFT));
        assert!(!is_key_help_key(Key::F1, Modifiers::CTRL));
        assert!(!is_key_help_key(
            Key::F1,
            Modifiers::CTRL | Modifiers::SHIFT
        ));
        assert!(!is_key_help_key(Key::F1, Modifiers::CTRL | Modifiers::ALT));
        assert!(!is_key_help_key(Key::Escape, Modifiers::NONE));
    }

    /// One bare key press, for [`consume_key_help_key`]'s own tests below -
    /// mirrors `viewer_view.rs`'s/`compare_view.rs`'s own test-only
    /// `key_event` helper.
    fn key_event(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// T220: [`consume_key_help_key`] finds and consumes a plain F1 event
    /// wherever it sits in the batch, leaving every other event (here, an
    /// F2 press before it) untouched for the caller's own key mapper to see
    /// afterward.
    #[test]
    fn consume_key_help_key_consumes_only_the_plain_f1_event() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            events: vec![
                key_event(Key::F2, Modifiers::NONE),
                key_event(Key::F1, Modifiers::NONE),
            ],
            ..Default::default()
        };
        let mut requested = false;
        let mut remaining_keys = Vec::new();
        let mut out = ctx.run_ui(input, |_ui| {
            requested = consume_key_help_key(&ctx);
            remaining_keys = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::Key { key, .. } => Some(*key),
                        _ => None,
                    })
                    .collect()
            });
        });
        out.textures_delta.clear();

        assert!(requested, "a plain F1 press must be found and reported");
        assert_eq!(
            remaining_keys,
            vec![Key::F2],
            "F1 is consumed; every other event in the same batch is left alone"
        );
    }

    /// T220: [`consume_key_help_key`] never matches F1 with any modifier
    /// held, nor any other plain key - mirrors [`is_key_help_key_matches_
    /// only_plain_f1`] through the actual event-consuming path the four
    /// windows call.
    #[test]
    fn consume_key_help_key_ignores_modified_f1_and_other_keys() {
        let ctx = egui::Context::default();
        for (key, mods) in [
            (Key::F1, Modifiers::ALT),
            (Key::F1, Modifiers::SHIFT),
            (Key::F1, Modifiers::CTRL),
            (Key::F2, Modifiers::NONE),
            (Key::Escape, Modifiers::NONE),
        ] {
            let input = egui::RawInput {
                events: vec![key_event(key, mods)],
                ..Default::default()
            };
            let mut requested = true;
            let mut out = ctx.run_ui(input, |_ui| {
                requested = consume_key_help_key(&ctx);
            });
            out.textures_delta.clear();
            assert!(
                !requested,
                "{key:?} with {mods:?} must not be treated as the key-help key"
            );
        }
    }

    /// F20.3: the full `map_drive_menu_key` table.
    #[test]
    fn map_drive_menu_key_table() {
        let none = Modifiers::NONE;
        assert_eq!(
            map_drive_menu_key(Key::ArrowUp, none),
            Some(Command::DriveMenuUp)
        );
        assert_eq!(
            map_drive_menu_key(Key::ArrowDown, none),
            Some(Command::DriveMenuDown)
        );
        assert_eq!(
            map_drive_menu_key(Key::Home, none),
            Some(Command::DriveMenuHome)
        );
        assert_eq!(
            map_drive_menu_key(Key::End, none),
            Some(Command::DriveMenuEnd)
        );
        assert_eq!(
            map_drive_menu_key(Key::Enter, none),
            Some(Command::DriveMenuChoose)
        );
        assert_eq!(
            map_drive_menu_key(Key::Escape, none),
            Some(Command::DriveMenuClose)
        );
        assert_eq!(
            map_drive_menu_key(Key::A, none),
            Some(Command::DriveMenuLetter('A'))
        );
        assert_eq!(
            map_drive_menu_key(Key::Z, none),
            Some(Command::DriveMenuLetter('Z'))
        );
        assert_eq!(
            map_drive_menu_key(Key::F1, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Left))
        );
        assert_eq!(
            map_drive_menu_key(Key::F2, Modifiers::ALT),
            Some(Command::DriveMenu(Side::Right))
        );
    }

    /// F20.3: everything else gives `None` in the drive menu - Shift+letters,
    /// digits, Tab, Space, the other Alt keys, and the Shift/Ctrl arrow
    /// combinations that mean something to the panels.
    #[test]
    fn map_drive_menu_key_gives_none_for_everything_else() {
        assert_eq!(map_drive_menu_key(Key::Num1, Modifiers::NONE), None);
        assert_eq!(map_drive_menu_key(Key::ArrowDown, Modifiers::SHIFT), None);
        assert_eq!(map_drive_menu_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_drive_menu_key(Key::Space, Modifiers::NONE), None);
        assert_eq!(map_drive_menu_key(Key::A, Modifiers::SHIFT), None);
        assert_eq!(map_drive_menu_key(Key::A, Modifiers::ALT), None);
        assert_eq!(map_drive_menu_key(Key::F3, Modifiers::ALT), None);
        assert_eq!(map_drive_menu_key(Key::F1, Modifiers::NONE), None);
        assert_eq!(map_drive_menu_key(Key::ArrowDown, Modifiers::CTRL), None);
    }

    /// F22.1: plain F3 views and plain F4 edits the cursor's file.
    #[test]
    fn plain_f3_and_f4_map_to_view_and_edit() {
        assert_eq!(map_key(Key::F3, Modifiers::NONE), Some(Command::View));
        assert_eq!(map_key(Key::F4, Modifiers::NONE), Some(Command::Edit));
    }

    /// F22.1: Shift, Alt and Ctrl+Alt with F3/F4 do nothing new (Alt+F4
    /// still closes the window, through F17, not through `map_key`). Ctrl
    /// (only) + F3/F4 now sorts (F28.2, T98) - see `ctrl_f3_to_f6_sort`.
    #[test]
    fn f3_and_f4_with_shift_alt_or_ctrl_alt_give_none() {
        for key in [Key::F3, Key::F4] {
            assert_eq!(map_key(key, Modifiers::SHIFT), None);
            assert_eq!(map_key(key, Modifiers::ALT), None);
            assert_eq!(map_key(key, Modifiers::CTRL | Modifiers::ALT), None);
            assert_eq!(map_key(key, Modifiers::SHIFT | Modifiers::ALT), None);
        }
    }

    /// F22.1/F12.3: the command line keeps F3/F4 for its field, so
    /// `map_command_line_key` gives them `None`, with or without modifiers.
    /// Ctrl (only) + F3/F4 now sorts even with the field focused (F28.2,
    /// Q140, T98) - see `ctrl_f3_to_f6_sort`.
    #[test]
    fn map_command_line_key_leaves_f3_and_f4_to_the_field() {
        for key in [Key::F3, Key::F4] {
            assert_eq!(map_command_line_key(key, Modifiers::NONE), None);
            assert_eq!(map_command_line_key(key, Modifiers::ALT), None);
            assert_eq!(map_command_line_key(key, Modifiers::SHIFT), None);
        }
    }

    /// F28.2 (T98): Ctrl (only) + F3/F4/F5/F6 sort the active panel by
    /// Name/Ext/Date/Size, in both `map_key` and `map_command_line_key` -
    /// including the mirrored `CTRL | COMMAND` combination real Windows key
    /// events carry (the same style as
    /// `ctrl_comma_opens_settings_with_mirrored_command_modifier`).
    #[test]
    fn ctrl_f3_to_f6_sort() {
        let cases = [
            (Key::F3, SortColumn::Name),
            (Key::F4, SortColumn::Ext),
            (Key::F5, SortColumn::Date),
            (Key::F6, SortColumn::Size),
        ];
        for (key, column) in cases {
            assert_eq!(map_key(key, Modifiers::CTRL), Some(Command::SortBy(column)));
            assert_eq!(
                map_key(key, Modifiers::CTRL | Modifiers::COMMAND),
                Some(Command::SortBy(column))
            );
            assert_eq!(
                map_command_line_key(key, Modifiers::CTRL),
                Some(Command::SortBy(column))
            );
            assert_eq!(
                map_command_line_key(key, Modifiers::CTRL | Modifiers::COMMAND),
                Some(Command::SortBy(column))
            );
        }
    }

    /// F28.2: Ctrl+Shift, Ctrl+Alt (AltGr), Shift and Alt with F3-F6 all
    /// give `None` in `map_key`, and plain F3-F6 still view/edit/copy/move
    /// (F22.1/F3.1/F4.1). F45.1 (T236): Alt (only) + F5 is the one exception
    /// now - it packs (`Command::Pack`), not `None` - checked separately,
    /// right below, by `alt_f5_maps_to_pack`.
    #[test]
    fn f3_to_f6_with_other_modifiers_give_none_and_plain_keep_their_meaning() {
        for key in [Key::F3, Key::F4, Key::F5, Key::F6] {
            assert_eq!(map_key(key, Modifiers::CTRL | Modifiers::SHIFT), None);
            assert_eq!(map_key(key, Modifiers::CTRL | Modifiers::ALT), None);
            assert_eq!(map_key(key, Modifiers::SHIFT), None);
        }
        for key in [Key::F3, Key::F4, Key::F6] {
            assert_eq!(map_key(key, Modifiers::ALT), None);
        }
        assert_eq!(map_key(Key::F3, Modifiers::NONE), Some(Command::View));
        assert_eq!(map_key(Key::F4, Modifiers::NONE), Some(Command::Edit));
        assert_eq!(map_key(Key::F5, Modifiers::NONE), Some(Command::Copy));
        assert_eq!(map_key(Key::F6, Modifiers::NONE), Some(Command::Move));
    }

    /// F28.2: while a quick search, the drive menu or the bookmark popup is
    /// open, none of their own key functions map Ctrl+F3-Ctrl+F6 - those
    /// functions simply have no case for them, not because of any added
    /// exclusion. `handle_keyboard`'s fall-through to `map_key` (F8.11) is
    /// what then runs the sort while a search is open; the drive menu and
    /// bookmark popup take every key instead (5.8/5.10 "Keyboard"), so
    /// `None` here is the end of the story for them.
    #[test]
    fn search_drive_menu_and_bookmark_menu_do_not_map_ctrl_f3_to_f6() {
        for key in [Key::F3, Key::F4, Key::F5, Key::F6] {
            assert_eq!(map_search_key(key, Modifiers::CTRL), None);
            assert_eq!(map_drive_menu_key(key, Modifiers::CTRL), None);
            assert_eq!(map_bookmark_menu_key(key, Modifiers::CTRL), None);
        }
    }

    /// F24.1: Ctrl (only) + D opens/closes the bookmark popup, in both
    /// `map_key` and `map_command_line_key` - including the mirrored
    /// `CTRL | COMMAND` combination real Windows key events carry (the same
    /// style as `ctrl_comma_opens_settings_with_mirrored_command_modifier`).
    #[test]
    fn ctrl_d_opens_the_bookmark_menu() {
        assert_eq!(
            map_key(Key::D, Modifiers::CTRL),
            Some(Command::BookmarkMenu)
        );
        assert_eq!(
            map_key(Key::D, Modifiers::CTRL | Modifiers::COMMAND),
            Some(Command::BookmarkMenu)
        );
        assert_eq!(
            map_command_line_key(Key::D, Modifiers::CTRL),
            Some(Command::BookmarkMenu)
        );
        assert_eq!(
            map_command_line_key(Key::D, Modifiers::CTRL | Modifiers::COMMAND),
            Some(Command::BookmarkMenu)
        );
    }

    /// F24.1: "Only Ctrl alone counts" - plain `d` (F12.2's command line),
    /// Alt+D (F8.1's quick search) and Shift+Ctrl+D/Ctrl+Alt+D (AltGr) all
    /// give `None` in `map_key`, so none of them is mistaken for the
    /// bookmark shortcut.
    #[test]
    fn d_without_exact_ctrl_gives_none_in_map_key() {
        assert_eq!(map_key(Key::D, Modifiers::NONE), None);
        assert_eq!(map_key(Key::D, Modifiers::ALT), None);
        assert_eq!(map_key(Key::D, Modifiers::CTRL | Modifiers::SHIFT), None);
        assert_eq!(map_key(Key::D, Modifiers::CTRL | Modifiers::ALT), None);
    }

    /// F24.3/5.10: the full `map_bookmark_menu_key` table.
    #[test]
    fn map_bookmark_menu_key_table() {
        let none = Modifiers::NONE;
        assert_eq!(
            map_bookmark_menu_key(Key::ArrowUp, none),
            Some(Command::BookmarkUp)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::ArrowDown, none),
            Some(Command::BookmarkDown)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::Home, none),
            Some(Command::BookmarkHome)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::End, none),
            Some(Command::BookmarkEnd)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::Enter, none),
            Some(Command::BookmarkJump)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::Escape, none),
            Some(Command::BookmarkClose)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::Insert, none),
            Some(Command::BookmarkAdd)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::Delete, none),
            Some(Command::BookmarkRemove)
        );
        let ctrl = Modifiers::CTRL;
        assert_eq!(
            map_bookmark_menu_key(Key::ArrowUp, ctrl),
            Some(Command::BookmarkMoveUp)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::ArrowDown, ctrl),
            Some(Command::BookmarkMoveDown)
        );
        assert_eq!(
            map_bookmark_menu_key(Key::D, ctrl),
            Some(Command::BookmarkMenu)
        );
    }

    /// F24.3: everything else gives `None` - Tab, Space, a plain letter,
    /// Shift+Up (no Select* equivalent inside the popup) and Alt+F1/Alt+F2
    /// (no drive menu while the popup is open).
    #[test]
    fn map_bookmark_menu_key_gives_none_for_everything_else() {
        assert_eq!(map_bookmark_menu_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_bookmark_menu_key(Key::Space, Modifiers::NONE), None);
        assert_eq!(map_bookmark_menu_key(Key::A, Modifiers::NONE), None);
        assert_eq!(map_bookmark_menu_key(Key::ArrowUp, Modifiers::SHIFT), None);
        assert_eq!(
            map_bookmark_menu_key(Key::F1, Modifiers::ALT),
            None,
            "Alt+F1 must not open the drive menu while the bookmark popup is open"
        );
        assert_eq!(map_bookmark_menu_key(Key::F2, Modifiers::ALT), None);
    }

    /// F24.1/5.10: the drive menu's own key table does not accidentally
    /// respond to Ctrl+D - the bookmark popup takes it instead (and at most
    /// one of the two is ever open).
    #[test]
    fn map_drive_menu_key_does_not_map_ctrl_d() {
        assert_eq!(map_drive_menu_key(Key::D, Modifiers::CTRL), None);
    }

    /// F30.3 (T101): Ctrl (only) + Up/Down open the history popup, in both
    /// `map_key` and `map_command_line_key` - including the mirrored
    /// `CTRL | COMMAND` combination real Windows key events carry (the same
    /// style as `ctrl_comma_opens_settings_with_mirrored_command_modifier`).
    #[test]
    fn ctrl_up_and_down_open_the_history_popup() {
        for mods in [Modifiers::CTRL, Modifiers::CTRL | Modifiers::COMMAND] {
            assert_eq!(map_key(Key::ArrowUp, mods), Some(Command::HistoryMenu));
            assert_eq!(map_key(Key::ArrowDown, mods), Some(Command::HistoryMenu));
            assert_eq!(
                map_command_line_key(Key::ArrowUp, mods),
                Some(Command::HistoryMenu)
            );
            assert_eq!(
                map_command_line_key(Key::ArrowDown, mods),
                Some(Command::HistoryMenu)
            );
        }
    }

    /// F30.3: "Only Ctrl alone counts. Shift+Ctrl and Ctrl+Alt (AltGr) with
    /// Up/Down do nothing new." Plain Up/Down and Shift+Up/Down keep their
    /// pre-F30 meanings.
    #[test]
    fn shift_ctrl_and_ctrl_alt_up_down_give_none_and_plain_keep_their_meaning() {
        for key in [Key::ArrowUp, Key::ArrowDown] {
            assert_eq!(map_key(key, Modifiers::CTRL | Modifiers::SHIFT), None);
            assert_eq!(map_key(key, Modifiers::CTRL | Modifiers::ALT), None);
        }
        assert_eq!(
            map_key(Key::ArrowUp, Modifiers::NONE),
            Some(Command::CursorUp)
        );
        assert_eq!(
            map_key(Key::ArrowDown, Modifiers::NONE),
            Some(Command::CursorDown)
        );
        assert_eq!(
            map_key(Key::ArrowUp, Modifiers::SHIFT),
            Some(Command::SelectUp)
        );
        assert_eq!(
            map_key(Key::ArrowDown, Modifiers::SHIFT),
            Some(Command::SelectDown)
        );
    }

    /// F30.6/5.17: the full `map_history_menu_key` table - NONE or CTRL
    /// (exactly) map Up/Down to `HistoryOlder`/`HistoryNewer`, and only NONE
    /// maps Enter/Escape to `HistoryChoose`/`HistoryClose`.
    #[test]
    fn map_history_menu_key_table() {
        let none = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        assert_eq!(
            map_history_menu_key(Key::ArrowUp, none),
            Some(Command::HistoryOlder)
        );
        assert_eq!(
            map_history_menu_key(Key::ArrowDown, none),
            Some(Command::HistoryNewer)
        );
        assert_eq!(
            map_history_menu_key(Key::ArrowUp, ctrl),
            Some(Command::HistoryOlder)
        );
        assert_eq!(
            map_history_menu_key(Key::ArrowDown, ctrl),
            Some(Command::HistoryNewer)
        );
        assert_eq!(
            map_history_menu_key(Key::Enter, none),
            Some(Command::HistoryChoose)
        );
        assert_eq!(
            map_history_menu_key(Key::Escape, none),
            Some(Command::HistoryClose)
        );
    }

    /// F30.6: everything else gives `None` - Tab, Space, a plain letter,
    /// Home, End, Insert, Delete, Backspace, Shift+Up, Alt+F1 and Ctrl+D (no
    /// drive menu, no bookmark popup, no editing keys here - those go to the
    /// field, F30.5), and Enter/Escape are not mapped with Ctrl held either.
    #[test]
    fn map_history_menu_key_gives_none_for_everything_else() {
        assert_eq!(map_history_menu_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::Space, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::A, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::Home, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::End, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::Insert, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::Delete, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::Backspace, Modifiers::NONE), None);
        assert_eq!(map_history_menu_key(Key::ArrowUp, Modifiers::SHIFT), None);
        assert_eq!(map_history_menu_key(Key::F1, Modifiers::ALT), None);
        assert_eq!(map_history_menu_key(Key::D, Modifiers::CTRL), None);
        assert_eq!(map_history_menu_key(Key::Enter, Modifiers::CTRL), None);
        assert_eq!(map_history_menu_key(Key::Escape, Modifiers::CTRL), None);
    }

    /// F36.5/T131: the full `map_viewer_key` table - plain F2/Esc/arrows/
    /// PageUp/PageDown, and Home/End both plain and Ctrl-only.
    #[test]
    fn map_viewer_key_table() {
        let none = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        assert_eq!(
            map_viewer_key(Key::F2, none),
            Some(ViewerAction::ToggleMode)
        );
        assert_eq!(map_viewer_key(Key::Escape, none), Some(ViewerAction::Close));
        assert_eq!(
            map_viewer_key(Key::ArrowUp, none),
            Some(ViewerAction::LineUp)
        );
        assert_eq!(
            map_viewer_key(Key::ArrowDown, none),
            Some(ViewerAction::LineDown)
        );
        assert_eq!(
            map_viewer_key(Key::PageUp, none),
            Some(ViewerAction::PageUp)
        );
        assert_eq!(
            map_viewer_key(Key::PageDown, none),
            Some(ViewerAction::PageDown)
        );
        assert_eq!(map_viewer_key(Key::Home, none), Some(ViewerAction::Top));
        assert_eq!(map_viewer_key(Key::End, none), Some(ViewerAction::Bottom));
        assert_eq!(map_viewer_key(Key::Home, ctrl), Some(ViewerAction::Top));
        assert_eq!(map_viewer_key(Key::End, ctrl), Some(ViewerAction::Bottom));
        assert_eq!(
            map_viewer_key(Key::ArrowLeft, none),
            Some(ViewerAction::ScrollLeft),
            "T142 (F36 Finding 41): plain Left is Hex mode's sideways scroll"
        );
        assert_eq!(
            map_viewer_key(Key::ArrowRight, none),
            Some(ViewerAction::ScrollRight)
        );
    }

    /// F36.5/T131: "Any other key does nothing" - F3/F4 (so a viewer can
    /// never open another viewer or an editor from inside itself), Tab,
    /// Enter, Alt+F2 and Shift+F2 all give `None`.
    #[test]
    fn map_viewer_key_gives_none_for_everything_else() {
        assert_eq!(map_viewer_key(Key::F3, Modifiers::NONE), None);
        assert_eq!(map_viewer_key(Key::F4, Modifiers::NONE), None);
        assert_eq!(map_viewer_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_viewer_key(Key::Enter, Modifiers::NONE), None);
        assert_eq!(map_viewer_key(Key::F2, Modifiers::ALT), None);
        assert_eq!(map_viewer_key(Key::F2, Modifiers::SHIFT), None);
        // T220: unchanged by F1 now being intercepted, before this function
        // ever sees it, by `viewer_view::show_one`'s own `consume_key_help_
        // key` call - `map_viewer_key` itself still gives `None` for plain
        // F1 if ever called with it directly.
        assert_eq!(map_viewer_key(Key::F1, Modifiers::NONE), None);
    }

    /// F30.3/5.17: the other three popups' own key functions are unaffected
    /// by F30 - `map_drive_menu_key` still has no case for Ctrl+Up (so it
    /// gives `None`, consumed and ignored per F30.3's "While the drive menu
    /// is open they do nothing"), `map_bookmark_menu_key` still moves the
    /// highlighted bookmark, and `map_search_key` still gives `None` (so
    /// `handle_keyboard`'s fall-through to `map_key` is what opens the
    /// history popup and closes the search, F30.9).
    #[test]
    fn the_other_three_popups_own_key_functions_are_unaffected_by_history() {
        assert_eq!(map_drive_menu_key(Key::ArrowUp, Modifiers::CTRL), None);
        assert_eq!(
            map_bookmark_menu_key(Key::ArrowUp, Modifiers::CTRL),
            Some(Command::BookmarkMoveUp)
        );
        assert_eq!(map_search_key(Key::ArrowUp, Modifiers::CTRL), None);
    }

    /// F37.1/Q179 (T155): Shift (only) + F2 opens a compare window, and
    /// `map_command_line_key` does not map it (the field keeps the key
    /// while it has focus, like F3/F4, F22.1).
    #[test]
    fn shift_f2_opens_a_compare_window() {
        assert_eq!(map_key(Key::F2, Modifiers::SHIFT), Some(Command::Compare));
        assert_eq!(map_command_line_key(Key::F2, Modifiers::SHIFT), None);
    }

    /// F37.1: Shift+F2 is still unmapped with any other modifier combination
    /// added on top (Shift+Alt, Ctrl+Shift, Ctrl+Alt/AltGr) - only the exact
    /// Shift (only) combination opens a compare window.
    #[test]
    fn f2_without_exact_shift_gives_none_in_map_key() {
        assert_eq!(map_key(Key::F2, Modifiers::NONE), None);
        assert_eq!(map_key(Key::F2, Modifiers::SHIFT | Modifiers::ALT), None);
        assert_eq!(map_key(Key::F2, Modifiers::SHIFT | Modifiers::CTRL), None);
        assert_eq!(map_key(Key::F2, Modifiers::CTRL | Modifiers::ALT), None);
    }

    /// F37.10/T155: the full `map_compare_key` table - plain F2/Esc/arrows/
    /// PageUp/PageDown/N/P/Left/Right, and Home/End both plain and
    /// Ctrl-only.
    #[test]
    fn map_compare_key_table() {
        let none = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        assert_eq!(
            map_compare_key(Key::F2, none),
            Some(CompareAction::ToggleMode)
        );
        assert_eq!(
            map_compare_key(Key::Escape, none),
            Some(CompareAction::Close)
        );
        assert_eq!(
            map_compare_key(Key::ArrowUp, none),
            Some(CompareAction::LineUp)
        );
        assert_eq!(
            map_compare_key(Key::ArrowDown, none),
            Some(CompareAction::LineDown)
        );
        assert_eq!(
            map_compare_key(Key::PageUp, none),
            Some(CompareAction::PageUp)
        );
        assert_eq!(
            map_compare_key(Key::PageDown, none),
            Some(CompareAction::PageDown)
        );
        assert_eq!(map_compare_key(Key::Home, none), Some(CompareAction::Top));
        assert_eq!(map_compare_key(Key::End, none), Some(CompareAction::Bottom));
        assert_eq!(map_compare_key(Key::Home, ctrl), Some(CompareAction::Top));
        assert_eq!(map_compare_key(Key::End, ctrl), Some(CompareAction::Bottom));
        assert_eq!(map_compare_key(Key::N, none), Some(CompareAction::NextDiff));
        assert_eq!(map_compare_key(Key::P, none), Some(CompareAction::PrevDiff));
        assert_eq!(
            map_compare_key(Key::ArrowLeft, none),
            Some(CompareAction::ScrollLeft)
        );
        assert_eq!(
            map_compare_key(Key::ArrowRight, none),
            Some(CompareAction::ScrollRight)
        );
    }

    /// F37.10: "Tab and every other key do nothing" - F3/F4/Tab/Shift+F2 (so
    /// a compare window can never open another viewer or compare window
    /// from inside itself), Enter and Space all give `None`.
    #[test]
    fn map_compare_key_gives_none_for_everything_else() {
        assert_eq!(map_compare_key(Key::F3, Modifiers::NONE), None);
        assert_eq!(map_compare_key(Key::F4, Modifiers::NONE), None);
        assert_eq!(map_compare_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_compare_key(Key::F2, Modifiers::SHIFT), None);
        assert_eq!(map_compare_key(Key::Enter, Modifiers::NONE), None);
        assert_eq!(map_compare_key(Key::Space, Modifiers::NONE), None);
        // T220: unchanged by F1 now being intercepted, before this function
        // ever sees it, by `compare_view::show_one`'s own `consume_key_help_
        // key` call - `map_compare_key` itself still gives `None` for plain
        // F1 if ever called with it directly.
        assert_eq!(map_compare_key(Key::F1, Modifiers::NONE), None);
    }

    /// F44.6/T218: the full `map_key_help_key` table - plain Up/Down/
    /// PageUp/PageDown/Home/End/Esc.
    #[test]
    fn map_key_help_key_table() {
        let none = Modifiers::NONE;
        assert_eq!(
            map_key_help_key(Key::ArrowUp, none),
            Some(KeyHelpAction::LineUp)
        );
        assert_eq!(
            map_key_help_key(Key::ArrowDown, none),
            Some(KeyHelpAction::LineDown)
        );
        assert_eq!(
            map_key_help_key(Key::PageUp, none),
            Some(KeyHelpAction::PageUp)
        );
        assert_eq!(
            map_key_help_key(Key::PageDown, none),
            Some(KeyHelpAction::PageDown)
        );
        assert_eq!(map_key_help_key(Key::Home, none), Some(KeyHelpAction::Top));
        assert_eq!(
            map_key_help_key(Key::End, none),
            Some(KeyHelpAction::Bottom)
        );
        assert_eq!(
            map_key_help_key(Key::Escape, none),
            Some(KeyHelpAction::Close)
        );
    }

    /// F44.6: "Tab, Enter, F1 and every other key do nothing" - plain Tab,
    /// Enter and F1 (so the window cannot reopen or close itself through
    /// `ShowKeyHelp`'s own dispatch), and every key with a modifier held,
    /// give `None`.
    #[test]
    fn map_key_help_key_gives_none_for_tab_enter_f1_and_modified_keys() {
        assert_eq!(map_key_help_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_key_help_key(Key::Enter, Modifiers::NONE), None);
        assert_eq!(map_key_help_key(Key::F1, Modifiers::NONE), None);
        for key in [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
            Key::Escape,
        ] {
            assert_eq!(map_key_help_key(key, Modifiers::SHIFT), None);
            assert_eq!(map_key_help_key(key, Modifiers::CTRL), None);
            assert_eq!(map_key_help_key(key, Modifiers::ALT), None);
        }
    }

    /// F50.4/T258: the full `map_find_key` table - plain Up/Down/PageUp/
    /// PageDown/Home/End/Enter/Esc.
    #[test]
    fn map_find_key_table() {
        let none = Modifiers::NONE;
        assert_eq!(map_find_key(Key::ArrowUp, none), Some(FindAction::Up));
        assert_eq!(map_find_key(Key::ArrowDown, none), Some(FindAction::Down));
        assert_eq!(map_find_key(Key::PageUp, none), Some(FindAction::PageUp));
        assert_eq!(
            map_find_key(Key::PageDown, none),
            Some(FindAction::PageDown)
        );
        assert_eq!(map_find_key(Key::Home, none), Some(FindAction::Home));
        assert_eq!(map_find_key(Key::End, none), Some(FindAction::End));
        assert_eq!(map_find_key(Key::Enter, none), Some(FindAction::Enter));
        assert_eq!(map_find_key(Key::Escape, none), Some(FindAction::Close));
    }

    /// F50.4: "plain keys only" - every one of `map_find_key`'s keys gives
    /// `None` once Shift, Ctrl or Alt is held, and an unrelated plain key
    /// (Tab, F1) also gives `None`.
    #[test]
    fn map_find_key_gives_none_for_modified_or_unrelated_keys() {
        assert_eq!(map_find_key(Key::Tab, Modifiers::NONE), None);
        assert_eq!(map_find_key(Key::F1, Modifiers::NONE), None);
        for key in [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
            Key::Enter,
            Key::Escape,
        ] {
            assert_eq!(map_find_key(key, Modifiers::SHIFT), None);
            assert_eq!(map_find_key(key, Modifiers::CTRL), None);
            assert_eq!(map_find_key(key, Modifiers::ALT), None);
        }
    }

    /// T221 (F44 deferred follow-up): `map_command_line_enter_esc_key`'s
    /// plain Enter/Esc, and `None` for every other key or modified Enter/Esc,
    /// mirroring the exact-`NONE` guard `handle_command_line_keyboard`
    /// already checked these two keys with before this function existed.
    #[test]
    fn map_command_line_enter_esc_key_table() {
        let none = Modifiers::NONE;
        assert_eq!(
            map_command_line_enter_esc_key(Key::Enter, none),
            Some(CommandLineEnterEscAction::Enter)
        );
        assert_eq!(
            map_command_line_enter_esc_key(Key::Escape, none),
            Some(CommandLineEnterEscAction::Escape)
        );
        assert_eq!(map_command_line_enter_esc_key(Key::Tab, none), None);
        assert_eq!(
            map_command_line_enter_esc_key(Key::Enter, Modifiers::SHIFT),
            None
        );
        assert_eq!(
            map_command_line_enter_esc_key(Key::Escape, Modifiers::ALT),
            None
        );
    }

    /// T221: `map_path_field_key`'s plain Enter/Esc/Tab, and `None` for
    /// everything else - mirrors the exact-`NONE` guard `handle_path_edit_
    /// keyboard` already checked these three keys with.
    #[test]
    fn map_path_field_key_table() {
        let none = Modifiers::NONE;
        assert_eq!(
            map_path_field_key(Key::Enter, none),
            Some(PathFieldKeyAction::Enter)
        );
        assert_eq!(
            map_path_field_key(Key::Escape, none),
            Some(PathFieldKeyAction::Escape)
        );
        assert_eq!(
            map_path_field_key(Key::Tab, none),
            Some(PathFieldKeyAction::Tab)
        );
        assert_eq!(map_path_field_key(Key::A, none), None);
        assert_eq!(map_path_field_key(Key::Enter, Modifiers::CTRL), None);
        assert_eq!(map_path_field_key(Key::Tab, Modifiers::SHIFT), None);
    }

    /// T221: `map_dialog_key`'s plain Enter/Esc. Unlike every other `map_*`
    /// function in this module, Ctrl/Command is the only thing that blocks a
    /// match - Shift and/or Alt held alongside still match, mirroring
    /// `egui::InputState::consume_key`'s own `Modifiers::matches_logically`,
    /// which is what `ui/mod.rs::handle_keyboard`'s dialog step always used
    /// for these two keys, even before this function existed.
    #[test]
    fn map_dialog_key_matches_logically() {
        assert_eq!(
            map_dialog_key(Key::Enter, Modifiers::NONE),
            Some(DialogKeyAction::Enter)
        );
        assert_eq!(
            map_dialog_key(Key::Escape, Modifiers::NONE),
            Some(DialogKeyAction::Escape)
        );
        // Shift and/or Alt held alongside still match (matches_logically).
        assert_eq!(
            map_dialog_key(Key::Enter, Modifiers::SHIFT),
            Some(DialogKeyAction::Enter)
        );
        assert_eq!(
            map_dialog_key(Key::Escape, Modifiers::ALT),
            Some(DialogKeyAction::Escape)
        );
        assert_eq!(
            map_dialog_key(Key::Enter, Modifiers::SHIFT | Modifiers::ALT),
            Some(DialogKeyAction::Enter)
        );
        // Ctrl (including the mirrored `CTRL | COMMAND` form real Windows
        // events carry) blocks the match.
        assert_eq!(map_dialog_key(Key::Enter, Modifiers::CTRL), None);
        assert_eq!(
            map_dialog_key(Key::Escape, Modifiers::CTRL | Modifiers::COMMAND),
            None
        );
        assert_eq!(map_dialog_key(Key::Tab, Modifiers::NONE), None);
    }

    /// T221: `map_settings_key` matches the same `matches_logically` way as
    /// `map_dialog_key` - see that test's own comment.
    #[test]
    fn map_settings_key_matches_logically() {
        assert_eq!(
            map_settings_key(Key::Enter, Modifiers::NONE),
            Some(SettingsKeyAction::Enter)
        );
        assert_eq!(
            map_settings_key(Key::Escape, Modifiers::NONE),
            Some(SettingsKeyAction::Escape)
        );
        assert_eq!(
            map_settings_key(Key::Enter, Modifiers::SHIFT | Modifiers::ALT),
            Some(SettingsKeyAction::Enter)
        );
        assert_eq!(map_settings_key(Key::Enter, Modifiers::CTRL), None);
        assert_eq!(map_settings_key(Key::Tab, Modifiers::NONE), None);
    }

    /// T221: `map_queue_key` matches the same `matches_logically` way as
    /// `map_dialog_key` - see that test's own comment. Only Esc has a
    /// meaning here.
    #[test]
    fn map_queue_key_matches_logically() {
        assert_eq!(
            map_queue_key(Key::Escape, Modifiers::NONE),
            Some(QueueKeyAction::Escape)
        );
        assert_eq!(
            map_queue_key(Key::Escape, Modifiers::SHIFT | Modifiers::ALT),
            Some(QueueKeyAction::Escape)
        );
        assert_eq!(map_queue_key(Key::Escape, Modifiers::CTRL), None);
        assert_eq!(map_queue_key(Key::Enter, Modifiers::NONE), None);
    }

    /// F8.1/T221: `is_quick_search_arm_key` arms on Alt held with Ctrl not
    /// held and the key not Space - the documented "Alt+letter, Alt+digit"
    /// chords, but (deliberately, see this function's own doc comment) also
    /// other Alt combinations that never actually produce a quick-search
    /// character.
    #[test]
    fn is_quick_search_arm_key_table() {
        assert!(is_quick_search_arm_key(Key::C, Modifiers::ALT));
        assert!(is_quick_search_arm_key(Key::Num5, Modifiers::ALT));
        // Shift+Alt also arms (F8.2 never excludes Shift here).
        assert!(is_quick_search_arm_key(
            Key::C,
            Modifiers::SHIFT | Modifiers::ALT
        ));
        // Broader than the documented row, but harmless - alt_fallback_char
        // gives None for these, so arming has no observable effect.
        assert!(is_quick_search_arm_key(Key::F9, Modifiers::ALT));
        assert!(is_quick_search_arm_key(Key::Backspace, Modifiers::ALT));
        // Alt+Space never arms (reserved for the OS system menu).
        assert!(!is_quick_search_arm_key(Key::Space, Modifiers::ALT));
        // AltGr (Ctrl+Alt on Windows) never arms.
        assert!(!is_quick_search_arm_key(
            Key::C,
            Modifiers::CTRL | Modifiers::ALT
        ));
        // No Alt held: never arms.
        assert!(!is_quick_search_arm_key(Key::C, Modifiers::NONE));
    }

    /// Independent T221 acceptance check (tester, not the programmer's own
    /// tests above): `is_quick_search_arm_key`'s exact boundary one more
    /// time, with real punctuation keys rather than only the letter/digit/
    /// non-character examples the programmer's own `is_quick_search_arm_key_
    /// table` already used - Alt+Minus, Alt+Comma and Alt+Equals all arm,
    /// confirming the function's own doc comment's claim that Alt does not
    /// suppress text production for punctuation either (not just letters/
    /// digits). `alt_c_with_text_event_opens_search_with_c`-style end-to-end
    /// coverage (a real `Event::Text` actually reaching the panel and
    /// opening a quick search with that punctuation character) lives in
    /// `ui/mod.rs`'s own test module, next to that exact test, since this
    /// module has no `AppState`/`handle_panel_keyboard` to drive the real
    /// dispatch through.
    #[test]
    fn is_quick_search_arm_key_arms_on_alt_punctuation() {
        assert!(is_quick_search_arm_key(Key::Minus, Modifiers::ALT));
        assert!(is_quick_search_arm_key(Key::Comma, Modifiers::ALT));
        assert!(is_quick_search_arm_key(Key::Equals, Modifiers::ALT));
        // Ctrl held alongside still blocks arming for these too (AltGr).
        assert!(!is_quick_search_arm_key(
            Key::Minus,
            Modifiers::CTRL | Modifiers::ALT
        ));
    }

    /// The 8 possible (shift, ctrl, alt) boolean combinations, independent of
    /// `key_help.rs::tests::all_modifier_sets` (which only lists 7 - it is
    /// missing Ctrl+Shift+Alt entirely, see this task's own report) - used by
    /// every exhaustive table below to check each of the 5 T221 mapper
    /// functions against every modifier combination the chord's own
    /// matching rule (`matches_exact`/`matches_logically`) could possibly
    /// treat differently, not just the handful of combinations the
    /// programmer's own tests above already tried.
    fn eight_modifier_combos() -> [Modifiers; 8] {
        [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::CTRL,
            Modifiers::ALT,
            Modifiers::SHIFT | Modifiers::CTRL,
            Modifiers::SHIFT | Modifiers::ALT,
            Modifiers::CTRL | Modifiers::ALT,
            Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT,
        ]
    }

    /// Whether `mods` is bare `Modifiers::NONE` under `matches_exact` -
    /// spelled out independently (not by calling `Modifiers::matches_exact`
    /// itself) so this table is a genuine independent check of
    /// `map_command_line_enter_esc_key`/`map_path_field_key`'s own exact-NONE
    /// guard, not a tautology that would pass even if that guard were
    /// swapped for something else that happened to agree with
    /// `matches_exact` by coincidence.
    fn is_bare_none(mods: Modifiers) -> bool {
        !mods.shift && !mods.ctrl && !mods.alt && !mods.command && !mods.mac_cmd
    }

    /// Whether `mods` has Ctrl (or the mirrored Command bit) unheld - the
    /// `matches_logically(Modifiers::NONE)` rule `map_dialog_key`/
    /// `map_settings_key`/`map_queue_key` use, spelled out independently of
    /// `Modifiers::matches_logically` itself for the same reason
    /// `is_bare_none` is spelled out independently above.
    fn is_logically_none(mods: Modifiers) -> bool {
        !mods.ctrl && !mods.command
    }

    /// T221 acceptance check 1 of 5: `map_command_line_enter_esc_key`'s
    /// Enter/Escape (and Tab, which it never maps at all) against all 8
    /// modifier combinations - `Some` only for the bare-`NONE` combination,
    /// `None` for the other 7, exactly matching `matches_exact`.
    #[test]
    fn map_command_line_enter_esc_key_matches_exact_over_all_eight_combos() {
        for mods in eight_modifier_combos() {
            let expect_enter = if is_bare_none(mods) {
                Some(CommandLineEnterEscAction::Enter)
            } else {
                None
            };
            let expect_escape = if is_bare_none(mods) {
                Some(CommandLineEnterEscAction::Escape)
            } else {
                None
            };
            assert_eq!(
                map_command_line_enter_esc_key(Key::Enter, mods),
                expect_enter,
                "Enter/{mods:?}"
            );
            assert_eq!(
                map_command_line_enter_esc_key(Key::Escape, mods),
                expect_escape,
                "Escape/{mods:?}"
            );
            // Tab is never mapped here (the command line's own Tab meaning
            // comes from `map_command_line_key` instead), regardless of
            // modifiers.
            assert_eq!(map_command_line_enter_esc_key(Key::Tab, mods), None);
        }
    }

    /// T221 acceptance check 2 of 5: `map_path_field_key`'s Enter/Escape/Tab
    /// against all 8 modifier combinations - `Some` only for bare `NONE`.
    #[test]
    fn map_path_field_key_matches_exact_over_all_eight_combos() {
        for mods in eight_modifier_combos() {
            let bare = is_bare_none(mods);
            assert_eq!(
                map_path_field_key(Key::Enter, mods),
                bare.then_some(PathFieldKeyAction::Enter),
                "Enter/{mods:?}"
            );
            assert_eq!(
                map_path_field_key(Key::Escape, mods),
                bare.then_some(PathFieldKeyAction::Escape),
                "Escape/{mods:?}"
            );
            assert_eq!(
                map_path_field_key(Key::Tab, mods),
                bare.then_some(PathFieldKeyAction::Tab),
                "Tab/{mods:?}"
            );
        }
    }

    /// T221 acceptance check 3 of 5: `map_dialog_key`'s Enter/Escape against
    /// all 8 modifier combinations - `Some` whenever Ctrl (and the mirrored
    /// Command bit) is unheld, regardless of Shift/Alt, exactly matching
    /// `matches_logically`. This is the direct, independent counterpart to
    /// `key_help.rs`'s `Chords::KeysLogicalNone` coverage machinery: see this
    /// task's report for the dedicated test proving that machinery itself
    /// would catch a regression to `matches_exact`.
    #[test]
    fn map_dialog_key_matches_logically_over_all_eight_combos() {
        for mods in eight_modifier_combos() {
            let logical = is_logically_none(mods);
            assert_eq!(
                map_dialog_key(Key::Enter, mods),
                logical.then_some(DialogKeyAction::Enter),
                "Enter/{mods:?}"
            );
            assert_eq!(
                map_dialog_key(Key::Escape, mods),
                logical.then_some(DialogKeyAction::Escape),
                "Escape/{mods:?}"
            );
        }
        // The mirrored real-Windows form (Ctrl also sets Command) blocks the
        // match too, the same way `ctrl_comma_opens_settings_with_mirrored_
        // command_modifier` checks `map_key`'s own Ctrl branch.
        assert_eq!(
            map_dialog_key(Key::Enter, Modifiers::CTRL | Modifiers::COMMAND),
            None
        );
    }

    /// T221 acceptance check 4 of 5: `map_settings_key`'s Enter/Escape
    /// against all 8 modifier combinations - same shape as
    /// `map_dialog_key_matches_logically_over_all_eight_combos`.
    #[test]
    fn map_settings_key_matches_logically_over_all_eight_combos() {
        for mods in eight_modifier_combos() {
            let logical = is_logically_none(mods);
            assert_eq!(
                map_settings_key(Key::Enter, mods),
                logical.then_some(SettingsKeyAction::Enter),
                "Enter/{mods:?}"
            );
            assert_eq!(
                map_settings_key(Key::Escape, mods),
                logical.then_some(SettingsKeyAction::Escape),
                "Escape/{mods:?}"
            );
        }
    }

    /// T221 acceptance check 5 of 5: `map_queue_key`'s Escape against all 8
    /// modifier combinations - same shape as the two above (only Escape has
    /// a meaning here).
    #[test]
    fn map_queue_key_matches_logically_over_all_eight_combos() {
        for mods in eight_modifier_combos() {
            let logical = is_logically_none(mods);
            assert_eq!(
                map_queue_key(Key::Escape, mods),
                logical.then_some(QueueKeyAction::Escape),
                "Escape/{mods:?}"
            );
            // Enter has no meaning in the Queue window, under any modifiers.
            assert_eq!(map_queue_key(Key::Enter, mods), None, "Enter/{mods:?}");
        }
    }
}
