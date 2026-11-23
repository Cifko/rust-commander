//! F46's egui-free core (DESIGN.md 5.25): what a right-click on a panel row
//! or on a panel's background means (`ContextTarget`/`MenuRequest`/
//! `menu_items`, F46.1/F46.3/Q264/Q265), plus the trait later tasks wire a
//! real Windows implementation into (`ShellMenu`) and its no-op default
//! (`NoShellMenu`, F46.13). Nothing here depends on `egui`, touches the file
//! system, or is specific to Windows - `ui/mod.rs`/`ui/panel_view.rs` (T243)
//! are the only places that read egui's own pointer/click state, and
//! `windows.rs` (T242's `ShellContextMenu`) is the only place that calls a
//! real Windows API.

#[cfg(windows)]
pub mod windows;

use std::path::PathBuf;

use crate::app::Side;
use crate::fs::EntryKind;
use crate::panel::PanelState;

/// Where a right-click landed (F46.1): a row (which may be `[..]`, a
/// directory or a file), or the empty area below the last row / the whole
/// list body of an empty panel (F46.1, F46.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextTarget {
    Row(usize),
    Background,
}

/// Everything the menu needs, fixed at the right-click (as `DragOut` is for
/// F39). `AppState::context_click` (T241) builds one of these and stores it
/// in `pending_context_menu`; `ShellMenu::show` (T242) reads it and never
/// mutates it.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuRequest {
    pub side: Side,
    /// The panel's real `path` at the click.
    pub folder: PathBuf,
    /// `display_path` (F23.6), for F46.11's error texts.
    pub folder_shown: String,
    /// F46.3's order, clicked row first; empty means the background menu.
    pub names: Vec<String>,
    /// Exactly one name, and it is an `EntryKind::Dir` (F46.9).
    pub single_dir: bool,
    /// Shift held at the right-click (F46.5, Q270).
    pub extended: bool,
    /// The release point, in the main window's client area, physical pixels.
    pub client_pos: (f32, f32),
}

/// F46.1, F46.3, Q264, Q265. Pure; never touches the file system.
///
/// Shares its "marked means all marks, otherwise just this row" rule with
/// [`crate::dnd::drag_out_items`] (F39.7); the two differ only in that this
/// one puts the clicked row first (Q264), where `drag_out_items` keeps the
/// panel's shown order throughout.
///
/// - `Row(r)` on a marked row: every marked row's name, in the panel's shown
///   order, except the clicked row goes first (F46.3's example: marking
///   `x.txt` and `y.txt`, then right-clicking `y.txt`, gives `["y.txt",
///   "x.txt"]`). `single_dir` is `true` only when that whole set is exactly
///   one name, and it is a directory.
/// - `Row(r)` on an unmarked row, even when other rows are marked: just that
///   row's own name, alone. The other marks are read but never changed here.
/// - `Row(r)` on `[..]` (`EntryKind::Parent`), or `Background`: `(vec![],
///   false)` - the background-menu case (F46.4, Q265), including an empty
///   panel's `Background`.
/// - An out-of-range `Row(r)`: `None`.
pub fn menu_items(panel: &PanelState, target: ContextTarget) -> Option<(Vec<String>, bool)> {
    let row = match target {
        ContextTarget::Background => return Some((Vec::new(), false)),
        ContextTarget::Row(row) => row,
    };
    let entry = panel.entries.get(row)?;
    if entry.kind == EntryKind::Parent {
        return Some((Vec::new(), false));
    }
    let mut names = vec![entry.name.clone()];
    if panel.is_marked(row) {
        names.extend(
            panel
                .entries
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != row && panel.is_marked(i))
                .map(|(_, e)| e.name.clone()),
        );
    }
    let single_dir = names.len() == 1 && entry.kind == EntryKind::Dir;
    Some((names, single_dir))
}

/// `ShellMenu::show`'s result (5.25).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuOutcome {
    /// F46.7: `TrackPopupMenuEx` returned 0 - closed with nothing picked.
    Dismissed,
    /// F46.6/F46.8: an entry was handed to `InvokeCommand` (whatever it
    /// returned, Q272).
    Invoked,
    /// F46.9: `open` on a `single_dir` request; nothing was invoked.
    OpenFolder,
}

/// The menu could not even be built (F46.11). `path` is the shown form of
/// the first item that failed, or the folder for a background menu;
/// `reason` is formatted as F39.9 formats OS errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellMenuError {
    pub path: String,
    pub reason: String,
}

/// Builds, shows and (unless `OpenFolder`) invokes a native context menu for
/// `req`. The real (Windows-only) implementation is `ShellContextMenu`
/// (T242); every other platform and every test uses [`NoShellMenu`].
pub trait ShellMenu {
    /// Blocks the UI thread while the menu is built, while it is open and
    /// while a synchronous entry runs (Q273). `hwnd` is the main window's
    /// raw HWND (`CommanderApp::main_hwnd`, as for `DragSource`).
    fn show(
        &mut self,
        hwnd: Option<isize>,
        req: &MenuRequest,
    ) -> Result<MenuOutcome, ShellMenuError>;

    /// Q275: called once from `CommanderApp::on_exit`. The default does
    /// nothing, which is correct for every non-Windows platform.
    fn flush_clipboard(&mut self) {}
}

/// The default, non-Windows `ShellMenu` (F46.13): touches nothing and always
/// reports `Dismissed`, so a right-click gesture never does anything beyond
/// F46.2 on a platform with no real implementation.
pub struct NoShellMenu;

impl ShellMenu for NoShellMenu {
    fn show(
        &mut self,
        _hwnd: Option<isize>,
        _req: &MenuRequest,
    ) -> Result<MenuOutcome, ShellMenuError> {
        Ok(MenuOutcome::Dismissed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_panel_with_entries(dirs: &[&str], files: &[&str]) -> (tempfile::TempDir, PanelState) {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in dirs {
            std::fs::create_dir(dir.path().join(name)).expect("mkdir");
        }
        for name in files {
            std::fs::write(dir.path().join(name), b"x").expect("write file");
        }
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        (dir, panel)
    }

    fn row_of(panel: &PanelState, name: &str) -> usize {
        panel
            .entries
            .iter()
            .position(|e| e.name == name)
            .unwrap_or_else(|| panic!("no row named {name}"))
    }

    #[test]
    fn marked_row_gives_every_marked_name_clicked_first() {
        let (_dir, mut panel) = open_panel_with_entries(&[], &["x.txt", "y.txt", "z.txt"]);
        let x = row_of(&panel, "x.txt");
        let y = row_of(&panel, "y.txt");
        let z = row_of(&panel, "z.txt");
        panel.toggle_mark_at(x);
        panel.toggle_mark_at(y);

        // Right-clicking the marked y.txt: y.txt first, then x.txt.
        let (names, single_dir) = menu_items(&panel, ContextTarget::Row(y)).expect("item menu");
        assert_eq!(names, vec!["y.txt".to_string(), "x.txt".to_string()]);
        assert!(!single_dir);

        // Right-clicking the unmarked z.txt: z.txt alone. x/y stay marked.
        let (names, single_dir) = menu_items(&panel, ContextTarget::Row(z)).expect("item menu");
        assert_eq!(names, vec!["z.txt".to_string()]);
        assert!(!single_dir);
        assert!(panel.is_marked(x));
        assert!(panel.is_marked(y));
    }

    #[test]
    fn marked_row_with_three_plus_marks_keeps_clicked_row_first_and_rest_in_shown_order() {
        // Regression for the 2-entry case accidentally looking right by
        // coincidence: mark four rows out of five and right-click one in the
        // middle of the marked set, so a bug that happened to only reorder
        // the first two marked names would be caught here.
        let (_dir, mut panel) =
            open_panel_with_entries(&[], &["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);
        let a = row_of(&panel, "a.txt");
        let b = row_of(&panel, "b.txt");
        let c = row_of(&panel, "c.txt");
        let d = row_of(&panel, "d.txt");
        // e.txt stays unmarked.
        panel.toggle_mark_at(a);
        panel.toggle_mark_at(b);
        panel.toggle_mark_at(c);
        panel.toggle_mark_at(d);

        let (names, single_dir) = menu_items(&panel, ContextTarget::Row(c)).expect("item menu");
        assert_eq!(
            names,
            vec![
                "c.txt".to_string(),
                "a.txt".to_string(),
                "b.txt".to_string(),
                "d.txt".to_string(),
            ]
        );
        assert!(!single_dir);
    }

    #[test]
    fn parent_row_can_never_be_marked_and_always_gives_the_background_menu() {
        // Pins the invariant `toggle_mark_at`/`set_mark_at` already guard
        // (panel.rs): `..` can never become marked. If a future change to
        // either ever let `[..]` get marked, `is_marked` would start
        // returning true here and `menu_items` would need to special-case
        // it to stay on the background menu - this test fails first, not
        // just panel.rs's own tests.
        let (_dir, mut panel) = open_panel_with_entries(&["sub"], &["x.txt"]);
        let parent_row = row_of(&panel, "..");

        panel.toggle_mark_at(parent_row);
        assert!(!panel.is_marked(parent_row));
        assert_eq!(
            menu_items(&panel, ContextTarget::Row(parent_row)),
            Some((Vec::new(), false))
        );

        panel.set_mark_at(parent_row, true);
        assert!(!panel.is_marked(parent_row));
        assert_eq!(
            menu_items(&panel, ContextTarget::Row(parent_row)),
            Some((Vec::new(), false))
        );
    }

    #[test]
    fn marked_folder_alone_is_single_dir() {
        let (_dir, mut panel) = open_panel_with_entries(&["sub"], &[]);
        let sub = row_of(&panel, "sub");
        panel.toggle_mark_at(sub);

        let (names, single_dir) = menu_items(&panel, ContextTarget::Row(sub)).expect("item menu");
        assert_eq!(names, vec!["sub".to_string()]);
        assert!(single_dir);
    }

    #[test]
    fn marked_folder_plus_a_file_is_not_single_dir() {
        let (_dir, mut panel) = open_panel_with_entries(&["sub"], &["x.txt"]);
        let sub = row_of(&panel, "sub");
        let x = row_of(&panel, "x.txt");
        panel.toggle_mark_at(sub);
        panel.toggle_mark_at(x);

        let (names, single_dir) = menu_items(&panel, ContextTarget::Row(sub)).expect("item menu");
        assert_eq!(names.len(), 2);
        assert!(!single_dir);
    }

    #[test]
    fn dot_dot_and_background_give_the_background_menu() {
        let (_dir, panel) = open_panel_with_entries(&["sub"], &["x.txt"]);
        let parent_row = row_of(&panel, "..");

        assert_eq!(
            menu_items(&panel, ContextTarget::Row(parent_row)),
            Some((Vec::new(), false))
        );
        assert_eq!(
            menu_items(&panel, ContextTarget::Background),
            Some((Vec::new(), false))
        );
    }

    #[test]
    fn out_of_range_row_gives_none() {
        let (_dir, panel) = open_panel_with_entries(&[], &["x.txt"]);

        assert_eq!(menu_items(&panel, ContextTarget::Row(999)), None);
    }

    #[test]
    fn empty_panel_background_gives_the_background_menu() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        assert_eq!(
            menu_items(&panel, ContextTarget::Background),
            Some((Vec::new(), false))
        );
    }

    #[test]
    fn no_shell_menu_always_dismisses() {
        let mut menu = NoShellMenu;
        let req = MenuRequest {
            side: Side::Left,
            folder: PathBuf::from("C:\\"),
            folder_shown: "C:\\".to_string(),
            names: Vec::new(),
            single_dir: false,
            extended: false,
            client_pos: (0.0, 0.0),
        };

        assert_eq!(menu.show(None, &req), Ok(MenuOutcome::Dismissed));
    }
}
