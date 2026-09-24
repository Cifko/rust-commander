//! `map_key`: the keyboard scheme (Q2) as a pure function from an `egui` key
//! event to a [`Command`], with no dependency on an open window or any other
//! egui context. `ui/mod.rs` (T7) is responsible for consuming these keys
//! from `egui::InputState` before building widgets, per the "Keyboard" rule
//! in DESIGN.md section 5.

use egui::{Key, Modifiers};

use crate::command::Command;

/// Maps one key press to a [`Command`], or `None` if the key has no meaning
/// in the app. `mods` is accepted for forward compatibility (DESIGN.md's
/// signature) even though the current scheme (Q2) has no modifier combos.
pub fn map_key(key: Key, _mods: Modifiers) -> Option<Command> {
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
}
