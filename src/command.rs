//! `Command`: the egui-free set of actions the keyboard (`ui/keys.rs`) can
//! produce and `AppState::dispatch` (`app.rs`) can act on. Kept separate from
//! `egui` types so both the mapping and the dispatch logic are unit-testable
//! without a window (DESIGN.md section 5, T6).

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
    ToggleMark,
    ToggleMarkAndDown,
    MkDir,
    Copy,
    Move,
    Delete,
}
