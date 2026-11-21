//! The `KEY_HELP` table (F44): the single, hand-maintained list of every
//! keyboard shortcut in the app, data only - `ui/key_help_view.rs` (T219)
//! renders it, and nothing else writes it down a second time (F44.8).
//!
//! `Chords::Keys`/`Chords::Letters` rows are "checked": this module's own
//! coverage test, below, tries every `egui::Key` with every modifier
//! combination the app ever assigns a meaning to, against the `ui/keys.rs`
//! mapper named in the row's section heading (5.23 "KEY_HELP's rows"), and
//! fails if the two ever drift apart. `Chords::Unchecked` rows are handled
//! outside `ui/keys.rs` entirely (an ad-hoc key handler elsewhere, named in
//! the row's own comment) and so cannot be checked this way; those handlers
//! instead carry a doc-comment line pointing back here, to be kept in sync
//! by hand.

use egui::{Key, Modifiers};

/// A chord's modifiers, restricted to the five combinations any row in
/// [`KEY_HELP`] actually uses - a bare `egui::Modifiers` would let a row
/// accidentally ask for a combination (Ctrl+Alt, Shift+Alt, ...) this app
/// never assigns a meaning to anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mods {
    None,
    Shift,
    Ctrl,
    Alt,
    CtrlShift,
}

impl Mods {
    /// The real `egui::Modifiers` this variant stands for.
    pub const fn to_modifiers(self) -> Modifiers {
        match self {
            Mods::None => Modifiers::NONE,
            Mods::Shift => Modifiers::SHIFT,
            Mods::Ctrl => Modifiers::CTRL,
            Mods::Alt => Modifiers::ALT,
            Mods::CtrlShift => Modifiers {
                alt: false,
                ctrl: true,
                shift: true,
                mac_cmd: false,
                command: false,
            },
        }
    }
}

/// A row's chords: which `(Key, Mods)` pairs trigger it, and whether this
/// module's coverage test can check that against a `ui/keys.rs` mapper.
pub enum Chords {
    /// Checked against the section's mapper (both directions: every pair
    /// listed here maps to `Some` there, and every pair that mapper maps to
    /// `Some` is listed here or in [`HelpContext::Everywhere`]).
    Keys(&'static [(Key, Mods)]),
    /// Every letter `Key::A..=Key::Z` with these modifiers (the drive
    /// menu's A-Z row, F20.3) - checked the same way `Keys` is, but without
    /// writing out all 26 pairs by hand.
    Letters(Mods),
    /// Handled outside `ui/keys.rs` - a comment on the row names the
    /// function. Exempt from the coverage test in both directions.
    Unchecked,
}

/// One row of a [`HelpSection`]: a key label, what it does, and its chords.
pub struct HelpRow {
    pub keys: &'static str,
    pub action: &'static str,
    pub chords: Chords,
}

/// Which part of the app a [`HelpSection`] documents, and - for every
/// variant but the five with no mapper - which `ui/keys.rs` function the
/// coverage test checks its `Chords::Keys`/`Chords::Letters` rows against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpContext {
    /// No mapper - its chords are allowed in every other checked section,
    /// never required.
    Everywhere,
    /// `ui/keys.rs::map_key`.
    Panels,
    /// `ui/keys.rs::map_search_key` (`Modifiers::NONE` only, F8.2).
    QuickSearch,
    /// `ui/keys.rs::map_command_line_key`.
    CommandLine,
    /// `ui/keys.rs::map_history_menu_key`.
    HistoryPopup,
    /// `ui/keys.rs::map_drive_menu_key`.
    DriveMenu,
    /// `ui/keys.rs::map_bookmark_menu_key`.
    BookmarkPopup,
    /// No mapper (`handle_path_edit_keyboard`).
    PathField,
    /// No mapper (`handle_keyboard`'s dialog step, egui's own focus
    /// traversal).
    Dialogs,
    /// No mapper (`settings_view.rs`).
    Settings,
    /// No mapper (`queue_view.rs`).
    Queue,
    /// `ui/keys.rs::map_viewer_key`.
    Viewer,
    /// `ui/keys.rs::map_compare_key`.
    Compare,
    /// `ui/keys.rs::map_key_help_key`.
    KeyHelp,
}

/// One section of the Keyboard shortcuts window: a title, which part of the
/// app it documents, and its rows, in the order F44.4 lists them.
pub struct HelpSection {
    pub title: &'static str,
    pub context: HelpContext,
    pub rows: &'static [HelpRow],
}

/// The 26 letter keys, `A` to `Z`, for [`Chords::Letters`]'s own coverage
/// test below (`ui/key_help_view.rs`, T219, draws its row text straight
/// from `HelpRow::keys` instead) - there is no `Key::A..=Key::Z` range
/// syntax for an enum, so this is spelled out once, the same way
/// `ui/keys.rs::alt_fallback_char` spells out its own A-Z arms.
#[cfg(test)]
const LETTERS: [Key; 26] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
];

use Chords::{Keys, Letters, Unchecked};
use Mods::{Alt, Ctrl, CtrlShift, None as NoMods, Shift};

/// The exact rows of DESIGN.md 5.23 "KEY_HELP's rows", in F44.4's order -
/// the single place the app's whole keyboard scheme is written down.
pub const KEY_HELP: &[HelpSection] = &[
    HelpSection {
        title: "Everywhere",
        context: HelpContext::Everywhere,
        rows: &[
            HelpRow {
                keys: "F1",
                action: "Show this list of keyboard shortcuts",
                chords: Keys(&[(Key::F1, NoMods)]),
            },
            HelpRow {
                keys: "Alt+F4",
                action: "Close the window (the main window may ask first)",
                // OS close request, F17.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Panels",
        context: HelpContext::Panels,
        rows: &[
            HelpRow {
                keys: "Up / Down",
                action: "Move the cursor one row",
                chords: Keys(&[(Key::ArrowUp, NoMods), (Key::ArrowDown, NoMods)]),
            },
            HelpRow {
                keys: "PageUp / PageDown",
                action: "Move the cursor one page",
                chords: Keys(&[(Key::PageUp, NoMods), (Key::PageDown, NoMods)]),
            },
            HelpRow {
                keys: "Home / End",
                action: "Go to the first / last row",
                chords: Keys(&[(Key::Home, NoMods), (Key::End, NoMods)]),
            },
            HelpRow {
                keys: "Tab",
                action: "Switch to the other panel",
                chords: Keys(&[(Key::Tab, NoMods)]),
            },
            HelpRow {
                keys: "Enter, Ctrl+PageDown",
                action: "Open the folder, archive or file under the cursor",
                chords: Keys(&[(Key::Enter, NoMods), (Key::PageDown, Ctrl)]),
            },
            HelpRow {
                keys: "Backspace, Ctrl+PageUp",
                action: "Go to the parent folder",
                chords: Keys(&[(Key::Backspace, NoMods), (Key::PageUp, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+\\",
                action: "Go to the root of the drive or share",
                chords: Keys(&[(Key::Backslash, Ctrl)]),
            },
            HelpRow {
                keys: "Insert",
                action: "Mark or unmark, then move down",
                chords: Keys(&[(Key::Insert, NoMods)]),
            },
            HelpRow {
                keys: "Space",
                action: "Mark or unmark",
                chords: Keys(&[(Key::Space, NoMods)]),
            },
            HelpRow {
                keys: "Shift+Up / Shift+Down",
                action: "Mark or unmark while moving one row",
                chords: Keys(&[(Key::ArrowUp, Shift), (Key::ArrowDown, Shift)]),
            },
            HelpRow {
                keys: "Shift+PageUp / Shift+PageDown",
                action: "Mark or unmark while moving one page",
                chords: Keys(&[(Key::PageUp, Shift), (Key::PageDown, Shift)]),
            },
            HelpRow {
                keys: "F3",
                action: "View the file",
                chords: Keys(&[(Key::F3, NoMods)]),
            },
            HelpRow {
                keys: "F4",
                action: "Edit the file",
                chords: Keys(&[(Key::F4, NoMods)]),
            },
            HelpRow {
                keys: "F5",
                action: "Copy to the other panel",
                chords: Keys(&[(Key::F5, NoMods)]),
            },
            HelpRow {
                keys: "F6",
                action: "Move to the other panel",
                chords: Keys(&[(Key::F6, NoMods)]),
            },
            HelpRow {
                keys: "F7",
                action: "Create a folder",
                chords: Keys(&[(Key::F7, NoMods)]),
            },
            HelpRow {
                keys: "F8, Delete",
                action: "Delete",
                chords: Keys(&[(Key::F8, NoMods), (Key::Delete, NoMods)]),
            },
            HelpRow {
                keys: "Shift+F2",
                action: "Compare two files: the first two marked files, or else the files under both cursors",
                chords: Keys(&[(Key::F2, Shift)]),
            },
            HelpRow {
                keys: "Ctrl+F3",
                action: "Sort by name (press again to reverse)",
                chords: Keys(&[(Key::F3, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+F4",
                action: "Sort by extension (press again to reverse)",
                chords: Keys(&[(Key::F4, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+F5",
                action: "Sort by date (press again to reverse)",
                chords: Keys(&[(Key::F5, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+F6",
                action: "Sort by size (press again to reverse)",
                chords: Keys(&[(Key::F6, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+Left / Ctrl+Right",
                action: "Open the other panel's folder in the left / right panel",
                chords: Keys(&[(Key::ArrowLeft, Ctrl), (Key::ArrowRight, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+Shift+Enter",
                action: "Copy the full path of the item under the cursor",
                chords: Keys(&[(Key::Enter, CtrlShift)]),
            },
            HelpRow {
                keys: "Alt+F1 / Alt+F2",
                action: "Open the left / right drive menu",
                chords: Keys(&[(Key::F1, Alt), (Key::F2, Alt)]),
            },
            HelpRow {
                keys: "Ctrl+D",
                action: "Open the bookmark popup",
                chords: Keys(&[(Key::D, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+Up, Ctrl+Down",
                action: "Open the command history",
                chords: Keys(&[(Key::ArrowUp, Ctrl), (Key::ArrowDown, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+,",
                action: "Open Settings",
                chords: Keys(&[(Key::Comma, Ctrl)]),
            },
            HelpRow {
                keys: "Alt+letter, Alt+digit",
                action: "Start a quick search",
                // handle_panel_keyboard, F8.1.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Any other character",
                action: "Start typing a command",
                // handle_panel_keyboard, F12.2.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Quick search (Alt+letter)",
        context: HelpContext::QuickSearch,
        rows: &[
            HelpRow {
                keys: "Letters and digits",
                action: "Add to the search text (Alt may stay held)",
                // handle_panel_keyboard, F8.2.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Down / Up",
                action: "Next / previous match",
                chords: Keys(&[(Key::ArrowDown, NoMods), (Key::ArrowUp, NoMods)]),
            },
            HelpRow {
                keys: "Backspace",
                action: "Delete the last search character",
                chords: Keys(&[(Key::Backspace, NoMods)]),
            },
            HelpRow {
                keys: "Esc",
                action: "Close the search",
                chords: Keys(&[(Key::Escape, NoMods)]),
            },
            HelpRow {
                keys: "Any other key",
                action: "Close the search, then do its usual action",
                // dispatch rule, F8.10, F8.11.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Command line",
        context: HelpContext::CommandLine,
        rows: &[
            HelpRow {
                keys: "Enter",
                action: "Run the command (cd <path> changes this panel's folder; anything else runs in a new terminal window)",
                // handle_command_line_keyboard, F12.5, F21.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Esc",
                action: "Clear the command line",
                // handle_command_line_keyboard.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Tab",
                action: "Switch to the other panel",
                chords: Keys(&[(Key::Tab, NoMods)]),
            },
            HelpRow {
                keys: "Ctrl+PageUp / Ctrl+PageDown / Ctrl+\\",
                action: "Parent folder / open / drive root, as in the panels",
                chords: Keys(&[
                    (Key::PageUp, Ctrl),
                    (Key::PageDown, Ctrl),
                    (Key::Backslash, Ctrl),
                ]),
            },
            HelpRow {
                keys: "Ctrl+F3",
                action: "Sort by name, as in the panels (press again to reverse)",
                chords: Keys(&[(Key::F3, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+F4",
                action: "Sort by extension, as in the panels (press again to reverse)",
                chords: Keys(&[(Key::F4, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+F5",
                action: "Sort by date, as in the panels (press again to reverse)",
                chords: Keys(&[(Key::F5, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+F6",
                action: "Sort by size, as in the panels (press again to reverse)",
                chords: Keys(&[(Key::F6, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+Up, Ctrl+Down",
                action: "Open the command history",
                chords: Keys(&[(Key::ArrowUp, Ctrl), (Key::ArrowDown, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+D",
                action: "Open the bookmark popup; the command line keeps its text",
                chords: Keys(&[(Key::D, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+,",
                action: "Open Settings; the command line keeps its text",
                chords: Keys(&[(Key::Comma, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+Shift+Enter",
                action: "Copy the full path of the item under the cursor; the command line keeps its text",
                chords: Keys(&[(Key::Enter, CtrlShift)]),
            },
            HelpRow {
                keys: "Alt+F1",
                action: "Open the left drive menu; the command line keeps its text",
                chords: Keys(&[(Key::F1, Alt)]),
            },
            HelpRow {
                keys: "Alt+F2",
                action: "Open the right drive menu; the command line keeps its text",
                chords: Keys(&[(Key::F2, Alt)]),
            },
        ],
    },
    HelpSection {
        title: "Command history popup (Ctrl+Up / Ctrl+Down)",
        context: HelpContext::HistoryPopup,
        rows: &[
            HelpRow {
                keys: "Up, Ctrl+Up",
                action: "Older entry",
                chords: Keys(&[(Key::ArrowUp, NoMods), (Key::ArrowUp, Ctrl)]),
            },
            HelpRow {
                keys: "Down, Ctrl+Down",
                action: "Newer entry",
                chords: Keys(&[(Key::ArrowDown, NoMods), (Key::ArrowDown, Ctrl)]),
            },
            HelpRow {
                keys: "Enter",
                action: "Put the entry in the command line (it does not run)",
                chords: Keys(&[(Key::Enter, NoMods)]),
            },
            HelpRow {
                keys: "Esc",
                action: "Close",
                chords: Keys(&[(Key::Escape, NoMods)]),
            },
            HelpRow {
                keys: "Typing",
                action: "Filter the list",
                // the command line's TextEdit, F30.5.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Drive menu (Alt+F1 / Alt+F2)",
        context: HelpContext::DriveMenu,
        rows: &[
            HelpRow {
                keys: "Up, Down, Home, End",
                action: "Move the highlight",
                chords: Keys(&[
                    (Key::ArrowUp, NoMods),
                    (Key::ArrowDown, NoMods),
                    (Key::Home, NoMods),
                    (Key::End, NoMods),
                ]),
            },
            HelpRow {
                keys: "Enter",
                action: "Go to the highlighted drive",
                chords: Keys(&[(Key::Enter, NoMods)]),
            },
            HelpRow {
                keys: "A-Z",
                action: "Go to that drive",
                chords: Letters(NoMods),
            },
            HelpRow {
                keys: "Alt+F1 / Alt+F2",
                action: "On the menu's own side: close it; on the other side: move it there",
                chords: Keys(&[(Key::F1, Alt), (Key::F2, Alt)]),
            },
            HelpRow {
                keys: "Esc",
                action: "Close",
                chords: Keys(&[(Key::Escape, NoMods)]),
            },
        ],
    },
    HelpSection {
        title: "Bookmark popup (Ctrl+D)",
        context: HelpContext::BookmarkPopup,
        rows: &[
            HelpRow {
                keys: "Up, Down, Home, End",
                action: "Move the highlight",
                chords: Keys(&[
                    (Key::ArrowUp, NoMods),
                    (Key::ArrowDown, NoMods),
                    (Key::Home, NoMods),
                    (Key::End, NoMods),
                ]),
            },
            HelpRow {
                keys: "Enter",
                action: "Go to the highlighted bookmark",
                chords: Keys(&[(Key::Enter, NoMods)]),
            },
            HelpRow {
                keys: "Insert",
                action: "Bookmark the panel's folder",
                chords: Keys(&[(Key::Insert, NoMods)]),
            },
            HelpRow {
                keys: "Delete",
                action: "Remove the highlighted bookmark",
                chords: Keys(&[(Key::Delete, NoMods)]),
            },
            HelpRow {
                keys: "Ctrl+Up / Ctrl+Down",
                action: "Move the highlighted bookmark up / down",
                chords: Keys(&[(Key::ArrowUp, Ctrl), (Key::ArrowDown, Ctrl)]),
            },
            HelpRow {
                keys: "Ctrl+P",
                action: "Save/forget the highlighted bookmark's password",
                chords: Keys(&[(Key::P, Ctrl)]),
            },
            HelpRow {
                keys: "Esc, Ctrl+D",
                action: "Close",
                chords: Keys(&[(Key::Escape, NoMods), (Key::D, Ctrl)]),
            },
        ],
    },
    HelpSection {
        title: "Path field (click a panel's path)",
        context: HelpContext::PathField,
        rows: &[
            HelpRow {
                keys: "Enter",
                action: "Go to the typed path",
                // handle_path_edit_keyboard, F23.2.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Esc",
                action: "Cancel",
                // handle_path_edit_keyboard, F23.2.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Tab",
                action: "Cancel and switch to the other panel",
                // handle_path_edit_keyboard, F23.2.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Dialogs",
        context: HelpContext::Dialogs,
        rows: &[
            HelpRow {
                keys: "Enter",
                action: "Press the default button",
                // handle_keyboard's dialog step, 5.4.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Esc",
                action: "Cancel",
                // handle_keyboard's dialog step, 5.4.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Tab / Shift+Tab",
                action: "Next / previous button or field",
                // egui focus traversal, F32.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Settings window",
        context: HelpContext::Settings,
        rows: &[
            HelpRow {
                keys: "Enter",
                action: "Save and close (OK)",
                // settings_view.rs, F10.4.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Esc",
                action: "Close without saving (Cancel)",
                // settings_view.rs, F10.4.
                chords: Unchecked,
            },
            HelpRow {
                keys: "Tab / Shift+Tab",
                action: "Next / previous control",
                // settings_view.rs, F14.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Queue window",
        context: HelpContext::Queue,
        rows: &[HelpRow {
            keys: "Esc",
            action: "Close",
            // queue_view.rs, F16.7.
            chords: Unchecked,
        }],
    },
    HelpSection {
        title: "Viewer (F3)",
        context: HelpContext::Viewer,
        rows: &[
            HelpRow {
                keys: "F2",
                action: "Switch between Text and Hex",
                chords: Keys(&[(Key::F2, NoMods)]),
            },
            HelpRow {
                keys: "Up / Down",
                action: "Scroll one line",
                chords: Keys(&[(Key::ArrowUp, NoMods), (Key::ArrowDown, NoMods)]),
            },
            HelpRow {
                keys: "PageUp / PageDown",
                action: "Scroll one page",
                chords: Keys(&[(Key::PageUp, NoMods), (Key::PageDown, NoMods)]),
            },
            HelpRow {
                keys: "Home, Ctrl+Home",
                action: "Go to the start",
                chords: Keys(&[(Key::Home, NoMods), (Key::Home, Ctrl)]),
            },
            HelpRow {
                keys: "End, Ctrl+End",
                action: "Go to the end",
                chords: Keys(&[(Key::End, NoMods), (Key::End, Ctrl)]),
            },
            HelpRow {
                keys: "Left / Right",
                action: "Scroll sideways (Hex)",
                chords: Keys(&[(Key::ArrowLeft, NoMods), (Key::ArrowRight, NoMods)]),
            },
            HelpRow {
                keys: "Esc",
                action: "Close the viewer",
                chords: Keys(&[(Key::Escape, NoMods)]),
            },
            HelpRow {
                keys: "Embedded program",
                action: "After you click into it, keys go to the program; click the viewer's status bar to get Esc and F1 back",
                // viewer_view.rs, F42.6.
                chords: Unchecked,
            },
        ],
    },
    HelpSection {
        title: "Compare (Shift+F2)",
        context: HelpContext::Compare,
        rows: &[
            HelpRow {
                keys: "F2",
                action: "Switch between Text and Hex",
                chords: Keys(&[(Key::F2, NoMods)]),
            },
            HelpRow {
                keys: "N / P",
                action: "Next / previous difference",
                chords: Keys(&[(Key::N, NoMods), (Key::P, NoMods)]),
            },
            HelpRow {
                keys: "Up / Down",
                action: "Scroll one line",
                chords: Keys(&[(Key::ArrowUp, NoMods), (Key::ArrowDown, NoMods)]),
            },
            HelpRow {
                keys: "PageUp / PageDown",
                action: "Scroll one page",
                chords: Keys(&[(Key::PageUp, NoMods), (Key::PageDown, NoMods)]),
            },
            HelpRow {
                keys: "Home, Ctrl+Home",
                action: "Go to the start",
                chords: Keys(&[(Key::Home, NoMods), (Key::Home, Ctrl)]),
            },
            HelpRow {
                keys: "End, Ctrl+End",
                action: "Go to the end",
                chords: Keys(&[(Key::End, NoMods), (Key::End, Ctrl)]),
            },
            HelpRow {
                keys: "Left / Right",
                action: "Scroll sideways (Hex)",
                chords: Keys(&[(Key::ArrowLeft, NoMods), (Key::ArrowRight, NoMods)]),
            },
            HelpRow {
                keys: "Esc",
                action: "Close the compare window",
                chords: Keys(&[(Key::Escape, NoMods)]),
            },
        ],
    },
    HelpSection {
        title: "This window",
        context: HelpContext::KeyHelp,
        rows: &[
            HelpRow {
                keys: "Up / Down",
                action: "Scroll",
                chords: Keys(&[(Key::ArrowUp, NoMods), (Key::ArrowDown, NoMods)]),
            },
            HelpRow {
                keys: "PageUp / PageDown",
                action: "Scroll one page",
                chords: Keys(&[(Key::PageUp, NoMods), (Key::PageDown, NoMods)]),
            },
            HelpRow {
                keys: "Home / End",
                action: "Go to the top / bottom",
                chords: Keys(&[(Key::Home, NoMods), (Key::End, NoMods)]),
            },
            HelpRow {
                keys: "Esc",
                action: "Close",
                chords: Keys(&[(Key::Escape, NoMods)]),
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::keys;

    /// The 7 modifier combinations the coverage test tries every key with
    /// (DESIGN.md 5.23/F44.8) - every combination this app ever assigns a
    /// meaning to anywhere, plus the two AltGr-shaped ones (Ctrl+Alt,
    /// Shift+Alt) that must always come back `None`.
    fn all_modifier_sets() -> [Modifiers; 7] {
        [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::CTRL,
            Modifiers::ALT,
            Modifiers::CTRL | Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::ALT,
            Modifiers::SHIFT | Modifiers::ALT,
        ]
    }

    /// Whether `context` has a `ui/keys.rs` mapper the coverage test can
    /// check against - `false` for `Everywhere` and the four other
    /// no-mapper sections (`PathField`, `Dialogs`, `Settings`, `Queue`).
    fn has_mapper(context: HelpContext) -> bool {
        !matches!(
            context,
            HelpContext::Everywhere
                | HelpContext::PathField
                | HelpContext::Dialogs
                | HelpContext::Settings
                | HelpContext::Queue
        )
    }

    /// Whether `context`'s mapper maps `key`/`mods` to `Some`. Only called
    /// once [`has_mapper`] has confirmed `context` has one.
    fn is_mapped(context: HelpContext, key: Key, mods: Modifiers) -> bool {
        match context {
            HelpContext::Panels => keys::map_key(key, mods).is_some(),
            HelpContext::QuickSearch => keys::map_search_key(key, mods).is_some(),
            HelpContext::CommandLine => keys::map_command_line_key(key, mods).is_some(),
            HelpContext::HistoryPopup => keys::map_history_menu_key(key, mods).is_some(),
            HelpContext::DriveMenu => keys::map_drive_menu_key(key, mods).is_some(),
            HelpContext::BookmarkPopup => keys::map_bookmark_menu_key(key, mods).is_some(),
            HelpContext::Viewer => keys::map_viewer_key(key, mods).is_some(),
            HelpContext::Compare => keys::map_compare_key(key, mods).is_some(),
            HelpContext::KeyHelp => keys::map_key_help_key(key, mods).is_some(),
            HelpContext::Everywhere
            | HelpContext::PathField
            | HelpContext::Dialogs
            | HelpContext::Settings
            | HelpContext::Queue => {
                unreachable!("{:?} has no mapper - check has_mapper first", context)
            }
        }
    }

    /// Every `(Key, Modifiers)` pair a section's rows list - `Chords::Keys`
    /// rows contribute their pairs directly, `Chords::Letters(mods)`
    /// expands to all 26 `(A..Z, mods)` pairs (the judgment call T218 makes
    /// for the drive menu's A-Z row: it only needs to cover those 26 pairs
    /// in both directions, not every other key), and `Chords::Unchecked`
    /// rows contribute nothing - they are exempt from the coverage test by
    /// construction.
    fn listed_chords(section: &HelpSection) -> Vec<(Key, Modifiers)> {
        let mut out = Vec::new();
        for row in section.rows {
            match &row.chords {
                Chords::Keys(pairs) => {
                    for &(key, mods) in *pairs {
                        out.push((key, mods.to_modifiers()));
                    }
                }
                Chords::Letters(mods) => {
                    for key in LETTERS {
                        out.push((key, mods.to_modifiers()));
                    }
                }
                Chords::Unchecked => {}
            }
        }
        out
    }

    /// F44.8: for every checked section, (a) every chord it lists maps to
    /// `Some` in its own mapper, and (b) every `(key, mods)` that mapper
    /// maps to `Some` is listed in the section or in `Everywhere`.
    #[test]
    fn coverage_every_checked_section_matches_its_mapper_exactly() {
        let everywhere = KEY_HELP
            .iter()
            .find(|s| s.context == HelpContext::Everywhere)
            .expect("KEY_HELP has an Everywhere section");
        let everywhere_chords = listed_chords(everywhere);

        for section in KEY_HELP {
            if !has_mapper(section.context) {
                continue;
            }
            let listed = listed_chords(section);

            // (a): every listed chord maps to `Some`.
            for &(key, mods) in &listed {
                assert!(
                    is_mapped(section.context, key, mods),
                    "{:?}: listed chord {:?}/{:?} does not map to Some",
                    section.title,
                    key,
                    mods
                );
            }

            // (b): every (key, mods) the mapper maps to `Some`, across the
            // keys and modifier sets F44.8 tries, is listed here or in
            // `Everywhere`.
            let modifier_sets: Vec<Modifiers> = if section.context == HelpContext::QuickSearch {
                vec![Modifiers::NONE]
            } else {
                all_modifier_sets().to_vec()
            };
            for &key in Key::ALL {
                for &mods in &modifier_sets {
                    if is_mapped(section.context, key, mods) {
                        let is_listed = listed.contains(&(key, mods))
                            || everywhere_chords.contains(&(key, mods));
                        assert!(
                            is_listed,
                            "{:?}: {:?}/{:?} maps to Some but is not listed in this \
                             section or Everywhere",
                            section.title, key, mods
                        );
                    }
                }
            }
        }
    }

    /// Separately from the generic loop above: plain F1 opens the Keyboard
    /// shortcuts window through both `map_key` and `map_command_line_key`
    /// (F44.1), and `is_key_help_key` recognises exactly that one chord
    /// (F44.1/F44.6).
    #[test]
    fn plain_f1_and_is_key_help_key() {
        assert_eq!(
            keys::map_key(Key::F1, Modifiers::NONE),
            Some(crate::command::Command::ShowKeyHelp)
        );
        assert_eq!(
            keys::map_command_line_key(Key::F1, Modifiers::NONE),
            Some(crate::command::Command::ShowKeyHelp)
        );
        assert!(keys::is_key_help_key(Key::F1, Modifiers::NONE));
        for &mods in all_modifier_sets()
            .iter()
            .filter(|m| **m != Modifiers::NONE)
        {
            assert!(!keys::is_key_help_key(Key::F1, mods));
        }
        assert!(!keys::is_key_help_key(Key::F2, Modifiers::NONE));
    }

    /// F44.4: the section titles and their order, exactly as listed there.
    #[test]
    fn section_order_and_titles_match_f44_4() {
        let titles: Vec<&str> = KEY_HELP.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            vec![
                "Everywhere",
                "Panels",
                "Quick search (Alt+letter)",
                "Command line",
                "Command history popup (Ctrl+Up / Ctrl+Down)",
                "Drive menu (Alt+F1 / Alt+F2)",
                "Bookmark popup (Ctrl+D)",
                "Path field (click a panel's path)",
                "Dialogs",
                "Settings window",
                "Queue window",
                "Viewer (F3)",
                "Compare (Shift+F2)",
                "This window",
            ]
        );
    }

    /// Structural checks: no empty section, no duplicate chord within a
    /// section, every row's `keys`/`action` is non-empty.
    #[test]
    fn structural_checks() {
        for section in KEY_HELP {
            assert!(!section.rows.is_empty(), "{:?} has no rows", section.title);
            let mut seen: Vec<(Key, Modifiers)> = Vec::new();
            for row in section.rows {
                assert!(
                    !row.keys.is_empty(),
                    "{:?}: a row's keys label is empty",
                    section.title
                );
                assert!(
                    !row.action.is_empty(),
                    "{:?}: a row's action text is empty",
                    section.title
                );
                let pairs: Vec<(Key, Modifiers)> = match &row.chords {
                    Chords::Keys(pairs) => pairs
                        .iter()
                        .map(|&(key, mods)| (key, mods.to_modifiers()))
                        .collect(),
                    Chords::Letters(mods) => LETTERS
                        .iter()
                        .map(|&key| (key, mods.to_modifiers()))
                        .collect(),
                    Chords::Unchecked => Vec::new(),
                };
                for pair in pairs {
                    assert!(
                        !seen.contains(&pair),
                        "{:?}: chord {:?} is listed twice in this section",
                        section.title,
                        pair
                    );
                    seen.push(pair);
                }
            }
        }
    }
}
