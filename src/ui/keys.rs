//! `map_key`: the keyboard scheme (Q2, extended by F6.1/Q20) as a pure
//! function from an `egui` key event to a [`Command`], with no dependency on
//! an open window or any other egui context. `ui/mod.rs` (T7, extended by
//! T23) is responsible for consuming these keys from `egui::InputState`
//! before building widgets, per the "Keyboard" rule in DESIGN.md section 5,
//! now passing the *real* modifiers through instead of forcing
//! `Modifiers::NONE` (T23).

use egui::{Key, Modifiers};

use crate::command::Command;

/// Maps one key press to a [`Command`], or `None` if the key has no meaning
/// in the app for the given `mods`. Per DESIGN.md section 5.1's updated
/// signature comment: `Modifiers::NONE` keeps every mapping below unchanged
/// (Q2); **Ctrl (only) + Comma** opens Settings (F6.1, Q20); **Shift (only)**
/// together with ArrowUp/ArrowDown/PageUp/PageDown marks and moves (F7,
/// T24); every other modifier combination (Alt, Ctrl+Shift,
/// Ctrl+anything-but-Comma, Shift+anything-but-the-four-movement-keys, ...)
/// maps to `None` here - quick search's own key handling (F8) lives in
/// `map_search_key`/`handle_keyboard`, not here.
pub fn map_key(key: Key, mods: Modifiers) -> Option<Command> {
    // Ctrl (only), regardless of what egui also mirrors into `command` on
    // this platform (`Modifiers::matches_exact` accounts for that) - F6.1's
    // Ctrl+, shortcut (Q20).
    if mods.matches_exact(Modifiers::CTRL) {
        return match key {
            Key::Comma => Some(Command::OpenSettings),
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
}
