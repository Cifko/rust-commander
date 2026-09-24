# DESIGN - basic dual-panel file manager (Rust)

Source of truth for *what*: `SPEC.md`. This file is the source of truth for *how*.

## 1. Summary

We are building a small Windows desktop app in Rust. It is a dual-panel ("orthodox") file
manager modelled on the observed behavior of Total Commander, limited to five things:

1. Two side-by-side panels that list directories and files. You move the cursor with the arrow
   keys and switch the active panel with Tab.
2. Create a directory in the active panel's folder, after a confirmation dialog.
3. Copy the selected items to the other panel's folder, after a confirmation dialog. Progress is
   shown inside the app and does not block the UI.
4. Move the selected items to the other panel's folder, after a confirmation dialog.
5. Delete the selected items, after a confirmation dialog.

It works on local drives only.

**Non-goals (explicitly not built this pass):**
- Plugins, FTP/SFTP/FTPS, Samba/network shares, UNC paths (SPEC "Out of scope" / "Later").
- Menu bar, button bar, drive button bar, free-space display, command line, tabs, quick view,
  file viewer/editor, opening files with their associated application, rename-in-place,
  search, file-type filter ("Only files of this type"), NTFS-permission copy, verify-after-copy,
  "F2 Queue", "Tree" and "Options >>" buttons from the copy/move dialog.
- Attributes column (SPEC says no attributes).
- Calculating directory sizes when a directory is marked (observed in the reference, see
  Open question Q9).
- Column-header click sorting (see Q4). A single fixed sort order is used.
- Configuration file or persisted settings.
- Branding: the "Total Commander" name, its icons, and the "NOT REGISTERED" title must not be
  copied. The window title is our own (`Commander`).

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

Use the same version for `eframe`, `egui` and `egui_extras` (the latest release when T1 is done).
Background work uses `std::thread` and `std::sync::mpsc`, so no async runtime is needed.
Chunked copy and timestamp preservation use only `std` (`File::set_modified`, stable since
1.75). Drive enumeration probes `A:\` to `Z:\` with `std::path::Path::exists`, so no extra crate
is needed.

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
  open, only the dialog gets input (Enter = OK/Yes, Esc = Cancel).
- **Table layout:** `egui_extras::TableBuilder` with `Column::remainder()` for Name and
  `Column::exact(w)` for Ext/Size/Date. The widths are measured once from the font (F1.7). The
  scroll style must be **solid, not floating** (`ctx.style_mut(|s| s.spacing.scroll = ScrollStyle::solid())`)
  so the scrollbar takes layout width (F1.7). The table's row count is `entries.len()` (virtualised
  rows).
- **Colours:** cursor row = accent fill, marked text = red, and the active panel header uses the
  accent colour while the inactive one is muted. Use the egui theme and no custom assets.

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
