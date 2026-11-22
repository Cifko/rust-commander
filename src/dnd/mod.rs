//! F39's egui-free core (DESIGN.md 5.19): what is dragged out of a panel
//! (`DragOut`/`drag_out_items`, F39.7) and what a drop on a panel does
//! (`DropPlan`/`plan_drop`, F39.3-F39.5), plus the traits later tasks wire
//! real Windows implementations into (`DragSource`/`PointerProbe`) and their
//! no-op defaults (`NoDragSource`/`NoPointerProbe`). Nothing here depends on
//! `egui` or touches the file system - `ui/mod.rs`/`ui/panel_view.rs` (T175,
//! T177) are the only places that read egui's own drag/drop state, and
//! `windows.rs` (T175's `WinPointerProbe`, T176's `ShellDragSource`) is the
//! only place that calls a real Windows API.

#[cfg(windows)]
pub mod windows;

use std::path::{Path, PathBuf};

use crate::fs::EntryKind;
use crate::panel::PanelState;
use crate::remote::looks_like_url;
use crate::settings::same_folder;

/// The rows offered to Windows by a drag out (F39.6-F39.8): `folder` is the
/// panel's current folder, and `names` (never empty) are the file names
/// inside it, in the panel's own listing order. `ShellDragSource::prepare`
/// (T176) resolves each of `folder.join(name)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragOut {
    pub folder: PathBuf,
    pub names: Vec<String>,
}

/// F39.7: what a press-and-drag on `panel`'s row `row` carries. `None` for
/// `[..]`, an out-of-range row, an empty panel (both of these simply fall out
/// of `panel.entries.get(row)` returning `None`), or `is_share_list` (F39.6's
/// "rows of a server's share list" are never draggable). Otherwise: every
/// marked row of `panel` when `row` itself is marked, or just `row` when it
/// is not - marks themselves are never read here other than through
/// `PanelState::is_marked`, and are never changed (this takes `&PanelState`,
/// not `&mut`).
///
/// `panel.archive.is_some()` is excluded the same way: an F40 archive row
/// (T180) can carry a deliberately unsafe, drive-prefixed `name` (`name_ok:
/// false`, still listed for browsing) that `ShellDragSource::prepare`
/// (T176) would resolve via `folder.join(name)` into a real shell item
/// outside the archive, through the same `Path::join`-drive-prefix quirk
/// already found and fixed elsewhere (T180/T183/T184). This is a stopgap
/// ahead of T187 ("Drag-and-drop rules for archive panels"), which will
/// build the complete archive-drag-and-drop behavior; this early exclusion
/// already satisfies that task's own planned "`drag_out_items` returns
/// `None` for a panel inside an archive" requirement.
///
/// `panel.remote.is_some()` (F41.15/T202) is excluded for a simpler reason:
/// `panel.path` for a remote panel is a display-only URL (F41, Q218), never
/// a real folder `ShellDragSource::prepare` could resolve `folder.join(name)`
/// against, and F41 has no local temporary copy of a remote file to offer
/// the shell instead (F41.13's download-on-open only ever runs for Enter/F3/
/// F4, never for a drag). "Rows of a remote panel are not draggable" is
/// F41.15's own wording for this, mirroring the archive rule above.
pub fn drag_out_items(panel: &PanelState, row: usize, is_share_list: bool) -> Option<DragOut> {
    if is_share_list || panel.archive.is_some() || panel.remote.is_some() {
        return None;
    }
    let entry = panel.entries.get(row)?;
    if entry.kind == EntryKind::Parent {
        return None;
    }
    let names = if panel.is_marked(row) {
        panel
            .entries
            .iter()
            .enumerate()
            .filter(|(i, _)| panel.is_marked(*i))
            .map(|(_, e)| e.name.clone())
            .collect()
    } else {
        vec![entry.name.clone()]
    };
    Some(DragOut {
        folder: panel.path.clone(),
        names,
    })
}

/// What a drop on a panel does, once [`plan_drop`] has worked it out
/// (`AppState::drop_files`, F39.3-F39.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropPlan {
    /// F39.4: nothing happens - no dialog, no message, no change.
    Ignore,
    /// F39.5's share-list message, already formatted.
    Error(String),
    /// F39.3: open the Copy dialog. `sources` are every dropped path,
    /// unchanged; `text` is `Dialog::Transfer`'s editable target field,
    /// already prefilled (F39.3's "the target field is prefilled with the
    /// target folder as shown followed by `\`", Q197).
    Copy { sources: Vec<PathBuf>, text: String },
}

/// F39.3-F39.5's pure decision for a drop of `paths` on a panel showing
/// `folder` (displayed as `folder_display`, F23.6). `share_list_server` is
/// `Some(server)` exactly when that panel shows `server`'s share list
/// (F23.14) - this never touches the file system, so it cannot be told any
/// other way.
///
/// - `share_list_server` being `Some` always wins (F39.5): a share list is
///   never a valid drop target, whatever was dropped.
/// - Otherwise, F39.4: if every dropped path's parent folder is `folder`
///   (`same_folder`, F6.14 - this is "dropping files back where they came
///   from"), the drop does nothing. If only *some* of them are, every path
///   still goes into the dialog (F39.4's last paragraph) - only *all* of
///   them being already there triggers `Ignore`.
/// - Otherwise, F39.3: `Copy` with every dropped path and the prefilled
///   target field. The prompt line itself (`Copy "<name>" to` / `Copy <N>
///   item(s) to`) is not stored here - `ui/dialogs.rs` already computes it
///   from `Dialog::Transfer`'s `sources` via the existing `transfer_prompt`
///   (F3.1), unchanged by F39.
pub fn plan_drop(
    folder: &Path,
    folder_display: &str,
    share_list_server: Option<&str>,
    paths: &[PathBuf],
) -> DropPlan {
    if let Some(server) = share_list_server {
        return DropPlan::Error(format!(
            "Cannot copy into the share list of \"\\\\{server}\". Open one of its shares first."
        ));
    }
    let all_already_here = paths.iter().all(|path| {
        path.parent()
            .is_some_and(|parent| same_folder(parent, folder))
    });
    if all_already_here {
        return DropPlan::Ignore;
    }
    // F41.15/T200: a drop on a remote panel prefills the same way
    // `AppState::transfer_prefill` does for a remote target (F41.9) - `/`,
    // never `\`, so the prefilled text stays a retypable URL.
    let sep = if looks_like_url(folder_display) {
        '/'
    } else {
        '\\'
    };
    let mut text = folder_display.to_string();
    if !text.ends_with(sep) {
        text.push(sep);
    }
    DropPlan::Copy {
        sources: paths.to_vec(),
        text,
    }
}

/// How a drag out ended (F39.8): handed to the drop target (`Dropped`), or
/// cancelled with Esc or a drop nothing accepts (`Cancelled`). Either way
/// nothing in the panel changes - `AppState` has nothing to do with the
/// outcome itself, only with an `Err` (`drag_out_failed`, F39.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
    Dropped,
    Cancelled,
}

/// F39.9: a drag that could not even start, because Windows refused one of
/// the dragged items. `path` is the first one that failed (for several
/// items); `reason` is the OS text, formatted the way the app already
/// formats OS errors (F1.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragError {
    pub path: PathBuf,
    pub reason: String,
}

/// Runs a real OS drag-out (F39.6-F39.9). `hwnd` is the main window's raw
/// HWND (`None` when it isn't available yet). `run` blocks until the drop or
/// cancel (Q200) - this is exactly the "egui-free" boundary T176's
/// `ShellDragSource` (Windows) fills in; every other platform and every test
/// uses [`NoDragSource`].
pub trait DragSource {
    fn run(&mut self, hwnd: Option<isize>, drag: &DragOut) -> Result<DragOutcome, DragError>;
}

/// The default, non-Windows `DragSource` (F39.12): touches nothing and
/// always reports `Cancelled`, so the drag-start gesture (T177) never does
/// anything on a platform with no real implementation.
pub struct NoDragSource;

impl DragSource for NoDragSource {
    fn run(&mut self, _hwnd: Option<isize>, _drag: &DragOut) -> Result<DragOutcome, DragError> {
        Ok(DragOutcome::Cancelled)
    }
}

/// Finds the OS pointer position in the main window's client area, in
/// physical pixels (Q195) - needed because the source program holds the
/// mouse capture during a drag in, so egui's own pointer position goes
/// stale. `None` when it cannot be read; `ui/mod.rs` (T175) then falls back
/// to the active panel.
pub trait PointerProbe {
    fn client_pos(&self, hwnd: Option<isize>) -> Option<(f32, f32)>;
}

/// The default, non-Windows `PointerProbe`: always `None`.
pub struct NoPointerProbe;

impl PointerProbe for NoPointerProbe {
    fn client_pos(&self, _hwnd: Option<isize>) -> Option<(f32, f32)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::transfer_prompt;
    use crate::ops::OpKind;

    // ---- drag_out_items (F39.7) ------------------------------------------

    fn open_panel_with_files(names: &[&str]) -> (tempfile::TempDir, PanelState) {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in names {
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
    fn marked_pressed_row_drags_every_marked_row() {
        let (_dir, mut panel) = open_panel_with_files(&["x.txt", "y.txt", "z.txt"]);
        let x = row_of(&panel, "x.txt");
        let y = row_of(&panel, "y.txt");
        let z = row_of(&panel, "z.txt");
        panel.toggle_mark_at(x);
        panel.toggle_mark_at(y);

        // Dragging the marked x.txt drags every marked row (x and y), even
        // though a different row (x itself, here) was pressed.
        let drag = drag_out_items(&panel, x, false).expect("drag");
        assert_eq!(drag.folder, panel.path);
        let mut names = drag.names.clone();
        names.sort();
        assert_eq!(names, vec!["x.txt".to_string(), "y.txt".to_string()]);

        // Dragging the unmarked z.txt drags only z.txt, and x/y stay marked.
        let drag = drag_out_items(&panel, z, false).expect("drag");
        assert_eq!(drag.names, vec!["z.txt".to_string()]);
        assert!(panel.is_marked(x));
        assert!(panel.is_marked(y));
    }

    #[test]
    fn dot_dot_row_is_not_draggable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).expect("mkdir");
        let panel = PanelState::open(sub).expect("open");
        let parent_row = row_of(&panel, "..");

        assert_eq!(drag_out_items(&panel, parent_row, false), None);
    }

    #[test]
    fn out_of_range_row_is_not_draggable() {
        let (_dir, panel) = open_panel_with_files(&["x.txt"]);
        assert_eq!(drag_out_items(&panel, panel.entries.len() + 5, false), None);
    }

    #[test]
    fn empty_panel_is_not_draggable() {
        let (_dir, mut panel) = open_panel_with_files(&["x.txt"]);
        panel.entries.clear();
        assert_eq!(drag_out_items(&panel, 0, false), None);
    }

    #[test]
    fn share_list_row_is_not_draggable() {
        let (_dir, panel) = open_panel_with_files(&["x.txt"]);
        let row = row_of(&panel, "x.txt");
        assert_eq!(drag_out_items(&panel, row, true), None);
    }

    /// A row inside an archive panel must never be draggable, even marked
    /// and even with `is_share_list: false` - mirroring
    /// `share_list_row_is_not_draggable` above. Without this, a row whose
    /// name is drive-prefixed (F40's `name_ok: false`, still listed for
    /// browsing) could be dragged out, and `ShellDragSource::prepare`
    /// (T176) would then resolve `folder.join(name)` into a real shell item
    /// outside the archive instead of the intended, nonexistent
    /// archive-internal path (the same `Path::join`-drive-prefix quirk
    /// T180/T183/T184 already found and fixed elsewhere). This is a
    /// stopgap ahead of T187, which will own the complete archive-aware
    /// drag-and-drop behavior.
    #[test]
    fn archive_row_is_not_draggable() {
        let (_dir, mut panel) = open_panel_with_files(&["x.txt"]);
        let row = row_of(&panel, "x.txt");
        panel.toggle_mark_at(row);
        panel.archive = Some(std::sync::Arc::new(
            crate::archive::ArchiveIndex::from_members(
                PathBuf::from(r"C:\dl\pack.zip"),
                crate::archive::ArchiveFormat::Zip,
                vec![crate::archive::RawMember {
                    index: 0,
                    name: "C:evil.exe".to_string(),
                    is_dir: false,
                    size: 1,
                    modified: None,
                    encrypted: false,
                    skip: false,
                }],
            ),
        ));

        assert_eq!(drag_out_items(&panel, row, false), None);
    }

    /// T187 own coverage: `archive_row_is_not_draggable` above only marks the
    /// single row that is also the pressed row, so it cannot tell "an
    /// archive panel is never draggable" apart from "a *single* marked row's
    /// drag is still refused by the archive check before the mark-set branch
    /// below it ever runs" - this test marks more than one row (a genuine
    /// marked *selection*, pressing a third, unmarked row) in an archive
    /// panel and checks the drag is still `None`. The exclusion sits before
    /// `panel.is_marked`/the marked-rows collection in `drag_out_items`
    /// itself, so this passes unconditionally - but it is cheap to pin
    /// directly rather than only inferred from reading the source.
    #[test]
    fn marked_selection_in_an_archive_panel_is_not_draggable() {
        let (_dir, mut panel) = open_panel_with_files(&["x.txt", "y.txt", "z.txt"]);
        let x = row_of(&panel, "x.txt");
        let y = row_of(&panel, "y.txt");
        let z = row_of(&panel, "z.txt");
        panel.toggle_mark_at(x);
        panel.toggle_mark_at(y);
        panel.archive = Some(std::sync::Arc::new(
            crate::archive::ArchiveIndex::from_members(
                PathBuf::from(r"C:\dl\pack.zip"),
                crate::archive::ArchiveFormat::Zip,
                vec![crate::archive::RawMember {
                    index: 0,
                    name: "C:evil.exe".to_string(),
                    is_dir: false,
                    size: 1,
                    modified: None,
                    encrypted: false,
                    skip: false,
                }],
            ),
        ));

        // Press the unmarked z.txt, which outside an archive would drag the
        // marked selection (x and y, per `marked_pressed_row_drags_every_
        // marked_row` above) - inside one it must still be None.
        assert_eq!(drag_out_items(&panel, z, false), None);
        // Pressing a marked row itself must also still be None.
        assert_eq!(drag_out_items(&panel, x, false), None);
    }

    /// F41.15/T202: a row of a remote panel must never be draggable, the
    /// same rule `archive_row_is_not_draggable` above already pins for an
    /// archive panel - `panel.path` for a remote panel is a display-only
    /// URL, not a real folder `ShellDragSource::prepare` could resolve
    /// `folder.join(name)` against.
    ///
    /// Review MAJOR 1 (T202 round 1): `row` is looked up by name *after*
    /// `panel.entries` is replaced with the remote listing, not before -
    /// `open_panel_with_files`'s own listing has a `[..]` row first (this
    /// isn't the root), so the original "look up `x.txt`'s row, then
    /// overwrite `entries`" order left `row` pointing one past the new,
    /// single-entry listing's only row. `drag_out_items` already returns
    /// `None` for any out-of-range `row` (`out_of_range_row_is_not_
    /// draggable` above), which made the old version of this test pass
    /// for the wrong reason - never actually exercising the `panel.remote`
    /// guard at all. The `assert!(.is_some())` below, taken *before*
    /// `panel.remote` is set, pins that `row` is in range and would
    /// otherwise drag, so the final assertion is actually attributable to
    /// the remote guard alone.
    #[test]
    fn remote_row_is_not_draggable() {
        let (_dir, mut panel) = open_panel_with_files(&["x.txt"]);
        panel.entries = vec![crate::fs::Entry {
            name: "notes.txt".to_string(),
            kind: EntryKind::File,
            size: 1,
            modified: None,
            hidden: false,
        }];
        let row = row_of(&panel, "notes.txt");
        assert!(
            drag_out_items(&panel, row, false).is_some(),
            "sanity: this row must be draggable before `panel.remote` is set"
        );

        let loc = crate::remote::RemoteLoc {
            server: crate::remote::ServerKey {
                scheme: crate::remote::Scheme::Sftp,
                user: "bob".to_string(),
                host: "srv".to_string(),
                host_shown: "srv".to_string(),
                port: 22,
            },
            path: crate::remote::RemotePath::root().child("home"),
        };
        panel.path = PathBuf::from(loc.shown());
        panel.remote = Some(loc);

        assert_eq!(drag_out_items(&panel, row, false), None);
    }

    /// T202 independent tester pass: mirrors `marked_selection_in_an_archive_
    /// panel_is_not_draggable` above, for a remote panel instead of an
    /// archive one - a genuine marked *selection* (more than one row), with
    /// an unmarked row pressed, must still come back `None`, not just a
    /// single pressed-and-marked row (which `remote_row_is_not_draggable`
    /// above already covers). This pins that the `panel.remote.is_some()`
    /// guard sits ahead of the mark-set collection in `drag_out_items`,
    /// exactly like the archive guard.
    #[test]
    fn remote_marked_selection_is_not_draggable() {
        let (_dir, mut panel) = open_panel_with_files(&["x.txt", "y.txt", "z.txt"]);
        panel.entries = vec![
            crate::fs::Entry {
                name: "notes.txt".to_string(),
                kind: EntryKind::File,
                size: 1,
                modified: None,
                hidden: false,
            },
            crate::fs::Entry {
                name: "photo.jpg".to_string(),
                kind: EntryKind::File,
                size: 2,
                modified: None,
                hidden: false,
            },
            crate::fs::Entry {
                name: "docs".to_string(),
                kind: EntryKind::Dir,
                size: 0,
                modified: None,
                hidden: false,
            },
        ];
        let notes = row_of(&panel, "notes.txt");
        let photo = row_of(&panel, "photo.jpg");
        let docs = row_of(&panel, "docs");
        panel.toggle_mark_at(notes);
        panel.toggle_mark_at(photo);
        assert!(
            drag_out_items(&panel, docs, false).is_some(),
            "sanity: this marked selection must be draggable before \
             `panel.remote` is set"
        );

        let loc = crate::remote::RemoteLoc {
            server: crate::remote::ServerKey {
                scheme: crate::remote::Scheme::Sftp,
                user: "bob".to_string(),
                host: "srv".to_string(),
                host_shown: "srv".to_string(),
                port: 22,
            },
            path: crate::remote::RemotePath::root().child("home"),
        };
        panel.path = PathBuf::from(loc.shown());
        panel.remote = Some(loc);

        // Pressing the unmarked docs row, which outside a remote panel would
        // drag the marked selection (notes.txt and photo.jpg).
        assert_eq!(drag_out_items(&panel, docs, false), None);
        // Pressing a marked row itself must also still be None.
        assert_eq!(drag_out_items(&panel, notes, false), None);
    }

    /// F39.6's "These are not draggable" list names `[..]`, empty space, the
    /// headers/status line and share-list rows - but not folders. A plain
    /// subfolder row must drag exactly like a file row.
    #[test]
    fn folder_row_is_draggable() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let row = row_of(&panel, "sub");

        let drag = drag_out_items(&panel, row, false).expect("drag");
        assert_eq!(drag.folder, panel.path);
        assert_eq!(drag.names, vec!["sub".to_string()]);
    }

    /// `DragOut`'s doc comment promises "the panel's own listing order", not
    /// the order rows were marked in. Mark three files in an order that is
    /// neither their creation order nor their alphabetical order, then check
    /// that the drag still comes back sorted the way the panel lists them
    /// (`sort_entries`'s default name order), proving the marked branch
    /// walks `panel.entries` rather than, say, the mark set's own (sorted-by-
    /// insertion-irrelevant, `BTreeSet<String>`-backed) iteration order by
    /// coincidence.
    #[test]
    fn marked_drag_preserves_the_panels_own_listing_order() {
        let (_dir, mut panel) = open_panel_with_files(&["m.txt", "a.txt", "z.txt"]);
        let m = row_of(&panel, "m.txt");
        let a = row_of(&panel, "a.txt");
        let z = row_of(&panel, "z.txt");
        // Mark in z, m, a order - the reverse of listing order.
        panel.toggle_mark_at(z);
        panel.toggle_mark_at(m);
        panel.toggle_mark_at(a);

        let drag = drag_out_items(&panel, m, false).expect("drag");

        let listing_order: Vec<String> = panel
            .entries
            .iter()
            .filter(|e| e.kind != EntryKind::Parent)
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(drag.names, listing_order);
    }

    // ---- plan_drop (F39.3-F39.5) ------------------------------------------

    #[cfg(windows)]
    #[test]
    fn one_dropped_file_gives_the_single_item_wording_and_no_file_name_in_the_field() {
        let folder = PathBuf::from(r"D:\b");
        let dropped = vec![PathBuf::from(r"C:\tmp\x.txt")];

        let plan = plan_drop(&folder, r"D:\b", None, &dropped);
        match plan {
            DropPlan::Copy { sources, text } => {
                assert_eq!(sources, dropped);
                assert_eq!(text, r"D:\b\");
                assert_eq!(transfer_prompt(OpKind::Copy, &sources), "Copy \"x.txt\" to");
            }
            other => panic!("expected Copy, got {other:?}"),
        }
    }

    #[test]
    fn several_dropped_items_give_the_item_count_wording() {
        let folder = PathBuf::from(r"D:\b");
        let dropped = vec![
            PathBuf::from(r"C:\tmp\x.txt"),
            PathBuf::from(r"C:\tmp\pics"),
        ];

        let plan = plan_drop(&folder, r"D:\b", None, &dropped);
        match plan {
            DropPlan::Copy { sources, text } => {
                assert_eq!(sources, dropped);
                assert_eq!(text, r"D:\b\");
                assert_eq!(transfer_prompt(OpKind::Copy, &sources), "Copy 2 item(s) to");
            }
            other => panic!("expected Copy, got {other:?}"),
        }
    }

    #[test]
    fn unc_target_gets_a_trailing_backslash() {
        let folder = PathBuf::from(r"\\srv\share\docs");
        let dropped = vec![PathBuf::from(r"C:\tmp\x.txt")];

        let plan = plan_drop(&folder, r"\\srv\share\docs", None, &dropped);
        match plan {
            DropPlan::Copy { text, .. } => assert_eq!(text, r"\\srv\share\docs\"),
            other => panic!("expected Copy, got {other:?}"),
        }
    }

    #[test]
    fn share_root_target_does_not_double_its_trailing_backslash() {
        let folder = PathBuf::from(r"\\srv\share\");
        let dropped = vec![PathBuf::from(r"C:\tmp\x.txt")];

        let plan = plan_drop(&folder, r"\\srv\share\", None, &dropped);
        match plan {
            DropPlan::Copy { text, .. } => assert_eq!(text, r"\\srv\share\"),
            other => panic!("expected Copy, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn every_source_already_in_the_target_folder_is_ignored() {
        let folder = PathBuf::from(r"D:\a");
        let dropped = vec![PathBuf::from(r"D:\a\x.txt"), PathBuf::from(r"D:\a\y.txt")];

        assert_eq!(
            plan_drop(&folder, r"D:\a", None, &dropped),
            DropPlan::Ignore
        );
    }

    #[test]
    fn a_mix_of_in_folder_and_not_still_copies_every_path() {
        let folder = PathBuf::from(r"D:\a");
        let dropped = vec![
            PathBuf::from(r"D:\a\x.txt"), // already in the target folder
            PathBuf::from(r"C:\tmp\z.txt"),
        ];

        let plan = plan_drop(&folder, r"D:\a", None, &dropped);
        match plan {
            DropPlan::Copy { sources, .. } => assert_eq!(sources, dropped),
            other => panic!("expected Copy, got {other:?}"),
        }
    }

    #[test]
    fn a_share_list_target_gives_the_exact_error_text() {
        let folder = PathBuf::from(r"\\srv");
        let dropped = vec![PathBuf::from(r"C:\tmp\x.txt")];

        let plan = plan_drop(&folder, r"\\srv", Some("srv"), &dropped);
        assert_eq!(
            plan,
            DropPlan::Error(
                "Cannot copy into the share list of \"\\\\srv\". Open one of its shares first."
                    .to_string()
            )
        );
    }

    /// `share_list_server` being `Some` "always wins" (the doc comment
    /// above `plan_drop`), even when every dropped path's parent is already
    /// `folder` - i.e. the F39.4 "ignore, already here" check must not run
    /// (or win) before the F39.5 share-list check. Both paths' parent here
    /// is `\\srv` itself, which would give `Ignore` for a non-share-list
    /// target (see `every_source_already_in_the_target_folder_is_ignored`).
    #[test]
    fn share_list_error_wins_even_when_every_dropped_path_is_already_in_the_folder() {
        let folder = PathBuf::from(r"\\srv");
        let dropped = vec![PathBuf::from(r"\\srv\x.txt")];

        let plan = plan_drop(&folder, r"\\srv", Some("srv"), &dropped);
        assert_eq!(
            plan,
            DropPlan::Error(
                "Cannot copy into the share list of \"\\\\srv\". Open one of its shares first."
                    .to_string()
            )
        );
    }

    /// `same_folder` (F6.14) is case-insensitive. `plan_drop` must go
    /// through it rather than a bytewise comparison, so a dropped path whose
    /// parent differs from the target only by case is still "already here"
    /// and gets `Ignore`.
    #[cfg(windows)]
    #[test]
    fn source_parent_that_differs_only_by_case_is_still_the_same_folder() {
        let folder = PathBuf::from(r"D:\a");
        let dropped = vec![PathBuf::from(r"d:\A\x.txt")];

        assert_eq!(
            plan_drop(&folder, r"D:\a", None, &dropped),
            DropPlan::Ignore
        );
    }

    /// A dropped path with no parent at all (a bare drive root) must not
    /// panic `plan_drop`, and - since it plainly is not already inside
    /// `folder` - must not be treated as "already here" either: `Path::
    /// parent()` returns `None` for it, so the `all()` check must fail
    /// closed (not already here) rather than vacuously true.
    #[test]
    fn a_dropped_path_with_no_parent_is_not_treated_as_already_in_the_folder() {
        let folder = PathBuf::from(r"D:\a");
        let dropped = vec![PathBuf::from(r"D:\")];

        let plan = plan_drop(&folder, r"D:\a", None, &dropped);
        match plan {
            DropPlan::Copy { sources, .. } => assert_eq!(sources, dropped),
            other => panic!("expected Copy, got {other:?}"),
        }
    }

    /// An empty drop (no paths at all) has nothing to copy, so `plan_drop`
    /// must come out as `Ignore` rather than, say, `Copy` with an empty
    /// `sources` (which would open a Copy dialog with nothing to confirm).
    /// Not currently reachable through `AppState::drop_files` (every real
    /// caller hands it at least one path), but `plan_drop` is a public, pure
    /// function and must not panic or misbehave on this input.
    #[test]
    fn no_dropped_paths_is_ignored() {
        let folder = PathBuf::from(r"D:\a");
        assert_eq!(plan_drop(&folder, r"D:\a", None, &[]), DropPlan::Ignore);
    }
}
