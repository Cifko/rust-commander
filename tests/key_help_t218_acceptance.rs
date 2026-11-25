//! Independent final acceptance pass for T218 (F44: the `KEY_HELP` table
//! and its coverage test, `src/ui/key_help.rs`), against DESIGN.md 5.23
//! "KEY_HELP's rows" and "The coverage test (F44.8)".
//!
//! These are deliberately *separate* scenarios from `ui/key_help.rs`'s own
//! `#[cfg(test)]` module: a direct, row-by-row exercise of
//! `map_key_help_key`/`KeyHelpAction` (F44.6) - new in this task, not yet
//! called by any production code (`ui/key_help_view.rs` is T219) - plus
//! structural spot-checks that complement (rather than duplicate) the
//! coverage test's own generic double-direction loop.
//!
//! The two mutation-sensitivity checks DESIGN.md 5.23 implies the coverage
//! test must catch (an unlisted mapping added to a mapper function, and an
//! obscure/uncommon key added to one) were run by hand against a temporary
//! edit of `src/ui/keys.rs` - `Key::Tab` added to `map_bookmark_menu_key`,
//! and `Key::Minus` added to `map_viewer_key` - and reverted immediately
//! after confirming `coverage_every_checked_section_matches_its_mapper_exactly`
//! failed each time; see the tester's report for the exact failure output.
//! They are not encoded as permanent tests here because the production
//! source they mutate is out of this file's scope (tests only).

use commander::ui::key_help::{Chords, HelpContext, KEY_HELP};
use commander::ui::keys::{map_key_help_key, KeyHelpAction};
use eframe::egui::{Key, Modifiers};

/// The exact `(keys, action)` text pairs, in order, of a section's rows -
/// for comparing against DESIGN.md 5.23's own table text by hand.
fn row_texts(context: HelpContext) -> Vec<(&'static str, &'static str)> {
    KEY_HELP
        .iter()
        .find(|s| s.context == context)
        .unwrap_or_else(|| panic!("KEY_HELP has a {context:?} section"))
        .rows
        .iter()
        .map(|r| (r.keys, r.action))
        .collect()
}

/// A row's `(keys, action, chords)`, as returned by [`row_full`].
type RowFull = (&'static str, &'static str, Vec<(Key, Modifiers)>);

/// Like `row_texts`, but also captures each row's `Chords::Keys` pairs (as
/// real `egui::Modifiers`), so a swapped action *and* a swapped or missing
/// chord are both caught. `Chords::Unchecked` (and `Chords::Letters`, unused
/// by the two sections this is used for) rows contribute an empty chord
/// list.
fn row_full(context: HelpContext) -> Vec<RowFull> {
    KEY_HELP
        .iter()
        .find(|s| s.context == context)
        .unwrap_or_else(|| panic!("KEY_HELP has a {context:?} section"))
        .rows
        .iter()
        .map(|r| {
            let chords = match &r.chords {
                Chords::Keys(pairs) => pairs.iter().map(|&(k, m)| (k, m.to_modifiers())).collect(),
                Chords::Letters(_) | Chords::KeysLogicalNone(_) | Chords::Unchecked => Vec::new(),
            };
            (r.keys, r.action, chords)
        })
        .collect()
}

/// Spot-check 1 of 5 (DESIGN.md 5.23, section 2 "Panels"): every row's
/// exact `(keys, action, chords)`, transcribed by hand from the design
/// doc's table (post-T224, including its fixed `Shift+Up / Shift+Down` and
/// `Shift+PageUp / Shift+PageDown` separators, post-T250, including its
/// two new `Num +`/`Num -` rows, F49.9, and post-T256, including its new
/// `Alt+F7` row - F50.18's own text, section 5.23's literal table was never
/// updated for F50 and still lacks this row as of T256).
#[test]
fn panels_rows_match_design_doc_5_23_section_2() {
    assert_eq!(
        row_full(HelpContext::Panels),
        vec![
            (
                "Up / Down",
                "Move the cursor one row",
                vec![
                    (Key::ArrowUp, Modifiers::NONE),
                    (Key::ArrowDown, Modifiers::NONE)
                ]
            ),
            (
                "PageUp / PageDown",
                "Move the cursor one page",
                vec![
                    (Key::PageUp, Modifiers::NONE),
                    (Key::PageDown, Modifiers::NONE)
                ]
            ),
            (
                "Home / End",
                "Go to the first / last row",
                vec![(Key::Home, Modifiers::NONE), (Key::End, Modifiers::NONE)]
            ),
            (
                "Tab",
                "Switch to the other panel",
                vec![(Key::Tab, Modifiers::NONE)]
            ),
            (
                "Enter, Ctrl+PageDown",
                "Open the folder, archive or file under the cursor",
                vec![
                    (Key::Enter, Modifiers::NONE),
                    (Key::PageDown, Modifiers::CTRL)
                ]
            ),
            (
                "Backspace, Ctrl+PageUp",
                "Go to the parent folder",
                vec![
                    (Key::Backspace, Modifiers::NONE),
                    (Key::PageUp, Modifiers::CTRL)
                ]
            ),
            (
                "Ctrl+\\",
                "Go to the root of the drive or share",
                vec![(Key::Backslash, Modifiers::CTRL)]
            ),
            (
                "Insert",
                "Mark or unmark, then move down",
                vec![(Key::Insert, Modifiers::NONE)]
            ),
            (
                "Space",
                "Mark or unmark",
                vec![(Key::Space, Modifiers::NONE)]
            ),
            (
                "Shift+Up / Shift+Down",
                "Mark or unmark while moving one row",
                vec![
                    (Key::ArrowUp, Modifiers::SHIFT),
                    (Key::ArrowDown, Modifiers::SHIFT)
                ]
            ),
            (
                "Shift+PageUp / Shift+PageDown",
                "Mark or unmark while moving one page",
                vec![
                    (Key::PageUp, Modifiers::SHIFT),
                    (Key::PageDown, Modifiers::SHIFT)
                ]
            ),
            (
                "Num +",
                "Mark the files that match a mask (for example *.jpg)",
                vec![(Key::Plus, Modifiers::NONE)]
            ),
            (
                "Num -",
                "Unmark the files that match a mask",
                vec![(Key::Minus, Modifiers::NONE)]
            ),
            ("F3", "View the file", vec![(Key::F3, Modifiers::NONE)]),
            ("F4", "Edit the file", vec![(Key::F4, Modifiers::NONE)]),
            (
                "F5",
                "Copy to the other panel",
                vec![(Key::F5, Modifiers::NONE)]
            ),
            (
                "Alt+F5",
                "Pack into a zip file in the other panel",
                vec![(Key::F5, Modifiers::ALT)]
            ),
            (
                "F6",
                "Move to the other panel",
                vec![(Key::F6, Modifiers::NONE)]
            ),
            (
                "F7",
                "Create a folder",
                vec![(Key::F7, Modifiers::NONE)]
            ),
            (
                "F8, Delete",
                "Delete",
                vec![(Key::F8, Modifiers::NONE), (Key::Delete, Modifiers::NONE)]
            ),
            (
                "Shift+F2",
                "Compare two files: the first two marked files, or else the files under both cursors",
                vec![(Key::F2, Modifiers::SHIFT)]
            ),
            (
                "Ctrl+F3",
                "Sort by name (press again to reverse)",
                vec![(Key::F3, Modifiers::CTRL)]
            ),
            (
                "Ctrl+F4",
                "Sort by extension (press again to reverse)",
                vec![(Key::F4, Modifiers::CTRL)]
            ),
            (
                "Ctrl+F5",
                "Sort by date (press again to reverse)",
                vec![(Key::F5, Modifiers::CTRL)]
            ),
            (
                "Ctrl+F6",
                "Sort by size (press again to reverse)",
                vec![(Key::F6, Modifiers::CTRL)]
            ),
            (
                "Ctrl+Left / Ctrl+Right",
                "Open the other panel's folder in the left / right panel",
                vec![
                    (Key::ArrowLeft, Modifiers::CTRL),
                    (Key::ArrowRight, Modifiers::CTRL)
                ]
            ),
            (
                "Ctrl+Shift+Enter",
                "Copy the full path of the item under the cursor",
                vec![(Key::Enter, Modifiers::CTRL | Modifiers::SHIFT)]
            ),
            (
                "Alt+F1 / Alt+F2",
                "Open the left / right drive menu",
                vec![(Key::F1, Modifiers::ALT), (Key::F2, Modifiers::ALT)]
            ),
            (
                "Alt+F7",
                "Find files by name, optionally by content",
                vec![(Key::F7, Modifiers::ALT)]
            ),
            (
                "Ctrl+D",
                "Open the bookmark popup",
                vec![(Key::D, Modifiers::CTRL)]
            ),
            (
                "Ctrl+Up, Ctrl+Down",
                "Open the command history",
                vec![
                    (Key::ArrowUp, Modifiers::CTRL),
                    (Key::ArrowDown, Modifiers::CTRL)
                ]
            ),
            (
                "Ctrl+,",
                "Open Settings",
                vec![(Key::Comma, Modifiers::CTRL)]
            ),
            (
                "Alt+letter, Alt+digit",
                "Start a quick search",
                vec![]
            ),
            (
                "Any other character",
                "Start typing a command",
                vec![]
            ),
            (
                "Esc",
                "Cancel connecting (while a panel shows Connecting...)",
                vec![]
            ),
        ]
    );
}

/// Spot-check 2 of 5 (DESIGN.md 5.23, section 4 "Command line"): every
/// row's exact `(keys, action, chords)`, transcribed by hand from the
/// design doc's table, plus (post-T256) its new `Alt+F7` row - F50.18's own
/// text; see `panels_rows_match_design_doc_5_23_section_2`'s own note on
/// section 5.23's table never having been updated for F50.
#[test]
fn command_line_rows_match_design_doc_5_23_section_4() {
    assert_eq!(
        row_full(HelpContext::CommandLine),
        vec![
            (
                "Enter",
                "Run the command (cd <path> changes this panel's folder; anything else runs in a new terminal window)",
                // T221 (F44 deferred follow-up): now checked against
                // `map_command_line_enter_esc_key`, so this row has a real
                // chord (previously `Chords::Unchecked`, an empty `vec![]`).
                vec![(Key::Enter, Modifiers::NONE)]
            ),
            (
                "Esc",
                "Clear the command line",
                vec![(Key::Escape, Modifiers::NONE)]
            ),
            (
                "Tab",
                "Switch to the other panel",
                vec![(Key::Tab, Modifiers::NONE)]
            ),
            (
                "Ctrl+PageUp / Ctrl+PageDown / Ctrl+\\",
                "Parent folder / open / drive root, as in the panels",
                vec![
                    (Key::PageUp, Modifiers::CTRL),
                    (Key::PageDown, Modifiers::CTRL),
                    (Key::Backslash, Modifiers::CTRL)
                ]
            ),
            (
                "Ctrl+F3",
                "Sort by name, as in the panels (press again to reverse)",
                vec![(Key::F3, Modifiers::CTRL)]
            ),
            (
                "Ctrl+F4",
                "Sort by extension, as in the panels (press again to reverse)",
                vec![(Key::F4, Modifiers::CTRL)]
            ),
            (
                "Ctrl+F5",
                "Sort by date, as in the panels (press again to reverse)",
                vec![(Key::F5, Modifiers::CTRL)]
            ),
            (
                "Ctrl+F6",
                "Sort by size, as in the panels (press again to reverse)",
                vec![(Key::F6, Modifiers::CTRL)]
            ),
            (
                "Ctrl+Up, Ctrl+Down",
                "Open the command history",
                vec![
                    (Key::ArrowUp, Modifiers::CTRL),
                    (Key::ArrowDown, Modifiers::CTRL)
                ]
            ),
            (
                "Ctrl+D",
                "Open the bookmark popup; the command line keeps its text",
                vec![(Key::D, Modifiers::CTRL)]
            ),
            (
                "Ctrl+,",
                "Open Settings; the command line keeps its text",
                vec![(Key::Comma, Modifiers::CTRL)]
            ),
            (
                "Ctrl+Shift+Enter",
                "Copy the full path of the item under the cursor; the command line keeps its text",
                vec![(Key::Enter, Modifiers::CTRL | Modifiers::SHIFT)]
            ),
            (
                "Alt+F1",
                "Open the left drive menu; the command line keeps its text",
                vec![(Key::F1, Modifiers::ALT)]
            ),
            (
                "Alt+F2",
                "Open the right drive menu; the command line keeps its text",
                vec![(Key::F2, Modifiers::ALT)]
            ),
            (
                "Alt+F7",
                "Find files; the command line keeps its text",
                vec![(Key::F7, Modifiers::ALT)]
            ),
        ]
    );
}

/// Spot-check 3 of 5 (DESIGN.md 5.23, section 5 "Command history popup"):
/// the exact row text, cross-checked by hand against the design doc's
/// table rather than trusting any prior report.
#[test]
fn history_popup_rows_match_design_doc_5_23_section_5() {
    assert_eq!(
        row_texts(HelpContext::HistoryPopup),
        vec![
            ("Up, Ctrl+Up", "Older entry"),
            ("Down, Ctrl+Down", "Newer entry"),
            (
                "Enter",
                "Put the entry in the command line (it does not run)"
            ),
            ("Esc", "Close"),
            ("Typing", "Filter the list"),
        ]
    );
}

/// Spot-check 4 of 5 (DESIGN.md 5.23, section 7 "Bookmark popup (Ctrl+D)").
#[test]
fn bookmark_popup_rows_match_design_doc_5_23_section_7() {
    assert_eq!(
        row_texts(HelpContext::BookmarkPopup),
        vec![
            ("Up, Down, Home, End", "Move the highlight"),
            ("Enter", "Go to the highlighted bookmark"),
            ("Insert", "Bookmark the panel's folder"),
            ("Delete", "Remove the highlighted bookmark"),
            (
                "Ctrl+Up / Ctrl+Down",
                "Move the highlighted bookmark up / down"
            ),
            ("Ctrl+P", "Save/forget the highlighted bookmark's password"),
            ("Esc, Ctrl+D", "Close"),
        ]
    );
}

/// Spot-check 5 of 5 (DESIGN.md 5.23, section 12 "Viewer (F3)").
#[test]
fn viewer_rows_match_design_doc_5_23_section_12() {
    assert_eq!(
        row_texts(HelpContext::Viewer),
        vec![
            ("F2", "Switch between Text and Hex"),
            ("Up / Down", "Scroll one line"),
            ("PageUp / PageDown", "Scroll one page"),
            ("Home, Ctrl+Home", "Go to the start"),
            ("End, Ctrl+End", "Go to the end"),
            ("Left / Right", "Scroll sideways (Hex)"),
            ("Esc", "Close the viewer"),
            (
                "Embedded program",
                "After you click into it, keys go to the program; click the \
                 viewer's status bar to get Esc and F1 back"
            ),
        ]
    );
}

/// F44.6 (DESIGN.md 5.23, `ui/keys.rs::map_key_help_key` doc comment, and
/// the 14th KEY_HELP section "This window"): each of the 7
/// `KeyHelpAction` variants has exactly the plain key(s) listed in
/// KEY_HELP's "This window" section as its trigger - scroll by one row
/// (`ArrowUp`/`ArrowDown`), by one page (`PageUp`/`PageDown`), to the top or
/// bottom (`Home`/`End`), or close (`Escape`).
#[test]
fn every_key_help_action_variant_has_its_documented_trigger() {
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

/// Each of the 7 variants is reachable by exactly one documented key (no
/// two variants share a trigger, and no trigger maps to two variants) -
/// `KeyHelpAction` derives `PartialEq`/`Eq` (DESIGN.md 5.23's signature),
/// which this test exercises directly rather than trusting the derive.
#[test]
fn key_help_action_triggers_are_pairwise_distinct() {
    let none = Modifiers::NONE;
    let triggers = [
        Key::ArrowUp,
        Key::ArrowDown,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
        Key::Escape,
    ];
    let actions: Vec<KeyHelpAction> = triggers
        .iter()
        .map(|&k| map_key_help_key(k, none).expect("every trigger maps to Some"))
        .collect();
    for (i, a) in actions.iter().enumerate() {
        for (j, b) in actions.iter().enumerate() {
            if i != j {
                assert_ne!(
                    a, b,
                    "triggers {:?} and {:?} must not share a KeyHelpAction",
                    triggers[i], triggers[j]
                );
            }
        }
    }
}

/// F44.6's own text: "Tab, Enter, F1 and every other key do nothing" inside
/// the Keyboard shortcuts window - `is_key_help_key`'s own chord (plain F1)
/// is the key that *opens* the window elsewhere, not a key the window itself
/// reacts to once open.
#[test]
fn tab_enter_f1_and_other_plain_keys_do_nothing() {
    let none = Modifiers::NONE;
    assert_eq!(map_key_help_key(Key::Tab, none), None);
    assert_eq!(map_key_help_key(Key::Enter, none), None);
    assert_eq!(map_key_help_key(Key::F1, none), None);
    assert_eq!(map_key_help_key(Key::A, none), None);
    assert_eq!(map_key_help_key(Key::Space, none), None);
}

/// F44.6 ("plain keys only", mirroring `map_viewer_key`/`map_compare_key`'s
/// own exact-`NONE` shape): every one of the 7 documented triggers stops
/// mapping to its action once *any* modifier is held, including the
/// Shift/Ctrl/Alt/Ctrl+Shift/Ctrl+Alt/Shift+Alt set the coverage test itself
/// tries.
#[test]
fn documented_triggers_give_none_under_every_held_modifier() {
    let triggers = [
        Key::ArrowUp,
        Key::ArrowDown,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
        Key::Escape,
    ];
    let modifier_sets = [
        Modifiers::SHIFT,
        Modifiers::CTRL,
        Modifiers::ALT,
        Modifiers::CTRL | Modifiers::SHIFT,
        Modifiers::CTRL | Modifiers::ALT,
        Modifiers::SHIFT | Modifiers::ALT,
    ];
    for key in triggers {
        for mods in modifier_sets {
            assert_eq!(
                map_key_help_key(key, mods),
                None,
                "{key:?}/{mods:?} must give None once a modifier is held"
            );
        }
    }
}

/// `KeyHelpAction` is `Copy`/`Clone`/`Debug` per its own derive
/// (DESIGN.md 5.23's signature comment lists the type but not its traits
/// explicitly; `ui/key_help.rs`'s existing tests already rely on `Debug`
/// for assertion messages) - this exercises that a value can be copied and
/// printed without borrowing tricks, the shape T219's future renderer will
/// need.
#[test]
fn key_help_action_is_copy_and_debuggable() {
    let action = map_key_help_key(Key::Home, Modifiers::NONE).unwrap();
    let copied = action;
    assert_eq!(format!("{action:?}"), format!("{copied:?}"));
    assert_eq!(action, KeyHelpAction::Top);
}
