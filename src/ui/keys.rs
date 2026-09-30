//! `map_key`: the keyboard scheme (Q2, extended by F6.1/Q20 and F11/Q53) as
//! a pure function from an `egui` key event to a [`Command`], with no
//! dependency on an open window or any other egui context. `ui/mod.rs` (T7,
//! extended by T23) is responsible for consuming these keys from
//! `egui::InputState` before building widgets, per the "Keyboard" rule in
//! DESIGN.md section 5, now passing the *real* modifiers through instead of
//! forcing `Modifiers::NONE` (T23).

use egui::{Key, Modifiers};

use crate::command::Command;

/// Maps one key press to a [`Command`], or `None` if the key has no meaning
/// in the app for the given `mods`. Per DESIGN.md section 5.1's updated
/// signature comment: `Modifiers::NONE` keeps every mapping below unchanged
/// (Q2); **Ctrl (only) + Comma** opens Settings (F6.1, Q20); **Ctrl (only) +
/// PageUp/PageDown/\\** goes to the parent, opens the cursor's directory and
/// goes to the drive root respectively (F11, Q53); **Shift (only)** together
/// with ArrowUp/ArrowDown/PageUp/PageDown marks and moves (F7, T24); every
/// other modifier combination (Alt, Ctrl+Shift, Ctrl+anything-else,
/// Shift+anything-but-the-four-movement-keys, ...) maps to `None` here -
/// quick search's own key handling (F8) lives in `map_search_key`/
/// `handle_keyboard`, not here.
pub fn map_key(key: Key, mods: Modifiers) -> Option<Command> {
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
            _ => None,
        };
    }

    // Shift (only): F7's Select* commands (Shift+Home/End and Shift+click
    // are deliberately not mapped anywhere, F7.7/Q24).
    if mods.matches_exact(Modifiers::SHIFT) {
        return match key {
            Key::ArrowUp => Some(Command::SelectUp),
            Key::ArrowDown => Some(Command::SelectDown),
            Key::PageUp => Some(Command::SelectPageUp),
            Key::PageDown => Some(Command::SelectPageDown),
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
        _ => None,
    }
}

/// Maps one key press to a [`Command`] while the command line (F12) has
/// keyboard focus, per DESIGN.md 5.4 "Keyboard (F10-F12)" step 3/F12.3: the
/// field keeps every other key for itself (typing, Backspace, Delete, the
/// arrows, Home/End, Space, Insert, the F-keys, and every other Ctrl
/// combination such as Ctrl+A/Ctrl+C/Ctrl+V), so only Tab (F1.9, no
/// modifiers) and the F11 Ctrl-only navigation keys/Ctrl+, (F6.1) are mapped
/// here - the exact same five commands `map_key` already maps those same
/// keys to, kept as a separate function (rather than reusing `map_key`
/// wholesale) because `map_key`'s own no-modifier scheme maps far more keys
/// than these five, none of which the command line is supposed to dispatch
/// (e.g. `map_key(Key::Enter, Modifiers::NONE)` is `Some(Command::Enter)`,
/// but Enter while the field has focus must instead run the command line
/// (F12.5) - `ui/mod.rs::handle_command_line_keyboard` handles Enter and Esc
/// itself, not through this function).
pub fn map_command_line_key(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.matches_exact(Modifiers::NONE) && key == Key::Tab {
        return Some(Command::SwitchPanel);
    }
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::Comma => Some(Command::OpenSettings),
            Key::PageUp => Some(Command::GoUp),
            Key::PageDown => Some(Command::Enter),
            Key::Backslash => Some(Command::GoRoot),
            _ => None,
        };
    }
    None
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
        assert_eq!(map_key(Key::F1, Modifiers::NONE), None);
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

    /// The task's other worked example: Ctrl+ArrowUp is *not* the same as a
    /// plain ArrowUp - it's an unmapped modifier combination, so it maps to
    /// `None` rather than silently falling back to `CursorUp`.
    #[test]
    fn ctrl_arrow_up_gives_none() {
        assert_eq!(map_key(Key::ArrowUp, Modifiers::CTRL), None);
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
}
