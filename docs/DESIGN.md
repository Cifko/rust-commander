# DESIGN - basic dual-panel file manager (Rust)

Source of truth for *what*: `SPEC.md`. This file is the source of truth for *how*.

## 1. Summary

We are building a small Windows desktop app in Rust. It is a dual-panel ("orthodox") file
manager modelled on the observed behavior of Total Commander, limited to nine things (items 6-9
were added in the second pass, see F6-F9):

1. Two side-by-side panels that list directories and files. You move the cursor with the arrow
   keys and switch the active panel with Tab.
2. Create a directory in the active panel's folder, after a confirmation dialog.
3. Copy the selected items to the other panel's folder, after a confirmation dialog. Progress is
   shown inside the app and does not block the UI.
4. Move the selected items to the other panel's folder, after a confirmation dialog.
5. Delete the selected items, after a confirmation dialog.
6. A Settings menu entry and Settings dialog, with settings saved to a file. It holds the
   settings that items 8 and 9 need, plus the folder the settings file is kept in. The user can
   change that folder, and the file is then moved there (user decision on Q22).
7. Mark and unmark items with Shift+Up/Down and Shift+PageUp/PageDown.
8. Quick search: Alt + typing moves the cursor to an item whose name matches the typed text. The
   match mode (prefix, substring or regex) is a setting.
9. Colour themes: two built-in themes plus user themes where every colour can be edited, all
   managed in Settings. A third built-in entry, `System`, follows the Windows light/dark setting
   live and is the default. Picking `Light`, `Dark` or a user theme fixes the colours, and
   picking `System` again goes back to following Windows (user decisions on Q33 and Q39).

It works on local drives only.

**Non-goals (explicitly not built this pass):**
- Plugins, FTP/SFTP/FTPS, Samba/network shares, UNC paths (SPEC "Out of scope" / "Later").
- Menu bar (**changed by F6:** except the single `Settings` entry that F6 adds; there are
  no other menus and no Alt-letter menu mnemonics, see Q20), button bar, drive button bar,
  free-space display, command line, tabs, quick view, file viewer/editor, opening files with their
  associated application, rename-in-place, search (meaning the find-files dialog; the in-panel
  quick search is F8), file-type filter ("Only files of this type"), NTFS-permission copy,
  verify-after-copy, "F2 Queue", "Tree" and "Options >>" buttons from the copy/move dialog.
- Attributes column (SPEC says no attributes).
- Calculating directory sizes when a directory is marked (observed in the reference, see
  Open question Q9).
- Column-header click sorting (see Q4). A single fixed sort order is used.
- ~~Configuration file or persisted settings.~~ **Design change (F6):** SPEC item 6 now asks for
  settings, and items 8 and 9 say their choices live there, so a settings file is added (F6.5).
  Only the settings listed in F6-F9 are stored. Panel paths, window size and anything else are
  still not persisted (Q17 stands).
- Branding: the "Total Commander" name, its icons, and the "NOT REGISTERED" title must not be
  copied. The window title is our own (`Commander`).

**Non-goals added with F6-F9:**
- Settings other than the quick-search mode (F8), themes (F9) and the settings file's own folder
  (F6.12, user decision on Q22). SPEC says later features will name more.
- A folder picker ("Browse…") for the settings folder, and choosing the settings file's name. The
  folder is typed in and the file is always `settings.toml` (Q38).
- Theme properties other than colours: no fonts, font sizes, row height, icons or transparency
  (Q33). No importing or exporting theme files (Q34).
- Shift+click / Shift+Home / Shift+End range marking, and mark-by-mouse-drag (Q24).
- Case-sensitive quick search, wildcard (`*`/`?`) quick search, and quick search across both
  panels (Q27, Q32).
- Reading or writing the reference app's own configuration files or formats.

## 2. Reference analysis

Artifacts available: `reference/f1-screenshot.png`, `reference/f2-create_directory.png`,
`reference/f3-copy.png`, `reference/f4-move.png`, `reference/f5-delete.png`. There is **no
`reference/notes.md`**, so the "why/when" behind every flow is inferred from single screenshots
plus the one-line feature descriptions in SPEC.md. Anything inferred is marked *(assumed)*.

### 2.1 Main window / panel listing (F1). Source: f1-screenshot.png, plus the background of all others

Observed:
- The window holds two equal-width panels, left and right, split by a thin divider.
- Above each panel is a **path header**, e.g. `d:\Code\Claude\new-project\*.*`. The active
  panel's header is drawn in a stronger highlight colour (left in f1) and the inactive one is
  paler.
- Column headers: `Name | Ext | Size | Date | Attr`. The Name column takes the remaining width;
  the others are narrow. In the reference the Date column is **truncated** (`21-09-2026 1...`).
  SPEC requires the date in full and no Attr column.
- The first row is `[..]` (parent directory), with an "up" icon, size `<DIR>` and a date.
- Directories are shown as `[name]` in square brackets. Size is `<DIR>` and Ext is empty
  (`.claude` and `.git` show no extension, so a leading-dot name is not split).
- Files are split into Name and Ext at the last dot: `CLAUDE.md` -> `CLAUDE` / `md`.
- File size is in bytes with thousands separators: `2,334`, `140,568`.
- The date format is `dd-mm-yyyy hh:mm` (only `dd-mm-yyyy h...` is visible because of
  truncation, so the time part is *(assumed)* to be `HH:MM`, 24h).
- Directories are listed before files in both panels.
- The left panel is sorted by Ext ascending (up arrow on "Ext"). The right panel is sorted by
  Date descending (down arrow on "Date"). So the reference sort is per panel and user-changeable.
- Hidden items are listed: `.git` has attribute `--h-` and a dimmed/ghost icon.
- The **cursor row** has a light-blue fill plus a border (`SPEC` row in f1). Only the active
  panel shows a cursor.
- **Marked (selected) items are drawn in red text**: `move` in f2, `[reference]` in f3, `copy` in
  f4, `create_directory` in f5.
- **Status bar per panel**, e.g. `0 k / 4 k in 0 / 2 file(s), 0 / 2 dir(s)` and
  `137 k / 366 k in 1 / 3 file(s)`. Format: marked-bytes / total-bytes in marked-files /
  total-files, marked-dirs / total-dirs. `k` = bytes / 1024 **rounded down**: 146,025 B -> 142 k,
  and 141,117 + 140,568 + 93,413 = 375,098 B -> 366 k. `[..]` is not counted as a dir. Marked
  directories add 0 to the byte total (f3: `[reference]` is marked but the status shows `0 k`).
  The `, x / y dir(s)` part is left out when the folder has no subdirectories (f2/f4/f5).
- A drive bar (`c d e f g h`) and free-space text sit above each panel. These are out of scope
  except that you must be able to reach other local drives (see Q7).

Not observed / under-documented: the keys used for marking, how you enter a directory, where
the cursor lands after going up, PageUp/PageDown/Home/End, and mouse behavior. See Q2 and Q3.

### 2.2 Create directory (F2). Source: SPEC.md only

- **`reference/f2-create_directory.png` does not show a create-directory dialog.** It shows a
  "Rename/Move "move.png" to" dialog (the same dialog type as f4). So there is **no visual
  reference for this feature**. The design uses a minimal dialog: a title, one text field for the
  new directory name, OK and Cancel (see Q1).
- SPEC: the directory is created "in the active folder", after a "confirmation dialog".

### 2.3 Copy (F3). Source: f3-copy.png

Observed:
- The left panel is active. `[reference]` (a directory) is marked in red. The right panel is at
  `d:\Code\Claude\`.
- A modal dialog appears with the text `Copy 1 file(s) to`. The item count counts a directory as a
  "file".
- The editable, preselected target field is prefilled with `<other panel path>\*.*`
  (`d:\Code\Claude\*.*`).
- A summary line shows `113.05 k` (recursive total bytes), a file icon `2` (recursive file count)
  and a folder icon `1` (dir count).
- Buttons: OK (default), F2 Queue, Tree, Cancel, Options >>. Also a filter combobox and the
  "Copy NTFS permissions" / "Verify" checkboxes. Only **OK / Cancel and the editable target** are
  in scope.
- The reference's progress window is not captured. SPEC changes it anyway: progress must be shown
  **inside the app, non-blocking**.

Not observed: what happens on name conflicts, copying onto itself, errors mid-copy, or
cancellation (Q5, Q6).

### 2.4 Move (F4). Source: f4-move.png (and f2-create_directory.png, which is also a move dialog)

Observed:
- A single marked file `copy.png`. The dialog reads `Rename/Move "copy.png" to`. The target field
  is prefilled with `<other panel path>\<file name>` (`d:\Code\Claude\copy.png`). For a single
  file, the target therefore includes the name, which lets the user rename while moving.
- Same summary line (`137.80 k`, 1 file, 0 dirs) and the same buttons as copy.
- f2 shows the same thing for `move.png`. That confirms the prefill rule for one file.

Not observed: the dialog text and prefill for several items or for a single directory. By analogy
with f3 we assume `Move N item(s) to` and `<other panel path>\` (Q8).

### 2.5 Delete (F5). Source: f5-delete.png

Observed:
- A single marked file `create_directory.png`. A modal message box with a question icon reads
  `Do you really want to move the selected file create_directory.png to the recycle bin?`.
- Buttons: `Yes` (default), `No`, `Cancel`.
- Deletion therefore goes to the **Windows Recycle Bin**, not a permanent delete.

Not observed: the wording for several items or for directories, a permanent-delete variant
(Shift+Del), or the non-empty-directory prompt (Q10).

### 2.6 Things SPEC says to do differently / not to copy
- Columns are Name / Ext / Size / Date with the date **in full** and **no Attr** column. Ext, Size
  and Date have **fixed widths**. **Name is the only flexible column** and fills the rest of the
  panel width. When a vertical scrollbar appears, the columns **shift** so they do not sit under
  the scrollbar (the scrollbar takes real layout space and the Name column shrinks).
- Copy progress is always shown **inside the main window** and must not block (no modal progress
  dialog). The user can keep navigating while it runs.
- The UI may be more modern, but it must keep the same functionality.
- Do not copy branding, icons or exact pixel layout.

### 2.7 Settings (F6). Source: SPEC.md only

- SPEC item 6: "add settings menu, in the later features I will tell if a thing is part of the
  settings". Item 8 says the quick-search match mode is chosen "in the settings". Item 9 says
  themes are "fully customizable in settings". Item 7 names no setting, so F7 has none.
- **No artifact documents this feature.** `reference/` has no screenshot of the reference app's
  configuration dialog and no exported configuration file, even though SPEC's artifact list
  mentions "Exported settings/config files, if any". The menu placement, dialog layout, apply
  model, file location and file format are therefore our own choices (Q20-Q23). The reference
  app's configuration format is not documented and is not copied.
- **User decision (Q22):** the settings file's location must itself be changeable in Settings,
  and changing it must move the file, not copy it. That is F6.12-F6.16. How a moved file is found
  again at the next start (a small location file in the default folder) is our own design (Q36).
- **Design change:** the first-pass design listed "Configuration file or persisted settings"
  as a non-goal. F6 reverses that (section 1).

### 2.8 Shift selection (F7). Source: SPEC.md only (plus the marking visuals from 2.1)

- SPEC item 7: "(de)select files when holding shift and up/down arrow or page up/down same as the
  original app". "Same as the original app" is the user's own statement of what they want. Still,
  **no screenshot or notes in `reference/` show how the reference app actually behaves.** These
  details are not documented: which rows change on each key press, whether each row is toggled
  or all rows get the same state, what happens when you reverse direction, and what happens at
  the ends of the list. The rules in F7 are assumptions (Q24), not observed behaviour.
- From the existing artifacts: marked items are drawn in red and counted in the status line
  (f2-f5, 2.1). Shift-marking uses the same mark set as Insert/Space (F1.12), so rendering,
  status line (F1.14) and operation targets (F1.13) do not change.

### 2.9 Quick search (F8). Source: SPEC.md only

- SPEC item 8: "press alt and type and the cursor/selection box should go to a file/directory
  which has the text, in the settings choose an option, if it's a regex search, if it's substring
  or prefix".
- Input: Alt plus typed characters. Output: the cursor ("selection box") moves to a matching
  item. The match mode (regex / substring / prefix) is a setting (F6).
- **Not documented anywhere** (no artifact):
  - whether Alt must be held for every character, or only the first one starts the search;
  - whether and where the typed text is shown;
  - case sensitivity, and what text is matched (name with or without extension);
  - where the search starts and whether it wraps;
  - what happens with no match or an invalid regex;
  - how the search ends (Esc/Enter/other keys), and whether next/previous-match exists.
  All of these are assumptions in F8 (Q25-Q32).
- Conflict to note: on Windows, Alt+letter normally opens menus. F8 uses Alt+character for
  search, so F6's menu has no Alt mnemonics (Q20).

### 2.10 Themes (F9). Source: SPEC.md only (Light preset inspired by 2.1's observed colours)

- SPEC item 9: "add themes, fully customizable in settings". SPEC "Fidelity" allows a more modern
  UI.
- **No artifact documents theme support.** The screenshots only show the reference's own light
  look: white list, light-blue cursor row, red marked text, highlighted active header. The
  built-in "Light" theme follows those *observations* (roles and rough hues). It is not a
  pixel/colour copy.
- "Fully customizable" has no limit as written. The design limits it to editing every colour
  role that the app draws, with named user themes (Q33, Q34).
- **User decisions (Q33, Q39):** the default theme follows the Windows light/dark setting instead
  of always being `Light`. Following the OS is a real, selectable entry in the theme list,
  `System`. It is the default, and the user can pick it again at any time. Picking `Light`,
  `Dark` or a custom theme fixes the colours, so OS changes no longer affect them (F9.2, F9.11,
  F9.13). The OS preference comes from what egui already reports (section 3).

## 3. Tech choices

| Crate | Purpose / reason |
|---|---|
| `eframe` + `egui` | GUI. Immediate-mode, pure Rust, runs natively on Windows, easy global keyboard handling (Tab/arrows/F-keys), well maintained. |
| `egui_extras` | `TableBuilder` with `Column::exact` for fixed columns and `Column::remainder` for Name, plus virtualised rows for large directories. |
| `chrono` | Converts `SystemTime` to local time and formats `dd-mm-yyyy HH:MM`. |
| `trash` | Moves files/dirs to the Windows Recycle Bin (F5). |
| `thiserror` | Error types in the library modules (CLAUDE.md convention). |
| `anyhow` | Error handling in `main.rs` only. |
| dev: `tempfile` | Temporary directory trees for integration tests. |
| `serde` (feature `derive`) | (F6, F9) Derive (de)serialisation of the settings structs. The de-facto standard. |
| `toml` | (F6) Human-readable, hand-editable settings file format. Well maintained, works directly with serde. |
| `regex` | (F8) Regex quick-search mode. The standard Rust regex engine: linear time, no catastrophic backtracking while the user types, case-insensitive flag. |

Use the same version for `eframe`, `egui` and `egui_extras` (the latest release when T1 is done).
Background work uses `std::thread` and `std::sync::mpsc`, so no async runtime is needed.
Chunked copy and timestamp preservation use only `std` (`File::set_modified`, stable since
1.75). Drive enumeration probes `A:\` to `Z:\` with `std::path::Path::exists`, so no extra crate
is needed.

For F6-F9 no directory-lookup crate is added. The app folder (`%APPDATA%\Commander`: the default
settings folder and the home of the location file, F6.13) comes from the `APPDATA` environment
variable through `std::env::var_os` (the app is Windows-only). Moving the settings file (F6.15)
uses only `std::fs`. The settings folder is typed into a text field, so no native file-dialog
crate (such as `rfd`) is added (Q38). Colour pickers use egui's built-in
`color_edit_button_srgb`, so no extra UI crate is needed. Add `serde`, `toml` and `regex` at
their latest releases when the task that needs them starts (T21, T25).

**OS light/dark detection (F9.2) needs no new crate.** Checked against the pinned egui/eframe
0.36.2: `egui::Context::system_theme() -> Option<egui::Theme>` reports the OS preference.
egui-winit fills it from winit when the window is created and updates it on
`WindowEvent::ThemeChanged`. On Windows this is the system's app light/dark mode. `None` means
unknown, and F9.2 then uses `Light`. The value is only filled once a frame starts, so it reads
`None` inside the `eframe::run_native` creation closure. It is therefore read every frame in
`ui/mod.rs` (5.2 "Colours (F9)"), never in `main.rs`. No Windows-API or registry crate is added.

Edition 2021, single crate with a library (`src/lib.rs`) and a binary (`src/main.rs`), so all
non-GUI logic can be tested without a window.

## 4. Features

Ordered by priority. F1 includes item marking, because F3-F5 all operate on "selected"
items.

### F1 - Dual-panel listing, navigation, marking
Two panels. Each lists one directory and has a cursor, a marked set and a status line. One panel
is active at a time.

Acceptance criteria:
- F1.1 On start, the left panel is active and shows the process's current working directory.
  The right panel shows the same directory. The cursor is on row 0 of each panel.
- F1.2 Sort order: `[..]` first, then all directories, then all files. Within each group, items
  are sorted by full name, case-insensitively (ordinal comparison of the lowercased name). Hidden
  and system items are shown. Example: a non-root directory containing the files `b.txt`, `a.md`,
  `.gitignore` and `C.log`, and the directories `zeta`, `.hidden` (hidden attribute) and `Alpha`,
  is listed as `[..]`, `[.hidden]`, `[Alpha]`, `[zeta]`, `.gitignore`, `a.md`, `b.txt`, `C.log`.
- F1.3 A drive root such as `C:\` has no `[..]` row.
- F1.4 Name/Ext split (files only, at the last dot, with a leading dot not counting as a
  separator): `CLAUDE.md` -> (`CLAUDE`, `md`); `archive.tar.gz` -> (`archive.tar`, `gz`);
  `.gitignore` -> (`.gitignore`, ``); `README` -> (`README`, ``); `x.` -> (`x.`, ``). Directories
  are never split and are shown as `[name]`.
- F1.5 The Size column shows files with thousands separators (`1234` -> `1,234`, `0` -> `0`,
  `1234567890` -> `1,234,567,890`) and directories and `..` as `<DIR>`.
- F1.6 The Date column shows local modification time as `dd-mm-yyyy HH:MM`, e.g.
  `2026-09-23 14:05 local` -> `23-09-2026 14:05`. It is never truncated.
- F1.7 Columns: Name (flexible, fills the rest), Ext, Size, Date (fixed widths, each wide enough
  for its widest possible value in the current font: Ext for about 6 characters, Size for
  `999,999,999,999`, Date for `00-00-0000 00:00`). There is no Attr column. Resizing the window
  changes only the Name width. When the list is taller than the panel, a vertical scrollbar
  appears and takes layout space, so the fixed columns move left by the scrollbar width instead of
  being covered. Names longer than the Name column are cut off with an ellipsis.
- F1.8 Up/Down move the cursor by one row and stop at the first/last row (no wrap-around).
  PageUp/PageDown move by one visible page. Home/End jump to the first/last row. The cursor row is
  always scrolled into view.
- F1.9 Tab makes the other panel active. The active panel's path header is highlighted and only
  the active panel draws its cursor. Each panel keeps its own cursor position when it loses and
  regains focus. Tab never moves egui widget focus while no dialog is open.
- F1.10 Enter on a directory row opens that directory (the cursor goes to row 0 and the marks are
  cleared). Enter on `[..]`, or Backspace anywhere, goes to the parent, and the cursor lands on the
  directory you just left (e.g. going up from `D:\x\sub` puts the cursor on `[sub]` in `D:\x`).
  Enter on a file does nothing. Mouse double-click acts like Enter. A single click moves the cursor
  and activates that panel.
- F1.11 If a directory cannot be read (for example, access denied), the panel stays on its
  previous directory and an error message is shown in the app.
- F1.12 Marking: Insert toggles the mark on the cursor row and moves the cursor down one row.
  Space toggles the mark without moving. Ctrl+click toggles the mark on the clicked row. `[..]` can
  never be marked. Marked rows are drawn in a distinct colour (red, as in the reference).
- F1.13 Operation targets: if the active panel has at least one marked item, the targets are all
  marked items. Otherwise the target is the cursor item. If there are no marks and the cursor is
  on `[..]`, there is no target and Copy/Move/Delete do nothing.
- F1.14 Status line under each panel:
  `{marked_k} k / {total_k} k in {marked_files} / {total_files} file(s), {marked_dirs} / {total_dirs} dir(s)`,
  where `k = bytes / 1024` rounded down and only files add bytes. `..` is not counted. The
  `, … dir(s)` part is left out when `total_dirs == 0`. Examples: files 2,334 B and 1,971 B, none
  marked, 2 dirs -> `0 k / 4 k in 0 / 2 file(s), 0 / 2 dir(s)`. Files 141,117 / 140,568 / 93,413 B
  with the 140,568 one marked and no dirs -> `137 k / 366 k in 1 / 3 file(s)`.
- F1.15 A drive selector (a combo box in the path header) lists the existing local drive roots
  (`C:\`, `D:\`, …). Choosing one moves that panel to the drive root.
- F1.16 After any file operation finishes, both panels re-read their directories. The cursor stays
  on the same name if it still exists, otherwise on the same index clamped to the list length.
  Marks on items that were processed successfully are cleared, and marks on names that no longer
  exist are dropped.

### F2 - Create directory
Acceptance criteria:
- F2.1 F7 opens a modal in-app dialog titled "Create directory" with the prompt
  `New directory in <active panel path>:`, an empty focused text field, and OK and Cancel buttons.
  If the cursor is on a file or directory (not `..`), the field is prefilled with that item's name
  (without extension for files) and all of it is selected *(assumed, see Q1)*.
- F2.2 Enter or OK with `newdir` creates `<active path>\newdir`. The dialog closes, the panel
  refreshes, and the cursor is placed on `[newdir]`.
- F2.3 Esc or Cancel closes the dialog without touching the file system.
- F2.4 An empty or whitespace-only name leaves OK disabled, and Enter does nothing.
- F2.5 A relative name with separators (`a\b\c`) creates all missing intermediate directories. The
  cursor goes to `[a]`.
- F2.6 If the name already exists (as a file or directory), an error `"<name>" already exists` is
  shown in the dialog, which stays open. Other OS errors (invalid characters such as `a?b`, access
  denied) are shown the same way, using the OS error text.
- F2.7 The inactive panel also refreshes if it shows the same directory.

### F3 - Copy (non-blocking, in-app progress)
Acceptance criteria:
- F3.1 F5 with at least one target (F1.13) opens a modal confirm dialog. The title is "Copy". The
  text is `Copy "<name>" to` for one item, or `Copy <N> item(s) to` for several. The editable target
  field is prefilled with:
  - one **file** as the target: `<other panel path>\<file name>`;
  - otherwise: `<other panel path>` followed by a trailing `\`.
  The field is fully selected and focused, with OK and Cancel buttons. F5 with no target does
  nothing.
- F3.2 Esc or Cancel closes the dialog and nothing is copied.
- F3.3 Destination resolution (shared with F4), with the target text `T` trimmed and made
  absolute relative to the active panel path:
  - `T` is an existing directory: each source `S` goes to `T\<name of S>`.
  - `T` does not exist and there is exactly one source: the source is copied **to the name `T`**
    (copy-as / rename). The parent of `T` must exist, or an error is shown.
  - `T` does not exist and there are several sources: error `Target directory does not exist`.
  - `T` ends with `\` but is not an existing directory: the same error.
  - `T` is an existing file and there is one source file: it counts as a conflict (F3.8).
- F3.4 Rejected with an error message before any work starts (the dialog stays open):
  - destination equals the source (copying `D:\x\a.txt` to `D:\x\`) -> `Cannot copy a file onto itself`;
  - a directory copied into itself or one of its own subdirectories -> `Cannot copy a directory into itself`.
- F3.5 OK closes the dialog and queues a copy job at once. The UI keeps responding while the job
  runs: the user can navigate, press Tab, mark items and open more dialogs. The job status is shown
  in an in-app **operations strip** at the bottom of the window, never in a modal window.
- F3.6 The operations strip shows, for the running job: the operation (`Copying`), the current
  source file name, `files done / files total`, bytes done / total as a progress bar with a
  percentage, and a Cancel button. Queued jobs are listed as `Queued: Copy N item(s)`. The strip
  updates at least 10 times per second while bytes are moving, and is hidden when no jobs exist.
- F3.7 Directories are copied recursively and keep their structure. Empty directories are created
  too. File contents are identical byte for byte. The destination file's modification time equals
  the source's, and the read-only attribute is kept.
- F3.8 Conflict: when a destination **file** already exists, the job pauses and the operations
  strip shows `"<dest path>" already exists` with the buttons Overwrite, Skip, Overwrite all, Skip
  all and Cancel job. The UI stays usable while this is waiting. When a destination directory
  already exists, the contents are merged into it (no prompt).
- F3.9 Cancel (during the copy or at a conflict prompt) stops the job before the next chunk
  (at most 1 MiB later). The partly written destination file is removed. Files already completed
  are kept.
- F3.10 Per-file errors (for example, a source file that can't be read) do not stop the job. They
  are collected, and when the job ends the strip shows `Copy finished with N error(s)` and an
  expandable list of `path: error`, which stays until dismissed. A clean finish is shown briefly as
  `Copy finished` and then removed from the strip after about 3 s.
- F3.11 When a job ends (success, error or cancel), both panels refresh (F1.16).
- F3.12 Jobs run one at a time in FIFO order *(assumed, Q11)*.

### F4 - Move
Acceptance criteria:
- F4.1 F6 with a target opens a modal dialog. The title is "Move". The text is
  `Rename/Move "<name>" to` for one item, or `Move <N> item(s) to` for several. The target field is
  prefilled the same way as F3.1 (one file -> `<other path>\<file name>`, otherwise
  `<other path>\`).
- F4.2 Esc or Cancel closes it without changes. Destination resolution and validation are the same
  as F3.3 and F3.4, with the messages saying "move". Moving a directory into itself is rejected.
  Moving an item onto its own path is rejected with `Cannot move a file onto itself`.
- F4.3 On the same volume, each item is moved by an atomic rename, so no bytes are copied and it
  finishes almost instantly even for large directories.
- F4.4 Across volumes (for example, `C:\` -> `D:\`), each item is copied (with the F3.7 guarantees
  and F3.6 progress) and then the source is removed. A source is only removed once its whole copy
  succeeded. Skipped or failed items stay in the source.
- F4.5 Moves run as jobs in the same queue and strip as copy (`Moving`), with the same conflict
  handling (F3.8) and cancel (F3.9). Cancelling a cross-volume move keeps sources whose copy is not
  complete.
- F4.6 Renaming via the target (a single source, where `T` is a non-existent name in the same or
  another folder) works: moving `D:\x\a.txt` with the target `D:\x\b.txt` leaves `b.txt` in `D:\x`
  and no `a.txt`.
- F4.7 After the job both panels refresh. Moved items vanish from the source panel and appear in
  the destination panel.

### F5 - Delete (to Recycle Bin)
Acceptance criteria:
- F5.1 F8 or Delete with a target opens a modal Yes / No / Cancel confirmation (Yes is the default
  button and Enter = Yes):
  - one file: `Do you really want to move the selected file <name.ext> to the recycle bin?`
  - one directory: `Do you really want to move the selected directory <name> to the recycle bin?`
  - several: `Do you really want to move the <N> selected items to the recycle bin?`
  With no target, nothing happens.
- F5.2 No, Cancel or Esc closes the dialog and nothing is deleted. (No and Cancel act the same;
  see Q10.)
- F5.3 Yes queues a delete job in the operations strip (`Deleting`, progress = items done / total)
  and the UI stays responsive. Each target (a file, or a directory with all its contents) goes to
  the Windows Recycle Bin. Nothing is permanently deleted.
- F5.4 Per-item failures (for example, a file locked by another process) are reported like F3.10.
  The other items still go to the bin.
- F5.5 After the job both panels refresh. The deleted items are gone and the cursor follows F1.16.

### F6 - Settings menu, Settings dialog, persisted settings
The general settings infrastructure: a way to open Settings, a modal dialog that edits a draft
copy, and a settings file whose folder is itself a setting. Today the dialog holds F8's match
mode, F9's themes and the settings folder. Later features add their own sections.

Terms used below:
- **App folder:** `%APPDATA%\Commander`.
- **Settings folder:** the folder that holds `settings.toml`. By default it is the app folder,
  and the user can change it (F6.12).
- **Location file:** `<app folder>\location.toml`. It records a settings folder that is not the
  app folder (F6.13).

Acceptance criteria:
- F6.1 A thin menu bar across the top of the window, above both panels, has one entry,
  `Settings`. Clicking it opens the modal Settings dialog. With no dialog open, **Ctrl+,**
  (Ctrl+Comma) does the same *(assumed, Q20)*. While another dialog is open, neither opens
  Settings. The menu bar never takes keyboard focus away from the panels: Tab still switches
  panels (F1.9).
- F6.2 The dialog is titled `Settings` and has, in order:
  - a `Quick search` section (F8.12);
  - a `Theme` section (F9.3-F9.7);
  - a `Settings file` section (F6.12);
  - an error line (hidden when empty);
  - OK and Cancel buttons.
  When the dialog is taller than the window, its content scrolls and the OK/Cancel buttons stay
  visible.
- F6.3 The dialog edits a **draft** copy of the current settings. OK makes the draft the current
  settings, closes the dialog and saves the file (F6.5, or F6.15 when the folder changed). Cancel
  or Esc drops the draft. After Cancel, the current settings and the on-screen colours are exactly
  as they were before the dialog opened, including after a live theme preview (F9.3). Nothing on
  disk changes either (settings file, settings folder, location file), even if the folder field
  was edited.
- F6.4 Enter = OK and Esc = Cancel, as for every dialog (section 5 "Keyboard"). One exception:
  while a popup inside the Settings dialog is open (a colour picker or the theme combo list),
  Enter and Esc go to egui, so Esc only closes that popup and the dialog stays open.
- F6.5 Storage: the settings file is `<settings folder>\settings.toml`. By default that is
  `%APPDATA%\Commander\settings.toml`. The folder is created on the first save. The format is
  TOML (schema in section 5.1). A save writes `settings.toml.tmp` in the same directory and then
  renames it over `settings.toml`, so a crash mid-save never leaves a half-written file. The
  location file is written the same way (`location.toml.tmp`, then rename).
- F6.6 Startup load. The location file is read first to find the settings folder, and then
  `settings.toml` is loaded from that folder:
  - Location file missing: the settings folder is the app folder.
  - Location file present and valid (its `folder` passes the F6.15 step 1 check): the settings
    folder is that folder.
  - Location file unreadable, not valid TOML, or with a missing or invalid `folder`: the app
    folder is used and an Error dialog says
    `Settings location file "<path>" could not be read (<reason>). The default settings folder is used.`
    The next successful OK rewrites or removes the location file (F6.14).
  - Settings file missing in the app folder: defaults are used silently, and no file is created
    until the first OK.
  - Settings file missing in a custom settings folder (for example, on a removable drive that is
    not plugged in): defaults are used, the custom folder stays the settings folder, and an Error
    dialog says
    `Settings file "<path>" was not found. Default settings are used; they will be saved to this location when you save settings.`
  - Settings file unreadable, not valid TOML, or holding an invalid value (for example a bad
    colour string, F9.8): defaults are used and, once the window opens, an Error dialog says
    `Settings file "<path>" could not be read (<reason>). Default settings are used; the file will be overwritten when you save settings.`
  - Unknown keys are ignored. Missing keys take their default value. So a file with only
    `[quick_search]\nmode = "regex"` loads as mode Regex with every other setting at its default.
  - If more than one of these errors happens, a single Error dialog shows all the messages, one
    paragraph each.
- F6.7 Save failure (for example, access denied): the new settings still apply for this session,
  the dialog closes, and an Error dialog says `Settings could not be saved: <reason>`. This
  applies when the settings folder is unchanged. A failure while *changing* the folder keeps the
  dialog open instead (F6.15).
- F6.8 Round trip: saving any `Settings` value and loading it back gives an equal value.
- F6.9 If `APPDATA` is not set, there is no app folder and so no settings location:
  - no location file is read and nothing is loaded (defaults are used silently);
  - the `Settings file` field is disabled and shows `Not available: APPDATA is not set`;
  - OK applies the settings and then shows the F6.7 error with the reason
    `no settings file location is configured`.
  `AppState` built by tests has no settings location either (section 5.2 "Settings file"), so
  tests never read or write the user's real settings file or location file.
- F6.10 Defaults: quick-search mode `Prefix` (F8.12); `theme.active = "System"`, so the built-in
  theme that matches the OS is shown and follows it live (F9.2); no custom themes; the settings
  folder is the app folder.
- F6.11 While the dialog is open, jobs keep running and the operations strip keeps updating
  (F3.5). The panels get no keyboard input (the existing dialog rule).
- F6.12 The `Settings file` section has:
  - a text field labelled `Folder:`, prefilled with the current settings folder as an absolute
    path (for example `C:\Users\me\AppData\Roaming\Commander`);
  - below it, a read-only line `File: <folder>\settings.toml`, which updates as the user types.
  An empty or whitespace-only field means the app folder, and the `File:` line then shows the app
  folder's file. The file name is always `settings.toml` and cannot be changed. There is no
  Browse button (Q38). Enter in the field means OK (F6.4).
- F6.13 Location file: when the settings folder is not the app folder,
  `<app folder>\location.toml` contains `folder = "<absolute path>"` (schema in 5.1). When the
  settings folder is the app folder, the location file does not exist. The settings folder is not
  stored inside `settings.toml` (Q36).
- F6.14 Two folders are "the same" when they are equal after trimming the text, dropping one
  trailing `\`, and comparing case-insensitively, so `D:\Cfg\` and `d:\cfg` are the same folder.
  OK with the folder unchanged:
  1. Apply and save the settings as in F6.3 and F6.5.
  2. Bring the location file in line with the settings folder: remove it if the folder is the
     app folder, and write it if the folder is not the app folder and the file is missing or names
     a different folder.
  A failure in either step is reported as in F6.7.
- F6.15 OK with a changed folder **moves** the settings file. The F9.6 name checks run first.
  Then these steps run in this order:
  1. The text must be an absolute path with a drive letter (`D:\Settings`). Otherwise (`cfg`,
     `\cfg`, `D:cfg`, `\\server\share\cfg`) the error is
     `Settings folder must be an absolute path on a drive, such as D:\Settings`.
  2. If `<new folder>\settings.toml` already exists, the error is
     `"<path>" already exists. Choose another folder or remove that file.` The existing file is
     never overwritten (Q37).
  3. Create the new folder (with any missing parents) and save the settings there (F6.5). Then
     read the file back and compare it with what was saved. If the save fails, the error is
     `Settings could not be saved to "<path>": <reason>`. If the read-back fails or differs, the
     new file is removed and the same message is shown with the reason
     `the saved file could not be read back`.
  4. Write the location file if the new folder is not the app folder, or remove it if it is. On
     failure, the new settings file is removed again and the error is
     `The settings location could not be recorded in "<location file>": <reason>`.
  5. The draft becomes the current settings, the new folder becomes the settings folder, and the
     dialog closes.
  6. The old `<old folder>\settings.toml` is deleted if it exists. Folders are never deleted. If
     the delete fails, the move still counts as done, and an Error dialog says
     `Settings were moved to "<new path>", but the old file "<old path>" could not be removed: <reason>`.
  An error in steps 1-4 appears in the dialog's error line and the dialog stays open (the F2.6
  pattern). In that case the current settings, the old settings file and the location file are
  exactly as they were before OK. The old file is never deleted until steps 3 and 4 have both
  succeeded.
- F6.16 Examples. `A` is the app folder and `T` is a scratch folder (both temp dirs), and
  `A\settings.toml` holds mode `substring`:
  - Folder `T\sub` (does not exist yet), mode changed to `regex`, OK: `T\sub\settings.toml` has
    mode `regex`, `A\settings.toml` is gone, and `A\location.toml` has `folder = "<T>\sub"`. A
    fresh startup load with app folder `A` gives mode `regex` and settings folder `T\sub`.
  - Then an empty folder field and OK: `A\settings.toml` holds the settings, and
    `T\sub\settings.toml` and `A\location.toml` are gone. The folder `T\sub` itself remains.
  - Folder `T\afile\sub`, where `T\afile` is a file: the dialog stays open with
    `Settings could not be saved to "<T>\afile\sub\settings.toml": <OS reason>`.
    `A\settings.toml` is byte-for-byte unchanged, there is no location file, and
    `state.settings` is unchanged.
  - Folder `cfg`: the absolute-path error, and nothing is written.
  - Folder `T` when `T\settings.toml` already exists: the already-exists error, and that file is
    unchanged.
  - Folder text `<A in upper case>\`: counts as unchanged (F6.14), so nothing is moved.
  - Folder field edited, then Cancel: nothing is written, moved or deleted.

### F7 - Shift+arrows / Shift+PageUp/PageDown marking
Changes marks while moving the cursor in the active panel, using the same mark set as F1.12. The
exact rules are assumptions (Q24), because no artifact shows the reference behaviour.

Definitions: `c` = cursor row before the key press, `last` = the last row index,
`page` = `page_rows` (the same page size PageUp/PageDown use, F1.8), `s` = the mark state of the
current **sweep** (F7.4). "Row r gets s" means row r is set to marked if `s` is true and unmarked
if `s` is false. It is never toggled. The `[..]` row is always skipped: it never gets marked, but
the cursor moves onto and across it normally.

Acceptance criteria:
- F7.1 Shift+Down: row `c` gets `s` and the cursor moves to `c+1`. On the last row, row `c` gets
  `s` and the cursor stays.
- F7.2 Shift+Up: row `c` gets `s` and the cursor moves to `c-1`. On row 0, row `c` gets `s` and
  the cursor stays.
- F7.3 Shift+PageDown: `t = min(c + page, last)`. Rows `c..t` (start included, `t` excluded) get
  `s` and the cursor moves to `t`. If `t == c` (already on the last row), row `c` gets `s`.
  Shift+PageUp: `t = max(c - page, 0)`. Rows `t+1..=c` get `s` and the cursor moves to `t`. If
  `t == c`, row `c` gets `s`. In every case the starting row is included and the destination row
  is not, which is the same as Insert's "mark then move" (F1.12).
- F7.4 Sweep: the first Shift+movement key after Shift was pressed down starts a sweep and fixes
  `s = !is_marked(c)` at that moment. If `c` is `[..]` or the panel is empty, `s = true`. Every
  later Shift+movement key while Shift stays held uses the same `s`, even across rows with mixed
  marks and after changing direction. The sweep ends when Shift is released, when any other
  command runs, or on any mouse action on a panel. The next sweep works out `s` again.
- F7.5 Examples on rows `0:[..] 1:a 2:b 3:c 4:d`, no marks, `page = 2`:
  - cursor 1, Shift+Down, Shift+Down (one sweep): `a`, `b` marked, cursor 3.
  - then release Shift and press Shift+Up: a new sweep starts on unmarked `c`, so `s = true`.
    Result: `a`, `b`, `c` marked, cursor 2.
  - cursor 1 with `a` and `c` marked and `b` unmarked: Shift+Down ×3 in one sweep. `s = false`
    (because `a` was marked), so `a`, `b`, `c` all end unmarked and the cursor is at 4.
  - cursor 0, Shift+PageDown: `s = true` (the start row is `[..]`), `t = 2`. `a` is marked
    (`[..]` skipped) and the cursor is at 2.
  - cursor 4, Shift+PageUp: `s = true`, `t = 2`. `c` and `d` are marked and the cursor is at 2.
  - cursor 4 (last row), Shift+Down twice in one sweep: `d` is marked and stays marked (it does
    not flip back), and the cursor stays at 4.
- F7.6 The status line (F1.14) and operation targets (F1.13) reflect the new marks straight away.
  The cursor row is scrolled into view (F1.8).
- F7.7 Up/Down/PageUp/PageDown without Shift behave exactly as before (F1.8). Ctrl+ or Alt+
  arrows do nothing new. Shift+Home, Shift+End and Shift+click are not mapped (Q24).
- F7.8 Only the active panel is affected. The keys are ignored while a dialog is open. If a quick
  search is open, it closes first (F8.11) and then the shift-select runs.

### F8 - Quick search (Alt + typing)
Moves the active panel's cursor to an item whose name matches the typed text, updating as the
user types. The match mode comes from Settings. The trigger and end rules are assumptions
(Q25-Q31).

Example listing used below (F1.2 order), with rows `0:[..] 1:[.claude] 2:[docs]
3:[reference] 4:CLAUDE.md 5:copy.png 6:SPEC.md` and the cursor starting on row 0.

Acceptance criteria:
- F8.1 Start: with no dialog open and no search open, a key press that produces a character while
  **Alt** is held (and Ctrl is not) opens the quick search for the active panel, with that
  character as the query, and runs the search (F8.5). The key press is not handled in any other
  way. Alt with a key that produces no character (arrows, F-keys, Enter, Tab, Alt+F4) starts
  nothing and keeps its normal meaning (Alt+F4 still closes the window). Alt+Space is a
  deliberate exception (Q26): even though Space produces a character, it also starts nothing, so
  it still opens the window's system menu instead of the quick search. Pressing and releasing Alt
  alone does nothing visible.
- F8.2 While the search is open, every typed character is added to the end of the query and the
  search runs again. This applies with or without Alt held, and includes space and characters
  typed with AltGr (Q25, Q26). Typed characters are never handled as commands while the search is
  open. For example, Space adds `" "` and does not toggle a mark.
- F8.3 While open, the active panel's status line is replaced by a quick-search line
  `<Mode>: <query>`, where Mode is `Prefix`, `Substring` or `Regex` (for example `Prefix: co`).
  It reverts to the status line when the search closes.
- F8.4 Matching is done on each entry's full name including extension (`CLAUDE.md`), never on the
  bracketed display form. `[..]` never matches. Matching is **case-insensitive** in every mode,
  using Unicode lowercase:
  - Prefix: the name starts with the query. `cla` matches `CLAUDE.md` and does not match
    `.claude`.
  - Substring: the name contains the query. `cla` matches `.claude` and `CLAUDE.md`.
  - Regex: `regex`-crate syntax, unanchored (`^` and `$` anchor), case-insensitive. `\.md$`
    matches `CLAUDE.md` and `SPEC.md`, and `^s.*\.md$` matches `SPEC.md`.
  - Non-ASCII example: the query `Ž` matches `žltý.txt` in Prefix mode.
- F8.5 Each time the query changes, the search starts **at the cursor row, including it**, goes
  downward and wraps from the last row to row 0. The cursor moves to the first match, and the row
  is scrolled into view. So if the cursor row still matches, the cursor stays. Examples (Prefix
  mode, start at row 0):
  - Alt+C gives `c` and the cursor goes to 4 (`CLAUDE.md`);
  - then `o` gives `co`; row 4 no longer matches, so the cursor goes to 5 (`copy.png`);
  - then Backspace gives `c`; row 5 still matches, so the cursor stays at 5.
  Substring mode from row 0 with `cla` goes to row 1 (`.claude`). Regex mode from row 0 with
  `\.md$` goes to row 4.
- F8.6 No match: the cursor does not move. The character stays in the query, and the quick-search
  line shows ` (no match)` after the query, in the theme's `error_text` colour. An invalid regex
  (for example while typing `[` or `(`) works the same way but shows ` (invalid pattern)`. Once
  the pattern is valid again (for example `[a]`), matching resumes as normal. An empty panel
  always gives "no match".
- F8.7 While the search is open, Down moves to the next match after the cursor and Up moves to
  the previous match before it. The cursor row itself is skipped and the search wraps around. If
  no other row matches, the cursor stays. Examples: Prefix `c` on row 5, Down gives 4 (wrapping
  through 6, 0, 1, 2, 3). Regex `\.md$` on row 4, Down gives 6, then Down gives 4 again (wrap),
  then Up gives 6.
- F8.8 Backspace removes the last character of the query and runs the search again (F8.5). When
  the query is already empty, Backspace does nothing: the search stays open and the panel **never**
  goes to its parent directory. With an empty query the cursor does not move.
- F8.9 Esc closes the search. The cursor stays on the row the search left it on (it does not go
  back to where it started), and marks do not change.
- F8.10 Enter closes the search and then does the normal Enter action on the cursor row (F1.10):
  it opens a directory and does nothing for a file.
- F8.11 Any other command closes the search first and then runs as normal. This covers Tab,
  Insert, Home/End, PageUp/PageDown, F5-F8, Delete, Shift+arrows (F7) and Ctrl+, (F6). A mouse
  click, double-click, Ctrl+click or drive selection on either panel also closes it first.
- F8.12 The match mode is the setting `quick_search.mode` (F6), chosen in the Settings dialog's
  `Quick search` section with the radio buttons `Prefix`, `Substring` and `Regular expression`.
  The default is Prefix. A changed mode applies from the next search. Opening Settings closes any
  open search (F8.11).
- F8.13 The search only moves the active panel's cursor. It never changes marks, never touches the
  file system, and never moves the inactive panel's cursor.
- F8.14 If a finished job refreshes the panels (F3.11) while the search is open, the search stays
  open with the same query. It does not re-run until the next query change or Up/Down.

### F9 - Customizable colour themes
A theme is a named set of colour roles. There are three read-only built-in entries: `System`,
`Light` and `Dark`. `System` has no colours of its own: it shows `Light` or `Dark` to match the
Windows light/dark setting, live, and it is the default (F9.2). Users can make any number of
their own themes, and every role in them can be edited. Everything is managed in Settings (F6)
and saved in the settings file.

Colour roles (the TOML key is the role name; values are `#RRGGBB`):

| Role | Used for | Light | Dark |
|---|---|---|---|
| `background` | Window and panel background, menu bar, operations strip | `#F3F3F3` | `#1E1E1E` |
| `text` | Default text: list rows, column headers, status line, labels, buttons | `#1A1A1A` | `#DCDCDC` |
| `muted_text` | Inactive panel's path header, hints, disabled text | `#7A7A7A` | `#8C8C8C` |
| `active_header` | Active panel's path header text (F1.9) | `#0A5FC8` | `#5AA0FF` |
| `list_background` | Background of the file table's rows | `#FFFFFF` | `#181818` |
| `list_stripe` | Background of every other (striped) row | `#F5F7FA` | `#202020` |
| `cursor_background` | Cursor row fill (F1.9) | `#CCE4F7` | `#264F78` |
| `cursor_text` | Text of an unmarked cursor row | `#000000` | `#FFFFFF` |
| `marked_text` | Text of marked rows, including a marked cursor row (F1.12) | `#D00000` | `#FF5050` |
| `accent` | Text selection in fields, progress bar fill, focused/selected widget highlight | `#0A64D2` | `#3C8CE6` |
| `widget_background` | Buttons, text fields, combo boxes, radio buttons | `#E6E6E6` | `#2D2D2D` |
| `dialog_background` | Modal dialogs, popups, combo lists, colour-picker popups | `#FAFAFA` | `#252526` |
| `border` | Panel divider, separators, widget and dialog outlines | `#C8C8C8` | `#3C3C3C` |
| `error_text` | Error lines in dialogs, error summary in the ops strip, quick-search no-match/invalid (F8.6) | `#C00000` | `#FF6464` |

Acceptance criteria:
- F9.1 Every colour the app chooses itself comes from the active theme's roles, as in the table
  above. No hard-coded colours remain, including the red marked text (F1.12) and the red error
  text in dialogs. Minor details that egui draws itself (shadows, hover tints) come from egui's
  dark or light base visuals, picked per F9.9.
- F9.2 There are three built-in themes: `System`, `Light` and `Dark`. `Light` and `Dark` have
  exactly the values in the table. `System` has no colour values of its own. It is drawn as
  `Dark` while Windows reports dark app mode, and as `Light` while Windows reports light mode or
  reports nothing. The OS preference is read from `egui::Context::system_theme()` every frame
  (section 3), so `System` follows the OS live (F9.11). None of the three can be edited, renamed
  or deleted. **The default is `System` (Q33, Q39):** `theme.active` defaults to `"System"`,
  which includes the first run with no settings file. Examples: default settings with Windows in
  dark mode show `Dark`; with Windows in light mode, or with no OS report, they show `Light`.
- F9.3 The Settings `Theme` section has a combo box listing `System`, `Light` and `Dark`, in that
  order, and then the custom themes in creation order. When the dialog opens, the active theme
  (F9.8) is selected. The theme selected in the combo becomes the active theme once OK is pressed
  (F9.13). **Live preview:** while the Settings dialog is open, the whole window (panels, strip
  and the dialog itself) is drawn with the selected theme's colours as they are being edited.
  With `System` selected, that is the OS-matching built-in (F9.2). Cancel/Esc restores the
  previous theme (F6.3).
- F9.4 `New` duplicates the selected theme into a new custom theme called `<name> copy`. For
  `System`, the theme duplicated is the built-in that `System` currently shows (F9.2), and
  `<name>` is that built-in's name. If that name is taken (case-insensitive), it is
  `<name> copy 2`, `<name> copy 3`, and so on. The new theme becomes the selected theme.
  Examples: New on `Dark` gives `Dark copy`, and New on `Dark` again gives `Dark copy 2`. With
  Windows in dark mode, New on `System` gives `Dark copy` with the `Dark` values.
- F9.5 For a custom theme, each of the 14 roles is shown as a row: role label, a colour button
  (egui's opaque RGB picker) and its `#RRGGBB` value. A change previews straight away (F9.3). For
  a built-in theme (`System`, `Light` or `Dark`), the colour buttons and the name field are
  disabled, and the hint `Built-in themes are read-only - use New to customize.` is shown. For
  `System`, the rows show the colours of the built-in it currently shows.
- F9.6 A custom theme has an editable name field. On OK, names are trimmed and checked. An empty
  name gives `Theme name cannot be empty`. A name equal to another theme's name, built-in or
  custom and compared case-insensitively, gives `A theme named "<name>" already exists`. The
  built-in names are `System`, `Light` and `Dark`, so for example a custom theme renamed to
  `system` gives `A theme named "system" already exists`. On either error, the message goes in
  the dialog's error line, the dialog stays open and nothing is saved.
- F9.7 `Delete` (disabled for `System`, `Light` and `Dark`) removes the selected custom theme at
  once, with no confirmation, since Cancel on the dialog undoes it. The selection then moves to
  `System`. `System` is used because it always exists, it is the default, and it does not
  depend on the OS state at the moment of the delete. The window then shows the OS-matching
  built-in, and keeps following the OS if the user presses OK.
- F9.8 Persistence (F6.5): `theme.active` holds the name of the active theme: `"System"`,
  `"Light"`, `"Dark"` or a custom theme's name. It is always written. A file without it loads as
  `"System"` (missing keys take their default, F6.6). The name is matched case-insensitively,
  so `active = "dark"` selects `Dark`. Each custom theme is a `[[theme.custom]]` entry with
  `name` and a `colors` table. Hex colours are read case-insensitively and written in uppercase
  (`#0A64D2`). An invalid colour string (for example `#12345` or `blue`) makes the whole file
  invalid (F6.6). If `theme.active` names a theme that does not exist, `System` is used with no
  error.
- F9.9 The base egui visuals are dark when the relative luminance of `background` is below 0.5,
  and light otherwise. The role colours are then applied on top of that base.
- F9.10 Applying or previewing a theme only changes colours. The other style settings stay as
  they are, in particular `selectable_labels = false` (set in `main.rs`) and the solid scrollbar
  (F1.7).
- F9.11 If the OS switches between light and dark mode while the app runs:
  - when the active theme is `System`, the app switches to the matching built-in theme on the
    next frame;
  - when the active theme is `Light`, `Dark` or a custom theme, the app's colours do not change;
  - while the Settings dialog is open, the window shows the dialog's selected theme (F9.3). If
    that is `System`, the preview follows the OS in the same way. Otherwise it does not change.
    The combo selection never changes by itself.
- F9.12 A custom theme in the file that is missing some role keys takes those roles from `Light`.
  This is not an error.
- F9.13 Choosing a theme: when OK in Settings succeeds, `theme.active` is set to the name of the
  theme selected in the combo, whichever theme it is and whether or not the selection changed.
  `System` is an ordinary entry here, so there is no separate "explicit choice" state. Examples
  (fresh start, no settings file, Windows in dark mode):
  - the active theme is `System`, drawn as `Dark`, and Settings opens with `System` selected;
  - OK after changing only the quick-search mode: the saved file has `active = "System"`, and a
    later OS switch to light mode changes the app to `Light` (F9.11);
  - instead, selecting `Dark` and pressing OK: the file has `active = "Dark"`. The app looks the
    same now, but a later OS switch to light mode changes nothing;
  - then selecting `System` and pressing OK: the file has `active = "System"` again, and the app
    follows the OS again.

## 5. Architecture

```
Cargo.toml                 # crate "commander": lib + bin
src/
  main.rs                  # eframe::run_native, window title "Commander"; anyhow
  lib.rs                   # pub mod declarations
  fs/
    mod.rs
    entry.rs               # Entry, EntryKind, split_name_ext()
    listing.rs             # read_dir(), sort_entries(), is_root(), list_drives()
  format.rs                # format_size(), format_date(), format_status()
  panel.rs                 # PanelState: path, entries, cursor, marks, navigation, refresh
  ops/
    mod.rs                 # OpKind, OpError, Destination, resolve_destination(), validate()
    mkdir.rs               # create_directory() - synchronous
    scan.rs                # build a Plan: list of (src, dst, kind) + totals
    copy.rs                # chunked copy executor (also used by cross-volume move)
    mv.rs                  # rename-or-copy+delete executor
    delete.rs              # Trasher trait, SystemTrash (trash crate), delete executor
  jobs.rs                  # JobQueue: worker thread, JobEvent channel, cancel, conflict reply
  command.rs               # Command enum (egui-free)
  app.rs                   # AppState (no egui types): panels, active side, dialog, jobs; dispatch(Command)
  ui/
    mod.rs                 # impl eframe::App for CommanderApp (wraps AppState)
    keys.rs                # map_key(egui::Key, egui::Modifiers) -> Option<Command>
    panel_view.rs          # path header + drive combo, table, status line
    dialogs.rs             # renders Dialog variants, returns DialogResult
    ops_strip.rs           # operations strip: progress, conflict prompt, errors, cancel
tests/
  listing.rs  panel.rs  mkdir.rs  copy.rs  move.rs  delete.rs  app.rs
```

### Key interfaces (Rust signatures; programmers may add private helpers)

```rust
// fs/entry.rs
pub enum EntryKind { Parent, Dir, File }
pub struct Entry {
    pub name: String,            // full file name, e.g. "CLAUDE.md"; ".." for Parent
    pub kind: EntryKind,
    pub size: u64,               // 0 for Dir/Parent
    pub modified: Option<std::time::SystemTime>,
    pub hidden: bool,
}
impl Entry { pub fn display_name(&self) -> &str; pub fn ext(&self) -> &str; } // via split_name_ext
pub fn split_name_ext(file_name: &str) -> (&str, &str);

// fs/listing.rs
pub fn read_dir(path: &Path) -> Result<Vec<Entry>, ListError>;  // includes Parent unless root; sorted
pub fn sort_entries(entries: &mut [Entry]);                     // Parent, Dirs, Files; case-insensitive
pub fn list_drives() -> Vec<PathBuf>;

// format.rs
pub fn format_size(bytes: u64) -> String;                        // "1,234"
pub fn format_date(t: SystemTime) -> String;                     // "23-09-2026 14:05" local
pub fn format_status(s: &PanelSummary) -> String;                // F1.14

// panel.rs
pub struct PanelState { pub path: PathBuf, pub entries: Vec<Entry>, pub cursor: usize,
                        marked: BTreeSet<String>, /* names */ }
pub struct PanelSummary { pub marked_bytes: u64, pub total_bytes: u64, pub marked_files: usize,
                          pub total_files: usize, pub marked_dirs: usize, pub total_dirs: usize }
impl PanelState {
    pub fn open(path: PathBuf) -> Result<Self, ListError>;
    pub fn move_cursor(&mut self, delta: isize);                 // clamps
    pub fn cursor_home(&mut self); pub fn cursor_end(&mut self);
    pub fn enter(&mut self) -> Result<(), ListError>;            // dir / parent; no-op for file
    pub fn go_up(&mut self) -> Result<(), ListError>;            // cursor on left dir
    pub fn change_dir(&mut self, path: PathBuf) -> Result<(), ListError>;
    pub fn refresh(&mut self) -> Result<(), ListError>;          // F1.16 cursor rules
    pub fn focus_name(&mut self, name: &str);                    // used after mkdir
    pub fn toggle_mark(&mut self);                               // ignores Parent
    pub fn is_marked(&self, idx: usize) -> bool;
    pub fn targets(&self) -> Vec<PathBuf>;                       // F1.13
    pub fn summary(&self) -> PanelSummary;
}

// ops/mod.rs
pub enum OpKind { Copy, Move, Delete }
pub enum Destination { IntoDir(PathBuf), As(PathBuf) }          // F3.3
pub fn resolve_destination(base: &Path, target_text: &str, sources: &[PathBuf])
    -> Result<Destination, OpError>;
pub fn validate(kind: OpKind, sources: &[PathBuf], dest: &Destination) -> Result<(), OpError>; // F3.4/F4.2

// ops/mkdir.rs
pub fn create_directory(parent: &Path, name: &str) -> Result<PathBuf, OpError>; // returns parent.join(first component of name)

// ops/delete.rs
pub trait Trasher: Send + 'static { fn trash(&self, path: &Path) -> Result<(), String>; }
pub struct SystemTrash;                                          // trash::delete

// jobs.rs
pub struct JobContext { /* cancel flag, event sender, conflict reply receiver */ }
impl JobContext {
    pub fn is_cancelled(&self) -> bool;
    pub fn progress(&self, p: Progress);
    pub fn ask_conflict(&self, dest: &Path) -> ConflictChoice;   // blocks the worker only
}
pub enum ConflictChoice { Overwrite, Skip, OverwriteAll, SkipAll, Cancel }
pub struct Progress { pub current: PathBuf, pub files_done: u64, pub files_total: u64,
                      pub bytes_done: u64, pub bytes_total: u64 }
pub enum JobEvent { Started(JobId), Progress(JobId, Progress), Conflict(JobId, PathBuf),
                    Finished(JobId, JobOutcome) }
pub struct JobOutcome { pub cancelled: bool, pub errors: Vec<(PathBuf, String)>,
                        pub completed: Vec<PathBuf> /* sources fully processed */ }
pub struct JobQueue { /* worker thread, Sender<Job>, Receiver<JobEvent> */ }
impl JobQueue {
    pub fn new(trasher: Box<dyn Trasher>, repaint: Box<dyn Fn() + Send>) -> Self;
    pub fn submit(&self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<Destination>) -> JobId;
    pub fn cancel(&self, id: JobId);
    pub fn answer_conflict(&self, id: JobId, choice: ConflictChoice);
    pub fn poll(&self) -> Vec<JobEvent>;                         // non-blocking try_recv drain
}

// command.rs (egui-free)
pub enum Command { CursorUp, CursorDown, PageUp, PageDown, Home, End, SwitchPanel, Enter, GoUp,
                   ToggleMark, ToggleMarkAndDown, MkDir, Copy, Move, Delete }

// ui/keys.rs
pub fn map_key(key: egui::Key, mods: egui::Modifiers) -> Option<Command>;
// F7 MkDir, F5 Copy, F6 Move, F8/Delete Delete, Insert, Space, Enter, Backspace, Tab, arrows, PgUp/PgDn, Home/End

// app.rs  (egui-free; unit-testable)
pub enum Side { Left, Right }
pub enum Dialog { MkDir { text: String, error: Option<String> },
                  Transfer { kind: OpKind, sources: Vec<PathBuf>, text: String, error: Option<String> },
                  ConfirmDelete { sources: Vec<PathBuf> }, Error { message: String } }
pub struct AppState { pub left: PanelState, pub right: PanelState, pub active: Side,
                      pub dialog: Option<Dialog>, pub jobs: JobQueue, pub page_rows: usize }
impl AppState {
    pub fn dispatch(&mut self, cmd: Command);                    // ignored while a dialog is open
    pub fn confirm_dialog(&mut self);                            // OK / Yes
    pub fn cancel_dialog(&mut self);                             // Cancel / No / Esc
    pub fn on_job_events(&mut self, events: Vec<JobEvent>);      // refresh panels on Finished
}
```

### Rules the modules must share
- **Threading:** the UI thread never does recursive file-system work. `read_dir` of one
  directory and `create_directory` run synchronously on the UI thread. Copy, move and delete (and
  their scan/plan step) run on the single `JobQueue` worker thread. The worker calls the `repaint`
  callback (`egui::Context::request_repaint`) after it sends events, and throttles progress events
  to at most about 20 per second.
- **Chunked copy:** 1 MiB buffer. Check `is_cancelled()` between chunks. On cancel or error, remove
  the partial destination file. After a successful copy, set the modified time
  (`File::set_modified`) and copy the read-only permission.
- **Move:** try `std::fs::rename` first. On a cross-device error (Windows `ERROR_NOT_SAME_DEVICE`,
  raw OS error 17), fall back to copy + remove for that item. The move executor has a test-only
  switch that forces the fallback, so tests can exercise it on one volume.
- **Delete:** go through `Trasher` so tests use a fake that records the paths. `SystemTrash` is
  only used by `main.rs`. Tests must never send anything to the real Recycle Bin.
- **Keyboard:** each frame, if no dialog is open, the app consumes Tab, the arrows, Enter, Space,
  Insert, Backspace, Delete, F5-F8, PgUp/PgDn and Home/End with `ctx.input_mut(|i| i.consume_key(..))`
  **before** it builds widgets, so egui never uses Tab for focus traversal. While a dialog is
  open, only the dialog gets input (Enter = OK/Yes, Esc = Cancel). *(Extended for F6-F8 in
  section 5.2 "Keyboard (F6-F8)".)*
- **Table layout:** `egui_extras::TableBuilder` with `Column::remainder()` for Name and
  `Column::exact(w)` for Ext/Size/Date. The widths are measured once from the font (F1.7). The
  scroll style must be **solid, not floating** (`ctx.style_mut(|s| s.spacing.scroll = ScrollStyle::solid())`)
  so the scrollbar takes layout width (F1.7). The table's row count is `entries.len()` (virtualised
  rows).
- **Colours:** cursor row = accent fill, marked text = red, and the active panel header uses the
  accent colour while the inactive one is muted. Use the egui theme and no custom assets.
  *(Superseded by F9: the same roles now take their values from the active theme, see section
  5.2 "Colours (F9)".)*

### 5.1 Additions for F6-F9

New and changed files (everything above stays in place):

```
src/
  settings.rs              # (F6, F8) Settings, QuickSearchSettings, MatchMode; TOML load/save;
                           #   SettingsLocation, location file, move_settings()
  search.rs                # (F8) Matcher (prefix/substring/regex, case-insensitive), find() with wrap
  theme.rs                 # (F9) Rgb (hex serde), ThemeColors (14 roles), LIGHT/DARK, ThemeSettings,
                           #   ThemeSel (System/Builtin/Custom), OsTheme
  command.rs               # + Select*, OpenSettings, QuickSearch* variants
  panel.rs                 # + set_mark_at(), mark_and_move()
  app.rs                   # + settings, settings_location, os_theme, search, shift sweep,
                           #   SettingsDraft, Dialog::Settings
  main.rs                  # + read location file, load settings, set settings_location,
                           #   startup warning dialog
  ui/
    mod.rs                 # + menu bar, extended handle_keyboard, OS theme feed,
                           #   theme apply-on-change
    keys.rs                # + Shift/Ctrl mappings, map_search_key(), alt_fallback_char()
    panel_view.rs          # + Palette param, quick-search line in place of the status line
    dialogs.rs             # + Palette error colour; delegates Dialog::Settings to settings_view
    ops_strip.rs           # + Palette error colour
    palette.rs             # (F9) Palette (egui Color32 per role), visuals_for(), apply_theme(),
                           #   os_theme_from()
    settings_view.rs       # (F6, F8, F9) renders Dialog::Settings (quick-search radios, theme editor,
                           #   settings folder field)
tests/
  settings.rs  search.rs  theme.rs      # new; panel.rs and app.rs get F7/F8/F6/F9 cases
```

Settings file schema (`<settings folder>\settings.toml`; every key optional, F6.6):

```toml
[quick_search]
mode = "prefix"                 # "prefix" | "substring" | "regex"

[theme]
active = "My dark"              # "System" (the default: follow the OS), "Light", "Dark" or a
                                # custom theme name; always written (F9.8)

[[theme.custom]]
name = "My dark"
[theme.custom.colors]           # any subset of the 14 roles; missing roles come from Light (F9.12)
background = "#1E1E1E"
text = "#DCDCDC"
marked_text = "#FFB000"
# muted_text, active_header, list_background, list_stripe, cursor_background, cursor_text,
# accent, widget_background, dialog_background, border, error_text
```

Location file schema (`%APPDATA%\Commander\location.toml`; it exists only while the settings
folder is not the app folder, F6.13):

```toml
folder = "D:\\Sync\\Commander"  # required; absolute path with a drive letter (F6.15 step 1)
```

Key interfaces added (signatures; programmers may add private helpers):

```rust
// settings.rs (egui-free)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode { #[default] Prefix, Substring, Regex }
#[serde(default)] pub struct QuickSearchSettings { pub mode: MatchMode }
#[serde(default)] pub struct Settings { pub quick_search: QuickSearchSettings,
                                        pub theme: ThemeSettings /* added in T28 */ }
pub enum LoadOutcome { Loaded(Settings), Missing, Invalid { reason: String } }
#[derive(thiserror::Error)] pub enum SettingsError { Io(..), Parse(..), NoLocation }
pub const SETTINGS_FILE_NAME: &str = "settings.toml";
pub const LOCATION_FILE_NAME: &str = "location.toml";
pub fn default_app_dir() -> Option<PathBuf>;                     // %APPDATA%\Commander; None if APPDATA is unset
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsLocation { pub app_dir: PathBuf, pub folder: PathBuf }
impl SettingsLocation {
    pub fn in_app_dir(app_dir: PathBuf) -> Self;                 // folder = app_dir (the default)
    pub fn file(&self) -> PathBuf;                               // folder\settings.toml
    pub fn location_file(&self) -> PathBuf;                      // T31: app_dir\location.toml
    pub fn is_default(&self) -> bool;                            // T31: same_folder(folder, app_dir)
}
pub fn load_from(path: &Path) -> LoadOutcome;
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), SettingsError>; // mkdir -p, .tmp, rename
pub fn to_toml_string(settings: &Settings) -> String;
pub fn from_toml_str(text: &str) -> Result<Settings, SettingsError>;
// T31 (F6.12-F6.16):
pub fn same_folder(a: &Path, b: &Path) -> bool;                 // F6.14 comparison
pub fn parse_folder_text(text: &str, app_dir: &Path) -> Result<PathBuf, String>; // "" -> app_dir; F6.15 step 1
pub enum LocationOutcome { Default, Custom(PathBuf), Invalid { reason: String } }
pub fn read_location_file(app_dir: &Path) -> LocationOutcome;    // F6.6
pub fn sync_location_file(loc: &SettingsLocation) -> Result<(), SettingsError>; // F6.13/F6.14: write (.tmp + rename) or remove
pub struct Moved { pub old_file_error: Option<String> }          // F6.15 step 6 message, if any
/// F6.15 steps 2, 3, 4 and 6, strictly in that order. Err carries the step 2-4 message; on Err
/// the old settings file and the location file are untouched and any new file has been removed.
pub fn move_settings(from: &SettingsLocation, new_folder: &Path, settings: &Settings)
    -> Result<Moved, String>;

// search.rs (egui-free)
pub struct Matcher { /* lowercased query, or compiled case-insensitive regex */ }
pub enum SearchError { InvalidPattern(String) }
impl Matcher {
    pub fn new(mode: MatchMode, query: &str) -> Result<Matcher, SearchError>;
    pub fn is_match(&self, name: &str) -> bool;
}
pub enum SearchDir { Forward, Backward }
/// Scans from `from` in `dir`, wrapping around. `include_from` says whether `from` itself is
/// tested (true for F8.5, false for F8.7). Parent entries never match. None if nothing matches.
pub fn find(entries: &[Entry], from: usize, dir: SearchDir, include_from: bool, m: &Matcher)
    -> Option<usize>;

// theme.rs (egui-free)
pub struct Rgb { pub r: u8, pub g: u8, pub b: u8 }              // serde as "#RRGGBB"
impl Rgb { pub fn from_hex(s: &str) -> Result<Rgb, String>; pub fn to_hex(&self) -> String;
           pub fn relative_luminance(&self) -> f32; }
#[serde(default)] pub struct ThemeColors { pub background: Rgb, pub text: Rgb, pub muted_text: Rgb,
    pub active_header: Rgb, pub list_background: Rgb, pub list_stripe: Rgb,
    pub cursor_background: Rgb, pub cursor_text: Rgb, pub marked_text: Rgb, pub accent: Rgb,
    pub widget_background: Rgb, pub dialog_background: Rgb, pub border: Rgb, pub error_text: Rgb }
                                                                // Default == LIGHT
pub const LIGHT: ThemeColors; pub const DARK: ThemeColors;      // values from the F9 table
pub const BUILTIN_THEMES: [(&str, ThemeColors); 2];             // [("Light", LIGHT), ("Dark", DARK)]
pub const SYSTEM_THEME_NAME: &str = "System";                   // the reserved System entry (F9.2)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OsTheme { #[default] Unknown, Light, Dark }            // egui-free mirror of Option<egui::Theme>
pub struct CustomTheme { pub name: String, pub colors: ThemeColors }
#[serde(default)] pub struct ThemeSettings {
    pub active: String,                                          // Default: "System" (F6.10); always written (F9.8)
    pub custom: Vec<CustomTheme> }                               // Default impl: active "System", no custom themes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeSel { System, Builtin(usize), Custom(usize) }     // Builtin indexes BUILTIN_THEMES
impl ThemeSettings {
    pub fn os_builtin(os: OsTheme) -> ThemeSel;                  // Dark -> Builtin(1); Light/Unknown -> Builtin(0)
    pub fn find(&self, name: &str) -> Option<ThemeSel>;          // case-insensitive; "system" -> System
    pub fn active_sel(&self) -> ThemeSel;                        // find(active); unknown name -> System (F9.8)
    pub fn name(&self, sel: ThemeSel) -> &str;                   // System -> "System"; canonical built-in names
    pub fn colors(&self, sel: ThemeSel, os: OsTheme) -> ThemeColors; // System -> colours of os_builtin(os) (F9.2)
    pub fn duplicate(&mut self, sel: ThemeSel, os: OsTheme) -> ThemeSel; // F9.4 naming; System duplicates os_builtin(os)
    pub fn delete(&mut self, sel: ThemeSel) -> ThemeSel;         // F9.7: Custom -> removed, returns System;
                                                                 //   System/Builtin -> no change, returns sel
    pub fn validate_names(&self) -> Result<(), String>;          // F9.6 messages; "System" is a built-in name
}

// command.rs additions
pub enum Command { /* ...existing... */
    SelectUp, SelectDown, SelectPageUp, SelectPageDown,          // F7
    OpenSettings,                                                // F6
    QuickSearchType(char), QuickSearchBackspace,                 // F8 (Type opens the search if closed)
    QuickSearchNext, QuickSearchPrev, QuickSearchClose }

// panel.rs additions
impl PanelState {
    pub fn set_mark_at(&mut self, idx: usize, marked: bool);     // Parent / out of range ignored
    pub fn mark_and_move(&mut self, delta: isize, marked: bool); // F7.1-F7.3 row ranges, then move
}

// app.rs additions
pub struct SettingsDraft {
    pub settings: Settings,
    pub selected: ThemeSel,                                      // T28: combo selection; settings.theme.active_sel() on open
    pub folder_text: String,                                     // T31: F6.12 field
    pub error: Option<String> }
pub enum Dialog { /* ...existing... */ Settings(Box<SettingsDraft>) }
pub enum SearchStatus { Empty, Found, NoMatch, InvalidPattern }
pub struct QuickSearch { pub query: String, pub status: SearchStatus }
pub struct AppState { /* ...existing... */
    pub settings: Settings,
    pub settings_location: Option<SettingsLocation>,             // None from new()/new_with_repaint()
    pub os_theme: OsTheme,                                       // T28; Unknown from new(); ui/mod.rs sets it every frame (T29)
    pub search: Option<QuickSearch>,                             // always about the active panel
    shift_sweep: Option<bool>,                                   // F7.4 sweep state `s`
}
impl AppState {
    pub fn current_theme(&self) -> ThemeColors;  // while Dialog::Settings is open (F9.3):
                                                 //   draft.settings.theme.colors(draft.selected, os_theme);
                                                 // else settings.theme.colors(settings.theme.active_sel(), os_theme)
    pub fn end_shift_sweep(&mut self);           // F7.4: called by the UI when Shift is not held
}

// ui/keys.rs additions
pub fn map_key(key: egui::Key, mods: egui::Modifiers) -> Option<Command>;
//   Modifiers::NONE: unchanged. SHIFT + ArrowUp/ArrowDown/PageUp/PageDown -> Select*.
//   CTRL (only) + Comma -> OpenSettings. Every other modifier combination -> None.
pub fn map_search_key(key: egui::Key, mods: egui::Modifiers) -> Option<Command>;
//   Only used while a search is open. Alt is ignored; Shift or Ctrl held -> None.
//   Escape -> QuickSearchClose, Backspace -> QuickSearchBackspace,
//   ArrowDown -> QuickSearchNext, ArrowUp -> QuickSearchPrev, anything else -> None.
pub fn alt_fallback_char(key: egui::Key) -> Option<char>;       // A-Z -> 'a'..'z', Num0-9 -> '0'..'9'

// ui/palette.rs
pub struct Palette { /* one egui::Color32 per ThemeColors role */ }
impl From<&ThemeColors> for Palette { .. }
pub fn visuals_for(theme: &ThemeColors) -> egui::Visuals;       // F9.9 base + role mapping below
pub fn apply_theme(ctx: &egui::Context, theme: &ThemeColors);   // all_styles_mut(|s| s.visuals = ..)
pub fn os_theme_from(t: Option<egui::Theme>) -> OsTheme;        // Some(Dark) -> Dark, Some(Light) -> Light, None -> Unknown

// ui/panel_view.rs / dialogs.rs / ops_strip.rs: `show` functions gain a `&Palette` parameter;
// panel_view::show also gets `search: Option<&QuickSearch>` plus the MatchMode for the F8.3 line.
```

### 5.2 Rules for F6-F9 (in addition to the rules above)

- **Settings file:** only `AppState::confirm_dialog` (for `Dialog::Settings`) writes, moves or
  deletes the settings file and the location file. It does this synchronously on the UI thread
  (they are a few KB). `main.rs` is the only place that builds `settings_location`: it starts
  from `SettingsLocation::in_app_dir(default_app_dir()?)` and, from T31, applies
  `read_location_file` first. `main.rs` is also the only place that calls `load_from`.
  `AppState::new` and `new_with_repaint` leave `settings_location = None` and
  `os_theme = OsTheme::Unknown`, and use `Settings::default()`. This is the same "safe default"
  pattern as `trasher_factory`/`NoTrasher`, so a test can never read or overwrite the user's real
  settings or location file. Tests that need real files set `settings_location` with both
  `app_dir` and `folder` inside a `tempfile` directory.
- **Settings dialog OK sequence:**
  1. `validate_names()` on the draft. On error, set `draft.error` and keep the dialog open
     (F9.6).
  2. Build the new value `new` as a clone of `draft.settings`, with `new.theme.active` set to
     `name(draft.selected)` (F9.13), whatever the selection is. The draft itself is not changed,
     so a failed OK can be retried.
  3. If `settings_location` is `Some(loc)`, run `parse_folder_text(&draft.folder_text,
     &loc.app_dir)`. On error, set `draft.error` and keep the dialog open. If the result is not
     `same_folder` as `loc.folder`, call `move_settings(loc, &new_folder, &new)`:
     - On `Err(msg)`, set `draft.error = Some(msg)` and keep the dialog open.
     - On `Ok(moved)`, set `loc.folder = new_folder`, replace `self.settings` with `new`, and
       close the dialog. If `moved.old_file_error` is `Some`, open `Dialog::Error` with it. Stop
       here.
  4. Otherwise (the folder is unchanged, or there is no location): replace `self.settings` with
     `new` and close the dialog. Then, if the location is `Some`, run `save_to(&loc.file(), ..)`
     followed by `sync_location_file(loc)`. On an error, or when the location is `None`, open
     `Dialog::Error` with the F6.7 text.
  Until T28, step 1 always passes and step 2 is a plain clone. Until T31, step 3 is skipped and
  step 4 does not call `sync_location_file`.
- **Dispatch order (F7/F8):** at the top of `dispatch`, after the dialog check:
  - if `cmd` is not a `Select*` command, end the shift sweep;
  - if `self.search.is_some()` and `cmd` is not a `QuickSearch*` command, close the search
    (`search = None`);
  - then run `cmd`.
  `click_row`, `ctrl_click_row`, `double_click_row` and `select_drive` also end the sweep and
  close the search, and opening any dialog closes the search. The quick search always belongs to
  the active panel, and Tab closes it first, so it never has to store a side.
- **Keyboard (F6-F8):** `handle_keyboard` still runs before any widget is built. While no dialog
  is open:
  1. At the start of the frame, if `input.modifiers.shift` is false, call
     `state.end_shift_sweep()`.
  2. Go through `input.events` in order:
     - **Key press, search open:** try `map_search_key` first; if it gives a command, dispatch
       it and consume the event. Otherwise, a plain `Space` key press is consumed and ignored
       (its `Text(" ")` event does the typing, F8.2). Otherwise go on to the `map_key` step.
     - **Key press, search closed, Alt held, Ctrl not held, and the key is not Space:** remember
       the key as the "armed" key, consume the event, and dispatch nothing yet.
     - **Key press, all other cases:** `map_key(key, modifiers)` with the **real** modifiers.
       If it gives a command, dispatch it and consume the event. Otherwise leave the event.
     - **`Event::Text`, while the search is open or a key is armed:** for each non-control
       `char`, dispatch `QuickSearchType(c)`, clear the armed key, and consume the event. With
       no search open and nothing armed, text events are left alone.
  3. After the loop, if a key is still armed and no text event arrived for it this frame, use
     `alt_fallback_char(key)` if that returns `Some` (for platforms that send no text for Alt
     combinations). Alt+F4 and other non-character keys therefore start nothing (F8.1).
  The `move_focus(FocusDirection::None)` step stays. While a dialog is open, Enter and Esc are
  consumed as before, **except** for `Dialog::Settings` when an egui popup is open (colour
  picker or combo list). In that case Enter and Esc are left to egui (F6.4). Use egui 0.36's
  "is any popup open" query.
- **Colours (F9):** at the start of every frame, before anything that uses the theme,
  `CommanderApp` sets `state.os_theme = palette::os_theme_from(ctx.system_theme())`. egui fills
  `system_theme()` from winit. It is `None` inside the eframe creation closure, so it must not be
  read in `main.rs` (section 3). `CommanderApp` keeps the last applied `ThemeColors`. Each frame
  it compares that with `state.current_theme()`, and only when they differ does it call
  `palette::apply_theme`. Because `System` is resolved inside `current_theme()` every frame, an
  OS switch while `System` is shown (active, or selected in the Settings draft) changes the
  compared colours and is applied on that frame. `apply_theme` sets `s.visuals` in
  `all_styles_mut`, so egui's own light/dark style switching can never override it. The OS
  affects colours only through `os_theme`, and only while the theme being shown is `System`
  (F9.2, F9.11). Nothing else in the style changes (F9.10). `CommanderApp` then builds a
  `Palette` for this frame's `panel_view`/`dialogs`/`ops_strip`/`settings_view` calls.
  `visuals_for` mapping:

  | egui field | Role |
  |---|---|
  | `panel_fill` | `background` |
  | `window_fill` (modals, popups, menus) | `dialog_background` |
  | `widgets.{noninteractive,inactive,hovered,active,open}.fg_stroke.color` | `text` |
  | `weak_text_color` | `muted_text` |
  | `faint_bg_color` | `list_stripe` |
  | `extreme_bg_color` (text-field background) | `widget_background` |
  | `widgets.inactive.bg_fill`/`weak_bg_fill` | `widget_background` (hovered/active: blended 15% toward `text`) |
  | `selection.bg_fill`, `hyperlink_color`, hovered/active `bg_stroke` | `accent` |
  | `widgets.noninteractive.bg_stroke.color`, `window_stroke.color` | `border` |
  | `error_fg_color` | `error_text` |

  `panel_view` paints the table area with `list_background` and, inside the table's `Ui` only,
  overrides `selection.bg_fill` with `cursor_background`, so the cursor fill and `accent` stay
  separate. Cell labels use `marked_text` for marked rows, `cursor_text` for the unmarked cursor
  row, and `text` otherwise. The path header uses `active_header`/`muted_text`. Error lines in
  `dialogs`/`settings_view`/`ops_strip` and the F8.6 suffix use `error_text`. `Color32::RED` and
  all other literal colours are removed.
- **Regex safety (F8):** build the regex with `RegexBuilder::case_insensitive(true)` and a
  `size_limit` of about 1 MiB. A build error of any kind counts as `InvalidPattern` (F8.6). The
  regex is rebuilt on every query change (it is short), and never on the worker thread.

## 6. Tasks

Each task must build and pass `cargo test`, clippy (`-D warnings`) and `cargo fmt --check`.

- [x] T1 (F1): Scaffold the crate `commander` (lib + bin, edition 2021). Add eframe/egui/egui_extras/chrono/trash/thiserror/anyhow and dev-dep tempfile. `main.rs` opens a window titled "Commander" with two empty side-by-side panels and an empty bottom strip. Deps: none.
- [x] T2 (F1): `fs/entry.rs` + `fs/listing.rs`: `Entry`, `split_name_ext`, `read_dir` (with the `..` rule and the hidden flag), `sort_entries`, `list_drives`. Unit tests for F1.2-F1.4. Deps: T1.
- [x] T3 (F1): `format.rs`: `format_size`, `format_date`, `format_status`, with unit tests for F1.5, F1.6 and F1.14 (including the exact examples). Deps: T1.
- [x] T4 (F1): `panel.rs` navigation: `open`, `move_cursor`, home/end, `enter`, `go_up` (cursor on the left dir), `change_dir`, `refresh` (F1.16 cursor rules), `focus_name`, and error handling that keeps the old directory (F1.11). Tests in `tests/panel.rs`. Deps: T2.
- [x] T5 (F1): `panel.rs` marking: `toggle_mark`, `is_marked`, `targets` (F1.13), `summary` (F1.14). Marks cleared on directory change and pruned on refresh. Tests. Deps: T3, T4.
- [x] T6 (F1): `command.rs` (`Command`), `ui/keys.rs` (`map_key`), and `app.rs` `AppState` with `dispatch` for navigation/marking commands and Tab switching (F1.8-F1.10, F1.12). egui-free unit tests for dispatch. The operation commands are no-op stubs for now; the `jobs` field may be added in T12. Deps: T5.
- [x] T7 (F1): `ui/panel_view.rs` + `ui/mod.rs`: path header (active highlight), table with fixed/remainder columns and a solid scrollbar, cursor/marked styling, status line, mouse click/double-click/Ctrl+click, key consumption before widgets, cursor kept in view, and `page_rows` computed from the visible height. Manual check of F1.7/F1.9. Deps: T6.
- [x] T8 (F1): Drive selector combo in the path header using `list_drives` (F1.15), plus the in-app error display for F1.11 (`Dialog::Error` rendering in `ui/dialogs.rs`, OK closes it). Deps: T7.
- [x] T9 (F2): `ops/mkdir.rs` `create_directory` (create_dir_all, already-exists check, returns the first path component) and `OpError`. Tests in `tests/mkdir.rs` for F2.2, F2.5 and F2.6. Deps: T1.
- [x] T10 (F2, F3, F4, F5): Dialog framework in `ui/dialogs.rs` (modal overlay, focused text field with select-all, OK/Cancel and Yes/No/Cancel variants, inline error text, Enter/Esc handling) plus the `AppState` `confirm_dialog`/`cancel_dialog` plumbing. Deps: T8.
- [x] T11 (F2): Wire F7 -> `Dialog::MkDir` (prefill rule F2.1, disabled OK F2.4). On confirm, call `create_directory`, refresh both panels and `focus_name` the new dir. Errors keep the dialog open. `tests/app.rs` cases for F2. Deps: T9, T10.
- [x] T12 (F3, F4, F5): `jobs.rs` `JobQueue`: one worker thread, FIFO, `JobContext` (cancel flag, throttled progress, blocking `ask_conflict` answered through `answer_conflict`), `poll`, and repaint callback. Unit tests with a dummy job for ordering, cancel and conflict round trip. Deps: T1.
- [x] T13 (F3, F4): `ops/mod.rs` `resolve_destination` + `validate` (F3.3, F3.4, F4.2) and `ops/scan.rs` plan building (recursive walk, totals, no following of directory symlinks/junctions, see Q12). Tests. Deps: T2.
- [x] T14 (F3): `ops/copy.rs` executor: chunked copy, progress, cancel with partial-file cleanup, conflict prompts incl. "all" choices, directory merge, mtime + read-only preservation, per-file error collection. Tests in `tests/copy.rs` for F3.7-F3.10 (conflicts answered via a scripted responder). Deps: T12, T13.
- [x] T15 (F3, F4, F5): `ui/ops_strip.rs`: running job progress bar and text, queued list, conflict prompt buttons, Cancel, finished/error summary with auto-hide after about 3 s. `AppState::on_job_events` refreshes both panels on Finished (F3.11) and clears the marks on completed sources. Deps: T10, T12.
- [x] T16 (F3): Wire F5 -> `Dialog::Transfer{Copy}` (text and prefill per F3.1). On confirm, resolve/validate (errors stay in the dialog) and then submit a job. `tests/app.rs` cases for F3.1-F3.4. Deps: T14, T15.
- [x] T17 (F4): `ops/mv.rs` executor: rename first, with a cross-device fallback to the copy executor and then source removal only after a full successful copy. Conflicts/cancel as F4.5. Tests in `tests/move.rs` for F4.3, F4.4 (via the forced-fallback switch), F4.6. Deps: T14.
- [x] T18 (F4): Wire F6 -> `Dialog::Transfer{Move}` (F4.1 text/prefill) -> submit a move job. `tests/app.rs` cases for F4.1, F4.2, F4.7. Deps: T16, T17.
- [x] T19 (F5): `ops/delete.rs`: `Trasher` trait, `SystemTrash` (trash crate), delete executor with per-item progress/errors/cancel. Tests with a fake trasher (F5.3, F5.4). Deps: T12.
- [x] T20 (F5): Wire F8/Delete -> `Dialog::ConfirmDelete` (F5.1 wording, Yes default) -> submit a delete job. `main.rs` passes `SystemTrash`. `tests/app.rs` cases for F5.1, F5.2, F5.5 using the fake trasher. Deps: T15, T19.

### Tasks for F6-F9

Do these in the order listed. T31 was added when the user decided Q22 (the settings folder can
be changed and the file is moved). It is listed right after T23 because it completes the settings
infrastructure, and it keeps the next free number so that existing task IDs stay stable.

- [x] T21 (F6): Add the `serde` (derive) and `toml` dependencies. Create `settings.rs` with `MatchMode` (default Prefix), `QuickSearchSettings`, `Settings` (`#[serde(default)]` everywhere, unknown keys ignored), `to_toml_string`/`from_toml_str`, `load_from` (Missing / Loaded / Invalid with reason), `save_to` (create the parent directory, write `.tmp`, rename), `default_app_dir` (`%APPDATA%\Commander`, `None` if `APPDATA` is unset), `SETTINGS_FILE_NAME`, `SettingsLocation` with `in_app_dir` and `file()` (the rest of it comes in T31), and `SettingsError`. Tests in `tests/settings.rs` for F6.5 (tmp + rename, directory creation), F6.6 (missing, invalid TOML, bad mode value, unknown key, partial file) and F6.8 (round trip). Deps: T1.
- [x] T22 (F6): `AppState` gets `settings` and `settings_location` (defaults per section 5.2, "Settings file"), plus `SettingsDraft`, `Dialog::Settings` and `Command::OpenSettings`. `dispatch` opens the dialog with a draft copy. `confirm_dialog` follows the 5.2 OK sequence (step 1 passes until T28, step 3 is skipped until T31): apply, close, save to `loc.file()`, and on failure or with no location show the F6.7/F6.9 Error dialog. `cancel_dialog` drops the draft. `main.rs` builds `SettingsLocation::in_app_dir(..)` from `default_app_dir()` (T31 adds the location file), loads from its `file()`, sets `settings_location`, and opens the F6.6 Error dialog for `Invalid`. `tests/app.rs` cases (with a temp-dir settings location) for F6.3, F6.6, F6.7, F6.9 and F6.11 (dispatch is ignored while Settings is open). Deps: T21, T10.
- [x] T23 (F6, F8): UI shell. Add a thin top menu bar with a `Settings` entry that dispatches `OpenSettings`. `map_key` maps Ctrl+Comma to `OpenSettings`, and `handle_keyboard` now passes the real modifiers to `map_key`; every other modifier combination still maps to `None`, so the existing behaviour is unchanged. `ui/settings_view.rs` renders `Dialog::Settings` as F6.2 describes, with a scroll area, the `Quick search` radio buttons (Prefix / Substring / Regular expression) bound to `draft.settings.quick_search.mode` (F8.12), an empty `Theme` section placeholder (filled by T30), the error line and OK/Cancel. The `Settings file` section is added by T31. Enter/Esc pass through to egui while a popup is open (F6.4). Headless egui test: Ctrl+, opens Settings and Esc closes it without changing settings. `map_key` unit tests: Ctrl+Comma, and Ctrl+ArrowUp gives `None`. Manually check F6.1 (Tab still switches panels after clicking the menu). Deps: T22.
- [ ] T31 (F6): Movable settings file (user decision on Q22).
  - `settings.rs` gets `LOCATION_FILE_NAME`, `SettingsLocation::location_file`/`is_default`, `same_folder`, `parse_folder_text`, `LocationOutcome`/`read_location_file`, `sync_location_file`, and `move_settings`. `move_settings` does F6.15 steps 2, 3, 4 and 6 strictly in that order: the step 3 read-back check, removal of the new file if step 3 or 4 fails, and the old file deleted only after steps 3 and 4 succeed.
  - `SettingsDraft` gets `folder_text`, prefilled per F6.12. `confirm_dialog` gets 5.2 OK step 3 and step 4's `sync_location_file` call.
  - `main.rs` reads the location file before loading, and shows the F6.6 location-file and missing-custom-file errors. When there are several startup errors, they go in one Error dialog.
  - `settings_view` gets the `Settings file` section: the `Folder:` field, the live `File:` line, and the disabled state from F6.9.
  - Tests in `tests/settings.rs`:
    - `same_folder` and `parse_folder_text` with the F6.14 and F6.15 step 1 examples;
    - `read_location_file` for a missing file, a valid file, invalid TOML and a relative `folder`;
    - `move_settings` success, an existing target file, and an unusable target (a path under a file);
    - `move_settings` rollback when the location file cannot be written (simulated with a directory named `location.toml` in the app folder): the new file is removed, and the old file is unchanged;
    - `sync_location_file` writing and removing the file.
  - `tests/app.rs` cases for every F6.16 example and for the F6.3 Cancel rule.
  - Manual check: moving the file to another drive and back, and restarting in between.
  - Deps: T22, T23.
- [x] T24 (F7): `panel.rs` gets `set_mark_at` and `mark_and_move` (the F7.1-F7.3 ranges, with `[..]` skipped). Add `Command::Select*`. `AppState` gets the sweep state (F7.4) and `end_shift_sweep`, and follows the 5.2 dispatch order (non-select commands and mouse actions end the sweep). `keys.rs` maps Shift+ArrowUp/ArrowDown/PageUp/PageDown. `handle_keyboard` dispatches these and calls `end_shift_sweep` on frames where Shift is not held. Tests in `tests/panel.rs` and `tests/app.rs` for every F7.5 example, F7.6 (summary/targets), F7.7 (plain arrows unchanged) and F7.8 (ignored while a dialog is open). Deps: T6, T7, T23.
- [x] T25 (F8): Add the `regex` dependency. `search.rs` gets `Matcher` (prefix/substring/regex, case-insensitive with Unicode lowercase, regex per 5.2 "Regex safety") and `find` (direction, `include_from`, wrap, `[..]` never matches). Tests in `tests/search.rs` for the F8.4 examples (including `.claude` vs `cla` in prefix mode and `Ž`/`žltý.txt`), the F8.5 and F8.7 examples on the F8 example listing, invalid patterns `[` and `(`, and an empty entry list. Deps: T21, T2.
- [x] T26 (F8): `AppState` quick search: `QuickSearch`, `SearchStatus` and the `QuickSearch*` commands (Type opens the search if it is closed). Implements F8.2, F8.5-F8.11 (the 5.2 dispatch order closes the search on other commands; mouse/drive actions and opening dialogs close it too), F8.13 and F8.14, using `self.settings.quick_search.mode`. `tests/app.rs` cases on the F8 example listing (built in a tempdir) for every F8.5-F8.10 example, Backspace on an empty query not going up (F8.8), Tab closing the search before switching, Enter opening a directory (F8.10), and marks and the inactive cursor staying unchanged (F8.13). Deps: T25, T22.
- [ ] T27 (F8): UI glue for quick search. Extend `handle_keyboard` per 5.2 "Keyboard (F6-F8)" (Alt arming, text routing, `map_search_key`, Space swallowed while the search is open, `alt_fallback_char`). `panel_view` shows the F8.3 quick-search line in place of the active panel's status line, with the F8.6 suffix. For now the suffix uses the current error colour; T29 moves it to the palette. Headless egui tests that feed raw events through `handle_keyboard`: (a) Alt+C key event plus `Text("c")` opens the search with query `c`; (b) Alt+C with no text event uses the fallback; (c) Space while open adds to the query and does not mark; (d) Backspace with an empty query does not change directory; (e) an Alt+F4 key event starts nothing. Manual checks on Windows, recorded in the task report: Alt tapped alone does not open the system menu or leave the app stuck in menu mode, Alt+letter does not beep, AltGr characters (for example `[`, `\`, `$` on a Slovak/Czech layout) reach an open search, and Alt+F4 still closes the app (Q26). Deps: T26, T23.
- [ ] T28 (F9): `theme.rs` model and settings integration.
  - `theme.rs` gets:
    - `Rgb` (hex serde, case-insensitive read, uppercase write, `relative_luminance`);
    - `ThemeColors` (14 roles, `Default` = LIGHT, `#[serde(default)]`), the `LIGHT`/`DARK` constants with the exact F9 table values, `BUILTIN_THEMES` and `SYSTEM_THEME_NAME`;
    - `OsTheme` and `CustomTheme`;
    - `ThemeSettings`, where `active: String` defaults to `"System"` and is always written to the file;
    - `ThemeSel` (`System`, `Builtin`, `Custom`) and the `ThemeSettings` methods: `os_builtin`, `find`, `active_sel`, `name`, `colors(sel, os)`, `duplicate(sel, os)`, `delete(sel)`, `validate_names`.
  - Add `theme: ThemeSettings` to `Settings`, `os_theme: OsTheme` to `AppState` (`Unknown` by default), and `selected` to `SettingsDraft`, set to `settings.theme.active_sel()` when the dialog opens.
  - The OK sequence calls `validate_names` (5.2 step 1) and sets `theme.active` to the name of `draft.selected` (5.2 step 2, F9.13).
  - Tests in `tests/theme.rs`:
    - F9.2: the `Light`/`Dark` values; `ThemeSettings::default()` has `active == "System"` and `active_sel() == System`; `colors(System, os)` gives LIGHT for `Unknown`/`Light` and DARK for `Dark`;
    - F9.4 naming examples, including `duplicate(System, OsTheme::Dark)` giving `Dark copy` with the DARK values;
    - F9.6 (both messages, including clashes with built-in names in a different case, such as `system` and `LIGHT`);
    - F9.7: `delete` of a custom theme returns `System`; `delete` of `System`, `Light` or `Dark` changes nothing;
    - F9.8: bad hex makes the file invalid; the default settings write `active = "System"`; a file without `active` loads as `System`; `active = "dark"` loads as `Builtin(1)`; an unknown active name gives `System`;
    - F9.12;
    - a settings round trip with a custom theme.
  - `tests/app.rs` cases for F9.13 (tempfile settings location):
    - OK after changing only the quick-search mode on a fresh state writes `active = "System"`;
    - OK after selecting `Light` writes `active = "Light"`;
    - then reopening, selecting `System` and OK writes `active = "System"` again.
  - Deps: T21, T22.
- [ ] T29 (F9): Palette, OS-theme feed and colour wiring.
  - `ui/palette.rs` gets `Palette`, `visuals_for` (F9.9 base plus the 5.2 mapping table), `apply_theme` and `os_theme_from`.
  - Add `AppState::current_theme`: while Settings is open, the draft's selection resolved with `os_theme` (live preview, F9.3); otherwise the active theme resolved with `os_theme`, so `System` gives the OS-matching built-in.
  - Each frame, `CommanderApp` sets `state.os_theme` from `ctx.system_theme()` and then applies the theme only when it changes (5.2 "Colours (F9)").
  - Pass a `Palette` into `panel_view` (list background, stripe, cursor fill/text, marked text, header colours, F8 line), `dialogs` (error text) and `ops_strip` (error text), and remove every literal colour (F9.1).
  - Tests:
    - unit tests that `visuals_for(&DARK)`/`visuals_for(&LIGHT)` set the mapped fields and choose the right base (F9.9);
    - `current_theme` returns the draft's selected theme while Settings is open, and the saved one after Cancel (F6.3/F9.3);
    - `current_theme` with the draft selection `System` changes with `os_theme` while Settings is open, and with the draft selection `Light` does not (F9.11);
    - `os_theme_from` for all three inputs;
    - a headless test that applying a theme leaves `selectable_labels` false (F9.10);
    - headless tests that feed `RawInput::system_theme`. With the default `theme.active = "System"`, `Some(Dark)` applies DARK, a later frame with `Some(Light)` applies LIGHT, and `None` applies LIGHT. With `theme.active = "Light"`, `Some(Dark)` still applies LIGHT (F9.2, F9.11).
  - Manual checks: both presets; a first start with Windows in dark mode and in light mode; an OS switch while running with `System` active and with `Light` active; switching back to `System` in Settings and then switching the OS (F9.11, F9.13).
  - Deps: T28, T27.
- [ ] T30 (F9): The `Theme` section of `settings_view`: a theme combo (`System`, `Light`, `Dark`, then custom themes), `New` and `Delete` buttons, a name field for custom themes, and 14 role rows (label, `color_edit_button_srgb`, hex text). For `System`, `Light` and `Dark`, the colour buttons, the name field and `Delete` are disabled, with the F9.5 hint; for `System` the rows show the colours it currently resolves to (`colors(System, state.os_theme)`). The buttons change the draft through the `ThemeSettings` methods (`duplicate` gets `state.os_theme`, F9.4; `delete` moves the selection to `System`, F9.7), and `draft.selected` follows them. `tests/app.rs` cases (egui-free, changing `SettingsDraft` directly): OK with a duplicate or empty name, or a custom theme named `System`, keeps the dialog open with the F9.6 message; OK with `selected` set to a custom theme saves `theme.active` as its name and writes it to the tempfile settings location; Delete of the selected custom theme moves the selection to `System`, and OK then saves `active = "System"`; New with `System` selected and `os_theme = Dark` creates and selects `Dark copy`; Cancel after New/edit/Delete leaves `settings` unchanged. Manually check the live preview (F9.3/F9.5), including an OS switch while `System` is selected in the open dialog, and Esc in an open colour picker (F6.4). Deps: T29, T23.

## 7. Open questions (resolved)

Every question below (Q1-Q13, Q15-Q17) was reviewed with the user and confirmed to match the
assumption already written into sections 2 and 4 above - so no other part of this document
changed. These are settled decisions now, not open guesses. Q14 (directories are never split
into name/ext) had no real alternative and stands as documented. Q18 is a note about missing
source material, not a decision.

- **Q1 - Create-directory dialog has no reference.** `reference/f2-create_directory.png` actually
  shows a Rename/Move dialog for `move.png`, not a create-directory dialog. *Assumption:* a modal
  dialog "Create directory" with the prompt `New directory in <path>:`, a text field prefilled with
  the cursor item's name (without extension, all selected), and OK/Cancel. Nested paths `a\b\c`
  are allowed. A new screenshot of the reference's F7 dialog would settle this.
- **Q2 - Keyboard shortcuts beyond Tab and arrows are not specified.** *Assumption*
  (conventional for this type of software): F5 copy, F6 move, F7 mkdir, F8/Delete delete, Insert
  mark+down, Space mark, Enter open dir, Backspace parent, PgUp/PgDn/Home/End. Not included:
  Shift+F6 rename in place, Ctrl+A/Num+/Num- mark groups, Alt+F1/F2 drive menu, Shift+F5 copy in
  the same panel.
- **Q3 - Mouse behavior not documented.** *Assumption:* click = cursor + activate panel,
  double-click = Enter, Ctrl+click = toggle mark. No drag-and-drop and no right-click context menu.
- **Q4 - Sort order.** The reference shows per-panel, user-selectable sorting (left by Ext
  ascending, right by Date descending). SPEC does not ask for sorting. *Assumption:* one fixed
  order (`..`, then directories, then files, each by name case-insensitively) and no clickable
  headers. Should header-click sorting (Name/Ext/Size/Date, asc/desc) be added?
- **Q5 - Overwrite/rename/skip conflicts during copy/move are not documented.** *Assumption:*
  pause the job and ask in the non-modal operations strip with Overwrite / Skip / Overwrite all /
  Skip all / Cancel job. "Rename target", "overwrite older only" and size/date comparison are not
  offered. Existing destination directories are merged silently. A file-vs-directory clash (a file
  where a directory of the same name exists, or the other way round) is a per-item error. For
  read-only destination files, *assumption:* the Overwrite choice clears read-only first.
- **Q6 - Error handling mid-operation** (locked file, access denied, disk full) is not documented.
  *Assumption:* record the error, continue with the next item, and show a summary at the end. Disk
  full is recorded for each remaining file and not treated specially. Should it abort instead?
- **Q7 - Drive switching.** The reference has a drive bar, but SPEC does not mention changing
  drives. *Assumption:* a drive combo box in each panel header, because otherwise only one drive
  is reachable, which conflicts with "Only local drives". Should mapped network drive letters be
  hidden, given the "no Samba" rule? *Assumption:* list every letter whose root exists and do
  nothing special about network letters.
- **Q8 - Move/Copy dialog wording and prefill for several items or a single directory.** Only
  observed: copy of one directory -> `Copy 1 file(s) to` + `<other>\*.*`, and move of one file ->
  `Rename/Move "<file>" to` + `<other>\<file>`. *Assumption:* the rules in F3.1/F4.1 (no `*.*`
  mask, because file masks are out of scope). The copy of a single file also prefills the file
  name, by analogy with move. The reference dialog also shows recursive totals (size / files /
  dirs). *Assumption:* not shown in our dialog, to keep it instant. The totals appear in the
  progress strip instead.
- **Q9 - Directory size on mark.** In f3 the marked `[reference]` row shows `115,770` instead of
  `<DIR>`, so the reference computes directory sizes on marking. *Assumption:* not implemented,
  and directories always show `<DIR>`.
- **Q10 - Delete variants.** Only the single-file Recycle Bin prompt is observed. Open: the
  multi-item and directory wording, whether a second "directory is not empty" prompt exists,
  whether Shift+Delete means permanent delete, what happens when the Recycle Bin is unavailable
  (for example, on removable drives), and how "No" differs from "Cancel" (in multi-item flows
  where the reference asks per item). *Assumption:* the F5.1 wording, one prompt, no permanent
  delete, No = Cancel, and a Recycle Bin failure is reported as a per-item error without falling
  back to permanent delete.
- **Q11 - Several concurrent jobs.** SPEC only requires non-blocking progress. *Assumption:* one
  worker, jobs run FIFO and extra jobs wait as "Queued". SPEC names only copy for non-blocking
  progress. *Assumption:* move and delete use the same mechanism for consistency. Operating on
  items that a queued or running job is using is not blocked. The later job simply sees whatever
  state the file system is in when it runs.
- **Q12 - Symlinks / junctions.** Not documented. *Assumption:* listing shows them as their target
  kind (dir/file). Copy copies the link target's *contents* for file links, and does **not**
  recurse into directory symlinks/junctions: they are recorded as a skipped-item error, to avoid
  loops. Delete moves the link itself to the bin.
- **Q13 - Date/number format locale.** The reference shows `dd-mm-yyyy` and `,` thousands
  separators, which are likely taken from the Windows locale. *Assumption:* hard-code
  `dd-mm-yyyy HH:MM` (24h, no seconds) and `,`. Should seconds be included in "in full"?
- **Q14 - Name/Ext split for directories.** Only dot-leading directory names are observed
  (`.claude`, `.git`). *Assumption:* directories are never split into name/ext.
- **Q15 - Enter on a file.** Not documented. *Assumption:* no-op (opening files with the
  associated application is not in the feature list).
- **Q16 - Auto-refresh.** The reference probably reflects external changes, but this is not
  documented. *Assumption:* panels refresh only on navigation and after our own operations. There
  is no file-system watcher. Ctrl+R is not added unless requested.
- **Q17 - Startup directories.** Not documented. *Assumption:* both panels start in the process's
  current working directory. Last-used paths are not persisted.
- **Q18 - Missing `reference/notes.md`.** SPEC calls it the most important artifact, and it does
  not exist. All the "why/when" behavior above is inferred from five static screenshots. A
  walkthrough covering Q1, Q2, Q5, Q8 and Q10 would remove most of the assumptions.

## 8. Open questions - F6-F9 (resolved)

All of Q19-Q35 have been reviewed with the user:
- Q20, Q21, Q23-Q32, Q34 and Q35 were confirmed to match the assumption already written into the
  F6-F9 criteria. They are settled decisions now, and their text below is unchanged.
- Q19 is a note about missing source material, not a decision (like Q18).
- The user decided **Q22 and Q33 differently** from the original assumption. Their entries below
  record the actual decision. F6, F9, sections 1, 2.7, 2.10, 3, 5.1 and 5.2, and tasks T21-T23
  and T28-T30 were changed to match, and T31 was added.

The new questions raised by those two decisions (Q36-Q40) are in section 8.1. They have since
been reviewed with the user as well and are resolved.

- **Q19 - No artifacts for F6-F9.** `reference/` has nothing for settings, shift-selection, quick
  search or themes, and there is still no `notes.md`. SPEC items 7 and 8 say "same as the
  original app" and "same concept as the original app". Those are the user's stated wishes, but
  the exact reference behaviour cannot be checked against anything in `reference/`. A
  `notes.md` walkthrough of Shift+arrows, Shift+PgUp/PgDn and Alt+typing in the reference app
  (which rows change, where typed text appears, what ends the search) would settle Q24-Q31.
- **Q20 - How Settings is opened.** SPEC says "settings menu" with no placement or shortcut.
  *Assumption:* a one-entry top menu bar (`Settings`) plus Ctrl+, (a common modern shortcut for
  settings). There are no Alt-letter menu mnemonics, because F8 takes Alt+character. Should it
  be a real dropdown menu (for example `Options > Settings…`), or use a different shortcut?
- **Q21 - Apply model.** *Assumption:* the dialog edits a draft; OK applies and saves, Cancel
  discards; theme changes preview live while the dialog is open (F6.3, F9.3). The alternative is
  that every change applies and saves at once, with no OK/Cancel.
- **Q22 - Settings location and format.**
  - *Original assumption:* a fixed `%APPDATA%\Commander\settings.toml`.
  - **Decision (user):** "this should be able to be changed in the settings, if users changes,
    the files should be moved".
  - How this is built:
    - The settings folder is now itself a setting (F6.12). The default is still
      `%APPDATA%\Commander`, and the format is still TOML.
    - Changing the folder and pressing OK moves the file. It is written to the new folder and read
      back, the new place is recorded in the location file, and only then is the old file
      deleted (F6.13-F6.16, T31).
    - A new folder that cannot be used keeps the dialog open with an inline error, the same as
      F2.6. The old file and the current settings are then left untouched (F6.15).
  - The rest of the original assumption was not contested and stands: an unreadable file falls
    back to defaults with a warning and is overwritten on the next save, with no `.bak` copy.
  - The design choices this required are in Q36-Q38 and Q40.
- **Q23 - Save failure.** *Assumption:* the new settings apply for the session, and an error
  says they were not saved (F6.7). The alternative is to keep the dialog open until a save
  succeeds. *(Still true for a save to an unchanged folder. A failed folder change keeps the
  dialog open instead, F6.15, which follows from the Q22 decision.)*
- **Q24 - Shift-selection rules.** *Assumptions:*
  - each key press sets the start row and the rows it passes over, and the destination row is
    not included (F7.1-F7.3);
  - rows are **set** to the sweep state `s`, not toggled one by one;
  - `s` is fixed by the start row of the first Shift+movement while Shift is held (F7.4), and it
    stays the same after reversing direction, so reversing does not unmark the rows just marked
    (see F7.4's "even across rows with mixed marks and after changing direction" - none of F7.5's
    six examples actually reverses direction within one held-Shift sweep, so this is not literally
    demonstrated there; T24's tests added a dedicated case for it instead).
  Alternatives:
  - (a) plain per-row toggle, like repeated Insert;
  - (b) Explorer-style anchor ranges, where reversing shrinks the range. This clashes with the
    independent-marks model of F1.12.
  Shift+Home/End, Shift+click and mouse-drag marking are not included. Which behaviour does the
  user actually see in the reference app?
- **Q25 - What starts and continues quick search.** SPEC: "press alt and type". *Assumption:*
  the first character must be typed with Alt held, which opens the search. Later characters are
  added whether or not Alt is still held (F8.1, F8.2), so both "hold Alt while typing" and "Alt
  for the first letter, then type" work. Alternatives: (a) Alt must be held for every
  character, so a plain letter ends the search; (b) tapping Alt alone opens an empty search box.
- **Q26 - AltGr and Windows Alt quirks.** On Windows, AltGr is reported as Ctrl+Alt.
  *Assumption:* AltGr does not start a search (so typing `@`, `[` or `\` on a Slovak/Czech
  layout never starts one by accident), but it does add characters to an open search, which
  matters for regex mode. Risks that T27 must check by hand:
  - egui may drop text events while Ctrl is held, so AltGr characters might not reach an open
    search;
  - Alt+letter may beep;
  - tapping Alt may put the window into system-menu mode.
  If one of these cannot be fixed within egui/eframe, it is recorded as a known limitation
  rather than worked around with `unsafe` Win32 code (CLAUDE.md), unless the user asks for that.
  - Alt+Space is excluded from arming a quick search (unlike other Alt+key combinations) so its
    key and `Text(" ")` events are left unconsumed for native Windows handling - the same
    can't-override-without-unsafe-Win32-hooking situation as Alt+F4. If a quick search is
    *already* open and the user holds Alt while typing (Q25's "Alt can stay held down"
    behavior), Alt+Space still opens the native system menu **and** still adds a space to the
    query per F8.2 - this is a known, unavoidable Windows limitation, not a bug, since F8.2
    requires typed spaces to reach the query regardless of Alt.
- **Q27 - Case sensitivity.** *Assumption:* always case-insensitive in every mode (Windows file
  names are case-insensitive), with no setting for it. Should it be a setting?
- **Q28 - Text that is matched.** *Assumption:* the full name with extension (`CLAUDE.md`), no
  brackets for directories, and `[..]` is never matched (F8.4).
- **Q29 - Where the search starts, wrapping, and no match.** *Assumption:* the search starts at
  the cursor row (included), wraps around, and a character with no match is still kept and
  shown with a "(no match)" marker (F8.5, F8.6). Keeping it is needed for regex mode, where
  half-typed patterns are often invalid or match nothing. The alternative is to reject a
  character that gives no match (prefix/substring only).
- **Q30 - Up/Down for next/previous match (F8.7).** This is not in SPEC. It is added because in
  substring and regex modes many items can match, and without it only the first match can be
  reached. It can be dropped (then Up/Down would close the search and move the cursor, per
  F8.11) if the user does not want it.
- **Q31 - How the search ends.** *Assumptions:* Esc closes it and leaves the cursor where it is
  (no jump back to the start). Enter closes it and opens the item. Any other command or click
  closes it and then runs. Backspace on an empty query does nothing, so it never goes to the
  parent directory (F8.8-F8.11). There is no auto-close timeout, and releasing Alt does not
  close the search.
- **Q32 - Regex dialect and wildcards.** *Assumption:* Rust `regex` syntax, which has no
  look-around and no back-references, is unanchored and has a size limit (5.2). In prefix and
  substring modes, `*` and `?` are plain characters, not wildcards.
- **Q33 - Theme scope and default theme.**
  - The scope part is confirmed: "fully customizable" means the 14 colour roles in F9, opaque RGB
    only. Fonts, font size, row height, icons and hidden-file dimming are excluded.
  - *Original assumption for the default:* always `Light`.
  - **Decision (user):** follow the OS setting. While there is no explicit theme choice (the first
    run included), the app uses `Dark` when Windows is in dark app mode, and `Light` otherwise,
    including when the OS reports nothing (F9.2).
  - **Interpretation used:** following the OS is only the default. Once the user explicitly
    picks a theme (F9.13), OS changes no longer affect the colours (F9.11). *(Refined by the
    Q39 decision: following the OS is now the selectable built-in theme `System`, which is the
    default and can be picked again at any time.)*
  - Detection uses `egui::Context::system_theme()`, which eframe/egui-winit 0.36.2 already fill
    from winit, so no new dependency is added (section 3).
  - The remaining details are in Q39.
- **Q34 - Theme management.** *Assumption:* built-ins are read-only; New (duplicate), rename
  and Delete apply to custom themes only; Delete has no confirmation, because Cancel on the
  dialog undoes it. There is no import or export of theme files and no "reset to preset" button
  beyond New from a built-in. Is theme file import/export wanted?
- **Q35 - Other settings.** SPEC says later features will say what goes into Settings. None of
  F1-F5's behaviour (sort order, date format, startup folders, confirmations) becomes
  configurable in this pass.

### 8.1 Open questions from the Q22/Q33 decisions (resolved)

All of Q36-Q40 have been reviewed with the user:
- Q36, Q37, Q38 and Q40 were confirmed to match the assumption already written into the F6
  criteria. They are settled decisions now, and their text below is unchanged.
- The user decided **Q39 differently** from the original assumption. Its entry below records the
  actual decision. F9 (intro, F9.2-F9.8, F9.11, F9.13), F6.10, sections 1, 2.10, 5.1 and 5.2, and
  tasks T28-T30 were changed to match. No task was added.

- **Q36 - How a moved settings file is found at startup.** A file that can live anywhere cannot
  be found without a fixed starting point. *Assumption:* a small location file,
  `%APPDATA%\Commander\location.toml`, holds the custom folder (F6.13). It exists only while the
  folder is not the default, so a default install has exactly one file, as before. The folder is
  **not** stored inside `settings.toml`: the file cannot reliably record its own location, and a
  copy of the path inside it would go stale if the user moved the file by hand. The alternatives
  are the Windows registry (needs a crate such as `winreg`) or a portable file next to the `.exe`
  (fails when the app is installed in a read-only folder).
- **Q37 - The new folder already has a `settings.toml`.** *Assumption:* refuse with an inline
  error and never overwrite it (F6.15 step 2). `settings.toml` is a generic name, and the folder
  may belong to another program. The alternatives are to overwrite it, or to offer "use the
  settings found there", which would be a new load/import feature that was not requested.
- **Q38 - Shape of the folder field.** *Assumption:*
  - a plain text field with a live `File:` line;
  - an empty field means the default folder;
  - there is no Browse button, because a native folder picker needs a crate such as `rfd`;
  - the user chooses a folder only, and the file name is always `settings.toml` (F6.12).
  Should a Browse button be added?
- **Q39 - Details of "follow the OS" (F9.2, F9.11, F9.13).**
  - *Original assumptions:*
    - (a) while no theme had been chosen, the app followed the OS **live**;
    - (b) a choice counted as explicit only when OK was pressed with a theme selection that
      differed from the one the dialog opened with, and `theme.active` was left out of the file
      until then;
    - (c) once a choice was saved, the UI had no way back to following the OS.
  - **Decision (user):** add a real `System` entry to the theme list. Selecting it makes the app
    follow the Windows light/dark setting live. Selecting any other theme (`Light`, `Dark` or a
    custom theme) fixes the colours.
  - How this is built:
    - The combo lists `System`, `Light`, `Dark`, then the custom themes (F9.3). All three
      built-ins are read-only. `System` has no colours of its own and resolves to the
      OS-matching built-in every frame, through the existing `egui::Context::system_theme()`
      feed (F9.2, 5.2 "Colours (F9)"). This keeps (a).
    - `theme.active` is always present and defaults to `"System"` (F6.10, F9.8), so "follow the
      OS by default" is now an explicit default value instead of an absent field.
    - The "no explicit choice" state and the "selection unchanged" rule from (b) are removed.
      OK always saves the combo's selection as `theme.active` (F9.13). (c) no longer applies:
      picking `System` again goes back to following the OS.
  - **Interpretation used** (details the decision did not name):
    - Deleting the selected custom theme moves the selection to `System` (F9.7). It always
      exists, it is the default, and unlike "the OS-matching built-in" (which only made sense
      under the old absent-field model) it does not lock in whatever the OS showed at the moment
      of the delete.
    - An unknown `theme.active` name also falls back to `System`, with no error (F9.8).
    - `New` on `System` duplicates the built-in that `System` currently shows (F9.4).
    - `System` is a reserved built-in name, so no custom theme can be called `system` in any
      case (F9.6).
- **Q40 - Custom settings folder missing at startup** (for example, a removable or network-mapped
  drive that is not connected). *Assumption:* defaults are used and an Error dialog explains it.
  The custom folder stays the settings folder, so the next OK tries to save there (F6.6). The
  alternative is to fall back to the default folder for this session.
