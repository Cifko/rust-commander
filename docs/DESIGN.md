# DESIGN - basic dual-panel file manager (Rust)

Source of truth for *what*: `SPEC.md`. This file is the source of truth for *how*.

## 1. Summary

We are building a small desktop app in Rust, made for Windows first. (**Changed by F23:** it must
also run on macOS and Linux, to the extent F23.12 describes, see Q81. **Decided by the user (Q81):** Windows first. This pass (T66-T72) is Windows-only, and the macOS and Linux work, F23.12 included, is a later pass, T73-T75.) It is a dual-panel
("orthodox") file manager modelled on the observed behavior of Total Commander, limited to
thirty-three things (items 6-9 were added in the second pass, see F6-F9, items 10-18 in the third
pass, see F10-F18, item 19 in the fourth pass, see F19, items 20-22 in the fifth pass, see
F20-F22, item 23 in the sixth pass, see F23, item 24 in the seventh pass, see F24, and item 25
plus the server share list of item 23 in the eighth pass, see F25 and F23.14, and item 26 in
the ninth pass, see F26, and in the tenth pass going up from a share root to its server's share
list, F23.15, from the user's feedback on item 23, and in the eleventh pass items 27 and 28, see
F27 and F28, and in the twelfth pass items 29 and 30, see F29 and F30, and in the thirteenth pass
items 31-33, see F31-F33):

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
9. Colour themes: three built-in themes (`Light`, `Dark` and, from F19, `Warm Paper`) plus user
   themes where every colour can be edited, all managed in Settings. One more built-in entry,
   `System`, follows the Windows light/dark setting live (it shows `Light` or `Dark`) and is the
   default. Picking `Light`, `Dark`, `Warm Paper` or a user theme fixes the colours, and picking
   `System` again goes back to following Windows (user decisions on Q33 and Q39).
10. Settings opens in its own OS window instead of a modal dialog. The main window stays fully
    usable while Settings is open.
11. Ctrl+PageUp goes to the parent directory. At the user's request (Q53), Ctrl+PageDown also
    opens the directory under the cursor, and Ctrl+\ goes to the drive root.
12. A one-line command line under the panels, where `cd <path>` changes the active panel's
    directory.
13. A theme change appears in one step: no painted frame mixes old and new colours.
14. The Settings window groups its settings on tabs: `General`, `Panels` and `Theme`.
15. The operations strip is always one line, and the number of queued jobs is shown there as a
    single number.
16. Clicking that number opens a separate, non-modal `Queue` window with the details of the
    running and queued operations.
17. Closing the app asks for confirmation. It always asks while an operation is running or
    queued. Otherwise it asks with a "Don't ask again" option.
18. A setting chooses between the drive combo box and one button per drive.
19. Refreshed built-in colours: new palettes for `Light` and `Dark`, and a third built-in theme,
    `Warm Paper`. Panels, dialogs, buttons and other controls get moderately rounded corners
    across the whole app. Every existing spacing, padding and gap stays exactly as it is.
20. Alt+F1 and Alt+F2 open a drive menu for the left and the right panel, in both drive-selector
    modes (combo box or buttons).
21. Any command line text other than a `cd` command runs in a terminal window. By default that
    is `cmd.exe` in the Windows default terminal. The terminal program is a setting.
22. F3 (view) and F4 (edit) open the file under the cursor in another program. By default that is
    the program Windows associates with the file type. The viewer and the editor are settings.

23. Samba (SMB) network shares open when their UNC path, such as `\\server\share\folder`, is
    typed in a panel's path header (which becomes editable on a click) or with `cd`, on Windows,
    macOS and Linux. A share then works like a local folder: listing, copy, move, delete, view and
    edit. If the share refuses access, the app asks for a user name and password, keeps them in
    memory for the rest of the session and never saves them.
    *(Q81: in this pass shares work on Windows only. On macOS and Linux a UNC path gives an
    error, see F23.12. macOS and Linux support is a later pass, T73-T75.)*
    Typing just `\\server` lists that server's shares as folders, and choosing one opens it
    (F23.14, eighth pass, Windows only). Discovering servers on the network is still not part
    of it. Backspace or Ctrl+PageUp at the root of a share goes up to that server's share list,
    with the cursor on the share just left (F23.15, tenth pass, the user's feedback).
24. Ctrl+D opens a bookmark popup over the active panel. It lists saved folder paths, local or
    UNC, and Enter or a click goes to one. Inside the popup, Insert adds the panel's current
    folder, Delete removes an entry, and Ctrl+Up/Ctrl+Down move an entry. The list is saved in the
    settings file after every change, so it persists across restarts. There is no Settings tab for
    it.
25. Files and folders in the panels show an icon in the Name column, before the name. On Windows
    it is the system's own icon for the file type (a folder icon for folders). The icon source is
    one replaceable component, so a later setting can offer another icon set; no such setting is
    built now. On macOS and Linux no icons are shown in this pass (F25).
26. Drives show their icon before their label, in the drive combo box and its list, on the
    drive buttons and in the Alt+F1/Alt+F2 drive menu. On Windows it is the icon Windows itself
    shows for that drive (hard disk, USB stick, DVD, network drive, or a drive's own custom
    icon). Each drive is looked up on its own background thread, so a slow or unreachable drive
    never holds anything up. On macOS and Linux there are no drive icons in this pass (F26).
27. Moving the mouse over a row of a panel's list no longer tints it. The cursor row, marked rows,
    the stripes and every other control's own highlight stay as they are (F27).
28. Ctrl+F3, Ctrl+F4, Ctrl+F5 and Ctrl+F6 sort the active panel by Name, Ext, Date or Size. The
    key of the column already in use reverses the order. Directories always come before files,
    and `[..]` stays first. Each panel keeps its own order for the session, and the sorted
    column's header shows a small up or down triangle (F28).
29. The command-line row, its prompt and its field together, is hidden while its text is empty
    and it does not have keyboard focus. Typing a character shows it at once, focused. While it
    is hidden, the panels take its space (F29).
30. The command line keeps a history of every command submitted with Enter, `cd` and terminal
    commands alike, saved in the settings file. Ctrl+Up or Ctrl+Down opens a popup above the
    field that lists the history, newest at the bottom. The arrows move the highlight, typing
    filters the list by substring, and Enter or a click puts the entry into the field without
    running it. From the panels, the same keys first show and focus the command line (F30).
31. The Alt+F1/Alt+F2 drive menu shows a drive's volume label after its letter (`C: Data`). A
    drive with no label shows `C:` as before. The drive combo box, its list and the drive buttons
    do not change. Each label is read on a background thread when the menu opens (F31).
32. In every dialog, Tab and Shift+Tab move the keyboard focus between the dialog's controls
    (its fields, its checkbox and its buttons), in the order they appear, wrapping at both ends.
    Enter on a focused button presses that button, so Tab to `No` and Enter means No (F32).
33. The main window's position, size and maximized state are saved when the app exits and
    restored at the next start, on the same monitor. If that monitor is no longer there, Windows
    places the window as on a first start (F33).

It works on local drives and, from F23, on Samba shares opened by their UNC path.

**Non-goals (explicitly not built this pass):**
- Plugins, FTP/SFTP/FTPS, Samba/network shares, UNC paths (SPEC "Out of scope" / "Later").
  *(Changed by F23: Samba shares opened by their UNC path are now in scope. Browsing the network,
  other network file systems and drive-letter mapping are still out, see "Non-goals added with
  F23".)*
- Menu bar (**changed by F6:** except the single `Settings` entry that F6 adds; there are
  no other menus and no Alt-letter menu mnemonics, see Q20), button bar, drive button bar
  (**changed by F18:** available as a setting), free-space display, command line (**changed by
  F12:** except a minimal command line that only understands `cd`; **changed by F21:** any other
  text is run in a terminal window), tabs, quick view, file viewer/editor (**changed by F22:** F3
  and F4 pass the file to another program; there is still no built-in viewer or editor),
  opening files with their associated application (**changed by F22:** through F3/F4 only; Enter
  on a file still does nothing), rename-in-place, search
  (meaning the find-files dialog; the in-panel quick search is F8), file-type filter ("Only files
  of this type"), NTFS-permission copy, verify-after-copy, "F2 Queue", "Tree" and "Options >>"
  buttons from the copy/move dialog.
- Attributes column (SPEC says no attributes).
- Calculating directory sizes when a directory is marked (observed in the reference, see
  Open question Q9).
- Column-header click sorting (see Q4). ~~A single fixed sort order is used.~~ *(Changed by F28:
  each panel can be sorted by Name, Ext, Date or Size with Ctrl+F3-Ctrl+F6. Clicking a header
  still does nothing, Q141.)*
- ~~Configuration file or persisted settings.~~ **Design change (F6):** SPEC item 6 now asks for
  settings, and items 8 and 9 say their choices live there, so a settings file is added (F6.5).
  Only the settings listed in F6-F9 are stored. Panel paths, window size and anything else are
  still not persisted (Q17 stands). *(F17 and F18 add two more settings, see F17.6 and F18.1.)*
  *(Changed by F33: the main window's position, size and maximized state are now saved, in
  `[window]`. Panel paths and everything else are still not persisted.)*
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

**Non-goals added with F10-F18:**
- Command-line commands other than `cd`: no running programs, no command history, no tab
  completion, no environment variables (`%USERPROFILE%`) and no `~` (Q47, Q48). *(Changed by
  F21: a command other than `cd` is now run in a terminal, and that terminal's shell does its own
  expansion. The app itself still has no history, no completion and no expansion.)* *(Changed by
  F30: the command line now keeps a saved history of submitted commands. There is still no
  completion and no expansion.)*
- Remembering the position or size of the Settings and Queue windows, or the last Settings tab,
  between runs (Q42, Q46).
- Keeping the Settings and Queue windows always on top (Q42).
- Reordering, pausing or prioritising queued jobs, running jobs in parallel, a history of
  finished jobs beyond the latest summary, and a menu entry for the Queue window (Q11 stands,
  Q50).
- The reference drive bar's extras: free space, volume label, and the `\` and `..` buttons next
  to the drive buttons (Q52).
  *(Changed by F31: the Alt+F1/Alt+F2 drive menu shows volume labels. The combo box, its list
  and the drive buttons still do not, and free space is still not shown anywhere.)*
- Ctrl navigation keys other than Ctrl+PageUp, Ctrl+PageDown and Ctrl+\ (Q53).
- A confirmation on Windows log-off or shutdown. F17 covers the window's close button, Alt+F4
  and Close from the taskbar (Q51).
- Theming the native title bars. Windows draws them (Q45).

**Non-goals added with F19:**
- Any change to spacing, padding, gaps, margins or sizes. Only corner shapes and colours change
  (F19.7, the user's explicit request).
- A per-theme or user-editable corner radius. The radii are two app-wide constants. They are not
  a theme role and not a setting, so the Theme tab and the settings file do not change (Q60).
- New colour roles. The 14 roles, plus the derived `on_accent` (5.5), stay as they are. The
  mockups' separate scrollbar colours are not adopted (Q64).
- Renaming the built-ins to "Soft Light"/"Refined Dark", or keeping the pre-F19 `Light`/`Dark`
  palettes as extra built-ins (Q62).
- Rounding the table rows (cursor row, stripes, hover tint), the column header, the panel
  divider, separators, or the full-width backgrounds of the menu bar, command-line bar and
  operations strip. Their controls are rounded instead (Q65). Native window corners and title
  bars are drawn by Windows (Q45).
- Other style changes from the mockups: shadows, fonts, an outline around the panels, and the
  lighter decorative violet (`#8B5CF6`) of the Warm Paper mockup.

**Non-goals added with F20-F22:**
- A built-in viewer or editor. F3/F4 only pass the file to another program (F22).
- Capturing or showing a command's output inside the app, command history, completion,
  Shift+Enter-style variants, and running a command without a terminal window (Q72). *(Changed
  by F30: command history now exists, see F30.)*
- Opening a terminal with no command (an "open a terminal here" key).
- Tracking, waiting for or closing programs the app started. F17 does not count them (F21.5,
  F22.5).
- Viewing or editing several marked files at once, and F3/F4 on directories (Q77).
- A viewer or editor per file type, the Windows "edit" verb (Q78), environment-variable expansion
  in the program settings, and a Browse button for them (Q76).
- Volume labels, free space or icons in the drive menu (Q52 still stands; *changed by F26: the
  drive menu now shows each drive's icon, Q124*), and the drive menu
  from the Settings or Queue window.
  *(Changed by F31: the drive menu now shows volume labels. Free space is still not shown.)*

**Non-goals added with F23:**
- Browsing the network: no list of servers, no list of domains or workgroups, no
  network-neighbourhood view (SPEC item 23). *(Changed in the eighth pass: the shares of one
  server the user names, `\\server` alone, are listed, F23.14. Discovering servers stays out.)*
- Saving credentials anywhere: not in the settings file, not in any other file, not in the
  Windows Credential Manager, the macOS keychain or a Linux keyring. No "remember password"
  option (F23.5, Q87).
- Mapping or unmapping drive letters, shares in the drive combo, drive buttons or drive menu, and
  a "disconnect" command (Q91).
- `smb://` URLs, NFS, WebDAV, AFP and other network file systems. FTP, SFTP and FTPS stay
  "Later".
- Showing the local mount folder of a share on macOS and Linux in the path header or the
  command-line prompt. A share is always shown by its UNC path there (F23.6, Q88).
- A key that cancels a connection that is still pending. A new navigation or the timeout ends it
  (F23.9, Q90).
- On macOS and Linux: running command-line commands in a terminal (F21), and any platform work
  beyond F23.12 (Q81).
- In this pass (Q81, decided by the user: Windows first): any share support on macOS and Linux.
  The F23.12 platform layer and the macOS and Linux backends are a later pass (T73-T75). Until
  then a UNC path there gives the F23.12 error. The other bullets in this list that name macOS
  or Linux describe that later pass.

**Non-goals added with F24:**
- Bookmark labels or custom names, separators, submenus, and per-entry hotkeys or number
  accelerators. An entry is shown as its path (Q102, Q98).
- A Settings tab, a separate dialog or a menu-bar entry for bookmarks. Everything happens inside
  the popup, which only Ctrl+D opens (the user's decision).
- Mouse controls for adding, removing and reordering: no buttons in the popup, no right-click
  menu and no drag-and-drop. The mouse can only go to an entry and close the popup (Q99).
- Opening a bookmark in the other panel, bookmarking files, and remembering the highlighted entry
  between openings.
- Removing or marking bookmarks whose folder no longer exists (Q100).
- Reading or writing the reference app's own hotlist (its configuration files stay a non-goal).

**Non-goals added with F25 (icons) and the share list (F23.14):**
- A setting or UI to choose the icon source, a bundled icon set, and icons on macOS and Linux
  (SPEC item 25: "does not need to be built now"; F25.9 names the extension point).
- Per-file icons (an `.exe`'s own icon, a shortcut's target icon, a picture's thumbnail),
  per-folder icons (`desktop.ini`), overlay icons (shortcut arrow, sync state) and dimmed icons
  for hidden items. Icons are looked up by file type only (Q116, Q118).
- Icons anywhere but the panel rows: not in the path header, the drive selector or menu, the
  bookmark popup, dialogs, Settings or the Queue window (Q52 still stands). *(Changed by F26:
  the drive combo, its list, the drive buttons and the drive menu now show drive icons. The
  other places listed still have none.)*
- In the share list: share comments or descriptions, hidden (`$`) shares, printers, and any
  file operation on the shares themselves (F23.14, Q110, Q111).

**Non-goals added with F26 (drive icons):**
- Volume labels, free space, and the reference's lowercase letters. Drive labels stay `C:`, `D:`
  (Q52 stands).
  *(Changed by F31: the drive menu shows volume labels, `C: Data`. The combo box, its list and
  the drive buttons still show `C:`.)*
- Icons for shares: a panel in a share shows `\\` in the combo with an empty icon slot (Q127).
- Following device or media changes as they happen. There are no shell change notifications and
  no `WM_DEVICECHANGE`. A drive's icon is asked again only when a fresh drive list no longer
  contains it and it later comes back (F26.5, Q126).
- A timeout or a stand-in icon for a drive whose lookup does not return. Its slot stays empty
  (Q125).
- Listing drives that `list_drives` does not list today, such as an empty DVD drive or an empty
  card-reader slot (Q128).
- Drive icons on macOS and Linux, and a setting for drive icons (F26.9).

**Non-goals added with F23.15 (going up to the share list):**
- Anything above a server's share list: no list of servers, domains or workgroups (unchanged,
  F23.14). Backspace and Ctrl+PageUp in a share list still do nothing.
- A `[..]` row at a share root, and `cd ..` or the path field's `..` leaving a share root
  (Q130, Q131).
- Going up from the root of a drive letter mapped to a share (`Z:\`). It is a drive root
  (F11.2, F23.11).

**Non-goals added with F27 (no row hover highlight) and F28 (sorting):**
- Any other hover effect on panel rows: no outline, no text colour change, no changed mouse
  pointer. Hover feedback on other controls stays (F27.4).
- Sorting by clicking a column header, and any sort menu or Settings entry (Q141).
- Saving the sort order. It is not in the settings file, and every start is Name ascending
  (Q135).
- Other sort keys: attributes, creation time, "unsorted", natural (number-aware) name order, and
  sorting directories by their content size, which is not computed (Q9).
- A remembered direction per column (Q136), and a setting for the default order.
- The reference's arrow in front of the title and its highlighted header cell (Q138).

**Non-goals added with F29 (hidden command line) and F30 (command history):**
- A click target, a key or a menu entry that focuses the hidden, empty command line, other than
  typing (F12.2) and Ctrl+Up/Ctrl+Down (F30.3) (Q145).
- A thin placeholder strip, an animation or a setting for hiding the row (Q144).
- Changing the history by hand inside the app: no removing, reordering, pinning or clearing of
  entries, in the popup or in Settings, and no Settings tab or setting for the history (no on/off
  switch and no size setting). Editing `[command_history]` in the settings file is the only way
  (Q155).
- A shell-style preview of entries in the field while stepping, and a stash of the typed text
  to step back to (Q147).
- Running an entry straight from the popup (the user's decision).
- Reverse incremental search (Ctrl+R), fuzzy or regex filtering, and the F8 match modes in the
  history filter (Q152).
- Per-panel or per-folder history, and storing timestamps, exit codes or the folder a command
  ran in.
- Keeping commands out of the history (for example, ones that start with a space) or hiding
  secrets in them (Q155).
- Importing or exporting history, including the reference app's or a shell's.
- History, or a history popup, in the path field (F23.2) or in dialog fields.

**Non-goals added with F31 (volume labels), F32 (dialog focus) and F33 (window geometry):**
- Volume labels anywhere but the drive menu: not in the closed combo box, its list, the drive
  buttons, the path header or the status line (SPEC item 31).
- Changing a volume label, free space, file-system names, Explorer's display names
  (`Local Disk (C:)`) and the share name of a mapped network drive (Q157, Q159).
- Volume labels on macOS and Linux.
- A Tab order other than the dialog's own on-screen order, access keys (Alt plus an underlined
  letter) on dialog buttons, and Tab inside the drive menu, the bookmark popup, the history popup
  or the operations strip's conflict prompt (Q160).
- Remembering the Settings and Queue windows' position or size (Q42 and Q46 stand), the panel
  split, column widths, fullscreen, or starting minimized.
- A setting that turns the window saving off, saving the geometry while the app runs, and
  per-monitor-ID bookkeeping or one geometry per monitor arrangement (Q166).
- Window geometry on macOS and Linux in this pass.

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
  except that you must be able to reach other local drives (see Q7). *(F18 adds optional drive
  buttons, see 2.17.)*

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
  *(Exception, T58/F1.6: below a narrow panel-width threshold, once Name is already at its own
  floor, Date also shrinks and its text is cut off with an ellipsis instead of staying fixed at
  its full width - see F1.6/F1.7 for the exact condition.)*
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

### 2.11 Settings window and tabs (F10, F14). Source: SPEC.md only

- SPEC item 10: "Settings should become a new window, not an inner window, it should not be a
  modal window, so user can still interact with the app while having the settings window open".
  SPEC item 14: "settings should have tabs, the settings should be group, e.g. theme is one of
  the tabs, I will leave the splitting up to you".
- **No artifact** shows the reference's configuration dialog. (In the reference it is a modal
  dialog with a tree of pages. SPEC explicitly asks for a different, non-modal model, so nothing
  of the reference's layout is copied.)
- Inputs and outputs are unchanged from F6: the same draft, OK/Cancel and file behaviour. What
  changes is *where* it is shown (its own OS window), that the main window keeps working
  meanwhile, and that the controls are grouped on tabs.
- The tab breakdown is our own choice, confirmed by the user (Q46): `General` (settings file,
  exit confirmation), `Panels` (drive selector, quick search) and `Theme`.
- "Not an inner window" rules out an `egui::Window` floating inside the main window. The
  technical route (native egui viewports, as ordinary top-level windows) is in section 3 and
  Q42.
- New edge cases that the modal design did not have: opening Settings again while it is open,
  closing it with the window's own close button, errors that need a dialog after the window has
  closed while the main window is busy with another dialog, and the app closing while Settings
  is open. These are covered by F10.3-F10.8, as decided with the user (Q42-Q44).

### 2.12 Ctrl+PageUp, Ctrl+PageDown and Ctrl+\ (F11). Source: SPEC.md, plus the user's answer to Q53

- SPEC item 11: "ctrl+page up should go to the parent directory". This matches the existing
  Backspace/`[..]` behaviour (F1.10), so F11 reuses it, including where the cursor lands.
- Not documented, and decided as for Backspace: nothing happens at a drive root.
- Ctrl+PageDown and Ctrl+\ are not in SPEC. The user asked for them when answering Q53:
  Ctrl+PageDown does what Enter does on the cursor row (F1.10), and Ctrl+\ goes to the active
  panel's drive root, the same as `cd \` (F12.6). Both are conventional for this type of
  software. No artifact shows the reference's behaviour for either key.

### 2.13 `cd` command (F12). Source: SPEC.md only

- SPEC item 12: "use should be able to type "cd <path>" command to change the directory of the
  active panel".
- The reference app has a command line under the panels, but **f1-screenshot.png does not show
  one** (it is hidden in the captured configuration). So there is no artifact for its look,
  focus rules or `cd` semantics.
- Our design: a one-line command line under the panels. As is conventional for this type of
  software, plain typing goes into it while Alt+typing stays the quick search (F8). The `cd`
  rules follow cmd.exe, except that there is no per-drive current directory. All of this is our
  own design, confirmed by the user (Q47, Q48).
- The first-pass non-goals listed "command line". F12 adds a minimal one (section 1).

### 2.14 Atomic theme switching (F13). Source: SPEC.md, plus our own T29 code and egui 0.36.2's documented behaviour

- SPEC item 13: "switching the theme should change it at once, currently the app changes the
  colors one by one which is seen by the user and it looks unprofessional".
- This is a defect in our own implementation, not a reference behaviour. The diagnosis below
  comes from reading our code (`ui/mod.rs`, T29) and the pinned egui 0.36.2 API docs and source
  for our dependency. It does not come from the reference binary.
  - `egui::Context::run_ui` creates the pass's root `Ui` from the current global style, and only
    then calls `eframe::App::ui`. A style change made inside `App::ui` (T29's
    `palette::apply_theme` in `apply_frame_theme`) only affects `Ui`s built later. In practice
    that is the next pass.
  - So on the frame of a change, everything painted from the `Palette` built this frame already
    has the new colours: list background, stripes, cursor row, marked and cursor text, path
    headers, error text. Everything egui paints from the style still has the old colours: panel
    and window fill, buttons, text fields, labels, separators, scrollbars. T29 then requests a
    repaint, so the next frame is fully new. The user sees one frame with mixed colours.
  - For a live-preview change in Settings, the change happens while the dialog is being built,
    after the `Palette` was made. That frame shows only the edited widget changed. The next frame
    shows the `Palette` parts changed. The frame after that is fully new. That is up to two mixed
    frames, which matches "one by one".
- The fix uses egui 0.36.2's `Context::request_discard(reason)`. It throws away the visual output
  of the current pass and runs the pass again at once, before anything is painted, up to
  `Options::max_passes` (default 2). Input events are handed only to the first pass, so commands
  never run twice. The design is in 5.4 "Theme sync (F13)".
- "Atomic" is defined in F13.1 as "no painted frame mixes old and new colours". The user
  accepted this definition, and that the native title bars are not themed (Q45).

### 2.15 One-line operations strip and Queue window (F15, F16). Source: SPEC.md only

- SPEC item 15: "copying should be single line, the queue size should be single number in that
  line as well. Now it's add a line for each queued item with 30 items I don't see anything
  anymore". This describes our own T15 strip (F3.6 lists each queued job as
  `Queued: Copy N item(s)`, and F3.10's error list expands inside the strip).
- SPEC item 16: "when user clicks on the queue, there should be a new window (again non-modal)
  where the user can see the details of the queue".
- The reference's background-transfer queue window is **not captured**, and the copy dialog's
  "F2 Queue" button is out of scope (2.3). So the strip layout, what the number counts, the
  content of the Queue window and its actions are our own design, confirmed by the user (Q49,
  Q50).
- The Queue window uses the same native-window mechanism as Settings (F10, section 3).

### 2.16 Close confirmation (F17). Source: SPEC.md only

- SPEC item 17: "when closing application with running task, always ask the user, when no running
  task ask the user and add a possibility not to ask again (only applies when no tasks is
  running)".
- No artifact. The wording, whether queued or conflict-paused jobs count as "running", which
  button Enter picks, where "don't ask again" is stored, and how the user can turn the question
  back on are our own design, decided with the user (Q51). Queued and conflict-paused jobs count
  as running, and while an operation is in progress Enter picks No. The preference is stored as
  a normal setting (F17.6), so the user can undo it in Settings.
- Closing with a running job cancels it the normal way (F3.9). `JobQueue`'s existing `Drop`
  already cancels every job and waits for the worker, so a partly written file is removed.

### 2.17 Drive buttons (F18). Source: SPEC.md, and the drive bar in f1-screenshot.png

- SPEC item 18: "currently drive is combobox, user should be able to change it in the settings to
  have buttons instead of combobox. single button for each drive".
- Observed in f1: above each panel the reference shows a row of small drive buttons (an icon plus
  a lowercase letter: `c d e f g h`). The current drive (`d`) is drawn pressed/highlighted. The
  row continues with `\` and `..` buttons, the volume label `[Data]` and the free space.
- We keep the idea (one button per drive in each panel, current drive highlighted), but not the
  look (lowercase; icons were left out too until F26, see 2.26) and not the extras (`\`, `..`,
  label, free space). Labels are `C:`,
  `D:` (Q52).
- Not observed: what happens with many drives in a narrow panel, and when the list is refreshed
  (for example after plugging in a USB drive). Both are our own design, confirmed by the user
  (F18.4, F18.5, Q52).

### 2.18 Refreshed themes and rounded corners (F19). Source: SPEC item 19 and user-approved mockups (not in `reference/`)

- SPEC item 19 comes from a visual-direction review. A previous session made three HTML mockups
  (sketches only, no code), and the user approved a combination of them. **The mockups are not
  in `reference/` or anywhere else in the repository.** Every value taken from them is recorded
  in F19.1, which is now the only record of them. Nothing here comes from the reference app, so
  there is no branding concern.
- The mockups were sketches mapped loosely onto this app's roles, not an export of them. They
  give eleven colours per theme, mapped like this:

  | Mockup colour | Role |
  |---|---|
  | Window/canvas background | `background` |
  | Panel background | `list_background` (the file table area, which is the panel's visible surface) |
  | Panel border | `border` |
  | Default text / muted text | `text` / `muted_text` |
  | Accent (links, active elements, selected drive/tab fill) | `accent` |
  | Selected row background / text | `cursor_background` / `cursor_text` |
  | Marked/error text | `marked_text`, and `error_text` (Q63) |
  | Scrollbar track / thumb | Not used: T48's rule stays (Q64) |

  The other roles (`active_header`, `list_stripe`, `widget_background`, `dialog_background`,
  and Warm Paper's `error_text`) are derived using the same relationships as the pre-F19 `Light`
  and `Dark` palettes (F19.4, Q63).
- What the user approved:
  - `Light` gets the "Soft Light" colours and `Dark` gets the "Refined Dark" colours;
  - `System` still picks between those two;
  - a third built-in theme, "Warm Paper", can be selected the same way as `Light` and `Dark`.
  For Warm Paper's accent the user chose the deep violet `#6D28D9`, because it contrasts well
  with light label text. The mockup's lighter `#8B5CF6` was only decoration and is not used.
- Rounded corners: one moderate radius for large surfaces and one for controls, the same in
  every theme. The user explicitly likes the current spacing, so the mockups' wider gaps and
  larger padding are **not** adopted. Existing elements only get rounded corners.
- What "rounded" can mean in this app:
  - The visible panel surface is the file table area, painted in `list_background` on the
    `background` canvas (5.2), so that area is what gets rounded.
  - The menu bar, command-line bar and operations strip are full-width egui panels, filled with
    the canvas colour and touching the window edges. They have no visible edge of their own, so
    their controls (field, buttons, progress bar) are rounded instead (Q65).

### 2.19 Alt+F1 / Alt+F2 drive menu (F20). Source: SPEC item 20, and the drive bar in f1-screenshot.png

- SPEC item 20: "Alt+F1 and Alt+F2 open the drive selector for the left and right panel
  respectively, same as the original app (works whether drives are shown as a combobox or as
  buttons, F18)."
- **No artifact shows the reference's Alt+F1/Alt+F2 menu**, and there is still no `notes.md`.
  f1-screenshot.png only shows the drive bar (2.17). "Same as the original app" is the user's
  stated wish. What is conventional for this type of software, and what F20 builds:
  - Alt+F1 and Alt+F2 drop down a list of drives at the left or right panel's drive selector,
    whichever panel is active;
  - the arrows move in the list, Enter chooses a drive, the drive letter chooses it directly,
    and Esc closes the list.
  These details (when the panel becomes active, what choosing the current drive does, and what
  a second Alt+F1 does) are assumptions (Q70).
- Not copied from the reference: drive icons, volume labels and free space in the list (Q52
  still stands).
  *(Changed by F31: the menu now shows volume labels, 2.31. Drive icons came with F26. Free
  space is still not shown.)*
- Q2 left out "Alt+F1/F2 drive menu". F20 reverses that.
- **Found in the code (commit f26c72a):** `handle_panel_keyboard` arms a quick search on **every**
  Alt+key press except Alt+Space while no search is open, and consumes that key event (5.2
  "Keyboard (F6-F8)"). F1 and F2 produce no character, so `alt_fallback_char` returns `None`. So
  today Alt+F1 and Alt+F2 are swallowed and do nothing. Their meaning does not collide with F8:
  F8.1 already says that Alt with a key that produces no character starts nothing. F20 only has
  to stop arming them, which is done by checking `map_key` first (5.8 "Keyboard (F20-F22)",
  Q71).

### 2.20 Running commands in a terminal (F21). Source: SPEC item 21 only

- SPEC item 21: "typing any command in the command line and pressing Enter runs it in the default
  terminal (the system's default terminal by default; the terminal program can be changed in
  settings). The `cd <path>` command (F12) keeps working as it does now and is not sent to the
  terminal."
- No artifact. The reference's command line is not in any screenshot (2.13). How the reference
  runs a command is not documented, so the mechanism is our own design:
  - "runs it in the default terminal" is read as: open a terminal window that runs the command
    and shows its output. The app does not capture the output (Q72);
  - "the system's default terminal" is given a concrete meaning in Q73.
- This changes F12.5: the `Unknown command` error goes away, because every non-`cd` text now has
  a meaning. What counts as a `cd` command is F12.5's existing parse rule (Q75).
- **Found in the code:** `cmdline::parse` returns the `Unknown command` error for any non-`cd`
  text, and `AppState::run_command_line` shows it. Nothing in `src/` starts other programs. The
  binary has no `windows_subsystem` attribute, so it is a console-subsystem program with a
  console of its own. That matters for how a terminal can be started (Q74).

### 2.21 View (F3) and edit (F4) (F22). Source: SPEC item 22 only

- SPEC item 22: "F3 views and F4 edits the file under the cursor (or the selected file) by
  opening it in the default application for its file type (the Windows file association by
  default). The viewer and editor programs can be changed in settings."
- **F3 and F4 are new.** No feature, task or code handles them today:
  - `ui/keys.rs::map_key` maps F5-F8 only;
  - `Command` has no view/edit variant;
  - Q2's key list does not include them;
  - section 1 listed "file viewer/editor, opening files with their associated application" as
    non-goals, and Q15 kept Enter on a file a no-op for the same reason.
- **Reference behaviour:** in the original app, F3 is View and F4 is Edit, both for the file
  under the cursor. View uses the app's built-in viewer, and Edit uses an external editor
  (Notepad unless configured). The key assignment and the view-versus-edit meaning are the
  reference behaviour that F22 keeps. SPEC changes which program is used: the file association
  by default, or a program set in Settings. No built-in viewer is built.
- Not documented, so assumed:
  - which file "(or the selected file)" means when items are marked (Q77);
  - whether F4's default differs from F3's (Q78);
  - what happens with files whose association would run them, such as `.exe` (Q79).
- No artifact for the settings either. Where they go and their shape are our own design (Q76).

### 2.22 Samba shares by UNC path (F23). Source: SPEC item 23 and the user's answers only

- SPEC item 23: "Samba (SMB) network shares can be opened by typing a UNC path such as
  `\\server\share\folder` in a panel's path (or with `cd` in the command line), on Windows, macOS
  and Linux. Once open, a share is handled like a local folder (listing, copy, move, delete, view
  and edit). If the share refuses access, the app asks for a username and password for that
  server; the credentials are used for the session only and are not saved. Browsing the network
  to find servers is not part of this item." SPEC "Out of scope" now reads "Local drives and Samba
  (SMB) shares only (item 23)".
- Settled by the user: shares are reached by typing a UNC path; on refusal the app asks for a user
  name and password; Windows, macOS and Linux are all supported.
- **Later decided by the user (Q81): Windows first.** This pass (T66-T72) supports shares on
  Windows only. macOS and Linux are a later pass (T73-T75). The macOS and Linux analysis below
  is kept for that pass and is marked as such.
- **No artifact.** `reference/` is unchanged (the five F1-F5 screenshots) and there is still no
  `notes.md`. Nothing shows how the reference app handles network paths, asks for credentials or
  lets the user edit a panel's path. Everything below is our own design, marked with the open
  question that records it (Q80-Q95).
- **Found in the code (commit c83a87f), on Windows:**
  - `cmdline::resolve_cd_target` rejects any text that starts with `\\` with
    `Network paths are not supported.` (F12.6). That is the only thing that stops `cd` today.
  - The path header is a plain label (`panel_view::path_header`). It cannot be typed into, so
    "typing a UNC path in a panel's path" needs an editable header (F23.2, Q85).
  - Rust's `std` handles UNC paths on Windows: `fs::read_dir`, `fs::metadata` and `File` work on
    `\\srv\share\x`. `Path::parent()` of `\\srv\share\` is `None`, so `fs::is_root` (F1.3),
    `PanelState::go_up` and `go_root` already treat a share root as a root.
    `resolve_cd_target`'s relative branch anchors at `\\srv\share\` (`ancestors().last()`), and
    `panel_view::drive_root` already has a unit test saying a UNC path's root is its share root.
    `app::drive_letter` returns `None` for it.
  - **Every directory read runs on the UI thread:** `PanelState::open`, `enter`, `go_up`,
    `go_root`, `change_dir` and `refresh`, the `metadata` check in `run_command_line`, and the
    F1.16 refresh of both panels after each job. An unreachable server makes such a call wait for
    the OS's network timeout, which is tens of seconds on Windows, and the window freezes for
    that long. F23.9 moves network reads to a background thread.
  - Copy, move and delete already run on the `JobQueue` worker and use plain `std::fs`.
    `ops::mv`'s `MoveFileExW` wrapper already builds the `\\?\UNC\` long-path form. A rename
    between a local drive and a share, or between two shares, fails with
    `ERROR_NOT_SAME_DEVICE` (17), which the move falls back from to copy and remove (F4.4). A
    rename inside one share is done by the server (F4.3).
  - Two places assume local disks:
    - `ops::copy::same_file` compares the volume serial number and the file index from
      `GetFileInformationByHandle`. Some SMB servers report file index 0 for every file. Two
      different files on one share would then look like the same file, and a copy between them
      would be refused. 5.9 treats a zero index as unknown (Q94);
    - `ops::mv::is_cross_device_error` only knows Windows' code 17. On macOS and Linux a rename
      from a local folder into a mounted share fails with `EXDEV` (18), which must also fall back
      to copy and remove (Q94).
  - Delete goes through the `trash` crate to the Recycle Bin (F5.3). A network folder has no
    Recycle Bin on Windows, and what the crate does on a share, or on an smbfs or GVfs mount, is
    neither documented here nor the same on every OS. F23.7 deletes permanently instead (Q89).
  - `cmd.exe` cannot use a UNC folder as its current directory: it says so and falls back to the
    Windows folder. F22's launches pass the file's full path, so opening a file still works. F21's
    terminal starts in the wrong folder (Q93).
- **The app is Windows-only by design** (section 1; section 3 says "the app is Windows-only"):
  - the settings folder comes from `APPDATA`;
  - drives are found by probing `A:\` to `Z:\`;
  - F12.6 turns every `/` into `\`, so a native macOS or Linux path cannot be resolved;
  - F21 and F22 start programs through `cmd.exe`, and elsewhere `launch_system` returns
    `Launching programs is only supported on Windows.`;
  - `transfer_prefill` appends `\`.
  The crate compiles elsewhere (there are `cfg(not(windows))` stubs), but `cd` and F3/F4 do not
  work there. SPEC item 23 asks for macOS and Linux, so F23.12 adds the smallest platform layer
  that item 23's flows need (Q81).
  **For the later pass (Q81):** F23.12 and T73 are not built in this pass. For now the app stays
  Windows-only by design, and the `cfg(not(windows))` stubs stay as they are. In this pass a UNC
  path on macOS or Linux only gives the F23.12 error.
- **macOS and Linux have no UNC paths (for the later pass, Q81; T74, T75).** A share must be mounted by the OS or reached through an
  SMB client library. The options and the recommendation (mount through tools the OS already
  has: `mount_smbfs` on macOS, GVfs's `gio` on Linux) are in section 3 and Q82.
- Not copied from the reference: nothing. The credentials dialog's wording and layout are our own.

### 2.23 Ctrl+D bookmark popup (F24). Source: SPEC item 24 and the user's answers only

- SPEC item 24: "Ctrl+D opens a bookmark popup for the active panel, similar to the Alt+F1/F2
  drive menu. It lists saved paths (local or network/UNC) and lets the user jump to one (Enter or
  a click), add the active panel's current path, remove an entry, and reorder the list - all from
  inside the popup itself, with no separate settings tab needed. Bookmarks are saved and persist
  across restarts."
- Settled by the user: Ctrl+D opens a popup (it does not add silently); the popup itself adds,
  removes and reorders, with no Settings tab; bookmarks are saved and persist across restarts.
- **No artifact.** `reference/` is unchanged (the five F1-F5 screenshots) and there is still no
  `notes.md`. Nothing shows the reference app's Ctrl+D list. What is conventional for this type of
  software: Ctrl+D drops down a "directory hotlist" menu at the active panel. Its entries have
  user-given names, and it is managed in a separate configuration dialog. SPEC deliberately
  differs: entries are managed inside the popup, and no separate dialog exists. Not copied: the
  names, separators, submenus, accelerators, the configuration dialog and the reference's hotlist
  storage (Q102, Q103).
- Everything below is our own design, marked with the open question that records it (Q96-Q107).
- **Found in the code (commit 646e43d):**
  - **Ctrl+D has no meaning today.** `ui/keys.rs::map_key`'s Ctrl-only branch maps Comma,
    PageUp, PageDown and Backslash. `map_command_line_key` maps the same four. `map_drive_menu_key`
    maps no Ctrl key. No test asserts anything about Ctrl+D. So F24 takes a free key (Q96).
  - Neighbouring keys keep their meaning: Alt+D still arms a quick search for `d` (F8.1), and a
    plain `d` still starts the command line (F12.2). Ctrl+Alt+D (AltGr on Slovak and Czech
    layouts) is not Ctrl-only, so it stays unmapped (F11.4 pattern).
  - Everything a jump needs already exists: `AppState::open_typed_path` (T68, done) handles local
    paths with F12.8's checks and UNC paths with F23's connect, credentials and session reuse.
    `AppState::display_path` (T67, done) gives a share folder's UNC text.
  - **A Settings OK would undo popup changes.** `confirm_settings` replaces `self.settings` with
    the draft, which was cloned when the Settings window opened. A bookmark added in the popup
    while the window is open would be lost on OK. 5.10 "Settings OK" keeps the live list.
  - F17.6's "Don't ask again" already saves `self.settings` from outside the Settings window. So
    saving from somewhere other than Settings OK has a precedent (5.4 "Close handling" step 3).
- **Reused from F20 (the drive menu), unchanged in meaning:**
  - an `egui::Area` with `Order::Foreground` and `Frame::popup`, so it is an overlay and nothing
    moves (F19.7), with the container radius;
  - the highlighted entry drawn as a combo-style list item, `set_list_selection` (5.7);
  - a list in a `ScrollArea` whose height is capped by the room below the anchor, with the
    highlighted entry kept in view;
  - Up/Down/Home/End with no wrap-around, Enter chooses, Esc closes, and the opening key closes
    it again;
  - while open, it takes every key and every typed character, so nothing reaches the panels, the
    quick search or the command line. Egui focus is not touched, so a focused command line keeps
    its focus and text;
  - opening ends a Shift sweep and closes a quick search; any other command closes it first (the
    dispatch-order rule); it is ignored while a modal dialog is open; a dialog opening, or a click
    outside it, closes it; `Popup::close_all` on the frame it opens.
- **Different from F20:**
  - **Anchor.** There is no bookmarks button to hang it from. It opens over the active panel's
    file table: its top-left corner is the table area's top-left corner, directly below the path
    header, and it is as wide as the table area (Q97).
  - **One key, active panel only.** Ctrl+D always opens it for the active panel. There is no
    left/right key pair, so there is no "move to the other panel" case.
  - **It opens even when the list is empty.** The drive menu does not open with no drives, but an
    empty bookmark list must open, because adding happens inside it.
  - **It edits a stored list.** Insert, Delete and Ctrl+Up/Ctrl+Down change the list, and every
    change is saved to the settings file at once. A save failure is shown inside the popup, not
    as an Error dialog, because a dialog would close the popup in the middle of editing (Q104).
  - **Entries are paths, not drive letters.** There is no letter-to-choose key. Long paths are
    elided at the front (the T44 helper), with the full path as a tooltip.
  - **A hint line** lists the keys, because the editing keys are otherwise invisible.
  - **Choosing is `cd`.** The jump goes through `open_typed_path`, so a bookmarked share connects
    in the background and may ask for credentials (F23), and a missing folder gives F12.8's error.
  - **Interplay of the two popups.** At most one of them is open. Each popup's own key closes it,
    and the other popup's key does nothing while one is open (Q106).

### 2.24 A server's share list (F23.14). Source: SPEC item 23's new sentence and the user's request only

- SPEC item 23 gained: "Typing just `\\server` (a known server, no share name) lists that
  server's available shares, shown like folders, so the user can pick one. Browsing the network
  to discover what servers exist is not part of this item - only listing the shares of a server
  the user already named." The quote in 2.22 predates this sentence.
- This reverses F23.1's old rule, which rejected `\\srv` with "Browsing a server's shares is not
  supported." (T66-T72 built that rule; T79-T82 change it.)
- **No artifact.** `reference/` is unchanged and still has no `notes.md`. Nothing shows how the
  reference lists a server's shares. Everything in F23.14 is our own design, recorded in
  Q108-Q114.
- Settled by the user (in the request for this design):
  - Windows only in this pass (the Q81 pattern);
  - the shares are enumerated with `WNetOpenEnumW`/`WNetEnumResourceW` (`RESOURCE_GLOBALNET`,
    `RESOURCETYPE_DISK`) on a container resource for the one named server, not a network-wide
    scope;
  - the shares are shown like folders.
- **Found in the code (commit 9f73ad4):**
  - `net::parse_unc` rejects `\\srv` and `\\srv\` with `SHARE_MISSING`. `open_typed_path`
    shows that text as an Error dialog, and `map_transfer_target` (the Copy/Move target field)
    shows the same text inside its dialog;
  - a panel is always a `path` plus `entries`. `floor` makes `plan_up` and `plan_root` return
    `None`. `ui/panel_view.rs` already shows `\\` in the drive combo and highlights no drive
    whenever `floor` is `Some` (`in_share`);
  - `PanelState::plan_enter` on a directory row joins the name onto `path`. For a share list
    that would read `\\srv\share` without F23.3's connect and F23.5's credentials, so Enter has
    to go through the typed-UNC code instead (5.11);
  - the share list cannot rely on `Path::parent()` of `\\srv`: `std` only treats `\\server\share`
    as a UNC prefix, so `\\srv` is not a root to it. The share list relies on `floor` instead;
  - `NetBackend` has only `connect` and `disconnect`. The test files that define a fake backend
    implement just those two, so a new method gets a default body (5.11) to keep them compiling;
  - `launch.rs` starts every program with `current_dir(<panel folder>)`. `\\srv` is not a
    folder, so the start would fail there; F21 needs another working folder (F23.14).
- Not copied from the reference: nothing; the wording is our own.

### 2.25 File icons (F25). Source: f1-screenshot.png and SPEC item 25

- SPEC item 25: "Files and folders in the panel listing show an icon in the Name column, using
  the OS's own icons (matching the system's real file-type associations, e.g. a folder icon, the
  app icon registered for `.mp4`, etc.), on Windows for this pass. The design should leave room
  for a later settings option to choose a different icon source (e.g. a bundled icon set) instead
  of today's OS-native icons, but that choice does not need to be built now."
- Observed in `reference/f1-screenshot.png` (2.1 already noted the `[..]` "up" icon and the
  dimmed `.git` icon):
  - every row has a small icon, about one text line high, at the very left of the Name column,
    then a small gap, then the name text (`[..]`, `[.claude]`, `CLAUDE`). The rows are no
    taller than text-only rows, and the Ext, Size and Date columns are unaffected;
  - directories show a yellow folder icon, and the two `.md` files show a document icon (the
    type's icon). `[..]` shows the reference's own "up" icon, and the hidden `[.git]` shows a
    dimmed folder icon;
  - the cursor row (`SPEC`) draws its icon unchanged on the cursor fill.
- Not copied: the reference's own `[..]` "up" icon and its other bundled artwork (branding rule,
  section 1). Windows' own icons are used instead (F25.2). The dimming of hidden items is not
  adopted in this pass (Q118).
- No artifact shows icons for network files, unknown types or files with no extension. F25.2 and
  F25.3 are our own design (Q115-Q122).
- **Found in the code (commit 9f73ad4):**
  - the Name cell is one `cell_label` in a `left_to_right(Align::Center)` cell layout, in a
    `Column::remainder().clip(true)` column. The row height is the body text height plus
    `ROW_PADDING` (4 px), about 20 px with the default font;
  - `AppState` is egui-free and holds the other OS seams (`launcher`, `net_backend`,
    `trasher_factory`). Each has a refusing default, and only `main.rs` installs the real one.
    Textures are egui objects, so the icon *cache* belongs to the UI layer (`CommanderApp`). The
    icon *provider* is egui-free (5.12);
  - the crate uses no `windows-sys`. Every Win32 call goes through a small local
    `extern "system"` block (`ops/copy.rs`, `ops/mv.rs`, `net/windows.rs`; decided in Q83).

### 2.26 Drive icons (F26). Source: f1-screenshot.png's drive bar and SPEC item 26

- SPEC item 26: "Drives also show their OS icon (e.g. a hard disk icon, a removable/USB icon, a
  CD/DVD icon, a network-drive icon - whatever Windows itself gives that drive), both in the
  drive combo box and in drive-buttons mode (item 18), on Windows for this pass."
- Observed in `reference/f1-screenshot.png`, in the drive bar above each panel (2.17):
  - each drive button is a small icon followed by a lowercase letter. The row is no taller than
    a text line;
  - the icons belong to each drive, not to a type. `c` (the system drive) has a different icon
    from the plain hard-disk icons of `d`, `e` and `f`. `g` shows a cloud-storage app's icon, and
    `h` shows another custom icon. That is what Explorer shows for those drives. So Windows' icon
    for each actual drive root is wanted, not one generic icon per drive type (F26.2, Q125);
  - the current drive (`d`) is drawn pressed, with its icon unchanged on the highlight.
- Not documented by any artifact:
  - the combo box with icons (the reference has no combo in f1);
  - removable, optical, network and empty drives;
  - what happens when a drive is slow or unreachable.
  What Windows is expected to give is listed here. T93's manual check records what it actually
  gives:
  - a fixed disk: the hard-disk icon. The system drive gets Windows' system-drive variant;
  - a USB stick or other removable disk: the removable-drive icon, or the medium's own icon if
    it provides one;
  - an optical drive with a disc in it: a CD/DVD icon, possibly specific to the disc;
  - a mapped network drive: the network-drive icon;
  - a virtual or cloud drive (`subst`, VHD, cloud sync apps like `g` in f1): the icon its
    software registers;
  - an empty optical drive, an empty card-reader slot and a disconnected network drive: not
    listed at all, because `list_drives` keeps only roots where `Path::exists` succeeds (see
    below). So they are never looked up (Q128).
- Not copied: the reference's lowercase letters, its own artwork and its extras (Q52 stands).
  Every icon comes from Windows at run time, never from the reference binary.
- **Found in the code and in egui 0.36.2 (commit 6a915b0):**
  - `fs::list_drives` probes `A:\`-`Z:\` with `Path::exists`. A drive that is not ready (no
    disc, no card) or a mapped drive whose server is gone fails that probe, so it is not listed.
    A drive can still go offline *after* it was listed;
  - the drive buttons (`drive_buttons_row`), the combo list items and the drive-menu entries
    (`drive_menu_popup`) are all `ui.selectable_label`. In 0.36.2 that is
    `Button::selectable(selected, impl IntoAtoms)`. So an icon can be added as an atom:
    `egui::Atom::custom(id, size)` reserves a fixed-size empty space whose rect comes back from
    `Button::atom_ui(ui)` through `AtomLayoutResponse::rect(id)`. The default gap between atoms
    is `spacing.icon_spacing` (4 points);
  - the closed combo is `egui::ComboBox::selected_text(impl Into<WidgetText>)`. It takes text
    only, not an image or atoms. A `WidgetText::LayoutJob` whose one section has a
    `leading_space` leaves an empty gap before the text. Text in `Color32::PLACEHOLDER` takes the
    combo's own state colour, because `Painter::galley`'s fallback colour replaces placeholder
    text;
  - the combo button's width is `max(text + icon_spacing + icon_width, combo_width -
    2 * button_padding.x)`, which is `max(text + 18, 92)` at the defaults (`combo_width` 100,
    `icon_width` 14, `icon_spacing` 4, `button_padding` (4, 1)). Its height is the text height
    plus 2, at least `interact_size.y` (18). The drive labels are at most two glyphs, so the
    closed combo has room for a 16-point icon and its gap without changing size (F26.8);
  - a text-only `selectable_label` is as tall as the `Button` text style's row height plus 2
    (at least 18). An atom no taller than that text height does not change the height. The
    width does grow by the atom plus the gap. This is unavoidable for the buttons (Q123);
  - F25's `IconCache` sends every key to **one** FIFO thread. A drive lookup that is not
    answered quickly would hold up every file-type icon queued after it. So drive lookups must
    not go through that thread (Q125).

### 2.27 Going up from a share root (F23.15). Source: the user's feedback only

- **The request.** After using the app, the user reported this: inside an open share such as
  `\\naska\Other\`, the UI offers no way back up to the server's share list `\\naska`. Backspace
  and Ctrl+PageUp do nothing there (F23.4), so the only way is to type `cd \\naska`. The user
  confirmed that the alternative recorded in Q114 is what they want, and says it is how the
  reference behaves.
- **No artifact.** `reference/` is unchanged and still has no `notes.md`. SPEC item 23 is
  unchanged. Nothing in `reference/` shows the reference app going up from a share. The behaviour
  comes from the user's statement. It also fits SPEC's "Fidelity" line ("the same functionality
  as described and expected in this type of software").
- **Settled by the user:**
  - only at a share's root (`\\srv\share\`), Backspace and Ctrl+PageUp go up one level, to that
    server's share list (`\\srv`, F23.14);
  - it works exactly as typing `cd \\srv` does, including the background connect, the
    credentials dialog and the errors, and the cursor lands on the share just left;
  - going up inside a share (`\\srv\share\docs` to `\\srv\share\`) already works and is not
    touched;
  - Ctrl+\ still means "the root of the current share" (F11.6, F23.4), not the share list;
  - the share list stays the top. Discovering servers is still not part of item 23.
- **Found in the code (commit 7855d9c):**
  - `ui/keys.rs` maps Backspace and Ctrl+PageUp (`map_key`), and Ctrl+PageUp while the command
    line has focus (`map_command_line_key`), to `Command::GoUp`. It maps Ctrl+\ to `GoRoot`.
    Backspace in the command line or in a quick search never becomes `GoUp`. So no key mapping
    has to change.
  - `dispatch`'s `GoUp` arm is `navigate_plan(side, plan_up())`. `PanelState::plan_up` returns
    `None` at `floor`. `floor` is the share root in a share and `\\srv` in a share list, so both
    are no-ops today.
  - `share_list_server(side)` (T80) recognises a share list: `server_of_path(path)` is `Some`
    and `floor == path`. A share root is the other case of `floor == path`.
  - `open_typed_path`'s `Server` branch already does what F23.15 needs.
    `share_list_landing(current, server)` gives `Focus(<share>)` when the current folder is in a
    share of that server. Then come the session credentials and `start_share_list`.
    `poll_net`'s `Shares` handling gives the status line, the timeout, the refusal dialog and the
    errors.
  - `share_of(path)` gives the share, and so the server, of a path in an open share. It reads
    `mounts` or the UNC text.
  - One gap: `confirm_dialog`'s `Server` retry starts the list with `Landing::Top`. So after the
    `Connect to server` dialog the cursor would not land on the share just left (5.14, Q134).
- **Not copied from the reference:** nothing. F23.15 adds no new text, and every message and
  dialog is F23.14's.

### 2.28 No mouse-hover row highlight (F27). Source: SPEC item 27 and our own code

- **The request.** SPEC item 27: a row of a panel's list gets no tint or background change just
  because the mouse pointer is over it. The cursor row's own highlight, marked rows, and the
  selected or active states elsewhere are unaffected.
- **No artifact.** The screenshots are static and show no pointer, so `reference/` says nothing
  about hover either way. The behaviour comes from SPEC alone.
- **Found in the code (commit 0ad534e) and in the `egui_extras` 0.36.2 crate it uses:**
  - `ui/panel_view.rs` builds each panel's table with `TableBuilder::sense(Sense::CLICK)`. The
    row's own response gives the click, double-click and Ctrl+click (Q3).
  - `egui_extras`' `StripLayout::add` fills each cell of a row with `widgets.hovered.bg_fill`
    when the row is hovered, is not selected, and the table's sense is interactive. That fill is
    the hover tint. It is the only thing hover paints on a row. The hovered row is the index
    `egui_extras` stored on the previous frame.
  - The cursor row comes from `row.set_selected(is_cursor_row)`, which `egui_extras` fills with
    `selection.bg_fill` (`cursor_background`, set in the table's own `Ui`). The text colour
    (`cursor_text`, `marked_text` or `text`) is set by `cell_label`. Stripes use
    `faint_bg_color` (`list_stripe`). None of these reads the hover state.
  - `TableRow::set_hovered(bool)` is `egui_extras`' public switch for the hover fill of the
    cells added after it. It does not change the row's sense or its response.
  - Nothing else uses a row's hover. Rows have no tooltip (the path header's tooltip is not a
    row). The Name cell's icon slot senses hover only so that it takes no clicks (F25.6), and it
    paints nothing for it. `selectable_labels` is off app-wide.
  - T48's `TableBody::ui_mut()` restore (5.5) exists only to keep the scroll bar's thumb colours
    out of the row hover tint.
  - `docs/UX_REVIEW.md` finding 6 (candidate T52) found that the hover tint outranks the cursor
    row in all three themes, and proposed a weaker tint. Removing the tint removes the problem,
    so T52 is superseded (T95).
- **Unaffected** (SPEC: "the selected/active states elsewhere are unaffected"): the scroll bar
  thumb's own hover colour (T48), the drive buttons, the drive combo and its list, the drive menu
  and bookmark popup entries, the menu bar, dialog buttons, the operations strip, and the
  Settings and Queue windows.
- **Not copied from the reference:** nothing.

### 2.29 Sorting by column (F28). Source: f1-screenshot.png and SPEC item 28

- **Observed in f1-screenshot.png** (see also 2.1):
  - each panel has its own order. The left panel is sorted by Ext ascending, with an up arrow in
    front of the `Ext` title. The right panel is sorted by Date descending, with a down arrow in
    front of `Date`. The sorted column's header cell also looks lightly highlighted;
  - the right panel lists `[new-project]` (23-09-2026) before `[dex-reader]` (21-09-2026). So
    directories are sorted by their own date, newest first under a descending Date sort, as SPEC
    item 28 says;
  - the left panel lists `[.claude]` and `[.git]` before `CLAUDE.md` and `SPEC.md`: directories
    first, and the two `md` files, equal in Ext, in name order;
  - `[..]` is the first row in both panels.
- **SPEC item 28:** Ctrl+F3 Name, Ctrl+F4 Extension, Ctrl+F5 Date, Ctrl+F6 Size, "matching the
  original app's own shortcuts". The key of the column already in use reverses the direction.
  Directories are sorted by the same column as files but always come first. `[..]` always stays
  first of all.
- **Not documented (our assumptions, Q135-Q141):** the direction a newly chosen column starts
  in, the order of items that are equal in the chosen column, whether the cursor stays on its
  item, whether the order is saved, whether the keys work while the command line has focus, and
  whether a header click sorts. The screenshot does not show how the panels got their orders.
- **Found in the code (commit 0ad534e):**
  - `fs::listing::sort_entries` holds F1.2's fixed order. `read_dir_with_parent` (local and
    network folders) and `net::share_entries` (share lists) call it;
  - every listing reaches a panel through `PanelState::apply_listing`: local navigation
    (`go_to`), `refresh`, and the app's own navigation, including the background reads of
    network folders and share lists (F23.9). Only `PanelState::open` (startup) builds a panel
    without it. So there is one place where a panel's own order can be applied;
  - marks are stored by name (`PanelState::marked`), so reordering rows does not touch them;
  - `ui/keys.rs` maps keys by exact modifier sets. Ctrl+F3-Ctrl+F6 map to nothing today. Two
    tests in `keys.rs` assert that Ctrl+F3 and Ctrl+F4 give `None`; they change in T98. Plain
    F3-F6 are View, Edit, Copy and Move and do not change;
  - `ui/mod.rs` scrolls a panel's cursor row into view only when the panel's `(path, cursor)`
    pair changed since the last frame.
- **Not copied from the reference:** the arrow in front of the title and the highlighted header
  cell. Our mark is a small painted triangle after the title, so no title moves when the order
  changes (F19.7, Q138).

### 2.30 Command-line visibility and history (F29, F30). Source: SPEC items 29 and 30 and the user's answers only

- **SPEC item 29:** "The command-line row (its path prompt and the input field together) is
  hidden whenever it is empty and unfocused, and appears as soon as the user starts typing a
  character into it."
- **SPEC item 30:** "Ctrl+Up and Ctrl+Down in the command line step through its history of
  previously entered commands (both `cd` and terminal-run ones). Pressing either also opens a
  popup listing the history, similar to the Ctrl+D bookmark popup, that the user can keep
  navigating with Ctrl+Up/Down or the arrow keys; typing while it is open filters the shown list
  by substring match anywhere in each entry's text, not just a prefix match. Selecting an entry
  (Enter or a click) fills the command line with it for the user to review or edit, rather than
  running it immediately. The history is saved and persists across restarts, like the
  bookmarks."
- **Settled by the user** before the items were written:
  - (a) the **whole** row hides, prompt and field together, not only the prompt text;
  - (b) the history persists across restarts;
  - (c) choosing an entry fills the command line and does **not** run it.
- **No artifact.** `reference/` is unchanged (the five F1-F5 screenshots) and there is still no
  `notes.md`. f1-screenshot.png shows no command line at all (2.13). Nothing shows how the
  reference app's command line, its history or its history list look or behave. Everything
  below that the user did not settle is our own design, recorded in Q143-Q155. Nothing is copied
  from the reference.
- **Reused from F24 (the bookmark popup), as SPEC asks ("similar to the Ctrl+D bookmark
  popup"):** an `egui::Area` with `Order::Foreground` and `Frame::popup`, so it is an overlay and
  nothing moves (F19.7), with the container radius; the highlighted entry drawn as a combo-style
  list item (`set_list_selection`, 5.7); a `ScrollArea` list with the highlighted entry kept in
  view; no wrap-around; a hint line in `muted_text`; Esc closes it; it opens even with an empty
  list; a dialog, any other command and the path field close it; `Popup::close_all` on the frame
  it opens; and at most one of the three popups (drive menu, bookmarks, history) is open.
- **Different from F24:**
  - **Anchor.** It opens upwards from the command-line field, which is at the bottom of the
    window. The bookmark popup opens downwards over a panel's table.
  - **The field stays live.** The bookmark popup takes every key. The history popup takes only
    the navigation keys, Enter and Esc. Typing and editing keys still go to the focused command
    line, and its text is the filter (F30.5).
  - **Filtering.** The bookmark popup has none (Q98). The history popup filters by
    case-insensitive substring.
  - **No editing.** The list grows by itself when commands are submitted. There is no add,
    remove or move key, so Ctrl+Up/Ctrl+Down are free to navigate (in the bookmark popup they
    move an entry).
  - **Order.** Oldest at the top, newest at the bottom next to the field, and Up means "older"
    (Q148). Bookmarks are in the user's own order.
  - **Long entries** are cut at the **end** with `…` (a command's start matters most), not
    elided at the front like paths.
  - **Saving** happens on every submitted command, and a failure is silent (Q151). Bookmarks show
    a save error inside their popup, but the history popup is usually closed when a command is
    submitted.
- **Found in the code (commit 5d6963f):**
  - `CommanderApp::frame` always shows `egui::Panel::bottom("command_line")`, after the
    operations strip's own bottom panel and before the `CentralPanel` that holds the two panels.
    A bottom panel that is not shown on a frame takes no space, and the `CentralPanel` gets that
    space. The operations strip already works this way when it is hidden (F3.6). So hiding the
    row is a matter of not showing its panel.
  - The field is reached only by typing a character (F12.2, `handle_panel_keyboard`) or by
    clicking it. No key focuses it. While the row is hidden there is nothing to click.
  - **Ctrl+Up and Ctrl+Down are free:**
    - `map_key` maps them to nothing (its exact-Ctrl branch has Comma, PageUp, PageDown,
      Backslash, D and F3-F6). A test, `ctrl_arrow_up_gives_none`, asserts this and changes in
      T101;
    - `map_command_line_key` does not map them, so today they reach the field's `TextEdit`. In
      egui 0.36.2 (`text_selection/cursor_range.rs`) Ctrl+Up moves the text cursor to the start
      and Ctrl+Down to the end. F30 takes these two keys over;
    - with a quick search open, `map_search_key` returns `None` for any Ctrl key, and `map_key`
      then gives `None`;
    - the drive menu consumes them and maps nothing (`map_drive_menu_key`);
    - the bookmark popup uses them to move an entry (`map_bookmark_menu_key`, F24.6). That does
      not change;
    - the path field (F23.2) leaves them to its own `TextEdit`. That does not change;
    - Ctrl+PageUp (F11) is a different key and is not affected.
  - `AppState::run_command_line` is the only place a command-line text is submitted. Every Enter
    in the focused field goes there (`handle_command_line_keyboard`). `cmdline::parse` gives
    `Empty`, `Cd(None)`, `Cd(Some(..))` or `Run(..)`. A failed `cd` or a failed terminal start
    keeps the text in the field and shows an Error dialog.
  - The bookmark persistence pattern to copy: `BookmarkSettings` with `#[serde(default)]`,
    `Settings::bookmarks`, `save_bookmarks` (the whole settings file, synchronously), and
    `confirm_settings`'s `new.bookmarks = self.settings.bookmarks.clone()`, which stops a Settings
    OK from undoing popup changes. `settings::from_toml_str` is the single parse point that every
    load goes through.
  - `command_line::focus_and_move_cursor_to_end`'s doc comment relies on the bar being built
    every frame from startup. With F29 that is no longer true. egui keeps a focus request for one
    frame for a widget that has not been built yet (`Memory`'s end-of-pass check skips a widget
    that only just gained focus), and the row is shown on the same frame the focus is requested
    (F29.1), so the existing request-then-build order still works. T99 checks it.
  - In egui 0.36.2 a focused `TextEdit` gives up its focus when the pointer is pressed anywhere
    outside it (`Context` interaction, `SurrenderFocusOn`). A press on a popup row would
    therefore take the focus away from the command line before the click completes. 5.17 asks for
    the field's focus again on such a press.
  - `egui::Area::pivot(Align2::LEFT_BOTTOM)` with `fixed_pos` anchors an area by its bottom-left
    corner. That is what an upward popup needs. A pivoted area is placed using the size it had on
    the previous frame (5.17 "History popup").
  - `CommanderApp`'s scroll keys (`left_scroll_key`, `right_scroll_key`) scroll a panel's cursor
    row into view only when the key changes. A table area that becomes shorter (the row
    reappearing) changes no key today.

### 2.31 Volume labels, Tab in dialogs and the main window's geometry (F31, F32, F33). Source: SPEC items 31-33 and our own code only

- **SPEC item 31:** "When a drive has a volume label, show it next to the drive letter in the
  Alt+F1/F2 drive menu (not in the drive combo box or drive buttons, which stay as they are)."
- **SPEC item 32:** "In every dialog that has buttons, pressing Tab switches keyboard focus
  between those buttons (and any other focusable controls already in the dialog), the same way it
  already does in the few dialogs that have this today."
- **SPEC item 33:** "The main window's position, size and maximized state are saved when the app
  closes and restored the next time it opens - including which monitor it was on, for a
  multi-monitor setup."
- **No artifact.** `reference/` is unchanged (the five F1-F5 screenshots) and there is still no
  `notes.md`. The only hint is f1-screenshot.png's drive bar, which shows the current drive's
  label as `[Data]` next to the free space (2.17). Nothing shows the reference's Alt+F1 menu, its
  dialogs' focus behaviour or its window handling. Everything below is our own design, recorded
  in Q156-Q167. These three items have not had clarifying questions with the user (Q156).

**Found in the code (commit 8ff826a) and in the pinned eframe/egui 0.36.2 and winit 0.30.13:**

- **F31, the drive menu.**
  - `drive_menu_popup` (`ui/panel_view.rs`) labels each entry with `drive_combo_label`, which is
    `C:` for `C:\`, and draws it through `drive_entry` (F26's icon slot). The popup is an
    `egui::Area` re-measured only on the frame it opens (`sizing_pass(just_opened)`). In combo
    mode it is at least as wide as the combo box. An `Area`'s content `Ui` gets last frame's size
    as its `max_rect`, and the `Area` takes the content's size at the end of each frame, so an
    entry that becomes wider makes the menu wider from the next frame on, as long as its text
    does not wrap.
  - There is no volume-label code and no `GetVolumeInformationW` call. The only OS calls that
    touch a drive are F26's icon lookups, which run on one thread per drive because a lookup can
    hang on a mapped drive whose server went away or on slow media (2.26). `GetVolumeInformationW`
    also reads the volume, so the same rule applies to it: never on the UI thread.
  - `AppState::dispatch`'s `DriveMenu(side)` arm is the only place a menu opens or moves to the
    other panel. It calls `refresh_drives()` (through `list_drives_fn`, which tests fake).
    `AppState` already holds a `repaint` callback that background threads can call (`jobs`,
    `net`).
- **F32, dialogs and Tab.** The main window has six modal dialogs (`Dialog` in `app.rs`, drawn by
  `ui/dialogs.rs`), plus the Settings window (F10), which is its own OS window with OK and Cancel.

  | Dialog | Controls, in build order | Tab today | Focus when it opens |
  |---|---|---|---|
  | Error (F1.11, F10.6) | OK | not blocked; nothing is focused, so Tab focuses OK | nothing |
  | Create directory (F2) | name field, OK, Cancel | works, no test | the field |
  | Copy / Move (F3, F4) | target field, OK, Cancel | works, no test | the field |
  | Delete (F5, F23.7) | Yes, No, Cancel | **blocked**: focus stays on Yes | Yes |
  | Close, operation running (F17.2) | Yes, No | **blocked**: focus stays on No | No |
  | Close, nothing running (F17.3) | `Don't ask again`, Yes, No | **blocked**: focus stays on Yes | Yes |
  | Connect to server (F23.5) | User name, Password, OK, Cancel | works, specified in F23.5, tested | User name, or Password when the user name is filled |
  | Settings window (F10, F14) | the tab row, the tab's controls, OK, Cancel | works, tested (T46's Tab-order fix) | nothing |

  - **There is no shared Tab code.** Where Tab works, it is egui's own focus traversal:
    `Memory`'s `begin_pass` turns an unconsumed Tab into `FocusDirection::Next` and Shift+Tab into
    `Previous`. Focusable widgets are visited in the order they are built. A disabled widget
    (OK while the name is empty, F2.4) is not focusable and is skipped. Next on the last widget
    gives the first one, and Previous is applied, on the following frame. While an `egui::Modal`
    is open, only widgets on its layer can take focus, so focus cannot leave the dialog. The
    arrow keys move focus the same way, by direction, unless the focused widget uses them (a
    text field keeps Left and Right).
  - `handle_keyboard` cancels egui's focus move with `move_focus(FocusDirection::None)` only
    while **no** dialog is open (that is how Tab switches panels instead, F1.9). While a dialog is
    open it consumes only Enter and Esc. So in the "works" rows the generic egui mechanism already
    applies, which is "the same way it already does" of SPEC item 32.
  - The Delete and Close dialogs opt out on purpose. `confirm_modal_with_yes_id` and
    `show_confirm_exit_with_ids` call `move_focus(FocusDirection::None)` themselves on every frame.
    Their doc comments give the reason: `handle_keyboard` consumes Enter before any widget is
    built and always maps it to the dialog's default button (`confirm_dialog`, or `cancel_dialog`
    for F17.2), whatever has focus. If Tab could reach `No`, Enter would still delete.
  - The same mismatch already exists where Tab works. egui presses a focused button on Enter or
    Space (`Context`'s "fake primary click"), but Enter never reaches the widgets, so it is
    always the default button. In the Create directory dialog today, Tab, Tab (Cancel) and Enter
    creates the directory. Space is not consumed, so Space on a focused button does press it. The
    Settings window consumes Enter the same way (except while one of its popups is open, F6.4).
  - The Queue window (F16) is not a dialog. It consumes only Esc, so egui's Tab, Enter and Space
    already work on its buttons. The drive menu, the bookmark popup and the history popup have no
    buttons and take every key themselves. The operations strip's conflict prompt (F3.8) is part
    of the main window, where Tab switches panels.
- **F33, the main window.**
  - `main.rs` passes `eframe::NativeOptions::default()`, so Windows picks the place and winit's
    default size is used. Nothing saves or restores window geometry. Section 1's F6 non-goal
    ("window size ... not persisted", Q17) changes with F33.
  - The build uses eframe's default features: the `wgpu` renderer, no `glow`, no `persistence`.
    `eframe::App::on_exit(&mut self)` (the non-`glow` signature) is still called once when the app
    exits, after the last frame. `App::save` is not called without `persistence`.
  - **eframe's own window persistence is not used.** With the `persistence` feature, eframe saves
    an `egui_winit::WindowSettings` in its own `app.ron` file in its own storage folder. That
    would mean `ron` as a new dependency, a second settings file that does not follow the
    settings folder (F6.12), and egui's memory (area positions and more) persisted too unless
    turned off. It also saves the window's *current* inner size, so a window closed maximized
    restores with the maximized size as its normal size. Its monitor clamping is the one part
    worth having, and F33.7 does the same job.
  - `ctx.input(|i| i.viewport())` gives the root window's `ViewportInfo` every frame:
    `outer_rect` (the frame, title bar included) and `inner_rect` (the client area) in points,
    plus `maximized`, `minimized`, `fullscreen` and `native_pixels_per_point`. A point is a
    physical pixel divided by `ctx.pixels_per_point()`, which is egui's zoom factor times the
    window's current monitor scale. The rects are `None` while the window is minimized, and
    eframe does not call `App::ui` at all while it is minimized (only `App::logic`).
  - **How winit creates the window (Windows):** at `CW_USEDEFAULT`, which is on the primary
    monitor or on the monitor the app was launched from. During `WM_CREATE` it applies the
    requested inner size and outer position, converting both from logical pixels with the scale
    of the monitor it was created on. Only after `CreateWindowExW` does it maximize the window. So
    a requested size and position become the window's restore (normal) rectangle, and the window
    then maximizes on the monitor that rectangle is on. That is the standard "save the normal
    rectangle and a maximized flag" pattern, available through `ViewportBuilder::with_inner_size`,
    `with_position` and `with_maximized`.
  - The creation scale is not known before the window exists. When it differs from the scale of
    the saved monitor, a logical position lands in the wrong physical place. After creation,
    `ViewportCommand::OuterPosition(pos)` is converted to physical pixels with the window's
    *current* `pixels_per_point`, so a saved physical position can be reached exactly.
  - eframe clamps `NativeOptions::viewport.inner_size` to the largest monitor. Then it calls the
    `NativeOptions::window_builder` hook (present in the `wgpu` build) with the final
    `ViewportBuilder`, just before it creates the window. By then winit has created the event
    loop, which makes the process per-monitor DPI aware, so Win32 monitor functions called in the
    hook see physical coordinates.
  - egui reports only the size of the window's current monitor, not where the monitors are. To
    find out whether a saved position is on any connected monitor, F33 needs `MonitorFromRect`
    from `user32`: one small function in a local `extern "system"` block, like the existing
    `kernel32`, `mpr`, `shell32`, `user32`, `gdi32` and `ole32` blocks (Q83, Q119).
- **Testing limits.** Headless `egui::Context` frames can feed any `ViewportInfo` through
  `RawInput::viewports` and read the `ViewportCommand`s from `FullOutput::viewport_output`, so the
  tracking, the saving and the first-frame correction are testable without a window. Creating
  the real window, the size and position winit and Windows actually give it, maximizing,
  monitors and their scales can only be checked by hand.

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

**F10-F18 add no new crates.** Everything they need is in the pinned eframe/egui 0.36.2:
- **Separate native windows (F10, F16): egui immediate viewports.**
  `egui::Context::show_viewport_immediate(ViewportId, ViewportBuilder, |ui, class| ..)` opens a
  real OS window with its own title bar. eframe's native integration sets
  `Context::embed_viewports() == false` and supports multiple viewports on both its wgpu backend
  (our default feature set) and glow.
  - The callback runs synchronously on the UI thread, inside the main window's frame, with
    ordinary `&mut` access to `AppState`. So no `Arc<Mutex<..>>` is needed.
  - Inside the callback, `ctx.input(..)` is that window's own input. Keyboard separation between
    windows (F10.2) therefore comes for free.
  - egui's style lives in the shared `Context`, so every window uses the same theme (F10.5).
  - The cost is that the main window and a child window repaint together. That is fine for this
    app.
  - The windows are ordinary top-level windows: no `WindowLevel::AlwaysOnTop` (Q42).
  - The alternative, `show_viewport_deferred`, needs `Send + Sync + 'static` callbacks and
    `Arc<Mutex<AppState>>`. `AppState` holds the `JobQueue` channels and the trasher factory,
    which are not `Sync`, so it is not used.
  - When no multi-window backend is present, egui falls back to an embedded, non-modal
    `egui::Window` (`ViewportClass::EmbeddedWindow`). A headless `egui::Context::default()` in
    tests is such a case (its `embed_viewports()` is `true`). Tests therefore exercise the same
    content in its embedded form, and the real separate window is a manual check (Q42).
  - `ViewportCommand::Focus` brings an existing window to the front (F10.3, F16.1).
- **Atomic theme switching (F13):** `Context::request_discard(reason)`, `Context::will_discard()`
  and `Context::current_pass_index()`, all in 0.36.2 (see 2.14 and 5.4).
- **Close confirmation (F17):** `ctx.input(|i| i.viewport().close_requested())` plus
  `ViewportCommand::CancelClose`, which eframe checks for the root viewport, and
  `ViewportCommand::Close` to close after the user confirms.
- **Tabs (F14):** a row of `selectable_value` buttons. egui has no tab widget, and no tab crate is
  needed for three tabs.
- **Ctrl+\ (F11.6):** egui 0.36.2 has `Key::Backslash`. egui-winit 0.36.2 reports a key press as
  its logical key, falling back to the physical key when the logical key has no egui `Key`
  (`logical_key.or(physical_key)`). So on a layout where the key in the US `\` position types
  another letter, Ctrl+that key is still expected to arrive as `Key::Backslash`. T33 checks this
  by hand.

**F19 adds no crates.** Corner rounding uses what the pinned egui 0.36.2 already has (checked in
its source):
- `egui::Visuals` has `window_corner_radius`, `menu_corner_radius` and
  `widgets.{noninteractive,inactive,hovered,active,open}.corner_radius`. All are `CornerRadius`
  values in whole pixels (`u8`).
- `Frame::popup` and `Frame::menu` read `menu_corner_radius`. `egui::Modal` uses `Frame::popup`
  by default, and so do combo-box lists and tooltips.
- `Frame::window` (used by `egui::Window`) reads `window_corner_radius`.
- Buttons, selectable labels, combo boxes, text fields, checkboxes and scroll bars read the
  widget-state `corner_radius`.
- `egui::ProgressBar` reads none of these. Its default radius is half its height, unless
  `.corner_radius(..)` is set.
- egui's own defaults are 2-3 px for widgets and 6 px for windows and menus.
- `Painter::rect_stroke` takes an `epaint::StrokeKind`, which the panel corner mask uses (5.6).

**F20-F22 add no crates.**
- **Drive menu (F20):** an `egui::Area` popup with `Order::Foreground`, a `Frame::popup` and
  `selectable_label` entries, the same widgets the drive combo's list uses (5.8 "Drive menu
  popup"). It is our own popup in both modes, for two reasons. `handle_keyboard` consumes the
  arrows and Enter before widgets are built, so an egui combo popup could not be driven from the
  keyboard. And buttons mode has no combo box at all (Q70).
- **Launching programs (F21, F22):** `std::process::Command`, plus
  `std::os::windows::process::CommandExt::{raw_arg, creation_flags}` (both stable; `raw_arg`
  since Rust 1.62).
  - Every launch is a hidden `"<ComSpec>" /C start "" ...`, started with `CREATE_NO_WINDOW`
    (`0x0800_0000`, a local constant, so no `windows-sys` crate) and null stdio. The details are
    in 5.8 "Launching".
  - `start` opens files through their association (ShellExecute), as Explorer does. It also
    starts console programs in a new console with that console's own input and output, which
    Windows shows in the user's default terminal.
  - This needs no `unsafe` code. The reasons for not spawning the terminal directly are in Q74.
  - The `open` crate is not added. It would only cover F22's association case, and F21 needs the
    `start` path anyway.
  - The `CommandExt` calls are behind `#[cfg(windows)]`.

**F23 adds no crates.** How a UNC path becomes a folder the existing code can use, per OS
(details in 5.9 "Backends", the comparison in Q82 and Q83):
This pass builds only the Windows backend (T72; the FFI decision is Q83). The macOS and Linux
approaches below are for the later pass (Q81, T73-T75). They are kept so that pass can start from
them, and nothing in this pass depends on them.
- **Windows (this pass, T72; Q83):** the UNC path is used directly. `std::fs` already lists, reads, writes, renames and
  removes on `\\server\share\...`. When the user gives credentials, the app connects with
  `WNetAddConnection2W` (`CONNECT_TEMPORARY`, no local drive letter) and disconnects at exit with
  `WNetCancelConnection2W`. Both come from `mpr.dll` through a small local `extern "system"` block
  with `#[link(name = "mpr")]`, behind `#[cfg(windows)]`. That is the same pattern as the existing
  `kernel32` calls in `ops/copy.rs` and `ops/mv.rs`: two small `unsafe` calls, no `windows-sys`.
  `net use` is not used, because the password would be on a command line that other processes of
  the same user can read.
- **macOS (for the later pass, Q81; T74):** `/sbin/mount_smbfs` mounts the share into a folder the app owns, under `$TMPDIR`.
  Mounting into a folder the user owns needs no administrator rights. `/sbin/mount` (no
  arguments) lists existing mounts, so a share Finder already mounted is reused, and
  `/sbin/umount` unmounts at exit. All three come with macOS and run through
  `std::process::Command`.
- **Linux (for the later pass, Q81; T75):** GVfs, through its `gio` command: `gio mount smb://server/share/` mounts as the user,
  and `gio info` reports the folder where GVfs's FUSE daemon exposes the share
  (`/run/user/<uid>/gvfs/smb-share:...`). GVfs comes with GNOME-based desktops and most other
  desktop distributions. SMB needs its `gvfs-backends` package, and the folder needs `gvfsd-fuse`.
  `mount -t cifs` is not used, because it needs root or an `/etc/fstab` entry.
- **In-process SMB clients were considered and are not used (Q82; for the later macOS and Linux pass, Q81):**
  - `pavao` binds to Samba's `libsmbclient`. That is a GPL-3.0 C library which the user must
    install separately (Homebrew on macOS);
  - `smb` (smb-rs) is pure Rust and MIT-licensed, but asynchronous on `tokio` and still at a young
    0.x API.
  Either one would need a file-system layer of its own for listing, copy, move, delete and mkdir,
  plus temporary local copies so that F22's external viewer and editor can open a file. Their
  current versions and minimum Rust versions could not be checked in this design pass (there was
  no network access), so nothing in the design relies on them.
- Percent-encoding for `smb://` URLs is a small local function, so no `url` or
  `percent-encoding` crate is needed.
- Background reads use `std::thread` and `std::sync::mpsc`, as the job queue does.
- For the later pass (Q81, T73): on macOS and Linux the platform layer (F23.12) also needs no crate. The settings folder comes
  from `HOME` and `XDG_CONFIG_HOME` through `std::env::var_os`. Files open with `open` (macOS) or
  `xdg-open` (Linux) through `std::process::Command`. The executable bit comes from
  `std::os::unix::fs::PermissionsExt`.

**The share list (F23.14) adds no crates.** It adds four `mpr.dll` functions to the existing local
`#[link(name = "mpr")]` block in `net/windows.rs` (the Q83 pattern): `WNetOpenEnumW`,
`WNetEnumResourceW`, `WNetCloseEnum` and `WNetGetLastErrorW`. Credentials for listing reuse
`WNetAddConnection2W` and `WNetCancelConnection2W`, on `\\server\IPC$`. Details are in 5.11
"Windows backend".

**F25 adds no crates (Q119).**
- **Windows icons:** `SHGetFileInfoW` (`shell32`) with `SHGFI_ICON | SHGFI_SMALLICON |
  SHGFI_USEFILEATTRIBUTES` gives the small icon Windows shows for a file *type*, without touching
  any file. `GetIconInfo`, `GetObjectW` and `GetDIBits` (`user32`, `gdi32`) turn that `HICON`
  into 32-bit pixels. `DestroyIcon`, `DeleteObject` and `ReleaseDC` free everything.
  `CoInitializeEx` and `CoUninitialize` (`ole32`) set up COM on the icon thread, which
  `SHGetFileInfoW` requires. All of them are declared in local `extern "system"` blocks in
  `icons/windows.rs`, behind `#[cfg(windows)]`, as `net/windows.rs` does (no `windows-sys`).
  Details are in 5.12 "Windows provider".
- **Textures:** `egui::Context::load_texture` with `egui::ColorImage::from_rgba_unmultiplied`,
  drawn with `egui::Painter::image`. All are in the pinned egui 0.36.2.
- **Background lookups:** one `std::thread` per icon cache, with `std::sync::mpsc`, as `net` and
  `jobs` do. Microsoft documents `SHGetFileInfoW` as needing an initialised COM apartment and
  recommends calling it from a background thread.
- A bundled icon set (a later pass) would probably need an image-decoding crate, for example
  `png`. Nothing is added now.

**F26 adds no crates (Q119 stands).**
- **Windows drive icons:** the same `SHGetFileInfoW` call as F25, with `SHGFI_ICON |
  SHGFI_SMALLICON`. `SHGFI_USEFILEATTRIBUTES` is left out, so Windows looks at the real drive
  root (`C:\`). That is what gives each drive its own icon (2.26). The rest of the conversion
  (`GetIconInfo`, `GetObjectW`, `GetDIBits`, the handle guard, COM per thread) is reused
  unchanged (5.13 "Windows provider").
- **Rendering:** egui 0.36.2's `Button::selectable(selected, (Atom::custom(id, size), text))` with
  `Button::atom_ui`, for buttons and list entries. For the closed combo, an
  `egui::text::LayoutJob` with `leading_space` passed to `ComboBox::selected_text`. Both are
  already in the pinned egui. No custom widget is written.
- **Background lookups:** one short-lived `std::thread` per drive lookup (at most one pending per
  drive letter), sending through the existing `IconCache` result channel (5.13 "Cache").

**F29 and F30 add no crates.** The history is one more table in the existing TOML settings file
(`serde`, `toml`). The popup uses `egui::Area` (with `pivot`), `Frame::popup`, `ScrollArea` and
`Button::selectable(..).truncate()`, all in the pinned egui 0.36.2.

**F31-F33 add no crates.**
- **Volume labels (F31):** `GetVolumeInformationW` and `SetThreadErrorMode` from `kernel32`, in
  a local `extern "system"` block in `fs/volume.rs`, behind `#[cfg(windows)]` (the Q83 and Q119
  pattern; `kernel32` is already linked by `ops/copy.rs`). The lookups run on short-lived
  `std::thread`s with `std::sync::mpsc` and `AppState`'s existing repaint callback.
- **Dialog focus (F32):** egui 0.36.2's own focus traversal (2.31), `Memory::focused()`, and
  egui's temporary data store (`ctx.data_mut(|d| d.insert_temp(..))`) for each frame's list of
  dialog buttons.
- **Window geometry (F33):**
  - reading: `egui::ViewportInfo` through `ctx.input(|i| i.viewport())`, with
    `Context::zoom_factor` and `Context::pixels_per_point`;
  - restoring: `eframe::NativeOptions::viewport` (`inner_size`, `maximized`) and the
    `NativeOptions::window_builder` hook (`ViewportBuilder::with_position`);
  - correcting: `ViewportCommand::OuterPosition` and `ViewportCommand::Maximized`;
  - saving: `eframe::App::on_exit(&mut self)` and the existing TOML settings file;
  - the off-screen check: `MonitorFromRect` from `user32`, in a local `extern "system"` block in
    `window_geometry.rs`, behind `#[cfg(windows)]`;
  - eframe's `persistence` feature stays off (2.31).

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
  *(F28: this is the default order, Name ascending. Ctrl+F3-Ctrl+F6 change a panel's order, see
  F28.3. F28 also adds a last tie-break to every order: two names that are equal ignoring case,
  which only a case-sensitive share can hold, are ordered by the exact name, ordinal.)*
- F1.3 A drive root such as `C:\` has no `[..]` row. *(F23.4: neither has the root of a network
  share, such as `\\srv\share\`.)*
- F1.4 Name/Ext split (files only, at the last dot, with a leading dot not counting as a
  separator): `CLAUDE.md` -> (`CLAUDE`, `md`); `archive.tar.gz` -> (`archive.tar`, `gz`);
  `.gitignore` -> (`.gitignore`, ``); `README` -> (`README`, ``); `x.` -> (`x.`, ``). Directories
  are never split and are shown as `[name]`.
- F1.5 The Size column shows files with thousands separators (`1234` -> `1,234`, `0` -> `0`,
  `1234567890` -> `1,234,567,890`) and directories and `..` as `<DIR>`.
- F1.6 The Date column shows local modification time as `dd-mm-yyyy HH:MM`, e.g.
  `2026-09-23 14:05 local` -> `23-09-2026 14:05`. It is not truncated at an ordinary window width.
  *(T58, UX review finding 11: at a narrow window width - once the panel is too narrow to fit the
  Name column at its own F1.7 floor plus the full Ext, Size and Date widths side by side - the Date
  column shrinks and its text is cut off with an ellipsis instead, down to a floor of its own (just
  enough for one ellipsis character); Ext and Size never shrink. Precisely: Date shrinks once the
  table's available width (the panel's content width, minus the scrollbar's own allocated width
  when a scrollbar is shown) drops below `name_min_width + ext_width + size_width +
  full_date_width + 3 * item_spacing.x`, where `name_min_width` is Name's own F1.7 floor (40 with
  icons off; T89, UX review finding 16, widens this with icons on, see F25.1). In practice this is
  somewhere around 365-370px of panel content width with icons off and no scrollbar, slightly wider
  with icons on or when a scrollbar is shown - so Date starts shrinking a little sooner with icons
  on. T89 fix round 2 (ux-reviewer MAJOR, CHANGES_REQUESTED): that earlier start does not, by
  itself, make the table overflow the panel any sooner - see F1.7's own note for the corrected
  shrink order; the width below which the table actually ends up wider than the panel is unchanged
  by icons being on.)*
- F1.7 Columns: Name (flexible, fills the rest), Ext, Size, Date (fixed widths, each wide enough
  for its widest possible value in the current font: Ext for about 6 characters, Size for
  `999,999,999,999`, Date for `00-00-0000 00:00`). There is no Attr column. Resizing the window
  changes only the Name width until Name reaches its own floor (40px with icons off; wider with
  icons on, F25.1); below that the Date column shrinks (F1.6) down to its own floor. *(T89 fix
  round 2, ux-reviewer MAJOR/CHANGES_REQUESTED: Name's floor with icons on is itself a* soft
  *floor, not a hard
  one - once Date has shrunk all the way to its own floor and the panel is still too narrow, Name's
  floor gives back the icon slot's width too, shrinking toward the plain, icons-off 40px floor,
  rather than forcing the table wider than the panel while there is still room to give. Only once
  Name is at that plain 40px floor* and *Date is at its own floor may the table end up wider than
  the panel (scrollbar included) - the same point this happens at with icons off, unchanged by
  T89.)* When the
  list is taller
  than the panel, a vertical scrollbar appears and takes layout space, so the fixed columns move
  left by the scrollbar width instead of being covered. Names longer than the Name column are cut
  off with an ellipsis.
- F1.8 Up/Down move the cursor by one row and stop at the first/last row (no wrap-around).
  PageUp/PageDown move by one visible page. Home/End jump to the first/last row. The cursor row is
  always scrolled into view.
- F1.9 Tab makes the other panel active. The active panel's path header is highlighted and only
  the active panel draws its cursor. Each panel keeps its own cursor position when it loses and
  regains focus. Tab never moves egui widget focus while no dialog is open.
- F1.10 Enter on a directory row opens that directory (the cursor goes to row 0 and the marks are
  cleared). Enter on `[..]`, or Backspace anywhere, goes to the parent, and the cursor lands on the
  directory you just left (e.g. going up from `D:\x\sub` puts the cursor on `[sub]` in `D:\x`).
  Enter on a file does nothing (F22: F3/F4 open it). Mouse double-click acts like Enter. A single click moves the cursor
  and activates that panel. *(F11 adds Ctrl+PageUp as another way to go to the parent. F23.15:
  at the root of a network share, Backspace goes to the server's share list instead.)*
- F1.11 If a directory cannot be read (for example, access denied), the panel stays on its
  previous directory and an error message is shown in the app.
- F1.12 Marking: Insert toggles the mark on the cursor row and moves the cursor down one row.
  Space toggles the mark without moving. Ctrl+click activates the clicked panel first, exactly
  like a plain click (F1.10), then toggles the mark on the clicked row. `[..]` can never be
  marked. Marked rows are drawn in a distinct colour (red, as in the reference).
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
  (`C:\`, `D:\`, …). Choosing one moves that panel to the drive root. *(F18: a setting can show
  one button per drive instead. F20: Alt+F1/Alt+F2 open a drive menu from the keyboard.)*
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
  *(Changed by F15: the strip is always one line, queued jobs are counted as `Queue: N` instead
  of being listed, and the list moves to the Queue window, F16.)*
- F3.7 Directories are copied recursively and keep their structure. Empty directories are created
  too. File contents are identical byte for byte. The destination file's modification time equals
  the source's, and the read-only attribute is kept.
- F3.8 Conflict: when a destination **file** already exists, the job pauses and the operations
  strip shows `"<dest path>" already exists` with the buttons Overwrite, Skip, Overwrite all, Skip
  all and Cancel job. The UI stays usable while this is waiting. When a destination directory
  already exists, the contents are merged into it (no prompt). *(F15.2: the prompt fits on the
  strip's one line. F16.2: it is also shown in the Queue window.)*
- F3.9 Cancel (during the copy or at a conflict prompt) stops the job before the next chunk
  (at most 1 MiB later). The partly written destination file is removed. Files already completed
  are kept.
- F3.10 Per-file errors (for example, a source file that can't be read) do not stop the job. They
  are collected, and when the job ends the strip shows `Copy finished with N error(s)` and an
  expandable list of `path: error`, which stays until dismissed. A clean finish is shown briefly as
  `Copy finished` and then removed from the strip after about 3 s. *(Changed by F15.2/F16.5: the
  error list is no longer expanded inside the strip. The strip's `Details` button opens the Queue
  window, which lists the errors.)*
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
  *(F32: Tab and Shift+Tab move the focus between Yes, No and Cancel, and Enter presses the
  focused button. Yes is focused when the dialog opens, so Enter alone still means Yes.)*
- F5.2 No, Cancel or Esc closes the dialog and nothing is deleted. (No and Cancel act the same;
  see Q10.)
- F5.3 Yes queues a delete job in the operations strip (`Deleting`, progress = items done / total)
  and the UI stays responsive. Each target (a file, or a directory with all its contents) goes to
  the Windows Recycle Bin. Nothing is permanently deleted. *(Changed by F23.7: in a network
  share, items are deleted permanently, after a confirmation that says so.)*
- F5.4 Per-item failures (for example, a file locked by another process) are reported like F3.10.
  The other items still go to the bin.
- F5.5 After the job both panels refresh. The deleted items are gone and the cursor follows F1.16.

### F6 - Settings menu, Settings dialog, persisted settings
The general settings infrastructure: a way to open Settings, a modal dialog that edits a draft
copy, and a settings file whose folder is itself a setting. Today the dialog holds F8's match
mode, F9's themes and the settings folder. Later features add their own sections.

**Changed by F10:** Settings is no longer a modal dialog. It is a separate, non-modal OS window
(F10) with tabs (F14). Wherever F6 and F9 say "the Settings dialog" or "the dialog", read "the
Settings window". Everything else in F6 (draft, OK/Cancel, storage, moving the file) is
unchanged unless a criterion below says otherwise.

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
  panels (F1.9). *(Changed by F10: it opens the Settings window, F10.1. If that window is already
  open, it is brought to the front, F10.3.)*
- F6.2 The dialog is titled `Settings` and has, in order:
  - a `Quick search` section (F8.12);
  - a `Theme` section (F9.3-F9.7);
  - a `Settings file` section (F6.12);
  - an error line (hidden when empty);
  - OK and Cancel buttons.
  When the dialog is taller than the window, its content scrolls and the OK/Cancel buttons stay
  visible. *(Replaced by F14.1/F14.2: the sections are grouped on tabs.)*
- F6.3 The dialog edits a **draft** copy of the current settings. OK makes the draft the current
  settings, closes the dialog and saves the file (F6.5, or F6.15 when the folder changed). Cancel
  or Esc drops the draft. After Cancel, the current settings and the on-screen colours are exactly
  as they were before the dialog opened, including after a live theme preview (F9.3). Nothing on
  disk changes either (settings file, settings folder, location file), even if the folder field
  was edited. *(F10.4: closing the Settings window with its own close button is the same as
  Cancel.)*
- F6.4 Enter = OK and Esc = Cancel, as for every dialog (section 5 "Keyboard"). One exception:
  while a popup inside the Settings dialog is open (a colour picker or the theme combo list),
  Enter and Esc go to egui, so Esc only closes that popup and the dialog stays open. *(F10: this
  applies to Enter and Esc pressed in the Settings window. Keys pressed in the main window never
  reach Settings.)*
  *(F32.7: when OK or Cancel has keyboard focus (reached with Tab), Enter presses that button, so
  Enter on Cancel cancels. Anywhere else Enter is still OK.)*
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
  dialog open instead (F6.15). *(F10.6: the Error dialog appears in the main window.)*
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
  folder is the app folder. *(F17.6 and F18.1 add `general.confirm_exit = true` and
  `panels.drive_selector = "combo"`. F21.8 and F22.7 add the `[programs]` table, with
  `terminal = ""`, `terminal_arguments = "/K {command}"`, `viewer = ""` and `editor = ""`. F24.7
  adds the `[bookmarks]` table, with `paths = []`.)*
- F6.11 While the dialog is open, jobs keep running and the operations strip keeps updating
  (F3.5). ~~The panels get no keyboard input (the existing dialog rule).~~ *(Changed by F10.2:
  while the Settings window is open, the main window gets keyboard and mouse input as usual.)*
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
  alone does nothing visible. *(F17: Alt+F4 now closes the window only after the F17
  confirmation. F12.3: no quick search starts while the command line has focus. F20.1:
  Alt+F1 and Alt+F2 open the drive menu and never start a search.)*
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
  Insert, Home/End, PageUp/PageDown, F3-F8 (F3/F4: F22), Delete, Shift+arrows (F7), Ctrl+, (F6)
  and Alt+F1/Alt+F2 (F20). A mouse
  click, double-click, Ctrl+click or drive selection on either panel also closes it first.
- F8.12 The match mode is the setting `quick_search.mode` (F6), chosen in the Settings dialog's
  `Quick search` section with the radio buttons `Prefix`, `Substring` and `Regular expression`.
  The default is Prefix. A changed mode applies from the next search. Opening Settings closes any
  open search (F8.11). *(F14.2: the section is on the `Panels` tab.)*
- F8.13 The search only moves the active panel's cursor. It never changes marks, never touches the
  file system, and never moves the inactive panel's cursor.
- F8.14 If a finished job refreshes the panels (F3.11) while the search is open, the search stays
  open with the same query. It does not re-run until the next query change or Up/Down.

### F9 - Customizable colour themes
A theme is a named set of colour roles. There are four read-only built-in entries: `System`,
`Light`, `Dark` and `Warm Paper`. `System` has no colours of its own: it shows `Light` or `Dark`
to match the Windows light/dark setting, live, and it is the default (F9.2). Users can make any
number of their own themes, and every role in them can be edited. Everything is managed in
Settings (F6) and saved in the settings file.

*(Changed by F19: `Light` and `Dark` have new values, and `Warm Paper` is a third built-in theme
with colours of its own (F19.1-F19.3). Where F9.2-F9.8 list the built-ins as "`System`, `Light`
and `Dark`", read "`System`, `Light`, `Dark` and `Warm Paper`". This applies to:
- the combo order in F9.3 (`Warm Paper` comes after `Dark`);
- the read-only rule and hint in F9.5;
- the reserved names in F9.6;
- `Delete` being disabled in F9.7;
- the values of `theme.active` in F9.8.
`System` still only ever shows `Light` or `Dark` (F9.2, F9.11). F9.10 still holds for colours:
`visuals_for` now also sets the F19 corner radii, but they are the same constants for every
theme, so applying or previewing a theme never changes them. F9.12's fallback uses the new
`Light` values. The built-in contrast numbers quoted in 5.5 (T47, T48) are for the pre-F19
palettes; the current ones are in F19.4.)*

Colour roles (the TOML key is the role name; values are `#RRGGBB`; built-in values as changed by
F19):

| Role | Used for | Light | Dark | Warm Paper |
|---|---|---|---|---|
| `background` | Window and panel background, menu bar, operations strip | `#F6F4F0` | `#14161B` | `#F2EEE6` |
| `text` | Default text: list rows, column headers, status line, labels, buttons | `#2B2824` | `#E7E4DD` | `#332B22` |
| `muted_text` | Inactive panel's path header, hints, disabled text, panel scrollbar thumb (T48) | `#716C62` | `#9A9690` | `#86796A` |
| `active_header` | Active panel's path header text (F1.9) | `#2F55D4` | `#37D6C4` | `#6D28D9` |
| `list_background` | Background of the file table's rows (the panel's rounded table area, F19), panel scrollbar track (T48; since T51, Q68) | `#FFFFFF` | `#20232B` | `#FFFDF8` |
| `list_stripe` | Background of every other (striped) row | `#F9F7F3` | `#252830` | `#F9F5EC` |
| `cursor_background` | Cursor row fill (F1.9), selected-text highlight in text fields (T54) | `#EAF0FE` | `#1B3732` | `#F1EBFE` |
| `cursor_text` | Text of an unmarked cursor row; selected text, focus border and caret in text fields (T54) | `#1E3A8A` | `#BFF7EE` | `#4C1D95` |
| `marked_text` | Text of marked rows, including a marked cursor row (F1.12) | `#B4473D` | `#F0847A` | `#C2483D` |
| `accent` | Focused/selected widget highlight (drive buttons, Settings tabs, highlighted combo-list item). *(Changed by T55: the progress bar fill is no longer plain `accent` - see `widget_background` below.)* | `#4C6FEF` | `#37D6C4` | `#6D28D9` |
| `widget_background` | Buttons, text fields, combo boxes, radio buttons. *(T55: also the blend target for the progress bar's fill - `accent` blended 60% toward `widget_background`, since plain `accent` left the bar's percentage text too hard to read once the bar filled past its own label.)* | `#EAE6DF` | `#2A2E37` | `#E6E0D5` |
| `dialog_background` | Modal dialogs, popups, combo lists, colour-picker popups | `#FCFBF8` | `#23262E` | `#FBF8F2` |
| `border` | Panel divider, separators, widget and dialog outlines | `#E6E1D7` | `#2E323C` | `#E8E1D2` |
| `error_text` | Error lines in dialogs, error summary in the ops strip, quick-search no-match/invalid (F8.6) | `#B4473D` | `#F0847A` | `#B03E33` |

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
  previous theme (F6.3). *(F10.5: the preview applies to every open window: the main window, the
  Settings window and the Queue window. F13: every preview change appears in one step.)*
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

### F10 - Settings in its own, non-modal window
Settings (F6) moves out of the main window into a separate native OS window. The draft,
OK/Cancel and storage rules of F6 are unchanged. The window mechanism is egui's immediate
viewports, as an ordinary top-level window (section 3, Q42).

Acceptance criteria:
- F10.1 The `Settings` menu entry and Ctrl+, (F6.1) open Settings in a separate native OS window
  titled `Settings`. It has its own title bar and can be moved (also outside the main window),
  resized and closed on its own. It opens at about 560×640 logical pixels, with a minimum size of
  about 420×360. Its content is the tabs of F14. It is an ordinary top-level window: it is not
  kept on top, so it can end up behind the main window, and on Windows it gets its own taskbar
  button (Q42). Its position and size are not remembered between runs.
- F10.2 The Settings window is not modal. While it is open, the main window works exactly as it
  does when Settings is closed: all keyboard commands (navigation, Tab, marking, F5-F8, quick
  search, Ctrl+PageUp, Ctrl+PageDown, Ctrl+\, the command line), mouse actions, drive selection,
  the operations strip and modal dialogs. Keyboard input goes to whichever window has OS focus.
  Keys pressed in the Settings window never reach the panels, and keys pressed in the main
  window never reach Settings.
- F10.3 There is at most one Settings window. Opening Settings again while it is open (menu entry
  or Ctrl+,) brings the existing window to the front and gives it focus. Its draft (unsaved
  edits and the selected tab) is kept.
- F10.4 The window closes on OK when F6.3/F6.15 succeed, on Cancel, on Esc or Enter (F6.4)
  pressed in the Settings window, and on the window's own close button. The close button acts
  exactly as Cancel: the draft is dropped, the theme is restored and nothing is written.
- F10.5 While the window is open, the live theme preview (F9.3) applies to every open window:
  the main window, the Settings window and the Queue window (F16).
- F10.6 Errors that F6 shows in an Error dialog after the Settings window has closed (F6.7,
  F6.9's OK error, F6.15 step 6) appear as an Error dialog in the main window. If another dialog
  is already open there, the error waits and appears as soon as that dialog closes. Several
  waiting errors appear one after another, in the order they happened.
- F10.7 A modal dialog in the main window (for example Create directory) does not block the
  Settings window, and the Settings window does not block the dialog. As before, Settings cannot
  be opened while a modal dialog is open in the main window (F6.1).
- F10.8 When the app closes (F17), the Settings window closes with it and its draft is dropped
  without saving.
- F10.9 If a second native window cannot be created (egui's embedded-viewport fallback, which is
  also the form headless tests use), the same content appears as a non-modal floating window
  inside the main window. Known limitation of this fallback only (T35): because
  `show_embedded_viewport` does not give Settings its own input stream, F10.2's "keys typed in
  Settings never reach the panels" does not hold there - the root's `handle_keyboard` still runs
  on the shared input, so arrows/Space/Delete/Backspace/Enter typed while a Settings field or
  popup has focus can affect the main panels, and `Popup::is_any_open` sees the root's popups too.
  This path is never taken by the shipped desktop build (eframe always disables viewport
  embedding and installs the real wgpu renderer there, per Q42); it only affects headless tests
  and any environment where a real second OS window genuinely cannot be created. Every other F10
  rule still holds in both forms.

### F11 - Ctrl navigation keys: parent, open, drive root
SPEC item 11 asks for Ctrl+PageUp. Ctrl+PageDown and Ctrl+\ were added at the user's request
(Q53).

Acceptance criteria:
- F11.1 In the active panel, Ctrl+PageUp does exactly what Backspace does (F1.10). It goes to the
  parent directory, the cursor lands on the directory just left, and the marks are cleared.
  Example: in `D:\x\sub`, Ctrl+PageUp shows `D:\x` with the cursor on `[sub]`.
- F11.2 At a drive root Ctrl+PageUp does nothing and shows no error. *(F23.15: at the root of a
  network share it goes to the server's share list instead, like Backspace.)*
- F11.3 Ctrl+PageUp, Ctrl+PageDown and Ctrl+\ are ordinary commands: each ends a Shift sweep
  (F7.4), closes an open quick search first (F8.11), and is ignored while a modal dialog is open.
  Each also works while the command line has focus (F12.3); the field keeps its text and its
  focus. They act on the main window's active panel only. Pressed in the Settings or Queue window
  they do nothing (F10.2).
- F11.4 Unchanged: PageUp and PageDown (F1.8), Shift+PageUp and Shift+PageDown (F7.3), and Ctrl+,
  (F6.1). Ctrl+Shift+PageUp, Ctrl+Shift+PageDown, Ctrl+Shift+\, Alt+PageUp, Alt+PageDown and
  Alt+\ do nothing new. A `\` typed without Ctrl is ordinary text and starts the command line
  (F12.2). AltGr is reported as Ctrl+Alt on Windows, so a `\` typed with AltGr (for example on a
  Slovak or Czech layout) is never taken as Ctrl+\.
- F11.5 Ctrl+PageDown does exactly what Enter does on the cursor row (F1.10):
  - on a directory row it opens that directory, with the cursor on row 0 and the marks cleared;
  - on `[..]` it goes to the parent, with the cursor on the directory just left;
  - on a file, or in an empty panel, it does nothing.
  Examples: in `D:\x` with the cursor on `[sub]`, Ctrl+PageDown shows `D:\x\sub` with the cursor
  on row 0; with the cursor on `a.txt`, nothing changes. With a quick search open, it closes the
  search and then opens the cursor's directory, the same result as Enter (F8.10).
- F11.6 Ctrl+\ goes to the root of the active panel's drive, exactly as `cd \` does (F12.6,
  F12.7): the marks are cleared, and if the current directory is a direct child of the root, the
  cursor lands on the directory just left, otherwise on row 0. At a drive root it does nothing and
  shows no error. If the root cannot be read, the panel stays where it is and the F1.11 error is
  shown. Examples: in `D:\x\sub`, Ctrl+\ shows `D:\` with the cursor on row 0; in `D:\x`, it
  shows `D:\` with the cursor on `[x]`.

### F12 - `cd` command line
A one-line command line in the main window that understands one command, `cd`. The trigger, key
routing and `cd` rules are our own design, confirmed by the user (Q47, Q48).

Acceptance criteria:
- F12.1 A command line runs across the full width of the main window, below both panels and
  above the operations strip. It is always visible *(changed by F29: it is hidden while its text is empty and it does not have focus, F29.1)* and one line high. It shows the prompt
  `<active panel path>>` (for example `D:\Code\proj>`) followed by a text field that fills the
  rest of the width. The prompt follows the active panel, so after Tab it shows the other
  panel's path.
- F12.2 Starting to type: while no modal dialog and no quick search is open and the command line
  does not have focus, typing a character that is not whitespace, without Ctrl or Alt held,
  gives the command line keyboard focus and adds the character to the end of its text. Shift
  and AltGr characters count. The text cursor goes to the end, and the rest of that frame's
  typing also goes into the field. Space alone still toggles the mark (F1.12), and Alt+typing
  still starts a quick search (F8.1). Clicking the field also gives it focus. Example: with the
  panels focused, typing `cd src` fills the field with `cd src`.
- F12.3 While the field has focus, keys go to the field and never to the panels. This covers
  typing, Backspace, Delete, the arrows, Home/End, Space, Insert and the F-keys, so for example
  Delete never deletes files and Backspace never goes up. The exceptions keep their panel
  meaning: Tab (F1.9; the field keeps its text and its focus), Ctrl+PageUp, Ctrl+PageDown and
  Ctrl+\ (F11; they act on the active panel's cursor and path, not on the field), and Ctrl+,
  (F6.1). Enter and Esc work as in F12.4 and F12.5. No quick search starts while the field has
  focus. Clicking a panel row gives focus back to the panels and keeps the text.
  *(F20.1: Alt+F1 and Alt+F2 are also exceptions. They open the drive menu, and the field keeps
  its text and focus. F22.1: F3 and F4 stay with the field and open nothing.)*
  *(F28.2: Ctrl+F3, Ctrl+F4, Ctrl+F5 and Ctrl+F6 are exceptions too. They sort the active panel,
  and the field keeps its text and its focus, Q140.)*
  *(F30.3: Ctrl+Up and Ctrl+Down are exceptions too. They open the command history popup, and
  the field keeps its text and its focus. They no longer move the field's text cursor to the
  start or the end. While the popup is open, F30.6 decides where each key goes.)*
- F12.4 Esc clears the field and gives focus back to the panels. Enter on an empty or
  whitespace-only field gives focus back to the panels and does nothing else.
- F12.5 Enter runs the command and gives focus back to the panels. After trimming, the text must
  start with the word `cd`, in any letter case. Accepted forms:
  - `cd <path>`;
  - `cd..` and `cd\…` written without a space, as in cmd.exe (`cd..` = `cd ..`, `cd\x` =
    `cd \x`);
  - `cd /d <path>`: the `/d` switch, in any case, is accepted and ignored;
  - `cd` alone: does nothing, and the field is cleared.
  Any other text gives an Error dialog
  `Unknown command "<first word>". Only "cd <path>" is supported.` and the text stays.
  *(Changed by F21: any other text is now run in the terminal (F21.1), and the `Unknown command`
  error no longer exists. The `cd` forms above are unchanged.)*
- F12.6 The path is trimmed, one pair of surrounding double quotes is removed, and `/` counts as
  `\`. It is resolved against the active panel's path, like cmd.exe but with no per-drive
  current directory:
  - `D:\x\y` (absolute): used as is;
  - `D:` or `D:\`: the drive root `D:\`;
  - `D:x`: `D:\x` (drive-relative paths start at the drive root);
  - `\x`: `x` on the active panel's drive, and `\` alone is that drive's root;
  - `x\y`, `.`, `..`, `..\..`: relative to the active panel's path;
  - `.` and `..` components are resolved without touching the disk, and `..` at a root stays at
    the root;
  - `\\server\share\…` (UNC): error `Network paths are not supported.` *(Changed by F23: a UNC
    path now opens that share, F23.1. This error no longer exists. On macOS and Linux, `/` is not
    turned into `\`, see F23.12, which is the later pass, Q81.)*
  A trailing `\` is dropped except on a drive root. The resolved path keeps the letter case the
  user typed.
- F12.7 Success: the active panel shows the resolved directory. If that is the parent of the
  current directory, the cursor lands on the directory just left (as in F1.10). Otherwise it is
  on row 0. Marks are cleared, an open quick search is closed, a Shift sweep ends, and the field
  is cleared.
- F12.8 Failure: the active panel does not change, the text stays in the field, and an Error
  dialog says:
  - `The directory "<path>" does not exist.` when nothing exists at the resolved path;
  - `"<path>" is not a directory.` when it is a file;
  - `Cannot open "<path>": <reason>` when it exists but cannot be read (F1.11).
- F12.9 Examples, with `D:\Code\proj` active, containing the directory `src` and the file
  `a.txt`, and with `C:\Program Files` existing:
  - `cd src` -> `D:\Code\proj\src`, cursor on row 0;
  - `CD ..` and `cd..` -> `D:\Code`, cursor on `[proj]`;
  - `cd \` -> `D:\`; `cd\Code` -> `D:\Code`;
  - `cd "C:\Program Files"`, `cd C:/Program Files` and `cd /d C:\Program Files` -> `C:\Program Files`;
  - `cd c:` -> `c:\`;
  - `cd ..\..\..\..` -> `D:\`;
  - `cd nosuch` -> `The directory "D:\Code\proj\nosuch" does not exist.`;
  - `cd a.txt` -> `"D:\Code\proj\a.txt" is not a directory.`;
  - `cd \\srv\share` -> `Network paths are not supported.`; *(Changed by F23: it opens the share,
    see F23.13.)*
  - `dir` -> `Unknown command "dir". Only "cd <path>" is supported.`; `cdx` -> the same message
    with `"cdx"`.
  *(Changed by F21: `dir` and `cdx` now run in the terminal, F21.9. Every `cd` example above is
  unchanged.)*
- F12.10 The command line exists only in the main window and uses the theme's colours (F9.1). It
  cannot be used while a modal dialog is open.

### F13 - Atomic theme switching
Acceptance criteria:
- F13.1 A theme change becomes visible in one step. The first frame painted after the change
  shows only the new theme's colours in every open window, and no painted frame ever mixes old
  and new colours. This covers every way the theme being shown can change:
  - OK in Settings with another theme selected;
  - every live-preview change in the Settings window: combo selection, New, Delete and colour
    edits (F9.3-F9.7);
  - Cancel, Esc or the close button restoring the old theme (F6.3, F10.4);
  - an OS light/dark switch while `System` is shown (F9.11).
  The main window and the Settings window are updated in the same event-loop iteration. They are
  two OS windows, so they are not guaranteed to reach the screen on the same display refresh
  (Q45).
- F13.2 Test form: in a headless frame in which the theme being shown changes from `Light` to
  `Dark`, the frame's final output contains a rectangle filled with `Dark`'s `background` and one
  filled with `Dark`'s `list_background`. It contains no rectangle filled with `Light`'s
  `background` or `list_background`.
- F13.3 Frames in which the theme does not change are drawn in a single pass, as today. The
  extra pass only happens on the frame of a change.
- F13.4 Keyboard and mouse input is handled exactly once per frame, even on a frame that is
  drawn twice. For example, ArrowDown pressed in the same frame as an OS theme switch moves the
  cursor by exactly one row, and a Shift sweep (F7.4) is not ended by the second pass.
- F13.5 Theme behaviour is otherwise unchanged (F9.1-F9.13). The native title bars are drawn by
  Windows and follow the Windows setting, not the app theme (Q45).

### F14 - Settings tabs
Acceptance criteria:
- F14.1 The Settings window has, top to bottom:
  - a row of tabs, `General`, `Panels`, `Theme` and (from F21/F22) `Programs`, with the selected
    tab highlighted;
  - the selected tab's content, which scrolls when it is taller than the window;
  - the error line (hidden when empty);
  - OK and Cancel.
  The error line and the buttons are outside the scrolling area and are the same on every tab.
- F14.2 Tab contents:
  - `General`: an `On close` group with the checkbox
    `Ask for confirmation before closing when no operation is running` (F17.6), then the
    `Settings file` section (F6.12).
  - `Panels`: a `Drive selector` group with the radio buttons `Drop-down list` and `Buttons`
    (F18.1), then the `Quick search` radio buttons (F8.12).
  - `Theme`: the theme editor (F9.3-F9.7).
  - `Programs` (F21, F22): a `Terminal` group (F21.7), then a `Viewer (F3)` and an `Editor (F4)`
    group (F22.7). The tab comes after `Theme`, so the first three tabs keep their places (Q76).
    No OK error belongs to it, so F14.4 does not change.
- F14.3 The window opens on `General` every time it opens (an already open window keeps its tab,
  F10.3). Clicking a tab only changes what is shown. Edits made on any tab are kept while
  switching tabs. One OK applies the edits of all tabs, and Cancel drops them all (F6.3). There is
  no keyboard shortcut for switching tabs.
- F14.4 When OK fails, the window switches to the tab that holds the problem and shows the
  message in the error line. Theme name errors (F9.6) switch to `Theme`. Settings-folder errors
  (F6.15 steps 1-4) switch to `General`.
- F14.5 The tabs only group the controls. The settings file layout does not change: for example,
  `[quick_search]` stays its own table even though it is shown on `Panels`.

### F15 - One-line operations strip
Acceptance criteria:
- F15.1 The operations strip (F3.5) is always exactly one line high, whatever the number of
  queued jobs. It never lists queued jobs one per line. It is still hidden when there is nothing
  to show (F3.6).
- F15.2 The line shows, from left to right:
  - with a job running and no conflict pending: the operation (`Copying`, `Moving`, `Deleting`),
    the current file name, `<done> / <total> files` (`items` for delete), a progress bar with the
    percentage (F3.6) and `Cancel`. Before the first progress report it shows
    `<operation> starting...` and `Cancel`;
  - with a conflict pending (F3.8): `"<dest path>" already exists` and the buttons Overwrite,
    Skip, Overwrite all, Skip all and Cancel job, in place of the progress part;
  - with no job running: the latest finished summary (F3.10), either `Copy finished` (hidden
    after about 3 s), or `Copy finished with N error(s)` in the `error_text` colour followed by
    `Details` (opens the Queue window, F16.1) and `Dismiss`. The error list is not expanded
    inside the strip; the Queue window shows it (F16.5). While a job runs, the running job takes
    the line, and an older errored summary is still shown in the Queue window until dismissed;
  - at the right end, always: the button `Queue: N` (F15.3).
  A file or destination name that does not fit is cut off with an ellipsis. The buttons and the
  queue count always stay visible.
- F15.3 `N` is the number of jobs waiting to start. The running job is not counted, and
  `Queue: 0` is shown when nothing is waiting. Example: with one copy running and 30 more
  waiting, the strip shows `Queue: 30`, and it is the same height as with `Queue: 0`. Removing
  a queued job (F16.3), or the next job starting, lowers N at once.
- F15.4 Clicking `Queue: N` opens the Queue window (F16.1).
- F15.5 Updates as in F3.6: at least 10 times per second while bytes are moving.

### F16 - Queue window
Acceptance criteria:
- F16.1 Clicking `Queue: N` or `Details` in the strip opens a separate native OS window titled
  `Queue`. These two buttons are the only way to open it; there is no menu entry (Q50). It is
  non-modal in the same way as Settings (F10.2): the main window keeps working, and keys pressed
  in one window never reach the other. It is an ordinary top-level window like Settings (F10.1).
  There is at most one Queue window, and clicking again brings it to the front. It opens at about
  640×480 and can be moved and resized. In the embedded fallback it is a floating window inside
  the main window (as F10.9).
- F16.2 A `Running` section, while a job runs, shows:
  - `<Operation> <N> item(s)`, for example `Copy 3 item(s)`;
  - `From: <source folder>` and then the source names, one per line;
  - `To: <destination>` (copy and move only);
  - `Current: <full path of the current file>`;
  - `<done> / <total> files` (`items` for delete);
  - `<bytes done> / <bytes total> bytes`, with thousands separators (copy and move only);
  - a progress bar with the percentage, and `Cancel`.
  With a conflict pending, the F3.8 text and its five buttons are shown here too. Answering in
  either window clears the prompt in both.
- F16.3 A `Queued (N)` section lists every waiting job in FIFO order, numbered from 1. Each entry
  has the same `<Operation> <N> item(s)`, `From:`, source-name and `To:` lines, and a `Remove`
  button. `Remove` cancels that job before it starts: it leaves the list, never runs, and N drops
  by one here and in the strip.
- F16.4 With nothing running, nothing queued and no finished summary, the window shows
  `No operations are running or queued.` The window stays open when the queue becomes empty.
- F16.5 A `Last finished` section, while a finished summary exists (F3.10), shows the summary text
  and, for a job with errors, every error as `<path>: <error>`, one per line, then `Dismiss`.
  `Dismiss` removes the summary here and in the strip.
- F16.6 The content scrolls, so every queued job can be seen (for example all 30 of 30). It
  updates live at the strip's rate (F15.5).
- F16.7 The window closes with its close button or with Esc pressed in it. It also closes with
  the app (F17), without asking.
- F16.8 The window only shows and controls existing jobs. It never starts new ones.

### F17 - Close confirmation
Acceptance criteria:
- F17.1 A request to close the main window (its close button, Alt+F4, or Close from the taskbar)
  goes through F17.2-F17.4 instead of closing at once. An **operation is in progress** when a
  job is running (including one waiting at a conflict prompt) or at least one job is queued.
- F17.2 Operation in progress: a modal dialog titled `Close` always asks
  `A file operation is still in progress. Closing now cancels it and all queued operations. Close anyway?`
  with `Yes` and `No`. It has no "don't ask again" option, and the setting (F17.6) does not
  affect it.
- F17.3 No operation in progress and the setting on (the default): a modal dialog titled `Close`
  asks `Do you really want to close Commander?`, with a `Don't ask again` checkbox (unticked)
  and `Yes` and `No`.
- F17.4 No operation in progress and the setting off: the app closes at once, with no dialog.
- F17.5 Esc = No in both dialogs. Enter picks the dialog's default button, which is also the
  focused button when the dialog opens:
  - in F17.2's dialog (operation in progress) the default is **No**, so Enter closes the dialog
    and the app keeps running;
  - in F17.3's dialog the default is Yes, as for every other dialog.
  *(F32: Tab and Shift+Tab move the focus between the dialog's controls, and Enter presses the
  focused button. "Default" above is the button focused when the dialog opens, and what Enter
  does while no button has focus.)*
  No closes the dialog and the app keeps running unchanged. Yes closes the app. After F17.2's
  Yes, the running job is cancelled as in F3.9 (its partly written file is removed), and queued
  jobs never start. Completed files are kept.
- F17.6 The setting is `general.confirm_exit` (default `true`). It is shown on the Settings
  `General` tab (F14.2). Yes with `Don't ask again` ticked sets it to `false` and saves the
  settings file (F6.5) before closing. Ticking the checkbox and then pressing No (or Esc) changes
  nothing. Ticking the setting again in Settings brings the question back.
- F17.7 If that save fails, the app still closes, and the question is asked again next time. A
  settings-save failure never blocks the exit (Q51).
- F17.8 A close request while another modal dialog is open in the main window cancels that dialog
  (as Esc would) and shows the confirmation instead, or closes at once under F17.4. A close
  request while the confirmation is already open changes nothing.
- F17.9 Whether an operation is in progress is decided when the close is requested. If the job
  ends while F17.2's dialog is open, the dialog stays as it is.
- F17.10 Closing the Settings or Queue window never asks, and it only closes that window (F10.4,
  F16.7). When the app closes, both windows close with it, and an open Settings draft is dropped
  (F10.8).
- F17.11 Examples (`tests/app.rs`, with a tempfile settings location):
  - no jobs and default settings: a close request opens the F17.3 dialog. Yes with
    `Don't ask again` ticked approves the close, and the saved file has `confirm_exit = false`;
  - then a close request with no jobs closes at once;
  - with `confirm_exit = false` and one queued job: the F17.2 dialog opens;
  - No in either dialog: the app keeps running and nothing is saved.

### F18 - Drive buttons instead of the drive combo box
Acceptance criteria:
- F18.1 The setting `panels.drive_selector` is `"combo"` (the default: the F1.15 combo box,
  unchanged) or `"buttons"`. It is chosen on the Settings `Panels` tab with the radio buttons
  `Drop-down list` and `Buttons`. It takes effect on OK, with no live preview, in both panels at
  once.
- F18.2 In buttons mode, each panel shows one button per local drive above its path header. The
  drives are the same list as F1.15, in drive-letter order, and each button is labelled with the
  letter and a colon (`C:`, `D:`). The combo box is not shown. The button of the drive the panel
  is on is drawn selected (the `accent` highlight). There are no other buttons in the row: no
  `\`, no `..`, no volume label and no free space (Q52).
- F18.3 Clicking a drive button does what choosing that drive in the combo box does (F1.15): that
  panel goes to the drive root. This includes the current drive's button.
- F18.4 When the buttons do not fit on one line of the panel's width, they wrap onto more lines.
  No button is cut off or hidden, and there is no horizontal scrolling. The file table takes the
  remaining height.
- F18.5 The drive list is read at startup, when buttons mode is switched on, and each time the
  main window regains focus (for example after plugging in a USB drive while another window was
  active). If a drive has disappeared when its button is clicked, the F1.11 error is shown, the
  panel stays where it is, and the list is read again.
- F18.6 The buttons never take keyboard focus: after clicking one, Tab still switches panels
  (F1.9).
- F18.7 Storage: `[panels]` with `drive_selector = "buttons"`. Any other value makes the file
  invalid (F6.6). A file without it loads as `"combo"`.
  *(F26: with drive icons on, each drive's OS icon comes before its label, in the combo box, its
  list, the drive buttons and the drive menu.)*

### F19 - Refreshed built-in themes and rounded corners
`Light` and `Dark` get new colours, and a third built-in theme, `Warm Paper`, is added. The whole
app gets moderately rounded corners, and all spacing stays unchanged. Source: 2.18.

Acceptance criteria:
- F19.1 The built-in themes have exactly these values (the F9 table shows the same ones). In the
  Source column, "mockup" means the approved mockup gave the value, and "derived" means it was
  derived per F19.4 (Q63).

  | Role | Light | Dark | Warm Paper | Source |
  |---|---|---|---|---|
  | `background` | `#F6F4F0` | `#14161B` | `#F2EEE6` | mockup |
  | `text` | `#2B2824` | `#E7E4DD` | `#332B22` | mockup |
  | `muted_text` | `#716C62` | `#9A9690` | `#86796A` | mockup |
  | `active_header` | `#2F55D4` | `#37D6C4` | `#6D28D9` | derived |
  | `list_background` | `#FFFFFF` | `#20232B` | `#FFFDF8` | mockup |
  | `list_stripe` | `#F9F7F3` | `#252830` | `#F9F5EC` | derived |
  | `cursor_background` | `#EAF0FE` | `#1B3732` | `#F1EBFE` | mockup |
  | `cursor_text` | `#1E3A8A` | `#BFF7EE` | `#4C1D95` | mockup |
  | `marked_text` | `#B4473D` | `#F0847A` | `#C2483D` | mockup |
  | `accent` | `#4C6FEF` | `#37D6C4` | `#6D28D9` | mockup |
  | `widget_background` | `#EAE6DF` | `#2A2E37` | `#E6E0D5` | derived |
  | `dialog_background` | `#FCFBF8` | `#23262E` | `#FBF8F2` | derived |
  | `border` | `#E6E1D7` | `#2E323C` | `#E8E1D2` | mockup |
  | `error_text` | `#B4473D` | `#F0847A` | `#B03E33` | derived (Light/Dark: the mockup's marked/error colour) |

  Also derived, by the T47 rule (it is not a role): `on_accent` is `#FFFFFF` for `Light`,
  `#20232B` for `Dark` and `#FFFDF8` for `Warm Paper`. F9.9 picks egui's light base for `Light`
  and `Warm Paper`, and the dark base for `Dark`.
- F19.2 The built-in names, in order, are `System`, `Light`, `Dark` and `Warm Paper`. The names
  `Light` and `Dark` do not change (Q62). A settings file with `active = "Light"` or
  `active = "Dark"` keeps working and shows the new colours. Custom themes keep their stored
  colours.
- F19.3 `Warm Paper` behaves exactly like `Light` and `Dark`:
  - it is listed in the Settings theme combo after `Dark` and before the custom themes (F9.3);
  - selecting it previews it in every open window in one step (F9.3, F13.1);
  - OK saves `active = "Warm Paper"`, and `active = "warm paper"` in the file also selects it
    (F9.8);
  - its colour buttons, name field and `Delete` are disabled, and the F9.5 hint is shown;
  - `New` on it creates `Warm Paper copy` with its values (F9.4);
  - a custom theme named `warm paper` (in any case) gives
    `A theme named "warm paper" already exists` on OK (F9.6);
  - an OS light/dark switch does not change it (F9.11).
  `System` never shows `Warm Paper`. With Windows in dark mode it shows the new `Dark`. In light
  mode, or with no OS report, it shows the new `Light` (F9.2).
- F19.4 The derived roles keep the relationships of the pre-F19 palettes (Q63):
  - `active_header` is `accent` when `accent` reaches 4.5:1 against `background` (`Dark` and
    `Warm Paper`). Otherwise it is a darker shade of the same hue that does reach it. For
    `Light`, `accent` is only 4.0:1, so `active_header` is `#2F55D4`. The pre-F19 `Light` also
    used a slightly darker accent for the header;
  - `list_stripe` is `list_background` moved a few steps toward the canvas (light themes), or a
    few steps lighter (dark theme), like the pre-F19 `#F5F7FA` and `#202020`;
  - `widget_background` is `background` moved about 12-15 steps toward `text`, like the pre-F19
    `#E6E6E6` and `#2D2D2D`;
  - `dialog_background` is a raised surface. In the light themes it is between `background` and
    `list_background`. In the dark theme it is slightly lighter than `list_background`. This is
    the same as the pre-F19 `#FAFAFA` and `#252526`;
  - `error_text` is the mockup's marked/error colour, except in `Warm Paper`. There, `#C2483D` is
    only 4.2:1 on `background`, where the operations strip's error summary and the F8.6 suffix
    are drawn, so it is darkened to `#B03E33`. The pre-F19 `Light` also had an error red a little
    darker than its marked red.

  The following contrast checks hold (WCAG ratio, `theme::contrast_ratio`):

  | Check | Minimum | Light | Dark | Warm Paper |
  |---|---|---|---|---|
  | `text` on `list_background` | 4.5 | 14.7 | 12.4 | 13.7 |
  | `cursor_text` on `cursor_background` | 4.5 | 9.1 | 10.8 | 9.4 |
  | `marked_text` on `list_background` | 4.5 | 5.4 | 6.2 | 4.8 |
  | `error_text` on `background` | 4.5 | 4.9 | 7.1 | 5.1 |
  | `error_text` on `dialog_background` | 4.5 | 5.2 | 6.0 | 5.5 |
  | `active_header` on `background` | 4.5 | 5.7 | 10.0 | 6.1 |
  | `muted_text` on `background` (T48) | 3.0 | 4.8 | 6.2 | 3.7 |
  | Panel scrollbar thumb on its track: `muted_text` on `list_background` (T48, Q68) | 3.0 | 5.2 | 5.3 | 4.2 |
  | `on_accent` on `accent` (T47) | 4.5 | **4.35** (below, Q61) | 8.7 | 7.0 |
  | Selected text in a focused field: `cursor_text` on `cursor_background` (T54) | 4.5 | 9.1 | 10.8 | 9.4 |
  | Highlighted item in an open combo list: `on_accent` on `accent` (T54) | 4.5 | **4.35** (below, Q61) | 8.7 | 7.0 |
  | Focused field border and caret: `cursor_text` on `widget_background` (T54) | 3.0 | 8.3 | 11.5 | 8.3 |

  The last three rows are the colours T54 sets, scoped, on text fields and combo lists (5.7,
  Q59). The first two use the same pairs as the cursor row and the T47 row, so they have the same
  values. They are listed separately because they cover different widgets. Before T54, egui drew
  both with its base `selection.stroke` on `accent`, at 1.91, 1.31 and 1.17:1, and nothing
  checked that. The border row uses the 3:1 guideline for non-text UI, as T48 does. T54's tests
  check these three rows; T49's do not.
  The panel scrollbar row was added with Q68, when the track became `list_background`. T51's
  tests check it. The `muted_text` on `background` row still applies, because muted text is
  still drawn on the canvas (the inactive path header, hints).
- F19.5 Corner radii. There are two app-wide constants, the same in every theme (built-in and
  custom): `CONTAINER_RADIUS` = 8 px and `CONTROL_RADIUS` = 4 px. These are recommended values,
  to be confirmed (Q60).
  - Container radius:
    - every modal dialog: Error, Create directory, Copy, Move, Delete and the close
      confirmation;
    - combo-box lists and tooltips;
    - the embedded `egui::Window` fallback of the Settings and Queue windows (F10.9);
    - each panel's file table area (its `list_background` surface).
  - Control radius:
    - every button: the menu bar's `Settings`, dialog buttons, the operations strip's buttons and
      `Queue: N`, `New`/`Delete`, and the Queue window's buttons;
    - the drive buttons and Settings tabs (selectable labels), including the selected `accent`
      fill;
    - the drive and theme combo boxes;
    - every text field: the command line, dialog fields and Settings fields;
    - checkboxes;
    - the progress bars in the operations strip and the Queue window;
    - scroll bars, both track and thumb.
  - Exception: the Theme tab's colour-picker buttons (T57, Finding 10). egui 0.36.2's
    `color_edit_button_srgb`/`color_button` (`widgets/color_picker.rs`) paints the swatch's own
    fill with a hardcoded radius of 0 and clamps its border's radius to `at_most(2)` (so the
    border, at least, does follow a SMALLER setting - it just can't reach 4px), regardless of
    `visuals.widgets.*.corner_radius` - so the swatch never reaches the 4px control radius. This
    is a known, accepted egui limitation, not something this app's own styling code controls; a
    custom swatch widget to force the full control radius was considered and rejected as not
    worth the upkeep for a 2px cosmetic difference. **Fixed upstream in egui 0.37.0** (`color_button`
    there uses the full `visuals.corner_radius` for both the fill and the border) - drop this
    exception, and restore colour-picker buttons to the control-radius list above and in `palette.rs`'s
    `CONTROL_RADIUS` doc comment, whenever this project upgrades past 0.36.x.
  - A panel's table area keeps its rounded bottom corners when rows reach its bottom edge. No
    stripe, cursor-row fill, hover tint or scroll-bar thumb shows a square corner outside the
    rounded edge (5.6). This holds whether or not the list scrolls: both bottom corners are
    rounded, and the scroll bar does not square off the bottom-right one (Q68). No row fill
    (stripe, cursor row, hover tint) shows outside the table area's left or right edge.
- F19.6 These are not rounded:
  - the table rows inside the table area (cursor row, stripes, hover tint) and the column header
    row;
  - the panel divider and separators;
  - radio buttons, which stay circles;
  - the full-width backgrounds of the menu bar, command-line bar and operations strip (Q65);
  - the native Settings and Queue windows and their title bars, which Windows draws.
- F19.7 Spacing does not change. No spacing, padding, gap, margin, size or position changes
  anywhere. At the same window size, every widget and panel takes exactly the same rectangle as
  before F19. Examples: the two table areas, the path headers, the drive combo or drive buttons,
  the command-line field, the menu bar's `Settings` button, the operations strip's controls, and
  a dialog's text field and buttons. Only corner shapes and colours differ.
  *(F26 makes one deliberate exception: with drive icons on, each drive button is wider by its
  icon slot and gap. Its height does not change, and the closed drive combo keeps its rect
  exactly. See F26.8 and Q123.)*
  *(F29 makes a second deliberate exception: while the command line is hidden, the panels take
  its space, so both table areas and their status lines reach further down by the row's height.
  See F29.4 and Q144.)*
- F19.8 The radii are in place from the first painted frame. They are the same before and after
  any theme change, so F13's one-step switching is not affected. A custom theme gets the same
  radii as the built-ins.

### F20 - Alt+F1 / Alt+F2 drive menu
Opens a panel's drive selector from the keyboard, in both drive-selector modes (F18). Source:
2.19. The details are assumptions (Q70, Q71).

Acceptance criteria:
- F20.1 Alt+F1 opens the **drive menu** of the left panel, and Alt+F2 the drive menu of the
  right panel. This works whichever panel is active, and in both drive-selector modes (F18.1).
  - Only Alt alone counts. Plain F1/F2, Shift+Alt+F1/F2 and Ctrl+Alt+F1/F2 (AltGr) do nothing.
  - Opening the menu changes nothing else. The active panel, both cursors, the marks and the
    paths stay as they are.
  - Like any other command, it ends a Shift sweep (F7.4) and closes an open quick search first
    (F8.11). It never starts a quick search (F8.1).
  - It also works while the command line has focus. The field keeps its text and its focus
    (F12.3), and while the menu is open it gets the keys (F20.3).
  - It is ignored while a modal dialog is open. Pressed in the Settings or Queue window, it does
    nothing (F10.2).
- F20.2 Look and place: a popup list drawn over the panel.
  - Its top-left corner is at the bottom-left corner of that panel's drive selector: directly
    below the drive combo box in combo mode, or below the drive-buttons row in buttons mode.
  - It lists the local drives, read when the menu opens. This is the F1.15 list; in buttons mode
    `drives` is refreshed at the same time (F18.5). The drives are in drive-letter order and are
    labelled `C:`, `D:`, as in the combo box.
    *(F31: a drive with a volume label is shown as `C: Data` in the menu, F31.2.)*
  - One entry is highlighted, the same way as the current item of an open drive combo: an
    `accent` fill with `on_accent` text (5.7). When the menu opens, that is the panel's current
    drive, or the first entry if the current drive is not listed.
  - It is drawn on top like the combo list, so nothing else moves or changes size (F19.7). It
    has the container radius (F19.5).
  - If it is taller than the room below its top edge, it scrolls, and the highlighted entry is
    always in view.
  - If no drives are found, the menu does not open.
- F20.3 Keys while the menu is open (main window):
  - Up/Down highlight the previous/next entry and stop at the first/last one (no wrap-around);
  - Home/End highlight the first/last entry;
  - Enter chooses the highlighted entry (F20.4);
  - a letter key `A`-`Z` with no modifier chooses that drive at once if it is listed, and
    otherwise does nothing;
  - Esc closes the menu and changes nothing else;
  - Alt+F1/Alt+F2: the menu's own panel's key closes it (as Esc). The other panel's key moves
    the menu to the other panel, with the highlight worked out again (F20.2);
  - every other key, and all typed text, does nothing while the menu is open: no panel command,
    no quick search, no command-line typing and no dialog.
  Alt+F4 still asks to close the window (F17), and that closes the menu (F20.5).
- F20.4 Choosing an entry (Enter, its letter, or a click on it) closes the menu. Then it does
  what choosing that drive in the combo box does (F1.15, F18.3): the panel becomes the active
  panel and goes to the drive root, with the cursor on row 0 and the marks cleared.
  - If the panel is already exactly at that root (compared as `same_folder` does, F6.14), only
    the menu closes.
  - If the drive cannot be read, the F1.11 error is shown, the panel stays where it is, and the
    drive list is read again (F18.5).
- F20.5 The menu also closes, with no change, in two more cases:
  - a mouse click anywhere outside it (that click then also does what it normally does);
  - a modal dialog opening in the main window, for example the F17 close confirmation or a
    waiting F10.6 error.
  At most one drive menu is open at a time.
- F20.6 Examples, with the drive list `C:\ D:\ E:\`, the left panel in `D:\x`, the right panel in
  `C:\`, and the right panel active. The results are the same in combo mode and in buttons mode.
  - Alt+F1 opens the left panel's menu with `D:` highlighted. The right panel stays active.
  - Then Down, Enter: the left panel shows `E:\` with the cursor on row 0, and the left panel is
    active.
  - Alt+F1, Up, Up, Up: `C:` is highlighted (it stops at the top). Esc: nothing has changed.
  - Alt+F1, `c`: the left panel shows `C:\`. Alt+F1, `z`: nothing happens and the menu stays
    open.
  - Alt+F2, Enter (the right panel is already at `C:\`): the menu closes and nothing else
    changes.
  - Alt+F1, then Alt+F2: the menu moves to the right panel with `C:` highlighted. Alt+F2 again
    closes it.
  - Alt+F1 with a quick search open: the search closes and the menu opens.
  - Alt+F1 with the command line focused and `dir` typed: the menu opens. Down moves the
    highlight, not the field's text cursor. Esc closes the menu, and the field still has focus
    and the text `dir`.
  - With the F7 dialog open, Alt+F1 does nothing.

### F21 - Run command-line commands in a terminal
The command line (F12) runs any text that is not a `cd` command in a terminal window. Source:
2.20. The mechanism is in 5.8 "Launching" (Q72-Q75).

Acceptance criteria:
- F21.1 Enter in the command line (F12.5) puts the trimmed text into one of three cases:
  - empty or whitespace only: as F12.4 (focus goes back to the panels and nothing else
    happens);
  - a `cd` command, meaning one of the F12.5 forms (`cd`, `cd <path>`, `cd..`, `cd\…`,
    `cd /d <path>`, with the word `cd` in any case): handled exactly as in F12.5-F12.9,
    including the error dialogs. It is never sent to the terminal, even when its path does not
    exist;
  - anything else: run in the terminal (F21.2-F21.6). This replaces F12.5's `Unknown command`
    error, which no longer exists.
  In every case the field gives focus back to the panels (F12.5).
  *(F30.1: before any of this, a submitted text that is not empty after trimming is recorded in
  the command history.)*
- F21.2 The terminal opens a new window of its own and runs the command there.
  - Its working directory is the active panel's path.
  - The command is the trimmed field text exactly as typed. The app does not quote, split or
    expand it; the terminal's shell interprets it.
  - The app does not capture, show or wait for the output.
- F21.3 Default terminal (the `Terminal` `Program:` setting is empty, F21.7):
  - the program is the command interpreter named by the `ComSpec` environment variable, or
    `cmd.exe` when `ComSpec` is not set;
  - it is started as `<ComSpec> /K <command>` in a new console. `/K` runs the command and then
    keeps the window open at a prompt in that folder, so the output stays readable;
  - Windows shows the new console in the user's default terminal application. On Windows 11 that
    is the one chosen under Settings > System > For developers > Terminal (Windows Terminal,
    Windows Console Host, or "Let Windows decide"). On Windows 10 it is Windows Console Host
    (Q73).
- F21.4 Custom terminal (the setting is not empty):
  - the program is started with the `Arguments:` setting as its arguments, where every
    `{command}` is replaced by the command text, verbatim. If the arguments contain no
    `{command}`, a space and the command are appended;
  - the program text is trimmed, and one pair of surrounding double quotes is removed;
  - a name without a folder (`pwsh.exe`, `wt.exe`) is looked up the way Windows' `start` command
    looks it up (including `PATH`). Environment variables in the setting are not expanded;
  - a console program gets its own new console window. A windowed program (such as `wt.exe`)
    shows its own window.
- F21.5 Once the terminal has been started, the field is cleared (as F12.7 does for `cd`), an
  open quick search is closed, and a Shift sweep ends, as in F12.7. Nothing else changes:
  - the panels are not refreshed (Q16), so files the command creates appear after the next
    refresh or navigation;
  - the terminal is independent of the app. Closing the app does not close it, and F17 does not
    count it as an operation in progress.
- F21.6 Failures:
  - If the app cannot start the hidden command interpreter it launches through (5.8
    "Launching"), for example because `ComSpec` names a missing file, an Error dialog says
    `Cannot start "<ComSpec path>": <reason>`. The text stays in the field (as in F12.8).
  - If a custom terminal program cannot be found or started, Windows reports it with its own
    message (Q74). The app shows nothing more, and the field has already been cleared.
  - A command that starts and then fails (an unknown command, a non-zero exit code) is reported
    by the terminal in its own window, not by the app.
- F21.7 Settings: the `Programs` tab (F14.2) has a `Terminal` group with:
  - `Program:`, a text field, empty by default, which means the default terminal (F21.3). While
    it is empty it shows the grey hint `System default (cmd.exe in the Windows default terminal)`;
  - `Arguments:`, a text field with the default `/K {command}`. It is used only with a custom
    program, and it is disabled while `Program:` is empty;
  - the line `{command} is replaced by the text typed in the command line. When no quick search
    or dialog is open, start typing in a file panel to open the hidden command line. Ctrl+Up or
    Ctrl+Down opens it too, showing its command history.` *(T103, Finding 17: the second sentence
    points at the hidden command line (F29.1), since typing (F12.2) and Ctrl+Up/Ctrl+Down (F29.2,
    F30.3) are the only ways in while it has no text and no focus. T105, Finding 19: the third
    sentence names the other way in, and that it opens with the history popup shown (F30.3),
    since both keys do this from the panels.)*
  Changes take effect on OK (F6.3), from the next command on. Nothing is checked on OK, so a
  program that does not exist only shows up when a command is run (F21.6).
- F21.8 Storage: the `[programs]` table, with `terminal` (default `""`) and `terminal_arguments`
  (default `"/K {command}"`). Any string is valid. A value that is not a string makes the file
  invalid (F6.6). Missing keys take their defaults.
- F21.9 Examples, with `ComSpec = C:\Windows\system32\cmd.exe` and the active panel at
  `D:\Code\proj`, which contains the directory `src`. Tests use a recording launcher (5.8).
  - `dir /b`: the terminal is started as `C:\Windows\system32\cmd.exe /K dir /b` in
    `D:\Code\proj`, and the field is cleared.
  - `  git status  `: `/K git status`.
  - `dir & pause`: `/K dir & pause`. The `&` reaches the terminal's shell, which runs both
    commands.
  - `cdx`: `/K cdx`.
  - `notepad a.txt`: `/K notepad a.txt`. Notepad opens, and the terminal window stays at its
    prompt.
  - `cd src`, `CD ..` and `cd \`: as in F12.9. Nothing is started.
  - `cd nosuch`: the F12.8 error. Nothing is started.
  - Custom program `pwsh.exe` with arguments `-NoExit -Command {command}`, and the command
    `Get-ChildItem`: `pwsh.exe -NoExit -Command Get-ChildItem`.
  - Custom program `"C:\Tools\term.exe"` (typed with the quotes) with arguments `-e`, and the
    command `dir /b`: `C:\Tools\term.exe -e dir /b`.
  - The launcher returns an error: the Error dialog shows its message, and `dir /b` stays in
    the field.

### F22 - View (F3) and edit (F4)
F3 and F4 open the file under the cursor in another program. Source: 2.21. F3 and F4 are new
keys in this app (Q69).

Acceptance criteria:
- F22.1 F3 (view) and F4 (edit), with no modifier, act on the active panel's cursor row when it
  is a file.
  - Marks are ignored: with items marked, F3/F4 still use the cursor's file (Q77).
  - On a directory, on `[..]` or in an empty panel, nothing happens and no error is shown.
  - Like other commands, they end a Shift sweep and close an open quick search first (F8.11).
    They are ignored while a modal dialog is open.
  - While the command line has focus, they go to the field and do nothing (F12.3).
  - Shift, Ctrl or Alt with F3/F4 does nothing new. Alt+F4 still closes the window through F17.
    *(Changed by F28: Ctrl+F3 and Ctrl+F4 now sort the active panel by Name and by Ext, F28.2.
    Shift and Alt with F3/F4 still do nothing new.)*
  - Pressed in the Settings or Queue window, they do nothing (F10.2).
  - Enter and double-click on a file still do nothing (F1.10, Q15).
- F22.2 Default (for F3 the `Viewer` setting, for F4 the `Editor` setting, is empty): the file
  is opened with its Windows file association, exactly as a double-click in Explorer opens it.
  So by default F3 and F4 do the same thing (Q78). For a file type with no association, Windows
  does whatever it normally does (usually its "How do you want to open this file?" prompt).
- F22.3 Program files (Q79): with the default setting, some files are not opened, because their
  association would run them instead. These are files whose extension, compared
  case-insensitively, is one of:
  - an entry in `PATHEXT` (when it is not set: `.COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC`);
  - `.msi`, `.scr` or `.lnk`.
  Instead an Error dialog says:
  - F3: `"<name>" is a program and F3 does not run programs. To view it, set a viewer program in Settings > Programs.`
  - F4: `"<name>" is a program and F4 does not run programs. To edit it, set an editor program in Settings > Programs.`
  A custom viewer or editor gets every file, programs included.
- F22.4 Custom program: the program is started with the file's full path as its only argument,
  in quotes, and with the panel's folder as its working directory. The program text is trimmed,
  and one pair of surrounding quotes is removed. It is looked up as in F21.4, with no
  environment-variable expansion. A console program (such as `vim.exe`) gets its own console
  window.
- F22.5 The app does not wait for the program and does not track it:
  - pressing F3 again starts another instance, or does whatever that program does with a second
    file;
  - closing the app does not close the program, and F17 does not count it;
  - the panels are not refreshed afterwards (Q16), so a changed size or date shows after the next
    refresh or navigation.
- F22.6 Errors are shown in an Error dialog in the main window, and the panel does not change:
  - the cursor's file no longer exists (it was deleted outside the app since the last refresh):
    `The file "<path>" does not exist.`;
  - the hidden command interpreter cannot be started: the F21.6 message;
  - a custom program that cannot be found, or a file Windows cannot open: Windows reports it
    with its own message (Q74).
- F22.7 Settings: the `Programs` tab has a `Viewer (F3)` group and an `Editor (F4)` group. Each
  has one `Program:` text field, empty by default, with the grey hint
  `Default application for the file type`. Changes take effect on OK, and nothing is checked on
  OK. Storage: `viewer` and `editor` in the `[programs]` table, default `""`, and any string is
  valid (as F21.8).
- F22.8 Examples, in `D:\x` with `[sub]`, `a.txt`, `b.txt` and `setup.exe`, using a recording
  launcher (5.8):
  - cursor on `a.txt`, F3: `D:\x\a.txt` is opened with its association;
  - F4 with the editor `notepad.exe`: `notepad.exe "D:\x\a.txt"` is started, with the working
    directory `D:\x`;
  - F3 with the viewer `"C:\Program Files\View\v.exe"` (typed with the quotes): the program is
    `C:\Program Files\View\v.exe`;
  - `b.txt` marked and the cursor on `a.txt`: F3 opens `a.txt`;
  - cursor on `[sub]` or `[..]`: nothing happens;
  - cursor on `setup.exe` with default settings: the F22.3 error, and nothing is started. With
    the viewer `notepad.exe`: `notepad.exe "D:\x\setup.exe"`;
  - a quick search `a` open on `a.txt`, then F3: the search closes and `a.txt` is opened;
  - `a.txt` deleted outside the app, then F3: `The file "D:\x\a.txt" does not exist.`;
  - with the command line focused, F3: nothing is opened.

### F23 - Samba (SMB) shares by UNC path
A network share opens when its UNC path is typed into a panel's path header or given to `cd`.
After that it works like a local folder. Source: 2.22. The mechanism is in 5.9 (Q80-Q95). In the
examples, `srv` is a server and `share` one of its shares.

**Scope of this pass (Q81, decided by the user: Windows first).** Shares work on Windows only
(T66-T72). On macOS and Linux a UNC path gives the error in F23.12. Every macOS or Linux
behaviour below is marked "later pass" and is built in the later pass (T73-T75).

Acceptance criteria:
- F23.1 **UNC text.** A typed path is a UNC path when, after trimming and removing one pair of
  surrounding double quotes, it starts with two backslashes. On Windows `/` counts as `\`
  (F12.6), so `//srv/share` is the same. On macOS and Linux only `\\` starts a UNC path, and after
  `\\server\share` both `\` and `/` separate folders.
  (This parsing rule belongs to the pure parser, so it is built and unit-tested on every OS in
  this pass, T66. Opening a share off Windows is the later pass, F23.12.)
  - Form: `\\<server>\<share>[\<folder>...]`. The server is a host name, a full domain name or an
    IPv4 address. Repeated separators count as one.
  - `.` and `..` folders are folded without touching the network. `..` at the share root stays
    at the share root.
  - The share root is written `\\srv\share\`, with a trailing `\`. A trailing `\` is dropped
    everywhere else. The letter case is kept as typed (F12.6).
  - `\\srv` or `\\srv\`, with no share, names a server (changed in the eighth pass):
    - in `cd`, in the path field (F23.2) and as a bookmark (F24.4), it lists the server's shares
      (F23.14);
    - in the Copy/Move target field it is rejected inside the dialog, which stays open:
      `Type a share name after the server, for example \\srv\share.`
  - These are rejected with an Error dialog, and nothing is contacted:
    - `\\` alone, an empty server (`\\\x`), `\\?\...`, `\\.\...`, or a share named `.` or `..`:
      `"<text>" is not a supported network path.`
  - Where UNC text is accepted: `cd` (every F12.5 form, for example `cd /d \\srv\share` and
    `cd "\\srv\my share\x"`), the editable path header (F23.2), and the Copy/Move target field
    for a share that is already open (F23.6).
- F23.2 **Editable path header.** A single click on a panel's path text (not on the drive combo
  or the drive buttons) makes that panel active. The text is replaced by a one-line field in the
  same place and at the same size (F19.7).
  - The field is prefilled with the path as shown (F23.6). All of it is selected, and it has
    keyboard focus. A 1 px `accent` outline shows that it is a field.
  - Enter: the trimmed text is handled exactly like the argument of `cd` in that panel (F12.6,
    F12.7, F23.1), and the field closes. Empty text only closes the field. On failure the
    F12.8/F23.8 Error dialog opens, the panel does not change, and the field is closed.
  - Esc, Tab or a click anywhere else closes the field and changes nothing. Tab also switches
    panels (F1.9).
  - While the field has focus, keys go to the field, as F12.3 says for the command line: no panel
    command, no quick search, no command-line typing, and Alt+F1/Alt+F2, F3 and F4 do nothing.
  - It cannot open while a modal dialog is open, and a dialog that opens closes it. Only one
    path field is open at a time. Opening it closes an open quick search, the drive menu and the
    bookmark popup (F24.8), and
    ends a Shift sweep.
  - It also works for local paths: `D:\x`, `..`, `sub`.
- F23.3 **Opening a share.** When a typed UNC path names a share that is not open yet, the panel
  stays on its current folder while the app connects and reads in the background (F23.9).
  - Meanwhile, the panel's status line (F1.14) shows `Connecting to \\srv\share...` in
    `muted_text`. When the share is already open and only a folder in it is read, it shows
    `Reading \\srv\share\docs...`.
  - The `cd` text is cleared and the field gives focus back to the panels as soon as the request
    starts. An open quick search closes and a Shift sweep ends then too (F12.7). A later failure
    shows its error, but does not put the text back (Q90).
  - Success: the panel shows the folder. The cursor lands as in F12.7: on the folder just left
    when the target is the parent, otherwise on row 0. The marks are cleared.
- F23.4 **Working in a share.** Inside an open share everything works as in a local folder:
  - listing, sorting, the status line, marking, Shift marking and quick search (F1, F7, F8);
  - Enter, double-click, Backspace, Ctrl+PageUp and Ctrl+PageDown (F1.10, F11);
  - F7 creates a folder (F2);
  - F5 and F6 copy and move between a share and a local folder, or between two shares, with
    progress, conflicts, cancel and the per-file error list (F3, F4, F15, F16). A move inside one
    share is a rename on the server (F4.3). Any other move is copy and remove (F4.4);
  - F8 and Delete delete (F23.7);
  - F3 and F4 open the file with its local path (F22). On Windows that is the UNC path; on macOS
    and Linux (later pass, Q81) it is the file's path in the mount folder;
  - the panels re-read after every operation (F1.16, F2.7).
  The share root is a root: it has no `[..]` row (F1.3), `cd ..` stays there, and Ctrl+\ goes to
  the share root (F11.6), doing nothing when already there. *(Changed in the tenth pass:
  Backspace and Ctrl+PageUp at the share root no longer do nothing. They go up to the server's
  share list, F23.15. Inside the share they go to the parent folder, as listed above.)*
- F23.5 **Credentials.** When a share refuses access while it is being opened (F23.3), a modal
  dialog titled `Connect to server` opens in the main window.
  - Text: `The share "\\srv\share" refused access. Enter a user name and password for the server "srv".`
  - `User name:`, a text field. It is prefilled with the user name last used for that server in
    this session, and is otherwise empty. `user`, `DOMAIN\user` and `user@domain` are accepted.
  - `Password:`, a text field that shows each character as a bullet. It is never prefilled.
  - `OK` (the default) and `Cancel`. OK is disabled while the user name is blank. Enter = OK
    (doing nothing while OK is disabled), and Esc = Cancel. Tab moves between the two fields and
    the buttons. Focus starts in `User name:` when it is empty, and otherwise in `Password:`.
  - OK closes the dialog and connects again with these credentials (F23.3's status line again).
    - Accepted: the folder opens. The credentials stay in memory for that server for the rest
      of the session. Other shares on the same server use them without asking.
    - Refused again: the dialog opens again with the user name kept, an empty password, and the
      line `The user name or password was not accepted: <reason>` (`error_text`; without
      `: <reason>` when the OS gives none).
  - Cancel closes the dialog. The panel stays where it was, and no error is shown.
  - The credentials are never saved: not in the settings file, not in any other file, not in
    the OS credential store, keychain or keyring. They are forgotten when the app exits (F23.10).
  - The dialog is only for a share being opened. A folder inside an already open share that
    refuses access gives the F1.11/F12.8 error `Cannot open "<path>": <reason>`, with no dialog
    (Q86).
- F23.6 **How a network folder is shown.**
  - On every OS, the path header (F1.9), the command-line prompt (F12.1), the path field's
    prefill (F23.2), the Copy/Move target prefill (F3.1, F4.1), the F23.3 status text and the
    F23.8 messages show a folder in a share as its UNC path: `\\srv\share\` for the root, and
    `\\srv\share\docs\2026` inside. On macOS and Linux the share is a mounted folder (5.9), but
    that folder's local path is not shown in these places (later pass, Q81). The front elision of T44 applies.
  - The Copy/Move target field accepts the UNC path of a share that is open. The UNC path of a
    share that is not open gives `The share "\\srv\share" is not open. Open it in a panel first.`
    in the dialog, and the dialog stays open (F3.4 pattern).
  - The Queue window (F16) and the per-file job errors (F3.10) show the paths the job works on. On
    macOS and Linux (later pass, Q81) those are mount-folder paths (Q88).
  - The drive combo shows `\\` while the panel is in a share. No drive is highlighted, in the
    combo list or among the drive buttons.
- F23.7 **Delete in a share.** F8 and Delete in a network folder open the F5.1 dialog with these
  texts:
  - one file: `Do you really want to permanently delete the selected file <name.ext>? Files in a network folder cannot be moved to the recycle bin.`
  - one directory: `Do you really want to permanently delete the selected directory <name>? Files in a network folder cannot be moved to the recycle bin.`
  - several: `Do you really want to permanently delete the <N> selected items? Files in a network folder cannot be moved to the recycle bin.`
  The buttons and keys are those of F5.1 and F5.2 (Yes is the default). Yes queues a `Deleting`
  job (F5.3, F5.4). Each item is removed permanently: a file, or a directory with all its
  contents. A read-only file is made writable first, as Explorer does. Nothing goes to any
  recycle bin or trash. Local folders keep F5 unchanged (Q89).
- F23.8 **Errors.** These open an Error dialog in the main window, and the panel stays where it
  was. If another dialog is open, the error waits until it closes (F10.6, F23.9). `<reason>` is
  the OS's text.
  - The server cannot be found or reached: `Cannot reach the server "srv": <reason>`
  - The server has no such share: `The share "\\srv\share" does not exist.`
  - The folder does not exist in the share: `The directory "\\srv\share\docs" does not exist.`
    (F12.8)
  - The path is a file: `"\\srv\share\a.txt" is not a directory.` (F12.8)
  - Any other failure to read the folder: `Cannot open "\\srv\share\docs": <reason>` (F1.11,
    F12.8)
  - No result within 20 seconds (F23.9): `The server "srv" did not respond within 20 seconds.`
  - Windows already has a connection to the server under another user name (OS error 1219):
    `Windows is already connected to the server "srv" with a different user name. Close that connection first, or use the same user name.`
  - Linux without GVfs (later pass, Q81; T75):
    `Opening network shares needs GVfs: "gio" could not be started (<reason>). Install the gvfs and gvfs-backends packages.`
  - Linux when GVfs mounts the share but gives it no local folder (later pass, Q81; T75):
    `GVfs opened "\\srv\share" but gave it no local folder. Make sure gvfsd-fuse is running (package gvfs-fuse).`
  - macOS when `mount_smbfs` cannot be started (later pass, Q81; T74):
    `Cannot start "mount_smbfs": <reason>`
  - In this pass, any UNC path on macOS or Linux: the F23.12 error (Q81).
- F23.9 **The UI never waits for the network.** Opening a share, reading a folder in a share, and
  re-reading one after an operation (F1.16, F2.7) all run on a background thread.
  - While a read is pending, the panel keeps its old listing and stays usable: the cursor moves,
    marks work, Tab works, the other panel works, and dialogs and the Settings and Queue windows
    open.
  - A new navigation in the same panel replaces the pending one: another `cd` or path-field
    entry, Enter on a row, Backspace, a drive choice. The earlier result is ignored when it
    arrives.
  - With no result after 20 seconds, the F23.8 timeout error is shown, and a later result is
    ignored.
  - A result that arrives while a modal dialog is open is applied when no dialog is open any
    more. Several results are applied in the order they arrived.
  - A re-read after an operation does not start while a navigation is pending in that panel. If
    it fails, nothing is shown, as for a local folder (F1.16).
  - Known limit (Q90): a few single checks still run on the UI thread when a dialog is
    confirmed: F3.3/F3.4's target checks, F2's directory creation, and F22.6's "does the file
    exist" check. They are quick while the server answers, but can stall if it has just gone
    away.
- F23.10 **Session only.** When the app closes (F17's Yes, or F17.4), it closes what it opened:
  - on Windows, the connections it made with credentials;
  - on macOS and Linux (later pass, Q81), the shares it mounted.
  This is best effort, with at most 2 seconds of waiting in total. Shares mounted by someone else
  (Finder, the desktop's file manager, `net use`) are left alone. Closing never fails and never
  asks anything because of this. The session's credentials are dropped from memory.
- F23.11 **Unchanged for shares.**
  - The drive combo, the drive buttons and the Alt+F1/Alt+F2 drive menu list local drives only.
    Shares never appear there. In a share the menu highlights its first entry (F20.2), and
    choosing a drive leaves the share like any other navigation (Q91).
  - Drive letters mapped to shares (for example `Z:`, mapped with `net use`) stay ordinary drives
    (Q7).
  - F21: a command typed while the active panel is in a share runs as F21.2 says. On Windows,
    `cmd.exe` cannot use a UNC folder as its working directory, so the terminal starts in the
    Windows folder (Q93).
- F23.12 **macOS and Linux (the platform layer F23 needs, Q81).**
  - **In this pass (Windows first, decided by the user, Q81), shares are Windows-only.** Nothing
    else in F23.12 is built in this pass. macOS and Linux are not a supported or tested target,
    and the existing `cfg(not(windows))` stubs stay as they are. `main.rs` keeps `NoNetBackend`
    there (T72). So on macOS or Linux, a UNC path typed in `cd` or in the path field (F23.2)
    shows the F23.3 `Connecting to ...` status, then an Error dialog, and the panel stays where
    it was. The error is F23.8's `Cannot open "<UNC path>": <reason>` line with `NoNetBackend`'s
    reason (5.9). For example, `cd \\srv\share` gives:
    `Cannot open "\\srv\share\": Network shares are disabled in this build (no network backend configured).`
    A bare server, `cd \\srv`, gives
    `Cannot list the shares of "\\srv": Network shares are disabled in this build (no network backend configured).`
    (F23.14).
    No server is contacted. This is covered by T66's `NoNetBackend` test and T72's
    `AppState::new` test (the default backend refuses).
  - **In the later pass (Q81, T73-T75), not in this pass:** the app builds and runs there,
  and every flow F23.4 lists works with native paths:
  - paths use `/`. The local path header and prompt show native paths. The Copy/Move prefill ends
    with `/` for a local folder (F3.1), and with `\` for a share (F23.6);
  - `cd` (F12.5) and the path field resolve native paths:
    - `/x/y` is absolute; `x`, `.` and `..` are relative; `..` at `/` stays at `/`;
    - there are no drive letters, and `/` is not turned into `\`;
    - `\` is an ordinary character, except for a leading `\\` (F23.1);
    - `~` and environment variables are still not expanded (Q47);
  - the drive combo, the drive buttons and the drive menu list one entry, `/`. Letter keys in the
    menu choose nothing;
  - the settings folder (F6) defaults to `~/Library/Application Support/Commander` on macOS, and
    to `$XDG_CONFIG_HOME/commander` (or `~/.config/commander` when that variable is not set) on
    Linux. The settings folder setting (F6.12) accepts any absolute path, and anything else gives
    `Settings folder must be an absolute path, such as /home/me/settings`;
  - F3 and F4 with the default setting (F22.2) open the file with `open <file>` on macOS and
    `xdg-open <file>` on Linux. A custom viewer or editor (F22.4) is started directly with the
    file as its only argument, in the panel's folder. F22.3's program check also covers `.app`,
    `.command`, `.sh`, `.desktop`, `.appimage` and `.run` files, and files with no extension that
    have an execute permission bit. When `open` or `xdg-open` cannot be started, the message is
    `Cannot start "<program>": <reason>` (F21.6 pattern);
  - F21: any non-`cd` command gives the Error dialog
    `Running commands in a terminal is only supported on Windows.` and the text stays (Q81);
  - delete in a local folder uses the system trash through the `trash` crate. F5.1's wording is
    unchanged (Q81);
  - a move whose rename fails with `EXDEV` falls back to copy and remove (F4.4).
    (The `EXDEV` rule itself is already added in this pass by T69, 5.9 "Copy engine". It has no
    effect on Windows.)
- F23.13 **Examples.** The tests use a fake network backend (5.9 "Test seam"). It maps
  `\\srv\share` to a tempdir that holds `[docs]` (with `[2026]` inside) and `a.txt` (5 bytes).
  The left panel is at a local tempdir `L` with `b.txt`, and the left panel is active.
  - `cd \\srv\share`: the status line shows `Connecting to \\srv\share...` and the field is
    empty. After the result: the header shows `\\srv\share\`, the rows are `[docs]` and `a.txt`
    with no `[..]`, and the cursor is on row 0.
  - Then `cd docs`: `\\srv\share\docs` with `[..]` and `[2026]`. Backspace: `\\srv\share\` with
    the cursor on `[docs]`. `cd ..`: nothing changes. Backspace again (changed in the tenth pass,
    F23.15): `Connecting to \\srv...`, then the share list `\\srv` with the cursor on `[share]`.
  - From `\\srv\share\docs\2026`, Ctrl+\ shows `\\srv\share\`.
  - Clicking the header path opens the field with `\\srv\share\` selected. Typing `docs`, Enter:
    `\\srv\share\docs`.
  - `cd \\srv` (changed in the eighth pass, F23.14). The fake lists `share`, `private`, `Music`,
    `ADMIN$`, `C$` and `IPC$` for `srv`, and needs no credentials for that.
    - The status line shows `Connecting to \\srv...`, and the field is empty.
    - After the result: the header shows `\\srv`, and the drive combo shows `\\`. The rows are
      `[Music]`, `[private]` and `[share]`, each with `<DIR>` and an empty date, and there is
      no `[..]`. The cursor is on `[Music]`. The status line reads
      `0 k / 0 k in 0 / 0 file(s), 0 / 3 dir(s)`.
    - Down, Down, Enter: `Connecting to \\srv\share...`, then `\\srv\share\` with `[docs]` and
      `a.txt`.
    - `cd \\srv` from there: the share list again, with the cursor on `[share]`. Backspace or
      Ctrl+PageUp from there gives the same (F23.15).
    - Enter on `[private]`: `Connect to server` for `\\srv\private` (F23.5).
    More cases are in F23.14.
  - `cd \\?\C:\x`: the not-supported error. The fake is never called.
  - The fake reports no share for `\\srv\nosuch`: `cd \\srv\nosuch` gives
    `The share "\\srv\nosuch" does not exist.`
  - `cd \\srv\share\nosuch`: `The directory "\\srv\share\nosuch" does not exist.`
  - The fake requires `bob`/`pw` for `\\srv\private` and `\\srv\other`:
    - `cd \\srv\private` opens `Connect to server` with an empty user name;
    - OK with `bob`/`bad`: the dialog again, with `bob`, an empty password and the error line;
    - OK with `bob`/`pw`: the share opens;
    - then `cd \\srv\other` opens without a dialog (the fake receives `bob`/`pw`);
    - the settings file is unchanged, and no file in the settings folder contains `pw`;
    - `format!("{:?}", credentials)` does not contain `pw`.
  - Cancel in that dialog: the panel is still at `L`, and no dialog is open.
  - The fake blocks the connection: while `Connecting...` is shown, Tab, Down and F7 work. After
    the timeout (shortened in tests) the timeout error is shown, and the panel is at `L`. The
    late result changes nothing.
  - `cd \\srv\share`, then `cd <L2>` (a local folder) before the result: the panel is at `L2`, and
    the share's late result is ignored.
  - F5 on `b.txt` in `L` with the other panel at `\\srv\share\`: the prefill is
    `\\srv\share\b.txt`. After the job, the share tempdir holds `b.txt` with the same bytes and
    modification time, and the share panel lists it.
  - F8 on `a.txt` in the share: the permanent-delete wording. Yes: `a.txt` is gone, and the
    trasher was never called.
  - F3 on `a.txt` in the share: the recording launcher gets the file's real path.
  - Approving the close: the fake's `disconnect` is called once for each share the fake reported
    as owned, and never for the others.

- F23.14 **A server's share list** (eighth pass; Windows only, like the rest of F23, Q81).
  Typing a server alone lists its shares, so the user can pick one. Source: 2.24. The mechanism
  is in 5.11, and the details are assumptions (Q108-Q114). In the examples, `srv` is a server.
  - **Opening.** `\\srv` or `\\srv\` asks the server for its shares when it is typed in `cd` or
    in the path field (F23.2), or when it is a bookmark (F24.4). F23.1's rules apply: trimmed,
    one pair of quotes removed, `/` counts as `\` on Windows, repeated separators count as one,
    and the letter case is kept.
    - It runs in the background exactly like opening a share (F23.3, F23.9). The panel keeps
      its folder and shows `Connecting to \\srv...` in its status line, and the `cd` text is
      cleared at once. A new navigation of that panel replaces the request. After 20 seconds,
      `The server "srv" did not respond within 20 seconds.` is shown.
    - It uses the session credentials for `srv` when there are any (F23.5), and none otherwise.
    - Backspace and Ctrl+PageUp at the root of a share of `srv` ask in the same way, with no
      text typed (F23.15).
  - **Credentials.** When the server refuses to list its shares, the `Connect to server` dialog
    opens. It has F23.5's fields, buttons, keys and focus rules, and this text:
    `The server "\\srv" refused to list its shares. Enter a user name and password for the server "srv".`
    - OK lists the shares again with these credentials.
      - Accepted: the list is shown, and the cursor lands as "The share list" below says: on
        the share just left when the panel is in a share of `srv` (changed in the tenth pass,
        F23.15 and Q134; before, it was always row 0 after this dialog). The credentials are
        kept for `srv` for the session, so opening any share of `srv` afterwards uses them
        without asking.
      - Refused again: the dialog opens again, with F23.5's error line.
    - Cancel: nothing changes, and no error is shown.
    - The connection the app made for this is closed at exit (F23.10).
  - **The share list.** On success the panel shows the server's shares:
    - the path header, the command-line prompt and the path field's prefill show `\\srv`, as
      typed, with no trailing `\`. The drive combo shows `\\`, and no drive is highlighted
      (F23.6);
    - there is one row per disk share, shown like a directory: `[name]`, an empty Ext, `<DIR>`
      and an empty Date. There is no `[..]` row. The rows are sorted as F1.2 sorts directories,
      by name and ignoring case. With F25, each row has the folder icon;
    - shares whose name ends with `$` (`C$`, `ADMIN$`, `IPC$`, `print$`) are not listed, and
      neither are printers or other non-disk resources. A hidden share still opens when its UNC
      path is typed, for example `cd \\srv\C$` (F23.1);
    - the cursor is on row 0, and nothing is marked. If the panel was in a share of the same
      server (compared ignoring case), the cursor is on that share instead (F12.7: "on the
      folder just left");
    - the status line is F1.14's, with the shares counted as directories. For three shares it
      is `0 k / 0 k in 0 / 0 file(s), 0 / 3 dir(s)`.
  - **Working in the share list.**
    - Up, Down, PageUp, PageDown, Home, End, Tab, a click and quick search (F8) work as in a
      folder.
    - Enter, a double-click or Ctrl+PageDown on a share opens `\\srv\<share>` exactly as typing
      that UNC path would (F23.3-F23.5). A share that is already open is shown at once (F23.4).
    - Backspace, Ctrl+PageUp and Ctrl+\ do nothing, because the share list is a root (F1.3,
      F11). F23.15 does not change this. Nothing is above the share list, because finding
      servers is not part of F23.
    - `cd` text and path-field text that is neither UNC nor starts with a drive letter is taken
      relative to `\\srv\`:
      - `cd share` is `cd \\srv\share`, `cd share\docs` is `cd \\srv\share\docs`, and
        `cd \share` is `cd \\srv\share`;
      - `.` and `..` are folded, and `..` stops at the server. So `cd ..`, `cd .` and
        `cd x\..` do nothing.
    - Drive-letter text, another UNC path, a drive choice (F1.15, F18, F20) and a bookmark leave
      the share list like any other navigation.
    - Insert, Space and Shift+Up/Down/PageUp/PageDown mark nothing and do nothing else. Ctrl+click
      marks nothing either, but still activates the clicked panel (F1.12) and closes the quick
      search (F8.11), the same as any other click. F3, F4, F5, F6, F7, F8 and Delete do nothing:
      no dialog and no error.
    - F5 or F6 in the *other* panel, with marks or a cursor item, while this panel shows a
      share list: no Copy/Move dialog opens. The Error dialog shows
      `"\\srv" lists the shares of a server and is not a folder. Open one of its shares first.`
    - A command typed in the command line (F21) starts in the Windows folder: the `SystemRoot`
      environment variable, or `C:\Windows` when it is not set. A share list is not a folder
      (compare Q93 for shares).
    - After a file operation (F1.16), a share list is not read again.
    - Ctrl+D, Insert bookmarks `\\srv` (F24.5). Going to that bookmark lists the shares again.
  - **Errors.** These open an Error dialog in the main window, and the panel stays where it was.
    F23.8's rules apply, including waiting while another dialog is open.
    - The server cannot be found or reached: `Cannot reach the server "srv": <reason>`.
    - Windows error 1219: F23.8's
      `Windows is already connected to the server "srv" with a different user name. Close that connection first, or use the same user name.`
    - No share is left to show (the server has none, or only `$` shares):
      `The server "srv" has no shared folders to show.`
    - Any other failure, including a server that cannot list its shares:
      `Cannot list the shares of "\\srv": <reason>`, without `: <reason>` when there is none.
    - No result within 20 seconds: F23.8's timeout text.
    - On macOS and Linux, in this pass:
      `Cannot list the shares of "\\srv": Network shares are disabled in this build (no network backend configured).`
  - **Still not part of it:** listing servers (`\\` alone keeps F23.1's not-supported error),
    domains or workgroups, and share comments.
  - **Examples.** The fake backend of F23.13 also answers share lists (5.11 "Test seam"):
    - for `srv` it lists `share`, `private`, `Music`, `ADMIN$`, `C$` and `IPC$`, with no
      credentials;
    - for `locked` it lists `data` and `Music`, but only with `bob`/`pw`. It maps
      `\\locked\data` to a tempdir that holds `x.txt`;
    - for `nosrv` it returns `Unreachable("The network path was not found.")`;
    - for `empty` it lists only `IPC$`.
    The left panel is at the local tempdir `L` (with `b.txt`) and is active.
    - `cd \\srv`: as in F23.13. Then Backspace, Ctrl+PageUp, Ctrl+\, `cd ..` and `cd .`: nothing
      changes. F5, F7, F8, Space and Insert: no dialog opens, and nothing is marked.
    - `cd \\SRV\`: the header shows `\\SRV`, with the same three rows.
    - In `\\srv`, `cd share\docs`: `\\srv\share\docs` with `[..]` and `[2026]`.
    - In `\\srv`, a double-click on `[share]`: `\\srv\share\`.
    - In `\\srv`, Alt+P (a quick search for `p`): the cursor moves to `[private]`.
    - `cd \\locked`: `Connect to server` opens with an empty user name and the text
      `The server "\\locked" refused to list its shares. Enter a user name and password for the server "locked".`
      - OK with `bob`/`bad`: the dialog again, with `bob`, an empty password and the error line.
      - OK with `bob`/`pw`: the rows `[data]` and `[Music]`.
      - Enter on `[data]`: `\\locked\data\` with `x.txt`, and no dialog. The fake's `connect`
        receives `bob`/`pw`.
    - `cd \\nosrv`: `Cannot reach the server "nosrv": The network path was not found.`, and the
      panel is at `L`.
    - `cd \\empty`: `The server "empty" has no shared folders to show.`, and the panel is at
      `L`.
    - The fake blocks the list for `srv`. While `Connecting to \\srv...` is shown, Tab, Down and
      F7 work. After the timeout (shortened in tests), the timeout error is shown, and the late
      result is ignored.
    - The right panel is in `\\srv`, and the left panel's cursor is on `b.txt`. F5 shows
      `"\\srv" lists the shares of a server and is not a folder. Open one of its shares first.`
      and no Copy dialog.
    - The right panel is in `\\srv\share\`. F5 on `b.txt`, with the target text changed to
      `\\srv`: the dialog stays open with
      `Type a share name after the server, for example \\srv\share.`
    - In `\\srv`, the command `dir`: the recording launcher gets the Windows folder as the
      working folder.
    - Approving the close after the `\\locked` example: the fake's `disconnect` is called for
      the listing's session mount (`\\locked\IPC$`), as for every other owned mount, and for
      nothing that was not owned.

- F23.15 **Going up from a share root** (tenth pass, from the user's feedback; Windows only, like
  the rest of F23, Q81). Backspace and Ctrl+PageUp at the root of a share go up one level, to the
  server's share list (F23.14). Source: 2.27. The mechanism is in 5.14, and the remaining details
  are assumptions (Q130-Q134). In the examples, `srv` is a server and `share` one of its shares.
  - **Where.** It applies only when the active panel shows the root of an open share,
    `\\srv\share\`, which has no `[..]` row (F23.4). Everywhere else nothing changes:
    - in a folder inside a share (`\\srv\share\docs`), Backspace and Ctrl+PageUp go to the parent
      folder, with the cursor on the folder just left (F1.10, F11.1, F23.4);
    - in a share list (`\\srv`), they still do nothing (F23.14). Nothing is above it;
    - at a drive root, also one mapped to a share (`Z:\`, F23.11), they still do nothing (F1.3,
      F11.2).
  - **What it does.** It lists the shares of the server named in the share's path, exactly as
    typing `cd \\srv` in that panel does (F23.14 "Opening", "Credentials" and "Errors"):
    - the server is written as in the share's path, so `\\NASKA\Other\` goes to `\\NASKA`;
    - the panel keeps the share root and shows `Connecting to \\srv...` in its status line. It
      stays usable meanwhile, and a new navigation of that panel replaces the request (F23.9).
      With no result after 20 seconds, `The server "srv" did not respond within 20 seconds.` is
      shown;
    - the session credentials for `srv` are used when there are any (F23.5), and none otherwise;
    - when the server refuses to list its shares, `Connect to server` opens with F23.14's text.
      OK lists the shares with those credentials. Cancel leaves the panel at the share root and
      shows no error;
    - any other failure shows F23.14's error in an Error dialog, and the panel stays at the
      share root. That includes `The server "srv" has no shared folders to show.` (Q132);
    - the command line's text and focus are never changed. No `cd` text is involved.
  - **Landing.** On success the panel shows the share list as F23.14 "The share list" says. The
    cursor is on the share just left (names compared ignoring case), and nothing is marked. This
    also holds after the `Connect to server` dialog (Q134). A share that the list does not show,
    such as a hidden `C$`, lands on row 0.
  - **An ordinary command (F11.3).** It ends a Shift sweep. It first closes an open quick search,
    the drive menu and the bookmark popup. It is ignored while a modal dialog is open.
    Ctrl+PageUp also works while the command line has focus, and the field keeps its text and its
    focus. Backspace typed in the command line or in the path field stays with that field (F12.3,
    F23.2). In a quick search, Backspace edits the query (F8.8).
  - **Unchanged.**
    - Ctrl+\ at a share root still does nothing. It goes to the root of the current share (F11.6,
      F23.4), never to the share list.
    - `cd ..`, `cd .` and `..` in the path field at a share root stay there (F23.4, Q130).
    - The share root still has no `[..]` row, so Enter, a double-click and Ctrl+PageDown never go
      up from it (Q131).
    - There is no new text, dialog or setting.
  - **Examples.** These use the fake backend of F23.13 and F23.14. The left panel is active. "Open
    without session credentials" means the share is already in the mounts, as when Windows already
    had a connection to it (5.14 "Test seam").
    - `cd \\srv\share`, then Backspace: the status line shows `Connecting to \\srv...`, and the
      panel is still at `\\srv\share\`. After the result, the header shows `\\srv`, the rows are
      `[Music]`, `[private]` and `[share]`, and the cursor is on `[share]`. The fake's
      `list_shares` was called once, for `srv`, with no credentials.
    - Ctrl+PageUp gives the same result. With the command line focused and holding `abc`,
      Ctrl+PageUp also gives the same result, and the field still holds `abc`.
    - In `\\srv\share\docs`: Backspace shows `\\srv\share\` with the cursor on `[docs]`, and
      `list_shares` is not called. Backspace again shows the share list, with the cursor on
      `[share]`.
    - At `\\srv\share\`: Ctrl+\ and `cd ..` change nothing, and `list_shares` is not called.
    - In the share list reached above: Backspace, Ctrl+PageUp and Ctrl+\ change nothing, and
      `list_shares` is not called again.
    - `cd \\SRV\share`, then Backspace: the header shows `\\SRV`, and the cursor is on `[share]`.
    - `cd \\locked`, OK with `bob`/`pw`, Enter on `[data]`, then Backspace: the share list of
      `locked`, with no dialog and the cursor on `[data]`. The fake's last `list_shares` call
      received `bob`/`pw`.
    - `\\locked\Music` is open without session credentials, in its own folder. Backspace there
      opens `Connect to server` with
      `The server "\\locked" refused to list its shares. Enter a user name and password for the server "locked".`
      - Cancel: the panel is still at `\\locked\Music\`, and no dialog is open.
      - Backspace again, then OK with `bob`/`bad`: the dialog opens again, with `bob`, an empty
        password and the error line.
      - OK with `bob`/`pw`: the rows `[data]` and `[Music]`, with the cursor on `[Music]`.
    - A share of `nosrv` is open: Backspace gives
      `Cannot reach the server "nosrv": The network path was not found.`, and the panel stays at
      that share's root.
    - A share of `empty` is open: Backspace gives
      `The server "empty" has no shared folders to show.`, and the panel stays at that share's root.
    - `\\srv\C$` is open, in its own folder: Backspace gives the share list of `srv` with the
      cursor on row 0, `[Music]`.
    - The fake blocks the list for `srv`. At `\\srv\share\`, Backspace shows
      `Connecting to \\srv...`. Down moves the cursor in the share root, and Tab works. After the
      timeout (shortened in tests), the timeout error is shown and the panel is at
      `\\srv\share\`. The late result is ignored.
    - At `\\srv\share\`, Backspace and then `cd <L>` before the result: the panel is at `L`, and
      the late share list is ignored.
    - At `\\srv\share\` with a quick search open: Ctrl+PageUp closes the search and lists the
      shares.

### F24 - Ctrl+D bookmark popup
Ctrl+D opens a popup over the active panel that lists bookmarked folders. It goes to one, and it
adds, removes and reorders them itself. Source: 2.23. It follows the F20 drive menu's pattern
where 2.23 says so. The details are assumptions (Q96-Q107). In the examples, a "bookmark" is one
saved path.

Acceptance criteria:
- F24.1 **Opening.** Ctrl+D opens the **bookmark popup** for the active panel.
  - Only Ctrl alone counts. Plain `d` still starts the command line (F12.2), Alt+D still starts a
    quick search (F8.1), and Shift+Ctrl+D and Ctrl+Alt+D (AltGr) do nothing.
  - Opening changes nothing else. The active panel, both cursors, the marks, the paths and the
    command line's text stay as they are.
  - Like any other command, it ends a Shift sweep (F7.4) and closes an open quick search first
    (F8.11). It never starts a quick search.
  - It also works while the command line has focus. The field keeps its text and its focus
    (F12.3), and while the popup is open it gets the keys (F24.3).
  - While the path field has focus (F23.2), Ctrl+D goes to the field and does nothing.
  - It is ignored while a modal dialog is open. Pressed in the Settings or Queue window, it does
    nothing (F10.2).
  - It opens even when there are no bookmarks (F24.2).
  - Ctrl+D while the popup is open closes it, as Esc does. While the drive menu (F20) is open,
    Ctrl+D does nothing (F20.3). At most one of the two is open at a time.
- F24.2 **Look and place:** a popup drawn over the active panel's file table.
  - Its top-left corner is at the top-left corner of the panel's table area, directly below the
    path header, in both drive-selector modes (F18.1). It is exactly as wide as the table area, so
    it never covers the other panel.
  - It lists the bookmarks in their saved order, one per row. Each row shows the bookmark's path
    text as stored (F24.7), with no label. A path that does not fit is elided at the front, as
    the path header is (5.5 "Front elision"). Hovering over an elided row shows the full path as a
    tooltip.
  - One entry is highlighted in the same way as the highlighted entry of the drive menu: an
    `accent` fill with `on_accent` text (5.7). When the popup opens, that is the bookmark that
    names the panel's current folder, compared as `same_folder` does (F6.14) with the folder's
    shown path (F23.6). Otherwise it is the first entry.
  - With no bookmarks, the list area shows the line `No bookmarks yet.` in `muted_text`, and
    nothing is highlighted.
  - Below the list, a hint line in `muted_text`, wrapped to the popup's width:
    `Enter: go to folder · Insert: add current folder · Delete: remove · Ctrl+Up/Down: move · Esc: close`
  - Below the hint, only after a failed save, the F24.7 error line.
  - It is drawn on top like the drive menu, so nothing else moves or changes size (F19.7). It has
    the container radius (F19.5).
  - If it is taller than the room from its top edge to the bottom of the window, the list
    scrolls, and the highlighted entry is always in view. The hint and the error line stay
    visible.
- F24.3 **Keys while the popup is open** (main window):
  - Up/Down highlight the previous/next entry and stop at the first/last one (no wrap-around);
  - Home/End highlight the first/last entry;
  - Enter goes to the highlighted bookmark (F24.4). With no bookmarks, it does nothing and the
    popup stays open;
  - Insert adds the panel's current folder (F24.5);
  - Delete removes the highlighted bookmark (F24.6);
  - Ctrl+Up/Ctrl+Down move the highlighted bookmark up/down by one place (F24.6);
  - Esc and Ctrl+D close the popup and change nothing else;
  - every other key, and all typed text, does nothing while the popup is open: no panel command,
    no quick search, no command-line typing, no dialog, and no drive menu (Alt+F1/Alt+F2 do
    nothing).
  Alt+F4 still asks to close the window (F17), and that closes the popup (F24.8).
- F24.4 **Going to a bookmark** (Enter, or a click on its row) closes the popup. Then the panel
  goes to the bookmark exactly as `cd <bookmark>` typed in the command line would (F12.5-F12.8,
  F23.1-F23.8), in the popup's panel, which is the active panel:
  - If the panel is already in that folder (compared as in F24.2), only the popup closes.
  - A local folder: the cursor lands as in F12.7 (on the folder just left when the bookmark is the
    parent, otherwise on row 0), and the marks are cleared.
  - A folder that no longer exists, a file, or a folder that cannot be read: the F12.8 Error
    dialog (`The directory "<path>" does not exist.`, `"<path>" is not a directory.`,
    `Cannot open "<path>": <reason>`). The panel stays where it was, and the bookmark stays in
    the list (Q100).
  - A UNC path (F23.1): in an open share, the folder is read in the background (F23.9). In a share
    that is not open, the app connects in the background with the F23.3 status. If the share
    refuses access, the `Connect to server` dialog opens (F23.5), and session credentials for the
    server are reused without asking. F23.8's errors apply.
  - The command line's text is not touched.
- F24.5 **Adding** (Insert) adds the panel's current folder, as its shown path (F23.6): `D:\x`
  locally, `D:\` at a drive root, and `\\srv\share\docs` in a share.
  - It is appended at the end of the list and highlighted, and the list is saved (F24.7).
  - If a bookmark for the same folder already exists (compared as in F24.2, so case and one
    trailing `\` are ignored), no second one is added. The existing one is highlighted, and
    nothing is saved.
  - While a navigation of that panel is still pending (F23.9), the folder the panel shows now is
    added.
  - There is no limit on the number of bookmarks (Q105).
- F24.6 **Removing and reordering.**
  - Delete removes the highlighted bookmark at once, with no confirmation (Q107). The highlight
    moves to the bookmark that took its place, or to the new last one. The list is saved. With
    no bookmarks, Delete does nothing.
  - Ctrl+Up swaps the highlighted bookmark with the one above it, and the highlight moves with
    it. On the first bookmark it does nothing. Ctrl+Down does the same downwards, and does
    nothing on the last one. Each move is saved.
  - Adding, removing and reordering are keyboard-only. A click on a row goes to that bookmark.
    There is no drag-and-drop (Q99).
- F24.7 **Storage.** The bookmarks are the `paths` array of the `[bookmarks]` table in the
  settings file (5.10 schema), in list order. The default is an empty list.
  - Every add, remove and move saves the settings file at once (F6.5: `.tmp`, then rename). It
    does not wait for the popup to close or for Settings OK.
  - They are loaded at startup with the other settings (F6.6), so they persist across restarts.
  - Save failure, including no settings location (F6.9): the change still applies for this
    session. The popup stays open and shows, below the hint, in `error_text`:
    `Bookmarks could not be saved: <reason>` (with no location, the reason is
    `no settings file location is configured`). The line goes away after the next successful
    save, and when the popup closes. No Error dialog is shown (Q104).
  - The Settings window has no bookmark controls. Its OK keeps the current bookmarks, including
    changes made in the popup while the window was open. Its Cancel changes nothing. Moving the
    settings folder (F6.15) moves the bookmarks with the rest of the file.
  - Any array of strings is valid. A `paths` value that is not an array of strings makes the file
    invalid (F6.6). Entries are used as stored: hand-edited duplicates are kept, and an entry is
    resolved like the argument of `cd` (so a relative entry is relative to the panel's folder, and
    an empty one does nothing).
- F24.8 **Closing.** Besides Esc, Ctrl+D and going to a bookmark, the popup closes, with no other
  change, in these cases:
  - a mouse click anywhere outside it (that click then also does what it normally does);
  - a modal dialog opening in the main window, for example the F17 close confirmation or a
    waiting F10.6 error;
  - the path field opening (F23.2);
  - any other command reaching the app (the dispatch-order rule, 5.10).
  An add, remove or move never closes it.
- F24.9 **Examples.** The settings location is a tempdir. `L` is a local folder with the
  subfolders `[a]` and `[b]`, and `R` is another local folder. The left panel is in `L`, the right
  panel is in `R`, and the left panel is active. The bookmarks are `L\a` and `R`. The steps below
  follow on from each other until the first separate example.
  - Ctrl+D: the popup opens over the left panel's table with `L\a` and `R`, and `L\a` is
    highlighted (`L` is not bookmarked).
  - Insert: `L` is appended and highlighted, and `settings.toml` holds `L\a`, `R`, `L` in that
    order. Insert again: nothing is added, `L` stays highlighted, and the file is unchanged.
  - Ctrl+Up, Ctrl+Up: the list is `L`, `L\a`, `R`, with `L` highlighted. Ctrl+Up again: nothing
    changes. Esc: the popup closes, and the file holds `L`, `L\a`, `R`.
  - Ctrl+D (`L` is highlighted), Down, Enter: the left panel shows `L\a` with the cursor on row 0.
  - Ctrl+D (`L\a` is highlighted), Delete: the list is `L`, `R`, and `R` is highlighted. Enter:
    the left panel shows `R`. The right panel is still in `R` and is not active.
  Separate examples, each starting from the setup above:
  - The left panel is moved to `L\a` with `cd` typed in another letter case (for example all
    upper case). Ctrl+D highlights `L\a`.
  - `L\b` is bookmarked and then deleted outside the app. Going to it shows
    `The directory "<L>\b" does not exist.`, the panel stays where it was, and `L\b` is still in
    the list.
  - With the fake network backend of F23.13, the bookmark `\\srv\share\docs` (share not open):
    Enter shows `Connecting to \\srv\share...`, and after the result the panel shows
    `\\srv\share\docs`. A bookmark `\\srv\private` opens `Connect to server`, and the popup is
    closed.
  - In `\\srv\share\docs`, Ctrl+D, Insert: the stored text is `\\srv\share\docs`, not the fake's
    tempdir path.
  - The command line is focused with `dir`. Ctrl+D opens the popup. Down moves the highlight and
    not the field's text cursor. Esc closes the popup, and the field still has focus and `dir`.
  - Ctrl+D with a quick search open: the search closes and the popup opens.
  - With the F7 dialog open, Ctrl+D does nothing. With the drive menu open, Ctrl+D does nothing.
    With the popup open, Alt+F1 does nothing.
  - With no bookmarks, Ctrl+D shows `No bookmarks yet.`, and Enter, Delete and Ctrl+Up do nothing.
  - A fresh startup load of the settings file gives the same list in the same order.
  - Settings is opened, a bookmark is added in the popup, and Settings OK is pressed: the
    bookmark is still in the list and in the file.
  - With no settings location, Insert adds `L` for this session, and the popup shows
    `Bookmarks could not be saved: no settings file location is configured`.

### F25 - File-type icons in the Name column
Each panel row shows a small icon before its name. On Windows the icon is the one Windows shows
for that file type. Source: 2.25. The mechanism is in 5.12, and the details are assumptions
(Q115-Q122).

Acceptance criteria:
- F25.1 **Place and size.** In every row, including `[..]`, the Name cell starts with a square
  icon slot, followed by the name text (`[name]` or the file name, F1.4).
  - The slot is `ICON_SIZE` = 16 points wide and high, or the row height if that is smaller. It
    sits at the left edge of the Name cell and is centred vertically in the row.
  - The gap between the slot and the text is the cell's existing horizontal item spacing.
  - The row height, the column header, and every rect F19.7 lists are unchanged. Ext and Size's
    own exact widths are unchanged too. Date's (F1.6) is not always unchanged - it can shrink a
    little sooner with icons on, since it budgets around Name's own (wider) icons-on floor - but
    the width below which the table ends up wider than the panel is unchanged either way (T89 fix
    round 2, ux-reviewer MAJOR/CHANGES_REQUESTED; see F1.6/F1.7's own notes). Otherwise, only the
    content of the
    Name cell changes: the text starts after the slot, so a long name is cut off with its ellipsis
    (F1.7) a little earlier.
  - When icons are off (F25.7), there is no slot, and the Name cell is exactly as before F25.
  - *(T89, UX review finding 16: the Name column's own F1.7 floor grows by the slot's width (the
    slot plus its one `item_spacing.x` gap before the text) when icons are on, instead of staying
    at the icons-off 40px floor - otherwise the slot alone ate almost all of that floor at a
    narrow window width, leaving no room for the name text beside it. Icons off: the floor is
    unchanged at 40px.)*
  - *(T89 fix round 2, ux-reviewer MAJOR/CHANGES_REQUESTED: that first fix made this floor a* hard
    *floor,
    which widened the width below which the table overflows the panel by the slot's own width
    whenever icons are on - which, with `SystemIconProvider` installed unconditionally, is always
    on a real build. Corrected: the floor only holds at its full, icons-on width while Date (F1.6)
    still has room to shrink; once Date is already at its own floor and the panel is still too
    narrow, Name's floor gives back the icon slot's width too, down to the plain, icons-off 40px -
    so the table starts to overflow the panel at the same width it always did, with or without
    icons.)*
- F25.2 **Which icon (Windows).**
  - Every directory row, including hidden and system directories and the share rows of F23.14:
    Windows' generic folder icon. All directories share it; no folder is looked up by itself.
  - `[..]`: the same folder icon (Q117).
  - A file: the small icon Windows shows for its extension, as Explorer does for that type. For
    example, `.txt` gives the text-document icon, and `.mp4` the icon of the program registered
    for it. The file itself is never read.
  - The extension, for icons, is the text after the last `.`, lowercased. Unlike F1.4's Ext
    column, a leading dot counts, which is Windows' own rule. Examples: `clip.MP4` -> `mp4`,
    `archive.tar.gz` -> `gz`, `.gitignore` -> `gitignore`, `README` -> none, `x.` -> none.
  - A file with no extension gets Windows' icon for a file with no type. An extension with no
    association gets what Windows gives an unknown type (its generic file icon).
  - Types whose icon Windows normally takes from each file (`.exe`, `.ico`, `.lnk`, `.url`,
    `.cur`, `.ani`) show the type's generic icon, the same for every file of that type (Q116).
- F25.3 **Network files.** Rows in a share (F23) get their icons exactly as local rows do, by
  extension. Getting an icon never contacts a share or a server.
- F25.4 **Caching and responsiveness.**
  - The OS is asked once per distinct key per run, at whatever pixel size is currently wanted
    (F25.11): one key for directories, one for `[..]`, one per extension, and one for "no
    extension". Rows, frames, both panels, other folders and theme changes reuse the answer.
    Nothing is evicted during the run *except* that F25.11's display-scale check can make a key
    be asked again, at a different size, in place of its old answer.
  - The OS is asked on a background thread. The UI thread never calls an OS icon function and
    never waits for one.
  - While a key's icon is pending for the first time ever, its slot is empty, and the row is
    otherwise drawn normally. When the icon arrives, the panel repaints without any input.
  - Only the keys of rows that are drawn are asked for (the table is virtualised, F1.7).
- F25.11 **Display-scale changes (T88, ux-review Finding 15).** Windows' icon is sized in actual
  pixels (Q121), so a texture fetched for one size looks soft - stretched or shrunk - once the
  window's monitor DPI changes under it (the window moved to, or the OS scale changed to, a
  different-DPI monitor).
  - Every frame, before draining any result, the cache compares `ICON_SIZE` points at the current
    `egui::Context::native_pixels_per_point()` (rounded to the nearest pixel) to the pixel size it
    last saw. Unchanged (including the very first frame, or a backend that never reports a native
    scale at all), nothing happens. Changed: every key whose lookup is still in flight is marked so
    that its eventual answer - fetched at the old size - is discarded rather than cached once it
    arrives, instead of being asked again right away (below handles that once it is free).
    `pixels_per_point()` is deliberately not used here: it also moves with egui's own
    Ctrl+Plus/Minus/0 zoom, which is not disabled in this app and does not change the OS bitmap
    size, so a zoom change alone must not re-fetch anything.
  - `get` compares the pixel size a key was last answered at to the size wanted now. A mismatch
    (including "never answered") starts a fresh lookup for that key, unless one is already
    outstanding (either still genuinely pending, or marked stale per the point above) - so a key
    already in flight is never asked twice at once. Until the fresh answer arrives, `get` goes on
    returning whatever answer is already cached, even though it was fetched at the old size, so a
    slot never flashes blank purely because of a display-scale change (ux-review Finding 15's
    "minor" point); once the fresh answer does arrive, it replaces the old one outright, so at most
    one size is ever cached per key at a time (no unbounded growth).
  - The Windows provider now matches the requested pixel size exactly for every scale pairing up
    to the extra-large bucket's own nominal 48px (T119/F25, Finding 28; see Q121):
    `choose_icon_bucket` picks the smallest of Windows' three fixed buckets (its small or large
    icon, via `GetSystemMetrics`, or the extra-large system image list, via `SHGetImageList`/
    `ImageList_GetIcon`) that is at least the wanted size, and `box_filter_resize` area-averages
    whatever bitmap that bucket actually gave back down to exactly that size before it ever
    reaches `egui`. Only the leftover case above 48px (e.g. a 100%-system process with a monitor
    scaled past 250%) still falls back to a mild upscale of the largest usable bucket, rather
    than an exact match. A disabled cache tracks no scale and does nothing here, since it never
    caches anything to begin with.
- F25.5 **Failure.** When Windows gives no icon for a key, or one that cannot be converted, the
  slot stays empty for that key for the rest of the run. The key is not asked again (except after
  a display-scale change, F25.11). No error is shown, and nothing is logged.
- F25.6 **Look.** The icon is drawn in its own colours, unchanged, on every row: normal, striped,
  the cursor row and marked rows, in every theme. Hidden items are not dimmed (Q118). The slot
  is part of its row: a click, double-click or Ctrl+click on the icon acts as on the row (Q3).
  The icon has no tooltip.
- F25.7 **Platforms.** Windows shows icons. On macOS and Linux, in this pass, icons are off:
  there is no slot and no OS call, and the Name cell is exactly as before F25. Tests use icons
  off or a fake provider, and never the OS's icon functions.
- F25.8 **Only in the panel rows.** There are no icons in the column header, the path header,
  the drive combo, the drive buttons, the drive menu, the bookmark popup, dialogs, Settings or
  the Queue window. *(Changed by F26: the drive combo, its list, the drive buttons and the drive
  menu show drive icons. The rest of this list still has none.)*
- F25.9 **One place to change the icon source.** Where the icons come from is one replaceable
  component, the icon provider (5.12). `main.rs` picks Windows' icons on Windows and none
  elsewhere. A later settings option for another source, for example a bundled icon set, plugs
  in there and needs no change to the panels or the cache. That option is not built in this
  pass, and the settings file and the Settings window do not change.
- F25.10 **Examples** (headless tests with a fake provider that returns a different solid-colour
  16x16 image per key and records every call). Both panels are at a non-root tempdir `L` with
  `[sub]`, `a.TXT`, `b.txt`, `.gitignore`, `README` and `clip.mp4`.
  - After the icons have arrived, each row's slot shows its key's colour: `[..]` the parent
    colour, `[sub]` the folder colour, `a.TXT` and `b.txt` the `txt` colour, `.gitignore` the
    `gitignore` colour, `README` the no-extension colour, and `clip.mp4` the `mp4` colour.
  - The provider was called exactly six times, once per key. It has still been called six times
    after 50 more frames, a cursor move to the last row, and Tab.
  - With a provider that returns nothing for `mp4`, the slot of `clip.mp4` is empty, its text
    starts at the same x as the text of `b.txt`, and `mp4` was asked once.
  - With icons off, no image is painted, and each name's text starts at the Name cell's left
    edge, as before F25. The rects of both table areas, both path headers, the combo or the
    buttons, the column header cells and the Ext, Size and Date cells of row 0 are identical
    with icons on and off.
  - With a provider that blocks until it is released, the rows are drawn with empty slots and
    the cursor moves. After the release, the icons appear without further input events.

### F26 - Drive icons in the drive selector
Each drive shows its OS icon before its label in every drive selector. On Windows this is the
icon Windows gives that actual drive. Source: 2.26. The mechanism is in 5.13, and the judgment
calls are Q123-Q129.

Acceptance criteria:
- F26.1 **Where.** With drive icons on (F26.9), an icon slot comes before the label (`C:`, or
  the combo's `\\` and `?`) in four places:
  - each drive button (F18.2);
  - the closed drive combo (F1.15);
  - each item of the open drive-combo list;
  - each entry of the Alt+F1/Alt+F2 drive menu (F20.2, Q124).
  The slot is square. Its side is `ICON_SIZE` (16 points), or the button's own inner height
  (`spacing.interact_size.y` minus twice `spacing.button_padding.y`) if that is smaller - not the
  text style's line height, which is narrower than the inner height and would scale the icon down
  and blur it (found during T92's UX review). It is centred vertically. The gap between the slot
  and the label is egui's `spacing.icon_spacing` (4 points). No other drive text or widget
  changes.
- F26.2 **Which icon (Windows).** The small icon Windows gives the drive's real root (`C:\`), as
  Explorer shows it. So two drives of the same type can have different icons (the system drive,
  a drive with its own custom or cloud-app icon, a disc's own icon). Examples are in 2.26.
  - The closed combo shows the icon of the panel's current drive.
  - While the panel is in a share (F23.6), the combo shows `\\` with an empty slot. Nothing is
    looked up for a share (Q127).
  - A combo label of `?` (no drive root, F1.15) also has an empty slot.
  - The rows' file and folder icons (F25) do not change.
- F26.3 **One answer per drive root.** The key is the drive letter in upper case plus `:\`.
  `c:\`, `C:\` and `C:` are the same drive, so a panel whose path was typed in lower case
  (F12) still gets `C:`'s icon, and Windows is asked once. A UNC root is never a drive key.
- F26.4 **Responsiveness.**
  - The UI thread never calls an OS icon function and never waits for one (as F25.4).
  - Each drive is looked up on its own background thread. A drive whose lookup takes long or
    never returns (for example a mapped network drive whose server went away after the list was
    read) keeps only its own slot empty. Every other drive's icon and every file icon (F25)
    still arrive. The cursor, the panels and the drive selector keep working, and the app still
    exits at once.
  - While a drive's icon is pending, its slot is empty. When the icon arrives, the window
    repaints without any input.
  - Only drives whose entry is drawn are looked up. With a closed combo, that is only the
    current drive.
- F26.5 **Caching.**
  - Windows is asked once per drive key. Frames, both panels, both selector modes, theme
    changes, Tab and focus changes all reuse the answer.
  - When a freshly read drive list (the combo list's read when it opens, or any change of the
    buttons/menu list, F18.5, F20.2) no longer contains a drive, that drive's answer is
    forgotten. If the drive is listed again later, it is asked again. So a USB stick that is
    removed and another one plugged in under the same letter gets the new stick's icon once the
    list has been read between the two. A swap with no read in between keeps the old icon
    (Q126).
  - A pending lookup is never sent again, and is not cancelled by being forgotten. Its answer is
    used when it comes.
  - File-type icons are never forgotten (F25.4 stands).
- F26.6 **Failure.** When Windows gives no icon for a drive, or one that cannot be converted,
  the slot stays empty. No error is shown and nothing is logged. The drive is not asked again
  unless F26.5 forgets it.
- F26.7 **Look and behaviour.**
  - The icon is drawn in its own colours, unchanged, on every state of the entry: normal,
    hovered, the selected drive button's `accent` fill, the highlighted list and menu entries, in
    every theme. The label's colours (T47, T54) do not change.
  - The slot is part of its widget. A click on a button's icon is a click on that button (F18.3),
    a click on the closed combo's icon opens the list, and a click on a list or menu entry's icon
    chooses that entry (F1.15, F20.4).
  - The buttons still never take keyboard focus (F18.6). The icon has no tooltip.
- F26.8 **Layout.**
  - With drive icons off, every drive widget is exactly as before F26: same rects, same text
    positions.
  - With drive icons on:
    - the closed combo keeps exactly its rect. Its label starts `side + icon_spacing` further
      right inside it;
    - the open combo list keeps its width, and each item keeps its height;
    - each drive button keeps its height and is wider by exactly `side + icon_spacing` (20
      points with the default fonts). This is a deliberate exception to F19.7 (Q123). The row
      then wraps by F18.4's rule. Only when the wider buttons need an extra line do the path
      header and the table move down, as F18.4 already does for any wrap;
    - drive-menu entries keep their height. In buttons mode the menu, an overlay, is wider by
      the same amount. In combo mode it keeps the combo's width;
    - no `Style::spacing` field, margin, panel, column or row size changes, and no rect outside
      the drive widgets moves.
- F26.9 **Platforms and the switch.**
  - Drive icons are on only when file icons are on (F25.7) *and* a drive icon provider is
    installed. `main.rs` installs both on Windows.
  - On macOS and Linux, and in every test that does not install a fake, there is no slot and no
    OS call.
  - There is no setting.
- F26.10 **One place to change the source.** Drive icons go through the same `IconProvider` seam
  (F25.9), under a new key kind `IconKey::Drive`. A later bundled icon set maps drive keys as it
  maps the other keys, for example all to one disk image. The panels, the selector code and the
  cache do not change.
- F26.11 **Examples** (headless tests with a fake drive-provider factory that gives a different
  solid-colour 16x16 image per drive and records every call). The drives are `C:\ D:\ E:\`, the
  left panel is in a tempdir on `C:`, and file icons are on with the F25 fake.
  - Buttons mode, after the icons arrive: the slot of each of `C:`, `D:` and `E:` shows that
    drive's colour. `C:` is selected (`accent` fill), and its icon is drawn on the fill.
  - The factory's providers were asked exactly three times, once per drive. After 50 more
    frames, a cursor move, Tab and a theme switch, it is still three. No drive key ever reaches
    the F25 file provider, and no file key ever reaches the drive providers.
  - Each button's height is the same as with drive icons off. Its width is the icons-off width
    plus `side + icon_spacing`. A click on `D:`'s icon reports `D:\` as the chosen drive.
  - Combo mode: the closed combo's rect is identical with drive icons on and off. Its slot shows
    `C:`'s colour, and the text `C:` starts `side + icon_spacing` further right than with icons
    off. Opened, the list shows three items with their colours and has the same width as with
    icons off.
  - Alt+F1: the drive-menu entries show the three colours, and the highlighted `C:` shows its
    icon on the `accent` fill.
  - With a factory whose lookup of `D:\` blocks until released: `C:` and `E:` show their colours
    and the rows show their file icons while `D:` is still empty, and the cursor moves. After the
    release, `D:`'s icon appears without further input.
  - After all three have arrived, the drive list becomes `C:\ D:\`, then `C:\ D:\ E:\` again:
    `E:\` has been asked twice, and `C:\` and `D:\` once each. Setting the same list again asks
    nothing.
  - In a share (F23.14's fake): the combo shows `\\` with an empty slot, and no drive key for it
    is asked.
  - With drive icons off (no drive provider), the rects of both table areas, both path headers,
    the combo or each drive button, and the column header are identical to a build without
    F26's code path (the T51 layout helper). No image is painted in any drive widget.

### F27 - No mouse-hover highlight on panel rows
Moving the mouse over a panel's list changes nothing on screen. Source: 2.28.

Acceptance criteria:
- F27.1 With the pointer over any row of either panel, the row looks exactly as it does with the
  pointer outside the window: the same fills, in the same rectangles and colours, and the same
  text colours. This holds for:
  - a plain row, a striped row, a marked row and the cursor row;
  - a row with or without an icon slot (F25), including with the pointer on the icon;
  - the active and the inactive panel;
  - a local folder, a share and a share list.
  Example: with the cursor on row 0 and the pointer resting on row 5 for two frames, no rectangle
  in row 5's band is filled with `widgets.hovered.bg_fill` or with the scroll bar's hover colour
  (5.5), and row 5's fills equal those of a frame where the pointer was never over the panel.
- F27.2 The cursor row's highlight is unchanged: `cursor_background` with `cursor_text` in the
  active panel, and no cursor row in the inactive one (F1.9). Marked rows keep `marked_text`
  (F1.12), and the stripes keep `list_stripe`.
- F27.3 The mouse works as before: a click moves the cursor and activates the panel, a
  double-click acts like Enter, and Ctrl+click toggles the mark (F1.10, F1.12, Q3), also on the
  icon slot (F25.6).
- F27.4 Hover feedback outside the panel rows stays: the scroll bar thumb under the pointer or
  being dragged (5.5), the drive buttons, the drive combo and its list, the drive menu and
  bookmark popup entries, the menu bar's `Settings` button, dialog and operations-strip buttons,
  and the Settings and Queue windows. The path header's tooltip (F23.2) still shows.
- F27.5 Nothing moves (F19.7). Every rectangle in the window is the same as before F27.

### F28 - Sorting a panel by column (Ctrl+F3-Ctrl+F6)
Each panel can be sorted by Name, Ext, Date or Size, ascending or descending, from the keyboard.
Source: 2.29. The points marked with a Q are assumptions (section 20).

Acceptance criteria:
- F28.1 **Order per panel.** Each panel has its own sort order: a column (Name, Ext, Date or
  Size) and a direction (ascending or descending). At start both panels are Name ascending, which
  is exactly F1.2's order. The order belongs to the panel for the rest of the session. It is not
  saved: the next start is Name ascending again, and the settings file does not change (Q135).
- F28.2 **Keys.** In the main window, with no modal dialog open:
  - Ctrl+F3 sorts the active panel by Name, Ctrl+F4 by Ext, Ctrl+F5 by Date and Ctrl+F6 by
    Size. The other panel does not change;
  - the key of the column the panel is already sorted by reverses the direction. The key of
    another column switches to that column, ascending (Q136);
  - example, starting from Name ascending: Ctrl+F3 gives Name descending, Ctrl+F3 again gives
    Name ascending, Ctrl+F5 gives Date ascending, Ctrl+F5 gives Date descending, Ctrl+F6 gives
    Size ascending, and Ctrl+F5 gives Date ascending (the last Date direction is not
    remembered);
  - only Ctrl alone counts. Ctrl+Shift, Ctrl+Alt (AltGr), Shift and Alt with F3-F6 do nothing
    new. Plain F3, F4, F5 and F6 still view, edit, copy and move (F22.1, F3.1, F4.1);
  - like other commands, the key ends a Shift sweep (F7.4) and closes an open quick search
    first (F8.11);
  - it also works while the command line has focus. The field keeps its text and its focus
    (F12.3, Q140). In the path field (F23.2) the keys stay with the field and do nothing;
  - while a modal dialog, the drive menu (F20) or the bookmark popup (F24) is open, the keys do
    nothing, because those take every key. In the Settings and Queue windows they do nothing
    (F10.2);
  - it works in a share list (F23.14) too. Share rows have no extension, date or size, so every
    column gives name order there, and descending reverses it.
- F28.3 **The order.** The rows are always in three groups: `[..]` first (when there is one,
  F1.3), then all directories, then all files. No column and no direction changes the groups.
  Inside each group, ascending order is:
  - Name: the full name, ignoring case (the lowercased name, ordinal), as in F1.2;
  - Ext: the Ext column's text (F1.4), ignoring case. An empty extension comes first.
    Directories have no extension (F1.4), so they are all equal here;
  - Date: the modification time, oldest first, at full precision, so two files shown with the
    same minute can still differ. An entry with no time comes before every entry with one;
  - Size: the size in bytes, smallest first. Directories all have size 0 (Q9), so they are all
    equal here.

  Entries that are equal in the column are ordered by name, ignoring case, and then by the exact
  name, ordinal (two names equal ignoring case only exist on a case-sensitive share). So the
  order depends only on the entries, never on the order the folder was read in. Descending is
  the exact reverse of ascending inside each group, ties included (Q137). `[..]` stays first, and
  directories stay before files.

  Example: a non-root folder with the directories `Alpha` (modified 03-01-2026 10:00), `beta`
  (01-01-2026 10:00) and `Gamma` (02-01-2026 10:00), and the files `a.md` (100 B, 03-02-2026
  10:00), `b.txt` (300 B, 01-02-2026 10:00), `C.TXT` (200 B, 02-02-2026 10:00), `README` (300 B,
  04-02-2026 10:00) and `d.md` (100 B, 01-02-2026 10:00). It is listed like this (`[..]` is first
  in every case and is left out of the table):

  | Order | Directories | Files |
  |---|---|---|
  | Name ascending | `Alpha`, `beta`, `Gamma` | `a.md`, `b.txt`, `C.TXT`, `d.md`, `README` |
  | Name descending | `Gamma`, `beta`, `Alpha` | `README`, `d.md`, `C.TXT`, `b.txt`, `a.md` |
  | Ext ascending | `Alpha`, `beta`, `Gamma` | `README`, `a.md`, `d.md`, `b.txt`, `C.TXT` |
  | Ext descending | `Gamma`, `beta`, `Alpha` | `C.TXT`, `b.txt`, `d.md`, `a.md`, `README` |
  | Date ascending | `beta`, `Gamma`, `Alpha` | `b.txt`, `d.md`, `C.TXT`, `a.md`, `README` |
  | Date descending | `Alpha`, `Gamma`, `beta` | `README`, `a.md`, `C.TXT`, `d.md`, `b.txt` |
  | Size ascending | `Alpha`, `beta`, `Gamma` | `a.md`, `d.md`, `C.TXT`, `b.txt`, `README` |
  | Size descending | `Gamma`, `beta`, `Alpha` | `README`, `b.txt`, `C.TXT`, `d.md`, `a.md` |

  More examples:
  - Ext ascending of the files `.gitignore`, `x.`, `a.md` and `B` gives `.gitignore`, `B`, `x.`,
    `a.md`. The first three have no extension (F1.4);
  - a file with no modification time is the first file under Date ascending and the last file
    under Date descending;
  - on a case-sensitive share, the files `A.txt` and `a.txt` are listed `A.txt`, `a.txt` under
    Name ascending and `a.txt`, `A.txt` under Name descending;
  - a drive root has no `[..]` and is sorted the same way.
- F28.4 **Re-sorting.** A sort key only reorders the rows already shown:
  - the cursor stays on the same item, which moves to its new row and is scrolled into view
    (F1.8, Q139). Example: in the F28.3 folder at Name ascending with the cursor on `README`
    (row 8), Ctrl+F3 gives Name descending with the cursor on `README` at row 4. On `[..]` the
    cursor stays on row 0;
  - marks stay on the same items (F1.12), and the status line does not change (F1.14);
  - the folder is not read again. There is no disk access, no network request and no pending
    status (F23.3). The other panel, both paths and the command line's text do not change;
  - in an empty panel (for example an empty drive root) only the order is recorded.
- F28.5 **The order stays with the panel.** Every listing a panel shows from then on is in that
  panel's order: entering a folder, going up, `cd`, the drive selector and drive menu, a
  bookmark, the path field, a refresh after a file operation (F1.16), a network folder or share
  list read in the background (F23.9), and the share list reached by going up (F23.15). The
  landing rules apply to the sorted rows:
  - going up puts the cursor on the folder just left, wherever it now is (F1.10). Example: at
    Date descending in the F28.3 folder, Enter on `[Gamma]` and then Backspace give the same
    order with the cursor on `[Gamma]` at row 2;
  - after F7 the cursor is on the new directory at its sorted row (F2.2). Example: in a folder
    with the directories `a` and `c` at Name descending, creating `b` gives `[..]`, `[c]`, `[b]`,
    `[a]` with the cursor on `[b]` (row 2);
  - a refresh keeps the cursor on the same name (F1.16).
- F28.6 **Rows follow the shown order.** Every row-based feature works on the rows as shown:
  Up/Down, PageUp/PageDown, Home/End, Insert's move down (F1.12), Shift marking (F7), quick
  search and its next and previous match (F8), Enter and Ctrl+PageDown, and the mouse. Copy, move
  and delete act on the same items as before (F1.13). Only the order they are listed in may
  differ.
- F28.7 **Header mark.** The header of the column a panel is sorted by shows a small filled
  triangle right after its title: pointing up for ascending, pointing down for descending
  (Q138). It is drawn in the title's own colour, 4 px after the title's right edge, 7 px wide and
  4 px tall, and centred on the title vertically. The other three headers show no mark. Both
  panels show their own mark, active or not, so at start each panel shows it after `Name`,
  pointing up.
  - Nothing moves (F19.7). With any of the eight orders, the four titles, the table area, the
    rows and the status line are in exactly the same rectangles as with Name ascending, and as
    before F28. The mark is painted in empty space in the header cell and takes no layout room.
  - Clicking a header still does nothing (Q4, Q141).

### F29 - Command line hidden while empty and unfocused
The command-line row disappears when there is nothing in it and nobody is typing in it, and the
panels get its space. Source: 2.30. The user settled that the whole row hides. The rest is our
own design (Q144, Q145). The mechanism is in 5.17.

Acceptance criteria:
- F29.1 **When it is shown.** The command-line row is the prompt and the field together (F12.1).
  It is drawn on a frame exactly when at least one of these holds:
  - the field's text is not empty (one or more characters, spaces included);
  - the field has keyboard focus;
  - the history popup (F30) is open.
  Otherwise the whole row is not drawn: no prompt, no field, no empty strip and nothing to click.
  At startup the text is empty and the field has no focus, so the row is hidden.
- F29.2 **Appearing.**
  - Typing (F12.2): the row appears on the same frame as the first typed character. The field
    has focus, holds that character, and the text cursor is after it. The rest of that frame's
    typing also goes into the field. Example: from a fresh start, typing `cd src` shows the row
    with `cd src`.
  - Ctrl+Up or Ctrl+Down from the panels shows it too, focused, with the history popup open
    (F30.3).
  - Nothing else shows it. While it is hidden there is nothing to click (Q145). Space, Alt with
    typing (the quick search), the panel keys, dialogs, the drive menu, the bookmark popup and
    the path field do not show it.
- F29.3 **Disappearing.** F29.1 is checked again on every frame:
  - Esc in the field (F12.4) clears it and gives focus back to the panels. The row is hidden on
    that frame;
  - Enter on an empty field (F12.4) gives focus back. The row is hidden on that frame. A field
    holding only spaces keeps its text (F12.4), so that row stays;
  - a successful `cd` or terminal start clears the field and gives focus back (F12.7, F21.5). The
    row is hidden on that frame;
  - a failure (F12.8, F21.6) keeps the text, so the row stays, behind the Error dialog;
  - when an empty field loses focus in another way, such as a click on a panel row, a drive
    button, the path header or the menu bar, the row is hidden from the next frame. A field with
    text stays shown after losing focus (F12.3 is unchanged);
  - deleting the last character while the field has focus keeps the row (it still has focus);
  - Tab with the field focused keeps its focus (F12.3), so the row stays.
- F29.4 **The panels take the space** (a deliberate exception to F19.7, Q144).
  - While the row is hidden, the area below both panels that it used is given to the panels.
    Both table areas reach further down by exactly the row's height (the full height of the
    command line's bottom panel), and the status lines (F1.14) or quick-search lines (F8.3) move
    down with the table areas' bottom edges. More rows fit (`page_rows`, F1.8).
  - Nothing else moves. The menu bar, the path headers, the drive combo or drive buttons, the
    column headers, the tops, lefts and rights of the table areas, and the rows already shown are
    in the same place. The operations strip (F15), when it is shown, stays at the bottom of the
    window with the same rect, and the panels end directly above it.
  - When the row appears again, the table areas get shorter by the same amount. If the cursor row
    would then be cut off at the bottom, the list scrolls so that it stays in view (F1.8).
- F29.5 **Nothing else changes.** While it is shown, the row looks and works exactly as F12, F21
  and F23.6 say: the same place (below both panels, above the operations strip), the same height,
  the same prompt (front-elided, with its tooltip), the same field width, colours and focus
  border, the same key routing, and the same `cd` and terminal behaviour. Hiding and showing never
  change the field's text, the active panel or anything else.
- F29.6 **Examples** (headless frames, left panel active in a tempdir with the subfolder `sub`):
  - Fresh start: no prompt text and no field are painted. Each table area's bottom edge is lower,
    by the row's height, than in a frame where the row is shown with the text `x`.
  - Type `c`: on that frame the row is shown, the field has focus and holds `c`, and the text
    cursor is at 1. Backspace: the row stays, empty and focused. Then a click on a panel row:
    the cursor moves to that row, and from the next frame the row is hidden.
  - Type `cd sub`, Enter: the panel shows `sub`, and the row is hidden on that frame.
  - Type `cd nosuch`, Enter: the Error dialog opens, and the row shows `cd nosuch`. After OK the
    row still shows `cd nosuch`, without focus.
  - Type `dir`, then click a panel row: the row stays, showing `dir`, without focus.
  - Type `c`, Esc: the row is hidden on that frame.
  - Type `c`, Tab: the right panel becomes active, and the row stays with `c`, focused.
  - With the operations strip shown (F15): the strip's rect is the same with the row hidden and
    shown, and with the row hidden the table areas end directly above the strip.
  - 60 files, the cursor on the last row that is fully visible while the row is hidden. Type
    `x`: the row appears, and on the next frame the cursor row's text is painted inside the
    shorter table area.

### F30 - Command-line history and its popup
The command line remembers the commands submitted in it, saves them, and lists them in a popup
above the field, where typing filters them and Enter or a click puts one into the field. Source:
2.30. The user settled that the history persists and that choosing an entry fills the field
without running it. The rest is our own design (Q143, Q146-Q155). The mechanism is in 5.17.

In the examples, the **example history** is, from oldest to newest:
`cd D:\Projects`, `git status`, `dir /b`, `git log --oneline`, `notepad todo.txt`.

Acceptance criteria:
- F30.1 **What is recorded.**
  - Every Enter in the command line that submits a text that is not empty after trimming
    records the trimmed text, before the command is handled. This covers `cd` commands in every
    F12.5 form (bare `cd` included), terminal commands (F21), and successes and failures alike:
    a `cd nosuch` that shows the F12.8 error is recorded, and so is a command whose terminal
    cannot be started (F21.6) (Q149).
  - Enter on an empty or whitespace-only field records nothing.
  - Only the command line records. The path field (F23.2), bookmarks (F24), the drive menu and
    choosing a history entry (F30.7) record nothing.
  - **No duplicates.** Texts are compared exactly, case and inner spaces included. If the text is
    already in the history, that entry is removed and the text is added as the newest entry. So
    each text appears at most once, at the place of its last use. Submitting the newest entry
    again changes nothing.
  - **At most 200 entries** (Q150). When an addition makes it 201, the oldest entry is dropped.
- F30.2 **Storage.**
  - The history is the `commands` array of the `[command_history]` table in the settings file,
    from oldest to newest (5.17 schema). The default is an empty list.
  - Every change is saved to the settings file at once (F6.5: `.tmp`, then rename), the whole file
    as for bookmarks (F24.7).
  - It is loaded at startup with the other settings (F6.6), so it persists across restarts. A
    file with more than 200 entries keeps only the newest 200, in order. The file itself is
    rewritten at the next save.
  - Any array of strings is valid. A `commands` value that is not an array of strings makes the
    file invalid (F6.6). Entries are used as stored, so hand-edited duplicates or empty strings
    are kept and shown.
  - **A failed save is silent** (Q151), including with no settings location (F6.9). The entry
    is still in the history for this session. No Error dialog and no message are shown, and the
    command is handled as usual.
  - The Settings window has no history controls. Its OK keeps the current history, including
    commands submitted while the window was open. Its Cancel changes nothing. Moving the settings
    folder (F6.15) moves the history with the rest of the file.
- F30.3 **Opening.** Ctrl+Up or Ctrl+Down opens the **history popup** (Q146).
  - Only Ctrl alone counts. Shift+Ctrl and Ctrl+Alt (AltGr) with Up/Down do nothing new. Plain
    Up/Down and Shift+Up/Down keep their meanings (F1.8, F7).
  - With the command line focused: the field keeps its text and its focus, and the text cursor
    goes to the end of the text. The keys no longer move the field's text cursor to the start or
    the end (F12.3).
  - From the panels (no dialog and no popup open, and the path field not focused): the command
    line gets focus and is shown (F29.2), with the text cursor at the end of whatever text it
    already holds, and the popup opens.
  - Like any other command, the key ends a Shift sweep (F7.4) and closes an open quick search
    first (F8.11). It never starts a quick search. It also works in a share list (F23.14).
  - It is ignored while a modal dialog is open. In the Settings and Queue windows it does nothing
    (F10.2). While the path field has focus, the keys stay with that field (F23.2) and open
    nothing.
  - While the drive menu is open they do nothing (F20.3). While the bookmark popup is open they
    still move the highlighted bookmark (F24.6).
  - It opens even when the history is empty (F30.4).
  - When it opens, the list is filtered by the field's current text (F30.5), and the **newest**
    matching entry is highlighted. Pressed while the popup is already open, the two keys move the
    highlight (F30.6) instead.
- F30.4 **Look and place:** a popup drawn directly above the command-line field.
  - Its bottom-left corner is at the field's top-left corner, and it is exactly as wide as the
    field, so it never covers the prompt. Its bottom edge stays on the field's top edge on every
    painted frame, also on a frame where the number of rows changes because of typing.
  - It lists the matching entries (F30.5) in history order: **oldest at the top, newest at the
    bottom**, next to the field (Q148). Each row is one line with the entry's full text. A text
    that does not fit is cut at the end with `…`, and hovering over such a row shows the full text
    as a tooltip.
  - The highlighted entry is drawn like the highlighted entry of the drive menu and the bookmark
    popup: an `accent` fill with `on_accent` text (5.7).
  - At most 12 rows are visible at once. A longer list scrolls, and the highlighted entry is
    always in view. The popup is also never taller than the room between the field's top and the
    top of the window's content area.
  - Below the list, a hint line in `muted_text`, wrapped to the popup's width:
    `Up/Down: move · Enter: put in command line · Esc: close · Type to filter`
  - With an empty history, the list area shows `No commands yet.` in `muted_text`. With entries
    but no match, it shows `No matching commands.` in `muted_text`. Nothing is highlighted then.
  - It is drawn on top, so nothing else moves or changes size (F19.7). It has the container
    radius (F19.5).
- F30.5 **Typing filters the list.**
  - While the popup is open, the field keeps working as a text field, as in F12.3: typed text,
    Space, Backspace, Delete, Left/Right, Home/End, selection with Shift, Ctrl+A, copy, cut,
    paste and IME input all edit the field's text.
  - The list shows exactly the entries that contain the field's whole current text anywhere in
    them, ignoring case (Unicode lowercase on both sides). The text is taken literally, spaces
    included: no regex, no wildcards and no trimming. The F8 match-mode setting does not apply
    (Q152). An empty field shows every entry.
  - After every change of the field's text, the highlight goes to the newest matching entry, or
    to nothing when nothing matches.
  - Moving the highlight never changes the field's text (Q147). Only choosing does (F30.7).
  - Examples with the example history:

    | Field text | Rows shown (top to bottom) | Highlighted |
    |---|---|---|
    | (empty) | all five | `notepad todo.txt` |
    | `git` | `git status`, `git log --oneline` | `git log --oneline` |
    | `LOG` | `git log --oneline` | `git log --oneline` |
    | `status` | `git status` (a match in the middle, not a prefix) | `git status` |
    | `o` | `cd D:\Projects`, `git log --oneline`, `notepad todo.txt` | `notepad todo.txt` |
    | `git l` | `git log --oneline` | `git log --oneline` |
    | `d:\p` | `cd D:\Projects` | `cd D:\Projects` |
    | `zz` | `No matching commands.` | none |
- F30.6 **Keys while the popup is open** (main window):
  - Up and Ctrl+Up highlight the next older matching entry (the row above). Down and Ctrl+Down
    highlight the next newer one (the row below). They stop at the oldest and the newest entry
    (no wrap-around);
  - Enter chooses the highlighted entry (F30.7). With nothing highlighted, it does nothing and
    the popup stays open (Q153);
  - Esc closes the popup. The field keeps its text and its focus. A second Esc then clears the
    field (F12.4);
  - the editing keys of F30.5 go to the field;
  - Tab, Ctrl+PageUp, Ctrl+PageDown, Ctrl+\, Ctrl+, , Ctrl+D, Ctrl+F3-Ctrl+F6, Alt+F1 and Alt+F2
    do nothing while the popup is open: no panel switch, no navigation, no Settings, no bookmark
    popup, no sorting and no drive menu (Q153). The other keys the field ignores (the F-keys,
    PageUp/PageDown, Insert) still do nothing;
  - no command runs, no quick search starts, and no dialog opens.
  Alt+F4 still asks to close the window (F17), and that closes the popup (F30.8).
- F30.7 **Choosing an entry** (Enter, or a click on its row) closes the popup and puts the
  entry's full text into the field, replacing whatever was there. The field keeps its focus, and
  the text cursor is at the end. **Nothing runs:** the user can edit the text, and Enter then
  submits it as usual (F12.5, F21). Choosing changes nothing else: not the panels, not the marks
  and not the history. The entry is recorded again only when it is submitted.
- F30.8 **Closing.** Besides Esc and choosing, the popup closes, with no other change, in these
  cases:
  - the field loses focus. This includes a mouse press anywhere outside both the popup and the
    field, and that click then also does what it normally does (for example, moves a panel's
    cursor);
  - a modal dialog opens in the main window, for example the F17 close confirmation or a waiting
    F10.6 error;
  - the path field opens (F23.2);
  - any other command reaches the app (the dispatch-order rule, 5.17).
  A press inside the popup (on a row, the hint or its scroll bar) or on the field does not close
  it, and does not take the focus away from the field. Typing never closes it. At most one of the
  drive menu, the bookmark popup and the history popup is open at a time.
- F30.9 **Examples.** The settings location is a tempdir, launches go to a recording launcher
  (5.8), and the history is the example history. The left panel is active in a local folder `L`,
  and the command-line row is hidden. The steps follow on from each other until the first
  separate example.
  - Ctrl+Up: the row appears, focused and empty, and the popup above the field lists all five
    entries with `notepad todo.txt` highlighted at the bottom.
  - Up, Up: `dir /b` is highlighted. The field is still empty.
  - Ctrl+Down: `git log --oneline` is highlighted.
  - Enter: the popup closes. The field holds `git log --oneline`, has focus, and the text cursor
    is at the end. Nothing was launched.
  - Enter: the terminal is started with `git log --oneline` (F21). The field is cleared and the
    row is hidden. The history is now `cd D:\Projects`, `git status`, `dir /b`,
    `notepad todo.txt`, `git log --oneline`, and `settings.toml` holds that list in that order.
  Separate examples, each starting from the setup above:
  - Type `git`, then Ctrl+Up: the popup shows `git status` and `git log --oneline`, with
    `git log --oneline` highlighted. Type ` s`: only `git status` is shown, and it is highlighted.
    Backspace twice: both are shown again, with `git log --oneline` highlighted. Type `X`:
    `No matching commands.`, and Enter does nothing. Esc: the popup closes, and the field holds
    `gitX` and has focus.
  - Type `dir`, then Ctrl+Down: the popup opens with `dir /b`, the only match, highlighted. A
    click on that row: the field holds `dir /b`.
  - With the popup open, a click on a panel row: the popup closes, the cursor moves to that row,
    and the field loses focus.
  - With the popup open, Tab, Ctrl+D and Alt+F1 change nothing, and the popup stays open.
  - With a quick search open, Ctrl+Up closes the search and opens the popup.
  - With the bookmark popup open, Ctrl+Up moves the highlighted bookmark, and the history popup
    does not open. With the drive menu open, Ctrl+Up does nothing.
  - With the F7 dialog open, Ctrl+Up does nothing.
  - With the path field focused, Ctrl+Up opens nothing.
  - Type `cd nosuch`, Enter: the F12.8 Error dialog opens, and `cd nosuch` is now the newest
    entry.
  - Type `  dir /b  `, Enter: `dir /b` moves to the newest place, and the history still has five
    entries.
  - With 200 entries, a new command drops the oldest one, and 200 remain.
  - A settings file whose `commands` has 250 entries loads the newest 200, in order.
  - With no settings location, a submitted command is in the history for this session, and no
    dialog opens.
  - Settings is opened, a command is submitted, and Settings OK is pressed: the command is still
    in the history and in the file.
  - With an empty history, Ctrl+Up shows `No commands yet.`, and Enter, Up and Down do nothing.
  - A fresh startup load of the settings file gives the same history in the same order.

### F31 - Volume labels in the drive menu
Each entry of the Alt+F1/Alt+F2 drive menu shows the drive's volume label after its letter.
Source: 2.31. The judgment calls are Q157-Q159, and the mechanism is in 5.18.

Acceptance criteria:
- F31.1 **Where.** Only in the entries of the Alt+F1/Alt+F2 drive menu (F20). The closed drive
  combo box, its open list and the drive buttons keep exactly their text (`C:`) and their rects,
  and no label is ever read for them.
- F31.2 **Text.** A drive whose volume has a label is shown as its letter label, one space and
  the label: `C: Data`. A drive with no label is shown as `C:`, as today.
  - The label is the one Windows reports for the drive's root (`GetVolumeInformationW`), the
    label Explorer shows in the drive's Properties. Its case is kept.
  - It is cleaned before use: control characters are removed, then leading and trailing
    whitespace is trimmed (FAT volumes pad their labels with spaces). A label that is empty after
    cleaning counts as no label.
  - For a mapped network drive it is the label of the remote volume, which is often empty
    (Q159).
- F31.3 **Look.** Each entry stays one line of the same height. Its text is never wrapped or cut:
  the menu is as wide as its widest entry (and in combo mode at least as wide as the combo box,
  as before). The F26 icon comes before the whole text. The highlighted entry is drawn as before,
  the whole text in `on_accent` on `accent`. The menu is an overlay, so nothing else moves when
  it grows.
- F31.4 **Responsiveness.**
  - The UI thread never reads a label and never waits for one.
  - Each listed drive is asked on its own background thread when the menu opens and when it
    moves to the other panel (F20.3).
  - While a drive's answer is pending, its entry shows that drive's last answer from this run,
    or just `C:` if there is none. When the answer arrives, the window repaints without input,
    and the menu grows if it needs to (from the next frame at the latest).
  - A drive whose lookup takes long or never returns keeps its current text. Every other entry,
    every key and every click keep working, and the app still exits at once.
- F31.5 **Freshness.** The labels are asked again every time the menu opens, so a renamed volume
  or a different USB stick under the same letter shows its new label the next time. A drive whose
  previous lookup has not returned is not asked again until it does. When the menu opens, the
  answers for drives that are not in its freshly read list are forgotten.
- F31.6 **Failure.** A lookup that fails (drive not ready, access denied, any other error) means
  no label. No error is shown and nothing is logged.
- F31.7 **Nothing else changes.** F20.3's letter keys still choose by drive letter only: with
  `C: Windows` listed and no `W:` drive, `W` does nothing. Enter, a click, Esc and every other
  F20 rule are unchanged.
- F31.8 **Platforms.** Windows only in this pass. On macOS and Linux, and in every test that does
  not install a fake lookup, no label is read and every entry is `C:` as today.
- F31.9 **Examples** (a fake drive list `C:\ D:\ E:\ F:\` and a fake lookup: `C:\` gives
  `Windows`, `D:\` gives an empty text, `E:\` gives `  Backup  `, `F:\` blocks until released;
  every call is recorded):
  - Before any Alt+F1, in combo mode and in buttons mode, the lookup has not been called.
  - Alt+F1: the lookup is called once for each of the four drives. Once C, D and E have
    answered, the entries read `C: Windows`, `D:`, `E: Backup` and `F:`, and each is painted on
    one line, in full.
  - While F is blocked, Down and Down highlight `E: Backup`, `W` does nothing, and Esc closes the
    menu.
  - Alt+F1 again with F still blocked: C, D and E are asked again, F is not. That is 7 calls in
    all. The entries show the earlier labels at once.
  - With a fake that gives `Win11` for `C:\` and holds that answer: the entry still reads
    `C: Windows` (from the earlier answer). After the release it reads `C: Win11`, with no
    further input.
  - The drive list becomes `C:\ D:\` and Alt+F1 opens: `E:\`'s answer is forgotten. The list
    becomes `C:\ D:\ E:\` and Alt+F1 opens: `E:` shows just `E:` until E answers again.
  - Alt+F1, then Alt+F2: the menu moves to the right panel, and every drive not pending is asked
    again.
  - The combo box text, its list items and the drive buttons read `C:`, `D:`, `E:`, `F:` before,
    during and after all of this.
  - In buttons mode the menu is at least as wide as `E: Backup` plus the entry's padding. In
    combo mode it is at least as wide as the combo box.
  - With no lookup installed, every F20 and F26 example gives the same result as before.

### F32 - Tab moves between a dialog's controls, in every dialog
Tab and Shift+Tab move the keyboard focus through every dialog's controls, the way they already
do in the Connect to server dialog, and Enter presses the focused button. Source: 2.31. The
judgment calls are Q160-Q162, and the mechanism is in 5.18.

Acceptance criteria:
- F32.1 **Which dialogs.** All six main-window dialogs and the Settings window. In each, the
  controls in Tab order are:
  - Error: OK;
  - Create directory, Copy and Move: the text field, OK, Cancel;
  - Delete (also the permanent delete of F23.7): Yes, No, Cancel;
  - Close while an operation is running (F17.2): Yes, No;
  - Close with nothing running (F17.3): `Don't ask again`, Yes, No;
  - Connect to server: User name, Password, OK, Cancel;
  - Settings: unchanged from T46 (the tab row, the selected tab's controls, OK, Cancel).
  The Queue window, the drive menu, the bookmark and history popups and the operations strip are
  not dialogs and do not change (Q160).
- F32.2 **Tab and Shift+Tab.** Tab moves the focus to the next control in that order, and
  Shift+Tab to the previous one.
  - At the end they wrap: Tab on the last control focuses the first, and Shift+Tab on the first
    focuses the last.
  - A disabled control is skipped. So with an empty name in Create directory, Tab goes from the
    field straight to Cancel.
  - With nothing focused (for example after a click on the dialog's empty space), Tab focuses
    the first control and Shift+Tab the last.
  - The focus never leaves the dialog. Nothing behind it is focused, and the panels do not
    switch (F1.9 applies only while no dialog is open).
  - The move shows at once, also when egui applies it on the following frame (5.18).
- F32.3 **Focus when a dialog opens** does not change: the field (Create directory, Copy, Move),
  Yes (Delete, and Close with nothing running), No (Close while running), User name or Password
  (Connect to server, F23.5), nothing (Error, Settings).
- F32.4 **Enter presses the focused button.** While a dialog button has keyboard focus, Enter
  does what a click on that button does: OK and Yes confirm, No and Cancel cancel. While a text
  field, the checkbox or nothing has focus, Enter means the dialog's default button, as before
  (F5.1, F6.4, F17.5): OK or Yes, or No in the Close dialog of F17.2. Enter in a text field still
  does nothing while OK is disabled (F2.4, F23.5).
- F32.5 **Space and Esc.** Space on a focused button presses it, and Space on the checkbox
  toggles it (both as today). Esc means Cancel (or No) wherever the focus is.
- F32.6 **The main window does not change.** With no dialog open, Tab switches panels and
  nothing in the main window takes keyboard focus from Tab (F1.9, F6.1, F18.6).
- F32.7 **The Settings window.** Tab and Shift+Tab work as today. With OK or Cancel focused,
  Enter presses that button, so Enter on Cancel is the same as Cancel (F6.3). Anywhere else Enter
  is OK, and the F6.4 popup exception stays.
- F32.8 **Arrow keys.** In the Delete and Close dialogs the arrow keys may now move the focus
  between the buttons, as egui already lets them do in the other dialogs. They never move it out
  of the dialog. In a text field, Left and Right still move the text cursor (Q162).
- F32.9 **Examples** (headless frames through `CommanderApp::frame`, a tempdir with `readme`, the
  recording trash fake and the settings location in a tempdir):
  - F7 on `readme`: the field is focused. Tab: OK. Tab: Cancel. Tab: the field. Shift+Tab:
    Cancel. Enter: the dialog closes and no directory is created.
  - F7 on `[..]` (empty name): Tab goes from the field to Cancel, and Tab again to the field.
  - F8 on `readme`: Yes is focused. Tab: No. Enter: the dialog closes and nothing is deleted.
    F8 again: Tab, Tab, Tab: Yes. Shift+Tab: Cancel. Space: the dialog closes and nothing is
    deleted. F8 again: Tab, Shift+Tab, Enter: a delete job for `readme` is queued.
  - F5 on `readme`: the field is focused. Tab: OK. Tab: Cancel. Enter: no job is queued.
  - Close requested with a job queued: No is focused. Shift+Tab: Yes. Enter: the exit is
    approved. With nothing running: Yes is focused. Shift+Tab: `Don't ask again`. Space: it is
    ticked. Tab: Yes. Enter: `confirm_exit = false` is saved and the exit is approved. Again with
    nothing running: Tab: No. Enter: the app keeps running and nothing is saved.
  - Connect to server with the user name `bob`: Password is focused. Tab: OK. Tab: Cancel. Enter:
    the dialog closes and no new connection is attempted. Tab ten more times from a fresh dialog:
    the focus is always on one of its four controls.
  - An Error dialog: Tab focuses OK. Tab again: still OK. Enter: it closes.
  - Settings on the `General` tab: Tab until Cancel is focused, then Enter: the window closes and
    the settings are unchanged. With the `On close` checkbox focused, Enter is OK.
  - With no dialog open, Tab switches panels (the existing F1.9 tests).

### F33 - The main window's position, size and maximized state are remembered
Source: 2.31. The judgment calls are Q163-Q167, and the mechanism is in 5.18.

Terms: **physical pixels** are the screen's own pixels in Windows desktop coordinates (the
primary monitor's top-left is 0,0; other monitors can be at negative coordinates). **Logical
pixels** are physical pixels divided by the monitor's scale (96 DPI = scale 1.0, Windows' "device
independent pixels"). The **normal placement** is the window's position and size when it is
neither maximized nor minimized; it is also where "Restore" returns a maximized window to.

Acceptance criteria:
- F33.1 **What is saved,** in the settings file's `[window]` table:
  - `x`, `y`: the top-left corner of the window's frame (title bar included) in its normal
    placement, in physical pixels;
  - `width`, `height`: the size of the window's content area (inside the frame) in its normal
    placement, in logical pixels;
  - `dpi`: the DPI of the monitor the window was on in its normal placement (96 at 100 %, 144 at
    150 %);
  - `maximized`: whether the window was maximized.
  The five placement values are the last normal placement seen in this run. If the window was
  never in a normal placement during the run (it opened maximized and stayed so), the values
  loaded at startup are kept. `maximized` is the state the window was last seen in while not
  minimized. So closing a minimized window saves the state from before it was minimized.
- F33.2 **When.** Once, when the app exits: after the F17 confirmation, with Alt+F4, the close
  button, or Close from the taskbar. Nothing is saved while the app runs.
  - The file is written only if a `[window]` value differs from what was loaded at startup.
  - It is written like every other save: the whole file, `.tmp` then rename (F6.5).
  - A failure is silent, and the app still exits (F17.7, Q151). With no settings location (F6.9)
    nothing is written.
  - Settings OK during the run never changes `[window]`. Moving the settings folder (F6.15)
    moves it with the rest of the file.
- F33.3 **Loading.** All `[window]` keys are optional. A value of the wrong type makes the file
  invalid (F6.6). The normal placement is used only when all five values are present and in
  range: `width` and `height` from 100 to 100000, `dpi` from 48 to 960, and `x` and `y` from
  -1000000 to 1000000. Otherwise the window opens at the default size and place, as today, with
  no error. `maximized` is used on its own either way.
- F33.4 **Restoring a normal window.** The window opens on the monitor it was on, with its
  content area `width` x `height` logical pixels and its frame's top-left at `x`,`y`. When every
  monitor uses the same scale, it appears there directly, with no visible move.
- F33.5 **Restoring a maximized window.** The window opens maximized on the monitor that holds
  its saved normal placement. Restore (the title-bar button, or a double-click on the title bar)
  then gives the saved normal placement.
- F33.6 **Monitors with different scales.** Windows creates the window on the primary monitor or
  on the monitor the app was launched from. When that monitor's scale differs from the saved
  monitor's, the window can open in the wrong place. Then, on its first frame, it is moved to
  `x`,`y` exactly, and maximized there again if it was saved maximized. One visible jump on such a
  setup is accepted (Q165).
- F33.7 **A monitor that is gone.** The saved placement is usable only if its **title-bar strip**
  touches a connected monitor. The strip runs from `x` to `x + width x dpi / 96` and from `y` to
  `y + 32 x dpi / 96`, in physical pixels. If it touches none (the monitor was disconnected, or
  the arrangement or the resolution changed so that the place is off every screen):
  - the saved position is not used; when the *fallback monitor's work area* (see below) is known,
    the window is requested at that work area's own top-left corner instead, converted to logical
    pixels at the work area's own DPI (T116 MAJOR 2, Finding 25's own live repro: Windows' own
    default placement, `CW_USEDEFAULT`, is an arbitrary offset from the monitor's top-left - not
    from its work area's - measured at physical (342, 342), which on its own still pushed even a
    correctly size-clamped window's bottom edge 342 physical pixels past the bottom of the work
    area). Only when no work area is known at all does Windows place the window as on a first
    start, unmoved;
  - the saved size is still used, limited to that *fallback monitor's work area* (its full
    rectangle minus any taskbar) minus the window's frame - not the monitor's full size (T116,
    Finding 25: the un-narrowed size could otherwise request a window taller than the usable area,
    leaving its bottom edge, including the status bar, below the taskbar and unreachable until the
    user resized or moved it themselves). The fallback monitor is the primary monitor (the closest
    a pure function can get, before the window exists, to the monitor `CW_USEDEFAULT` actually
    uses - see 5.18); "the window's frame" here models the title bar for height (F33.7's own
    32-logical-pixel `title_bar_rect` term) and a modest side-border allowance for width - 8
    logical pixels on each side (16 total), standing in for winit's invisible resize border, since
    winit's requested position is the window's *outer* corner, not its content's: capping width at
    the work area's full size, with nothing subtracted, would otherwise still let the content's
    right edge land 8 logical pixels past the work area once the window is placed at that corner;
  - `maximized` still applies, on that monitor;
  - there is no first-frame move from `startup_fix` (the creation-time position/size request above
    is a separate mechanism - see 5.18 "Window geometry"), but see the exception just below for a
    maximized window.
  A window that is only partly off-screen, with its title-bar strip still on a monitor, opens
  where it was saved.
  - **The one first-frame exception, found during T111's review.** Requesting both a size and
    `maximized` on `NativeOptions`, with no position (since the saved one is off-screen), makes
    winit resize the already-maximized window directly - by the time it compares sizes they
    already match, so winit's own internal "is this maximized" bookkeeping never clears, and the
    later `set_maximized(true)` call then does nothing (winit thinks it's already there). The
    real window ends up a small, wrongly-placed frame that still carries maximized chrome (a
    Restore glyph, no resize borders) instead of genuinely filling the monitor. A real position
    move (any on-screen case) avoids this, since `set_outer_position` does clear winit's flag.
    So on the first frame, when the saved spot is off-screen AND `saved.maximized` is true AND
    the window reports as maximized already, `startup_fix` sends `[Maximized(false),
    Maximized(true)]` - a same-monitor re-maximize cycle to force winit to reconcile its
    bookkeeping with the real OS state. This is not a position move (F33.7's "no first-frame
    move" still holds), just a state fix.
  - **T117, Finding 26: hiding the cycle.** Without hiding it somehow, the window is shown at the
    small, wrongly-placed frame *before* the re-maximize cycle's commands reach it, then visibly
    grows to full screen as Windows animates the `Maximized(true)` call (measured live at roughly
    200-270ms) - cosmetic, but janky, and repeats on every launch until the user manually
    restores the window once. `ViewportBuilder::with_visible(false)` on `NativeOptions` cannot
    fix this on its own: eframe's own native backends already force every window hidden at
    creation *and* unconditionally show it again right after the first frame's content is
    rendered (upstream's own fix for a white flash on startup, `EpiIntegration::post_rendering`),
    both independent of whatever `visible` the `ViewportBuilder` requested, and both happening
    *before* this same first frame's own `ViewportCommand`s (the ones `startup_fix` returns) are
    applied to the real window. A first version of this fix bracketed the cycle with
    `ViewportCommand::Visible(false)`/`Visible(true)` instead - reviewed and reverted: winit's own
    `apply_diff` (`platform_impl/windows/window_state.rs`) calls Win32
    `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)` for every `Maximized` change regardless of
    any prior `Visible(false)`, and both of those calls show *and activate* the window - so hiding
    it again afterward handed window-manager activation to whatever window was previously in the
    foreground, and Windows' foreground-lock rules then could not reliably reclaim it. Measured
    live: Commander ended up in the foreground 0 times in 12 runs with that fix, versus 10 of 12
    on the pre-fix baseline - a real regression, worse than the cosmetic flash it was meant to
    fix. The real fix is a DWM window-cloak instead, entirely outside `startup_fix`:
    `window_geometry::should_cloak_at_creation` makes the same off-screen-and-maximized check
    `startup_fix` itself does, and if it answers `true`, `main.rs`'s window-creation closure
    cloaks the real window via `window_geometry::set_window_cloaked` (`DwmSetWindowAttribute`,
    `DWMWA_CLOAK`) *before* the window can ever be shown. A cloaked window is invisible to the
    user but Win32 still considers it shown for activation/z-order purposes, so the `ShowWindow`
    calls `startup_fix`'s cycle triggers can proceed - and leave Commander activated - without
    anything appearing on screen. `ui/mod.rs`'s `CommanderApp` uncloaks it again
    (`set_window_cloaked` with `cloaked = false`) one frame later, from `eframe::App::logic` (the
    only place with a real `eframe::Frame`/window handle to call it through), once `startup_fix`'s
    cycle has had a frame boundary to actually reach the real window - see 5.18 "Window geometry"
    for the exact state machine (`CommanderApp::set_cloaked_at_creation`, `CloakState`).
  - **T125, Finding 34: the cycle itself, and its cloak, widened to every saved-maximized launch.**
    Both paragraphs just above describe the mechanism as T117 first built it, for the off-screen
    case only - at the time, an on-screen saved-maximized window was requested `maximized` directly
    on `NativeOptions` at creation, which needed none of this. T125's own live, high-frame-rate
    screen capture (see 5.18's "Capture-verification method" note) found that up-front request
    itself visibly flashed a blank window on screen too, on *every* saved-maximized launch, not
    just the off-screen one - winit's own window-creation code shows, then hides, then re-shows the
    window before the GPU device for it even exists. The fix: creation now requests `maximized` up
    front only when there is no usable saved placement at all (nothing else to work from either
    way); otherwise the window is always created non-maximized, at its saved normal rect, exactly
    like a saved *non*-maximized window - so creation itself never shows or hides it - and
    `startup_fix` does the actual maximizing on the first frame instead, with a single
    `Maximized(true)` command (not the two/three-command cycle above - creating the window
    non-maximized from the start removes the winit-bookkeeping mismatch that cycle existed to
    reconcile). The DWM cloak this bullet describes now runs for every one of those launches,
    on-screen or off (`should_cloak_at_creation(saved)` no longer takes an `on_screen` parameter),
    since creation no longer maximizes any window with a usable saved placement itself. See 5.18
    "Window geometry" for the exact current mechanism.
- F33.8 **Scope.** Only the main window. The Settings and Queue windows open as before (Q42,
  Q46). The app has no fullscreen command, so fullscreen is not handled. There is no setting and
  nothing in the Settings window. Windows only in this pass: on macOS and Linux nothing is saved
  or restored.
- F33.9 **Examples.**
  - Headless (5.18 "Test seam"): with the window reported normal, frame top-left at (1000, 100)
    points, content 1264 x 800 points, scale 1.0, zoom 1.0, the exit writes `x = 1000`,
    `y = 100`, `width = 1264`, `height = 800`, `dpi = 96`, `maximized = false`.
  - The same at scale 1.5: frame top-left (800, 80) points and content 853.3 x 533.3 points give
    `x = 1200`, `y = 120`, `width = 853`, `height = 533`, `dpi = 144`.
  - Zoom 1.25 at scale 1.0: frame top-left (800, 80) points and content 1024 x 640 points give
    `x = 1000`, `y = 100`, `width = 1280`, `height = 800`, `dpi = 96`.
  - Normal as in the first example, then maximized on later frames: the exit writes the first
    example's placement with `maximized = true`.
  - Normal, then frames reported minimized with no rects: the exit writes the state from before.
  - Reported exactly as loaded at startup: nothing is written (the file's bytes are unchanged).
  - Saved `x = 3000, y = 200, width = 1200, height = 800, dpi = 96`: at startup the requested
    content size is 1200 x 800, `maximized` is not requested, and the position (3000, 200) is
    requested when the title-bar check accepts the strip from (3000, 200) to (4200, 232), and not
    requested when it rejects it.
  - First frame, saved normal at (3000, 200), the window reported at (2000, 133.3) points with
    `pixels_per_point` 1.5 (that is (3000, 200) physical): no command. Reported at (2000, 200)
    points with `pixels_per_point` 1.0: one `OuterPosition((3000, 200))`.
  - First frame, saved maximized at (3000, 200) (the window is never already maximized at this
    point any more - T125 - so creation placed it at its saved normal rect first): reported at
    (2000, 200) points with `pixels_per_point` 1.0 (not yet moved there): `OuterPosition((3000,
    200))`, `Maximized(true)`, in that order. Reported already at (3000, 200): `Maximized(true)`
    alone.
  - Manual (T111): move the window to a second monitor, resize it, exit and start; maximize it
    there, exit, start and Restore; disconnect that monitor (or move it in Display settings) and
    start; monitors at 100 % and 150 %; close while minimized from the taskbar; exit through the
    F17 confirmation.

### F36 - Built-in file viewer (F3)
Source: SPEC item 36 only. Nothing in `reference/` shows the reference app's own viewer, so every
layout detail below is our own choice (Q168-Q178, just below the examples). The mechanism is in
tasks T130-T134.

F3 now opens the cursor's file in a viewer built into the app, in a separate OS window, instead of
using the file's Windows association. A `Viewer` program set in Settings still takes precedence
and is started exactly as F22.4 says. Every F3 opens one more independent window showing one
file. The window opens in Text mode (UTF-8, wrapped to the window width), and F2 switches it to
Hex mode (offset / 16 hex bytes / ASCII) and back. Both modes are read-only and read the file from
disk in 64 KiB pages, never all at once, so multi-GB files open at once and scroll smoothly. F4
is completely unchanged. For F3 only, this replaces F22.2, F22.3 and F22.7's Viewer hint text.
F22.1, F22.4, F22.5 and F22.6 still apply to F3 as written.

Acceptance criteria:
- F36.1 **Opening.** When the `Viewer` setting is empty (`launch::program_text` gives `None`: blank,
  whitespace only, or just `""`), F3 on the cursor's file opens a new viewer window for it. The
  window is in Text mode, scrolled to the start, and no program is started. F22.1's rules for when
  F3 acts are unchanged: the cursor's file only, marks ignored, nothing on a directory, `[..]` or
  an empty panel, ignored while a modal dialog is open or the command line has focus, nothing in
  a share list (F23.14), and it ends a Shift sweep and closes a quick search first. The F22.3
  program-file check does not apply to the built-in viewer, because it never runs anything. With
  default settings, F3 on `setup.exe` opens it in the viewer and shows no error.
- F36.2 **An external viewer still works.** With `Viewer` = `notepad.exe`, F3 starts
  `notepad.exe "<file>"` exactly as in F22.4 and F22.8, and no viewer window opens.
- F36.3 **Errors** are shown in the main window's Error dialog, and then no viewer opens:
  - a file deleted since the last refresh gives F22.6's `The file "<path>" does not exist.`, as
    before;
  - a file that exists but cannot be opened for reading (access denied, or locked by a program
    that shares no read access) gives `Cannot open "<path>": <reason>`, where `<reason>` is the
    OS error's own text.
- F36.4 **Windows.**
  - Each viewer is a separate top-level OS window with the title `<full path> - Viewer`, an
    initial content size of 900 x 640 and a minimum of 480 x 320. It gets keyboard focus when it
    opens.
  - Any number of viewers can be open at once, several on the same file included (F3 twice gives
    two windows).
  - Esc, the window's own close button, or Alt+F4 while it has focus closes only that window.
    Nothing else changes: not the main window, the other viewers, the panels, dialogs or jobs.
  - Keys pressed in a viewer never reach the main window: F3 there does not open another viewer,
    and Tab does not switch panels. Keys pressed in the main window never reach a viewer.
  - A viewer keeps working while the main window is minimized.
  - Closing the main window (after F17, which does not count viewers) closes every viewer.
  - Viewers follow the app's theme live, like Settings and Queue do (F10.5, F13).
- F36.5 **Keys and scrolling, in both modes.**
  - F2 switches between Text and Hex.
  - Up/Down move one line (Text) or one row (Hex).
  - PageUp/PageDown move one window-full.
  - Home or Ctrl+Home goes to the start. End or Ctrl+End goes to the last window-full.
  - The mouse wheel moves 3 lines or rows per notch.
  - A vertical scroll bar shows the top of the view as a fraction of the file's size. Dragging
    the thumb jumps there, and a click on the track above or below the thumb is PageUp/PageDown.
  - Scrolling down stops once the end of the file is fully visible. Scrolling up stops at the
    start.
  - Any other key does nothing.
- F36.6 **Text mode.**
  - Lines end at LF or CRLF, and the terminator is not shown. A lone CR is treated as a control
    character (below).
  - A UTF-8 BOM (`EF BB BF`) at offset 0 is not shown.
  - Valid UTF-8 is shown as text. Each maximal invalid byte sequence is shown as one U+FFFD `�`,
    which is the rule `String::from_utf8_lossy` follows. Examples: the bytes
    `6F 6B 20 FF FE 20 65 6E 64` show as `ok �� end`, and a file holding only `E2 82` shows `�`.
  - A TAB expands to the next multiple of 8 columns, counting characters from the start of the
    line. Every other C0 control character, DEL and the C1 controls (U+0080-U+009F) show as `·`
    (U+00B7).
  - Lines wrap at the window's width, and there is no horizontal scrolling. A line longer than
    1024 bytes is split into display lines of at most 1024 bytes each, never inside a UTF-8
    character. Each display line counts as one line for Up/Down.
- F36.7 **Hex mode.** Each row shows 16 bytes:
  - the row's offset in uppercase hex, zero-padded to 8 digits, or to as many digits as the file's
    last offset needs if that is more;
  - two spaces;
  - 16 cells, each two uppercase hex digits, with one space between cells and one more space
    after the 8th cell. On a short last row, missing cells are spaces, so the ASCII column stays
    aligned;
  - two spaces;
  - one character per byte that is present: 0x20-0x7E as itself, any other byte as `.`.
  Rows never wrap. In a narrow window the rows scroll sideways. Examples:
  - bytes 00-0F at offset 0x10: `00000010  00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F  ................`;
  - `Hello, world!` followed by LF (14 bytes) at offset 0:
    `00000000  48 65 6C 6C 6F 2C 20 77  6F 72 6C 64 21 0A`, then 8 spaces (two missing cells
    with their separators, then the usual two spaces), then `Hello, world!.`;
  - an empty file has no rows;
  - an 8 GiB (`0x2_0000_0000`-byte) file uses 9 offset digits on every row, and its last row's
    offset is `1FFFFFFF0`.
- F36.8 **Switching modes keeps the place.**
  - Text to Hex: the top row is the one that holds the first visible byte, so the top offset is
    rounded down to a multiple of 16.
  - Hex to Text: the first line is the display line that holds the top row's first byte.
  - Example, for a file of 8-byte lines `line 00`...`line 99`, each ending in LF: Text at
    `line 12` (offset 96) gives Hex row `00000060`, and F2 again gives Text at `line 12`. Text at
    `line 13` (offset 104) gives Hex row `00000060`, and F2 again gives Text at `line 12`.
- F36.9 **Reading from disk.**
  - No single read asks for more than one 64 KiB page, and each window caches at most 16 pages.
  - On a synthetic 8 GiB file, opening it, showing the first window-full, pressing End, and
    switching to Hex reads less than 2 MiB in total.
  - The file is opened once, sharing read, write and delete access, so other programs can still
    change or delete it while it is shown. Its size is read when it opens:
    - if the file shrinks later, the viewer treats the new end as the end of the file;
    - growth and changes are not picked up, because there is no reload in this pass;
    - deleting the file outside the app leaves the open window showing what it read.
  - A read error shows `Cannot read "<path>": <reason>` in the error colour in place of the
    content. The window stays open, and the next frame tries the read again.
- F36.10 **Unicode coverage.**
  - The first time a viewer opens, a few system fonts from `%WINDIR%\Fonts` are added as
    lowest-priority fallbacks of egui's Monospace family (Q177).
  - On a standard Windows 10/11 install, CJK, Hangul, Hebrew, Arabic and Devanagari text gets
    real glyphs, not boxes. Emoji use egui's bundled emoji font.
  - Combining marks and Arabic letter joining are shaped, because egui 0.36.2 shapes text with
    `harfrust`.
  - **Known limitation:** egui 0.36.2 has no bidi reordering (a `TODO` in `epaint`'s
    `text/font.rs`). A phrase of several Hebrew or Arabic words therefore shows its words in
    left-to-right order, though each word on its own displays correctly.
- F36.11 **Status bar**, along the bottom of the window, left to right:
  - `Text` or `Hex`;
  - `<size> bytes`, in F1.5's format, for example `1,234,567 bytes`;
  - `<p>%`, how far through the file the end of the visible part is: rounded down, and 100 when
    the end of the file is visible or the file is empty;
  - a hint, `F2 Hex` in Text mode or `F2 Text` in Hex mode, then `Esc Close`, in the muted text
    colour.
- F36.12 **Settings.** The grey hint of the `Viewer (F3)` field becomes `Built-in viewer`. The
  `Editor (F4)` field keeps `Default application for the file type`. Storage is unchanged
  (F22.7).

Judgment calls (SPEC item 36 and the user's four settled decisions leave these open; each is an
assumption, not a confirmed answer):
- **Q168 - The mode key.** *Settled by the user:* F2 switches Text/Hex inside a viewer. Plain F2
  has no meaning in the main window (`ui/keys.rs::map_key` maps only Alt+F2), and a viewer reads
  only its own window's input, so it cannot collide either way. This is not checked against the
  reference app (nothing in `reference/` covers its viewer), so "matches the original's
  convention" is not claimed here. *Alternatives:* add digit keys (`1` Text, `3` Hex) as well.
- **Q169 - Invalid UTF-8 and control characters.** *Assumption:* one U+FFFD per maximal invalid
  sequence, the standard lossy rule, which needs no new crate. Control characters show as `·`, a
  UTF-8 BOM is hidden, and UTF-16 files are not detected (they show as lossy UTF-8; Hex mode shows
  their real bytes). SPEC asks only for UTF-8 with "a reasonable fallback", and guessing a legacy
  code page per file is unreliable. *Alternatives:* decode files that aren't valid UTF-8 with
  Windows-1252 or the system ANSI code page through `encoding_rs` (a new crate); detect UTF-16
  BOMs.
- **Q170 - Text layout.** *Assumption:* wrap to the window width, hard-split at 1024 bytes, and
  treat LF/CRLF as line ends. Wrapping removes horizontal scrolling. The split bounds how much one
  display line can cost to read and lay out (a minified or binary file can have no LF for
  megabytes). With wrapping on, a hard split looks the same as a soft wrap. A line over 1024 bytes
  can split at slightly different points when reached from above than from below (Q171). Lone-CR
  (classic Mac) files show as one long line. *Alternatives:* no wrapping plus a horizontal scroll
  bar; CR as a third line end.
- **Q171 - Scrolling model.** *Assumption:* the view's position is a byte offset, not a line
  number. Nothing ever scans the whole file: going down reads forward from the top, and going up
  searches back up to 3 + `MAX_LINE_BYTES` bytes (1027, widened from an original 1025 during
  T132's review to also reach past a 1024-byte CRLF line's own preceding LF) for the previous LF,
  falling back to a direct `line_at(0)` check when that window reaches byte 0. The scroll bar is
  therefore proportional to bytes, not lines, there are no line numbers, and End steps back from
  the end of the file by the current frame's own measured page height (T132's review found the
  *previous* frame's height left the view short of a full page after a drag/resize near the end;
  fixed by re-measuring and walking back within the same frame until the page is full or `top`
  reaches 0). That page height is approximate when long lines wrap; Down still reaches the true
  end. egui's `ScrollArea` is not used vertically: it measures content in `f32` points, which
  loses precision past about 16 million rows and would need every line's height.
  *Alternatives:* build a line index (a full newline scan) on a background thread for line
  numbers and a line-proportional scroll bar.
- **Q172 - Hex layout.** *Assumption:* 16 bytes per row, uppercase, a double space after the 8th
  byte, an ASCII-only right column, and the offset widened past 8 digits only for files over
  4 GiB. *Alternatives:* 8 or 32 bytes per row, or a row width that follows the window.
- **Q173 - Page size and where reads run.** *Assumption:* 64 KiB pages, an LRU cache of 16 pages
  (1 MiB) per window, and synchronous reads on the UI thread. One frame reads at most about 1 MiB
  in the worst case, and from the cache in the usual case. A slow or hung SMB share (F23) can
  therefore stall the UI while a page loads, unlike panel listings, which read in the background
  (F23.9). This is accepted for this pass. *Alternatives:* a reader thread per viewer that fills
  pages asynchronously, with "loading" rows and a timeout like F23.8.
- **Q174 - How the windows are made.** *Assumption:* egui immediate viewports
  (`ctx.show_viewport_immediate`), one per viewer, with the id
  `ViewportId::from_hash_of(("viewer_window", id))`. This is the same pattern as Settings and
  Queue (section 3, 5.4). Every immediate viewport repaints along with the main window, which is
  cheap here because only the visible lines are laid out. `show_viewport_deferred` is still not
  used: it needs `Send + Sync + 'static` callbacks and shared `Arc<Mutex<..>>` state, against
  5.4's "Deferred viewports are not used". Each window's own input is read inside its callback
  (5.4 "Windows"), which gives F36.4's key separation. eframe keeps passes running while any child
  viewport is visible (see `handle_close_while_minimized`'s doc comment), which gives "works while
  the main window is minimized". F3 on a file that is already open opens a second window rather
  than focusing the first. Closing the main window closes the viewers without asking, because
  nothing in them can be lost. *Alternatives:* deferred viewports, with each `Viewer` in its own
  `Arc<Mutex<..>>`, so a viewer repaints alone; focusing an existing window for the same file;
  keeping the process alive until the last viewer closes.
- **Q175 - The file changing while it is shown.** *Assumption:* the size is read once at open,
  there is no auto-reload, a shrink is treated as end of file (a short page read), and there is no
  file mapping. Rust's `std::fs::File::open` already opens with read, write and delete sharing on
  Windows, so the viewer never blocks other programs. A memory-mapped file (`memmap2`) would block
  other programs from truncating it, and reading a mapping whose file was truncated through
  another path faults. *Alternatives:* a reload key; watching the file's size or modified time;
  `memmap2` for Hex mode.
- **Q176 - The program-file check and the Settings hint.** *Assumption:* F22.3 existed only
  because an association would *run* a program file. The built-in viewer runs nothing, so F3 with
  the default setting views `.exe`/`.bat`/`.lnk` files like any other file (a `.lnk` shows its own
  bytes, not its target's). F3's F22.3 message can no longer appear, and F4's is unchanged. The
  `Viewer (F3)` hint changes to `Built-in viewer`, because "Default application for the file
  type" would now be false. *Alternatives:* keep the hint text; keep refusing program files.
- **Q177 - Fonts.** *Assumption:*
  - egui's bundled fonts cover Latin, Greek, Cyrillic and emoji only, so CJK, Hebrew and Arabic
    would show as boxes. On the first viewer open, these files are read from `%WINDIR%\Fonts`
    (environment variable `WINDIR`, default `C:\Windows`) and added with
    `ctx.add_font(FontInsert { .. Monospace, FontPriority::Lowest })`, in this order:
    `segoeui.ttf` (Hebrew, Arabic, extended Latin), `seguisym.ttf` (symbols), `msyh.ttc` face 0
    (CJK), `malgun.ttf` (Hangul), and `Nirmala.ttc` face 0 (or `Nirmala.ttf`, Indic scripts).
    Missing files are skipped silently.
  - The fonts are added to Monospace only (the viewer's family). The main window uses
    Proportional, and Monospace is otherwise used only for Settings' hex colour codes, so nothing
    the main window already shows changes.
  - They are loaded lazily so that startup does not pay for reading about 30 MB of font files
    when no viewer is ever opened.
  - Nothing is installed on non-Windows builds.
  - Bidi is the egui limitation stated in F36.10.
  *Alternatives:* load them at startup, and into Proportional too, so CJK/RTL file names in the
  panels render as well (a separate improvement SPEC doesn't ask for); bundle a Noto font; reorder
  RTL runs with the `unicode-bidi` crate before layout.
- **Q178 - Window chrome.** *Assumption:* the title `<full path> - Viewer`, a 900 x 640 content
  size, a 480 x 320 minimum, the OS's default placement, and window positions not remembered
  (F33 covers only the main window). The status bar of F36.11, and no menu or toolbar. There is
  no search, copy, encoding switch or word-wrap toggle in this pass, since SPEC item 36 asks for
  none. *Alternatives:* a different title format; remembering the last viewer window's size.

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
  to at most about 20 per second. *(Changed by F23: a folder in a network share is never read on
  the UI thread. It is read on a background thread, see 5.9 "Navigation".)*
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
  section 5.2 "Keyboard (F6-F8)", and for F10-F12 in section 5.4 "Keyboard (F10-F12)".)*
  *(Changed by F32: while a dialog is open, Tab and Shift+Tab move the focus inside it, and Enter
  on a focused button presses that button, see 5.18 "Dialog focus (F32)".)*
- **Table layout:** `egui_extras::TableBuilder` with `Column::remainder()` for Name and
  `Column::exact(w)` for Ext/Size/Date. The widths are measured once from the font (F1.7).
  *(Changed by T58/F1.6: Date's `Column::exact` width is no longer just that one-time measurement -
  it is recomputed every frame via `shrink_date_width`, which shrinks it down to a narrower floor
  once the panel is too narrow for the full fixed width, instead of staying fixed.)*
  *(Changed by T89/F25.1, UX review finding 16, corrected by T89 fix round 2
  (ux-reviewer MAJOR/CHANGES_REQUESTED) and simplified by T89 fix round 3
  (code reviewer MINOR/CHANGES_REQUESTED): the
  floor `shrink_date_width` budgets around is no longer always the plain 40px `NAME_MIN_WIDTH` -
  with icons on, it grows by the icon slot's own width. Name's own `Column::remainder().
  at_least(..)` floor itself stays the plain `NAME_MIN_WIDTH` constant, unconditionally, regardless
  of icons - once Date is already at its own floor and the panel is still too narrow for the
  icons-on budget, `Column::remainder()`'s own arithmetic naturally gives the icon slot's width
  back to Name with no separate mechanism needed, so the table overflows the panel at the same
  width regardless of icons, see 5.12 "Name cell".)*
  The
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
pub const WARM_PAPER: ThemeColors;                              // F19: the third built-in
pub const BUILTIN_THEMES: [(&str, ThemeColors); 3];             // [("Light", LIGHT), ("Dark", DARK),
                                                                //  ("Warm Paper", WARM_PAPER)] (F19)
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
pub struct Palette { /* one egui::Color32 per ThemeColors role, plus on_accent (T47, 5.5) */ }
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
  `app_dir` and `folder` inside a `tempfile` directory. *(Changed by F10/F17: the Settings OK
  path is now `AppState::confirm_settings`, and F17.6's "Don't ask again" also saves the settings
  file, from `confirm_dialog` for `Dialog::ConfirmExit`. See 5.4. F24 adds a third writer: each
  bookmark change in the bookmark popup saves the file, see 5.10 "Saving".)*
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
  step 4 does not call `sync_location_file`. *(From T34 this sequence runs in
  `confirm_settings`, with the changes listed in 5.4 "Settings OK (F10, F14)".)*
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
  "is any popup open" query. *(Changed by F10/F12: Settings is no longer a dialog, so its
  Enter/Esc handling moves into the Settings window, and the command line adds its own steps.
  See 5.4 "Keyboard (F10-F12)".)*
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
  *(Changed by F13: applying the theme is now done by `ThemeSync` with a discarded repeat pass
  instead of a repaint request. See 5.4 "Theme sync (F13)". The mapping below is unchanged.)*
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
  all other literal colours are removed. `selection.stroke` is deliberately not in the mapping:
  it keeps the F9.9 base value app-wide, and T47 overrides it only inside two rows (5.5 "Text on
  an `accent` fill"). T54 also overrides it, together with `text_cursor`, but only inside text
  fields and combo lists (5.7).
- **Regex safety (F8):** build the regex with `RegexBuilder::case_insensitive(true)` and a
  `size_limit` of about 1 MiB. A build error of any kind counts as `InvalidPattern` (F8.6). The
  regex is rebuilt on every query change (it is short), and never on the worker thread.

### 5.3 Additions for F10-F18

New and changed files (everything above stays in place):

```
src/
  cmdline.rs               # (F12) parse(), resolve_cd_target() - egui-free, no disk access
  command.rs               # + GoRoot (F11.6)
  panel.rs                 # + go_root() (F11.6)
  settings.rs              # + GeneralSettings (confirm_exit), PanelSettings, DriveSelector
  app.rs                   # + settings_window (replaces Dialog::Settings), SettingsTab,
                           #   pending errors / show_error(), queue window flags, JobMeta sources and
                           #   destination, Dialog::ConfirmExit, on_close_requested(), command_line,
                           #   run_command_line(), drives / refresh_drives(), GoRoot dispatch
  ui/
    mod.rs                 # + CommanderApp::frame(), ThemeSync per pass, child viewports,
                           #   close handling, command-line keyboard steps, drive-list refresh
    keys.rs                # + Ctrl+PageUp -> GoUp, Ctrl+PageDown -> Enter, Ctrl+\ -> GoRoot (F11)
    palette.rs             # + ThemeSync (F13)
    settings_view.rs       # now the Settings viewport with tabs (F10, F14)
    queue_view.rs          # (F16) the Queue viewport
    command_line.rs        # (F12) the command-line bar
    ops_strip.rs           # single line + Queue: N button (F15)
    panel_view.rs          # + drive buttons mode (F18)
    dialogs.rs             # - Dialog::Settings; + Dialog::ConfirmExit (F17)
tests/
  cmdline.rs               # new; app.rs and settings.rs get F10-F18 cases
```

Settings file schema additions (every key optional, F6.6; older files load with the defaults):

```toml
[general]
confirm_exit = true             # F17.6: ask before closing when no operation is in progress

[panels]
drive_selector = "combo"        # F18.1: "combo" | "buttons"
```

Key interfaces added or changed (signatures; programmers may add private helpers):

```rust
// settings.rs additions
#[serde(default)] pub struct GeneralSettings { pub confirm_exit: bool }   // Default: true
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriveSelector { #[default] Combo, Buttons }
#[serde(default)] pub struct PanelSettings { pub drive_selector: DriveSelector }
#[serde(default)] pub struct Settings { pub quick_search: QuickSearchSettings, pub theme: ThemeSettings,
                                        pub general: GeneralSettings, pub panels: PanelSettings }

// command.rs additions (F11)
pub enum Command { /* ...existing... */ GoRoot }                         // F11.6: Ctrl+\

// panel.rs additions (F11)
impl PanelState {
    /// F11.6: no-op at a drive root; go_up() when the root is the parent (cursor on the dir
    /// just left); otherwise change_dir(root) (cursor on row 0). Marks are cleared either way.
    pub fn go_root(&mut self) -> Result<(), ListError>;
}

// cmdline.rs (egui-free, no disk access)
#[derive(Debug, PartialEq, Eq)]
pub enum CommandLine { Empty, Cd(Option<String>) /* None: bare `cd` */ }
pub fn parse(text: &str) -> Result<CommandLine, String>;          // F12.4/F12.5; Err = F12.5 unknown-command message
pub fn resolve_cd_target(current: &Path, arg: &str) -> Result<PathBuf, String>; // F12.6; Err = UNC message

// app.rs changes
pub enum Dialog { MkDir{..}, Transfer{..}, ConfirmDelete{..}, Error{..},  // Settings(..) removed (F10)
                  ConfirmExit { in_progress: bool, dont_ask: bool } }    // F17.2/F17.3
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsTab { #[default] General, Panels, Theme }               // F14
pub struct SettingsDraft { /* ...existing... */ pub tab: SettingsTab }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobMeta { pub kind: OpKind, pub sources: Vec<PathBuf>,
                     pub destination: Option<PathBuf> }                  // None for delete (F16.2)
impl JobMeta { pub fn item_count(&self) -> usize; }
pub enum CloseDecision { Close, Wait }                                   // F17
pub struct AppState { /* ...existing... */
    pub settings_window: Option<Box<SettingsDraft>>,  // F10: Some while the Settings window is open
    pub settings_focus_request: bool,                 // F10.3: UI sends ViewportCommand::Focus, then clears
    pending_errors: VecDeque<String>,                 // F10.6
    pub queue_window: bool,                           // F16
    pub queue_focus_request: bool,                    // F16.1
    pub exit_approved: bool,                          // F17: set by ConfirmExit Yes or by F17.4
    pub command_line: String,                         // F12
    pub drives: Vec<PathBuf>,                         // F18: cached list_drives(); empty from new()
}
impl AppState {
    pub fn confirm_settings(&mut self);               // 5.2 OK sequence with the 5.4 changes
    pub fn cancel_settings(&mut self);                // F6.3/F10.4
    pub fn show_error(&mut self, message: String);    // F10.6: open Dialog::Error now, or queue it
    pub fn submit_job(&mut self, meta: JobMeta, run: JobRun) -> JobId;   // replaces (kind, item_count, run)
    pub fn open_queue_window(&mut self);              // F16.1: open, or set queue_focus_request
    pub fn close_queue_window(&mut self);             // F16.7
    pub fn has_work_in_progress(&self) -> bool;       // F17.1: running, conflict pending, or queued
    pub fn on_close_requested(&mut self) -> CloseDecision; // F17.1-F17.4, F17.8
    pub fn run_command_line(&mut self);               // F12.4-F12.8
    pub fn refresh_drives(&mut self);                 // F18.5: drives = list_drives()
}
pub fn confirm_exit_message(in_progress: bool) -> &'static str;          // F17.2/F17.3 text

// ui/keys.rs: map_key's CTRL (only) branch additionally maps PageUp -> Command::GoUp,
//   PageDown -> Command::Enter and Backslash -> Command::GoRoot (F11), next to
//   Comma -> OpenSettings. Every other Ctrl combination stays None.

// ui/palette.rs additions (F13)
pub struct ThemeSync { applied: Option<ThemeColors> }
impl ThemeSync {
    pub fn new() -> Self;
    /// Start of a viewport pass. If `theme` differs from the applied one: apply_theme,
    /// remember it, and ctx.request_discard(..). Returns `theme` (what this pass is built with).
    pub fn begin_pass(&mut self, ctx: &egui::Context, theme: &ThemeColors) -> ThemeColors;
    /// End of a viewport pass. If `theme` differs from `built_with`: apply it (if not yet
    /// applied) and ctx.request_discard(..).
    pub fn end_pass(&mut self, ctx: &egui::Context, built_with: &ThemeColors, theme: &ThemeColors);
}

// ui/mod.rs
impl CommanderApp { pub fn frame(&mut self, ui: &mut egui::Ui); }     // body of App::ui, no eframe::Frame,
                                                                      // so tests can run whole frames

// ui/settings_view.rs
pub fn show_window(ctx: &egui::Context, state: &mut AppState, sync: &mut ThemeSync);   // F10, F14
// ui/queue_view.rs
pub fn show_window(ctx: &egui::Context, state: &mut AppState, sync: &mut ThemeSync);   // F16
pub fn job_title(meta: &JobMeta) -> String;       // "Copy 3 item(s)"
pub fn from_line(meta: &JobMeta) -> String;       // "From: D:\x"
pub fn to_line(meta: &JobMeta) -> Option<String>; // "To: E:\y\"; None for delete
pub fn bytes_line(p: &Progress) -> String;        // "1,234 / 5,678 bytes"
// ui/ops_strip.rs
pub enum OpsStripAction { /* ...existing... */ OpenQueue }              // F15.4, Details
pub fn queue_button_text(waiting: usize) -> String;                     // "Queue: 30"
// ui/command_line.rs
pub fn command_line_id() -> egui::Id;
pub fn show(ui: &mut egui::Ui, text: &mut String, prompt: &str, palette: &Palette);
// ui/panel_view.rs: PanelChrome gains `drive_selector: DriveSelector` and `drives: &'a [PathBuf]`.
```

### 5.4 Rules for F10-F18 (in addition to the rules above)

- **Windows (F10, F16):** Settings and Queue are egui *immediate viewports* (section 3).
  - `CommanderApp::frame` builds the main window (menu bar, panels, command line, strip, modal
    dialog). Then it calls `settings_view::show_window` while `state.settings_window` is `Some`,
    and `queue_view::show_window` while `state.queue_window` is true. Each calls
    `ctx.show_viewport_immediate` with a fixed id
    (`ViewportId::from_hash_of("settings_window")` / `("queue_window")`) and a `ViewportBuilder`
    with the title, the initial inner size and the minimum size (F10.1, F16.1). Not calling it on
    a frame closes the native window. The builder sets no window level, so both are ordinary
    top-level windows (Q42).
  - The callback wraps its content in `egui::CentralPanel`. In the `ViewportClass::EmbeddedWindow`
    fallback the `Ui` is already inside an `egui::Window`, so only the content is drawn.
  - Inside the callback, `ctx.input(..)` is that window's own input. Each window therefore
    handles its own Enter/Esc (Settings: F6.4; Queue: Esc closes) and its own close button:
    `ctx.input(|i| i.viewport().close_requested())` means `cancel_settings()` or
    `close_queue_window()`.
  - When `settings_focus_request` or `queue_focus_request` is set, send
    `ViewportCommand::Focus` to that viewport (`ctx.send_viewport_cmd_to`) and clear the flag.
  - F6.4's popup exception uses `egui::Popup::is_any_open(ctx)` inside the Settings callback.
    egui scopes that query to the current viewport. `close_stray_popups_on_dialog_open` stays as
    it is. Because `Popup::close_all` is global, opening a main-window dialog also closes a popup
    that is open in the Settings window. This is accepted.
  - Actions in the Queue window (Cancel, conflict answers, Remove, Dismiss) are returned as
    `OpsStripAction` values and applied the same way as the strip's. Remove is
    `AppState::cancel_job` on a queued id, which already removes it from `ops.queued`.
  - Deferred viewports are not used (section 3).
- **Theme sync (F13):** replaces "keeps the last applied `ThemeColors` … calls
  `palette::apply_theme`" and every theme-related `request_repaint` in 5.2 "Colours (F9)".
  - `CommanderApp` owns one `ThemeSync`, shared by every viewport.
  - Root pass start: feed `os_theme` (as before), then
    `let built_with = sync.begin_pass(ctx, &state.current_theme())`, and build the `Palette` from
    `built_with`.
  - Root pass end (the last statement of `frame`, after the child windows):
    `sync.end_pass(ctx, &built_with, &state.current_theme())`.
  - Each child viewport callback does the same `begin_pass`/`end_pass` pair around its content.
  - `request_discard` makes egui run the same viewport's pass again before painting. The root
    `Ui` of that repeat pass is built from the style that is now applied, so the painted output
    is all new colours (F13.1). The default `Options::max_passes` (2) is enough: the repeat pass
    has no input, so it cannot change the theme again.
  - A change made in the Settings window discards the Settings pass. Then the root's `end_pass`
    sees `current_theme() != built_with` and discards the main window's pass, whose repeat pass
    also redraws the Settings window. Both windows therefore present the new theme in the same
    event-loop iteration.
- **Repeat passes (F13.4):** egui hands input events only to the first pass of a frame
  (`RawInput::take`). Code that changes `AppState` from input must not run in a repeat pass:
  `handle_keyboard` and the F17 close-request check return at once when
  `ctx.current_pass_index() > 0`. Without that guard, a repeat pass would re-dispatch a `Command`
  from the same key event a second time (egui carries `modifiers` forward between passes, so this
  is about not re-running event-driven state changes, not about Shift misreading as released).
  Clicks, strip actions and `jobs.poll()` need no guard: a repeat pass has no pointer events, and
  polling only drains what is there.
- **Keyboard (F10-F12):** `handle_keyboard` only ever sees the main window's input. *(Extended for
  F20-F22 in 5.8 "Keyboard (F20-F22)".)*
  1. Repeat pass: return (above).
  2. While a modal dialog is open: Enter/Esc as before. The Settings exception is gone, because
     Settings has its own window. One new exception: in `Dialog::ConfirmExit { in_progress: true,
     .. }`, Enter calls `cancel_dialog()` instead of `confirm_dialog()`, because No is that
     dialog's default (F17.5).
  3. While no dialog is open and the command line has focus
     (`ctx.memory(|m| m.has_focus(command_line_id()))`):
     - end the Shift sweep;
     - Tab with no modifiers -> `SwitchPanel`, and exactly these Ctrl-only keys: Ctrl+PageUp ->
       `GoUp`, Ctrl+PageDown -> `Enter`, Ctrl+\ -> `GoRoot`, Ctrl+Comma -> `OpenSettings`:
       dispatch and consume. The field keeps its text and its focus (F11.3, F12.3). Every other
       Ctrl key (Ctrl+A, Ctrl+C, Ctrl+V and so on) is left for the field;
     - Enter with no modifiers: consume, call `run_command_line()`, and surrender the field's
       focus;
     - Esc: consume, clear `command_line`, and surrender focus;
     - every other event is left for the `TextEdit` (F12.3). There is no Alt arming and no text
       routing.
  4. While no dialog is open and the command line does not have focus: the 5.2 steps, plus one
     more event case after the existing ones. An `Event::Text` with no search open and nothing
     armed, containing at least one non-whitespace character: append it to
     `state.command_line`, consume it, request focus for `command_line_id()`, put the field's
     text cursor at the end, and stop walking the events. The rest of the frame's events are
     then left to the field, which has focus by the time it is built (F12.2). A text event that
     is only spaces (the Space key's own text) is left alone, so Space still marks. The F11 Ctrl
     keys reach `map_key` through the existing "all other cases" step. With a quick search open,
     `map_search_key` returns `None` for them (Ctrl held), so they fall through to `map_key`,
     and the dispatch order closes the search first (F11.3).
  5. `move_focus(FocusDirection::None)` stays.
- **Settings OK (F10, F14):** `confirm_settings` runs the 5.2 OK sequence with these changes:
  "keep the dialog open" means keep the window open; "close the dialog" means
  `settings_window = None`; "open `Dialog::Error`" means `show_error`. A step 1 error sets
  `draft.tab = Theme`, and a step 3 error sets `draft.tab = General` (F14.4). `cancel_settings`
  sets `settings_window = None`. `current_theme()` reads `settings_window` where it used to read
  `Dialog::Settings`. `dispatch` no longer ignores commands because of Settings; it still ignores
  them while `dialog` is `Some`. `Command::OpenSettings` opens the window with a fresh draft
  (`tab = General`) or, if it is already open, only sets `settings_focus_request` (F10.3).
- **Errors from windows (F10.6):** `show_error(message)` sets `dialog = Some(Dialog::Error)` when
  `dialog` is `None`. Otherwise it pushes to `pending_errors`. Whenever `confirm_dialog` or
  `cancel_dialog` leaves `dialog == None`, the oldest pending error is opened. The F17 close
  paths do not do this: they approve the exit instead.
- **Close handling (F17):**
  1. In pass 0 of the root viewport, if `ctx.input(|i| i.viewport().close_requested())`, call
     `state.on_close_requested()`. On `Wait`, send `ViewportCommand::CancelClose`. On `Close`,
     do nothing, and eframe closes the window. Separately (T115, Finding 24), `App::logic` - which
     eframe calls every pass, including the pass(es) it runs no `App::ui`/egui UI for at all because
     the root viewport is not visible (`ctx.input(|i| i.viewport().visible()).unwrap_or(true)` is
     `false`: minimized, or occluded - fully covered by another window, X11/macOS only) - does the
     same `on_close_requested()` call for a close request arriving in that state, since step 1 above
     would otherwise never run for it. On its own `Wait`, besides `CancelClose`, it also sends
     `Minimized(false)` and `Focus` so the restored window actually shows the dialog step 1 would
     otherwise paint. `on_close_requested` must stay idempotent within a single pass: eframe calls
     `App::logic` immediately before `App::ui` in the same pass, so if a visible child viewport (the
     Settings or Queue window) keeps a pass alive while the root is not visible, both this and step 1
     can run for the very same close request in that one pass.
  2. `on_close_requested`:
     - if `exit_approved`: `Close`;
     - if `dialog` is `ConfirmExit`: `Wait`;
     - if `has_work_in_progress()`: drop any open dialog (no side effects, like Esc), open
       `ConfirmExit { in_progress: true, dont_ask: false }`, `Wait`;
     - else if `settings.general.confirm_exit`: the same with `in_progress: false`, `Wait`;
     - else set `exit_approved = true`, `Close`.
  3. `confirm_dialog` for `ConfirmExit` (the Yes button, or Enter when `in_progress` is false):
     if `!in_progress && dont_ask`, set `settings.general.confirm_exit = false` and, when
     `settings_location` is `Some`, call `save_to` and ignore an error (F17.7). Then set
     `exit_approved = true` and close the dialog. `cancel_dialog` (No, Esc, or Enter when
     `in_progress` is true) just closes it, whatever `dont_ask` says.
  4. `dialogs.rs` draws `ConfirmExit` with No as the default, focused button when `in_progress`
     is true, and Yes otherwise (F17.5). Enter is handled by `handle_keyboard` (Keyboard step 2
     above), so the focused button and the Enter action always agree.
  5. After the dialog outcome is applied, if `exit_approved` became true this frame,
     `frame` sends `ViewportCommand::Close`. The next frame's close request then returns `Close`.
  6. When eframe exits, it drops `CommanderApp`, and so `AppState` and its `JobQueue`. The
     existing `Drop` cancels the running job (partial file removed, F3.9), drops queued jobs and
     joins the worker (F17.5). Child viewports close with the app (F10.8, F16.7).
- **Job metadata (F15, F16):** `submit_job` takes a `JobMeta` with the sources (the dialog's
  `sources`) and, for copy and move, the resolved destination: `IntoDir(d)` is stored as `d`, and
  `As(p)` as `p`. `from_line` uses the parent folder of the first source (all sources of one job
  come from one panel folder).
- **Drive list (F18):** `list_drives` still runs on the UI thread, as the combo box does today
  (Q7). In buttons mode only, `ui/mod.rs` calls `state.refresh_drives()` on the first frame of
  buttons mode (at startup, or after OK switched to it), and on a frame where the main window's
  `ctx.input(|i| i.viewport().focused)` changes from `Some(false)` to `Some(true)`.
  `AppState::select_drive` calls `refresh_drives()` when `change_dir` fails (F18.5). Combo mode
  keeps its own lazy list, unchanged.
- **Ctrl navigation keys (F11):** `Command::GoRoot` runs `PanelState::go_root` on the active
  panel. On `Err`, the panel stays where it is and the F1.11 error is shown, as for `GoUp`.
  `Command::Enter` is reused for Ctrl+PageDown unchanged, so F11.5 needs no new `AppState` code.
  `run_command_line` (T43) may reuse `go_root`'s "parent -> `go_up`, else `change_dir`" rule for
  F12.7.

### 5.5 Rules for the UX fixes (T44-T48)

These come from the first UX sweep, `docs/UX_REVIEW.md` (findings 1-5). They change how features
that already exist look and read on screen. They add no feature, no setting and no crate, and the
settings file does not change. The points that were open are in section 10 (Q54-Q59). The
assumptions below are what the tasks implement unless the user decides otherwise.

- **Front elision of paths (T44, T45; F1.9, F12.1, F15.2).** One shared, egui-free helper in
  `format.rs`:

  ```rust
  pub const ELLIPSIS: &str = "…";   // U+2026, the same character egui uses when it cuts names (F1.7)
  /// `path` unchanged when `fits(path)`. Otherwise drop whole leading components and return
  /// ELLIPSIS + "\" + the longest run of trailing components for which `fits` is true
  /// (separators `\` and `/`, kept as written). If even ELLIPSIS + "\" + the last component does
  /// not fit: ELLIPSIS + the longest suffix of the last component that fits (whole chars, never
  /// a split UTF-8 sequence). If nothing fits: ELLIPSIS alone. Never panics.
  pub fn elide_path_front(path: &str, fits: impl Fn(&str) -> bool) -> String;
  /// F12.1 prompt: elide_path_front(path, |p| fits(&format!("{p}>"))) followed by ">".
  pub fn cd_prompt(path: &str, fits: impl Fn(&str) -> bool) -> String;
  /// F3.8/F15.2 conflict text: "\"" + elided dest + "\" already exists", where `fits` is
  /// checked on the whole message, so the quotes and " already exists" always stay.
  pub fn conflict_message(dest: &str, fits: impl Fn(&str) -> bool) -> String;
  ```

  - `fits` is the only source of width, so the helpers are unit-tested with a character count
    (`|s| s.chars().count() <= n`). In the UI, `fits` lays the candidate out without wrapping, in
    the font the label uses (for example `ui.painter().layout_no_wrap(..)`), and compares its
    width with the width left for the label. The label then shows that text with egui's own
    truncation and wrapping turned off. A `…` added by egui at the end would undo the fix.
  - Path header: the whole header text is elided to the width left after the drive combo (combo
    mode), or to the full header width (buttons mode). The header colours are unchanged.
  - Command-line prompt: `cd_prompt`, given at most half of the bar's width (Q57). The text field
    gets the rest, so the field and its edge are always visible.
  - Conflict line in the strip: `conflict_message`, measured against the width left after the
    five buttons and `Queue: N`. The Queue window keeps showing the full text, wrapped (F16.2).
  - A path that fits is shown in full, exactly as it is today.
- **Text on an `accent` fill (T47; F18.2).** The label colour on an `accent` fill is
  `on_accent`. It is whichever of `list_background` and `text` has the higher WCAG contrast
  ratio against `accent`, where the ratio is `(L1 + 0.05) / (L2 + 0.05)` using
  `Rgb::relative_luminance`. On a tie, `list_background` wins. It is derived from existing
  roles, not a 15th role, so the Theme tab and the settings file do not change (Q56). Built-ins:
  `Light` gives `#FFFFFF` (about 5.6:1 on `#0A64D2`), and `Dark` gives `#181818` (about 5.2:1 on
  `#3C8CE6`). `theme.rs` gets `pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32` and
  `impl ThemeColors { pub fn on_accent(&self) -> Rgb }`. `ui/palette.rs`'s `Palette` gets one
  more field, `pub on_accent: egui::Color32`, which `Palette::from` fills with
  `color32(theme.on_accent())`. UI code reads it from the `Palette` it already receives, the
  same way it reads every other colour it paints directly.
  - **Where it applies: two rows only.** The drive-buttons row (F18.2) and the Settings tab row
    (F14.1, whose selected tab had the same low-contrast label). Both are drawn with
    `ui.selectable_label`, so egui paints a selected label's text in
    `visuals.selection.stroke.color` on a `selection.bg_fill` (`accent`) background. That field
    is what T47 changes, but only inside those two rows.
  - **Not global.** `visuals_for` does not set `selection.stroke`, and the 5.2 mapping table has
    no row for it. The app-wide `selection.stroke` stays the value of the F9.9 base
    (`egui::Visuals::light()` or `egui::Visuals::dark()`). The reason is that in egui 0.36.2 this
    one field is read by several unrelated widgets, not only by selected labels:
    - the border of a focused, editable `TextEdit` (`widgets/text_edit/builder.rs`): the command
      line, every dialog field and the custom-theme name field. In `on_accent` that border would
      be `#FFFFFF` on Light's `#E6E6E6` field and `#181818` on Dark's `#2D2D2D` field, about
      1.25:1, so keyboard focus would become almost invisible;
    - the text of `ProgressBar::show_percentage()` (`widgets/progress_bar.rs`): in the ops
      strip's progress bar (F15.2), and in the Queue window's if it uses `show_percentage` too
      (F16.2), that text sits over the unfilled track for roughly the first 25-30% of an
      operation, and in `on_accent` it would be unreadable there;
    - selected items in combo-box popups and selected text inside a `TextEdit`. They are not part
      of this fix. T54 later gives each its own scoped colours (Q59, 5.7).
    A global override fixes F18.2 by creating new low-contrast bugs of the kind T44-T48 remove.
  - **Mechanism (implement this).** Set the field on the row's own child `Ui`, the same pattern
    as the table's `selection.bg_fill = cursor_background` override (5.2 "Colours (F9)") and
    T48's table-scoped scrollbar overrides:
    - `panel_view::drive_buttons_row` gets a `palette: &Palette` parameter (`path_header`, its
      only caller, already has one). The first statement inside its existing
      `ui.horizontal_wrapped(|ui| { .. })` closure, before the loop of `selectable_label`s, is
      `ui.visuals_mut().selection.stroke.color = palette.on_accent;`.
    - `settings_view::show_tab_row` gets a `palette: &Palette` parameter (its caller
      `show_content_with_ids` already has one, built from the theme that is actually applied, so
      the tab label follows the live preview, F9.3). The first statement inside its existing
      `ui.horizontal(|ui| { .. })` closure is the same assignment.
    `horizontal_wrapped` and `horizontal` already give the closure a child `Ui` with its own copy
    of the style, so the change ends with the closure. Wrapping the row in an explicit
    `ui.scope(|ui| { .. })` instead is equally fine. Either way, nothing but the row's
    `selectable_label`s may be drawn inside the overridden `Ui`, and the code must not touch
    `ctx.style()`, `ctx.set_style` or `ctx.all_styles_mut` for this.
  - **Alternative, only if the mechanism above cannot be made to work:** give the selected label
    an explicit colour, `ui.selectable_label(true, RichText::new(text).color(palette.on_accent))`,
    and pass plain text for the unselected labels. An explicit `RichText` colour overrides egui's
    per-state text colour for that one widget, so the screen looks the same. It is not the first
    choice: it bypasses egui's selected style instead of configuring it, needs an `is_selected`
    branch at each call site, and differs from the scoped-visuals pattern used elsewhere in
    `panel_view`. If it is used, say why in the task report.
  - The table `Ui`'s `selection.bg_fill = cursor_background` override is not affected, because
    cell labels set their colours explicitly (5.2 "Colours (F9)").
  - *Revision note.* The first version of this rule set `selection.stroke.color = on_accent` in
    `visuals_for`, and T47 had a fallback for the case where "the drive buttons are not drawn
    through egui's selected style". That fallback guarded against the wrong risk. The drive
    buttons are drawn through egui's selected style (`selectable_label`), so the global override
    did reach them and did fix them. The problem was how far the mechanism reached: changing the
    app-wide `Style` changed every other reader of `selection.stroke` as well. Review found this
    in the focused `TextEdit` border and the progress-bar percentage. So the question to ask is
    not which code path draws the buttons, but which widgets a style change reaches.
  - **Selected Settings tab's own focus ring (T113; F14/F32, UX review finding 22).** A selected
    tab's fill is `selection.bg_fill` (`accent`), and egui paints a *focused* widget using
    `visuals.widgets.active`, whose `bg_stroke` `visuals_for` also sets to `accent` (5.2 "Colours
    (F9)") - so egui's own focus ring on the selected `General` tab (the window's first Tab stop)
    is `accent` drawn on top of an `accent` fill, invisible in all three built-in themes. Every
    other Tab stop's fill differs from `accent` while focused, so this is the only widget where
    the ring collides with its own fill. `settings_view::show_tab_row` now paints an extra ring,
    2px outside the tab's own rect (`response.rect.expand(2.0)`, `CONTROL_RADIUS`,
    `egui::StrokeKind::Outside`), whenever `response.has_focus()` and the tab is selected. An
    unfocused selected tab keeps today's look, and a focused unselected tab is unaffected (its
    fill already differs from `accent`, so egui's own ring is already visible there).
    *Revision note (first review round, CHANGES_REQUESTED):* the first attempt painted this ring
    in `on_accent` (the role this row already uses for the selected label's own text, just above -
    chosen there specifically to contrast against `accent`). That reasoning does not carry over to
    this ring: outside the tab's own rect the `accent` fill has already ended (`egui::Frame`'s own
    zero outer margin/expansion means the fill stops exactly at `response.rect`), so the ring
    actually lands on the *window's own background* (`background` in the native window's
    `CentralPanel`, `dialog_background` in the `EmbeddedWindow` fallback's own `egui::Window` -
    `show_window`'s doc comment), not on `accent`. `on_accent` is picked only for contrast against
    `accent`, and happens to read close to the background in every built-in theme too, so the
    "fix" was still effectively invisible (review-measured non-text contrast against background:
    Light 1.10:1, Dark 1.15:1, Warm Paper 1.14:1 - all well under the 3:1 guideline). Fixed by
    painting the ring in `accent` instead of `on_accent`: `accent` reads clearly against both
    `background` and `dialog_background` in every built-in theme (review-measured: Light 4.0:1,
    Dark 10:1, Warm Paper 6.1:1), and matches the focus ring every OTHER Tab stop in this window
    already shows (`widgets.active.bg_stroke = accent` above), so this keeps focus rings visually
    consistent instead of adding a second ring colour. `settings_view.rs`'s own test
    (`focus_ring_colour_reads_clearly_against_the_window_background_it_sits_on`) checks both the
    ring's real painted geometry (strictly outside the selected tab's own `accent`-filled pill,
    `StrokeKind::Outside`) and its colour's contrast against `background`/`dialog_background` -
    not just the colour values in the abstract - so a future regression back to `on_accent`, or
    back to drawing the ring on the wrong side of the pill, fails this test.
- **Panel scrollbar (T48; F1.7, F9.10).** Likely cause, not verified: the 5.2 mapping gives both
  `extreme_bg_color` (which egui uses for the scrollbar track) and `widgets.inactive.bg_fill`
  (the thumb) the value `widget_background`, so the thumb cannot be seen against the track. Fix:
  set these overrides in a scope that holds only the file table (the scope that already
  overrides `selection.bg_fill`). The path header, the drive buttons, the status line and the
  quick-search line stay outside that scope.
  - `extreme_bg_color` = `list_background` (track). T48 first used `background`; T51 changed it
    (see "Track colour inside the rounded table area" below, Q68);
  - `widgets.inactive.bg_fill` = `muted_text` (thumb);
  - `widgets.hovered.bg_fill` and `widgets.active.bg_fill` = `muted_text` blended 30% toward
    `text` (thumb under the mouse or being dragged).
  The global visuals do not change, so buttons and text fields elsewhere keep
  `widget_background`. The scroll style stays solid (F9.10), and egui keeps sizing the thumb
  (visible rows / total rows, with egui's minimum length). Built-in contrast between thumb and
  track: `Light` `#7A7A7A` on `#F3F3F3` is about 3.9:1, and `Dark` `#8C8C8C` on `#1E1E1E` is
  about 5.0:1. Both are above the 3:1 guideline for non-text UI (Q58). The F9 roles table's
  "Used for" column therefore gains "panel scrollbar thumb" for `muted_text`, and "panel
  scrollbar track" for the track colour. That was `background` until T51 and is
  `list_background` since then (Q68). The figures in this paragraph are for the pre-F19
  palettes and the `background` track; the current ones are below and in F19.4.
  - **Row hover/active tint stays unchanged.** `widgets.hovered.bg_fill`/`widgets.active.bg_fill`
    are not only read by the scrollbar's own thumb: `egui_extras` paints a non-`set_selected` row's
    hover/press highlight by reading those same fields from the table's row-painting `Ui`, a
    descendant of the scope these overrides are set on. The implementation must restore the
    pre-override `widgets`/`extreme_bg_color` on that specific descendant `Ui` (`egui_extras`'s
    `TableBody::ui_mut()`) before any row is painted, so rows keep the base, unmodified hover/active
    tint from 5.2 "Colours (F9)" while the scrollbar (painted separately, after the table body, from
    the outer `Ui`) keeps the overrides above.
  - *Changed by F27 (T95):* rows paint no hover tint at all now. Each row calls
    `row.set_hovered(false)` before its first cell (5.15), so `egui_extras` never reads
    `widgets.hovered.bg_fill` for a row. The `TableBody::ui_mut()` restore above stays as a
    guard, so the scroll bar's overrides cannot reach the rows through any other field. The
    scroll bar keeps its overrides, its hover colour included.
  - **Track colour inside the rounded table area (T51, Q68).** T48 first set the track to
    `background`. Since T51 the table area is a rounded `list_background` surface (5.6 "Panel
    table area"), and the scroll bar sits inside it, against its right edge. A canvas-coloured
    track then covered the surface's bottom-right corner, so the visible surface ended at the
    track's left edge with a square corner. At the top right, the `list_background` behind the
    header ran across the track's column and then stepped in to the rows, leaving a ledge. So
    the track is `list_background`:
    - the rows' surface reaches the table area's real right edge, and the corner mask rounds
      the bottom-right corner exactly like the bottom-left;
    - the ledge goes away;
    - the thumb sits on the surface. The track no longer shows as a separate strip. The thumb
      alone shows that the list scrolls and where it is, and it exists only when the list
      overflows (F1.7).
    Thumb-on-track contrast, `muted_text` on `list_background`: 5.2 / 5.3 / 4.2:1 (`Light` /
    `Dark` / `Warm Paper`), against 4.8 / 6.2 / 3.7:1 on the old `background` track. All are
    above T48's 3:1 (Q58). The hovered or dragged thumb is blended toward `text`, which moves it
    further from `list_background` in all three themes, so its contrast is at least as high.
    Custom themes are not checked, as with T48. Only the value of `extreme_bg_color` changes.
    The scope, the thumb colours and the `TableBody::ui_mut()` restore stay as above.
- **Settings window layout (T46; F14.1).** The content of the Settings window, in both the
  native viewport's `CentralPanel` and the embedded fallback, is laid out like this:
  - the tab row is at the top;
  - working up from the bottom edge: OK/Cancel at the bottom, then the error line directly
    above them (only when it is not empty);
  - between them, the selected tab's content sits in a `ScrollArea::vertical()` with
    `auto_shrink([false, false])` that takes exactly the height left between the tab row and
    the error line (or the buttons).
  Only the tab content is inside the scroll area. The error line and the buttons stay in the
  same place on every tab, and they do not move when the content scrolls (F14.1). Put the
  content in a function that tests can render in a `Ui` of a fixed size, for example
  `settings_view::content(ui: &mut egui::Ui, state: &mut AppState, palette: &Palette)`, or
  reuse an existing equivalent.

### 5.6 Rules for F19 (refreshed themes and rounded corners)

There are no new files, no new crates, and no change to the settings file schema. Changed files:

```
src/
  theme.rs                 # new LIGHT/DARK values; + WARM_PAPER; BUILTIN_THEMES gets 3 entries
  ui/
    palette.rs             # + CONTAINER_RADIUS, CONTROL_RADIUS; visuals_for sets the radii
    panel_view.rs          # rounded table area + bottom-corner mask
    ops_strip.rs           # ProgressBar corner radius
    queue_view.rs          # ProgressBar corner radius
tests/
  theme.rs                 # new built-in values + Warm Paper cases
```

Interfaces added (see also 5.1):

```rust
// theme.rs
pub const WARM_PAPER: ThemeColors;   // F19.1 "Warm Paper" column
pub const BUILTIN_THEMES: [(&str, ThemeColors); 3] =
    [("Light", LIGHT), ("Dark", DARK), ("Warm Paper", WARM_PAPER)];
// ui/palette.rs (egui-specific, so not in the egui-free theme.rs)
pub const CONTAINER_RADIUS: u8 = 8;  // Q60
pub const CONTROL_RADIUS: u8 = 4;    // Q60
```

- **The third built-in (T49).** How built-ins work today:
  - `ThemeSel::Builtin(i)` is a position in `BUILTIN_THEMES`. Only theme *names* are stored in
    the settings file (F9.8), never indices, so adding an entry has no effect on files.
  - `Warm Paper` is **appended** at index 2. `Light` (0) and `Dark` (1) keep their indices, so
    `ThemeSettings::os_builtin` (`Dark` -> `Builtin(1)`, otherwise `Builtin(0)`) and every
    existing test that uses `Builtin(0)`/`Builtin(1)` stay correct. Never insert a built-in
    before them.
  - `find`, `name`, `colors`, `duplicate`, `delete`, `validate_names` and the Settings theme
    combo (`settings_view`) all iterate `BUILTIN_THEMES` or match `Builtin(_)` generically. So
    with no further code, `Warm Paper` appears in the combo after `Dark`, is a reserved name, is
    read-only, cannot be deleted, and duplicates as `Warm Paper copy`.
  The "two built-ins" assumption is therefore only in these places, and they are what change:
  - the array length;
  - doc comments that say "two built-ins" or list only `Light`/`Dark`: `BUILTIN_THEMES`,
    `ThemeSel` and `validate_names` in `theme.rs`, and the `Delete` comment in `settings_view`;
  - tests that assert the array is exactly `[Light, Dark]`, or that check a built-in guarantee by
    iterating only `[&LIGHT, &DARK]`. These must iterate all of `BUILTIN_THEMES` (with the one
    Q61 exception in T49).
  `System` resolution does not change, and it never resolves to `Warm Paper`.
  `ThemeColors::default()` stays `LIGHT`, which now has the new values (F9.12).
- **Radii in `visuals_for` (T50).** `apply_theme` replaces the whole `Visuals`, and
  `visuals_for` starts from `egui::Visuals::light()`/`dark()`, whose radii are egui's defaults.
  If the radii were set only once, for example in `main.rs`, the first `apply_theme` would
  overwrite them. So `visuals_for` sets them every time, after the colour mapping, with the same
  values for every theme:
  - `widgets.{noninteractive,inactive,hovered,active,open}.corner_radius =
    CornerRadius::same(CONTROL_RADIUS)`. This covers buttons, selectable labels (drive buttons,
    Settings tabs, combo-list items), combo-box buttons, text fields, checkboxes, scroll-bar
    track and thumb (egui's `ScrollArea` reads the widget-state radius, which T48's table-scoped
    overrides do not touch), and `Frame::group`/`Frame::canvas` - but NOT colour-picker buttons:
    egui 0.36.2 clamps those to at most 2px regardless of this setting, a known, accepted
    exception (F19.5, T57/Finding 10);
  - `window_corner_radius = CornerRadius::same(CONTAINER_RADIUS)`, for `egui::Window` (the
    Settings and Queue embedded fallback);
  - `menu_corner_radius = CornerRadius::same(CONTAINER_RADIUS)`, for `Frame::popup`/`menu`. That
    covers every `egui::Modal` (all dialogs; egui 0.36.2's `Modal` defaults to `Frame::popup`),
    combo-box lists and tooltips. egui has one field for all three, so small popups get the
    container radius too (Q60).
  Because the radii never differ between themes, a theme switch still changes only colours.
  `ThemeSync`/F13 needs no change, and the first frame already has the radii, because the first
  `begin_pass` applies `visuals_for`. The native Settings and Queue windows' `CentralPanel`
  content is flush with the window edges and is not rounded; Windows draws the window corners.
- **Progress bars (T50).** `egui::ProgressBar` does not read the style radius. In 0.36.2 its
  default is half its height, a pill. Every `ProgressBar` (the operations strip, F15.2, and the
  Queue window, F16.2) gets `.corner_radius(CONTROL_RADIUS)`. Its width, height and
  `show_percentage` stay as they are.
- **Panel table area (T51).** In `panel_view::show`'s table cell:
  1. Take `let list_rect = ui.available_rect_before_wrap();`.
  2. Paint it with `rect_filled(list_rect, CornerRadius::same(CONTAINER_RADIUS),
     palette.list_background)`, replacing today's radius `0.0`.
  3. egui does not clip content to rounded shapes. Without step 4, a stripe, the cursor-row fill,
     the row hover tint or the scroll-bar thumb in the last visible row would show a square
     corner outside the rounded edge (up to about 3.3 px diagonally at 8 px).
  4. After `table.body(..)` returns (rows and scroll bar are painted by then), paint the corner
     mask:
     ```rust
     let r = CONTAINER_RADIUS;
     let bottom_band = Rect::from_min_max(pos2(list_rect.left(), list_rect.bottom() - r as f32), list_rect.max);
     ui.painter_at(bottom_band).rect_stroke(
         list_rect, CornerRadius::same(r),
         Stroke::new(r as f32 / 2.0, palette.background), StrokeKind::Outside);
     ```
     An outside stroke whose width is at least `r * (sqrt(2) - 1)` (about `0.42 * r`) covers the
     area between the rounded edge and the square corner. Clipped to the bottom band of the list
     rect, it paints only the two bottom corner slivers, because the rest of the stroke lies
     outside the clip. `palette.background` is the fill around the table area (the
     `CentralPanel`'s `panel_fill`).
  - The top corners need no mask. The header row has no fill, and the table's scroll area is
    clipped below the header.
  - The mask is painted with the panel's own `ui` painter, on the same layer as the table. Never
    use a context-level or foreground painter for it, so popups (the drive combo list) and
    dialogs are never covered.
  - A glyph flush with the left edge in the very last visible row may lose a sub-pixel at the
    extreme corner. This is accepted.
  - **The panel scrollbar track is `list_background`** (5.5 "Panel scrollbar", Q68), not the
    canvas colour. Otherwise the track covers the rounded bottom-right corner, and that corner
    looks square whenever the list scrolls.
  - **Clip the table to its area.** Directly after step 2, and before `TableBuilder::new(ui)`,
    call `ui.shrink_clip_rect(list_rect)` (or an equivalent that clips everything the table
    paints to `list_rect`). The reason:
    - `egui_extras` paints each row's stripe, cursor-row fill and hover tint over the row's rect
      grown by half of `item_spacing` on each side (4 px across at the default spacing);
    - in egui 0.36.2, the table's vertical-only scroll area clips vertically to its own rect,
      but across it keeps the parent `Ui`'s clip, which is wider than the table area;
    - so a row fill can extend about 4 px past the table area's left edge. At the bottom left it
      shows outside the rounded corner, where the mask does not reach, because the mask is
      clipped to the table area.
    This changes painting only. No rect moves (F19.7): the scroll bar already ends at
    `list_rect.right()`, and row hit-testing loses only the strip outside the visible surface.
    The mask's `painter_at(bottom_band)` is unaffected, because `bottom_band` lies inside
    `list_rect`.
  - **The thumb at the very bottom (accepted).** When the thumb reaches the end of the track,
    the mask still trims its end along the container's curve. The thumb is 6 px wide
    (`ScrollStyle::solid()`) and sits in the 8 px corner, so its outer side loses about 4 px and
    its inner side well under 1 px. With the track in `list_background`, this is the same
    clipping the rows get at the corner, so the thumb reads as running into the surface's
    rounded edge rather than as lopsided against a square track. Avoiding it would need an inset
    scroll bar (`bar_outer_margin` or a shorter track), which is a spacing change (F19.7). Not
    masking the thumb would let its end stick out past the rounded edge (F19.5).
- **Spacing invariant (F19.7).** F19 changes only:
  - the `corner_radius` fields above;
  - the progress bars' radius;
  - the table area's fill shape, mask and clip rect (Q68; the clip changes painting only).
  It must not touch any of these: `Style::spacing` and its fields (`item_spacing`,
  `button_padding`, `interact_size`, `window_margin`, `menu_margin`, `ScrollStyle`), any
  `Frame` inner or outer margin, panel, column or row sizes, `HEADER_HEIGHT`, `ROW_PADDING`,
  `COLUMN_PADDING`, or the window sizes (F10.1, F16.1). In egui, the corner radius never affects
  layout, so every rect stays where it is.

### 5.7 Rules for the selection-highlight fix (T54)

This comes from T49's UX review (Q59, revised) and also fixes `docs/UX_REVIEW.md` finding 7. It
changes which colours egui uses for selected text in text fields and for the highlighted item in
combo lists. It adds no feature, setting, colour role or crate, and the settings file does not
change.

- **What egui reads (0.36.2).**
  - Selected text in a `TextEdit` (`text_selection/visuals.rs`, `paint_text_selection`): a
    `selection.bg_fill` rectangle, with the selected glyphs recoloured to
    `selection.stroke.color`.
  - The border of a focused, editable `TextEdit` (`widgets/text_edit/builder.rs`):
    `selection.stroke`.
  - The caret (`paint_text_cursor`): `text_cursor.stroke`, which is a separate field. Its base
    colour is the same as egui's base `selection.stroke`, so changing `selection.stroke` alone
    does not recolour it.
  - A selected `selectable_label`, including the highlighted item in an open combo list
    (`widget_style.rs`): text in `selection.stroke.color` on a `selection.bg_fill` fill.
  - The `ProgressBar::show_percentage()` text: `selection.stroke.color`. This must not change
    (5.5 "Not global").
- **Two scoped settings, never global.** A text field and a combo list need different values, so
  one global value cannot serve both. A global value would also reach the progress-bar
  percentage text, which sits on both the `accent` fill and the unfilled track. So `visuals_for`
  and `apply_theme` do not change. `selection.stroke` and `text_cursor` keep the F9.9 base
  value app-wide, and the 5.2 mapping table gets no new row. `ui/palette.rs` gets two helpers
  that write into a `Ui`'s own copy of the visuals:

  ```rust
  /// T54 (5.7): text-field colours. Call only on a `Ui` that holds nothing but one text field.
  /// selection.bg_fill = cursor_background; selection.stroke.color = cursor_text;
  /// text_cursor.stroke.color = cursor_text. Stroke widths are not changed.
  pub fn set_text_field_selection(visuals: &mut egui::Visuals, palette: &Palette);
  /// T54 (5.7): combo-list colours. Call only as the first statement inside a
  /// `ComboBox::show_ui` closure. selection.stroke.color = on_accent; bg_fill stays `accent`.
  pub fn set_list_selection(visuals: &mut egui::Visuals, palette: &Palette);
  ```

  Because the helpers take `&mut egui::Visuals`, unit tests can check them without a `Ui`. A call
  site passes `ui.visuals_mut()`.
- **Text fields: where (exactly these four; F21/F22 add four more, 5.8 "Programs tab").** Wrap each enabled field, and nothing else, in
  `ui.scope(|ui| { set_text_field_selection(ui.visuals_mut(), palette); <field> })`:
  1. `command_line::show` (`src/ui/command_line.rs`): the
     `ui.add(egui::TextEdit::singleline(text).id(command_line_id())..)` call, after the prompt's
     own `ui.scope`. `show` gets a `palette: &Palette` parameter, which it does not have today.
     Its callers pass the `Palette` they already have:
     - `CommanderApp`'s frame in `ui/mod.rs`
       (`command_line::show(ui, &command_line_prompt_path, ..)`; `palette` is built at the top of
       that frame);
     - the `ui/mod.rs` test that calls `command_line::show`;
     - the tests in `command_line.rs`.
     The field's `desired_width(ui.available_width())` is read inside the scope and gives the same
     width as before.
  2. `dialogs::text_input_modal_with_focus_snapshot` (`src/ui/dialogs.rs`):
     `egui::TextEdit::singleline(text).id(field_id).show(ui)` becomes the scope's return value
     (`ui.scope(..).inner`), so `response` and the focus/select-all code after it do not change.
     This one site covers F7 Create directory and the F5 Copy / F6 Move dialogs
     (`Dialog::Transfer`), which all go through `text_input_modal`.
  3. `settings_view::show_theme_section`: the custom theme's name field,
     `ui.text_edit_singleline(&mut draft.settings.theme.custom[idx].name)` in the
     `ThemeSel::Custom(idx)` arm. The `Name:` label stays outside the scope.
  4. `settings_view::show_settings_file_section`: the `Folder:` field,
     `ui.text_edit_singleline(&mut draft.folder_text)` in the `Some(loc)` arm. The label stays
     outside.
  The two disabled fields (`ui.add_enabled(false, egui::TextEdit::singleline(..))`: a built-in
  theme's name, and the F6.9 "Not available" text) do not change. A disabled field cannot take
  focus or a selection, so it never draws the border or the highlight. `ui.scope` places its
  content exactly where the field alone would go, so no rect moves (F19.7).
- **Combo lists: where (both).** The first statement inside the `show_ui` closure, before
  anything else in it, is `set_list_selection(ui.visuals_mut(), palette);`:
  1. the drive combo in `panel_view::path_header` (`panel_left_drive_combo` /
     `panel_right_drive_combo`, F1.15), before the drive-list cache code. `path_header` already
     has `palette`;
  2. the theme combo in `settings_view::show_theme_section` (`settings_theme_combo`, F9.3),
     before the `System` item. That function already has `palette`, built from the applied theme,
     so the list follows the live preview.
  The `Ui` that `show_ui` passes to the closure belongs to the popup's own `Area`, which egui
  builds from the context's style, not from the calling `Ui`. So an override set on the calling
  `Ui` before the `ComboBox` would not reach the list. The override inside the closure does not
  reach the combo button or anything else. Both lists hold only `selectable_label`s. A search of
  `src/` finds no other `ComboBox`, `menu_button` or `Popup` with selectable items. egui's
  colour-picker popup is not covered (Q67).
- **Blast radius (the T47/T48 lesson).** 5.5's revision note says: ask which widgets a style
  change reaches, not which code path draws the widget being fixed. T48's row-hover restore (5.5
  "Panel scrollbar") applies the same lesson to a descendant `Ui`. Here:
  - each text-field scope holds one `TextEdit`. In it, only the targets read the three changed
    fields: the selection highlight, the focused border and the caret;
  - each list `Ui` holds only `selectable_label`s. The selected one is the target. The other
    items and the list's scroll bar do not read `selection.stroke`;
  - nothing touches `ctx.style()`, `ctx.set_style`, `ctx.all_styles_mut`, `visuals_for` or
    `apply_theme`. So these do not change: the progress-bar percentages in the ops strip and the
    Queue window, the drive-button and Settings-tab rows (T47), and the panel table's own
    `selection.bg_fill = cursor_background` scope (5.2);
  - never call either helper on a `Ui` that also holds a `ProgressBar` or a `selectable_label`
    row outside a combo list. Never call `set_list_selection` on a `Ui` that holds a `TextEdit`;
  - `panel_view::drive_buttons_row` and `settings_view::show_tab_row` may switch their T47
    one-line assignment to `set_list_selection`, which does the same thing. This is optional.
- **Resulting contrast** (F19.4's last three rows; Light / Dark / Warm Paper):
  - selected text: 9.1 / 10.8 / 9.4:1;
  - focus border and caret on `widget_background`: 8.3 / 11.5 / 8.3:1;
  - highlighted combo-list item: 4.35 / 8.7 / 7.0:1. Light is the accepted Q61 exception.
  Custom themes get the same pairs from their own roles.

### 5.8 Additions and rules for F20-F22

New and changed files (everything above stays in place):

```
src/
  launch.rs                # (F21, F22) egui-free: LaunchRequest, Launcher, SystemLauncher,
                           #   start_line() and the pure helpers below
  settings.rs              # + ProgramSettings ([programs])
  cmdline.rs               # parse(): CommandLine::Run replaces the unknown-command error
  command.rs               # + DriveMenu(Side), DriveMenuUp/Down/Home/End/Choose/Close,
                           #   DriveMenuLetter(char), View, Edit
  app.rs                   # + DriveMenu, drive_menu, list_drives_fn, launcher (NoLauncher by default),
                           #   SettingsTab::Programs, View/Edit dispatch, run_command_line's Run branch
  main.rs                  # + state.launcher = Box::new(SystemLauncher)
  ui/
    keys.rs                # + F3/F4; Alt-only F1/F2 in map_key and map_command_line_key;
                           #   + map_drive_menu_key()
    mod.rs                 # + drive-menu keyboard step, Alt-mapped keys before arming,
                           #   drive-menu outcomes, menu cleared while a dialog is open
    panel_view.rs          # + the drive menu popup
    settings_view.rs       # + the Programs tab
tests/
  launch.rs                # new; cmdline.rs, settings.rs and app.rs get F20-F22 cases
```

Settings file schema additions (every key optional, F6.6; older files load with the defaults):

```toml
[programs]
terminal = ""                       # F21.3: "" = the default terminal
terminal_arguments = "/K {command}" # F21.4: used only when terminal is not ""
viewer = ""                         # F22.2: "" = the Windows file association
editor = ""                         # F22.2
```

Key interfaces added or changed (signatures; programmers may add private helpers):

```rust
// settings.rs
#[serde(default)] pub struct ProgramSettings { pub terminal: String, pub terminal_arguments: String,
                                               pub viewer: String, pub editor: String }
// Default: terminal "", terminal_arguments launch::DEFAULT_TERMINAL_ARGUMENTS, viewer "", editor ""
#[serde(default)] pub struct Settings { /* ...existing... */ pub programs: ProgramSettings }

// cmdline.rs
pub enum CommandLine { Empty, Cd(Option<String>), Run(String) /* F21.1: the trimmed text */ }
pub fn parse(text: &str) -> CommandLine;          // no Err any more: every non-cd text is Run

// launch.rs (egui-free)
pub const DEFAULT_TERMINAL_ARGUMENTS: &str = "/K {command}";
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchRequest {
    Associated { file: PathBuf, cwd: PathBuf },                    // F22.2
    Program { program: PathBuf, args: LaunchArgs, cwd: PathBuf },  // F21.3, F21.4, F22.4
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchArgs { File(PathBuf) /* F22.4: one quoted argument */,
                      Raw(String)   /* F21: the verbatim argument text */ }
pub trait Launcher { fn launch(&self, request: &LaunchRequest) -> Result<(), String>; } // Err = full message
pub struct SystemLauncher;                                         // used by main.rs only
pub fn comspec() -> PathBuf;                                       // %ComSpec%, else "cmd.exe"
pub fn program_text(setting: &str) -> Option<PathBuf>;             // trim, drop one pair of quotes; None if empty
pub fn expand_terminal_arguments(template: &str, command: &str) -> String;           // F21.4
pub fn terminal_request(p: &ProgramSettings, command: &str, cwd: &Path, comspec: &Path) -> LaunchRequest;
pub fn file_request(program_setting: &str, file: &Path, cwd: &Path) -> LaunchRequest; // F22.2/F22.4
pub fn is_program_file(file_name: &str, pathext: Option<&str>) -> bool;              // F22.3
pub fn escape_cmd_metachars(text: &str) -> String;                 // "Launching" below
pub fn start_line(request: &LaunchRequest) -> String;              // the text after "/C "
pub fn launch_error_message(program: &Path, reason: &str) -> String; // `Cannot start "<path>": <reason>`

// command.rs additions
pub enum Command { /* ...existing... */
    DriveMenu(Side),                                               // F20.1: Alt+F1 = Left, Alt+F2 = Right
    DriveMenuUp, DriveMenuDown, DriveMenuHome, DriveMenuEnd,       // F20.3
    DriveMenuChoose, DriveMenuClose, DriveMenuLetter(char),        // Enter, Esc, 'A'..='Z'
    View, Edit }                                                   // F22: F3, F4

// app.rs additions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveMenu { pub side: Side, pub drives: Vec<PathBuf>, pub highlighted: usize }
pub enum SettingsTab { General, Panels, Theme, Programs }          // Programs appended (Q76)
pub struct AppState { /* ...existing... */
    pub drive_menu: Option<DriveMenu>,                             // F20: Some while a menu is open
    pub list_drives_fn: fn() -> Vec<PathBuf>,                      // crate::fs::list_drives; tests use a fake
    pub launcher: Box<dyn Launcher>,                               // NoLauncher from new()/new_with_repaint()
}
impl AppState {
    pub fn choose_drive(&mut self, index: usize);                  // F20.4 (Enter, letter, click)
    pub fn close_drive_menu(&mut self);                            // F20.3 Esc, F20.5
}

// ui/keys.rs
// map_key: ALT (exactly) + F1 -> DriveMenu(Left), F2 -> DriveMenu(Right); every other Alt key None.
//          NONE + F3 -> View, F4 -> Edit.
// map_command_line_key: + the same two Alt keys (F20.1). F3/F4 are not mapped there (F22.1).
pub fn map_drive_menu_key(key: egui::Key, mods: egui::Modifiers) -> Option<Command>;
//   NONE: ArrowUp/ArrowDown/Home/End -> DriveMenuUp/Down/Home/End, Enter -> DriveMenuChoose,
//   Escape -> DriveMenuClose, A-Z -> DriveMenuLetter('A'..='Z'). ALT exactly: F1/F2 -> DriveMenu(..).
//   Everything else -> None.

// ui/panel_view.rs: PanelChrome gains `drive_menu: Option<&'a DriveMenu>` (passed only to the
// menu's own side). PanelOutput gains `drive_menu_choice: Option<usize>` and
// `drive_menu_dismissed: bool`.
```

- **Dispatch (F20, F22).**
  - `DriveMenu(side)`:
    - no menu open: call `refresh_drives()`, which now uses `list_drives_fn`. If `drives` is
      empty, do nothing. Otherwise open `DriveMenu { side, drives: self.drives.clone(),
      highlighted }`. `highlighted` is the index of the entry that is `same_folder` with the
      panel's drive root, or 0;
    - the menu is open on `side`: close it;
    - the menu is open on the other side: open it again on `side`, as above.
  - The other `DriveMenu*` commands are ignored while no menu is open. `DriveMenuLetter(c)` finds
    the entry whose drive letter equals `c`, ignoring case, and calls `choose_drive`.
  - `choose_drive(i)`: take the menu (it closes). If the panel's path is `same_folder` with
    `drives[i]`, stop. Otherwise call `select_drive(side, drives[i])`, which already makes the
    panel active, changes directory, reports F1.11 and re-reads the list (F18.5).
  - Dispatch order (5.2) gains one rule: if a drive menu is open and `cmd` is not a `DriveMenu*`
    command, close the menu first. The keyboard never does this (keys go to the menu, see
    "Keyboard (F20-F22)" below), but direct callers and tests can.
  - `View`/`Edit`:
    1. Take the active panel's cursor entry. If it is not a `File`, stop.
    2. `path = panel.path.join(name)`. If `!path.is_file()`, `show_error` with the F22.6
       message.
    3. Take `programs.viewer` (View) or `programs.editor` (Edit). If `program_text` of it is
       `None` and `is_program_file(name, std::env::var("PATHEXT").ok().as_deref())`,
       `show_error` with the F22.3 message for that key.
    4. Otherwise call `self.launcher.launch(&file_request(setting, &path, &panel.path))`. On
       `Err(m)`, `show_error(m)`.
  - `run_command_line` (F21): `CommandLine::Run(text)` builds
    `terminal_request(&self.settings.programs, &text, &active.path, &launch::comspec())` and
    launches it. `Ok`: clear `command_line`, end the Shift sweep and close the search (as for a
    successful `cd`, F12.7). `Err(m)`: `show_error(m)`, and the text stays. The `Empty` and `Cd`
    branches do not change.
- **A dialog closes the drive menu (F20.5).** `CommanderApp::frame` sets
  `state.drive_menu = None` on every frame where `state.dialog` is `Some`, before the panels are
  drawn. This covers the F17 confirmation, a waiting F10.6 error, and any other dialog. The menu
  is never drawn while a dialog is open.
- **Keyboard (F20-F22),** changing 5.4 "Keyboard (F10-F12)":
  1. Repeat pass: return (unchanged).
  2. A modal dialog is open: Enter/Esc as before (unchanged).
  3. **New:** no dialog is open and `state.drive_menu` is `Some`. End the Shift sweep. Then walk
     every event:
     - each key press goes through `map_drive_menu_key`, and is dispatched if it gives a command;
     - every `Event::Key` and `Event::Text` is consumed, whether or not it mapped. So nothing
       reaches the panels, the quick search or the command line (F20.3).
     Egui focus is not touched, so a focused command line keeps its focus and text (F20.1).
     Alt+F4 still closes through the window's close request (F17), as before.
  4. The command line has focus: `map_command_line_key` also maps Alt+F1/Alt+F2 (dispatch,
     consume; the field keeps its text and focus). F3/F4 are left for the field (F22.1).
  5. The panels have focus (`handle_panel_keyboard`):
     - in the key-press branch with no search open, **before** the Alt-arming test, call
       `map_key(key, modifiers)` when `modifiers.alt` is held. If it gives a command (only
       Alt+F1/Alt+F2 can), dispatch it, consume the event, and do not arm. Arming of every other
       Alt key does not change (F8.1, Q71);
     - with a search open, the existing order already works: `map_search_key` returns `None` for
       F1/F2, Space does not apply, and `map_key` then gives `DriveMenu(..)`. The dispatch order
       closes the search (F20.1);
     - plain F3/F4 reach `map_key` through the existing "all other cases" step;
     - if a dispatched command opens the drive menu partway through the event list, the rest of
       that frame's events are handled as in step 3.
  6. `move_focus(FocusDirection::None)` stays.
- **Drive menu popup (F20.2, T61).** `panel_view::show` draws it when `chrome.drive_menu` is
  `Some`:
  - Anchor: the bottom-left corner of the drive combo's response rect (combo mode), or of the
    `horizontal_wrapped` drive-buttons row's rect (buttons mode).
  - `egui::Area::new(egui::Id::new(("drive_menu", side))).order(egui::Order::Foreground)
    .fixed_pos(anchor)`, with the content in `egui::Frame::popup(ui.style())`.
  - The first statement inside it is `set_list_selection(ui.visuals_mut(), palette)` (5.7: this
    is a combo-style list, so it gets the same scoped colours; no other `Ui` is touched).
  - Entries are `selectable_label(i == highlighted, drive_combo_label(..))`, in a
    `ScrollArea::vertical()` whose `max_height` is the room from the anchor to the bottom of the
    main window's content rect. In combo mode its minimum width is the combo button's width. The
    highlighted label calls `scroll_to_me(None)`, but only on the frame the highlight itself
    changed (Finding 20/T106), not on every frame it stays not fully visible - see
    `panel_view::highlight_changed`.
  - A click on an entry sets `drive_menu_choice = Some(i)`. `clicked_elsewhere()` on the area's
    response sets `drive_menu_dismissed = true`, except on the frame the menu opened.
    `ui/mod.rs` applies these with `choose_drive(i)` and `close_drive_menu()`.
  - On the frame a menu opens, call `egui::Popup::close_all(ctx)`, so an open drive combo list
    closes (the same accepted global effect as `close_stray_popups_on_dialog_open`, 5.4).
- **Launching (F21, F22, Q74).** `SystemLauncher::launch(request)`:
  1. `line = start_line(request)`:
     - `Associated { file, .. }` -> `start "" "<file>"`
     - `Program { program, args: File(f), .. }` -> `start "" "<program>" "<f>"`
     - `Program { program, args: Raw(tail), .. }` -> `start "" "<program>" ` +
       `escape_cmd_metachars(tail)`
  2. `std::process::Command::new(comspec())`, then:
     - `.raw_arg(format!("/C {line}"))`;
     - `.current_dir(cwd)`;
     - `.creation_flags(CREATE_NO_WINDOW)` (`0x0800_0000`);
     - `.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())`;
     - `.spawn()`. The `Child` is dropped without waiting. On Windows, dropping it neither waits
       for nor kills the process.
  3. A spawn error gives `Err(launch_error_message(&comspec(), &e.to_string()))`, the F21.6
     message.
  - `escape_cmd_metachars` walks the text, and each `"` toggles an in-quotes flag. Outside
    quotes, it puts `^` before each of `^ & | < > ( )`. Inside quotes, it changes nothing. `%`
    is not escaped (Q74). Examples:
    - `dir & pause` -> `dir ^& pause`;
    - `echo "a & b"` is unchanged;
    - `a^b` -> `a^^b`;
    - `x > out.txt` -> `x ^> out.txt`;
    - `(a)` -> `^(a^)`.
  - Why this works:
    - the hidden `cmd` parses the line once and removes the escapes. `start` then passes the
      rest to the program unchanged, so the terminal's shell sees exactly the typed command;
    - the line starts with `start`, not a quote, so `cmd /C`'s quote-stripping rule never
      applies;
    - paths cannot contain `"`, so quoting the program and the file is always safe.
  - All of this is behind `#[cfg(windows)]`. It runs on the UI thread, and `spawn` returns at
    once.
  - **Tests never use `SystemLauncher`** (the `Trasher` pattern, section 5 "Delete"):
    - `AppState::new` and `new_with_repaint` use a private `NoLauncher`. Its `launch` returns
      `Err("Launching programs is disabled in this build (no launcher configured).")`;
    - only `main.rs` sets `SystemLauncher`;
    - tests use a recording launcher: a test helper that pushes each request into an
      `Rc<RefCell<Vec<LaunchRequest>>>` and returns a scripted result. `Launcher` is used on the
      UI thread only, so it needs no `Send`.
- **Programs tab (F21.7, F22.7, T65).** `settings_view` gets `show_programs_section`, and
  `show_tab_row` lists `Programs` after `Theme`.
  - The enabled fields are the terminal `Program:`, the terminal `Arguments:` (when enabled),
    the viewer `Program:` and the editor `Program:`. Each one is wrapped in its own `ui.scope`
    with `set_text_field_selection` (5.7). The disabled `Arguments:` field is not wrapped,
    following 5.7's rule for disabled fields.
  - The hints use `TextEdit::hint_text`.
  - `confirm_settings` gets no new check, so F14.4 does not change.
- **Spacing invariant (F19.7).** F20-F22 change no `Style::spacing` field, margin, frame margin,
  panel, column or row size, or window size:
  - the drive menu is an overlay `Area`, so no rect in the main window moves;
  - the `Programs` label is appended after `Theme`, so the three existing tabs keep their rects;
  - the new tab's content uses the default spacing inside the existing scroll-area layout (5.5
    "Settings window layout");
  - the F19 radii apply by themselves: `Frame::popup` uses `menu_corner_radius`, and labels and
    fields use the widget radius.

### 5.9 Additions and rules for F23

**Scope (Q81, decided by the user: Windows first).** This pass builds the Windows parts only
(T66-T72). The parts marked "later pass" below are for the later macOS and Linux pass (T73-T75).
They are kept here so that pass can start from them: `net/macos.rs`, `net/linux.rs`, the
`list_drives`, `cmdline`, `settings` and `launch` changes off Windows, the macOS and Linux parts
of "Backends", and "Platform layer". In this pass `main.rs` installs `SystemNetBackend` on
Windows and `NoNetBackend` elsewhere (T72), so a UNC path off Windows gives the F23.12 error.

New and changed files (everything above stays in place):

```
src/
  net/
    mod.rs               # (F23) egui-free: ShareName, UncPath, looks_like_unc(), parse_unc(),
                         #   Credentials, split_user(), NetError, net_error_message(), Mount,
                         #   Mounts, NetBackend, NoNetBackend, NET_TIMEOUT
    worker.rs            # NetJob, NetResult, NetFailure, spawn(): connect + list on a thread
    windows.rs           # classify_windows_error() (pure, built on every OS);
                         #   #[cfg(windows)] SystemNetBackend (UNC, WNetAddConnection2W)
    macos.rs             # (later pass, T74, Q81) pure helpers (built on every OS) + #[cfg(target_os = "macos")] backend
    linux.rs             # (later pass, T75, Q81) pure helpers (built on every OS) + #[cfg(target_os = "linux")] backend
  fs/listing.rs          # + read_dir_with_parent(); list_drives() is ["/"] off Windows (F23.12; later pass, T73)
  panel.rs               # + Landing, floor, plan_enter/plan_up/plan_root, apply_listing
  cmdline.rs             # resolve_cd_target: the UNC error goes (UNC is handled before it);
                         #   native rules off Windows (F23.12; later pass, T73)
  ops/copy.rs            # same_file: a zero file index means "unknown"
  ops/mv.rs              # is_cross_device_error: + EXDEV (18) on Unix
  ops/delete.rs          # + PermanentDelete, a Trasher that removes for good (F23.7)
  ops/mod.rs             # resolve_destination is called with UNC text already mapped (app.rs)
  settings.rs            # default_app_dir() and parse_folder_text() per OS (F23.12; later pass, T73)
  launch.rs              # non-Windows launch_system(); is_program_file() Unix additions (later pass, T73)
  app.rs                 # + navigate(), open_typed_path(), poll_net(), net state,
                         #   Dialog::Credentials, ConfirmDelete.permanent, PathEdit,
                         #   session credentials, disconnect_all()
  main.rs                # + state.net_backend = Arc::new(SystemNetBackend) on Windows; NoNetBackend elsewhere until T74/T75 (T72)
  ui/
    mod.rs               # + poll_net every frame, repaint-after for the timeout, the path-field
                         #   keyboard step, disconnect_all when the exit is approved
    panel_view.rs        # + editable path header, display path, pending status, `\\` combo label
    dialogs.rs           # + the Credentials dialog
    command_line.rs      # prompt from the display path
tests/
  net.rs                 # new; app.rs, cmdline.rs, panel.rs, copy.rs, move.rs, delete.rs,
                         #   launch.rs and settings.rs get F23 cases (launch.rs and settings.rs: later pass, T73)
```

Key interfaces added or changed (signatures; programmers may add private helpers):

```rust
// net/mod.rs (egui-free)
pub const NET_TIMEOUT: Duration = Duration::from_secs(20);           // F23.9
#[derive(Debug, Clone)]
pub struct ShareName { pub server: String, pub share: String }       // as first typed
// PartialEq/Eq: ASCII case-insensitive on both fields (SMB names are case-insensitive)
impl ShareName { pub fn root_text(&self) -> String; }               // `\\server\share\`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncPath { pub share: ShareName, pub rest: Vec<String> }   // rest: folded folder names
impl UncPath {
    pub fn display(&self) -> String;                                 // `\\s\sh\` or `\\s\sh\a\b`
    pub fn windows_path(&self) -> PathBuf;                           // the same text as a PathBuf
}
pub fn looks_like_unc(text: &str) -> bool;                           // F23.1 (trim, one pair of quotes)
pub fn parse_unc(text: &str) -> Result<UncPath, String>;             // F23.1; Err = the full message
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials { pub user: String, pub password: String }
impl std::fmt::Debug for Credentials { /* prints the password as "***" */ }
pub fn split_user(user: &str) -> (Option<&str>, &str);               // `D\u` -> (Some("D"), "u"); else (None, user)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    AccessDenied(String),   // the share refused; the OS reason or "" (F23.5)
    Unreachable(String),    // F23.8
    NoShare,                // F23.8
    CredentialConflict,     // Windows error 1219 (F23.8)
    ToolMissing(String),    // the full F23.8 message (macOS, Linux); only the later-pass backends produce it (Q81)
    Other(String),          // the OS reason
}
pub fn net_error_message(err: &NetError, share: &ShareName) -> String; // the F23.8 texts
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount { pub share: ShareName, pub local_root: PathBuf, pub owned: bool }
impl Mount { pub fn local_path(&self, unc: &UncPath) -> PathBuf; }   // UNC root: unc.windows_path(); else local_root + rest
pub trait NetBackend: Send + Sync + 'static {
    fn connect(&self, share: &ShareName, creds: Option<&Credentials>) -> Result<Mount, NetError>;
    fn disconnect(&self, mount: &Mount);                             // owned mounts only; best effort
    fn list_shares(&self, server: &str, creds: Option<&Credentials>) -> Result<ShareList, NetError>; // F23.14 (T79); default body, 5.11
}
pub struct NoNetBackend;   // connect: Err(Other("Network shares are disabled in this build (no network backend configured)."))
pub struct SystemNetBackend;                                         // per OS ("Backends"); main.rs only. This pass: Windows only (T72, Q81)
#[derive(Debug, Default, Clone)]
pub struct Mounts { /* Vec<Mount> */ }
impl Mounts {
    pub fn add(&mut self, mount: Mount);                             // replaces the entry for the same share
    pub fn by_share(&self, share: &ShareName) -> Option<&Mount>;
    pub fn containing(&self, path: &Path) -> Option<&Mount>;         // local_root is a component-wise prefix
    pub fn is_network(&self, path: &Path) -> bool;                   // containing(), or (Windows) any UNC path
    pub fn share_root_of(&self, path: &Path) -> Option<PathBuf>;     // the panel floor (F23.4)
    pub fn display_path(&self, path: &Path) -> String;               // F23.6
    pub fn to_local(&self, unc: &UncPath) -> Option<PathBuf>;        // None: that share is not open
    pub fn take_owned(&mut self) -> Vec<Mount>;                      // F23.10
}

// net/worker.rs
pub enum NetJob {
    Open { share: ShareName, unc: UncPath, creds: Option<Credentials> }, // connect, then list
    List { path: PathBuf, has_parent: bool },
}
pub enum NetFailure { Net(NetError), NotFound, NotDir, Read(String) }
pub struct NetResult {
    pub id: u64,
    pub side: Side,
    pub mount: Option<Mount>,       // set whenever connect succeeded, also when the listing failed
    pub outcome: Result<(PathBuf, Vec<Entry>), NetFailure>,
}
pub fn spawn(id: u64, side: Side, job: NetJob, backend: Arc<dyn NetBackend>,
             tx: Sender<NetResult>, repaint: Arc<dyn Fn() + Send + Sync>);

// net/windows.rs, net/macos.rs, net/linux.rs: pure helpers, built and tested on every OS; macos.rs and linux.rs are the later pass (T74, T75; Q81)
pub fn classify_windows_error(code: i32) -> Option<NetError>;        // None: not a network error ("Backends")
pub fn smbfs_url(share: &ShareName, creds: Option<&Credentials>) -> String; // `//[D;]u[:p]@server/share`, encoded
pub fn parse_mount_output(text: &str) -> Vec<(ShareName, PathBuf)>;  // smbfs lines of `/sbin/mount`
pub fn classify_smbfs_error(stderr: &str) -> NetError;
pub fn gio_uri(share: &ShareName) -> String;                         // `smb://server/share/`, encoded
pub fn gio_answers(creds: &Credentials) -> String;                   // "user\ndomain\npassword\n"
pub fn parse_gio_local_path(info: &str) -> Option<PathBuf>;          // the `local path:` line
pub fn classify_gio_error(stderr: &str) -> NetError;

// fs/listing.rs
pub fn read_dir_with_parent(path: &Path, has_parent: bool) -> Result<Vec<Entry>, ListError>;
// read_dir(path) == read_dir_with_parent(path, !is_root(path))

// panel.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing { Top, Focus(String), Keep }  // row 0 + marks cleared / that row + marks cleared / F1.16 rules
pub struct PanelState { /* ...existing... */ pub floor: Option<PathBuf> } // share root (F23.4); None locally
impl PanelState {
    pub fn plan_enter(&self) -> Option<(PathBuf, Landing)>;          // F1.10, no disk access
    pub fn plan_up(&self) -> Option<(PathBuf, Landing)>;             // None at a root or at `floor`
    pub fn plan_root(&self) -> Option<(PathBuf, Landing)>;           // `floor` if set, else the drive root; None when there
    pub fn apply_listing(&mut self, path: PathBuf, entries: Vec<Entry>, landing: Landing);
}
// enter/go_up/go_root/change_dir/refresh stay (plan + read_dir + apply_listing) for local folders.

// ops/delete.rs
pub struct PermanentDelete;                     // impl Trasher: removes for good (F23.7)

// app.rs additions
pub enum Dialog { /* ...existing... */
    Credentials { side: Side, target: UncTarget, user: String, password: String, error: Option<String> }, // F23.5, F23.14 (T80 replaced `unc: UncPath`, 5.11)
}
// Dialog::ConfirmDelete gains `permanent: bool` (F23.7).
// Dialog keeps `derive(Debug)`: the Credentials variant's Debug output must not show `password`
// (a manual Debug for Dialog, or the password held in a newtype whose Debug prints "***").
pub struct PathEdit { pub side: Side, pub text: String, pub focus_pending: bool } // F23.2
pub struct AppState { /* ...existing... */
    pub net_backend: Arc<dyn NetBackend>,       // NoNetBackend from new()/new_with_repaint()
    pub mounts: Mounts,
    pub net_timeout: Duration,                  // NET_TIMEOUT; tests shorten it
    pub path_edit: Option<PathEdit>,
    // private: net_pending: [Option<PendingNav>; 2], net_next_id, net_tx/net_rx,
    //          session_credentials: HashMap<String /* server, lowercased */, Credentials>,
    //          repaint: Arc<dyn Fn() + Send + Sync> (shared with JobQueue)
}
// new_with_repaint now takes `Arc<dyn Fn() + Send + Sync>`. JobQueue::new gets a Box that calls it.
impl AppState {
    pub fn navigate(&mut self, side: Side, target: PathBuf, landing: Landing) -> Result<(), String>;
        // local: synchronous, Err = the F1.11 text; network: starts a List and returns Ok
    pub fn open_typed_path(&mut self, side: Side, text: &str) -> Result<(), String>; // F23.1/F23.2 and cd
    pub fn poll_net(&mut self, now: Instant);                       // every frame, after on_job_events
    pub fn net_repaint_after(&self, now: Instant) -> Option<Duration>; // time to the nearest timeout
    pub fn pending_status(&self, side: Side) -> Option<&str>;       // the F23.3 status text
    pub fn display_path(&self, path: &Path) -> String;              // mounts.display_path
    pub fn begin_path_edit(&mut self, side: Side);                  // F23.2
    pub fn confirm_path_edit(&mut self);
    pub fn cancel_path_edit(&mut self);
    pub fn disconnect_all(&mut self, budget: Duration);             // F23.10
}
```

- **UNC parsing (F23.1).** `parse_unc` removes the leading `\\` (on Windows after `/` -> `\`).
  It splits the rest on `\` (and also on `/` off Windows) and drops empty pieces. The first piece
  is the server, the second the share, and the rest is folded (`.` dropped, `..` pops and stops
  at the share). The server `?` or `.`, an empty server, or the share `.` or `..` give the
  not-supported message. A missing share gives the share-missing message. Examples for
  `tests/net.rs`:
  - `\\srv\share` and `\\srv\share\` give (`srv`, `share`, `[]`), shown as `\\srv\share\`;
  - `\\srv\share\docs\2026` gives `rest = [docs, 2026]`;
  - `"\\srv\my share\x"` gives the share `my share`;
  - `\\srv\share\docs\..\..\x` gives `[x]`, and `\\srv\share\.\docs\` gives `[docs]`;
  - `\\srv\\share` gives `share`;
  - `\\10.0.0.5\data$` gives the server `10.0.0.5` and the share `data$`;
  - `//srv/share/docs` is UNC on Windows only (`#[cfg(windows)]` test). Off Windows,
    `looks_like_unc` is false for it;
  - `\\srv\share/docs` gives `[docs]` on every OS;
  - `\\srv` and `\\srv\` give the share-missing message. Since T79 that message is the shorter
    `Type a share name after the server, for example \\srv\share.`, and `parse_unc_target`
    returns `UncTarget::Server` for these two instead (5.11). `\\`, `\\\x`, `\\?\C:\x`,
    `\\.\pipe\x` and `\\srv\..` give the not-supported message.
- **Typed paths (F23.1, F23.2, F12).** `open_typed_path(side, text)`:
  1. Trim, and remove one pair of quotes. Empty text: return `Ok` and do nothing.
  2. `looks_like_unc`: `unc = parse_unc(..)?`.
     - If `mounts.by_share(&unc.share)` is `Some(m)`, call `navigate(side, m.local_path(&unc),
       landing)`. `landing` is `Focus(<name just left>)` when the target is `same_folder` with
       the panel path's parent, and `Top` otherwise.
     - Otherwise start an `Open` job (status `Connecting to \\server\share...`). It uses the
       session credentials for that server when there are any, and none otherwise.
  3. Otherwise `target = cmdline::resolve_cd_target(&panel.path, text)?`. When the panel has a
     `floor` and the text is relative (not starting with a separator, a drive or `\\`), a target
     that is not inside `floor` becomes `floor`. That makes `cd ..` stay at the share root also
     where the share is a mount folder.
  4. If `mounts.is_network(&target)`, call `navigate` (the worker does the not-found and
     not-a-directory checks, with F23.8's texts).
  5. Otherwise use the existing F12.8 `metadata` checks, then `navigate`.
  - `run_command_line`'s `Cd(Some(arg))` branch and `confirm_path_edit` both call this. `Ok`
    (including an async start) counts as success for F12.7: the field is cleared, the search
    closes and the sweep ends. `Err(m)` goes to `show_error(m)`.
  - `resolve_cd_target` loses its UNC branch, because UNC text never reaches it any more.
- **Navigation (F23.3, F23.9).** Every navigation goes through `navigate`. The call sites are:
  - `Enter` and Ctrl+PageDown (`plan_enter`), `GoUp` (`plan_up`; at a share root it lists the
    server's shares instead, F23.15 and 5.14) and `GoRoot` (`plan_root`);
  - `double_click_row`, `select_drive` (and so `choose_drive`), and `open_typed_path`;
  - the F2.7 refresh after mkdir (`Focus(new)` for the active panel, `Keep` for the other);
  - the F1.16 refresh after a job, through a private `refresh_side(side)` (`Keep`).
  `navigate` first drops the side's pending request, so its late result is ignored. Then:
  - local target (`!mounts.is_network`): `read_dir` and `apply_listing` with `floor = None`, both
    synchronous as today. Every existing local behaviour and test is unchanged;
  - network target: start a `List { path, has_parent }` job, where
    `has_parent = !is_root(path) && mounts.share_root_of(path) != Some(path)`. The status is
    `Reading <display path>...`.
  - `refresh_side` for a network panel does nothing while that side has a pending request.
    Otherwise it starts a `List` with `Keep`, which shows no status and fails silently.
  - In `on_job_event(Finished)`, the marks of completed sources are cleared on the current
    listing first, then `refresh_side` runs for both sides. A late `Keep` result keeps only the
    marks whose names still exist.
- **Worker (`net::worker::spawn`).** One `std::thread::spawn` per request.
  - `Open`: `backend.connect(share, creds)`. On success the `Mount` is put into the result, also
    when the listing then fails. `path = mount.local_path(&unc)`, and the job continues as
    `List`.
  - `List`:
    - `fs::metadata(path)`: `NotFound` gives `NotFound`, and a file gives `NotDir`;
    - any other error: on Windows `classify_windows_error(code)` first (a `Some` gives
      `Net(..)`), otherwise `Read(<OS text>)`;
    - then `read_dir_with_parent(path, has_parent)`, where an error gives `Read(..)`.
  - The thread sends the result and then calls `repaint`. A thread stuck in the OS is never
    joined; its result is dropped when it arrives (Q90).
- **Polling (`poll_net(now)`, called by `ui/mod.rs` every frame after `on_job_events`).**
  1. If `dialog` is `Some`, return. Results stay in the channel (F23.9).
  2. Take results one at a time with `try_recv`. For each one:
     - `result.mount` is `Some(m)`: `mounts.add(m)`, even when the result is stale, so an owned
       mount is always closed at exit;
     - `id` is not the side's pending id: drop it;
     - otherwise take the pending request and apply the result:
       - `Ok((path, entries))`: `panel.floor = mounts.share_root_of(&path)`, then
         `apply_listing(path, entries, landing)`. If the request used credentials, store them in
         `session_credentials[server.to_lowercase()]`;
       - `Net(AccessDenied(reason))` from an `Open`: open `Dialog::Credentials`. `user` is the
         one just tried, or the session's user for that server, or empty. `password` is empty.
         `error` is set only when credentials were tried;
       - any other failure: `show_error(<F23.8 text, with the display path>)`. A `Keep` refresh
         shows nothing.
     Stop taking results as soon as `dialog` is `Some`.
  3. Then every side whose pending request is older than `net_timeout` loses it, and gets the
     timeout error (nothing for a `Keep` refresh). The server name comes from the request.
  - `ui/mod.rs` calls `ctx.request_repaint_after(d)` with `net_repaint_after(now)`, the same way
    it does for the finished-summary expiry, so the timeout fires without input.
- **Credentials (F23.5, Q86, Q87).**
  - `confirm_dialog` on `Credentials`: a blank `user` does nothing. Otherwise the user (trimmed)
    and the password are **moved** out of the dialog into `Credentials` (not cloned), the dialog
    closes, and an `Open` job starts with `Some(creds)`. `cancel_dialog` closes it and does
    nothing else.
  - Credentials live only in `Dialog::Credentials`, in the job and in `session_credentials`. The
    settings types have no field for them, no code logs them, and every `Debug` output redacts
    the password. `disconnect_all` clears `session_credentials`. Memory is not wiped (no
    `zeroize` crate, Q87).
- **Display (F23.6).** `Mounts::display_path(path)`:
  - no mount contains `path`: `path.display()`;
  - the mount's `local_root` is a UNC path (Windows' real backend): `path.display()` unchanged,
    which is already the UNC path;
  - otherwise `\\server\share\` plus the remaining components joined with `\`, without a
    trailing `\` (the root keeps its `\`).
  It is used by the path header, the path-field prefill, `cd_prompt`, `transfer_prefill`, the
  status text and the F23.8 messages.
  - `transfer_prefill` uses the cursor entry's `EntryKind` instead of `is_file()`, so it touches
    no disk. It appends `\` to a display UNC path, and `std::path::MAIN_SEPARATOR` to a local one
    (F23.12).
  - `confirm_dialog` on `Transfer`: if the target text `looks_like_unc`, it is parsed and mapped
    with `to_local`, keeping a trailing separator, before `resolve_destination`. `None` gives the
    F23.6 not-open error, and the dialog stays open.
  - The drive combo label is `\\` when `mounts.is_network(panel.path)`.
- **Delete (F23.7, Q89).**
  - `Command::Delete` sets `permanent = mounts.is_network(&panel.path)` and picks the F23.7 text
    for it (a new `confirm_permanent_delete_message`, next to `confirm_delete_message`).
  - `confirm_dialog` gives `delete_job` a `Box::new(PermanentDelete)` when `permanent`, and
    `trasher_factory()` otherwise.
  - `PermanentDelete::trash(path)`: by `symlink_metadata`, a directory gets `fs::remove_dir_all`
    and anything else `fs::remove_file`. A `PermissionDenied` on a read-only file clears the
    read-only flag and tries once more. A directory symlink is removed as a link, never followed.
- **Backends (F23.11, Q82-Q84).** In this pass only the Windows part is built (T72). The macOS
  and Linux parts, the stderr classifiers and the external-process rule are for the later pass
  (Q81, T74, T75). `SystemNetBackend::connect`:
  - Windows:
    - no credentials: `fs::metadata(r"\\server\share\")`. `Ok` gives
      `Mount { local_root: r"\\server\share\", owned: false }`. `Err(e)` gives
      `classify_windows_error(e.raw_os_error())`, or `Other(<OS text>)`;
    - with credentials: `WNetAddConnection2W` with `NETRESOURCEW { dwType: RESOURCETYPE_DISK (1),
      lpLocalName: null, lpRemoteName: "\\server\share" }`, the password, the user name as typed,
      and `dwFlags = CONNECT_TEMPORARY (0x4)`. No `CONNECT_UPDATE_PROFILE`, no
      `CONNECT_INTERACTIVE` and no saved credentials. Success gives `owned: true`. `disconnect`
      is `WNetCancelConnection2W(remote, 0, FALSE)`;
    - `classify_windows_error`:
      - `AccessDenied`: 5, 86, 1244, 1326, 1327, 1330, 1331, 1909;
      - `Unreachable`: 51, 53, 59, 64, 121, 1203, 1222, 1231, 1232;
      - `NoShare`: 67;
      - `CredentialConflict`: 1219;
      - anything else: `None`.
      The reason text is the OS message for the code (`io::Error::from_raw_os_error`).
  - macOS (later pass, Q81; T74):
    1. Run `/sbin/mount` and parse its `smbfs` lines (`parse_mount_output`, which accepts
       `//[user@]server/share on <path> (smbfs, ...)` and percent-decodes). A match, compared
       case-insensitively, gives `owned: false`.
    2. Otherwise create `$TMPDIR/commander-smb/<server>/<share>` and run
       `/sbin/mount_smbfs -N -o nobrowse <smbfs_url> <dir>`. `smbfs_url` percent-encodes the
       user, domain, password and share. `DOMAIN\user` becomes `DOMAIN;user`. With no
       credentials it is `//server/share`. Exit 0 gives `owned: true`.
    3. Otherwise `classify_smbfs_error(stderr)`, and the empty folder is removed.
    `disconnect` runs `/sbin/umount <dir>` and removes the folder.
  - Linux (later pass, Q81; T75), with `LC_ALL=C` for every `gio` call:
    1. `gio info smb://server/share/`: success with a `local path:` line gives `owned: false`.
    2. Otherwise run `gio mount smb://server/share/`. Stdin is `gio_answers(creds)` (the user, the
       domain or an empty line, the password, one per line), or null with no credentials. Then
       run `gio info` again for the local path. Exit 0 gives `owned: true`. Without a
       `local path:` line it gives `ToolMissing(<the gvfsd-fuse message>)`.
    3. Failure: `classify_gio_error(stderr)`. A spawn error `NotFound` gives
       `ToolMissing(<the GVfs message>)`.
    `disconnect` runs `gio mount -u smb://server/share/`.
  - The classifiers (later pass, Q81; T74, T75) match lower-cased stderr:
    - `AccessDenied`: "authentication", "permission denied", "access denied", "password",
      "logon failure";
    - `Unreachable`: "no route to host", "unknown host", "could not resolve", "timed out",
      "connection refused", "unreachable", "server connection failed";
    - `NoShare`: "share" together with "not exist", "not found" or "no such";
    - anything else: `Other(<stderr trimmed>)`.
    The exact texts must be checked on real systems (Q92). The manual checks of T74 and T75
    record them into the tests.
  - (Later pass, Q81: the Windows backend starts no process.) Every external process gets null stdout (except where it is read), piped stderr, and stdin
    as above. It is polled with `try_wait` every 50 ms and killed after `NET_TIMEOUT`, which then
    gives `Unreachable("timed out")`.
- **Exit (F23.10).** On the frame where `exit_approved` becomes `true`, `ui/mod.rs` calls
  `state.disconnect_all(Duration::from_secs(2))` before it sends `ViewportCommand::Close`.
  - `disconnect_all` drains the result channel, adding any mounts to `mounts`, and takes the
    owned mounts with `take_owned`.
  - One thread calls `backend.disconnect` for each of them and then signals on a channel. The
    caller waits with `recv_timeout(budget)` and returns either way.
  - It also clears `session_credentials` and every pending request.
  - A connection started after this (a worker still blocked in the OS) cannot be closed by the
    app (Q87).
- **Copy engine (Q94).** No change to the copy, move or delete executors except:
  - `same_file` treats `nFileIndexHigh == 0 && nFileIndexLow == 0` on either side as unknown and
    returns `false`. Put the comparison in a pure helper, so it can be tested without a share;
  - `is_cross_device_error` is also true for raw error 18 (`EXDEV`) under `#[cfg(unix)]`.
- **Path field (F23.2).**
  - `panel_view::path_header`: the path label gets `Sense::click()` and a text cursor icon on
    hover. A click is reported as `PanelOutput::path_clicked`, and `ui/mod.rs` calls
    `begin_path_edit(side)`, which is ignored while a dialog is open.
  - While `state.path_edit` is on this side, the label is replaced by
    `TextEdit::singleline(&mut edit.text)` with `.frame(false)`, `.margin(Margin::ZERO)`, the
    label's font (`TextStyle::Body`) and `.desired_width(<the width the label had>)`. That keeps
    the row's height and width, so nothing moves (F19.7, checked in T71).
  - The outline is painted on top with `ui.painter().rect_stroke(rect, <control radius>,
    Stroke::new(1.0, palette.accent), StrokeKind::Inside)`. `set_text_field_selection` (5.7)
    is applied in a scope around the field.
  - On the first frame (`focus_pending`), the field requests focus and selects all of its text.
  - **Keyboard (F23.2),** a new step before 5.8 step 4 ("the command line has focus"): when
    `path_edit` is `Some` and its field has focus, Enter calls `confirm_path_edit`, Esc calls
    `cancel_path_edit`, and Tab calls `cancel_path_edit` and then dispatches `SwitchPanel`. Every
    other key and text event stays with the field and reaches nothing else.
  - On any frame after the first where the field does not have focus, `cancel_path_edit` runs.
    That covers a click elsewhere. `CommanderApp::frame` clears `path_edit` on every frame where
    `dialog` is `Some`.
- **Status and dialog rendering (F23.3, F23.5).**
  - `PanelChrome` gains `shown_path: String` (the display path) and `pending: Option<&str>`. When
    `pending` is `Some`, the status line shows it in `muted_text` in place of F1.14's text, on the
    same line.
  - `dialogs.rs` renders `Credentials` like `Transfer`: the prompt (wrapped), then two rows with
    a label and a field (the password field with `.password(true)`), the error line in
    `error_text` when set, and the OK/Cancel row. It uses the same width, the same scoped
    `set_text_field_selection` per field, and OK disabled while the user name is blank.
- **Platform layer (F23.12, Q81) - for the later pass (T73). Nothing in this item is built in this pass.**
  - `cmdline::resolve_cd_target` keeps its Windows body under `#[cfg(windows)]`. The
    `#[cfg(not(windows))]` body uses `Path` components natively: `RootDir` anchors at `/`, the
    rest is folded as now, and there is no `/` -> `\`.
  - `fs::list_drives` off Windows returns `vec!["/"]`, and `drive_combo_label("/")` is `/`.
  - `settings::default_app_dir` and `parse_folder_text` get per-OS bodies with F23.12's folders
    and message.
  - `launch_system` off Windows:
    - `Associated` spawns `open` (macOS) or `xdg-open` (Linux) with the file;
    - `Program { args: File(f) }` spawns the program with `f` as its only argument;
    - `Program { args: Raw(..) }` returns the F23.12 terminal message;
    - every spawn uses the panel folder as `cwd` and null stdio. A detached thread `wait()`s for
      the child so it leaves no zombie process.
  - `is_program_file` gets the Unix extension list under `#[cfg(not(windows))]`. The
    execute-bit test is a separate `is_unix_executable(&Metadata)` that `open_cursor_file` calls
    for files with no extension.
  - Tests for these bodies are `#[cfg(unix)]`. They run when the suite is run on macOS or Linux
    (T73's manual step).
- **Test seam (Q95).**
  - `AppState::new` and `new_with_repaint` install `NoNetBackend` (the `NoLauncher` and
    `NoTrasher` pattern). Only `main.rs` installs `SystemNetBackend`, so no test can touch the
    network.
  - Tests use a fake backend defined in each test file that needs one:
    - it maps a `ShareName` to a tempdir (`Mount { local_root: <tempdir>, owned: <scripted> }`);
    - it returns scripted `NetError`s, and `AccessDenied` until the expected credentials arrive;
    - it records every `connect` (share and credentials) and `disconnect` in an
      `Arc<Mutex<Vec<..>>>`. It must be `Send + Sync`, because the worker threads call it;
    - it can block a `connect` on a channel, to test the pending state, supersession and the
      timeout.
  - The fake's tempdir `local_root` is not a UNC path, so tests on Windows go through the same
    mapping, `floor` and display code as macOS and Linux.
  - Tests wait for results with the existing `wait_until` helper pattern (poll `poll_net` with a
    deadline). They never sleep a fixed time.
  - The pure helpers (`parse_unc`, `Mounts`, `classify_*`, `smbfs_url`, `gio_answers`,
    `parse_*`) are tested on every OS in `tests/net.rs`. The process-running parts of each
    backend are only checked by hand (T72, T74, T75).
    In this pass the macOS and Linux helpers (`smbfs_url`, `parse_mount_output`,
    `classify_smbfs_error`, `gio_uri`, `gio_answers`, `parse_gio_local_path`,
    `classify_gio_error`) do not exist yet. They and their tests come with T74 and T75 (later
    pass, Q81).
- **Spacing invariant (F19.7).** F23 changes no `Style::spacing` field, margin, frame margin,
  panel, column, row or window size:
  - the path field takes exactly the label's rect (above);
  - the pending status replaces the status text on the same line;
  - the `\\` combo label fits the combo's existing fixed width;
  - the Credentials dialog uses the existing dialog frame and spacing;
  - in local folders every rect is the same as before F23.

### 5.10 Additions and rules for F24

No new crates and no new files. Changed files (everything above stays in place):

```
src/
  settings.rs              # + BookmarkSettings ([bookmarks]) and its list operations
  command.rs               # + BookmarkMenu and the Bookmark* popup commands
  app.rs                   # + BookmarkMenu, bookmark_menu, jump_to_bookmark(), close_bookmark_menu(),
                           #   saving, the dispatch-order rule; confirm_settings keeps the live list;
                           #   begin_path_edit closes the popup
  ui/
    keys.rs                # + Ctrl+D in map_key and map_command_line_key; + map_bookmark_menu_key()
    mod.rs                 # + bookmark keyboard step, popup outcomes, popup cleared while a dialog is open
    panel_view.rs          # + the bookmark popup
tests/
  settings.rs  app.rs      # F24 cases
```

Settings file schema addition (every key optional, F6.6; older files load with an empty list):

```toml
[bookmarks]
paths = ['D:\Projects', '\\srv\share\docs', 'C:\']   # F24.7: in list order; default []
```

(The `toml` crate chooses the quoting itself. Literal or basic strings are both fine, as long as
the round trip is exact.)

Key interfaces added or changed (signatures; programmers may add private helpers):

```rust
// settings.rs
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BookmarkSettings { pub paths: Vec<String> }
impl BookmarkSettings {
    /// The first entry that is `same_folder` with `path` (F24.2, F24.5).
    pub fn position(&self, path: &str) -> Option<usize>;
    /// F24.5: appends `path` unless `position(path)` finds it. Returns (index, added).
    pub fn add(&mut self, path: &str) -> (usize, bool);
    /// F24.6: removes `index`. Returns false (and changes nothing) when out of range.
    pub fn remove(&mut self, index: usize) -> bool;
    /// F24.6: swaps `index` with its neighbour above (`up`) or below. Returns the new index,
    /// or None (and changes nothing) at the edge or when out of range.
    pub fn move_entry(&mut self, index: usize, up: bool) -> Option<usize>;
}
#[serde(default)] pub struct Settings { /* ...existing... */ pub bookmarks: BookmarkSettings }

// command.rs additions
pub enum Command { /* ...existing... */
    BookmarkMenu,                                              // F24.1: Ctrl+D, toggles on the active panel
    BookmarkUp, BookmarkDown, BookmarkHome, BookmarkEnd,       // F24.3
    BookmarkJump, BookmarkClose,                               // Enter, Esc
    BookmarkAdd, BookmarkRemove,                               // Insert, Delete
    BookmarkMoveUp, BookmarkMoveDown }                         // Ctrl+Up, Ctrl+Down

// app.rs additions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkMenu {
    pub side: Side,                 // the active panel when it opened
    pub highlighted: usize,         // meaningless while the list is empty
    pub error: Option<String>,      // F24.7 save error line
}
pub struct AppState { /* ...existing... */
    pub bookmark_menu: Option<BookmarkMenu>,                   // F24: Some while the popup is open
}
impl AppState {
    pub fn jump_to_bookmark(&mut self, index: usize);          // F24.4 (Enter, click)
    pub fn close_bookmark_menu(&mut self);                     // F24.3 Esc, F24.8
}
// The list itself lives only in `self.settings.bookmarks.paths`; the popup holds no copy.

// ui/keys.rs
// map_key: CTRL (exactly) + D -> BookmarkMenu, next to Comma/PageUp/PageDown/Backslash.
// map_command_line_key: the same Ctrl+D (F24.1).
pub fn map_bookmark_menu_key(key: egui::Key, mods: egui::Modifiers) -> Option<Command>;
//   NONE: ArrowUp/ArrowDown/Home/End -> BookmarkUp/Down/Home/End, Enter -> BookmarkJump,
//   Escape -> BookmarkClose, Insert -> BookmarkAdd, Delete -> BookmarkRemove.
//   CTRL exactly: ArrowUp -> BookmarkMoveUp, ArrowDown -> BookmarkMoveDown, D -> BookmarkMenu.
//   Everything else -> None (Alt+F1/Alt+F2 included).

// ui/panel_view.rs: PanelChrome gains `bookmark_menu: Option<&'a BookmarkMenu>` and
// `bookmarks: &'a [String]` (both passed only to the popup's own side; elsewhere None and &[]).
// PanelOutput gains `bookmark_choice: Option<usize>` and `bookmark_dismissed: bool`.
```

- **Dispatch (F24).**
  - `BookmarkMenu`: if the popup is open, close it. Otherwise open
    `BookmarkMenu { side: self.active, highlighted, error: None }`, where `highlighted` is
    `settings.bookmarks.position(&self.display_path(&panel.path))`, or 0.
  - The other `Bookmark*` commands are ignored while no popup is open.
  - `BookmarkUp/Down/Home/End` clamp to the list. With an empty list they do nothing.
  - `BookmarkJump`: with a non-empty list, `jump_to_bookmark(highlighted)`.
  - `BookmarkAdd`: `text = self.display_path(&panel(side).path)`;
    `(i, added) = settings.bookmarks.add(&text)`; `highlighted = i`; if `added`, save.
  - `BookmarkRemove`: if `remove(highlighted)` is true, `highlighted = min(highlighted, len - 1)`
    (0 for an empty list), then save.
  - `BookmarkMoveUp/Down`: if `move_entry(highlighted, up)` is `Some(j)`, `highlighted = j`, then
    save.
  - `jump_to_bookmark(i)`: ignored while a dialog is open. Take the popup (it closes). If `i` is
    out of range, stop. `text = paths[i].clone()`. If `same_folder(display_path(panel.path), text)`,
    stop. Otherwise end the Shift sweep, close the search, set `self.active = side`, and call
    `open_typed_path(side, &text)`. On `Err(m)`, `show_error(m)`. `command_line` is not touched.
  - Dispatch order (5.2, 5.8) gains one rule: if the bookmark popup is open and `cmd` is not a
    `Bookmark*` command, close the popup first. The existing drive-menu rule closes the drive menu
    for `BookmarkMenu`, and the new rule closes the popup for `DriveMenu(..)`, so at most one of
    the two is ever open. The keyboard never sends either across (each popup takes every key),
    but direct callers and tests can.
  - `begin_path_edit` (T71) also sets `bookmark_menu = None` (F23.2, F24.8).
- **Saving (F24.7).** A private `save_bookmarks(&mut self)`, called after every change above:
  - `settings_location` is `Some(loc)`: `settings::save_to(&loc.file(), &self.settings)`;
  - `None`: the error is `SettingsError::NoLocation`;
  - `Ok`: `bookmark_menu.error = None`. `Err(e)`:
    `bookmark_menu.error = Some(format!("Bookmarks could not be saved: {e}"))`.
  It saves the whole `self.settings`, synchronously on the UI thread, like the other settings
  saves (a few KB). It never opens a dialog.
- **Settings OK (F24.7).** In `confirm_settings`, step 2 of the 5.2 OK sequence builds `new` from
  the draft and then sets `new.bookmarks = self.settings.bookmarks.clone()`, before step 3 (move)
  or step 4 (save). So the live list is never replaced by the draft's stale copy. Nothing else in
  the sequence changes, and the Settings window never shows bookmarks.
- **A dialog closes the popup (F24.8).** `CommanderApp::frame` sets `state.bookmark_menu = None`
  next to the existing `drive_menu = None`, on every frame where `state.dialog` is `Some`, before
  the panels are drawn. On the frame the popup opens (tracked like `drive_menu_was_open`), call
  `egui::Popup::close_all(ctx)`, so an open drive combo list closes.
- **Keyboard (F24),** changing 5.8 "Keyboard (F20-F22)" and 5.9 "Path field":
  1. Repeat pass: return (unchanged).
  2. A modal dialog is open: Enter/Esc as before (unchanged).
  3. No dialog is open and `state.drive_menu` is `Some`: the drive-menu step (unchanged). Ctrl+D
     is not in `map_drive_menu_key`, so it does nothing there.
  4. **New:** no dialog is open and `state.bookmark_menu` is `Some`. End the Shift sweep. Then walk
     every event exactly as the drive-menu step does, with `map_bookmark_menu_key` in place of
     `map_drive_menu_key`: mapped key presses are dispatched, and every `Key`, `Text`, `Paste`,
     `Cut`, `Copy` and `Ime` event is consumed. Egui focus is not touched (F24.1). The programmer
     may share one helper between the two popups.
  5. The path field has focus (5.9 "Path field"): unchanged. Ctrl+D stays with the field and does
     nothing (F24.1).
  6. The command line has focus: `map_command_line_key` also maps Ctrl+D (dispatch, consume; the
     field keeps its text and focus).
  7. The panels have focus (`handle_panel_keyboard`): Ctrl+D reaches `map_key` through the
     existing "all other cases" step (Ctrl is held, so it is never armed). With a search open,
     `map_search_key` returns `None` (Ctrl held), `map_key` gives `BookmarkMenu`, and the dispatch
     order closes the search.
  8. In steps 6 and 7, if a dispatched command opens the bookmark popup partway through the event
     list, the rest of that frame's events are handled as in step 4, as is already done for the
     drive menu. An Alt key armed earlier in the batch is dropped when either popup is open.
  9. `move_focus(FocusDirection::None)` stays.
- **Bookmark popup (F24.2, T78).** `panel_view::show` draws it, after the table, when
  `chrome.bookmark_menu` is `Some`:
  - Anchor: `list_rect.min`, the top-left corner of the table area (5.6 "Panel table area"). That
    is directly below the path header in combo mode and in buttons mode.
  - `egui::Area::new(egui::Id::new("bookmark_menu_left"))` (or `"bookmark_menu_right"`, the same
    naming as the drive menu's areas) `.order(egui::Order::Foreground).fixed_pos(anchor)`, with
    the content in `egui::Frame::popup(ui.style())`. The frame's outer width is
    `list_rect.width()`.
  - Inside, top to bottom:
    - the list: `set_list_selection(ui.visuals_mut(), palette)` as the first statement of the
      list's own `Ui` (5.7), then one `selectable_label(i == highlighted, text)` per bookmark in a
      `ScrollArea::vertical()`. `text` is `format::elide_path_front(path, fits)` with `fits`
      measured against the label width (5.5). An elided row gets `on_hover_text(path)`. The
      highlighted label calls `scroll_to_me(None)`, but only on the frame the highlight itself
      changed (Finding 20/T106), not on every frame it stays not fully visible - see
      `panel_view::highlight_changed`. With an empty list, the `No bookmarks yet.` label in
      `muted_text` instead;
    - the hint line (F24.2), a wrapped label in `muted_text`;
    - the error line, a wrapped label in `error_text`, only when `error` is `Some`.
    The scroll area's `max_height` is the room from the anchor to the bottom of the main window's
    content rect, minus the height of the hint and error lines, so those always stay visible.
  - Nothing outside the list's `Ui` gets `set_list_selection`, and nothing in the popup is a
    `TextEdit`.
  - A click on a row sets `bookmark_choice = Some(i)`. `clicked_elsewhere()` on the area's
    response sets `bookmark_dismissed = true`, except on the frame the popup opened. A click on
    the hint, the empty-list text or the error line does nothing. `ui/mod.rs` applies these with
    `jump_to_bookmark(i)` and `close_bookmark_menu()`.
- **Spacing invariant (F19.7).** F24 changes no `Style::spacing` field, margin, frame margin,
  panel, column or row size, or window size. The popup is an overlay `Area`, so no rect in the
  main window moves. Its own content uses the default spacing. `Frame::popup` gives it the
  container radius, and its labels use the widget radius.

### 5.11 Additions and rules for the share list (F23.14)

No new crates and no new files. Changed files (everything above stays in place):

```
src/
  net/mod.rs        # + UncTarget, parse_unc_target(), server_of_path(), join_server(),
                    #   ShareList, share_entries(), share_list_error_message(),
                    #   no_shares_message(), NetBackend::list_shares (default body);
                    #   SHARE_MISSING shortened
  net/worker.rs     # + NetJob::Shares
  net/windows.rs    # + share_name_from_remote() (pure); SystemNetBackend::list_shares (mpr FFI)
  app.rs            # + the Server branch of open_typed_path, open_unc(), start_share_list(),
                    #   poll_net's Shares handling, Dialog::Credentials.target,
                    #   credentials_message(&UncTarget), not_a_folder_target_message(),
                    #   share_list_server(), enter_row(), the share-list guards, F21's folder
  ui/dialogs.rs     # passes &target to credentials_message (one call)
tests/
  net.rs  app.rs    # F23.14 cases
```

Key interfaces added or changed (signatures; programmers may add private helpers):

```rust
// net/mod.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UncTarget { Server(String), Path(UncPath) }
/// F23.1 and F23.14: `Server` for `\\srv` and `\\srv\` (F23.1's server rules), `Path` for what
/// `parse_unc` accepts. Err = F23.1's not-supported message.
pub fn parse_unc_target(text: &str) -> Result<UncTarget, String>;
// parse_unc(text) is parse_unc_target(text) with Server(_) mapped to Err(SHARE_MISSING).
// SHARE_MISSING becomes "Type a share name after the server, for example \\srv\share."
/// `Some(server)` when the path's whole text is `\\server`: two backslashes, then one non-empty
/// name with no `\` or `/` that is not `?`, `.` or `..`. This is a share list's path (F23.14).
pub fn server_of_path(path: &Path) -> Option<String>;
/// F23.14's relative text in a share list: `/` counts as `\` on Windows, the text is split on
/// separators, `.` is dropped, and `..` pops and stops at the server. `None` when nothing is
/// left; otherwise `\\server\a\b`.
pub fn join_server(server: &str, text: &str) -> Option<String>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareList {
    pub names: Vec<String>,      // share names as the server reports them, in any order
    pub session: Option<Mount>,  // the owned `\\server\IPC$` connection made with credentials
}
/// `Dir` entries for the shares to show: empty names, names ending in `$` and case-insensitive
/// duplicates (the first one wins) are dropped, then `sort_entries` sorts them. No `Parent` row.
pub fn share_entries(names: &[String]) -> Vec<Entry>;
pub fn share_list_error_message(err: &NetError, server: &str) -> String; // F23.14 "Errors"
pub fn no_shares_message(server: &str) -> String; // `The server "srv" has no shared folders to show.`
pub trait NetBackend: Send + Sync + 'static {
    /* connect and disconnect are unchanged */
    /// F23.14. The default body returns `Err(NetError::Other(<NoNetBackend's disabled text>))`,
    /// so `NoNetBackend` and every existing test fake compile unchanged.
    fn list_shares(&self, server: &str, creds: Option<&Credentials>) -> Result<ShareList, NetError>;
}

// net/worker.rs
pub enum NetJob { /* Open and List are unchanged */
    Shares { server: String, creds: Option<Credentials> },     // F23.14
}
// Shares: `backend.list_shares(..)`. Ok(list): mount = list.session, outcome =
// Ok((PathBuf::from(format!(r"\\{server}")), share_entries(&list.names))).
// Err(e): mount = None, outcome = Err(NetFailure::Net(e)).

// net/windows.rs (pure, built on every OS)
pub fn share_name_from_remote(remote: &str) -> Option<String>; // `\\srv\share` -> "share"; else None

// app.rs
pub enum Dialog { /* ... */
    Credentials { side: Side, target: UncTarget, user: String, password: String, error: Option<String> },
}
pub fn credentials_message(target: &UncTarget) -> String;       // F23.5's text, or F23.14's for Server
pub fn not_a_folder_target_message(shown: &str) -> String;      // F23.14's F5/F6 text
impl AppState {
    pub fn start_share_list(&mut self, side: Side, server: String, creds: Option<Credentials>,
                            landing: Landing);
}
```

`share_list_error_message(err, server)`:
- `Unreachable(r)`: `Cannot reach the server "srv": r` (no `: r` when `r` is empty);
- `CredentialConflict`: F23.8's 1219 text;
- `ToolMissing(t)`: `t`;
- `AccessDenied(r)`, `Other(r)` and `NoShare` (no reason):
  `Cannot list the shares of "\\srv": r` (no `: r` when there is no reason).

Rules:
- **Share-list panels.** A panel shows a share list when `server_of_path(&panel.path)` is
  `Some` *and* `panel.floor` equals `panel.path`. A private `share_list_server(side)` returns
  that server. Both conditions are required, so no local path can count. The share list never
  depends on `mounts.is_network`, which differs per OS for `\\srv`. Every other use of
  `panel.path` (the header, the prompt, `display_path`, the path field, the bookmark Insert)
  works unchanged and shows `\\srv`.
- **Typed text (F23.14 "Opening" and "Working in the share list").** `open_typed_path`:
  - step 2 becomes: if `looks_like_unc(text)`, `parse_unc_target(text)?`:
    - `Path(unc)`: unchanged. This branch moves into a private `open_unc(side, unc)`, which
      Enter also uses;
    - `Server(server)`: `start_share_list(side, server, <session credentials for the server>,
      landing)`, then `Ok(())`. `landing` is `Focus(<share>)` when `share_of(current)` is `Ok`,
      the current path is in a share (`mounts.is_network`), and that share's server equals
      `server` ignoring ASCII case. Otherwise it is `Top`.
  - a new step before step 3: if `share_list_server(side)` is `Some(server)` and the
    (once-unquoted, trimmed) text has no drive prefix (`D:` or `D:\...`), then
    `join_server(server, text)`: `None` returns `Ok(())` and does nothing; `Some(t)` returns
    `open_typed_path(side, &t)` (now UNC text).
- **start_share_list.** Drops the side's pending request. The status is
  `Connecting to \\<server>...`. It starts `NetJob::Shares { server, creds }` with
  `start_read`. `PendingNav` is private: the programmer replaces its `share`/`unc` fields with a
  request kind (`List`, `Open(UncPath)`, `Shares(String)`) plus the server name, which the
  timeout text and `session_credentials` need.
- **poll_net (F23.14).** For a current `Shares` result:
  - `result.mount` (the session) goes into `mounts` first, as for every result, also a stale
    one, so an owned session is always closed at exit;
  - `Ok((path, entries))` with entries: if the request used credentials, store them in
    `session_credentials`. Then `panel.floor = Some(path.clone())` and
    `apply_listing(path, entries, landing)`;
  - `Ok` with no entries: store used credentials as above, then
    `show_error(no_shares_message(server))`. The panel is unchanged;
  - `Err(Net(AccessDenied(reason)))`: open `Dialog::Credentials` with
    `target: UncTarget::Server(server)`. The user name and error line follow 5.9
    "Credentials" (`error` only when credentials were tried). There is no "connected" check, as
    a share list has no partial success;
  - any other `Err`: `show_error(share_list_error_message(..))`;
  - the timeout uses `timeout_message(server)`.
- **Credentials.** `confirm_dialog` on `Credentials` builds `Credentials` as before (moved, not
  cloned), then `Path(unc)` calls `start_open(side, unc, Some(creds), Top)`, and `Server(s)`
  calls `start_share_list(side, s, Some(creds), landing)`. `landing` is
  `share_list_landing(<side's panel path>, &s)` (changed by T94, F23.15 and Q134; it was `Top`).
  `credentials_message(&target)` gives
  F23.5's text for `Path` and
  `The server "\\srv" refused to list its shares. Enter a user name and password for the server "srv".`
  for `Server`.
- **Enter.** A private `enter_row(side)` replaces the direct `navigate_plan(side, plan_enter())`
  in `Command::Enter` (which Ctrl+PageDown also sends) and in `double_click_row`. In a share
  list, with the cursor on a `Dir` entry, it calls
  `open_unc(side, UncPath { share: ShareName { server, share: entry.name }, rest: vec![] })`,
  and an `Err` goes to `show_error`. Otherwise it does what the call sites did before.
- **Guards.** In `dispatch`, while the active panel shows a share list, `ToggleMark`,
  `ToggleMarkAndDown`, `SelectUp`, `SelectDown`, `SelectPageUp`, `SelectPageDown`, `MkDir`,
  `Copy`, `Move`, `Delete`, `View` and `Edit` do nothing. `ctrl_click_row` on a share-list side
  activates the panel (F1.12) but marks nothing. `GoUp` and `GoRoot` already do nothing in a
  share list through `floor`.
  F23.15's share-root step leaves a share list out explicitly (5.14).
- **F5/F6 into a share list.** In `Command::Copy` and `Command::Move`, when `sources` is not
  empty and the inactive panel shows a share list, call
  `show_error(not_a_folder_target_message(&display_path(&inactive.path)))` instead of opening
  `Dialog::Transfer`.
- **Refresh.** `refresh_side` returns `Ok(())` at once for a share-list side, before its
  `is_network` check (F1.16, F2.7).
- **F21's working folder.** In `run_command_line`'s `Run` branch, when the active panel shows a
  share list, the folder passed to `launch::terminal_request` is
  `std::env::var_os("SystemRoot")` as a path, or `C:\Windows` when that is not set.
- **Windows backend (T82).** `SystemNetBackend::list_shares(server, creds)`:
  1. With credentials: `WNetAddConnection2W` with
     `NETRESOURCEW { dwType: RESOURCETYPE_ANY (0), lpRemoteName: "\\server\IPC$" }`, the
     password, the user name as typed, and `CONNECT_TEMPORARY`. `win::add_connection` gains a
     resource-type parameter; the share connect keeps `RESOURCETYPE_DISK`. A non-zero result is
     classified as `connect` does today.
  2. Enumerate:
     - the container is `NETRESOURCEW { dwScope: RESOURCE_GLOBALNET (2), dwType:
       RESOURCETYPE_DISK (1), dwDisplayType: RESOURCEDISPLAYTYPE_SERVER (2), dwUsage:
       RESOURCEUSAGE_CONTAINER (2), lpRemoteName: "\\server" }`, with the other fields null;
     - `WNetOpenEnumW(RESOURCE_GLOBALNET, RESOURCETYPE_DISK, 0, &container, &mut handle)`;
     - loop with a 16 KiB buffer (a `Vec<u64>`, for alignment), `count = 0xFFFF_FFFF` and
       `size` = the buffer's byte length, calling
       `WNetEnumResourceW(handle, &mut count, buffer, &mut size)`:
       - `0` (NO_ERROR): read `count` `NETRESOURCEW` records from the buffer's start. For each
         one, read `lpRemoteName` as NUL-terminated UTF-16, but only when the pointer lies
         inside the buffer, and stop at the buffer's end. Keep `share_name_from_remote(..)`.
         Reset `count` and `size`, and call again;
       - `259` (ERROR_NO_MORE_ITEMS): done;
       - `234` (ERROR_MORE_DATA): grow the buffer to `size` bytes (rounded up to 8) and call
         again;
       - anything else: an error;
     - `WNetCloseEnum(handle)` on every path, through a small guard.
     - The error code of `WNetOpenEnumW` or `WNetEnumResourceW`: `1208` (ERROR_EXTENDED_ERROR)
       is replaced by the provider's code and text from
       `WNetGetLastErrorW(&mut code, text, 256, provider, 256)` (two 256-`u16` buffers). Then
       `classify_windows_error(code)` gives the `NetError`. When it gives `None`, the result is
       `Other(<the provider's text, or the OS text for the code>)`.
  3. If step 2 fails after step 1 connected: `WNetCancelConnection2W("\\server\IPC$", 0,
     FALSE)` before the error is returned. No owned connection is ever left unreported.
  4. Success: `ShareList { names, session }`. `session` is
     `Some(Mount { share: ShareName { server, share: "IPC$" }, local_root: "\\server\IPC$\",
     owned: true })` after step 1, and `None` otherwise. The existing `disconnect` closes it at
     exit.
  - Every string goes through the T72 embedded-NUL check before any OS call. Each `unsafe`
    block has a `// SAFETY:` comment. The record walk is a pure helper over a byte slice and its
    base address, so it can be unit-tested without the network.
- **Test seam.** The test fakes get a `list_shares` that is scripted per server (ignoring case):
  a list of names, a `NetError`, or `AccessDenied` until the expected credentials arrive. With
  credentials it returns `session: Some(Mount { .. "IPC$" .., local_root: "\\server\IPC$\",
  owned: true })`. It records each call (server and credentials) and can block on a channel. The
  share list is synthetic (its path is `\\srv`, with no tempdir), so these tests run on every
  OS.
- **Spacing invariant (F19.7).** No rect changes. A share list is drawn with the ordinary rows,
  and the server variant of the Credentials dialog only has a different text.

### 5.12 Additions and rules for F25 (icons)

New and changed files (everything above stays in place):

```
src/
  icons/
    mod.rs          # (F25) egui-free: IconKey, IconImage, IconProvider, NoIconProvider,
                    #   icon_key(), icon_ext()
    windows.rs      # pure helpers (every OS): shell_query(), bgra_to_rgba(), attribute constants;
                    #   #[cfg(windows)] SystemIconProvider (shell32, user32, gdi32, ole32 FFI)
  lib.rs            # + pub mod icons
  ui/
    icons.rs        # (F25) IconCache: the icon thread, the textures, ICON_SIZE
    mod.rs          # + CommanderApp.icons, set_icon_provider(), icons.poll() every frame
    panel_view.rs   # + PanelChrome.icons, the Name cell's icon slot
  main.rs           # + set_icon_provider(SystemIconProvider) on Windows
```

Key interfaces (signatures; programmers may add private helpers):

```rust
// icons/mod.rs (egui-free)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    Folder,          // every directory row, and F23.14's share rows
    Parent,          // the `[..]` row (on Windows also the folder icon, Q117)
    File(String),    // icon_ext(name): the lowercased extension, "" for none
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage { pub width: u32, pub height: u32, pub rgba: Vec<u8> } // top-down rows, straight alpha
impl IconImage { pub fn is_valid(&self) -> bool; }  // each side 1..=256, rgba.len() == w * h * 4
pub trait IconProvider: Send + 'static {
    /// One lookup, for an icon `px` pixels square (F25.11/T88). Called only on the icon thread,
    /// at most once *at a time* per key - not once ever per `(key, px)` pair: only one size is
    /// cached per key at a time, so moving between two differently-scaled displays re-asks for
    /// each size again every time the scale changes back to it. An in-flight answer discarded by
    /// a display-scale change is asked for again at whichever size is current by then (F25.11).
    fn icon(&mut self, key: &IconKey, px: u32) -> Option<IconImage>;
    /// `false`: icons are off (no slot, no thread). The default is `true`.
    fn shows_icons(&self) -> bool { true }
}
pub struct NoIconProvider;                     // icon: None; shows_icons: false
pub fn icon_ext(file_name: &str) -> String;    // F25.2's rule and examples
pub fn icon_key(entry: &Entry) -> IconKey;     // Parent -> Parent, Dir -> Folder, File -> File(icon_ext)

// icons/windows.rs
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
/// The made-up name and attributes `SHGetFileInfoW` is asked about. It never touches a file:
/// Folder and Parent -> ("folder", DIRECTORY); File("") -> ("file", NORMAL);
/// File(ext) -> ("file.<ext>", NORMAL), or ("file", NORMAL) when ext holds \ / : * ? " < > | or NUL.
pub fn shell_query(key: &IconKey) -> (String, u32);
/// BGRA rows (as `GetDIBits` returns them) -> RGBA. When every alpha byte is 0 (an icon with no
/// alpha channel), alpha comes from `mask`, the AND mask as 32-bit BGRA rows of the same size: a
/// black mask pixel gives 255 (opaque), any other gives 0. With no usable mask, alpha is 255.
pub fn bgra_to_rgba(bgra: &[u8], mask: Option<&[u8]>) -> Vec<u8>;
/// T119/F25 (Finding 28): which of Windows' three fixed icon buckets `shell_flags` asks for -
/// `choose_icon_bucket`'s own result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconBucket { Small, Large, ExtraLarge }
/// T119/F25 (Finding 28; replaces T88's two-bucket `choose_small_icon`): the *smallest* of the
/// three fixed buckets (`small_px`/`large_px`, `GetSystemMetrics(SM_CXSMICON)`/`(SM_CXICON)`;
/// `extra_large_px`, nominally 48 - `SHIL_EXTRALARGE_PX`) that is at least `px`. When none
/// reaches `px` (the leftover case above 48px), the largest usable bucket is picked instead (a
/// mild upscale rather than none of them being tried). A non-positive metric (`GetSystemMetrics`
/// failing is documented to return 0) is treated as unusable; all three unusable falls back to
/// `Small`, the same defensive default `choose_small_icon` used.
pub fn choose_icon_bucket(px: u32, small_px: i32, large_px: i32, extra_large_px: i32) -> IconBucket;
/// Area-averages (box-filters) `src` (`src_w` x `src_h` RGBA8, straight alpha) down - or, for the
/// rare leftover case above the extra-large bucket, up - to exactly `dst_w` x `dst_h`, on the icon
/// thread, before the image ever reaches `egui` (T119/F25, Finding 28). Alpha is a plain weighted
/// average. Colour is averaged in *premultiplied*-alpha space (round 2 of this same fix, Finding
/// 28 follow-up, both reviewers): each source pixel's own colour is scaled by that pixel's own
/// alpha fraction before being weighted and summed, and divided back out by the destination
/// pixel's own blended alpha fraction at the end (0 when that blended alpha is itself 0) - this is
/// what stops a fully-transparent source pixel (R=G=B=0 on every real Windows icon bitmap) from
/// pulling black into a partly-transparent edge pixel's colour, the dark-halo bug straight-alpha
/// averaging had. `src_w == dst_w && src_h == dst_h` is a plain copy, with no averaging at all.
pub fn box_filter_resize(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8>;
#[cfg(windows)]
#[derive(Default)]
pub struct SystemIconProvider { /* com_init_attempted: bool, com_initialized: bool */ }

// ui/icons.rs
pub const ICON_SIZE: f32 = 16.0;
pub struct IconCache { /* enabled,
                          textures: HashMap<IconKey, (u32, Option<egui::TextureHandle>)>, // (px, answer)
                          requested: HashSet<IconKey>, stale: HashSet<IconKey>,
                          Sender<(IconKey, u32)>, Receiver<(IconKey, u32, Option<IconImage>)> */ }
impl IconCache {
    pub fn disabled() -> Self;                                        // icons off, no thread
    pub fn new(provider: Box<dyn IconProvider>, ctx: &egui::Context) -> Self; // disabled() when !shows_icons()
    pub fn shows_icons(&self) -> bool;
    pub fn poll(&mut self, ctx: &egui::Context);                      // every frame, before the panels
    pub fn get(&mut self, key: &IconKey) -> Option<egui::TextureId>;  // never blocks; asks once per key at a time
    pub fn waiting(&self) -> bool;                                    // a request is unanswered (for tests)
}

// ui/mod.rs
pub struct CommanderApp { /* ...existing... */ pub icons: IconCache }  // new(): IconCache::disabled()
impl CommanderApp {
    pub fn set_icon_provider(&mut self, provider: Box<dyn IconProvider>, ctx: &egui::Context);
}

// ui/panel_view.rs
// PanelChrome gains `icons: Option<&'a mut IconCache>`. `None` means no icons; existing tests pass it.
```

Rules:
- **Cache and thread (F25.4, F25.5, F25.11).**
  - `IconCache::new` spawns one thread that owns the provider. It loops on its
    `Receiver<(IconKey, u32)>`. For each `(key, px)` it calls `provider.icon(&key, px)`, keeps the
    image only if `is_valid()`, sends `(key, px, Option<IconImage>)`, and calls
    `ctx.request_repaint()`. The loop ends when the cache, and so its `Sender`, is dropped. The
    provider is then dropped on that thread.
  - `get(key)`: `let px = last_px.unwrap_or_else(|| icon_px(1.0));` (`icon_px(scale)` is
    `(ICON_SIZE * scale).round().max(1.0) as u32`). If `textures[key]`'s own `px` already equals
    this, its texture id (or `None`, when it has no icon) is returned. Otherwise, if
    `requested.insert(key.clone())` is `true` (i.e. no lookup for this key is already
    outstanding), a fresh lookup is sent at the current `px`; either way, whatever is already in
    `textures[key]` - even if it is for a different, now-stale `px` - is still returned this
    frame, so a display-scale change never makes a slot flash blank (ux-review Finding 15's
    "minor" point). A key already outstanding is never asked twice at once.
  - `poll(ctx)`: first, F25.11/T88's display-scale check (below) runs; then takes every result
    with `try_recv`. For each `(key, px, image)`: if `key` is in `stale`, the answer is discarded
    - it is removed from both `stale` and `requested`, and nothing is stored, so the next `get`
      starts a fresh lookup at whatever `px` is current by then. Note what `stale` is, and is not,
      for: `get`'s own `px` tag on `textures[key]` already stops a wrong-size answer from ever
      being treated as valid on its own, so that is not the point. What `stale` actually prevents
      is narrower - the scale oscillating faster than a lookup answers (e.g. B -> A -> B, back to B
      before A's in-flight answer arrives): without it, that late A answer would land after
      `textures[key]` is already current for B again and overwrite it with a wrong one, forcing a
      needless extra fetch to put B back.
    - otherwise, `key` leaves `requested`, and `Some(img)` becomes `ctx.load_texture(format!(
      "icon:{key:?}@{px}"), ColorImage::from_rgba_unmultiplied([w, h], &rgba),
      TextureOptions::LINEAR)`, stored as `textures[key] = (px, Some(handle))`. `None` is stored
      as `(px, None)`. Either way this replaces whatever was in `textures[key]` before, so at most
      one `px` is ever cached per key (no unbounded growth).
  - The map is never cleared outright during a run; a key's entry is only ever replaced by a
    newer answer for that same key (above). If a send fails (the thread is gone), the key stays
    in `requested` forever, and its slot just keeps showing whatever (if anything) it already had.
  - **Display-scale check (F25.11, T88).** The cache remembers the pixel size (`icon_px`) it
    computed the previous time `poll` ran, in a `last_px: Option<u32>` field (`None` before the
    first call). Each `poll`, when enabled: if `ctx.native_pixels_per_point()` is `None`, nothing
    happens at all (deliberately not `pixels_per_point()`, which also moves with egui's own
    un-disabled Ctrl+Plus/Minus/0 zoom and would otherwise re-fetch every icon for no benefit, since
    the OS bitmap size is tied to the native/system DPI, not egui's zoom). Otherwise, `px =
    icon_px(native)`; if `last_px` is `Some(previous)` and `previous != px`, every key still in
    `requested` (i.e. a lookup already in flight, fetched at the old `px`) is also added to
    `stale` - note it stays in `requested` too, so `get` does not start a second, concurrent
    lookup for it in the meantime (this is what stops a hung `Drive` lookup, F26.4, from getting a
    second thread spawned for it on every further scale change). Either way, `last_px` is then set
    to `px`. A disabled cache never runs this.
- **Name cell (F25.1, F25.6).** In `panel_view::show`'s row closure, the Name column's cell
  becomes:
  - if `icons` is `Some(c)` and `c.shows_icons()`:
    - `let side = ICON_SIZE.min(row_height);`
    - `let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());`
    - if `c.get(&icon_key(entry))` is `Some(id)`:
      `ui.painter().image(id, rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);`
      The painted rect's top-left corner is snapped to the pixel grid via
      `GuiRounding::round_to_pixels(ui.pixels_per_point())` before painting, while the unsnapped
      `rect` continues to drive layout and hit-testing.
  - then `cell_label(..)` as today.
  `Sense::hover()` takes no clicks, so the row's `Sense::CLICK` still gets them (F25.6). The
  cell layout's `Align::Center` centres the slot vertically. Nothing else in the row, the header
  or the chrome changes, and no `Style::spacing` field changes.
- **Name column floor (T89/F25.1, UX review finding 16; corrected by T89 fix round 2,
  ux-reviewer MAJOR/CHANGES_REQUESTED; simplified by T89 fix round 3, code reviewer
  MINOR/CHANGES_REQUESTED).** `panel_view::show` computes `icon_slot_w =
  ICON_SIZE.min(row_height) +
  item_spacing.x` (the same slot-plus-gap width the Name cell above allocates) and `shows_icons =
  icons.as_ref().is_some_and(|c| c.shows_icons())`, then `name_min_width(shows_icons, icon_slot_w)`
  returns the plain `NAME_MIN_WIDTH` (40) when `shows_icons` is `false`, or `NAME_MIN_WIDTH +
  icon_slot_w` when it is `true`. Before T89, both `Column::remainder().at_least(..)` for the Name
  column itself and `shrink_date_width`'s own budget (T58/F1.6) used the bare `NAME_MIN_WIDTH`
  regardless of icons - so with icons on, the icon slot alone ate most of that 40px floor, leaving
  almost no room for the name text next to it at a narrow window width (UX review finding 16). The
  first T89 fix fed `name_min_width`'s result into both call sites instead, in place of that bare
  constant - which fixed finding 16, but, because `name_min_width`'s result also became
  `Column::remainder().at_least(..)`'s *actual* argument (a hard floor), it widened the width below
  which the table overflows the panel by the slot's own width whenever icons are shown, which,
  since `SystemIconProvider` is installed unconditionally (see "Wiring" below), is always true on
  a real build - the ux-reviewer's MAJOR/CHANGES_REQUESTED regression.
  - **Fix round 2.** `shrink_date_width`'s own budget still gets `name_min_width`'s full result
    (`name_min_w`) unchanged - Date still starts shrinking as soon as Name-at-its-icon-slot-floor
    needs the room. `Column::remainder().at_least(..)`'s actual argument, however, no longer uses
    `name_min_w` directly - see fix round 3 below for the floor this settled on.
  - **Fix round 3 (simplification).** Fix round 2 originally passed a separate, softened floor
    (a dedicated function, since removed) into `Column::remainder().at_least(..)`, computed from
    `name_min_w`, `date_w` and the other column widths. The code reviewer proved algebraically and
    by mutation that this softened floor is, in every regime, mathematically identical to what
    `Column::remainder()` already produces on its own when given a plain `.at_least(NAME_MIN_WIDTH)`
    floor instead: `Column::remainder()`'s own arithmetic (`available_for_columns - ext_w - size_w
    - date_w`, computed before `at_least` is even applied) already equals `name_min_w` exactly
    while Date still has room to shrink (by construction of `shrink_date_width`'s own budget math),
    and once Date is already at its own `min_date_w` floor and the panel is still too narrow, that
    same remainder arithmetic - floored at plain `NAME_MIN_WIDTH`, not `name_min_w` - already gives
    the icon slot's width back to Name with no separate mechanism needed. So `Column::remainder().
    at_least(..)`'s argument is simply the plain `NAME_MIN_WIDTH` constant, unconditionally,
    regardless of icons; only `shrink_date_width`'s own budget uses the icons-on-aware
    `name_min_w`. The table only ends up wider than the panel once Name is at that plain floor, the
    same width this always happened at with icons off - unchanged from fix round 2's own behaviour,
    just without the extra function.
- **Wiring (F25.7, F25.9).**
  - `CommanderApp::new` sets `icons = IconCache::disabled()`, so every test and every non-Windows
    build has icons off.
  - `set_icon_provider` replaces `icons` with `IconCache::new(provider, ctx)`. The old textures
    and thread are dropped.
  - `frame` calls `self.icons.poll(&ctx)` once per frame, before the panels, and passes
    `Some(&mut self.icons)` to both `panel_view::show` calls, one after the other.
  - `main.rs`, in the creation closure, after `CommanderApp::new(state)`:
    `#[cfg(windows)] app.set_icon_provider(Box::new(SystemIconProvider::default()), &cc.egui_ctx);`.
    Nothing is installed on other platforms (F25.7).
  - **Extension point (F25.9).** A later icon-source setting would add a settings value, for
    example `[panels] icon_source = "system" | "bundled"`. `main.rs` would read it to pick the
    provider, and `ui/mod.rs` would call `set_icon_provider` again when Settings OK changes it.
    A bundled set is another `IconProvider` that maps each `IconKey` to an embedded image (for
    example `Parent` to an up arrow). `IconKey` is the vocabulary every source maps. The cache
    and the panels do not change.
- **Windows provider (T85, F25.11/T88, T119/F25 Finding 28).** `SystemIconProvider::icon(key, px)`
  runs on the icon thread:
  1. On the first call only: `CoInitializeEx(null, COINIT_APARTMENTTHREADED (0x2) |
     COINIT_DISABLE_OLE1DDE (0x4))`. `S_OK` (0) or `S_FALSE` (1): remember to call
     `CoUninitialize` in `Drop`, which runs on the same thread when the cache's loop ends.
     `RPC_E_CHANGED_MODE` (`0x8001_0106`): go on without it.
  2. `(name, attrs) = shell_query(key)`, as a NUL-terminated wide string.
  2.5. **T119/F25 (Finding 28), replaces T88's two-bucket `choose_small_icon`:**
     `small_px = GetSystemMetrics(SM_CXSMICON (49))`, `large_px = GetSystemMetrics(SM_CXICON
     (11))`, `bucket = choose_icon_bucket(px, small_px, large_px, SHIL_EXTRALARGE_PX (48))` -
     the *smallest* of Windows' three fixed buckets that is at least `px` (falling back to the
     largest usable bucket when none reaches it, above 48px, or to `Small` when every metric is
     non-positive).
  3. `bucket` is `Small` or `Large`: `SHGetFileInfoW(name, attrs, &mut info,
     size_of::<SHFILEINFOW>() as u32, shell_flags(key, bucket))` - a zero result or a null
     `hIcon` gives `None`. `bucket` is `ExtraLarge`: `SHGetFileInfoW(.., shell_flags(key,
     ExtraLarge))`, which ORs in `SHGFI_SYSICONINDEX (0x4000)` instead of `SHGFI_ICON` and fills
     in only `info.iIcon` (the system image-list index), not `hIcon`; then
     `SHGetImageList(SHIL_EXTRALARGE (0x2), &IID_IImageList, &mut image_list)` gets the shell's
     own shared extra-large image list, and `ImageList_GetIcon(image_list, info.iIcon,
     ILD_TRANSPARENT (0x1))` copies out a real `hIcon` the caller owns. A failure anywhere in
     that `ExtraLarge` path (including a null `image_list`/`hIcon`) falls back to step 3's own
     `Large` fetch instead of losing the icon outright - invisible to the user beyond the icon
     coming out softer than it could, since nothing logs or otherwise surfaces that fallback.
  4. `GetIconInfo(hIcon, &mut ii)`. On failure, or when `ii.hbmColor` is null (a monochrome
     icon), the result is `None`.
  5. `GetObjectW(ii.hbmColor, size_of::<BITMAP>() as i32, &mut bm)`. `w = bm.bmWidth` and
     `h = bm.bmHeight.abs()`. Outside 1..=256 gives `None`. This is the bucket's own *real*
     bitmap size, measured rather than trusted to any nominal constant (including the
     extra-large bucket's own nominal 48px, which Microsoft's own docs call customizable by the
     user).
  6. `hdc = GetDC(null)`. The `BITMAPINFO` is the header
     `{ biSize: 40, biWidth: w, biHeight: -h (top-down), biPlanes: 1, biBitCount: 32,
     biCompression: BI_RGB (0) }` followed by a 256-entry `u32` colour table that is never read.
     The table is there so `GetDIBits` cannot write past the struct.
     `GetDIBits(hdc, ii.hbmColor, 0, h, color.as_mut_ptr(), &mut bmi, DIB_RGB_COLORS (0))` into
     `w * h * 4` bytes must return `h`, or the result is `None`. The same call reads
     `ii.hbmMask` into a second buffer; if that fails, the mask is `None`.
  7. **T119/F25 (Finding 28):** `IconImage { width: px, height: px, rgba: box_filter_resize(
     &bgra_to_rgba(&color, mask), w, h, px, px) }` - the fetched bitmap's own `w`/`h` (step 5) is
     box-filtered down (or, rarely, up) to exactly `px` x `px`, so the final `IconImage` always
     matches the requested pixel size exactly, whichever bucket actually answered, and `egui`
     never stretches or shrinks it itself.
  8. On every path, everything obtained is freed: `ReleaseDC(null, hdc)`,
     `DeleteObject(hbmColor)`, `DeleteObject(hbmMask)` and `DestroyIcon(hIcon)`. A small guard
     struct does it in `Drop`.
  - FFI types, declared locally with `#[repr(C)]`:
    - `SHFILEINFOW { hIcon: *mut c_void, iIcon: i32, dwAttributes: u32, szDisplayName:
      [u16; 260], szTypeName: [u16; 80] }`;
    - `ICONINFO { fIcon: i32, xHotspot: u32, yHotspot: u32, hbmMask: *mut c_void, hbmColor:
      *mut c_void }`;
    - `BITMAP { bmType: i32, bmWidth: i32, bmHeight: i32, bmWidthBytes: i32, bmPlanes: u16,
      bmBitsPixel: u16, bmBits: *mut c_void }`;
    - `BITMAPINFOHEADER`, the 11 standard fields (40 bytes);
    - **T119/F25 (Finding 28):** `GUID { data1: u32, data2: u16, data3: u16, data4: [u8; 8] }`,
      used only to pass `IID_IImageList` to `SHGetImageList`.
  - Functions: `shell32`: `SHGetFileInfoW`, **`SHGetImageList` (T119/F25, Finding 28)**.
    `user32`: `GetIconInfo`, `DestroyIcon`, `GetDC`, `ReleaseDC`, `GetSystemMetrics`. `gdi32`:
    `GetObjectW`, `GetDIBits`, `DeleteObject`. `ole32`: `CoInitializeEx`, `CoUninitialize`.
    **`comctl32`: `ImageList_GetIcon` (T119/F25, Finding 28)** - a plain exported function, not
    a COM method, so `SHGetImageList`'s returned `IImageList*` is used directly as an
    `HIMAGELIST`, with no vtable call anywhere in this path; the normal COM reference that
    out-parameter formally hands back is deliberately never released (one leaked refcount per
    lookup, on the shell's own process-lifetime image list - a vtable call judged not worth
    making just to avoid that, not something Microsoft's own docs say is unnecessary). Each
    `unsafe` block has a `// SAFETY:` comment.
  - The icon is always exactly `px` x `px` (step 7), regardless of which bucket answered:
    `choose_icon_bucket` (step 2.5) picks the smallest of Windows' three fixed buckets - small or
    large icon, or the extra-large system image list - that is at least `px`, and
    `box_filter_resize` resizes whatever bitmap that bucket actually gave back to exactly that
    size. This is sharp for every scale pairing up to the extra-large bucket's own nominal 48px,
    not just the roughly-1.75x-apart pairings T88's own two-bucket nearest choice fixed by itself
    (see Q121).
- **Test seam.** No test constructs `SystemIconProvider` or calls its FFI (F25.7). The pure
  helpers (including `choose_icon_bucket` and `box_filter_resize`, T119/F25) are tested on every
  OS. UI tests use a fake provider
  that is `Send`, returns scripted images regardless of `px`, records its calls (by key only) in
  an `Arc<Mutex<Vec<IconKey>>>`, and can block on a channel. They run frames until
  `!icons.waiting()`, with a deadline, and never sleep a fixed time. `native_pixels_per_point()`
  is set for a test pass via `raw_input.viewports.insert(ViewportId::ROOT, ViewportInfo {
  native_pixels_per_point, ..Default::default() })` (the same pattern `ui/mod.rs`'s own
  `frame_with_viewport_info` helper uses), not `ctx.set_pixels_per_point()` (which moves
  `pixels_per_point()` instead, exercising the "must not retrigger" case, not the "must
  retrigger" one). F25.11/T88's own tests additionally cover: the old texture going on being
  served (no blank gap) while a fresh lookup after a scale change is still pending; a stale
  in-flight answer (held up with `FakeIconProvider::blocking`, released only after the scale has
  already changed) being discarded rather than stored, and the key still ending up answered by a
  second, fresh lookup; a hung `Drive` lookup never getting a second thread spawned for the same
  key across several further scale changes; and `pixels_per_point()` changing alone (egui's own
  zoom) never retriggering anything.
- **Spacing invariant (F19.7).** F25 changes no `Style::spacing` field, margin, panel, column,
  row or window size. The slot is allocated inside the Name cell only. With icons off, the Name
  cell is built exactly as before.

### 5.13 Additions and rules for F26 (drive icons)

Changed files (everything above stays in place; no new file):

```
src/
  icons/
    mod.rs          # + IconKey::Drive, drive_icon_key(), IconProviderFactory
    windows.rs      # + is_drive_root(), shell_flags(), pub SHGFI_* constants; shell_query's Drive
                    #   arm; lookup_icon refuses a bad Drive key and uses shell_flags
  ui/
    icons.rs        # + IconCache::set_drive_provider(), shows_drive_icons(), retain_drives();
                    #   one thread per drive lookup; test_support: FakeDriveFactory
    mod.rs          # + CommanderApp::set_drive_icon_provider(), drives_seen + retain_drives
    panel_view.rs   # + drive_entry(), drive_slot_side(), paint_icon(); buttons row, combo (closed
                    #   and list) and drive menu use them; the combo's fresh list calls retain_drives
  main.rs           # + set_drive_icon_provider(SystemIconProvider factory) on Windows
```

Key interfaces (signatures; programmers may add private helpers):

```rust
// icons/mod.rs
pub enum IconKey {
    Folder, Parent, File(String),      // unchanged (F25)
    Drive(String),                     // F26: a drive root, always "X:\\" with X in 'A'..='Z'
}
/// Builds a fresh provider. Drive lookups call it once per lookup, on that lookup's own thread.
pub type IconProviderFactory = std::sync::Arc<dyn Fn() -> Box<dyn IconProvider> + Send + Sync>;
/// F26.3: Some(Drive("C:\\")) for `C:\`, `c:\`, `C:` and `c:/`; None for anything else
/// (a UNC root, a relative path, a longer path, a non-ASCII letter, non-UTF-8 text).
pub fn drive_icon_key(root: &Path) -> Option<IconKey>;

// icons/windows.rs (pure, every OS)
pub const SHGFI_ICON: u32 = 0x100;               // moved out of the private `win` module
pub const SHGFI_SMALLICON: u32 = 0x1;
pub const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;
/// Exactly three chars: an ASCII letter A-Z (either case), ':' and '\\'.
pub fn is_drive_root(text: &str) -> bool;
/// shell_query gains: Drive(root) -> (root.clone(), 0). The attributes are ignored without
/// SHGFI_USEFILEATTRIBUTES. Folder, Parent and File are unchanged.
/// `use_small` (F25.11/T88's `choose_small_icon`) picks which of Windows' two fixed icon sizes to
/// ask for: Drive(_) -> SHGFI_ICON | (SHGFI_SMALLICON if use_small) (the real root is looked at,
/// F26.2); every other key additionally ORs in SHGFI_USEFILEATTRIBUTES (F25, unchanged).
pub fn shell_flags(key: &IconKey, use_small: bool) -> u32;

// ui/icons.rs
impl IconCache {
    /// F26.9: turns drive icons on for an enabled cache. No-op on a disabled cache. Calls
    /// `make()` once on the calling thread to read `shows_icons()`, and drops that provider
    /// without asking it anything; `false` leaves drive icons off.
    pub fn set_drive_provider(&mut self, make: IconProviderFactory);
    pub fn shows_drive_icons(&self) -> bool;          // enabled && a drive provider is set
    /// F26.5: forget the *answered* Drive keys whose drive is not in `drives`. Other keys and
    /// pending keys are untouched.
    pub fn retain_drives(&mut self, drives: &[PathBuf]);
}

// ui/mod.rs
impl CommanderApp {
    /// F26.9: self.icons.set_drive_provider(make). Call it after set_icon_provider, which
    /// replaces the whole cache (and so drops a drive provider set before it).
    pub fn set_drive_icon_provider(&mut self, make: IconProviderFactory);
}

// ui/panel_view.rs (private)
fn drive_slot_side(ui: &Ui) -> f32;
// ICON_SIZE.min(ui.spacing().interact_size.y - 2.0 * ui.spacing().button_padding.y)
// (not text_style_height: that is narrower than the button's own inner height at the
// defaults, 14.97 vs 16, which blurs the icon - fixed during T92's UX review)
fn paint_icon(ui: &Ui, id: egui::TextureId, rect: egui::Rect);   // F25's snap-and-paint, factored out
fn drive_entry(ui: &mut Ui, selected: bool, drive: Option<&Path>, text: String,
               icons: Option<&mut IconCache>) -> egui::Response;
// path_header_shown and drive_menu_popup each gain a last parameter `icons: Option<&mut IconCache>`.
// `show` passes `icons.as_deref_mut()` to both, before the table uses `icons`. The test-only
// `path_header` wrapper passes None. PanelChrome does not change.
```

Rules:
- **Cache (F26.4, F26.5, F26.6).** `IconCache` keeps one result channel for both kinds of key:
  - new private fields: the `egui::Context` given to `new` (a clone), a clone of the result
    `Sender`, and `drive_make: Option<IconProviderFactory>`. `disabled()` has none of them;
  - file keys (`Folder`, `Parent`, `File`) go to the existing single thread, exactly as in 5.12.
    Drive keys never go there;
  - `get(Drive(k))`:
    - drive icons off: `None`, and nothing is asked;
    - answered at the current `px`: as 5.12;
    - otherwise, if `requested.insert(key)` is true, spawn one thread
      (`std::thread::Builder::new().name("drive-icon".into())`). The thread runs
      `let mut p = make(); let img = p.icon(&key, px).filter(IconImage::is_valid);`, then
      `drop(p)` (so COM is uninitialised on that thread), sends `(key, px, img)` on the result
      channel and calls `ctx.request_repaint()`. A failed spawn or send leaves the key in
      `requested`, so its slot stays empty (5.12's rule). Either way, whatever is already in
      `textures[key]` - even a different, now-stale `px` - is still returned this frame (5.12's
      no-blank-flash rule);
  - `poll` is unchanged and handles both kinds;
  - `retain_drives(drives)`: build the set of `drive_icon_key(d)` for `d` in `drives`. Remove from
    `textures` every `Drive` key not in the set, which drops its texture. `requested` is not
    touched (F26.5). With the same list it removes nothing;
  - bound on threads: one pending lookup per drive key, at most 26. A thread that never returns
    keeps its key pending, so that key is never asked again and no second thread is started for
    it - **this still holds across a display-scale change (F25.11/T88): a scale change marks a
    pending drive key `stale`, so its eventual (discarded) answer frees it for a fresh lookup once
    it arrives, but does not itself start one, and `get` does not either while the key is still in
    `requested`.** A thread that never returns at all therefore still never gets a second one
    spawned for it, no matter how many times the scale changes meanwhile. Drive threads are not
    joined. At exit the process ends with them still blocked. Nothing waits for them, so exit is
    not delayed (F26.4).
- **Retain triggers (F26.5).** A drive list counts as "freshly read" in exactly two places:
  1. `path_header_shown`'s combo branch, right after `let fresh = list_drives();` (the frame the
     list opens): `if let Some(c) = icons.as_deref_mut() { c.retain_drives(&fresh) }`;
  2. `CommanderApp::frame`, right after `self.icons.poll(&ctx)`: when
     `self.state.drives != self.drives_seen` (a new private `Vec<PathBuf>` field, empty in
     `new`), call `self.icons.retain_drives(&self.state.drives)` and then
     `self.drives_seen = self.state.drives.clone()`. Every `refresh_drives` path is covered by
     this: buttons mode at start and on focus regain, the drive menu opening, and a failed
     `select_drive`. A refresh after the panels were drawn is picked up on the next frame. In
     combo mode `state.drives` changes only when a drive menu opens, so a stale list there never
     triggers anything.
- **Drive entries (F26.1, F26.7, F26.8).** `drive_entry(ui, selected, drive, text, icons)`:
  - when `icons` is `None` or `!shows_drive_icons()`: `ui.selectable_label(selected, text)`,
    exactly today's call;
  - otherwise:
    ```rust
    let side = drive_slot_side(ui);
    let slot = egui::Id::new("drive_icon_slot"); // only needs to be unique within one button
    let out = egui::Button::selectable(selected, (egui::Atom::custom(slot, egui::Vec2::splat(side)), text))
        .atom_ui(ui);
    if let (Some(rect), Some(key)) = (out.rect(slot), drive.and_then(drive_icon_key)) {
        if let Some(id) = cache.get(&key) { paint_icon(ui, id, rect); }
    }
    out.response
    ```
    `selectable_label` is `Button::selectable(..).ui(ui)` in 0.36.2, so this is the same widget
    with the same style reads. T47's `selection.stroke` override on the buttons row and T54's
    `set_list_selection` in the combo list and the drive menu still apply, unchanged, and the
    radius is still the control radius (F19.5). The slot is reserved whether or not the icon has
    arrived, so nothing moves when it arrives;
  - `paint_icon(ui, id, rect)` is the code the Name cell already has: snap `rect.min` with
    `GuiRounding::round_to_pixels(ui.pixels_per_point())`, keep the size, and call
    `ui.painter().image(id, snapped, uv (0,0)-(1,1), Color32::WHITE)`. The Name cell calls it
    too, so there is one copy. This refactor changes nothing in the Name cell's behaviour;
  - callers: `drive_buttons_row` (gets an `icons` parameter), the combo's `show_ui` loop, and
    `drive_menu_popup`'s loop each replace `ui.selectable_label(is_selected, text)` with
    `drive_entry(ui, is_selected, Some(&drive), text, icons.as_deref_mut())`. The click and
    selection logic around them does not change.
- **Closed combo (F26.1, F26.8).** In `path_header_shown`'s combo branch, when drive icons are on:
  - `let side = drive_slot_side(ui);` and `let gap = ui.spacing().icon_spacing;`;
  - the label text (`\\`, `C:` or `?`, as today) is passed as a layout job:
    ```rust
    let mut job = egui::text::LayoutJob::default();
    job.append(&label, side + gap,
               egui::TextFormat::simple(egui::TextStyle::Button.resolve(ui.style()), egui::Color32::PLACEHOLDER));
    ComboBox::from_id_salt(..).selected_text(job)
    ```
    `PLACEHOLDER` makes the combo paint the text in its own state colour, exactly as with plain
    text, and the accessible text value is still the label;
  - after `show_ui` returns (the closure's borrow of `icons` has ended):
    ```rust
    let r = response.response.rect;
    let pad = ui.spacing().button_padding;
    let slot = egui::Rect::from_min_size(egui::pos2(r.left() + pad.x, r.center().y - side / 2.0), egui::Vec2::splat(side));
    ```
    Paint `paint_icon(ui, id, slot)` when the key (`None` in a share, otherwise
    `current_drive.and_then(drive_icon_key)`) has a texture. The painter is the `horizontal`
    `Ui`'s own, so the combo's list (an `Order::Foreground` popup) and dialogs still cover it;
  - the slot needs no `Sense`. The combo button's own click covers its whole rect, so a click on
    the icon opens the list (F26.7);
  - why the rect does not change: the button width is `max(text + 18, 92)` (2.26). The text is
    now `side + gap + label` wide, at most about 40 points at the defaults, so the minimum (92)
    still wins. The height is the text row height, which `leading_space` does not change. T92's
    test asserts the equality, so a future font change that broke it would fail there;
  - with drive icons off, the combo is built exactly as today (plain `String` text, no painting).
- **Windows provider (F26.2, T93).** `win::lookup_icon(key, px)`:
  1. **New:** for `IconKey::Drive(root)`, if `!is_drive_root(root)`, return `None` before any OS
     call. A drive key can never name a folder, a file or a UNC path.
  2. Step 3 of 5.12 passes `shell_flags(key, use_small)` instead of the fixed flags, with
     `use_small` from `choose_small_icon(px, ..)` as in 5.12's own step 2.5. For a drive this is
     `SHGFI_ICON | (SHGFI_SMALLICON if use_small)` with attributes 0: the shell resolves the real
     root and asks the drive for its icon. That can read the medium, `autorun.inf` or the
     network. That is why it only ever runs on a drive thread (F26.4). The `// SAFETY:` comment is
     updated: the pointer rules are unchanged, and the call may now touch the drive.
  3. Every other step (COM on first use, `GetIconInfo`, `GetObjectW`, `GetDIBits`, the
     `HandleGuard`) is unchanged. Each drive thread builds its own `SystemIconProvider`, so COM
     is initialised and uninitialised on that thread (5.12 step 1).
  - `main.rs`, after `set_icon_provider(..)`, in the same `#[cfg(windows)]` block:
    ```rust
    app.set_drive_icon_provider(std::sync::Arc::new(|| {
        Box::new(commander::icons::windows::SystemIconProvider::default()) as Box<dyn commander::icons::IconProvider>
    }));
    ```
- **Test seam.** No test builds `SystemIconProvider` or touches a real drive (F26.9):
  - the pure helpers (`drive_icon_key`, `is_drive_root`, `shell_query`'s new arm, `shell_flags`)
    are unit-tested on every OS;
  - **new fixture**, `ui/icons.rs` `test_support::FakeDriveFactory`:
    - it returns an `IconProviderFactory` whose every call builds a `FakeIconProvider` that
      shares one image map and one call log (`Arc<Mutex<Vec<IconKey>>>`);
    - it counts factory calls (`Arc<AtomicUsize>`);
    - it can block the lookups of one chosen key on a shared gate (`Arc<(Mutex<bool>,
      Condvar)>`) until the test opens it. Other keys never wait;
    - `FakeIconProvider` gains a constructor that takes an existing call log, so the factory can
      share one log;
  - UI tests use `CommanderApp::set_icon_provider(F25 fake)` and then
    `set_drive_icon_provider(fake factory)`, with a fake `list_drives_fn` for `state.drives`.
    They run frames until `!icons.waiting()`, with a deadline, and never sleep a fixed time (5.12);
  - the combo's own list comes from the real `list_drives`. So tests of the open combo list
    assert only on entries for drives that the real list contains (`C:\` at least, which the
    tempdir is on, as T38's tests already assume). Tests of the buttons row and the drive menu use
    the fake list.
- **Spacing invariant (F19.7, Q123).** F26 changes no `Style::spacing` field, margin, panel,
  column, row or window size. With drive icons off, every drive widget is built by exactly
  today's code. With them on, the only rect that changes is each drive button's width (and, in
  buttons mode, the overlay drive menu's width). That is the deliberate exception recorded in
  F26.8 and Q123.

### 5.14 Additions and rules for going up from a share root (F23.15)

There are no new crates, files, modules or public interfaces. Only `src/app.rs` changes, plus
tests in `tests/app.rs`. These stay unchanged on purpose:
- `panel.rs`: `plan_up` still gives `None` at `floor`, so `tests/panel.rs` does not change;
- `command.rs`;
- `ui/keys.rs`: Backspace, Ctrl+PageUp and the command line's Ctrl+PageUp already give
  `Command::GoUp`, and Ctrl+\ gives `GoRoot`;
- every other `src/ui/**` file, and `net/**`.

```
src/
  app.rs        # + open_server(), share_root_server() (private); the GoUp arm; the landing of
                #   confirm_dialog's Server retry
tests/
  app.rs        # F23.15 cases; two existing tests change (T94)
```

Private helpers (signatures; programmers may add more private helpers):

```rust
impl AppState {
    /// F23.14 "Opening" for a server name that is already parsed. The landing is
    /// `share_list_landing(<side's panel path>, &server)`. The credentials are this session's
    /// for the server, if any. Then it calls `start_share_list`. `open_typed_path`'s `Server`
    /// branch becomes exactly this call, followed by `Ok(())`.
    fn open_server(&mut self, side: Side, server: String);
    /// F23.15: the server of the share whose root `side`'s panel shows. `Some` only when
    /// `panel.floor == Some(panel.path)`, `share_list_server(side)` is `None`, and
    /// `share_of(&panel.path)` is `Ok` (it returns that share's `server`). `None` in a share list,
    /// in a folder inside a share, and in every local folder.
    fn share_root_server(&self, side: Side) -> Option<String>;
}
```

Rules:
- **GoUp.** `dispatch`'s `Command::GoUp` arm has three steps:
  1. if `plan_up()` is `Some(plan)`, call `navigate_plan(side, Some(plan))`, exactly as today;
  2. otherwise, if `share_root_server(side)` is `Some(server)`, call `open_server(side, server)`;
  3. otherwise do nothing (a drive root, a share list).
  `plan_up` is asked first, so Backspace in a local folder and inside a share is unchanged. The
  top-of-`dispatch` rules run before the arm, as for every command: the dialog guard, the end of
  a Shift sweep, closing a quick search, and closing the drive menu and the bookmark popup.
- **One code path.** Step 2 must reach the share list only through `open_server`, then
  `start_share_list`, then `NetJob::Shares`, then `poll_net`'s existing `Shares` handling. That
  path gives F23.15 everything it needs: the status line, replacing a pending request, the
  timeout, the Credentials dialog, the error texts, the owned `IPC$` session mount and the stored
  session credentials. So:
  - do not build a second listing path;
  - do not format `\\server` text and parse it again;
  - do not go through `run_command_line`, which would clear the command line (F11.3), and do not
    touch `path_edit`.
- **Server name.** It is `share_of(&panel.path)?.server`. That is the open mount's
  `ShareName.server`, as the share was first typed. On Windows' real backend it is the server in
  the UNC path text. The share list's path is `\\<that server>`, so the header shows it in that
  letter case.
- **Landing.** `share_list_landing(&panel.path, &server)`. At a root of a share on that server
  it is always `Focus(<share>)`. When the share is not listed (a `$` share),
  `apply_listing`'s `focus_name_ignore_case` leaves the cursor on row 0.
- **Credentials retry (Q134).** `confirm_dialog`'s `UncTarget::Server(s)` arm passes
  `self.share_list_landing(&<side's panel path>, &s)` instead of `Landing::Top`. The panel has
  not moved while the modal dialog was open, because results wait (F23.9). So this is the same
  landing as the first attempt's. From a local folder, or from a share of another server, it is
  still `Top`, so every T80 and T81 test stays as it is.
- **Unchanged.** These do not change: `GoRoot`, `PanelState::plan_up` and `plan_root`,
  `has_parent_row` (no `[..]` at a share root), `open_typed_path`'s `floor` clamp for `cd ..`,
  `share_list_server`, the share-list guards, `refresh_side`, the F5/F6 target error and F21's
  working folder.
- **Spacing invariant (F19.7).** Nothing is drawn differently. No `src/ui/**` file changes, so
  T94 needs no ux-reviewer approval.
- **Test seam.** The `tests/app.rs` fake (`FakeNet`, `net_rig`) does not change:
  - a share that is "open without session credentials" (`\\locked\Music`, a share of `nosrv`, a
    share of `empty`, `\\srv\C$`) is added to `state.mounts` directly with `owned: false`, as
    `mount_share` does. Each one gets **its own** tempdir. `Mounts::containing` cannot tell two
    mounts with the same `local_root` apart, so never reuse `share_root(&net)` for them. Then
    `navigate(Side::Left, <root>, Landing::Top)` and `await_result` put the panel there. The
    fake's `connect` is never called for these shares;
  - the blocked case uses `net_rig(Some(gate_rx), ..)` with `mount_share` and `navigate`. The
    `navigate` starts a `List` job, which the gate does not block, so only `list_shares` waits on
    the gate;
  - the timeout uses the existing pattern (`net_timeout` set to a few milliseconds);
  - results are awaited with `await_result`, which counts every worker result. So each
    Backspace that starts a list adds one to the count.

### 5.15 Additions and rules for F27 (no row hover highlight)

There are no new crates, files, modules or public interfaces. Only `src/ui/panel_view.rs`
changes: one call, some comments, and tests.

```
src/
  ui/panel_view.rs   # row.set_hovered(false) on every table row; comments; two tests change (T95)
```

Rules:
- **The switch.** In `show`'s `body.rows` closure, call `row.set_hovered(false)` right after
  `row.set_selected(is_cursor_row)` and before the first `row.col`. That turns off exactly
  `egui_extras`' hover fill (2.28) and nothing else:
  - keep `.sense(egui::Sense::CLICK)` on the `TableBuilder`. `row.response()` gives the click,
    double-click and Ctrl+click;
  - keep `set_selected`, `cell_label` and `.striped(true)` as they are;
  - do not hide the tint by changing `widgets.hovered` in any `Visuals` or `Style` (for example
    a transparent fill). That would reach other widgets (the T47/T48 lesson, 5.5), and it would
    still paint a shape.
- **The T48 restore stays.** The restore of `widgets` and `extreme_bg_color` on
  `body.ui_mut()` (5.5) is no longer needed for the hover tint. It stays as a guard, so the
  scroll bar's overrides never reach the rows through any other field. Update its comment to say
  so. The scroll bar's own colours, its hover colour included, do not change (F27.4).
- **Comments.** Update the `panel_view.rs` comments that say a row hover tint is painted: the
  table-clip comment, the `base_widgets` comment and the corner-mask comment.
- **Spacing invariant (F19.7).** Only a fill disappears. No layout code changes.
- **Test seam.** Headless `egui::Context` frames, as the existing hover tests use:
  - turn `selectable_labels` off (`ctx.all_styles_mut(|s| s.interaction.selectable_labels =
    false)`). Otherwise a cell's label wins the hit test, the row never counts as hovered, and a
    "no tint" test would pass for the wrong reason;
  - hover takes two passes. Pass 1 moves the pointer (`Event::PointerMoved`). Pass 2, with no
    new pointer event, is the pass in which `egui_extras` would paint the tint;
  - prove that the pointer is over the row's own click region: a click at the same point reports
    `PanelClick::Cursor(<that row>)`;
  - compare the fills in the row's band (its y range), leaving out the scroll bar's x range.

### 5.16 Additions and rules for F28 (sorting by column)

There are no new crates. There is one new file, `src/fs/sort.rs`. The settings file and its
schema do not change.

```
src/
  fs/
    sort.rs          # new: SortColumn, SortDirection, SortOrder, sort_entries_by()
    mod.rs           # + pub mod sort; re-exports
    listing.rs       # sort_entries() = sort_entries_by(.., SortOrder::default())
  panel.rs           # + sort_order field, sort_order(), set_sort_order(); apply_listing sorts
  command.rs         # + Command::SortBy(SortColumn)
  app.rs             # + the SortBy dispatch arm
  ui/
    keys.rs          # Ctrl+F3..F6 in map_key and map_command_line_key
    mod.rs           # the scroll keys gain the sort order
    panel_view.rs    # header titles with the sort mark
tests/
  panel.rs  app.rs   # F28 cases
```

Interfaces (programmers may add private helpers):

```rust
// fs/sort.rs (egui-free, no I/O)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn { Name, Ext, Date, Size }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection { Ascending, Descending }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortOrder { pub column: SortColumn, pub direction: SortDirection }
impl Default for SortOrder { /* Name, Ascending (F28.1) */ }
impl SortOrder {
    /// F28.2: the same column flips the direction; another column gives that column, ascending.
    pub fn toggled(self, column: SortColumn) -> SortOrder;
}
/// F28.3: `[..]`, then directories, then files; inside each group by `order`.
pub fn sort_entries_by(entries: &mut [Entry], order: SortOrder);

// fs/listing.rs (signature unchanged)
pub fn sort_entries(entries: &mut [Entry]); // sort_entries_by(entries, SortOrder::default())

// panel.rs
pub struct PanelState { /* ... */ sort_order: SortOrder /* private; default in open() */ }
impl PanelState {
    pub fn sort_order(&self) -> SortOrder;
    /// F28.4: records `order` and re-sorts `entries` in place. The cursor follows its entry by
    /// name. Marks are untouched. No disk access.
    pub fn set_sort_order(&mut self, order: SortOrder);
}

// command.rs
pub enum Command { /* ... */ SortBy(SortColumn) }  // F28.2: Ctrl+F3 / F4 / F5 / F6

// ui/panel_view.rs (private; the names are suggestions)
const SORT_MARK_GAP: f32 = 4.0;
const SORT_MARK_WIDTH: f32 = 7.0;
const SORT_MARK_HEIGHT: f32 = 4.0;
fn sort_mark_points(title: egui::Rect, direction: SortDirection) -> [egui::Pos2; 3];
fn header_title(ui: &mut egui::Ui, title: &str, mark: Option<SortDirection>);
```

Rules:
- **Sort algorithm.** `sort_entries_by` works in two steps:
  1. sort ascending, with a stable sort, by the key (group, column key, lowercased name, exact
     name). The group is `Parent` 0, `Dir` 1, `File` 2, as in today's `group`. The column key is
     the lowercased name for Name, the lowercased `Entry::ext()` for Ext, `modified`
     (`Option<SystemTime>`, where `None` sorts before `Some`) for Date, and `size` for Size;
  2. for `Descending`, reverse the run of directories and the run of files in place, each on
     its own. `[..]` stays at index 0.

  Reversing whole runs is what makes descending the exact reverse of ascending, ties included
  (F28.3). Compute keys once per entry (`sort_by_cached_key`, or keys collected into a vector),
  so that a large folder does not lowercase each name once per comparison. `Entry::ext()` is
  always empty for directories (F1.4). Do not split directory names.
- **One sort point per panel.** `PanelState::apply_listing` sorts its incoming `entries` with
  `self.sort_order` before it places the cursor. So every route in F28.5 gets the panel's order
  with no change to its caller. `read_dir`, `read_dir_with_parent` and `share_entries` keep
  sorting by the default order, so their tests and callers do not change. `PanelState::open`
  starts at `SortOrder::default()`. `read_dir`'s order already is that order.
- **set_sort_order.** Remember the cursor entry's name, set the order, call `sort_entries_by`,
  and put the cursor back on that name (exact match; names in one listing are unique). With no
  entries the cursor stays 0. Marks are names, so they need nothing. It does not read the disk
  and does not touch `path` or `floor`. It is the same for a local folder, a share and a share
  list.
- **Dispatch.** `Command::SortBy(column)` computes
  `self.active_panel().sort_order().toggled(column)` and passes it to
  `self.active_panel_mut().set_sort_order(..)`. The top-of-`dispatch` rules run first, as for
  every command: the dialog guard, the end of a Shift sweep, and closing a quick search, the
  drive menu and the bookmark popup. `SortBy` is not added to `is_blocked_in_share_list`,
  `is_quick_search_command`, `is_drive_menu_command` or `is_bookmark_command`. It never starts a
  background read and never touches pending network state.
- **Keys.** In the exact-Ctrl branch of `map_key` and of `map_command_line_key`: `F3` gives
  `SortBy(Name)`, `F4` gives `SortBy(Ext)`, `F5` gives `SortBy(Date)` and `F6` gives
  `SortBy(Size)`. Nothing else in `keys.rs` changes:
  - plain F3-F6 keep their mappings, and Shift, Alt, Ctrl+Shift and Ctrl+Alt with F3-F6 still
    give `None`;
  - `map_search_key`, `map_drive_menu_key` and `map_bookmark_menu_key` do not map them.
  `handle_keyboard` already walks every key event through these functions, so it does not
  change. In a quick search, `map_search_key` gives `None` for a Ctrl key, and the event falls
  through to `map_key` (F8.11). The path field's handler leaves Ctrl keys to the field.
- **Scroll.** `CommanderApp`'s `left_scroll_key` and `right_scroll_key` become
  `Option<(PathBuf, usize, SortOrder)>`, built with the panel's `sort_order()`. A re-sort then
  counts as a change, and the cursor row is scrolled into view on that frame (F28.4), even when
  its index did not change.
- **Header mark.** In `show`'s `builder.header` closure, each of the four titles goes through
  `header_title`. It draws the title exactly as today (`ui.strong(title)`, inside
  `table_cell_centered` for Ext, Size and Date). When `mark` is `Some(direction)`, it also paints
  one filled triangle with
  `ui.painter().add(egui::Shape::convex_polygon(points, color, egui::Stroke::NONE))`:
  - `color` is the title's own colour, `ui.visuals().strong_text_color()`;
  - `points` is `sort_mark_points(<the title label's rect>, direction)`. With
    `x0 = rect.right() + SORT_MARK_GAP`, `cy = rect.center().y`, `w = SORT_MARK_WIDTH` and
    `h = SORT_MARK_HEIGHT`: ascending is `(x0, cy + h/2)`, `(x0 + w, cy + h/2)`,
    `(x0 + w/2, cy - h/2)`; descending is `(x0, cy - h/2)`, `(x0 + w, cy - h/2)`,
    `(x0 + w/2, cy + h/2)`;
  - nothing is allocated: no `allocate_*` call, no extra label, and no change to the title text
    or to `table_cell_centered`. The title is in the same place with or without a mark (F28.7,
    F19.7). Do not use a text glyph (`▲`, `↑`): it needs a font that has it, and it would be laid
    out as text;
  - `mark` is `Some(panel.sort_order().direction)` for the header of
    `panel.sort_order().column` only, and `None` for the other three. `show` already takes
    `&PanelState`, so `PanelChrome` does not change;
  - the Ext, Size and Date cells have room for the mark beside their centred titles, because
    they are sized for `MMMMMM`, `999,999,999,999` and `00-00-0000 00:00`. In a very narrow
    Name column the mark is clipped together with the title (`Column::clip(true)`).
- **Spacing invariant (F19.7).** The mark is the only new thing on screen. No size, gap or
  position changes.
- **Test seam.**
  - `fs/sort.rs`: pure unit tests on synthesized `Entry` values with explicit `modified` times
    (`SystemTime::UNIX_EPOCH + Duration`). No file system;
  - `tests/panel.rs`: `PanelState::open` on a tempdir, then either replace `entries` with
    synthesized ones (the field is public, as `panel_view`'s tests already use) or use real
    subdirectories when a test navigates. Directory times are never set on disk;
  - `tests/app.rs`: `two_panel_state()`-style states and `Command` values dispatched directly;
  - `src/ui/keys.rs`: mapping tests;
  - `src/ui/panel_view.rs`: headless frames. The mark is the one `Shape::Path` that is closed,
    has 3 points and is filled with the title colour. Titles are found with the existing
    `text_rect` helper;
  - `src/ui/mod.rs`: headless `CommanderApp` frames with the existing `press` helper, for key
    routing and scrolling.

### 5.17 Additions and rules for F29 (hidden command line) and F30 (command history)

No new crates and no new files. Changed files (everything above stays in place):

```
src/
  settings.rs        # + CommandHistorySettings ([command_history]), COMMAND_HISTORY_CAP;
                     #   from_toml_str enforces the cap
  command.rs         # + HistoryMenu, HistoryOlder, HistoryNewer, HistoryChoose, HistoryClose
  app.rs             # + HistoryMenu, history_menu, command_line_focus_request, history_matches(),
                     #   sync_history_filter(), choose_history(), close_history_menu(), save_history();
                     #   run_command_line records; the dispatch rules; confirm_settings keeps the live
                     #   history; begin_path_edit closes the popup
  ui/
    keys.rs          # Ctrl+Up/Ctrl+Down in map_key and map_command_line_key; + map_history_menu_key()
    command_line.rs  # show() returns the field's rect; + history_popup(); doc comments
    mod.rs           # F29 visibility; the focus request; history keyboard routing; the popup and its
                     #   outcome; popup cleared while a dialog is open; scroll keys gain the visibility
tests/
  settings.rs  app.rs  # F30 cases
```

Settings file schema addition (every key optional, F6.6; older files load with an empty list):

```toml
[command_history]
commands = ['cd D:\Projects', 'git status', 'dir /b']   # F30.2: oldest first; at most 200
```

(The `toml` crate chooses the quoting itself. Literal or basic strings are both fine, as long as
the round trip is exact.)

Interfaces (programmers may add private helpers):

```rust
// settings.rs
pub const COMMAND_HISTORY_CAP: usize = 200;                      // F30.1 (Q150)
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandHistorySettings { pub commands: Vec<String> }  // oldest first, newest last
impl CommandHistorySettings {
    /// F30.1: trims `text`. Empty: returns false and changes nothing. Equal (exactly) to the last
    /// entry: returns false and changes nothing. Otherwise removes every entry equal to it, appends
    /// it, drops entries from the front while len > COMMAND_HISTORY_CAP, and returns true.
    pub fn record(&mut self, text: &str) -> bool;
    /// F30.2: drops entries from the front while len > COMMAND_HISTORY_CAP.
    pub fn enforce_cap(&mut self);
    /// F30.5: the indices (ascending, so oldest first) of the entries that contain `query`,
    /// compared after `to_lowercase()` on both sides. An empty `query` gives every index.
    pub fn matches(&self, query: &str) -> Vec<usize>;
}
#[serde(default)] pub struct Settings { /* ...existing... */ pub command_history: CommandHistorySettings }
// from_toml_str: after a successful parse, settings.command_history.enforce_cap().

// command.rs
pub enum Command { /* ...existing... */
    HistoryMenu,                  // F30.3: Ctrl+Up / Ctrl+Down while the popup is closed
    HistoryOlder, HistoryNewer,   // F30.6: Up / Ctrl+Up, Down / Ctrl+Down while it is open
    HistoryChoose, HistoryClose } // Enter, Esc

// app.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMenu {
    /// Index into `settings.command_history.commands` of the highlighted entry. Always one of
    /// `history_matches()`, or None when nothing matches.
    pub highlighted: Option<usize>,
    /// The `command_line` text the list was last filtered with (F30.5).
    pub query: String,
}
pub struct AppState { /* ...existing... */
    pub history_menu: Option<HistoryMenu>,     // F30: Some while the popup is open
    pub command_line_focus_request: bool,      // F30.3/F30.7: the UI focuses the field, puts the
                                               //   text cursor at the end, then clears it
}
impl AppState {
    pub fn history_matches(&self) -> Vec<usize>;  // settings.command_history.matches(&command_line)
    pub fn sync_history_filter(&mut self);        // F30.5, below
    pub fn choose_history(&mut self, index: usize); // F30.7 (Enter, click); index into commands
    pub fn close_history_menu(&mut self);         // F30.6 Esc, F30.8
}
// The list itself lives only in `self.settings.command_history.commands`; the popup holds no copy.

// ui/keys.rs
// map_key: CTRL (exactly) + ArrowUp / ArrowDown -> HistoryMenu.
// map_command_line_key: the same two keys.
pub fn map_history_menu_key(key: egui::Key, mods: egui::Modifiers) -> Option<Command>;
//   NONE or CTRL exactly: ArrowUp -> HistoryOlder, ArrowDown -> HistoryNewer.
//   NONE: Enter -> HistoryChoose, Escape -> HistoryClose.
//   Everything else -> None.
// map_search_key, map_drive_menu_key and map_bookmark_menu_key do not change.

// ui/command_line.rs
/// Unchanged drawing; now returns the field's rect (the TextEdit response's rect).
pub fn show(ui: &mut egui::Ui, active_path: &str, text: &mut String, palette: &Palette) -> egui::Rect;
pub struct HistoryPopupOutput {
    pub choice: Option<usize>,   // a clicked row: its index into `commands`
    pub pressed_inside: bool,    // a pointer press started inside the popup on this frame
}
pub fn history_popup(ctx: &egui::Context, field_rect: egui::Rect, commands: &[String],
                     matches: &[usize], highlighted: Option<usize>, just_opened: bool,
                     palette: &Palette) -> HistoryPopupOutput;
```

Rules:
- **Recording and saving (F30.1, F30.2).** In `run_command_line`, right after the dialog guard:
  1. `self.history_menu = None` (a direct caller could run it while the popup is open);
  2. if `self.settings.command_history.record(&self.command_line)` is true, call the private
     `save_history()`;
  3. then the existing parse and handling, unchanged.
  `save_history`: with `settings_location` `Some(loc)`, `settings::save_to(&loc.file(),
  &self.settings)`, and the result is ignored. With `None`, nothing. It never opens a dialog and
  never touches `bookmark_menu.error`. This is F17.7's "ignore the error" precedent (Q151).
- **Settings OK (F30.2).** In `confirm_settings`, next to `new.bookmarks = ...`, set
  `new.command_history = self.settings.command_history.clone()`.
- **The cap on load (F30.2).** `from_toml_str` calls `enforce_cap` on the parsed value, so every
  load path (startup, `load_from`, the F6.16 move check) sees at most 200 entries.
- **Dispatch (F30).**
  - `HistoryMenu`: if the popup is open, do nothing. Otherwise open
    `HistoryMenu { highlighted: history_matches().last().copied(), query: command_line.clone() }`
    and set `command_line_focus_request = true`.
  - The other `History*` commands are ignored while no popup is open. Each starts with
    `sync_history_filter()`.
  - `HistoryOlder`/`HistoryNewer`: with `m = history_matches()` and `highlighted == Some(h)`,
    find `h` in `m` and move to the previous/next element of `m`, if there is one. With `None`,
    do nothing.
  - `HistoryChoose`: with `Some(h)`, `choose_history(h)`. With `None`, nothing (the popup stays
    open).
  - `HistoryClose`: `close_history_menu()`.
  - `sync_history_filter()`: if the popup is open and `menu.query != command_line`, set
    `menu.query = command_line.clone()` and `menu.highlighted = history_matches().last().copied()`.
  - `choose_history(i)`: ignored while a dialog is open. Take the popup (it closes). If `i` is in
    range, set `command_line = commands[i].clone()` and `command_line_focus_request = true`.
  - **Dispatch order** (5.2, 5.8, 5.10) gains one rule: if the history popup is open and `cmd`
    is not a `History*` command, close the popup first. The existing rules already close the
    drive menu and the bookmark popup for `HistoryMenu`, and this rule closes the history popup
    for `DriveMenu(..)` and `BookmarkMenu`. So at most one of the three is open. The keyboard
    never sends these across, but direct callers and tests can.
  - `HistoryMenu` is not added to `is_blocked_in_share_list`, `is_quick_search_command`,
    `is_drive_menu_command` or `is_bookmark_command`. Add an `is_history_command` for the new
    rule.
  - `begin_path_edit` (T71) also sets `history_menu = None` (F30.8).
- **Keyboard (F30),** changing 5.10 "Keyboard (F24)":
  1. Repeat pass: return (unchanged).
  2. A modal dialog is open: Enter/Esc as before (unchanged).
  3. The drive menu is open: unchanged. Ctrl+Up/Ctrl+Down are not in `map_drive_menu_key`, so
     they are consumed and do nothing.
  4. The bookmark popup is open: unchanged. Ctrl+Up/Ctrl+Down move the bookmark.
  5. The path field has focus: unchanged. Ctrl+Up/Ctrl+Down stay with that field.
  6. **Changed:** the history popup is open, **or** the command line has focus:
     `handle_command_line_keyboard`. At the top of its per-event closure, after the existing
     drive-menu and bookmark checks, add: if `state.history_menu.is_some()`, return
     `history_menu_event(event, state)`. `history_menu_event`:
     - a key press that `map_history_menu_key` maps: dispatch it and consume the event;
     - otherwise, a key press that `map_command_line_key` maps (Tab, the F11 Ctrl keys,
       Ctrl+Comma, Ctrl+D, Ctrl+F3-Ctrl+F6, Alt+F1/Alt+F2): consume it and do nothing (F30.6);
     - every other event (other key presses, key releases, `Text`, `Paste`, `Cut`, `Copy`,
       `Ime`, pointer events) is left in the queue for the field's `TextEdit` (F30.5).
     `map_command_line_key` now also maps Ctrl+Up/Ctrl+Down to `HistoryMenu`. When it opens the
     popup partway through the batch, the rest of the batch goes through `history_menu_event`
     (the check above). When `HistoryChoose` or `HistoryClose` closes the popup partway through,
     the rest of the batch is handled by the ordinary command-line rules. Neither `HistoryChoose`
     nor `HistoryClose` surrenders the field's focus.
  7. The panels have focus (`handle_panel_keyboard`): Ctrl+Up/Ctrl+Down reach `map_key` through
     the existing "all other cases" step (Ctrl is held, so they are never armed). With a search
     open, `map_search_key` returns `None` for them, `map_key` gives `HistoryMenu`, and the
     dispatch order closes the search. If the popup opens partway through the batch, the rest of
     the batch goes through `history_menu_event`, which leaves typed text in the queue. The
     field has focus by the time it is built (the focus request below), so that text reaches it.
     An Alt key armed earlier in the batch is dropped when the history popup is open, as for the
     other two popups.
  8. `move_focus(FocusDirection::None)` stays.
- **Frame order (F29, F30).** In `CommanderApp::frame`:
  1. `handle_keyboard` (above).
  2. **Focus request:** if `state.command_line_focus_request` is set, call
     `command_line::focus_and_move_cursor_to_end(ctx, &state.command_line)` and clear the flag.
  3. Next to the existing `drive_menu = None` / `bookmark_menu = None` while `dialog` is `Some`,
     also set `history_menu = None` (F30.8).
  4. On the frame the history popup opens (tracked by a new `history_menu_was_open`, like
     `bookmark_menu_was_open`), call `egui::Popup::close_all(ctx)`.
  5. Menu bar, job events, network results and the operations strip: unchanged.
  6. **Visibility (F29.1):** `bar_visible = !state.command_line.is_empty() ||
     state.history_menu.is_some() || ctx.memory(|m| m.has_focus(command_line_id()))`. Only when
     it is true, show `egui::Panel::bottom("command_line")` exactly as today and keep the rect
     `command_line::show` returns. When it is false, do not show the panel at all. The
     `CentralPanel` built afterwards then gets that space by itself (F29.4). Do not add a
     zero-height panel, a spacer or any other widget in its place.
  7. **History popup** (only while `history_menu` is `Some`; the bar is then always visible):
     - `state.sync_history_filter()`, since the `TextEdit` just edited `command_line`;
     - `let out = command_line::history_popup(..)`, with `history_matches()`,
       `menu.highlighted` and `just_opened` (no popup last frame);
     - if `out.pressed_inside`, request focus for `command_line_id()` again. The `TextEdit`, built
       just before, gave up its focus because of that press (2.30), and this keeps it (F30.8);
     - if `out.choice` is `Some(i)`, call `state.choose_history(i)`, then do step 2's focus request
       again, and `ctx.request_repaint()`, so the new text shows on the next frame;
     - finally, if the popup is still open and the field does not have focus, call
       `state.close_history_menu()` (F30.8). A press outside both the popup and the field has
       already taken the focus away while the `TextEdit` was built.
  8. The panels: unchanged, except for the scroll keys (below).
  9. At the end, next to the other `*_was_open` flags, `history_menu_was_open =
     state.history_menu.is_some()`.
- **Scroll (F29.4).** `left_scroll_key` and `right_scroll_key` become
  `Option<(PathBuf, usize, SortOrder, bool)>`, where the `bool` is this frame's `bar_visible`. A
  change of visibility then scrolls the cursor row into view on that frame, as a re-sort does
  (5.16 "Scroll"). The existing scroll call only scrolls when the row is not fully visible, so a
  growing table area does not move the list.
- **History popup (F30.4, T102).** `command_line::history_popup` computes the popup's exact pixel
  size and position *up front*, from `ctx` alone, before any `Ui` or `egui::Area` exists, and only
  then draws it - revised during T102's review from an earlier draft that let the `ScrollArea`
  infer its own height and the `Area` infer its position from a possibly-stale previous frame
  (see "Why up-front geometry, not discard" below):
  - Up front: frame margin (`egui::Frame::popup(&ctx.global_style())`'s `total_margin().sum()`),
    the hint line's wrapped height (`wrap_width = field_rect.width() - margin.x`, F30.4's "exactly
    as wide as the field"), each row's height (`max(interact_size.y, <body text height> + 2 *
    button_padding.y)`, matching how `Button::selectable` sizes itself), `visible_rows =
    matches.len().min(HISTORY_POPUP_MAX_ROWS)` (12), the list's natural height (`visible_rows *
    row_height + (visible_rows - 1) * item_spacing.y`, or the empty-state label's own height when
    `commands` or `matches` is empty), clamped to the room between `field_rect.top()` and
    `ctx.content_rect().top()` minus the margins and the hint, giving `scroll_height` and the
    popup's `total_height`.
  - `egui::Area::new(egui::Id::new("history_menu")).order(egui::Order::Foreground)
    .pivot(egui::Align2::LEFT_TOP).fixed_pos(field_rect.left_top() - vec2(0, total_height))
    .constrain(false).sizing_pass(just_opened)`, with the content in `egui::Frame::popup(ui.style())`
    set to exactly `wrap_width` wide (`ui.set_width`).
  - Inside, top to bottom:
    - the list: a `ScrollArea::vertical()` with `id_salt("history_menu_scroll")`, forced to exactly
      `scroll_height` via both `.max_height()` and `.min_scrolled_height()` (not left to infer its
      own height from this pass's content). `set_list_selection(ui.visuals_mut(), palette)` is the
      first statement of the list's own `Ui` (5.7). The rows are in a `top_down_justified` layout,
      one `ui.add(egui::Button::selectable(is_highlighted, text).truncate())` per entry of
      `matches`, in `matches` order (oldest first). A row whose text is wider than the row
      (`measure_text(..) > available_width - 2 * button_padding.x`, the bookmark popup's check)
      gets `.on_hover_text(<full text>)`. The highlighted row calls `scroll_to_me(None)`, but only
      on the frame the tracked `(highlighted, matches)` pair changed since the last frame it was
      visible - opening, Up/Down moving the highlight, or a filter change, even one that leaves
      `highlighted` itself pointing at the same index (`AppState::sync_history_filter` re-highlights
      the *newest* match on every filter change, which is often unchanged from before) but grows or
      shrinks which rows are visible - not on every frame it stays not fully visible, which would
      fight the mouse wheel and the scroll bar (Finding 20/T106, fixed via the shared
      `panel_view::highlight_changed` helper, tracked in `ctx.data` keyed off this popup's own id,
      called with `(highlighted, matches.to_vec())` rather than `highlighted` alone precisely so a
      filter change that doesn't move `highlighted` still counts). With an
      empty `commands`, the `No commands yet.` label in `muted_text` instead. With `commands` but no
      matches, `No matching commands.`;
    - the hint line (F30.4), a wrapped label in `muted_text`.
  - **Why up-front geometry, not `request_discard`.** An earlier draft let the `ScrollArea` size
    itself from this pass's content and the `Area` re-derive its position from `AreaState`'s
    *previous* frame's stored size, with a `request_discard` on a bottom-edge mismatch to force one
    repeat pass. Review found this insufficient: `Area::end`'s own response rect is always
    re-centered on the *just-measured* size, so the mismatch it watched for could never actually
    occur, and separately, a `ScrollArea`'s own internal height state can itself take more than one
    frame to converge, so even a genuine repeat pass wasn't always enough - both together let the
    popup visibly jump or cover the field for 1-3 frames on a real row-count change. Computing the
    exact size and position before anything is built removes both staleness sources outright, so
    no discard and no extra pass are needed; `.constrain(false)` removes a third one `Area`'s own
    default `constrain(true)` would otherwise reintroduce (it re-fits using this frame's position
    but *last* frame's *stored* size, since that's only replaced once the whole pass finishes), safe
    here because the `room` clamp above already guarantees `total_height` fits without it.
  - **`pressed_inside`.** A real click's press and release routinely land on different frames
    (unlike a single synthetic test event). `pressed_inside` latches "a press that started inside
    the popup's rect is still in progress" across every frame from the press through the release
    (any mouse button, not just primary - `TextEdit` surrenders focus on any click, and F30.8 has
    no button qualifier), not just the exact press frame, so `ui/mod.rs`'s focus-reclaiming logic
    (5.17 "Frame order" step 7) also fires on the release frame, which is when `TextEdit`'s default
    `SurrenderFocusOn::Clicks` actually takes the field's focus away. The latch is cleared whenever
    no mouse button is down any more, and is also force-cleared on every fresh `just_opened` frame
    (a popup that closed while a press inside it was still held, e.g. via Esc or `HistoryChoose`,
    could otherwise leave a stale `true` that silently suppressed the *next* reopened popup's first
    genuinely-outside press). `ui/mod.rs` only re-requests the field's focus for `pressed_inside`
    when it has actually been lost (not unconditionally): `request_focus` always installs a fresh,
    unlocked `EventFilter`, and doing this on every frame a press stays held would clobber the
    locked filter `TextEdit` sets while already focused, letting a held-down Esc fall through to
    egui's own default "Escape clears focus" handling even for a non-empty field.
  - A click on a row sets `choice`. A click on the hint or on an empty-list text does nothing.
  - Nothing in the popup is a `TextEdit`. Nothing outside the list's `Ui` gets
    `set_list_selection`.
  - Constants, private: `HISTORY_HINT`, `NO_HISTORY_TEXT` (`No commands yet.`),
    `NO_HISTORY_MATCH_TEXT` (`No matching commands.`) and `HISTORY_POPUP_MAX_ROWS` (12).
- **`focus_and_move_cursor_to_end`.** It does not change. Its doc comment must stop saying that
  the bar is built every frame. It now relies on F29.1's rule that a focused field is always
  shown, so the field is built on the same frame as the request.
- **Spacing invariant (F19.7).**
  - F30 changes no `Style::spacing` field, margin, frame margin, panel, column, row or window
    size. The popup is an overlay `Area`, so no rect moves when it opens, closes, or changes size
    while the user types.
  - F29 deliberately changes one thing (Q144): while the row is hidden, the `CentralPanel` gets
    the space the command line's bottom panel would take, so the table areas and the status lines
    reach further down by exactly that panel's height. This is the second deliberate exception to
    F19.7, after F26's wider drive buttons (Q123). The command line's own look, height and
    insides do not change when it is shown. No other rect changes.
- **Test seam.**
  - `settings.rs` unit tests and `tests/settings.rs`: pure, no egui.
  - `tests/app.rs`: `AppState` with `settings_location` in a tempdir, `Command` values dispatched
    directly, `command_line` set directly, and the recording launcher (5.8).
  - `src/ui/keys.rs`: mapping tests.
  - `src/ui/mod.rs`: headless `CommanderApp` frames with the existing `press`, `click_input` and
    `text_rect` helpers, and the T51 layout helper for table-area rects. Read the command line's
    panel rect for F29.4 through whatever the frame already records, or through a small
    `#[cfg(test)]` accessor that `frame` fills.
  - `src/ui/command_line.rs`: headless frames of `history_popup` on its own, with a fixed
    `field_rect`.

### 5.18 Additions and rules for F31 (volume labels), F32 (dialog focus) and F33 (window geometry)

No new crates (section 3). New and changed files (everything above stays in place):

```
src/
  lib.rs              # + pub mod window_geometry;
  fs/
    mod.rs            # + pub mod volume;
    volume.rs         # new (F31), egui-free: drive_key(), clean_label(), LabelLookup, VolumeLabels;
                      #   #[cfg(windows)] system_volume_label() (kernel32)
  window_geometry.rs  # new (F33): PxRect, title_bar_rect(), GeometryTracker, startup_size_raw(),
                      #   startup_position(), startup_fix(); #[cfg(windows)] rect_on_any_monitor()
                      #   (user32); + MonitorWorkArea, #[cfg(windows)] primary_monitor_work_area()
                      #   (user32 + shcore), fallback_size_clamp() (T116's F33.7 fallback size
                      #   cap) and startup_position()'s T116 fallback-position case
  settings.rs         # + WindowSettings ([window]), NormalPlacement, Settings::window
  app.rs              # + DriveMenu::labels, AppState::volume_labels, set_volume_label_lookup(),
                      #   poll_volume_labels(); DriveMenu dispatch refreshes the labels;
                      #   + save_window_settings(); confirm_settings keeps the live [window]
  main.rs             # + the label lookup (Windows); NativeOptions viewport + window_builder hook,
                      #   set_window_tracker(), set_startup_fix() (Windows)
  ui/
    dialogs.rs        # + DialogButton, DialogButtons, main_dialog_scope(), focused_button(); every
                      #   dialog registers its buttons; the two Tab blocks are removed
    settings_view.rs  # registers OK/Cancel; Enter with Cancel focused cancels
    panel_view.rs     # drive menu entries: drive_menu_text(), no wrapping
    mod.rs            # poll_volume_labels each frame; handle_keyboard's dialog Enter/Tab rule;
                      #   window tracker, startup fix, on_exit
tests/
  settings.rs  app.rs  # F31, F32 and F33 cases
```

Settings file schema addition (every key optional, F6.6; older files load with the defaults and
open the window as before):

```toml
[window]
x = 3000          # F33.1: frame top-left, physical pixels (normal placement)
y = 200
width = 1200      # content area, logical pixels
height = 800
dpi = 96          # 96 = 100 %
maximized = false
```

(The default `WindowSettings` writes only `maximized = false`; absent values are not written.)

Interfaces (programmers may add private helpers):

```rust
// fs/volume.rs (egui-free)
/// F31: "C:\\" for `C:\`, `c:\`, `C:` and `c:/`; None for anything else. Implemented by taking
/// the string out of `crate::icons::drive_icon_key`'s `IconKey::Drive`, so F26 and F31 agree.
pub fn drive_key(root: &Path) -> Option<String>;
/// F31.2: removes control characters, then trims whitespace; None if nothing is left.
pub fn clean_label(raw: &str) -> Option<String>;
/// Returns the raw label of a drive root, or None on failure. May block. Called only on a
/// lookup thread, with a path whose `drive_key` is Some.
pub type LabelLookup = std::sync::Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;
pub struct VolumeLabels { /* private: lookup, repaint, answers, pending, channel */ }
impl VolumeLabels {
    pub fn disabled() -> Self;                                     // no lookup, no thread, no label
    pub fn new(lookup: LabelLookup, repaint: std::sync::Arc<dyn Fn() + Send + Sync>) -> Self;
    pub fn is_enabled(&self) -> bool;
    /// F31.4/F31.5: forget the answers of drives not in `drives`; start one lookup thread for
    /// each listed drive that is not pending. Never blocks. No-op when disabled.
    pub fn refresh(&mut self, drives: &[PathBuf]);
    /// Takes every answer that has arrived, never blocking. true if at least one arrived.
    pub fn poll(&mut self) -> bool;
    pub fn label(&self, drive: &Path) -> Option<&str>;            // the cleaned, non-empty answer
    pub fn waiting(&self) -> bool;                                 // tests: any lookup pending
}
#[cfg(windows)]
pub fn system_volume_label(root: &Path) -> Option<String>;        // GetVolumeInformationW

// app.rs
pub struct DriveMenu { pub side: Side, pub drives: Vec<PathBuf>, pub highlighted: usize,
                       pub labels: Vec<Option<String>> }          // F31: labels[i] is drives[i]'s
pub struct AppState { /* ...existing... */ pub volume_labels: VolumeLabels } // disabled() in new()
impl AppState {
    pub fn set_volume_label_lookup(&mut self, lookup: LabelLookup); // VolumeLabels::new(lookup, repaint)
    pub fn poll_volume_labels(&mut self);                           // F31.4, below
    pub fn save_window_settings(&mut self, window: WindowSettings); // F33.2, below
}

// ui/dialogs.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogButton { Ok, Yes, No, Cancel }
impl DialogButton { pub fn outcome(self) -> DialogOutcome; }       // Ok, Yes: Confirm. No, Cancel: Cancel
/// The buttons one dialog (or the Settings window) built on one frame, in build order.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DialogButtons(pub(crate) Vec<(egui::Id, DialogButton)>);
impl DialogButtons {
    pub(crate) fn push(&mut self, response: &egui::Response, button: DialogButton);
    pub(crate) fn store(self, ctx: &egui::Context, scope: egui::Id); // ctx.data_mut(insert_temp)
    pub(crate) fn load(ctx: &egui::Context, scope: egui::Id) -> Self; // empty when nothing stored
}
pub(crate) fn main_dialog_scope() -> egui::Id;                      // egui::Id::new("dialog_buttons")
/// F32.4: the stored button of `scope` that has keyboard focus now, if any.
pub(crate) fn focused_button(ctx: &egui::Context, scope: egui::Id) -> Option<DialogButton>;

// ui/settings_view.rs
pub(crate) fn settings_buttons_scope() -> egui::Id;                 // egui::Id::new("settings_buttons")

// settings.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    #[serde(skip_serializing_if = "Option::is_none")] pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")] pub y: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")] pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")] pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")] pub dpi: Option<u32>,
    pub maximized: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalPlacement { pub x: i32, pub y: i32, pub width: u32, pub height: u32, pub dpi: u32 }
impl WindowSettings {
    pub fn normal(&self) -> Option<NormalPlacement>;   // F33.3: all five present and in range
    pub fn with_normal(self, p: NormalPlacement) -> Self;
}
#[serde(default)] pub struct Settings { /* ...existing... */ pub window: WindowSettings }

// window_geometry.rs (uses egui types, draws nothing)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
pub fn title_bar_rect(p: &NormalPlacement) -> PxRect;                 // F33.7
pub struct GeometryTracker { /* private: current: WindowSettings */ }
impl GeometryTracker {
    pub fn new(loaded: WindowSettings) -> Self;
    pub fn observe(&mut self, info: &egui::ViewportInfo, zoom_factor: f32); // F33.1, below
    pub fn current(&self) -> WindowSettings;
}
pub fn startup_size_raw(saved: &WindowSettings) -> Option<egui::Vec2>; // F33.4: (width, height)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorWorkArea { pub rect: PxRect, pub dpi: u32 }          // T116
pub fn fallback_size_clamp(saved: &WindowSettings, on_screen: &dyn Fn(PxRect) -> bool,
    fallback_work_area: &dyn Fn() -> Option<MonitorWorkArea>) -> Option<egui::Vec2>; // F33.7/T116
pub fn narrow_inner_size(current: Option<egui::Vec2>,
    cap: Option<egui::Vec2>) -> Option<egui::Vec2>;      // T116 review: main.rs's narrowing step
pub fn startup_position(saved: &WindowSettings, on_screen: &dyn Fn(PxRect) -> bool,
    fallback_work_area: &dyn Fn() -> Option<MonitorWorkArea>) -> Option<egui::Pos2>;
                                                                        // F33.4, F33.7, T116
pub fn startup_fix(saved: &WindowSettings, info: &egui::ViewportInfo, pixels_per_point: f32,
                   on_screen: &dyn Fn(PxRect) -> bool) -> Vec<egui::ViewportCommand>; // F33.6
#[cfg(windows)]
pub fn rect_on_any_monitor(rect: PxRect) -> bool;                     // MonitorFromRect
#[cfg(windows)]
pub fn primary_monitor_work_area() -> Option<MonitorWorkArea>;        // T116: MonitorFromPoint +
                                                                        //   GetMonitorInfoW + GetDpiForMonitor

// ui/mod.rs
impl CommanderApp {
    pub fn set_window_tracker(&mut self, loaded: WindowSettings);                 // T110
    pub fn set_startup_fix(&mut self, saved: WindowSettings, on_screen: fn(PxRect) -> bool); // T111
}
impl eframe::App for CommanderApp { /* ui as before */ fn on_exit(&mut self); }  // F33.2
```

Rules:

- **Volume labels (F31).**
  - **Cache.** `VolumeLabels` keeps the cleaned answers by `drive_key` (absent = no label) and
    the set of pending keys.
    - `refresh(drives)`: compute the keys of `drives` (skipping a drive whose `drive_key` is
      None). Remove every answer whose key is not among them. For each key that is not pending:
      mark it pending and spawn `std::thread::Builder::new().name("volume-label".into())`. The
      thread runs `let label = lookup(Path::new(&key)).as_deref().and_then(clean_label);`, sends
      `(key, label)` and calls `repaint()`. A failed spawn unmarks the key, so the next opening
      tries again. Threads are never joined; a hung lookup keeps its key pending, so it is never
      asked twice and exit is not delayed (F31.4).
    - `poll()`: `try_recv` until empty. For each `(key, label)`: unmark it, then store `Some`
      labels and remove the answer for `None`. An answer is stored even if its drive was
      forgotten meanwhile (as F26.5 does).
    - `label(drive)`: the stored answer for `drive_key(drive)`.
  - **Windows lookup.** `system_volume_label(root)`:
    1. `drive_key(root)` must be Some; otherwise return None before any OS call (never a UNC or
       a folder path).
    2. Encode the key (`C:\`, with its trailing backslash, which `GetVolumeInformationW` needs)
       as UTF-16 with a terminating NUL.
    3. `SetThreadErrorMode(SEM_FAILCRITICALERRORS /* 0x0001 */, &mut old)`, so an empty drive
       never shows a "There is no disk in the drive" system dialog. This affects only the
       lookup thread.
    4. `GetVolumeInformationW(root, buf.as_mut_ptr(), 261, null, null, null, null, 0)` with a
       `[u16; 261]` buffer (`MAX_PATH + 1`). Then restore the old error mode.
    5. A zero result gives None. Otherwise take the buffer up to its first NUL and return
       `String::from_utf16_lossy` of it. The cache cleans it.
    - The `extern "system"` block (`#[link(name = "kernel32")]`) is private to `fs/volume.rs`,
      behind `#[cfg(windows)]`, with a `// SAFETY:` comment: the pointers are valid for the
      call, the length matches the buffer, and the unused outputs may be null.
  - **Dispatch.** In `DriveMenu(side)`, wherever a menu is opened (no menu open, or moving to
    the other side), after the drive list is read: call `self.volume_labels.refresh(&drives)`
    and set `labels` to `label(d)` for each drive, cloned. `poll_volume_labels()` calls `poll()`
    and, if it returns true and a menu is open, sets the menu's `labels` again the same way.
    Nothing else touches labels. Every existing `DriveMenu { .. }` literal (in `app.rs`,
    `ui/panel_view.rs` tests and `tests/app.rs`) gains `labels: vec![None; drives.len()]`.
  - **Frame.** `CommanderApp::frame` calls `self.state.poll_volume_labels()` once per frame,
    before the panels are drawn (next to `self.icons.poll(&ctx)`).
  - **Drawing.** In `drive_menu_popup`, the entry text is `drive_menu_text(&drive_combo_label(
    Some(drive)), menu.labels.get(i).and_then(|l| l.as_deref()))`, where the private
    `drive_menu_text(letter, None)` is `letter` and `drive_menu_text(letter, Some(l))` is
    `format!("{letter} {l}")`. Right after `set_list_selection`, the area's `Ui` sets
    `ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend)`, scoped to the menu, so an
    entry is never wrapped or cut and a wider entry widens the menu from the next frame (2.31).
    There is no extra sizing pass, so the menu never blinks when a label arrives. The combo,
    its list and the buttons keep calling `drive_combo_label` alone.
  - **Wiring.** `main.rs`, in a `#[cfg(windows)]` block after `new_with_repaint`:
    `state.set_volume_label_lookup(Arc::new(|root: &Path| commander::fs::volume::system_volume_label(root)));`.
- **Dialog focus (F32).**
  - **Registering.** Every dialog function in `dialogs.rs` (`show_error`,
    `text_input_modal_with_focus_snapshot`, `confirm_modal_with_yes_id`,
    `show_confirm_exit_with_ids`, `credentials_with_focus_snapshot`) builds a `DialogButtons`,
    `push`es each button's `Response` with its role as the button is built, and `store`s it under
    `main_dialog_scope()` at the end of the call, every frame. Their signatures do not change.
    The Settings window pushes OK and Cancel only from the real, interactive build of its bottom
    bar (never from T46's invisible sizing build) and stores them under
    `settings_buttons_scope()`.
  - `focused_button(ctx, scope)`: `ctx.memory(|m| m.focused())`, looked up in
    `DialogButtons::load(ctx, scope)`. The list is from the previous frame, which is what the
    keyboard handling runs before. Across an ordinary frame where no dialog is built, egui drops
    the focus of a widget that was not built on the previous frame, so a stale entry cannot
    match. *(Revised, twice, during T109's review (see `docs/UX_REVIEW.md`): first, this does NOT
    hold across a same-frame dialog SWAP - one dialog replaced with a different one with no
    intervening frame where `dialog` was `None` - since a same-ID widget in the new dialog can
    still be reported focused from the old one's list. Second (a later round), it does NOT hold
    for an ordinary fresh open (`None -> Some`) either, when the dialog open immediately
    beforehand closed through some *other* path mid-frame - e.g. a Space press on its own
    already-focused button, resolved inside that dialog's own draw call, which runs later in the
    same frame than the close-request handling below - leaving its stored `DialogButtons` entry
    in `ctx.data` untouched (nothing has rebuilt it since) even though `state.dialog` is already
    `None` by the time this frame ends. A later frame's fresh open then reads that same stale
    entry. Every path that replaces `state.dialog` with a new dialog must go through the
    `replace_dialog` chokepoint (clears `pending_dialog_enter`) and, when the swap happens outside
    `handle_keyboard`, `discard_stale_dialog_buttons_on_swap` - called whenever the dialog open
    *now* is `Some` and differs from `before` (a snapshot taken right before the call that can
    replace it), including when `before` is `None`, not only when both are `Some` but
    different.)*
  - **Tab.** `confirm_modal_with_yes_id` and `show_confirm_exit_with_ids` no longer call
    `move_focus(FocusDirection::None)`. Nothing else is needed: egui's traversal then works in
    every dialog (2.31). Their doc comments, and `show_confirm_delete`'s, are rewritten: Yes (or
    No) is still focused when the dialog opens; Tab can move away; Enter follows the focus.
  - **Keyboard,** changing 5.4 "Keyboard (F10-F12)" step 2 (a modal dialog is open). *(Revised by
    T112, UX review Findings 9 and 21: the original version below resolved Enter by reading
    `focused_button`/a dialog's own text field immediately, against whatever this frame's input
    had put there so far - which, when a Tab/Shift+Tab/focus-moving arrow key (F32.8) or a
    text-field edit arrived in the very same input batch as the Enter, was still this frame's
    *stale, pre-move or pre-edit* state: egui only applies a focus move while this frame's own
    `Ui` is built, and `dialogs::show`'s `TextEdit` only applies an edit to `Dialog::MkDir`/
    `Dialog::Transfer`'s `text` field or `Dialog::Credentials`'s `user`/`password` fields when it
    is built, both of which happen later in this very frame, after this step already ran.
    Resolving Enter immediately could therefore press the button focused *before* a same-batch
    Tab (Finding 21 - in the Delete dialog, a same-batch Tab-then-Enter from Yes could still
    delete, even though Tab's own move landed on No), or submit a job/credentials against text as
    it stood *before* a same-batch final edit (Finding 9 - the dialog closes immediately, so
    `dialogs::show` never gets to build that `TextEdit` and apply the dropped edit at all, unlike
    an ordinary keystroke that just arrives one frame early). The fix below defers that Enter, via
    one extra `AppState::pending_dialog_enter: u8` field (`0` means nothing pending), to the very
    next frame - by which point egui's own focus move, or this frame's own `dialogs::show` pass
    (which still runs, since the dialog does not close this frame), has already settled the state
    Enter needs to read.

    T112 review round (both the code reviewer and the ux-reviewer, independently): the first
    shipped version of this fix had three bugs, all fixed in the same round. (1) MAJOR: step 3's
    text-field check only covered `Dialog::MkDir`/`Dialog::Transfer`, missing `Dialog::
    Credentials` - which also has live text fields (`user`/`password`) `confirm_dialog` reads
    directly - so a password's last character typed in the same batch as Enter was silently
    dropped. Fixed by scoping step 3 to every `Dialog` variant with a live text field via an
    exhaustive match with no wildcard arm, so a future `Dialog` variant must make a deliberate
    choice instead of silently defaulting to "no live field". (2) MINOR: step 3 only checked
    `Event::Text`, missing `Event::Paste`/`Event::Cut`/`Event::Ime` and a Backspace/Delete key
    press, which edit a text field exactly the same way - broadened to defer for any of those too
    (`is_text_field_edit_event`), while a live-text-field dialog is open. Deliberately *not*
    widened to "any non-Enter key press": a dialog button can be focused instead of the text field
    (step 2 of this same list, F32.4), and a later key in the same batch - e.g. Space, pressing
    that button directly - must stay able to resolve this same frame; only a key that is itself a
    text edit belongs in this check. (3) MINOR: when deferring, a text-field edit *after* the
    Enter in the same batch (e.g. `[Text("r"), Enter, Text("x")]`) used to still reach this frame's
    `TextEdit`, since only the Enter/Esc keys themselves were stripped from the input - fixed by
    also removing every `is_text_field_edit_event` match at or after the Enter's original position
    once a defer is decided (anything else after it, e.g. that same Space, is left alone and still
    applies this same frame), so a deferred frame's `TextEdit` only ever applies what was typed
    *before* the Enter.)*

    T112 follow-up review round (code reviewer, after the round above shipped and this task was
    independently approved by both reviewers): two more MINORs, fixed in the same round. (1)
    `is_text_field_edit_event` still missed some of egui `TextEdit`'s own mutating keyboard
    shortcuts - Ctrl+H/K/U/W (egui 0.36.2, `widgets/text_edit/builder.rs`'s `check_for_mutating_
    key_press`) and the Ctrl+Z/Ctrl+Y undo/redo keys (same file, `TextEditOutput::mutate_text`) -
    so e.g. `[Ctrl+H, Enter]` after typing "newdirX" in the MkDir dialog still created "newdirX",
    the Ctrl+H's deletion dropped the same way an unhandled Backspace would have been before the
    original round's fix. Fixed by also recognizing H/K/U/W (with `modifiers.ctrl`) and Z/Y (with
    `modifiers.command`) as text-field edits. (2) Step 4's post-consume stripping - recording the
    Enter's index before consuming it, then stripping every text-field-edit match at or after that
    index - relied on that index staying valid after two separate `consume_key` calls (Enter, then
    Esc), each matching via `Modifiers::matches_logically` (which ignores Shift/Alt) rather than
    step 3's own `!modifiers.any()` check; an Esc or Shift+Enter positioned earlier in the same
    batch could therefore also be removed by one of those calls, shifting every later index by one
    in a way the stripping math never accounted for, silently letting a post-Enter edit through.
    Reworked into a single `retain` pass over `input.events`, run before either `consume_key` call
    so nothing has shifted yet: a `seen_enter` flag, set only on the exact unmodified Enter press
    step 3 itself reacted to, gates which later events are dropped, independent of whatever
    `consume_key` goes on to remove afterwards. There is no remembered index any more.

    T112 second follow-up round (code reviewer, after both rounds above shipped and this task
    was re-approved): one more rare MINOR. Step 3's Enter arm and step 4's `seen_enter` match both
    used to require the Enter be unmodified (no Shift/Alt/Ctrl/Cmd) to count as "the" Enter -
    but the `consume_key` call step 4 ends with matches via `Modifiers::matches_logically`
    (Shift/Alt-insensitive), so it treats a Shift+Enter or Alt+Enter as a plain confirm-Enter too.
    A batch like `[Text("r"), Shift+Enter, Text("x")]` would then defer correctly (the `r` is a
    text edit) but never set `seen_enter` for the Shift+Enter, so the trailing `x` was never
    stripped and leaked into the field alongside the deferred `r`. Fixed by switching both checks
    to the same `modifiers.matches_logically(egui::Modifiers::NONE)` test `consume_key` itself
    uses, so all three agree on which single event in the batch is "the" Enter.
    1. If `pending_dialog_enter > 0` (an Enter deferred by step 4 below, on an earlier frame):
       decrement it, and once it reaches `0`, check `ctx.memory(|m| m.focused())`. If it is
       `Some`, resolve the Enter now, by step 5's own rule, before this frame's own events are
       read at all. If it is still `None` and the one-shot `pending_dialog_enter_wrap_grace_used`
       flag has not already been used for this deferred Enter, this was a *wrapping* plain Tab
       (T114/Finding 23): egui's `give_to_next` had no later widget left to land on in the frame
       the Tab was pressed, so it only resolves once this frame's own `Ui` is built, further down
       - set `pending_dialog_enter` back to `1`, set the grace flag, and call
       `ctx.request_repaint()` instead of resolving yet, deferring to the very next call again. If
       the grace flag was already used (nothing in the dialog ever took focus at all), resolve
       anyway, by step 5's own rule, rather than waiting forever.
    2. If this frame's input has a Tab key press (with or without Shift), call
       `ctx.request_repaint()`, so the move egui applies on the following frame (wrap-around,
       and every Shift+Tab) appears without waiting for more input.
    3. Scan this frame's events in order, read-only (before anything is consumed - consuming the
       Enter first would remove it from the input before this scan ever got to see it, which is
       why this step runs before step 4's consumption rather than after it): if a Tab (with or
       without Shift) or an arrow key that moves dialog focus (F32.8) appears before an Enter key
       press, or a text-field edit (`Event::Text`/`Paste`/`Cut`/`Ime`, a Backspace/Delete key
       press, Ctrl+H/K/U/W, or Ctrl+Z/Ctrl+Y) appears before the Enter while the open dialog has a
       live, typed-into text field (`Dialog::MkDir`/`Dialog::Transfer`/`Dialog::Credentials`),
       remember that this Enter, if consumed below, should defer.
    4. If step 3 found a reason to defer: before consuming anything, strip this frame's input in
       one `retain` pass - walk `input.events` in order with a `seen_enter` flag, set the first
       time this walk reaches the exact Enter press step 3 reacted to (matched the same way
       `consume_key` below matches it, via `Modifiers::matches_logically`, so a Shift+Enter or
       Alt+Enter counts too - that event itself is always kept, so the consume below still has an
       Enter to find), and drop every
       text-field-edit event from then on (anything else after it, e.g. a Space pressing an
       already-focused button, is left alone and still applies this same frame). Then consume this
       frame's own Enter and Esc as before; if Enter was consumed, set `pending_dialog_enter = 1`
       and call `ctx.request_repaint()` instead of resolving (so the deferred resolution in step 1
       isn't left waiting on more input), leaving it for step 1 of the very next frame. If step 3
       found no reason to defer, consume this frame's own Enter and Esc as before and, if Enter was
       consumed, resolve it now, by step 5 below.
    5. **Resolution rule** (used by both step 1's deferred case and step 4's immediate case): if
       `focused_button(ctx, main_dialog_scope())` is Some(b), call `confirm_dialog()` for
       `b.outcome() == Confirm` and `cancel_dialog()` otherwise. If it is None, the existing rule
       runs unchanged (`cancel_dialog()` for `ConfirmExit { in_progress: true, .. }`,
       `confirm_dialog()` for everything else).
    6. Esc: `cancel_dialog()`, unchanged. Tab is not consumed, and `move_focus` is not touched
       here (step 5 of 5.4 still applies only while no dialog is open).
    `pending_dialog_enter` (and, alongside it, `pending_dialog_enter_wrap_grace_used`) is cleared
    (set to `0`/`false`) by `confirm_dialog`, `cancel_dialog` and `replace_dialog` on every outcome
    path, and defensively by this function itself whenever no dialog is open at all - so a
    deferred Enter from one dialog's lifetime can never misapply to a later, unrelated one (a
    dialog swap made from outside this mechanism, e.g. `on_close_requested`, goes through
    `replace_dialog` too). Finding 9's text-field case is
    deliberately scoped to the dialogs with a live, typed-into field
    (`Dialog::MkDir`/`Dialog::Transfer`/`Dialog::Credentials`) - every other dialog's own live
    state (a message, a checkbox) is never the target of a text-field edit, so deferring Enter for
    one there would only ever cost a frame, never fix anything.

    **T124 (UX review Finding 32/33, F32.8): a *second*, earlier mechanism added for the
    symmetric case - a text-field edit landing on the field a same-batch Tab/Shift+Tab (or a
    focus-moving arrow, F32.8) just moved focus TO, instead of the field that had it before.**
    `pending_dialog_enter`'s own step 1-6 above still only fixes the *Enter* half of this; it
    still reads whatever focus/text egui and `dialogs::show` have settled into by the time it
    runs, which for a same-batch `[Text, Tab, Text, Enter]` autofill (a password manager's
    "fill user name, Tab, fill password, Enter" one-shot) is *right*, but only because the new
    mechanism below has already made sure the "Text, Tab, Text" part landed in the right fields
    first. `is_dialog_focus_move_key` (step 3's own "Tab... or an arrow key that moves dialog
    focus" test, F32.8) is now a shared, *focus-aware* predicate taking whether a live text field
    currently has focus: Tab/Shift+Tab always count; an unmodified arrow key counts only when the
    focused widget is *not* one of the dialog's own live text fields (`dialogs::is_live_text_field`),
    matching egui's real per-widget `EventFilter` - a singleline `TextEdit` claims both arrow axes
    for cursor movement but not Tab, so an arrow pressed while *editing* a field never moves
    dialog focus, only an arrow pressed while a *button* has focus does. (First implementation
    got this backwards - treating every arrow as a focus move unconditionally - which broke the
    ordinary case of fixing a typo with ArrowLeft before Tabbing on; caught live by both
    reviewers, independently, against a HEAD comparison build.)

    The actual text-after-Tab fix lives in a new `CommanderApp::raw_input_hook` (an `eframe::App`
    method eframe calls from `prepare_raw_input`, strictly *before* `egui::Context::begin_pass`
    resolves any focus move for the frame - unlike everything in step 1-6 above, which only runs
    after egui has already acted on the frame's raw input). While a dialog with a live text field
    is open, it finds the first event in the frame's *raw* batch that will actually move focus by
    the above predicate; if a real text-field edit (`is_text_field_edit_event`) follows it later
    in the same batch, everything from that point on - the edits, and any trailing Enter - is held
    back in a new `AppState::deferred_dialog_focus_move_events` queue and replayed verbatim at the
    front of the *next* frame's raw input, before `begin_pass` ever sees it. Only ever one
    focus-move key's worth of trailing events is held back per frame (not everything after the
    first match blindly), so a batch with several Tab/Shift+Tab presses serializes into one
    focus-move-plus-its-own-trailing-edits per frame rather than risking disagreeing with egui's
    own "only the last Tab in a raw batch is honoured" rule. A held-back trailing Enter is not
    resolved specially here; once replayed, it flows through steps 1-6 above unchanged (which can
    defer it *again* if a text edit still precedes it that frame - at most one extra frame beyond
    the usual case). The queue is cleared by the same `confirm_dialog`/`cancel_dialog`/
    `replace_dialog` chokepoints `pending_dialog_enter` already uses, plus by `raw_input_hook`
    itself discarding it outright (not replaying it into the main window or an unrelated dialog)
    whenever no dialog is open, or the dialog now open has no live text field, *before* it would
    otherwise splice the held events in. This mechanism never touches pure-button dialogs
    (`Dialog::ConfirmDelete`/`ConfirmExit`) - nothing there for a held-back event to misapply to,
    and holding back a Space on a newly-focused button would wrongly delay a case that must stay
    same-frame - those keep relying solely on steps 1-6's existing Enter-defer logic, unchanged.
    `pending_dialog_enter_wrap_grace_used` was renamed `dialog_enter_focus_grace_used` and
    generalized into `resolve_dialog_enter_with_grace`, called only from step 1's deferred path
    (never from step 4's immediate path, which keeps resolving via the original no-grace rule - a
    dialog that has never been drawn once still needs its first Enter resolved against the
    hardcoded default without an extra frame of delay).

    Known, logged, non-blocking gaps left open by this task (not regressions - both already
    present at HEAD): a second focus-move key in the same batch with *no* text edit after the
    first one still only moves focus once per frame, since the hold-back above only triggers when
    a text edit follows (Finding 50/T151); and Create directory/Transfer/Credentials compute
    their OK-enabled state from the text field's value *before* the current frame's own edit
    applies, so a same-batch `[name, Tab, Enter]` from an empty field can skip a stale-disabled OK
    straight to Cancel (Finding 49/T150) - a third instance of the same "read before this frame's
    edit has landed" root cause as Findings 9 and 32/33, via a disabled-button-skip rather than a
    text or focus race.
  - **Settings window.** In `settings_view::show_window`, before Enter is consumed, read
    `focused_button(&child_ctx, settings_buttons_scope())`. When Enter is consumed and that is
    `Some(DialogButton::Cancel)`, the outcome is Cancel; otherwise Enter is OK as before.
- **Window geometry (F33).**
  - **`WindowSettings::normal()`** is Some only when `x`, `y`, `width`, `height` and `dpi` are
    all Some, `100 <= width, height <= 100_000`, `48 <= dpi <= 960` and
    `-1_000_000 <= x, y <= 1_000_000` (F33.3).
  - **`title_bar_rect(p)`**: `left = x`, `top = y`, `right = x + round(width * dpi / 96)`,
    `bottom = y + round(32 * dpi / 96)`, computed in `i64` and clamped into `i32`.
  - **Tracking.** `GeometryTracker::observe(info, zoom)`, called by `CommanderApp::frame` on
    pass 0 of every root frame with `ctx.input(|i| i.viewport().clone())` and
    `ctx.zoom_factor()`:
    1. `minimized == Some(true)`, `fullscreen == Some(true)` or `maximized == None`: change
       nothing.
    2. `maximized == Some(true)`: set `maximized = true` and keep the placement.
    3. `maximized == Some(false)`: set `maximized = false`. If `outer_rect`, `inner_rect` and
       `native_pixels_per_point` are all Some, with `ppp = zoom * native`, compute
       `x = round(outer.min.x * ppp)`, `y = round(outer.min.y * ppp)`,
       `width = round(inner.width() * zoom)`, `height = round(inner.height() * zoom)` and
       `dpi = round(native * 96)`. Store them only if the result passes `normal()`; otherwise
       keep the previous placement.
  - **Saving.** `on_exit`: if a tracker is installed, call
    `state.save_window_settings(tracker.current())`. `save_window_settings(w)`: if
    `w == settings.window`, do nothing. Otherwise set `settings.window = w` and, when
    `settings_location` is Some, `save_to` it and ignore an error (F17.7). `confirm_settings`
    copies `self.settings.window` into the new settings, as it does for bookmarks and the
    history, so OK can never undo it.
  - **Restoring (main.rs, `#[cfg(windows)]`, before `run_native`).** With `saved =
    settings.window` (loaded above it):
    - `if let Some(size) = startup_size_raw(&saved) { native_options.viewport.inner_size =
      Some(size) }` - set directly on `NativeOptions`, **before** `run_native` is called, not from
      inside the `window_builder` hook below (T116 MAJOR 1, code reviewer, re-review of T116):
      eframe's own `viewport_builder` (`native/epi_integration.rs`) clamps whatever
      `NativeOptions.viewport.inner_size` already holds to the largest connected monitor's *full*
      size (taskbar included) **before** it ever calls the `window_builder` hook, so this ordering
      is what keeps that upfront clamp running in the ordinary (on-screen) case. Computing this
      raw size needs no Win32 monitor call, so, unlike the hook below, it is safe before the event
      loop exists;
    - `if should_request_maximized_at_creation(&saved) { native_options.viewport.maximized =
      Some(true) }` - T125 (UX review Finding 34) narrowed this from the unconditional `if
      saved.maximized { ... }` an earlier version had here: requesting `maximized` up front made
      winit's own window-creation code (egui-winit's `apply_viewport_builder_to_window` calling
      `set_maximized(true)` on the still-hidden window, then winit's own `apply_diff` reacting to
      it) call Win32 `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)` (both of which show the
      window) before `SW_HIDE` hid it again, all before the GPU device for this window even
      exists - a blank window visibly flashed on screen on *every* launch with a saved maximized
      window, confirmed live (see "Capture-verification method" below). `should_request_
      maximized_at_creation(saved)`: `saved.maximized && saved.normal().is_none()` - `true` only
      when there is no usable saved placement for the window to be created at non-maximized first
      (see "`startup_fix`" below for what replaces the up-front request in every other case); pure,
      unit-tested in isolation (`main.rs`'s own `if` has no test harness of its own to drive).
      MAJOR (review round 2, T125): without this one remaining case, a settings file with
      `maximized = true` but no usable `x`/`y`/`width`/`height`/`dpi` would never open maximized at
      all - `startup_fix`/`should_cloak_at_creation` (below) both require a usable `saved.normal()`
      placement before they do anything, so there would be nothing left to request it at all
      (F33.3: "`maximized` is used on its own either way").
    - `native_options.window_builder = Some(Box::new(move |b| { let b = match
      startup_position(&saved, &rect_on_any_monitor, &primary_monitor_work_area) { Some(p) =>
      b.with_position(p), None => b }; let cap = fallback_size_clamp(&saved, &rect_on_any_monitor,
      &primary_monitor_work_area); match narrow_inner_size(b.inner_size, cap) { Some(size) =>
      b.with_inner_size(size), None => b } }))`. Both calls are made from inside this one hook, not
      directly on `native_options.viewport`, since both need Win32 monitor calls that are only safe
      once the event loop exists, so the process is DPI aware there (2.31). `fallback_size_clamp`
      only returns `Some` in F33.7's off-screen fallback case (T116), so `narrow_inner_size`
      *narrows* whatever `b.inner_size` eframe's own upfront clamp already put there only in that
      case, and is a **true no-op** - not merely a cap that happens not to bind - everywhere else,
      including the ordinary on-screen case. `narrow_inner_size` is pulled out as its own function
      (T116 review, MINOR 2, code reviewer) purely so a unit test can call the real narrowing logic
      instead of a copy of it. T125: whenever there IS a usable saved placement, this is also what
      places a saved-*maximized* window now - the exact same request a saved non-maximized window
      already got - since creation itself is never asked to maximize in that case any more.
    - The title is left to eframe (`run_native`'s `"Commander"`), as today.
    - In the creation closure: `app.set_window_tracker(saved)` and
      `app.set_startup_fix(saved, rect_on_any_monitor)`, then (T125) `if
      should_cloak_at_creation(&saved) && set_window_cloaked(cc, true) { app.
      set_cloaked_at_creation() }` - see "Hiding the cloak-and-maximize cycle" below.
  - **`startup_size_raw(saved)`**: `normal()` mapped to `vec2(width, height)` (points equal logical
    pixels at start, when the zoom is 1), always unclamped. `None` with no usable normal
    placement (F33.3), which leaves `NativeOptions.viewport.inner_size` untouched so winit's own
    default size applies.
  - **`fallback_size_clamp(saved, on_screen, fallback_work_area)`**: the size **cap**, not the size
    itself, for `main.rs`'s `window_builder` hook to narrow `b.inner_size` with (T116, Finding 25).
    `None` (so the hook's narrowing step is skipped entirely) unless `normal()` is Some,
    `on_screen(title_bar_rect(p))` is false (F33.7's "monitor is gone" fallback) and
    `fallback_work_area()` returns `Some(MonitorWorkArea { rect, dpi })`; otherwise (usable
    placement, `on_screen` true) the on-screen case is deliberately left alone - F33.7's fallback
    clamp is scoped to the "monitor is gone" case only. The cap is `rect`'s width in logical
    pixels at `dpi` (`(rect.right - rect.left) * 96 / dpi`), minus 16 logical pixels (an 8-logical-
    pixel side-border allowance per side, T116 review MINOR 1 - winit's position is the window's
    *outer* corner, not its content's, so a width cap at the work area's full size would otherwise
    still land the content's right edge, and the window's own invisible resize border past it,
    outside the work area once placed at its left edge), for `x`; and that same work-area height
    minus 32 logical pixels (the title bar, `title_bar_rect`'s own constant - a plain `32`, not
    scaled, since a title bar's *logical* height does not change with the monitor's scale) for
    `y`; both floored at 100 logical pixels (`normal()`'s own minimum).
  - **`narrow_inner_size(current, cap)`**: `cap = None`: `current` unchanged (the true no-op the
    on-screen case relies on). `cap = Some`: `current.map(|s| s.min(cap)).unwrap_or(cap)` - `current`
    narrowed down to `cap` on each axis, or `cap` itself when `current` is `None`.
  - **`primary_monitor_work_area()`**: the primary monitor's work area and DPI, via
    `MonitorFromPoint(POINT { 0, 0 }, MONITOR_DEFAULTTOPRIMARY)` (Windows always places the
    primary monitor's top-left at `(0, 0)`), then `GetMonitorInfoW` for `rcWork` and
    `GetDpiForMonitor` (`shcore`, `MDT_EFFECTIVE_DPI`) for the DPI; `None` if any of the three
    calls fails. The primary monitor is `fallback_size_clamp`'s and `startup_position`'s fallback
    monitor because it is the closest a pure function can get, before the window exists, to the
    monitor `CW_USEDEFAULT` actually creates it on (the primary monitor or the monitor the app was
    launched from, 2.31).
  - **`startup_position(saved, on_screen, fallback_work_area)`**: with a usable normal placement
    (F33.3) whose strip touches a connected monitor (`on_screen(title_bar_rect(p))` true),
    `pos2(x * 96 / dpi, y * 96 / dpi)` (logical pixels at the saved scale, exact when the creation
    scale is the same). Otherwise, when `on_screen` is false (F33.7's fallback) but
    `fallback_work_area()` returns `Some(MonitorWorkArea { rect, dpi })` (T116 MAJOR 2, code
    reviewer, re-review of T116): that work area's own top-left, `pos2(rect.left * 96 / dpi,
    rect.top * 96 / dpi)` - **not** the stale saved position, and **not** left to winit's own
    default placement either, since Finding 25's own live repro measured that default
    (`CW_USEDEFAULT`) at physical (342, 342), an offset from the monitor's top-left rather than
    from its work area's, which on its own still pushed a correctly size-clamped window's bottom
    edge 342 physical pixels past the bottom of the work area. Every other case (no usable
    placement, or `on_screen` false with no fallback work area known): `None`.
  - **`startup_fix(saved, info, ppp, on_screen)`**: returns no command if `normal()` is None, or
    if `info.outer_rect` or `info.native_pixels_per_point` is None.
    - T125 (UX review Finding 34): the window is never already maximized at this point any more -
      `main.rs` only ever requests `maximized` up front when there is no usable saved placement for
      `startup_fix` to work from at all (`should_request_maximized_at_creation`, above), and in
      every other case creation places the window at its saved *normal* rect regardless of
      `saved.maximized`. So this function no longer reads `info.maximized` at all, and sends a
      single `Maximized(true)` command itself (not a multi-command re-maximize cycle - see below
      for why creating the window non-maximized from the start removed the need for one) whenever
      `saved.maximized` is true, alongside whatever position correction follows:
    - `on_screen(title_bar_rect(p))` is false (F33.7's off-screen case): no position to move to -
      `[Maximized(true)]` if `saved.maximized`, otherwise nothing.
    - Otherwise, with `target = pos2(x / ppp, y / ppp)`: if `|outer.min.x * ppp - x| > 2` or
      `|outer.min.y * ppp - y| > 2`, `OuterPosition(target)` first; then, if `saved.maximized`,
      `Maximized(true)` as well. So an on-screen, saved-maximized window can send
      `[OuterPosition(target), Maximized(true)]`, `[Maximized(true)]` alone (position already
      close enough), or - not maximized at all - just `[OuterPosition(target)]` or nothing.
  - **The fix runs once** - more precisely now (T125; see "Retrying when the first frame is
    incomplete" just below for the one exception), once it has actually computed something from a
    complete `ViewportInfo`. `CommanderApp` keeps it as an `Option`. On pass 0 of the first root
    frame whose info is complete enough (see below), `take()` it, compute the commands with
    `ctx.pixels_per_point()`, and send each with `ctx.send_viewport_cmd`. With no fix installed
    (tests by default, other platforms), nothing happens.
  - **Retrying when the first frame is incomplete (MAJOR, review round 2, T125).** An earlier
    version of this mechanism `take()`d the fix unconditionally the first time `frame` ran, even
    when that frame's info was incomplete (`outer_rect`/`native_pixels_per_point` missing - a
    safeguard against incomplete viewport info on any frame that does run `ui`, whatever the
    cause; this is *not* the minimized-window case, since eframe skips the `ui` pass entirely
    while minimized, running only `logic`, so `frame` never even executes then) - so a
    saved-maximized window whose very first frame happened to be incomplete was never maximized at
    all, ever, even once a *later* frame's info became complete: the fix had already been thrown
    away for nothing. Now, `frame`
    only `take()`s the fix on a frame whose info is incomplete when `saved.maximized` is false (in
    which case there is nothing to retry towards anyway, and this resolves exactly as before);
    when `saved.maximized` is true and the info is incomplete, both `self.startup_fix` and
    `cloak_state` (below) are left exactly as they were, so a later frame gets another chance at
    the same check - "runs once" now means "once, on the first frame whose info is complete enough
    to compute anything from" for a saved-maximized window, rather than "once, on literally the
    first frame, incomplete or not".
  - **Hiding the cloak-and-maximize cycle (T117/Finding 26, widened by T125/Finding 34).**
    `should_cloak_at_creation(saved)`: pure, platform-independent, `saved.maximized &&
    saved.normal().is_some()` - `true` whenever the window about to be created is going to need
    `startup_fix`'s first-frame `Maximized(true)` command, on-screen or off. T125 widened this from
    its first version (T117), which only answered `true` for the off-screen case
    (`!on_screen(title_bar_rect(p))` as an extra condition) - on-screen saved-maximized windows used
    to get `maximized` requested directly at creation instead (the mechanism T125 as a whole
    removed, per "Restoring" above), so only the off-screen re-maximize cycle needed hiding before;
    now that creation never requests `maximized` for any window with a usable saved placement,
    every saved-maximized launch needs the same hiding, not just the off-screen one. `main.rs`'s
    window-creation closure calls it with the same `saved` given to `set_startup_fix` (no `on_screen`
    parameter any more - T125 also dropped it from this function's own signature, since it no
    longer affects the answer), and only when it returns `true` AND `set_window_cloaked(cc, true)`
    (Windows only) itself returns `true` (cloaking actually succeeded) does it call `app.
    set_cloaked_at_creation()` - if cloaking failed, the state machine below is never armed, and the
    window falls back to the old (merely cosmetic) flash rather than being armed for an uncloak
    that would never be needed. `set_window_cloaked<H: HasWindowHandle>(handle, cloaked) -> bool`:
    resolves `handle.window_handle()?.as_raw()`, returns `false` (no-op) unless it is
    `RawWindowHandle::Win32(Win32WindowHandle { hwnd, .. })`; otherwise calls
    `DwmSetWindowAttribute` (`#[link(name = "dwmapi")]`, added to the same private `win` module
    below) with `DWMWA_CLOAK` (13) and a `BOOL` (`i32`) `pv_attribute`, returning `true` only when
    the returned `HRESULT` is `>= 0`. Cloaking (`cloaked = true`) hides the real window from the
    user while leaving Win32's own shown/activated bookkeeping untouched, so the
    `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)` call winit's `apply_diff` makes for
    `startup_fix`'s `Maximized(true)` command can run - and leave the window activated - without
    anything appearing on screen; this is why a cloak, not a `ViewportCommand::Visible` bracket, is
    the fix (see F33.7's own "T117, Finding 26" bullet for the regression that bracket caused - a
    real `Visible`/`ShowWindow`-based hide/show cycle lost Commander the OS foreground/keyboard
    focus on every launch, measured 0/12 vs 10/12 against the pre-T117 baseline).
    `CommanderApp::set_cloaked_at_creation()` sets a new `cloak_state: CloakState` field to
    `CloakState::WaitingForFix` (`CloakState` also has `NotCloaked`, the default,
    `WaitingForResize { stale_size: Option<Vec2>, entered_at: f64, confirmed_at: Option<f64> }`,
    and `ReadyToUncloak`). `CommanderApp::frame`, on the same pass-0 `take()` as "the fix runs
    once" above, advances `WaitingForFix` to `WaitingForResize` the instant it actually `take()`s
    `startup_fix` - whether or not that produced any command (a window cloaked at creation must
    eventually be uncloaked even if the fix that finally fired sent nothing) - capturing that same
    frame's own `inner_rect` size (if any) as `stale_size`, that same frame's own wall-clock time
    (`ctx.input(|i| i.time)`) as `entered_at`, and `None` for `confirmed_at`, and calls `ctx.
    request_repaint()` on that same transition, so a later frame is guaranteed to run rather than
    depending on some other repaint trigger that might not fire. MAJOR (review round 2, T125): a
    frame whose info is incomplete, while `saved.maximized` is true, does *not* trigger this
    transition any more either (see "Retrying when the first frame is incomplete" above) -
    `cloak_state` stays `WaitingForFix`, and the window stays cloaked, until whatever later frame
    actually fires the fix is the one that advances it; this is also what keeps that later firing
    invisible, which advancing (and so uncloaking) on the earlier, incomplete frame would not have.
    `WaitingForResize` (MAJOR, live re-verification, T125 round 2, Finding 34's own residual
    flash): the first round of this fix shipped with `frame` advancing straight from
    `WaitingForFix` to `ReadyToUncloak` on the very frame it took the fix, and `logic` uncloaking
    one frame later. Live high-frame-rate re-verification (same method as "Capture-verification
    method" below) found a second, smaller flash survived that: for about 28-35 ms right at the
    moment the window was uncloaked, the screen showed the already-resized maximized title
    bar/frame, but the *client area* still showed the stale, normal-size content pinned in a
    corner (roughly 1200x820 px out of a 3840x2160 screen), the rest pure black. Root cause:
    `ViewportInfo.maximized` flipping to `Some(true)`, and the real window actually being resized,
    happens a frame *before* that frame's own content has been rendered and presented at the new,
    larger size - "the command was sent and applied" is not the same fact as "a frame painted at
    the new size has reached the screen" - so uncloaking one frame after the fix fired was still
    one frame too early. Round 2's own fix put `WaitingForResize` between `WaitingForFix` and
    `ReadyToUncloak`, holding `stale_size` (the pre-maximize `inner_rect` size as of the
    fix-taking frame, `None` if that frame had none), and advanced straight to `ReadyToUncloak`
    on the first later frame whose own `resize_confirmed(info, stale_size)` (below) returned
    `true` - `false` unless `info.maximized == Some(true)` AND `info.inner_rect` is `Some` with a
    size that has visibly changed from `stale_size` (more than a 1-point rounding epsilon; `true`
    outright if `stale_size` was `None`, since there is nothing stale left to compare against).
    MAJOR (live re-verification, T125 round 3, Finding 34's own residual flash, found *still*
    reproducing on 7/7 launches against round 2's fix): "one frame after `resize_confirmed` first
    returns `true`" is still the wrong unit, for the same underlying reason "one frame after the
    fix fired" already was in round 2 - eframe's own frames are not vsync-paced (confirmed live,
    frames arriving as little as ~2.5ms apart), so a frame boundary is not a reliable proxy for
    "DWM has actually composed and presented that frame to the screen" either way. Live
    experiments: holding the uncloak a FIXED FRAME COUNT after confirmation still flashed in 5/9
    runs; holding it a fixed 50ms OR 150ms WALL-CLOCK delay after confirmation gave 0/3 flashes in
    both. Also live-confirmed in this same round: `resize_confirmed` has no guarantee of *ever*
    returning `true` at all - a saved window whose normal size already equals its monitor's
    maximized client area (e.g. a saved placement that exactly matches the monitor's full work
    area) never sees `inner_rect` visibly change, so round 2's fix, with no fallback, left the
    window cloaked - completely invisible, with typed keystrokes still reaching it - forever
    (confirmed cloaked 8+ seconds while holding foreground, no recovery short of killing the
    process).
    Round 3's fix: `WaitingForResize` now also carries `entered_at` (the wall-clock time this
    state was entered, above) and `confirmed_at` (the wall-clock time `resize_confirmed` first
    returned `true`, `None` until then). On every later pass-0 frame while `cloak_state` is
    `WaitingForResize` (a plain `else` arm alongside "the fix runs once" `if let Some(fix) = &self.
    startup_fix` check above, since `self.startup_fix` is `None` by then), `frame` calls
    `advance_waiting_for_resize(info, stale_size, entered_at, confirmed_at, now)` (`now`, like
    `entered_at`, is `ctx.input(|i| i.time)`), a pure function that returns the next `CloakState`,
    checked in this order:
      1. `info.maximized == Some(false)` (the window stopped being maximized altogether while
         waiting - e.g. Win+Down, or Restore from the cloaked taskbar entry, during the short
         `WaitingForResize` window; reasoned, not live-tested): there is no resize confirmation
         left to ever come, so this returns `ReadyToUncloak` immediately, without waiting out
         either bound below for nothing.
      2. `resize_confirmed` has returned `true` (now, or on some earlier frame this same
         `WaitingForResize` spell, i.e. `confirmed_at` already `Some`) AND at least
         `RESIZE_SETTLE_DELAY` (80ms; live experiments found 50ms sufficient, this adds margin)
         of wall-clock time has passed since the frame it first did: returns `ReadyToUncloak`.
      3. At least `MAX_RESIZE_WAIT` (400ms; comfortably above `RESIZE_SETTLE_DELAY` so the
         ordinary successful-confirmation path never needs it) of wall-clock time has passed
         since `entered_at`, regardless of whether `resize_confirmed` ever returned `true`:
         returns `ReadyToUncloak` anyway - the unconditional fallback that guarantees the window
         can never stay cloaked (invisible) forever, falling back at worst to the plain, merely
         cosmetic flash this mechanism exists to avoid.
      4. Otherwise: still `WaitingForResize`, with `confirmed_at` set to `now` the first time
         `resize_confirmed` returns `true` (left as it was, `None` or `Some`, every other time).
    `frame` then requests a repaint bounded by exactly the wall-clock time remaining until the
    next point that needs re-checking at (the end of `RESIZE_SETTLE_DELAY` since `confirmed_at`, or
    the end of `MAX_RESIZE_WAIT` since `entered_at`, WHICHEVER COMES FIRST - T125 round 4, code
    review MINOR 1: once `confirmed_at` is `Some`, taking the settle delay alone, rather than the
    smaller of the two, could schedule the next check past `MAX_RESIZE_WAIT` itself for a late
    confirmation) when still `WaitingForResize` - this scheduling, unlike the state advance it is
    paired with, is re-issued on EVERY pass of the frame, not gated to pass 0 - see "Repaint-
    scheduling must survive a discard pass" below for why that distinction is what actually makes
    the guarantee true, so the `MAX_RESIZE_WAIT` bound in particular is guaranteed to fire even
    with no other repaint trigger in the meantime. The transition TO `ReadyToUncloak` itself - the
    first pass-0 frame `advance_waiting_for_resize` actually returns it on - instead gets an
    immediate `ctx.request_repaint()`, issued exactly once, right at that pass-0-gated state-
    advance call site - same guarantee as the `WaitingForFix` transition above - and deliberately
    NOT re-issued on every later pass while `cloak_state` remains `ReadyToUncloak` (T125 round 5,
    Finding 34 again, a regression in round 4's own fix found in code review: a version that re-issued it
    on every pass defeated `logic`'s own bounded 250ms retry-on-failure below, since the zero-
    delay `ctx.request_repaint()` in that same pass always overrides `logic`'s non-zero-delay `ctx.
    request_repaint_after(250ms)` call whenever the uncloak attempt itself fails, turning the
    intended bounded retry into a busy loop - exactly the thing the code comment next to that
    250ms call already warned a bare `request_repaint` would cause). This is safe without
    re-issuing because a zero-delay request survives a discard pass on its own, via egui's own
    `outstanding` repaint counter - see "Repaint-scheduling must survive a discard pass" below -
    which is exactly why the `WaitingForFix` transition's own zero-delay request already did not
    need the every-pass treatment `WaitingForResize`'s non-zero-delay scheduling needed. Either
    way, once `cloak_state` reaches `ReadyToUncloak`,
    that frame itself still gets to render and present before anything advances further, which is
    the whole point either way: uncloaking one frame after *that* frame, not one frame after the
    fix merely fired or `resize_confirmed` merely returned `true`, is what gets a frame actually
    painted at the new size in front of the cloak lifting - and, now, what a wall-clock delay
    (not just a frame boundary) actually confirms happened, except in the rare `MAX_RESIZE_WAIT`
    fallback case, where there is nothing further worth waiting for anyway.
    `eframe::App::logic` (`CommanderApp`'s `logic`, which - unlike `ui`/`frame` - is given a real
    `eframe::Frame`, and so a real window handle) checks, on pass 0 only, `cloak_state ==
    ReadyToUncloak`; if so, calls `(self.uncloak_window)(frame)` - a `fn(&mut eframe::Frame) ->
    bool` field on `CommanderApp`, defaulting to `real_uncloak_window` (a thin wrapper around
    `set_window_cloaked(frame, false)`), swappable in tests so they can drive the real `logic`
    trait method without a live Win32 window. Only on `true` (the uncloak genuinely succeeded)
    does it reset `cloak_state` to `NotCloaked`; on `false` it stays at `ReadyToUncloak` and calls
    `ctx.request_repaint_after(Duration::from_millis(250))`, re-issued on every pass of the frame
    (not gated to pass 0 like the uncloak attempt itself - same "Repaint-scheduling must survive a
    discard pass" reasoning below) so a failed uncloak retries on a bounded schedule rather than
    only if something else happens to wake the event loop again. The
    real `DwmSetWindowAttribute` call (both its cloak-at-creation and uncloak-in-`logic` uses)
    needs a real OS window and so its actual success/failure on a live window cannot be
    unit-tested headlessly - everything else (`should_cloak_at_creation`, `resize_confirmed`'s and
    `advance_waiting_for_resize`'s own pure logic - the latter unit-tested directly, covering the
    settle delay, the max-wait fallback with `resize_confirmed` never once returning `true`, and
    the un-maximized-while-waiting case, each in isolation - the `cloak_state` state machine's
    transitions including the pass-0-only and success-gated-reset rules, and the repaint-request
    timing, all driven through the real `eframe::App::logic`/`ui` trait methods via `eframe::
    Frame::_new_kittest()` and the `uncloak_window` test seam) is covered headlessly in
    `window_geometry.rs`'s and `ui/mod.rs`'s own test modules.
  - **Repaint-scheduling must survive a discard pass (MAJOR, code review, T125 round 4).** The
    two `ctx.request_repaint_after(...)` call sites above (the `WaitingForResize` scheduling in
    `frame`, and the failed-uncloak retry in `logic`) used to be gated to `ctx.current_pass_index()
    == 0`, the same guard as the STATE transition next to each. Direct empirical probing of egui
    0.36.2's own internals found this insufficient: `Context::begin_pass_repaint_logic` resets a
    viewport's `repaint_delay` back to `Duration::MAX` at the *start* of every pass (not only pass
    0) whenever `outstanding == 0` - true for any non-zero-delay `request_repaint_after` call,
    since only a zero-delay one (`request_repaint`) sets `outstanding = 1`. eframe's own winit
    integration (`native/run.rs`'s `UserEvent::RequestRepaint` handler) then only honours a
    captured request whose `RequestRepaintInfo::current_cumulative_pass_nr` still equals the
    viewport's current `cumulative_pass_nr` (`Context::cumulative_pass_nr_for`) or is exactly one
    less than it; anything older is dropped as "outdated". So a non-zero-delay request issued on
    pass 0 of a frame that goes on to run a further discard-and-repeat pass afterward (e.g.
    `ThemeSync`'s own theme change, a `Grid` starting a new grid, or a `Resize`-triggered sizing
    pass) was silently swallowed with nothing left to re-request it - if that frame happened to be
    the last one that ran while `WaitingForResize` (or the last failed-uncloak-retry frame), the
    window could stay cloaked until some unrelated input happened to arrive by chance, defeating
    the very guarantee these mechanisms exist to provide. (Zero-delay requests - `ctx.
    request_repaint()`, used for the `WaitingForFix`->`WaitingForResize` transition and once
    `ReadyToUncloak` - are unaffected: the `outstanding` counter survives the reset.) Fix: both
    `request_repaint_after` call sites are now re-issued fresh on EVERY pass of the frame
    (recomputed each time from that pass's own `ctx.input(|i| i.time)` and whatever `self.
    cloak_state` already is), while the STATE advance itself (`advance_waiting_for_resize`'s own
    call, and the uncloak attempt in `logic`) stays pass-0-gated exactly as before - only the
    scheduling needed un-gating. Proven by a new test, `eframe_frame_waiting_for_resize_survives_
    a_discarded_repeat_pass` (`ui/mod.rs`), which installs `ctx.set_request_repaint_callback`,
    forces a real discard-and-repeat pass (`ctx.request_discard`) on a frame running while
    `cloak_state` is `WaitingForResize`, and asserts a non-zero-delay callback invocation is still
    captured afterward with a `current_cumulative_pass_nr` eframe's own acceptance check above
    would actually honour. Also fixed in the same round: two tests asserted on `FullOutput.
    viewport_output[..].repaint_delay`, a field eframe's wgpu/winit integration never actually
    reads (only the `set_request_repaint_callback` callback drives a real wake-up) - both now
    assert via that callback instead; and one of those same tests' doc comments wrongly claimed
    `egui::ScrollArea` "unconditionally" requests a repaint every frame (it only does so for
    kinetic/scroll-animation reasons, or when `show_scroll_this_frame` changes between frames -
    which happened to be true in that test's own viewport-size-jump scenario, not unconditionally).
  - **Monitor check (Windows).** `rect_on_any_monitor(r)`: a private `#[link(name = "user32")]`
    `extern "system"` block with `MonitorFromRect(lprc: *const Rect, flags: u32) -> *mut c_void`
    and a `#[repr(C)] struct Rect { left, top, right, bottom: i32 }`; returns
    `!MonitorFromRect(&rect, MONITOR_DEFAULTTONULL /* 0 */).is_null()`. `// SAFETY:` the pointer
    is to a live local for the call. Its doc comment says it must only be called after the event
    loop exists (the hook, or a frame); before that the process may not be DPI aware yet.
    `primary_monitor_work_area()` (T116) extends the same private `win` module with
    `MonitorFromPoint(pt: Point, flags: u32) -> *mut c_void` and `GetMonitorInfoW(hmonitor: *mut
    c_void, lpmi: *mut MonitorInfo) -> i32` (both `user32`), plus a second
    `#[link(name = "shcore")]` block for `GetDpiForMonitor(hmonitor: *mut c_void, dpi_type: u32,
    dpi_x: *mut u32, dpi_y: *mut u32) -> i32`; same "only after the event loop exists" rule.
  - **Test seam.** No test creates a window or calls `rect_on_any_monitor`/
    `primary_monitor_work_area` except the Windows-only unit tests in T111/T116. Headless tests
    feed a `ViewportInfo` through `raw_input.viewports.insert(egui::ViewportId::ROOT, info)`, call
    `CommanderApp::frame`, read commands from
    `output.viewport_output[&egui::ViewportId::ROOT].commands`, and call `eframe::App::on_exit(&mut
    app)` directly. `on_screen` and `fallback_work_area` are closures or fns the test chooses.
  - **Capture-verification method (T125/Finding 34, recorded for future similar investigations).**
    The show/hide toggles this fix targets last single-digit-to-low-double-digit milliseconds -
    sub-frame at a typical 60 Hz/16.67 ms refresh - so confirming them live needs a capture method
    that samples faster than that. A first attempt (UX_REVIEW.md Finding 34's own T125 entry)
    found `ffmpeg`'s `ddagrab` (DXGI Desktop Duplication, fast enough in principle) **hangs
    indefinitely** with a plain/unbounded invocation in this sandboxed environment, and `gdigrab`
    (plain GDI `BitBlt`) is real-time-only and tops out around 5 fps regardless of requested
    framerate - far too slow to resolve a sub-frame flash either way. The method that actually
    worked: the same `ddagrab` input, but with a **hard `-t 3`** (3-second) duration limit on the
    `ffmpeg` command line - this avoids the hang entirely and still captures at a high enough
    frame rate to resolve the flash. Use this shape (bounded `-t`, `ddagrab`) for any future
    investigation that needs to confirm or rule out a sub-frame visual artifact live in this
    environment, rather than retrying an unbounded `ddagrab` call or falling back to the
    too-slow `gdigrab`.
- **Spacing invariant (F19.7).** F31 changes only the drive menu overlay's width (it can grow to
  fit a label, as F26.8 already lets it grow for icons). F32 and F33 draw nothing new. No
  `Style::spacing` field, margin, panel, column or row size changes.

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
- [x] T31 (F6): Movable settings file (user decision on Q22).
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
- [x] T27 (F8): UI glue for quick search. Extend `handle_keyboard` per 5.2 "Keyboard (F6-F8)" (Alt arming, text routing, `map_search_key`, Space swallowed while the search is open, `alt_fallback_char`). `panel_view` shows the F8.3 quick-search line in place of the active panel's status line, with the F8.6 suffix. For now the suffix uses the current error colour; T29 moves it to the palette. Headless egui tests that feed raw events through `handle_keyboard`: (a) Alt+C key event plus `Text("c")` opens the search with query `c`; (b) Alt+C with no text event uses the fallback; (c) Space while open adds to the query and does not mark; (d) Backspace with an empty query does not change directory; (e) an Alt+F4 key event starts nothing. Manual checks on Windows, recorded in the task report: Alt tapped alone does not open the system menu or leave the app stuck in menu mode, Alt+letter does not beep, AltGr characters (for example `[`, `\`, `$` on a Slovak/Czech layout) reach an open search, and Alt+F4 still closes the app (Q26). Deps: T26, T23.
- [x] T28 (F9): `theme.rs` model and settings integration.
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
    - OK after selecting `Dark` writes `active = "Dark"`;
    - then reopening, selecting `System` and OK writes `active = "System"` again.
  - Deps: T21, T22.
- [x] T29 (F9): Palette, OS-theme feed and colour wiring.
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
- [x] T30 (F9): The `Theme` section of `settings_view`: a theme combo (`System`, `Light`, `Dark`, then custom themes), `New` and `Delete` buttons, a name field for custom themes, and 14 role rows (label, `color_edit_button_srgb`, hex text). For `System`, `Light` and `Dark`, the colour buttons, the name field and `Delete` are disabled, with the F9.5 hint; for `System` the rows show the colours it currently resolves to (`colors(System, state.os_theme)`). The buttons change the draft through the `ThemeSettings` methods (`duplicate` gets `state.os_theme`, F9.4; `delete` moves the selection to `System`, F9.7), and `draft.selected` follows them. `tests/app.rs` cases (egui-free, changing `SettingsDraft` directly): OK with a duplicate or empty name, or a custom theme named `System`, keeps the dialog open with the F9.6 message; OK with `selected` set to a custom theme saves `theme.active` as its name and writes it to the tempfile settings location; Delete of the selected custom theme moves the selection to `System`, and OK then saves `active = "System"`; New with `System` selected and `os_theme = Dark` creates and selects `Dark copy`; Cancel after New/edit/Delete leaves `settings` unchanged. Manually check the live preview (F9.3/F9.5), including an OS switch while `System` is selected in the open dialog, and Esc in an open colour picker (F6.4). Deps: T29, T23.

### Tasks for F10-F18

Do these in the order listed. T32 (F13) comes first because the Settings and Queue windows
(T35, T40) and the whole-frame tests of T41 use its `ThemeSync` and `CommanderApp::frame`. T33
(F11) is independent of the other new features. The settings-related tasks (T34-T37) come before
the features that add settings (T38, T41). The strip (T39) comes before the Queue window (T40).
The command line (T42, T43) is last because it changes the keyboard routing the most.

- [x] T32 (F13): Atomic theme switching.
  - `ui/palette.rs` gets `ThemeSync` (`new`, `begin_pass`, `end_pass`) per 5.4 "Theme sync (F13)".
  - Move the body of `CommanderApp::ui` into `CommanderApp::frame(&mut self, ui: &mut egui::Ui)`, which takes no `eframe::Frame`. `ui` just calls it. This lets headless tests run whole frames with `ctx.run_ui(input, |ui| app.frame(ui))`.
  - `frame` feeds `os_theme`, calls `begin_pass` at the start and builds the `Palette` from its result, and calls `end_pass` as its last statement. Remove `last_theme`, the `request_repaint` in `apply_frame_theme`, and the end-of-frame "theme changed, repaint" check. `request_discard` replaces them.
  - `handle_keyboard` returns at once when `ctx.current_pass_index() > 0` (5.4 "Repeat passes").
  - Tests:
    - `ThemeSync` unit tests on a headless context, inside a `run_ui` pass: `begin_pass` with a theme other than the applied one applies it, and `ctx.will_discard()` is true; `begin_pass` with the applied theme leaves `will_discard()` false; `end_pass` with a theme other than `built_with` applies it and requests a discard.
    - Frame tests through `frame`, checking F13.2 on the output of the change frame, for (a) `settings.theme.active` changed from `Light` to `Dark` between two frames, and (b) `RawInput::system_theme` switching from `Some(Light)` to `Some(Dark)` with `System` active. The change frame has `num_completed_passes == 2`, and the next frame with no change has 1 (F13.3).
    - F13.4: an ArrowDown key event on a theme-change frame moves the cursor by exactly one row, and a Shift sweep (T24's sweep-test pattern) is not ended on a theme-change frame.
    - The T29 tests still pass. Adapt the ones that used `last_theme` or `apply_frame_theme`'s repaint.
  - Manual check: record the screen at 60 fps (for example with the Xbox Game Bar) while switching `Light`/`Dark` with Settings OK, changing the theme combo (live preview), editing a colour, pressing Cancel after a preview, and switching the Windows mode with `System` active. Step through the recording frame by frame: no frame mixes colours.
  - Deps: T30.
- [x] T33 (F11): Ctrl navigation keys: Ctrl+PageUp (parent), Ctrl+PageDown (open the cursor's directory) and Ctrl+\ (drive root). Scope extended by the user's decision on Q53.
  - `command.rs` gets `Command::GoRoot`. `panel.rs` gets `go_root` (F11.6, 5.3). `AppState::dispatch` runs `GoRoot` on the active panel and shows the F1.11 error on failure (5.4 "Ctrl navigation keys").
  - `map_key`'s Ctrl-only branch maps PageUp -> `GoUp`, PageDown -> `Enter` and Backslash -> `GoRoot`, next to the existing Comma -> `OpenSettings`. The Shift-only and plain branches do not change.
  - `map_key` unit tests (`src/ui/keys.rs`):
    - Ctrl+PageUp gives `GoUp`, Ctrl+PageDown gives `Enter`, Ctrl+Backslash gives `GoRoot`, each with `Modifiers::CTRL` and with `CTRL | COMMAND` (the mirrored Windows form, as the existing Ctrl+, test does);
    - Ctrl+Shift+PageUp, Ctrl+Shift+PageDown, Ctrl+Shift+Backslash, Ctrl+Alt+Backslash (AltGr), Alt+PageUp, Alt+PageDown and Alt+Backslash give `None`;
    - plain Backslash gives `None`; PageUp, PageDown, Shift+PageUp and Shift+PageDown are unchanged; Ctrl+Comma still gives `OpenSettings` (F11.4).
  - `tests/panel.rs` for `go_root`: from `<tmp>\sub` it lands on the tempdir's drive root with the cursor on row 0 and no marks; from `<root>\<first component of tmp>` (for example `C:\Users`) the cursor lands on that component's row (for example `[Users]`); at the drive root it changes nothing. These only list real directories and never write outside the tempdir.
  - Headless `handle_keyboard` tests in a tempdir tree:
    - Ctrl+PageUp in `<tmp>\sub` shows `<tmp>` with the cursor on `[sub]` (F11.1);
    - with a quick search open, Ctrl+PageUp closes the search and goes up (F11.3);
    - Ctrl+PageDown with the cursor on `[sub]` in `<tmp>` shows `<tmp>\sub` with the cursor on row 0 and the marks cleared; on a file row it changes nothing; on `[..]` it goes to the parent (F11.5);
    - with a quick search open on `[sub]`, Ctrl+PageDown closes the search and opens `sub` (F11.5);
    - Ctrl+\ in `<tmp>\sub` shows the drive root (F11.6);
    - with `Dialog::MkDir` open, Ctrl+PageUp, Ctrl+PageDown and Ctrl+\ change nothing (F11.3);
    - a Shift sweep is ended by each of the three keys (F11.3).
  - Manual checks, recorded in the task report: all three keys on a US layout and on a Slovak or Czech layout, where `\` is typed with AltGr. On those layouts, check which key (if any) gives Ctrl+\ (section 3 expects the key in the US `\` position) and that AltGr+`\` typed into the command line or a quick search is not taken as Ctrl+\. If no key gives Ctrl+\ on a layout, record it as a known limitation (the Q26 pattern); `cd \` still reaches the root.
  - Deps: T27.
- [x] T34 (F10): Settings state moves out of the modal dialog slot (egui-free part).
  - `AppState` gets `settings_window`, `settings_focus_request`, `pending_errors` and `show_error` (F10.6). `Dialog::Settings` is removed.
  - `Command::OpenSettings`, `confirm_settings`, `cancel_settings`, `current_theme` and `dispatch` follow 5.4 "Settings OK (F10, F14)". `confirm_dialog`/`cancel_dialog` open the next pending error when they leave no dialog open (5.4 "Errors from windows").
  - Until T35, `ui/mod.rs` shows `state.settings_window` as a non-modal `egui::Window` inside the main window (the F10.9 form), with the existing Settings content and its OK/Cancel buttons wired to `confirm_settings`/`cancel_settings`. Enter/Esc for Settings are not handled in this interim state. The Settings branch of `handle_keyboard`'s dialog path is removed.
  - Migrate every existing `Dialog::Settings` test in `tests/app.rs` and `src/ui/` to the new API, keeping the same assertions.
  - New `tests/app.rs` cases:
    - F10.2: `CursorDown` and F7 (`MkDir`) work while `settings_window` is `Some`;
    - F10.3: a second `OpenSettings` keeps the edited draft and sets `settings_focus_request`;
    - F10.6: with `Dialog::MkDir` open, a Settings OK whose save fails (settings folder under a file) shows its error only after MkDir is cancelled; two queued errors appear in order;
    - F6.3 through `cancel_settings`;
    - F10.7: `OpenSettings` is still ignored while a modal dialog is open.
  - Deps: T31.
- [x] T35 (F10): Settings as a native window.
  - `settings_view::show_window` shows the Settings viewport per 5.4 "Windows": the `settings_window` id, title `Settings`, inner size 560×640 and minimum 420×360, no window level (an ordinary top-level window, F10.1); content in a `CentralPanel`; `ThemeSync` `begin_pass`/`end_pass` in the callback; Enter/Esc from this viewport's own input, with the F6.4 popup exception using this viewport's `Popup::is_any_open`; the close button calls `cancel_settings`; `settings_focus_request` sends `ViewportCommand::Focus`.
  - Headless tests (embedded fallback): Ctrl+, opens Settings and a later ArrowDown event still moves the panel cursor (F10.2); Esc closes Settings without changing settings (the T23 test, updated); OK saves to a tempfile location and closes the window; a theme change made in the Settings content produces F13.2-conformant output in the same frame.
  - Manual checks, recorded in the task report: a real separate window that can be moved outside the main window, with its own taskbar button, that can go behind the main window (F10.1); typing and F-keys in the main window while Settings is open (F10.2); Ctrl+, brings Settings to the front with the draft kept (F10.3); the close button acts as Cancel, including the theme revert (F10.4); the live preview shows in both windows (F10.5); Esc in an open colour picker closes only the picker (F6.4); closing the main window closes Settings (F10.8; there is no confirmation before T41).
  - Deps: T34, T32.
- [x] T36 (F14): Settings tabs.
  - `app.rs` gets `SettingsTab` and `SettingsDraft::tab`, set to `General` when the window opens (F14.3). `confirm_settings` sets `tab` per F14.4.
  - `settings_view` gets the tab row and splits the content per F14.2. `General` gets the Settings file section (the `On close` group is added in T37). `Panels` gets Quick search (the `Drive selector` group is added in T37). `Theme` gets the theme editor. The error line and OK/Cancel sit below the scroll area on every tab (F14.1).
  - Tests:
    - `tests/app.rs` for F14.3 (a fresh open is on `General`; an edit on `Panels` and one on `Theme` are both saved by one OK) and F14.4 (a duplicate theme name switches to `Theme`; folder `cfg` switches to `General`);
    - headless render tests: `General` shows `Folder:` and no `Theme:` label; `Theme` shows `Theme:` and no `Folder:`; the error line is visible while `Panels` is selected.
  - Deps: T35.
- [x] T37 (F17, F18): The new settings.
  - `settings.rs` gets `GeneralSettings` (`confirm_exit`, default `true`), `DriveSelector` (default `Combo`) and `PanelSettings`, as `Settings::general` and `Settings::panels` (5.3 schema).
  - `settings_view`: the `General` tab gets the `On close` checkbox (F17.6), and the `Panels` tab gets the `Drive selector` radios (F18.1), both bound to the draft.
  - Tests:
    - `tests/settings.rs`: the defaults; a round trip; a file without `[general]` and `[panels]` loads the defaults; `drive_selector = "tiles"` and `confirm_exit = "yes"` make the file invalid (F18.7); the default settings write both tables;
    - `tests/app.rs`: OK after changing each of them writes the new values.
  - Deps: T36.
- [x] T38 (F18): Drive buttons.
  - `AppState` gets `drives` and `refresh_drives`. `select_drive` refreshes the list when it fails (F18.5).
  - `panel_view::PanelChrome` gets `drive_selector` and `drives`. Buttons mode draws the drive buttons in a `horizontal_wrapped` row above the path header (F18.2, F18.4), with the current drive's button selected and no other buttons in the row. A click is reported through `PanelOutput::drive_selected`, as the combo does. Combo mode is unchanged.
  - `ui/mod.rs` refreshes the list per 5.4 "Drive list", in buttons mode only.
  - Tests:
    - headless `panel_view` with a fake drive list `[C:\, D:\]`: buttons mode shows `C:` and `D:` and no combo; the button of the tempdir's drive is drawn selected; clicking the other button reports it in `drive_selected`; combo mode shows no buttons;
    - 26 fake drives in a panel about 300 px wide: the buttons use more than one row, and every button rect lies inside the panel (F18.4);
    - after a drive-button click, a Tab event still switches panels (F18.6).
  - Manual checks: real drives in both modes; plugging in a USB stick while another app is focused and then returning (F18.5); switching modes in Settings (F18.1).
  - Deps: T37, T8.
- [x] T39 (F15): One-line operations strip.
  - `JobMeta` gets `sources` and `destination` and is no longer `Copy`. `submit_job` takes a `JobMeta`, and the T16/T18/T20 call sites pass the dialog's sources and the resolved destination (5.4 "Job metadata").
  - `ops_strip::show` draws F15.2 as one row: the conflict prompt, else the running job, else the finished summary, then the `Queue: N` button at the right end, with ellipsized names. Add `OpsStripAction::OpenQueue` for `Queue: N` and for `Details`, wired to `state.open_queue_window()` (which only sets the flag until T40). Remove the strip's queued list and its collapsing error list.
  - Tests:
    - `queue_button_text(30) == "Queue: 30"` and `queue_button_text(0) == "Queue: 0"`;
    - headless: the strip's height with 0 queued jobs equals its height with 30 queued, and is one row (F15.1); with one job running and none waiting, the strip shows `Queue: 0` (F15.3); a pending conflict renders on one row; an errored summary shows `Details`, and clicking it returns `OpenQueue`;
    - `tests/app.rs`: `JobMeta` records sources and destination for copy (`IntoDir` and `As`), move, and delete (`destination` is `None`).
  - Deps: T20.
- [x] T40 (F16): Queue window.
  - `AppState` gets `queue_window`, `queue_focus_request`, `open_queue_window` and `close_queue_window`.
  - `ui/queue_view.rs`: the Queue viewport per 5.4 "Windows" (title `Queue`, 640×480, no window level), with the F16.2-F16.5 sections in a scroll area. Actions come back as `OpsStripAction` values and are applied like the strip's (Cancel, conflict answers, Remove = `cancel_job` on a queued id, Dismiss). Esc and the close button call `close_queue_window`. `ThemeSync` `begin_pass`/`end_pass` in the callback. No menu entry is added (F16.1).
  - Text helpers `job_title`, `from_line`, `to_line`, `bytes_line`, with unit tests: a copy with a destination, a delete with no `To:` line, and bytes with thousands separators.
  - Tests:
    - `tests/app.rs`: with a blocking dummy job running and three queued, `cancel_job` on the second queued id removes exactly that one, and `ops.queued.len()` becomes 2 (F16.3); `open_queue_window` twice sets `queue_focus_request`;
    - headless (embedded) render: 30 queued jobs give entries `1.` to `30.` in the window's content (F16.6); the empty-state text (F16.4); an errored summary lists every error (F16.5).
  - Manual checks: the separate window next to the main window during a large copy; live progress; answering a conflict in the Queue window clears it in the strip; Remove a queued job; the main window stays usable (F16.1).
  - Deps: T39, T35.
- [x] T41 (F17): Close confirmation.
  - `app.rs`: `Dialog::ConfirmExit`, `has_work_in_progress`, `on_close_requested`, `exit_approved`, `confirm_exit_message`, and `confirm_dialog`/`cancel_dialog` for `ConfirmExit`, per 5.4 "Close handling".
  - `dialogs.rs` renders `ConfirmExit`: title `Close`, the F17.2 or F17.3 text, the `Don't ask again` checkbox only when `in_progress` is false, and Yes and No. The default, focused button is No when `in_progress` is true and Yes otherwise (F17.5, 5.4 "Close handling" step 4).
  - `ui/mod.rs` does steps 1 and 5 of 5.4 "Close handling", and `handle_keyboard` gets the `ConfirmExit { in_progress: true }` Enter exception (5.4 "Keyboard (F10-F12)" step 2).
  - Tests:
    - `tests/app.rs`: every F17.11 example; F17.1 (a job paused at a conflict prompt, and a queued job with nothing running, both give the F17.2 dialog); F17.6 (`Don't ask again` ticked, then No: nothing is saved and the next close request asks again); F17.8 (a close request with `Dialog::MkDir` open replaces it); F17.9; F17.7 (a settings folder under a file makes the save fail, and the close is still approved);
    - headless: a frame whose `RawInput` carries a close request for the root viewport yields `ViewportCommand::CancelClose` in the output and opens the F17.3 dialog; a following Enter yields `ViewportCommand::Close`;
    - headless (F17.5): with a blocking dummy job running, a close request opens the F17.2 dialog; a following Enter closes the dialog, yields no `ViewportCommand::Close`, leaves `exit_approved` false and the job still running; a later Yes click approves the close.
  - Manual checks: the close button, Alt+F4 and taskbar Close, with and without a running copy; Enter in the "operation in progress" dialog keeps the app open; after closing during a large copy, the partly written destination file is gone (F17.5); `Don't ask again` survives a restart, and re-ticking it in Settings brings the question back (F17.6).
  - Deps: T37, T34, T32.
- [x] T42 (F12): `cmdline.rs` (egui-free): `parse` (the F12.4/F12.5 forms and the unknown-command message) and `resolve_cd_target` (F12.6, no disk access). Tests in `tests/cmdline.rs` for every F12.5 form and every F12.6/F12.9 path example that needs no disk: `cd..`, `cd\x`, `cd /D x`, quotes, `/`, `D:`, `D:x`, `..` past the root, the UNC error, the trailing `\`, the case kept as typed, and `cdx` and `dir` as unknown commands. Deps: T1.
- [x] T43 (F12): The command line.
  - `AppState` gets `command_line` and `run_command_line` (F12.4-F12.8: parse, resolve, check that the path exists and is a directory, then `change_dir`, or `go_up` when the target is the parent; errors through the Error dialog, with the text kept).
  - `ui/command_line.rs` draws the bar (prompt plus a `TextEdit` with id `command_line_id()`) between the panels and the strip (F12.1).
  - `handle_keyboard` gets the command-line steps from 5.4 "Keyboard (F10-F12)".
  - Tests:
    - `tests/app.rs`: F12.7, F12.8 and the disk-based F12.9 examples in a tempdir tree;
    - headless `handle_keyboard` tests: typing `c` with the panels focused focuses the field with the text `c` (F12.2); Space alone still marks and does not start it; Alt+C still starts a quick search; with the field focused, Delete opens no delete dialog and Backspace does not go up (F12.3); Tab switches panels and keeps the field's focus and text; Ctrl+PageUp goes up, Ctrl+PageDown opens the directory under the panel cursor, and Ctrl+\ goes to the drive root, each keeping the field's text and focus (F11.3, F12.3); Ctrl+A with the field focused is left to the field and dispatches nothing; Esc clears the field and removes its focus (F12.4); Enter with `cd sub` changes directory and clears the text.
  - Manual checks: AltGr `\` starts the command line on a Slovak/Czech layout; `cd` across drives; the error dialogs; the prompt follows Tab.
  - Deps: T42, T33.

### Tasks for the UX review (T44-T48)

These come from the first UX sweep (`docs/UX_REVIEW.md`, findings 1-5). The task IDs are the ones
the review assigned. Each task fixes how a feature that already exists reads on screen. No F
criterion changes, and the shared rules are in 5.5. Do them in the order listed: T45 reuses T44's
helper, and T48 uses T47's `contrast_ratio`. Every existing test must still pass. Where a test
says "visible", the text's or widget's rect must lie inside its clip rect in the frame output.

- [x] T44 (F1): Change path-header and command-line-prompt truncation to elide from the front (keep the trailing path component and, for the command line, the closing `>` always visible) instead of cutting the string's tail. Applies to both panel headers (F1.9) and the `cd` prompt (F12.1). (UX review finding 1.)
  - `format.rs` gets `ELLIPSIS`, `elide_path_front` and `cd_prompt` per 5.5 "Front elision of paths". `panel_view` draws the path header through `elide_path_front`. `command_line::show` draws `cd_prompt` in at most half the bar's width, and the field fills the rest.
  - Tests:
    - unit tests in `format.rs` with `fits = |s| s.chars().count() <= n` and `P = C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\src`:
      - `n = 200` gives `P` unchanged, with no `…`;
      - `n = 30` gives `…\scratchpad\testdir\src`;
      - `n = 12` gives `…\src`;
      - `n = 4` gives `…src`, and `n = 1` and `n = 0` both give `…`;
      - `P` with `dst` in place of `src`, at `n = 30`, gives `…\scratchpad\testdir\dst`. Two panels in sibling folders therefore never show the same header (the finding's reproduction);
      - `C:\` with `n = 3` is unchanged;
      - `D:\Projekty\žltý kôň\dokumenty` with `n = 16` gives `…\dokumenty` (whole characters, no panic);
      - `cd_prompt(P, ..)` gives `…\src>` with `n = 12` and `P` followed by `>` with `n = 200`. For every `n` from 0 to 70 the result ends with `>`.
    - headless (embedded) main-window frame, about 900×600:
      - setup: the left panel in `<tmp>\<long>\src` and the right panel in `<tmp>\<long>\dst`, where `<long>` is nested directories with long names, so that the full path is wider than a panel header. Keep the whole path under 240 characters;
      - the two header texts differ, start with `…`, end with `src` and `dst`, and each lies inside its panel's rect;
      - the command-line prompt ends with `src>`, and after a Tab event it ends with `dst>`;
      - with both panels in `<tmp>` itself (short enough to fit), the header shows the full path with no `…`.
  - Manual check: the finding's reproduction (two sibling folders under `AppData\Local\Temp`) at the default and maximized window size. Resize the window and check that the header and the prompt elide again as the width changes, and that the field stays visibly separate from the prompt.
  - Deps: T3, T8, T38, T43.
- [x] T45 (F15): Change the operations-strip conflict message (and the `Copy/Move finished` error-summary line, which truncates the same way) to elide long destination paths from the front so the file name stays visible, instead of truncating from the end. (UX review finding 2.)
  - `format.rs` gets `conflict_message` per 5.5. The strip uses it, measured against the width left after the five buttons and `Queue: N`. The Queue window keeps the full text, wrapped (F16.2).
  - Summary line: per F15.2 it reads `Copy finished with N error(s)` (or `Moving`/`Deleting` equivalents) and has no path in it. If the implementation puts a path there, elide that path the same way. Either way, the summary text, `Details`, `Dismiss` and `Queue: N` must all be fully visible (Q55).
  - Tests:
    - unit, with `D = C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\dst\file2.txt` and the T44 `fits`:
      - `n = 40` gives `"…\testdir\dst\file2.txt" already exists`;
      - `n = 200` gives the full `"<D>" already exists`;
      - for every `n` from 0 to 100, the result starts with `"` and ends with `" already exists`;
    - headless strip render about 800 px wide, with a pending conflict for `D`:
      - the conflict text contains `file2.txt` and ends with `already exists`;
      - the five buttons and `Queue: 0` lie fully inside the strip;
      - two conflicts in a row, for `...\dst\file1.txt` and then `...\dst\file2.txt`, render different texts;
    - at the same width, an errored summary with 3 errors shows `Copy finished with 3 error(s)`, `Details`, `Dismiss` and `Queue: 0` fully inside the strip.
  - Manual check: copy into a deep folder under `AppData\Local\Temp` so that it hits two conflicts in a row. Each prompt names its own file.
  - Deps: T39, T44.
- [x] T46 (F14): Fix the Settings window's tab content so the scroll area uses the window's actual free height (stop clipping it to a smaller region than is available) and so OK/Cancel and the error line stay outside the scroll area and pinned at the bottom, per F14.1. (UX review finding 3.)
  - `settings_view` lays out its content per 5.5 "Settings window layout", in both the native window and the embedded fallback.
  - Tests (headless, rendering the content in a `Ui` of a fixed size):
    - 560×640 (the F10.1 default), `Theme` tab, with a custom theme selected:
      - all 14 role rows are visible without scrolling, including the last two (`border` and `error_text`);
      - OK and Cancel are visible, and their bottom edges are within 16 px of the content's bottom edge;
    - at 560×640, OK's rect is the same on `General`, `Panels` and `Theme` (F14.1, "the same on every tab");
    - 420×360 (the F10.1 minimum), `Theme` tab:
      - the content overflows;
      - after a scroll event over the tab content (or after setting the scroll offset to the end), OK's and Cancel's rects are unchanged and still visible, and the last role row is now visible;
    - with `draft.error` set, the error line is visible directly above OK/Cancel on all three tabs, and its rect does not move when the content scrolls;
    - the T36 render tests still pass.
  - If the `Theme` tab is taller than the free height at 560×640 with egui's default fonts, report it in the task report. The criterion then becomes "the scroll area fills all of the free height". Do not change F10.1's window size without asking.
  - Manual check: at its default size, the native Settings window shows the whole `Theme` tab with no scrollbar. At the minimum size, scrolling moves only the tab content, and OK/Cancel stay at the bottom.
  - Deps: T36.
- [x] T47 (F18): Fix the selected/current drive button's label contrast in drive-buttons mode so the letter is legible against the `accent` fill. (UX review finding 4.)
  - `theme.rs` gets `contrast_ratio` and `ThemeColors::on_accent`, and `Palette` gets an `on_accent` field (5.5 "Text on an `accent` fill"). `visuals_for` does not change and must not set `selection.stroke`. `panel_view::drive_buttons_row` and `settings_view::show_tab_row` each take a `&Palette` and set `ui.visuals_mut().selection.stroke.color = palette.on_accent` on their own row's child `Ui` only, as the first statement inside their existing `horizontal_wrapped`/`horizontal` closure (5.5, "Mechanism"). The explicit-`RichText` alternative in 5.5 is allowed only if this cannot be made to work.
  - Revised after review. The first version of this task set `selection.stroke.color` to `on_accent` for the whole app in `visuals_for`, with a fallback for drive buttons "not drawn through egui's selected style". They are drawn through it (`selectable_label`), so that fallback never applied. The real problem was that the app-wide `Style` change also reached the focused `TextEdit` border and the progress-bar percentage text, which became nearly invisible (5.5 "Not global" and its revision note). If the global version is already in the tree: remove the `visuals_for` assignment and its comment, replace the T29 mapping-test assertion that it equals `on_accent` (see the tests below), and move the colour to the two rows.
  - Tests:
    - unit tests in `tests/theme.rs`:
      - `LIGHT.on_accent()` is `#FFFFFF` and `DARK.on_accent()` is `#181818`;
      - `contrast_ratio(on_accent, accent) >= 4.5` for both;
      - `contrast_ratio` of black and white is 21 (±0.01), and of a colour with itself is 1;
      - a custom theme with Light's values but `accent = #FFFF00` gives `#1A1A1A` (`text`);
    - `Palette::from(&LIGHT).on_accent` is `#FFFFFF` and `Palette::from(&DARK).on_accent` is `#181818`;
    - in T29's mapping test: `visuals_for(&LIGHT).selection.stroke == egui::Visuals::light().selection.stroke` and `visuals_for(&DARK).selection.stroke == egui::Visuals::dark().selection.stroke`. This is the guard against the global override coming back;
    - headless `panel_view` in buttons mode, with the T38 fake drive list (which includes the tempdir's drive), in Light and in Dark: the selected button's label is painted in `on_accent`, and the other button's label in `text`;
    - in that same frame, after `panel_view::show` returns, both the calling `Ui`'s `visuals().selection.stroke.color` and `ctx.style().visuals.selection.stroke.color` still equal `visuals_for(theme).selection.stroke.color` (the override does not leak out of the row);
    - headless Settings content (the T36/T46 render helper), in Light and in Dark: the selected tab's label is painted in `on_accent`, and the other two tab labels in `text`;
    - headless command line (`command_line::show`) with its field focused, in Light and in Dark, after `apply_theme`: the field's border is stroked in `visuals_for(theme).selection.stroke.color`, not in `on_accent` (the focused-`TextEdit` regression);
    - the existing T29 tests still pass, so the cursor row text is still `cursor_text` and marked rows are still `marked_text`.
  - Manual check: buttons mode with `Light`, `Dark` and a custom theme; the selected letter reads at normal size, and the selected Settings tab's label is legible. Then check that nothing else changed from before T47: the focused command line and a focused dialog field (for example F7 Create directory) show a clearly visible focus border, and the percentage on the ops-strip progress bar is readable at the start of a large copy.
  - Deps: T38, T29.
- [x] T48 (F1): Increase the contrast between the panel list's scrollbar thumb and its track so scroll position and the fact that the list is scrollable are visible at a glance. (UX review finding 5.)
  - `panel_view` sets the table-scope overrides from 5.5 "Panel scrollbar".
  - Tests:
    - unit: `contrast_ratio(muted_text, background) >= 3.0` for LIGHT and DARK;
    - headless `panel_view` with 47 entries in a panel about 300 px tall, in Light:
      - at the table's right edge, inside the width F1.7 reserves for the scrollbar, the frame output has a rect filled with `background` (the track) and a shorter rect inside it filled with `muted_text` (the thumb);
      - with the cursor on row 0, the thumb's top is at the track's top (±2 px);
      - after End, the thumb's bottom is at the track's bottom (±2 px);
    - with 5 entries (no overflow) there is no thumb rect;
    - widgets outside the table keep `widget_background` (for example the command-line field), and the F1.7 column shift is unchanged (the existing T7 checks).
  - *Later change (T51, Q68):* the track is now `list_background`, not `background`. T51 updates the track-colour expectation in the test above. T48 stays done.
  - Manual check: a folder with about 50 files in `Light`, `Dark` and a custom theme. The thumb is visible at a glance, follows the position, and can be dragged.
  - Deps: T7, T29, T47.

### Tasks for F19 (T49-T51)

Do these in the order listed, with T54 (below) done between T49 and T50. T49 is colours only.
T50 sets the app-wide radii. T51 rounds the
panel table area and checks that nothing moved. The open questions (section 11, Q60-Q66) each
change only a constant, a table value or a test expectation, so the tasks can go ahead on the
stated assumptions. Every existing test must still pass, except where a task says it is updated.

- [x] T49 (F19): Refreshed built-in palettes and the `Warm Paper` built-in.
  - `theme.rs`:
    - give `LIGHT` and `DARK` the F19.1 values, and add `WARM_PAPER`;
    - `BUILTIN_THEMES` gets three entries, with `Warm Paper` appended (5.6 "The third
      built-in");
    - update the doc comments that assume two built-ins (`BUILTIN_THEMES`, `ThemeSel`,
      `validate_names`), and the `Delete` comment in `settings_view`.
    No logic change is expected in `find`, `name`, `colors`, `duplicate`, `delete`,
    `validate_names`, `os_builtin` or the Theme combo. If any code assumes exactly two entries,
    change it to iterate `BUILTIN_THEMES`.
  - Tests (`tests/theme.rs` unless noted):
    - replace the F9.2 value test with the F19.1 table, for every role of all three constants;
    - `BUILTIN_THEMES == [("Light", LIGHT), ("Dark", DARK), ("Warm Paper", WARM_PAPER)]`;
    - `os_builtin` is unchanged: `Dark` -> `Builtin(1)`, and `Light`/`Unknown` -> `Builtin(0)`.
      `colors(System, Dark) == DARK`, `colors(System, Light | Unknown) == LIGHT`, and it is never
      `WARM_PAPER`;
    - `find("warm paper")` and `find("WARM PAPER")` give `Some(Builtin(2))`.
      `name(Builtin(2)) == "Warm Paper"`. `colors(Builtin(2), os) == WARM_PAPER` for every `os`.
      A file with `active = "Warm Paper"` loads with `active_sel() == Builtin(2)` and round-trips;
    - `duplicate(Builtin(2), Unknown)` gives `Warm Paper copy` with the `WARM_PAPER` values, and
      a second call gives `Warm Paper copy 2`;
    - `validate_names` with a custom theme named `warm paper` gives
      `A theme named "warm paper" already exists`;
    - `delete(Builtin(2))` returns `Builtin(2)` and changes nothing;
    - F19.4: every contrast check in the table, for all three built-ins (iterate
      `BUILTIN_THEMES`), with the minimums shown. One exception, until Q61 is decided: `on_accent`
      on `accent` is checked against 4.5 only for `Dark` and `Warm Paper`, with a comment that
      points to Q61. The exact `on_accent` values (`#FFFFFF`, `#20232B`, `#FFFDF8`) are asserted
      for all three. The existing T47 (4.5:1) and T48 (3:1) built-in tests change to iterate
      `BUILTIN_THEMES`, with the same exception;
    - `ui/palette.rs` unit tests: `visuals_for(&WARM_PAPER).dark_mode` is false. The T29 mapping
      test and the T47 `selection.stroke` guard also run for `WARM_PAPER`. The
      `Palette::from(..).on_accent` expectations are updated (Dark: `#20232B`);
    - `tests/app.rs` (tempfile settings location): selecting `Builtin(2)` in the draft and
      pressing OK writes `active = "Warm Paper"`. With that active, `current_theme()` is
      `WARM_PAPER` for `os_theme` `Dark` and for `Light`;
    - headless Settings content (the T36/T46 helper), `Theme` tab, with
      `draft.selected = Builtin(2)`:
      - the F9.5 hint is shown;
      - `Delete` is disabled;
      - the name field shows `Warm Paper` and is disabled;
      - at 560×640 all 14 role rows are still visible (T46);
    - headless F13.2-form test: in a frame where the theme being shown changes from `Light` to
      `Warm Paper` (OK in Settings), the output has `WARM_PAPER`'s `background` and
      `list_background` fills and none of `LIGHT`'s;
    - existing tests that hard-code pre-F19 built-in values change to the F19.1 values, for
      example `LIGHT.on_accent()` and `Palette::from(&DARK).on_accent`. Tests that use old hex
      strings only as arbitrary custom-theme input (for example F9.12's `#1E1E1E`) stay as they
      are.
  - Manual checks:
    - each of the three built-ins, and `System` with Windows in dark mode and in light mode;
    - in each theme, the selected drive button's label and the selected Settings tab's label are
      legible;
    - in `Warm Paper`, the F8.6 no-match suffix and an operations-strip error summary are
      readable.
  - Deps: T48.
- [x] T50 (F19): App-wide corner radii.
  - `ui/palette.rs`: add `CONTAINER_RADIUS` and `CONTROL_RADIUS`. `visuals_for` sets the five
    widget-state `corner_radius` fields to `CONTROL_RADIUS`, and `window_corner_radius` and
    `menu_corner_radius` to `CONTAINER_RADIUS`, for every theme (5.6 "Radii in `visuals_for`").
    Update its doc comment: F9.10 now holds "for colours".
  - `ops_strip.rs` and `queue_view.rs`: every `ProgressBar` gets
    `.corner_radius(CONTROL_RADIUS)`. Nothing else about them changes.
  - No other file sets a radius, and nothing touches spacing (F19.7).
  - Tests:
    - unit: for `LIGHT`, `DARK`, `WARM_PAPER` and a custom theme (Light's values with
      `accent = #FFFF00`), `visuals_for` gives `CornerRadius::same(CONTROL_RADIUS)` on all five
      widget states and `CornerRadius::same(CONTAINER_RADIUS)` for window and menu. Its
      `selection.stroke` still equals the base value (the T47 guard);
    - unit: `apply_theme` sets the radii on both style slots, and leaves `Style::spacing` equal
      to what it was before the call;
    - headless frame with `Dialog::MkDir` open:
      - the modal's frame shape (filled with `dialog_background`) has the container radius;
      - its OK button's and text field's shapes have the control radius;
    - headless frame: the menu bar's `Settings` button shape and the command-line field's frame
      shape have the control radius;
    - headless operations strip with a running job that has progress: the progress bar's
      background shape has the control radius, not half its height;
    - headless Settings content, `Theme` tab: the selected tab's `accent` fill has the control
      radius, and the T47 label-colour test still passes.
  - Deps: T49.
- [x] T51 (F19): Rounded panel table area, and the spacing check.
  - `panel_view::show` paints the table area with the container radius and then, after
    `table.body` returns, the bottom-corner mask (5.6 "Panel table area").
  - Revised after UX review (Q68, decided in this document). The same change also makes these
    two fixes. Both are required:
    - track colour: in the table-scope overrides (5.5 "Panel scrollbar"), `extreme_bg_color` is
      `palette.list_background` instead of `palette.background`. Nothing else in that block
      changes, including the `TableBody::ui_mut()` restore;
    - clip: directly after the `list_background` fill and before `TableBuilder::new(ui)`, call
      `ui.shrink_clip_rect(list_rect)` (or an equivalent that clips everything the table paints
      to `list_rect`). Then the 4 px `egui_extras` row-background overhang cannot show past the
      rounded bottom-left corner (5.6 "Clip the table to its area"). This changes painting only,
      not layout.
    The mask code itself does not change. The thumb end being trimmed by the corner when it
    reaches the bottom is accepted (5.6 "The thumb at the very bottom").
  - Tests:
    - headless `panel_view` in Light, with 47 entries and the cursor on the last entry (after
      End). The frame output contains:
      - the `list_background` fill shape, with `CornerRadius::same(CONTAINER_RADIUS)` and the
        table area as its rect;
      - after the last row's shapes, a stroke shape in `background` with the same rect and
        radius, `StrokeKind::Outside`, a width of at least 0.42 × `CONTAINER_RADIUS`, and a clip
        rect that covers only the bottom `CONTAINER_RADIUS` px of the table area;
      - that stroke's clip rect has the table area's left and right edges (±0.5 px). It must not
        extend past either one (T51 code review);
    - row clip (Q68), in that frame and in a second frame with the pointer over a visible row
      that is not the cursor row (so a hover tint is painted):
      - every shape painted after the `list_background` fill and before the corner mask has a
        clip rect inside the table area (±0.5 px);
      - in particular, the cursor-row fill, the stripe fills and the hover-tint fill, each
        intersected with its clip rect, start no further left than `list_rect.left()` - 0.5 px
        and end no further right than `list_rect.right()` + 0.5 px;
    - track (Q68), in that frame: the scrollbar track rect is filled with `list_background`, its
      right edge is the table area's right edge (±0.5 px), and the thumb rect inside it is still
      filled with `muted_text`;
    - unit (`tests/theme.rs`): `contrast_ratio(muted_text, list_background) >= 3.0` for every
      entry of `BUILTIN_THEMES` (5.2, 5.3 and 4.2:1);
    - the T48 scrollbar track/thumb test, with its expected track fill changed from
      `background` to `list_background` (Q68), and the F1.7 column-shift test still pass. T48's
      `muted_text` on `background` contrast test stays as it is;
    - F19.7 layout check: headless main window, about 900×600, a few entries, the F7 dialog open,
      run once in drive-buttons mode and once in combo mode:
      - record the rects of both table areas, both path headers, the drive combo or buttons, the
        command-line field, the menu bar's `Settings` button, and the dialog's field and
        OK/Cancel;
      - set every corner radius in the context's style to zero (`all_styles_mut`). `ThemeSync`
        does not re-apply, because the theme has not changed;
      - render again: every rect is identical;
      - do the same check for the operations strip's controls with a running job.
  - Manual checks:
    - before T50, take a screenshot of the main window at its default size in `Light`. After
      T51, take the same screenshot. Every edge and text baseline is in the same place; only the
      corners differ;
    - in all three themes, check both panels' corners with the cursor on the last visible row,
      the drive combo list open over a panel (not covered by the mask), a dialog, and the
      operations strip's progress bar.
    - in all three themes, with a list that scrolls (about 50 files):
      - the bottom-right corner is rounded like the bottom-left;
      - there is no step at the top right between the header area and the rows;
      - no stripe, cursor-row fill or hover tint shows left of the table area's left edge;
      - the thumb is visible at a glance, and after End its end follows the corner's curve
        (accepted, 5.6).
  - Deps: T50.

### Tasks for the selection-highlight fix (T54)

T54 comes from T49's UX review (Q59, revised). It also covers `docs/UX_REVIEW.md` finding 7, so
that file's candidate T53 needs no task of its own. T52 is the ID of that file's finding-6
candidate, which this document does not include yet. T54 depends only on T49. It is listed
after T51 to keep the IDs in order, but do it directly after T49 and before T50, because T49's
UX review is blocked on it. Every existing test must still pass, except the one test this task
replaces.

- [x] T54 (F19, F9): Fix selection-highlight contrast for text fields and dropdown lists per revised Q59.
  - `ui/palette.rs`: add `set_text_field_selection` and `set_list_selection` (5.7). `visuals_for`
    and `apply_theme` do not change. Update `visuals_for`'s comment on `selection.stroke` and the
    `Palette::on_accent` doc comment to name the T54 call sites.
  - Text fields, per 5.7 "Text fields: where". Put each enabled field, and nothing else, in its
    own `ui.scope` with `set_text_field_selection`:
    - `command_line::show`. It gets a new `palette: &Palette` parameter, and its callers change
      to pass it. Update its doc comment, which says colours are left entirely to egui's style;
    - `dialogs::text_input_modal_with_focus_snapshot`;
    - the custom-theme name field in `settings_view::show_theme_section`;
    - the `Folder:` field in `settings_view::show_settings_file_section`.
    The disabled fields do not change.
  - Combo lists, per 5.7 "Combo lists: where": `set_list_selection` is the first statement in
    the `show_ui` closure of the drive combo in `panel_view::path_header` and of the theme combo
    in `settings_view::show_theme_section`.
  - Never call `ctx.style()`, `set_style` or `all_styles_mut` for this. Change no spacing, size or
    radius (F19.7).
  - Tests:
    - unit tests in `ui/palette.rs`, for every `BUILTIN_THEMES` entry and a custom theme (Light's
      values with `accent = #FFFF00`):
      - `set_text_field_selection` on `visuals_for(theme)` sets `selection.bg_fill` to
        `cursor_background`, and `selection.stroke.color` and `text_cursor.stroke.color` to
        `cursor_text`. The result equals `visuals_for(theme)` with only those three colours
        replaced, so stroke widths and every other field are unchanged;
      - `set_list_selection` on `visuals_for(theme)` sets `selection.stroke.color` to
        `on_accent`. `selection.bg_fill` is still `accent`, and nothing else changes;
      - the T47 guard is extended: for all three built-ins, `visuals_for(theme).selection.stroke`
        and `visuals_for(theme).text_cursor` still equal the F9.9 base
        (`egui::Visuals::light()`/`dark()`);
    - `tests/theme.rs`: F19.4's three new rows, for all three built-ins (iterate
      `BUILTIN_THEMES`), with the minimums shown:
      - `cursor_text` on `cursor_background` >= 4.5;
      - `cursor_text` on `widget_background` >= 3.0;
      - `on_accent` on `accent` >= 4.5 for `Dark` and `Warm Paper` only, with the same Q61
        comment as in T49. `Light` is checked against 3.0.
      Where a row uses the same pair as an existing check, one shared assertion is enough if its
      comment names both rows;
    - headless command line (`command_line::show`) with the field focused, for each built-in,
      after `apply_theme`:
      - the field's border stroke is `cursor_text`, and is neither `on_accent` nor
        `visuals_for(theme).selection.stroke.color`. This replaces T47's
        `focused_field_border_uses_the_base_selection_stroke_not_on_accent` and keeps its
        "not `on_accent`" assertion;
      - if the frame paints the caret (a stroked line segment inside the field's rect), it is in
        `cursor_text`. If egui paints no caret in a headless frame, say so in the task report and
        check the caret manually;
    - headless Copy dialog (`Dialog::Transfer`, F3.1) on the frame it opens, with its prefilled
      destination fully selected, for each built-in. The field's text shape has vertices in
      `cursor_background` (the selection rectangle) and glyphs in `cursor_text`. It has no
      vertex in `accent` or in `visuals_for(theme).selection.stroke.color`. This is the
      reported reproduction;
    - headless Settings content (the T36/T46 helper), `Theme` tab, `draft.selected = Builtin(2)`,
      in `Warm Paper` and in `Dark`. Open the theme combo with a synthetic click, as the existing
      `settings_view` tests do, and render the next frame:
      - the list's `Warm Paper` item is painted in `on_accent` on an `accent` fill;
      - the other items are painted in `text`;
      - the combo button's own label is still painted in `text`;
    - headless `panel_view` in combo mode with the drive combo open, in Light and in Dark. The
      item for the panel's drive is painted in `on_accent`, and any other items in `text`;
    - no leak (the T47 pattern). After each of these returns:
      - `command_line::show`;
      - the dialog frame;
      - the Settings content;
      - `panel_view::show` with the combo open.
      Then the calling `Ui`'s `visuals().selection` and `visuals().text_cursor` still equal
      `visuals_for(theme)`'s, and so do `ctx.style()`'s;
    - the ops strip with a running job that has progress: the percentage text is still painted
      in `visuals_for(theme).selection.stroke.color`, because the global value did not change;
    - these still pass unchanged: the T47 drive-button and Settings-tab tests, the T29 mapping
      test, and the T44 and T46 layout tests.
  - Manual checks, in `Light`, `Dark` and `Warm Paper`:
    - F5 with a file under the cursor: the pre-selected destination path is clearly legible, and
      so is a selection made with Shift+Home. Check the same in F6 and F7;
    - the command line, the custom-theme name field and the `Folder:` field: text selected with
      Shift+arrows is legible. A focused field shows its border and caret in `cursor_text`
      (violet in `Warm Paper`, no longer teal-navy: UX finding 7);
    - the Settings theme combo, and the drive combo in combo mode: the highlighted current item
      is legible (in `Light`, at the accepted Q61 level);
    - nothing else changed: the selected drive button and Settings tab, the ops-strip percentage
      at the start of a large copy, and the position of every widget;
    - the colour picker's R/G/B fields still use egui's colours (Q67). Record what you see in the
      task report.
  - Deps: T49.

### Tasks for F20-F22 (T60-T65)

T52, T53 and T55-T59 are reserved by candidate tasks in `docs/UX_REVIEW.md`, so these tasks
start at T60. Do them in the order listed:
- T60-T61 (F20) do not depend on the others;
- T62 adds the launch module and the settings that T63-T65 use;
- T63 and T64 set the program settings directly in their tests, so they do not wait for the
  Settings UI (T65).
Each one goes ahead on the assumptions in section 14 (Q69-Q79). Every existing test must still
pass, except the T42 unknown-command cases, which T63 replaces.

- [x] T60 (F20): Drive menu model and key mapping (the egui-free part).
  - `command.rs` gets `DriveMenu(Side)`, `DriveMenuUp`, `DriveMenuDown`, `DriveMenuHome`,
    `DriveMenuEnd`, `DriveMenuChoose`, `DriveMenuClose` and `DriveMenuLetter(char)`.
  - `app.rs` gets:
    - `DriveMenu` and `drive_menu`;
    - `list_drives_fn`, which defaults to `crate::fs::list_drives`. `refresh_drives` now uses it;
    - `choose_drive` and `close_drive_menu`;
    - the dispatch rules and the dispatch-order rule from 5.8 "Dispatch".
  - `ui/keys.rs`:
    - `map_key` gets the Alt-exact F1/F2 branch;
    - `map_command_line_key` maps the same two keys;
    - new `map_drive_menu_key`.
  - Tests:
    - `keys.rs` unit tests:
      - Alt+F1 gives `DriveMenu(Left)` and Alt+F2 gives `DriveMenu(Right)`, in `map_key` and in
        `map_command_line_key`;
      - plain F1/F2, Shift+Alt+F1, Ctrl+Alt+F1 and Alt+F3 give `None`;
      - the full `map_drive_menu_key` table (`A` gives `DriveMenuLetter('A')`), and
        Shift+ArrowDown, Tab and Space give `None`;
      - the existing `alt_fallback_char` and Alt+F4 tests still pass.
    - `tests/app.rs`, with `list_drives_fn` set to a fake list made of the tempdir's drive root
      plus a letter that does not exist (pick one whose root is missing). Every F20.6 example
      that needs no UI, adapted to that list:
      - opening highlights the current drive;
      - Up stops at the first entry, and Esc changes nothing;
      - a letter chooses its drive, and an unlisted letter keeps the menu open;
      - the same side's key toggles the menu, and the other side's key moves it;
      - choosing the tempdir's root makes that panel active, with the cursor on row 0 and the
        marks cleared;
      - choosing the root the panel is already at changes nothing;
      - choosing the missing letter shows the F1.11 error, leaves the panel unchanged, and
        re-reads the list (count the calls to `list_drives_fn`);
      - with a quick search open, `DriveMenu` closes the search;
      - a Shift sweep ends;
      - `DriveMenu` is ignored with `Dialog::MkDir` open;
      - an empty fake list opens no menu;
      - dispatching `CursorDown` while the menu is open closes the menu first.
  - Deps: T38, T43.
- [x] T61 (F20): Drive menu popup and keyboard routing.
  - `panel_view` draws the popup per 5.8 "Drive menu popup", with the `PanelChrome` and
    `PanelOutput` additions.
  - `ui/mod.rs`:
    - the "Keyboard (F20-F22)" steps 3-5;
    - applies `drive_menu_choice` and `drive_menu_dismissed`;
    - clears the menu while a dialog is open;
    - calls `Popup::close_all` on the frame the menu opens.
  - Headless tests, with a fake `list_drives_fn`:
    - Keys and quick search:
      - an Alt+F1 key event (`Modifiers::ALT`, no text event) opens the left menu, and
        `state.search` stays `None`. The T27 Alt+C test still opens a search;
      - with a search open, Alt+F2 closes the search and opens the right menu.
    - Command line:
      - focused with `dir`, Alt+F1 opens the menu;
      - ArrowDown moves the highlight and changes neither the field nor the panel cursor;
      - Esc closes the menu, and the field still has focus and the text `dir`.
    - While the menu is open:
      - a `Text("x")` event does not reach the command line;
      - Space does not mark;
      - F7 opens no dialog;
      - Down, Enter chooses an entry.
    - Rendering, in combo mode and in buttons mode:
      - the popup's top-left corner is at the bottom-left corner of the combo rect, or of the
        buttons row (±1 px);
      - it lists the fake drives;
      - the highlighted entry is painted in `on_accent` on `accent`;
      - with 26 fake drives in a window about 300 px tall, after End the last entry lies
        inside the window.
    - Mouse:
      - a click on an entry chooses it;
      - a click on a panel row outside the menu closes it and moves the cursor.
    - Closing: a close request in `RawInput` with the menu open opens the F17.3 dialog and leaves
      `drive_menu` as `None`.
    - F19.7: with the menu open and with it closed, these rects are identical (the T51 layout
      helper): both table areas, both path headers, the combo or the buttons, and the
      command-line field.
  - Manual checks, recorded in the task report:
    - Alt+F1 and Alt+F2 in both modes, with either panel active;
    - tapping Alt or pressing Alt+F1/F2 does not leave the window in menu mode and does not beep
      (the Q26 pattern);
    - Alt+F4 with the menu open;
    - a Slovak or Czech layout.
  - Deps: T60, T54.
- [x] T62 (F21, F22): Launch module, program settings and launcher plumbing.
  - `settings.rs` gets `ProgramSettings` and `Settings::programs` (5.8 schema).
  - `launch.rs` gets every item in the 5.8 interface list, including `SystemLauncher` per 5.8
    "Launching".
  - `app.rs` gets `launcher`, defaulting to `NoLauncher`. `main.rs` sets `SystemLauncher`.
  - Tests:
    - `tests/settings.rs`:
      - the defaults;
      - a round trip;
      - a file without `[programs]` loads the defaults;
      - `viewer = 3` makes the file invalid;
      - the default settings write the `[programs]` table.
    - `tests/launch.rs`, `program_text`:
      - `  "C:\Program Files\x.exe"  ` gives `C:\Program Files\x.exe`;
      - `""` and `"   "` give `None`;
      - `notepad.exe` is unchanged.
    - `tests/launch.rs`, `expand_terminal_arguments`:
      - `/K {command}`;
      - two occurrences of `{command}`;
      - no placeholder appends a space and the command;
      - an empty template gives the command alone.
    - `tests/launch.rs`, requests:
      - `terminal_request` default gives `Program { comspec, Raw("/K dir /b"), cwd }`, and with a
        custom program gives the F21.9 custom examples;
      - `file_request` default gives `Associated`, and with a custom program gives
        `Program { .., File(path), .. }`.
    - `tests/launch.rs`, `is_program_file`:
      - `setup.EXE`, `a.msi` and `x.lnk` are programs, both with `PATHEXT` `.COM;.EXE` and with
        `None`;
      - `a.txt`, `README` and `archive.tar.gz` are not;
      - `run.bat` is a program with `None` but not with `.COM;.EXE`.
    - `tests/launch.rs`, strings:
      - every `escape_cmd_metachars` example in 5.8;
      - `start_line` for each request kind. For example `start "" "D:\x\a b.txt"`, and
        `start "" "C:\Windows\system32\cmd.exe" /K dir ^& pause`;
      - `launch_error_message`.
    - `app.rs` unit test: `AppState::new`'s launcher refuses (the `NoTrasher` test pattern).
  - Manual check: none yet. T63 and T64 exercise `SystemLauncher`.
  - Deps: T37.
- [x] T63 (F21): The command line runs commands in the terminal.
  - `cmdline::parse` returns `CommandLine` with the `Run` variant, and the unknown-command message
    is removed.
  - `run_command_line` gets the `Run` branch (5.8 "Dispatch").
  - Tests:
    - `tests/cmdline.rs`:
      - the T42 unknown-command cases become `Run`: `dir` gives `Run("dir")`, `cdx` gives
        `Run("cdx")`, and `  git status ` gives `Run("git status")`;
      - every `cd` form is unchanged.
    - `tests/app.rs`, with a recording launcher:
      - every F21.9 example;
      - F21.1: a failing `cd` starts nothing, and an empty line starts nothing;
      - a launcher error shows its message and keeps the text;
      - success clears the field and leaves both panels' paths, cursors and marks unchanged.
    - Headless: Enter with `dir` in the focused field gives exactly one launch, an empty field,
      and the field's focus surrendered.
  - Manual checks, recorded in the task report:
    - Windows 11 with Windows Terminal as the default terminal, and again with Windows Console
      Host;
    - the commands `dir`, `dir & pause`, `echo "a & b"`, `notepad a.txt`, and `git status` in a
      repository;
    - the output appears in the new window, not in the app's own console. Check this when
      started with `cargo run` from a terminal and when started from Explorer;
    - custom `pwsh.exe` with `-NoExit -Command {command}`, and custom `wt.exe` with
      `-d . cmd /K {command}`;
    - a non-existent custom program shows Windows' own message;
    - closing the app leaves the terminal open.
  - Deps: T62, T43.
- [x] T64 (F22): F3 view and F4 edit.
  - `Command::View` and `Command::Edit`, `map_key` F3/F4, and dispatch per 5.8 "Dispatch".
  - Tests:
    - `keys.rs`: F3 gives `View` and F4 gives `Edit`. Shift, Ctrl and Alt with F3 or F4 give
      `None`; Alt+F4 is not mapped, so the existing Alt+F4 test still passes.
    - `tests/app.rs`, with a recording launcher, in a tempdir with `[sub]`, `a.txt`, `b.txt` and
      `setup.exe`:
      - every F22.8 example (`.EXE` is in the default and in every real `PATHEXT`);
      - F22.1: ignored while a dialog is open; the search is closed; a Shift sweep ends.
    - Headless: F3 with the command line focused starts nothing.
  - Manual checks, recorded in the task report:
    - F3 and F4 on `.txt`, `.png` and `.pdf` files, on a file with no association, and on names
      with spaces, `&`, `^` and non-ASCII letters;
    - custom `notepad.exe`, a windowed editor with its folder in the setting, and a console
      editor, which gets its own window;
    - `setup.exe` shows the F22.3 error.
  - Deps: T62.
- [x] T65 (F21, F22): The `Programs` tab in Settings.
  - `SettingsTab::Programs`, its label appended to the tab row, and `show_programs_section`
    (5.8 "Programs tab"):
    - `set_text_field_selection` on the four enabled fields;
    - `Arguments:` disabled while the terminal `Program:` is empty;
    - the hint texts.
  - Tests:
    - `tests/app.rs`:
      - OK after editing each of the four fields writes `[programs]` with the new value;
      - Cancel writes nothing;
      - Settings still opens on `General` (F14.3).
    - Headless render with the T36/T46 helper:
      - the `Programs` tab shows `Terminal`, `Viewer (F3)` and `Editor (F4)`;
      - `Arguments:` is disabled with an empty `Program:` and enabled with `pwsh.exe`;
      - the hints are visible;
      - at 560×640 everything is visible without scrolling;
      - OK's rect is the same on all four tabs (T46);
      - the four tab labels are in the order `General`, `Panels`, `Theme`, `Programs`;
      - the selected `Programs` label is painted in `on_accent` (T47);
      - a focused `Program:` field has the `cursor_text` border (T54).
  - Manual check: change each program, press OK, and run a command and F3/F4 without
    restarting.
  - Deps: T62, T46, T54.

### Tasks for F23 (T66-T75)

T65 is the highest existing task, and T52, T53 and T55-T59 stay reserved by `docs/UX_REVIEW.md`,
so these tasks start at T66. Do them in the order listed.
- T66-T72 make shares work on Windows and do not depend on how Q81 and Q82 are answered.
- T73-T75 add macOS and Linux. They are built on the assumptions of Q81 and Q82, and they are the
  tasks to drop or change if the user decides otherwise.
- *Decided by the user (Q81): Windows first.* T73-T75 are the later pass and are not done in this
  pass. This pass ends with T72. Their design (F23.12, 5.9 "Backends" and "Platform layer", Q82,
  Q84) is kept for that pass.
- T70 and T71 touch `src/ui/**`, so they also need the ux-reviewer's approval.
Each one goes ahead on the assumptions in section 15 (Q80-Q95). Every existing test must still
pass, except the T42 UNC-error case, which T68 replaces.

- [x] T66 (F23): The `net` module's pure parts.
  - `net/mod.rs` with every 5.9 `net/mod.rs` item except `SystemNetBackend`: `NET_TIMEOUT`,
    `ShareName` (case-insensitive `PartialEq`), `UncPath`, `looks_like_unc`, `parse_unc`,
    `Credentials` (redacting `Debug`), `split_user`, `NetError`, `net_error_message`, `Mount`,
    `Mount::local_path`, `NetBackend`, `NoNetBackend` and `Mounts`.
  - `lib.rs` declares `pub mod net`.
  - Tests, in `tests/net.rs`:
    - every `parse_unc` example in 5.9 "UNC parsing", including both messages;
    - `looks_like_unc`, with quotes and surrounding spaces;
    - `split_user`: `D\u`, `u@d.com` and `u`;
    - `format!("{:?}", Credentials { user: "bob", password: "pw" })` contains `bob` and not `pw`;
    - every F23.8 text from `net_error_message`;
    - `Mounts`, with a tempdir mount for `\\srv\share`:
      - `display_path` of the root is `\\srv\share\`, and of `<root>/docs/2026` is
        `\\srv\share\docs\2026`;
      - a path outside every mount is shown unchanged;
      - a `#[cfg(windows)]` case: a mount whose `local_root` is `\\srv\share\` shows paths
        unchanged;
      - `to_local` of an open share gives the joined path, and of another share `None`;
      - `by_share` ignores case;
      - `share_root_of` and `is_network` for inside, root and outside paths;
      - `add` replaces the entry for the same share;
      - `take_owned` returns only the owned mounts.
    - `NoNetBackend::connect` returns the disabled message.
  - Deps: T42.
- [x] T67 (F23): Background navigation.
  - `fs::read_dir_with_parent`.
  - `panel.rs`: `Landing`, `floor`, `plan_enter`, `plan_up`, `plan_root` and `apply_listing`.
    The existing `enter`, `go_up`, `go_root`, `change_dir` and `refresh` are built on them.
  - `net/worker.rs`: `NetJob`, `NetFailure`, `NetResult` and `spawn`.
  - `app.rs`:
    - `net_backend` (`NoNetBackend` by default), `mounts`, `net_timeout`, the private pending
      state and channel, and the shared `repaint` (`new_with_repaint` takes an `Arc`; update
      `main.rs` and the tests that call it);
    - `navigate` and every call site in 5.9 "Navigation", plus `refresh_side`;
    - `poll_net` (steps 1-3, without the Credentials branch, which is T68), `net_repaint_after`,
      `pending_status` and `display_path`.
  - Tests:
    - `tests/panel.rs`:
      - the plans for a row, `[..]`, a file, a drive root and a `floor`;
      - `apply_listing` with each `Landing`. `Keep` follows F1.16's cursor and mark rules;
    - every existing `tests/panel.rs` and `tests/app.rs` case passes unchanged (local folders
      stay synchronous);
    - `tests/app.rs`, with a fake backend whose share is already in `state.mounts`:
      - `navigate` into the share sets the status, and after `poll_net` the panel shows the
        tempdir's listing with `floor` set and no `[..]` at the root;
      - `plan_up` at the floor does nothing;
      - a blocked fake keeps the old listing, and `dispatch(CursorDown)` and `SwitchPanel` still
        work;
      - a second `navigate` before the result wins, and the first result is dropped;
      - with `net_timeout` set to 50 ms, the timeout error opens and the late result is
        ignored;
      - a result that arrives while `Dialog::MkDir` is open is applied only after the dialog
        is cancelled;
      - a stale result that carries an owned mount still adds it to `mounts`;
      - after a job finishes, a network panel's refresh starts in the background and keeps the
        marks on names that still exist;
      - a refresh is not started while a navigation is pending in that panel.
  - Deps: T66.
- [x] T68 (F23): Typed UNC paths and the credentials model.
  - `app.rs`:
    - `open_typed_path` per 5.9 "Typed paths". `run_command_line`'s `cd` branch uses it;
    - the `Open` job and the Credentials branch of `poll_net`;
    - `Dialog::Credentials` with `confirm_dialog` and `cancel_dialog`;
    - `session_credentials`;
    - a `Debug` for `Dialog` that hides the password.
  - `cmdline.rs`: `resolve_cd_target` loses the UNC branch.
  - Tests:
    - `tests/cmdline.rs`: the T42 UNC-error case is removed. Every other case is unchanged;
    - `tests/app.rs`, with a fake backend: every `cd` and credentials example in F23.13, the
      share-missing, not-supported, no-share, not-found and not-a-directory errors, and:
      - `cd docs` and `cd ..` land as F12.7 says;
      - `cd ..` at the share root stays;
      - a `cd` with a blocked fake clears the field at once;
      - `Debug` of an open `Dialog::Credentials` does not contain the password;
      - the fake records `None` credentials for the first attempt, and the typed ones after OK;
      - a share on a server with session credentials is opened with them, and no dialog
        appears;
      - `AccessDenied` from a `List` inside an open share gives the `Cannot open` error and no
        dialog.
  - Deps: T67.
- [x] T69 (F23): Copy, move, delete and view in shares.
  - `transfer_prefill` uses the display path and the entry kind, and the separator rule in 5.9
    "Display".
  - `Transfer` targets with UNC text are mapped with `to_local`, or give the not-open error.
  - `ConfirmDelete.permanent`, `confirm_permanent_delete_message` and `PermanentDelete`.
  - `same_file` zero-index rule and `is_cross_device_error` `EXDEV` (5.9 "Copy engine").
  - Tests:
    - `tests/app.rs`, with a fake share:
      - the F23.13 copy example. The prefill is `\\srv\share\b.txt`, and a several-item prefill
        is `\\srv\share\`;
      - a move from `L` into the share leaves nothing in `L`;
      - the not-open error keeps the dialog open;
      - the F23.13 delete example, with a recording trasher that stays empty, plus the
        directory and several-item texts;
      - a read-only file is deleted;
      - the F23.13 F3 example, with a recording launcher;
      - local delete still uses the trasher, with the F5.1 text;
    - `ops/copy.rs` unit test of the identity helper: two zero indexes on the same volume give
      `false`, and two equal non-zero indexes give `true`;
    - `ops/mv.rs` unit tests: raw error 17 is cross-device on Windows, and raw error 18 is
      cross-device under `#[cfg(unix)]`.
  - Deps: T68.
- [x] T70 (F23): Screens for shares.
  - `panel_view`:
    - `PanelChrome.shown_path` and `pending`;
    - the header and the tooltip use `shown_path`;
    - the status line shows `pending`;
    - the combo label is `\\` in a share.
  - `command_line::show` uses the display path.
  - `dialogs.rs` draws `Credentials` (5.9 "Status and dialog rendering").
  - `ui/mod.rs`:
    - calls `poll_net` after `on_job_events`;
    - calls `request_repaint_after(net_repaint_after)`;
    - while the Credentials dialog is open, Enter is OK only when it is enabled, and Esc is
      Cancel.
  - Headless tests, with a fake share:
    - the header reads `\\srv\share\docs`;
    - the prompt reads `\\srv\share\docs>`;
    - the status line shows `Connecting to \\srv\share...` while the fake is blocked;
    - the Credentials dialog shows its text, both labels and bullets for the typed password, and
      the error line after a refusal;
    - Tab moves from `User name:` to `Password:`;
    - Enter with an empty user name keeps the dialog open;
    - in combo mode the combo label is `\\`, and in buttons mode no drive button is selected;
    - a timeout fires with no input events, through the repaint-after;
    - F19.7: in a local folder, the T51 layout helper's rects (both table areas, both path
      headers, the combo or buttons, the command-line field) are identical to before. With a
      pending status, the status line's rect is unchanged.
  - Manual check: the dialog in all three built-in themes, and the share header in both
    drive-selector modes.
  - Deps: T68, T54, T61.
- [x] T71 (F23): The editable path header.
  - `PathEdit`, `begin_path_edit`, `confirm_path_edit` and `cancel_path_edit` in `app.rs`.
  - The label's click, the field and the outline in `panel_view`.
  - The keyboard step and the focus-loss rule in `ui/mod.rs` (5.9 "Path field").
  - Tests:
    - `tests/app.rs`:
      - `begin_path_edit` makes the panel active and prefills the display path;
      - it is ignored while a dialog is open;
      - `confirm_path_edit` with `sub`, `..`, an absolute local path and `\\srv\share` (fake)
        works as `cd`;
      - an error closes the edit and opens the dialog;
      - empty text only closes it;
    - headless tests:
      - a click on the header text opens the field with all of it selected and focused;
      - typing `docs` and Enter navigates;
      - Esc restores the label;
      - Tab closes the field and switches panels;
      - a click on a row closes the field;
      - while the field has focus, Space, Delete, F7, Alt+F1 and a typed letter reach neither
        the panels nor the command line;
      - F19.7: the header's rect, both table areas and the status lines are identical with the
        field open and with the label;
      - a click on the drive combo does not open the field.
  - Manual check: long paths (front elision of the prefill), Slovak or Czech letters in the
    field, and a click on the inactive panel's header.
  - Deps: T70.
- [x] T72 (F23): The Windows backend, wiring and closing at exit.
  - `net/windows.rs`: `classify_windows_error` and the `#[cfg(windows)]` `SystemNetBackend`
    (5.9 "Backends", Windows), with the `mpr` FFI and a `// SAFETY:` comment on each call.
  - `main.rs` sets `state.net_backend = Arc::new(SystemNetBackend)`. On macOS and Linux, until
    T74 and T75, it is `NoNetBackend`.
  - `disconnect_all`, and its call in `ui/mod.rs` when the exit is approved.
  - Tests:
    - the `classify_windows_error` table in `tests/net.rs`;
    - `tests/app.rs`, with a fake backend: the F23.13 exit example. Only owned mounts are
      disconnected. A fake whose `disconnect` blocks still lets `disconnect_all` return within
      the budget plus 200 ms. `session_credentials` is empty afterwards;
    - `app.rs` unit test: `AppState::new`'s backend refuses.
  - Manual checks on Windows, recorded in the task report:
    - a share open to the logged-on user, `cd \\server\share` and the header field;
    - a share that needs other credentials: the dialog, a wrong password, then the right one.
      After closing the app, `net use` no longer lists the connection, and Credential Manager
      has no new entry;
    - error 1219, by first connecting with `net use` as another user;
    - an unreachable IP (`\\10.255.255.1\x`): the UI stays responsive, and the timeout error
      appears after 20 s;
    - a non-existent share and a non-existent folder;
    - copy and move of a 1 GB file both ways, with progress and cancel, and a conflict;
    - a move inside the share (instant);
    - delete with the permanent wording;
    - F3 and F4 on a share file;
    - unplugging the network while a share is shown, then Backspace.
  - Deps: T69, T70.
- [ ] T73 (F23) (later, not in this pass; Q81): The macOS and Linux platform layer (F23.12).
  - The per-OS bodies listed in 5.9 "Platform layer": `resolve_cd_target`, `list_drives`,
    `drive_combo_label`, `default_app_dir`, `parse_folder_text`, `launch_system`,
    `is_program_file` and `is_unix_executable`.
  - `transfer_prefill`'s local separator.
  - F21's terminal message off Windows.
  - Tests:
    - `#[cfg(unix)]` cases in `tests/cmdline.rs`:
      - `cd /tmp` and `cd ..` at `/`;
      - `cd a/b`;
      - `cd "x y"`;
      - `\` inside a name is kept;
    - `#[cfg(unix)]` cases in `tests/settings.rs`: the default folders, with `HOME` and
      `XDG_CONFIG_HOME` set by the test, and the folder message;
    - `#[cfg(unix)]` cases in `tests/launch.rs`: the Unix program list, and an extensionless
      file with mode 0755 against 0644;
    - the existing Windows-only tests that cannot hold elsewhere are marked
      `#[cfg(windows)]`, each listed in the task report.
  - Manual checks on macOS and on Linux (GNOME or KDE), recorded in the task report:
    - `cargo build`, `cargo test` and clippy pass;
    - the app starts in the current folder;
    - `cd`, Backspace, the drive menu (`/`), F5, F6, F7 and F8 in local folders, F3 and F4 with
      the default and with a custom program, and Settings saved and loaded again.
  - Deps: T66, T64, T65.
- [ ] T74 (F23) (later, not in this pass; Q81): The macOS backend.
  - `net/macos.rs`: `smbfs_url`, `parse_mount_output`, `classify_smbfs_error` and the
    `#[cfg(target_os = "macos")]` `SystemNetBackend` (5.9 "Backends", macOS).
  - `main.rs` sets it on macOS.
  - Tests, in `tests/net.rs` on every OS:
    - `smbfs_url` with no credentials, `bob`/`p@ss:w/rd` (encoded) and `CORP\bob`, and a share
      with a space;
    - `parse_mount_output` with Finder-style and `mount_smbfs`-style lines, plus a non-smbfs
      line;
    - `classify_smbfs_error` for each class, with the texts recorded in the manual check.
  - Manual checks on macOS:
    - a guest share, a password share (the dialog), a wrong password and an unreachable host;
    - a share Finder already mounted is reused and not unmounted at exit;
    - the app's own mount is gone after exit, and no keychain item was added;
    - copy, move, delete, F3 and F4 in the share;
    - `ps` during the mount, recording what it shows (Q84).
  - Deps: T72, T73.
- [ ] T75 (F23) (later, not in this pass; Q81): The Linux backend.
  - `net/linux.rs`: `gio_uri`, `gio_answers`, `parse_gio_local_path`, `classify_gio_error` and
    the `#[cfg(target_os = "linux")]` `SystemNetBackend` (5.9 "Backends", Linux).
  - `main.rs` sets it on Linux.
  - Tests, in `tests/net.rs` on every OS:
    - `gio_uri` with spaces and `$`;
    - `gio_answers` for `bob`, `CORP\bob` and `bob@corp.example`;
    - `parse_gio_local_path` with and without the line;
    - `classify_gio_error` for each class, with the texts recorded in the manual check.
  - Manual checks on a GNOME-based distribution:
    - a guest share, a password share, a wrong password and an unreachable host;
    - a share the file manager already mounted is reused and kept at exit;
    - the app's own mount is gone after exit (`gio mount -l`), and the keyring got no new
      entry;
    - with `gvfs-fuse` removed, the F23.8 message appears;
    - on a system without `gio`, the F23.8 message appears;
    - copy, move, delete, F3 and F4 in the share.
  - Deps: T72, T73.

### Tasks for F24 (T76-T78)

T75 is the highest existing task, and T52, T53 and T55-T59 stay reserved by `docs/UX_REVIEW.md`,
so these tasks start at T76. Do them in the order listed, after T72. T73-T75 are the later pass
(Q81) and do not block them.
- T76 is the storage, T77 the egui-free model and the keys, and T78 the screen.
- T77 (`ui/keys.rs` only) and T78 touch `src/ui/**`, so both also need the ux-reviewer's
  approval.
Each one goes ahead on the assumptions in section 16 (Q96-Q107). Every existing test must still
pass.

- [x] T76 (F24): Bookmarks in the settings file.
  - `settings.rs`: `BookmarkSettings` with `position`, `add`, `remove` and `move_entry`, and
    `Settings::bookmarks` (5.10 schema and interfaces).
  - `app.rs`: `confirm_settings` keeps the live list (5.10 "Settings OK").
  - Tests:
    - `tests/settings.rs`:
      - the default is an empty list;
      - a round trip with `D:\Projects`, `C:\` and `\\srv\share\docs` keeps every backslash and
        the order;
      - a file without `[bookmarks]` loads an empty list;
      - `paths = "x"` and `paths = [1]` make the file invalid;
      - the default settings write the `[bookmarks]` table;
    - `settings.rs` unit tests for the list operations:
      - `position` ignores case and one trailing `\` (`d:\x\` finds `D:\X`), and
        `\\SRV\share\` finds `\\srv\share`;
      - `add` appends and returns `(len - 1, true)`, and for an existing folder returns its index
        and `false` with the list unchanged;
      - `remove` in range and out of range;
      - `move_entry` up and down, at both edges, and out of range;
    - `tests/app.rs`, with `settings_location` in a tempdir:
      - open Settings, push a bookmark into `state.settings.bookmarks` directly (as the popup
        would), then `confirm_settings`: the bookmark is in `state.settings` and in the file;
      - the same with a changed settings folder (F6.16 style): the moved file holds the bookmark;
      - Cancel leaves the list unchanged.
  - Deps: T62.
- [x] T77 (F24): Bookmark popup model, commands and keys (the egui-free part).
  - `command.rs` gets the `Bookmark*` commands.
  - `app.rs` gets `BookmarkMenu` and `bookmark_menu`, `jump_to_bookmark`, `close_bookmark_menu`,
    the private `save_bookmarks`, the 5.10 "Dispatch" rules, the dispatch-order rule, and
    `begin_path_edit` closing the popup.
  - `ui/keys.rs`:
    - `map_key` and `map_command_line_key` get Ctrl+D;
    - new `map_bookmark_menu_key`.
  - Tests:
    - `keys.rs` unit tests:
      - Ctrl+D gives `BookmarkMenu` in `map_key` and `map_command_line_key`, also with the
        mirrored `CTRL | COMMAND`;
      - plain D, Alt+D, Shift+Ctrl+D and Ctrl+Alt+D give `None` in `map_key`;
      - the full `map_bookmark_menu_key` table, and `None` for Tab, Space, a letter, Shift+Up,
        Alt+F1 and Alt+F2;
      - `map_drive_menu_key(D, CTRL)` is `None`;
      - every existing `keys.rs` test still passes.
    - `tests/app.rs`, with `settings_location` in a tempdir (each case also checks the file):
      - every F24.9 example that needs no UI;
      - the `Bookmark*` commands are ignored while no popup is open;
      - `BookmarkMenu` is ignored with `Dialog::MkDir` open;
      - it closes a quick search and ends a Shift sweep;
      - `CursorDown` while the popup is open closes it first;
      - `DriveMenu(Left)` closes the popup, and `BookmarkMenu` closes the drive menu;
      - `begin_path_edit` closes the popup;
      - `jump_to_bookmark` while a dialog is open does nothing;
      - jumping to the parent of the current folder lands on the folder just left;
      - with `settings_location = None`, an add keeps the entry and sets the error line, and the
        next successful save (after setting a location) clears it;
      - with a fake network backend (F23.13): the UNC examples of F24.9, including the
        credentials dialog and the reuse of session credentials.
  - Deps: T76, T60, T68, T71.
- [x] T78 (F24): Bookmark popup and keyboard routing.
  - `panel_view` draws the popup per 5.10 "Bookmark popup", with the `PanelChrome` and
    `PanelOutput` additions.
  - `ui/mod.rs`:
    - the 5.10 "Keyboard (F24)" steps;
    - applies `bookmark_choice` and `bookmark_dismissed`;
    - clears the popup while a dialog is open;
    - calls `Popup::close_all` on the frame the popup opens.
  - Headless tests, with `settings_location` in a tempdir:
    - Keys:
      - a Ctrl+D key event (`Modifiers::CTRL`, no text event) opens the popup on the active panel,
        and `state.search` stays `None`;
      - with a search open, Ctrl+D closes the search and opens the popup;
      - with the drive menu open, Ctrl+D changes nothing; with the popup open, Alt+F1 changes
        nothing;
      - with the path field focused, Ctrl+D does not open the popup.
    - Command line:
      - focused with `dir`, Ctrl+D opens the popup;
      - ArrowDown moves the highlight and changes neither the field nor the panel cursor;
      - Esc closes the popup, and the field still has focus and the text `dir`.
    - While the popup is open:
      - a `Text("x")` event does not reach the command line;
      - Space does not mark, and F7 opens no dialog;
      - Insert adds the current folder, and Ctrl+Up moves it;
      - Down, Enter goes to the bookmark.
    - Rendering, in combo mode and in buttons mode, for each panel:
      - the popup's top-left corner is the table area's top-left corner, and its width is the
        table area's width (±1 px);
      - it lists the bookmarks in order;
      - the highlighted entry is painted in `on_accent` on `accent`;
      - the hint line is visible; with no bookmarks, `No bookmarks yet.` is visible;
      - after a failed save, the error line is visible in `error_text`;
      - a path longer than the popup starts with `…` and ends with its last folder name;
      - with 40 bookmarks in a window about 300 px tall, after End the last entry and the hint
        line both lie inside the window.
    - Mouse:
      - a click on a row goes to that bookmark;
      - a click on a panel row outside the popup closes it and moves the cursor;
      - a click on the hint line keeps the popup open.
    - Closing: a close request in `RawInput` with the popup open opens the F17.3 dialog and leaves
      `bookmark_menu` as `None`.
    - F19.7: with the popup open and with it closed, these rects are identical (the T51 layout
      helper): both table areas, both path headers, the combo or the buttons, and the
      command-line field.
  - Manual checks, recorded in the task report:
    - Ctrl+D in both drive-selector modes, with either panel active, in all three built-in
      themes;
    - add, remove and reorder, then restart the app: the list is the same;
    - a Slovak or Czech layout: AltGr+D does not open the popup;
    - Alt+F4 with the popup open;
    - a bookmark on a real share (needs T72): it connects, and asks for credentials when needed.
  - Deps: T77, T61, T70, T71.

### Tasks for the share list (T79-T82) and F25 (T83-T85)

T78 is the highest existing task, and T52, T53 and T55-T59 stay reserved by
`docs/UX_REVIEW.md`, so these tasks start at T79. They are listed after T78, but none of them
depends on T73-T78:
- T79-T82 extend F23 (F23.14) and build only on T66-T72, which are done;
- T83-T85 are F25 and build only on the done F1 and F19 tasks.
The orchestrator may run them before T76-T78 without changing any ID. T73-T75 stay the later
macOS and Linux pass (Q81).
- T80, T81 and T84 touch `src/ui/**` (T80 only one call in `ui/dialogs.rs` and the test
  constructions of `Dialog::Credentials`), so they also need the ux-reviewer's approval.
Each one goes ahead on the assumptions in section 15 (Q108-Q114) and section 17 (Q115-Q122).
Every existing test must still pass, except the cases these tasks say to change.

- [x] T79 (F23): The share list's pure parts and its worker job.
  - `net/mod.rs`: `UncTarget`, `parse_unc_target`, `parse_unc` on top of it with the shortened
    `SHARE_MISSING`, `server_of_path`, `join_server`, `ShareList`, `share_entries`,
    `share_list_error_message`, `no_shares_message`, and `NetBackend::list_shares` with its
    default body (5.11).
  - `net/worker.rs`: `NetJob::Shares`.
  - `net/windows.rs`: the pure `share_name_from_remote`.
  - Tests:
    - `tests/net.rs`:
      - `parse_unc_target`: `\\srv`, `\\srv\`, `\\srv\\`, `"\\srv"` and ` \\SRV ` give
        `Server`, with the letter case kept. `//srv` gives `Server` on Windows only
        (`#[cfg(windows)]`). `\\srv\share\x` gives `Path`. `\\`, `\\\x`, `\\?`, `\\.`, `\\..`
        and `\\?\C:\x` give the not-supported message;
      - `parse_unc(r"\\srv")` gives exactly
        `Type a share name after the server, for example \\srv\share.` (the existing assertion
        of the old text changes);
      - `server_of_path`: `\\srv` gives `srv`. `\\srv\share\`, `\\srv\share`, `C:\x`, `\\`,
        `\\?`, `\\.` and `srv` give `None`;
      - `join_server("srv", ..)`: `share` gives `\\srv\share`; `share\docs` gives
        `\\srv\share\docs` (and `share/docs` too, on Windows only); `\share` gives
        `\\srv\share`; `a\.\b\..\c` gives `\\srv\a\c`; `..`, `.`, `x\..` and the empty text give
        `None`;
      - `share_entries` of `share`, `C$`, `ADMIN$`, `Music`, `private`, `IPC$`, `SHARE` and the
        empty name is `[Music]`, `[private]`, `[share]`, all `Dir`, with no `Parent`;
      - every F23.14 error text from `share_list_error_message` and `no_shares_message`;
      - `NoNetBackend.list_shares("srv", None)` is the disabled `Other` error, and a fake that
        implements only `connect` and `disconnect` gets the same default;
      - `share_name_from_remote`: `\\srv\share` gives `share`, `\\srv\my share` gives
        `my share`, and `\\srv` and `share` give `None`;
    - a `net/worker.rs` unit test with a fake backend: a `Shares` job's result has the path
      `\\srv`, the sorted entries and the session mount; an error result has no mount.
  - Deps: T72.
- [x] T80 (F23): Opening a share list (the model).
  - `app.rs`:
    - `open_typed_path`: the `Server` branch, its landing, and the share-list relative-text step
      (5.11 "Typed text"). The UNC `Path` branch moves into the private `open_unc`;
    - `start_share_list`, `PendingNav`'s private request kinds, and `poll_net`'s `Shares`
      handling (5.11 "poll_net");
    - `Dialog::Credentials.target`, `credentials_message(&UncTarget)`, and the `Server` retry
      in `confirm_dialog`;
    - the private `share_list_server`.
  - `ui/dialogs.rs` passes `&target` to `credentials_message`. Existing tests that build
    `Dialog::Credentials` use `target: UncTarget::Path(..)`.
  - Tests, in `tests/app.rs` with the F23.14 fake:
    - F23.13's `cd \\srv` example up to the share list (the status, the header path, the rows,
      the cursor, `floor` and the status line), and `cd \\SRV\`;
    - the `\\locked` example: the dialog text, the error line after a wrong password, and the
      session credentials reused when `\\locked\data` opens;
    - `nosrv`, `empty`, the blocked fake with the shortened timeout, and Windows error 1219 (a
      scripted `CredentialConflict`);
    - `cd \\srv` from `\\srv\share\docs` lands on `[share]`, and from a local folder on row 0;
    - the session mount of a listing with credentials is in `mounts` and owned, also when its
      result was stale;
    - the existing test that expected the old `cd \\srv` error is replaced by these.
  - Deps: T79.
- [x] T81 (F23): Working in a share list.
  - `app.rs`: `enter_row` for Enter, Ctrl+PageDown and the double-click; the dispatch guards; the
    F5/F6 target error and `not_a_folder_target_message`; the early return in `refresh_side`;
    F21's working folder (5.11).
  - Tests:
    - `tests/app.rs`, with the fake: every F23.14 example that T80 does not cover and that
      needs no window. That is: Enter and double-click open a share; the keys that do nothing;
      `cd share\docs`; `cd ..`; the quick search; F5 toward a share list; the Copy target
      `\\srv`; F21's working folder with a recording launcher; no re-read after a job; and a
      direct `open_typed_path(side, r"\\srv")` standing in for a bookmark (F24.4 uses the same
      call);
    - headless tests:
      - in a share list the header reads `\\srv`, the combo label is `\\`, and in buttons mode
        no drive button is selected;
      - the rows read `[Music]`, `[private]` and `[share]`, with `<DIR>`;
      - the `Connect to server` dialog shows the server text;
      - F19.7: the T51 layout helper's rects are identical in a share list and in a local
        folder.
  - Deps: T80.
- [x] T82 (F23): The Windows share-list backend.
  - `net/windows.rs`: `SystemNetBackend::list_shares` with the `WNetOpenEnumW`,
    `WNetEnumResourceW`, `WNetCloseEnum` and `WNetGetLastErrorW` FFI, the `IPC$` session with
    `RESOURCETYPE_ANY` (`add_connection` gains the resource type), and the clean-up rules (5.11
    "Windows backend"). A `// SAFETY:` comment on each call.
  - Tests, `#[cfg(windows)]` and with no network: a server name with an embedded NUL is refused
    before any OS call (the T72 pattern); the record-walk helper reads names from a byte buffer
    and ignores a pointer outside it.
  - Manual checks on Windows, recorded in the task report:
    - `cd \\<server>` for a Windows PC and for a NAS: the shares match `net view \\<server>`
      without the `$` ones, and Enter opens one;
    - a server that needs other credentials: the dialog, a wrong and then the right password,
      then one of its shares opens without asking. After exit, `net use` lists no `IPC$`
      connection, and Credential Manager has no new entry;
    - a name that does not exist, and an unreachable IP (the UI stays responsive, and the
      timeout error appears after 20 s);
    - if available, a server with more shares than fit in 16 KiB (`ERROR_MORE_DATA`). Record
      the error codes a NAS returns for a refusal (Q113).
  - Deps: T81.
- [x] T83 (F25): The egui-free icon parts.
  - `icons/mod.rs`: `IconKey`, `IconImage` with `is_valid`, `IconProvider`, `NoIconProvider`,
    `icon_ext` and `icon_key`. `icons/windows.rs`: `shell_query`, `bgra_to_rgba` and the two
    attribute constants (no FFI yet). `lib.rs` declares `pub mod icons`.
  - Tests (unit tests next to the code, on every OS):
    - `icon_ext`: `clip.MP4` gives `mp4`, `archive.tar.gz` gives `gz`, `.gitignore` gives
      `gitignore`, `README` and `x.` give the empty text, and `a.TXT` gives `txt`;
    - `icon_key` for a `Parent`, a `Dir` (also a hidden one) and files;
    - `NoIconProvider`: `shows_icons()` is `false`, and `icon` gives `None`;
    - `is_valid`: 16x16 with 1,024 bytes is valid; 0x0, 257x1 and a wrong length are not;
    - `shell_query` for each key form, and for an extension with `\` or `:`;
    - `bgra_to_rgba`: the channel swap; all-zero alpha with a mask (black gives 255, white
      gives 0); all-zero alpha with no mask gives 255; non-zero alpha ignores the mask.
  - Deps: none beyond the done F1 tasks.
- [x] T84 (F25): The icon cache and the Name-column slot.
  - `ui/icons.rs`: `IconCache` and `ICON_SIZE` (5.12 "Cache and thread").
  - `ui/mod.rs`: `CommanderApp.icons` (`disabled()` in `new`), `set_icon_provider`, `poll` every
    frame, and `Some(&mut self.icons)` for both panels.
  - `ui/panel_view.rs`: `PanelChrome.icons` and the Name cell (5.12 "Name cell"). Existing tests
    pass `icons: None`.
  - Tests (headless, with the fake provider of 5.12 "Test seam"):
    - every F25.10 example;
    - a key is sent once, even when it is asked for on many frames before its answer;
    - `disabled()` never spawns a thread or calls a provider;
    - an invalid image counts as no icon;
    - the slot lies inside its row's rect, is at most the row height, and is left of the name
      text;
    - a click on the slot moves the cursor, and a double-click on a directory's slot opens it.
  - Manual check: icons in all three built-in themes, on the cursor row and on marked rows.
  - Deps: T83, T51.
- [x] T85 (F25): The Windows icon provider.
  - `icons/windows.rs`: the `#[cfg(windows)]` `SystemIconProvider` with its FFI (5.12 "Windows
    provider"), its `Drop` with `CoUninitialize`, and the guard that frees the handles.
  - `main.rs`: `set_icon_provider(SystemIconProvider)` on Windows only.
  - Tests: none touch the OS (F25.7). `cargo build` and clippy on Windows check the FFI
    declarations.
  - Manual checks on Windows, recorded in the task report:
    - a folder with `.txt`, `.mp4` (with a player installed), `.pdf`, `.md`, an unknown
      extension, a file with no extension, and `.exe`: the icons match Explorer's type icons,
      and folders and `[..]` show the folder icon;
    - at 100 % and 150 % display scaling: the icons are sharp, the rows are not taller, and
      nothing moved;
    - a share folder (F23): the icons appear, and the first listing of a share with many files
      is not slower than before;
    - a folder of 10,000 files with 30 extensions scrolls smoothly, and the app's GDI and USER
      object counts in Task Manager do not grow while scrolling (no leaked icons or bitmaps).
  - Deps: T84.

### Tasks for F26 (T90-T93)

T85 is the highest done task, and T86-T89 are reserved by `docs/UX_REVIEW.md` (findings 13-16),
so these start at T90. They build only on the done F18, F20 and F25 tasks. T91 and T92 touch
`src/ui/**`, so they also need the ux-reviewer's approval. They go ahead on the assumptions in
section 18 (Q123-Q129). Every existing test must still pass unchanged. The only exception is a
test that matches on `shell_query` or `IconKey` exhaustively, which gains the `Drive` case.

- [x] T90 (F26): The egui-free drive-icon parts.
  - `icons/mod.rs`: `IconKey::Drive`, `drive_icon_key` and `IconProviderFactory`.
  - `icons/windows.rs`:
    - `is_drive_root` and `shell_flags`;
    - `shell_query`'s `Drive` arm;
    - the three `SHGFI_*` constants made `pub` in the pure part. The `win` module uses them from
      there.
    `lookup_icon` is not changed yet (T93). No drive key reaches it before T93 installs the
    drive provider.
  - Tests (unit, every OS):
    - `drive_icon_key`: `C:\`, `c:\`, `C:`, `c:/` give `Drive("C:\\")`. `\\srv\share\`, `C:\x`,
      `x`, the empty path, `1:\` and `CC:\` give `None`;
    - `is_drive_root`: `C:\` and `z:\` are true. `C:`, `C:\x`, `\\s\`, `C:/`, `C:\\` and `Ä:\`
      are false;
    - `shell_query(&Drive("D:\\".into()))` is `("D:\\", 0)`;
    - `shell_flags`: `0x101` for `Drive`, and `0x111` for `Folder`, `Parent`, `File("")` and
      `File("txt")`;
    - the existing `shell_query` tests still pass.
  - Deps: T85.
- [x] T91 (F26): Drive lookups in the icon cache, and the wiring.
  - `ui/icons.rs`: `set_drive_provider`, `shows_drive_icons`, `retain_drives` and the per-drive
    threads (5.13 "Cache"). `test_support`: `FakeDriveFactory` and the shared-log constructor of
    `FakeIconProvider` (5.13 "Test seam").
  - `ui/mod.rs`: `set_drive_icon_provider`, the `drives_seen` field and the retain step after
    `icons.poll` (5.13 "Retain triggers", 2).
  - Tests:
    - a disabled cache: `set_drive_provider` is a no-op, `shows_drive_icons()` is false,
      `get(Drive)` is `None`, and the factory was never called;
    - an enabled cache with a factory whose provider's `shows_icons()` is false: drive icons stay
      off. The factory was called once (the probe) and `icon` never;
    - a drive key asked on 50 frames before its answer starts one lookup. After the answer,
      asking again starts none;
    - drive keys never reach the file provider, and file keys never reach the factory's
      providers;
    - with the gate closed on `D:\`: `C:\`, `E:\` and a `File("txt")` key all arrive, and
      `D:\` stays pending (`waiting()` is true). After the gate opens, `D:\` arrives;
    - `retain_drives`:
      - forgets an answered `E:\` that is not in the list, so it is asked again when requested;
      - keeps `Folder` and `File` keys;
      - keeps a pending `D:\` that is not in the list, and its late answer is stored;
      - with the same list, forgets nothing;
    - headless `CommanderApp` frames with a fake `list_drives_fn`: a change of `state.drives`
      (a drive menu opened and closed) forgets the missing drive, and no change forgets nothing.
  - Deps: T90.
- [x] T92 (F26): Drive icons in the drive buttons, the combo and the drive menu.
  - `ui/panel_view.rs`:
    - `drive_slot_side`, `paint_icon` (the Name cell switches to it, with no behaviour change)
      and `drive_entry`;
    - `drive_buttons_row`, the combo list loop and `drive_menu_popup` use `drive_entry`;
    - the closed combo's layout job and its slot painting;
    - the retain after the combo's fresh `list_drives` (5.13 "Drive entries", "Closed combo",
      "Retain triggers", 1).
  - Tests (headless, the F26.11 examples except those T91 covers):
    - buttons mode: each slot's texture is its drive's, `C:` is selected with its icon drawn,
      each button's height is unchanged, its width grows by exactly `side + icon_spacing`, and a
      click on `D:`'s icon reports `D:\`;
    - combo mode: the closed combo's rect is identical with drive icons on and off. The `C:` text
      starts `side + icon_spacing` further right. The slot shows `C:`'s texture, and a click on
      the slot opens the list;
    - the open combo list (real `list_drives`, assert on `C:\` only): its item has the icon, and
      the list's width is unchanged;
    - Alt+F1: menu entries with icons, and the highlighted entry's icon drawn on `accent`;
    - a share: `\\` with an empty slot, and no drive key asked;
    - drive icons off: every T38/T61/T70 rect assertion and the T51 layout-helper rects are
      unchanged, and no image is painted in a drive widget;
    - F25's existing Name-cell tests still pass with the shared `paint_icon`.
  - Manual check (headless screenshots are enough): all three built-in themes, the selected
    drive button, the hovered and open combo, and the highlighted menu entry.
  - Deps: T91.
- [x] T93 (F26): The Windows drive provider.
  - `icons/windows.rs`: `lookup_icon` refuses a `Drive` key that fails `is_drive_root` before any
    OS call, and passes `shell_flags(key)`. Update the `// SAFETY:` comment (5.13 "Windows
    provider").
  - `main.rs`: `set_drive_icon_provider` with the `SystemIconProvider` factory, on Windows only.
  - Tests: none touch the OS. `cargo build` and clippy on Windows check the change.
  - Manual checks on Windows, recorded in the task report (they also answer 2.26's expected
    icons):
    - the system drive, another fixed disk, a USB stick, an optical drive with a disc, a mapped
      network drive (`net use Z: \\server\share`), and a `subst` or cloud drive if available:
      each icon matches Explorer's, in buttons mode, in the combo, in its list and in the drive
      menu;
    - unplug the USB stick, switch to another window and back (F18.5), plug in a different
      stick, switch again: the new stick's icon shows;
    - a mapped network drive whose server is then made unreachable (unplug the network after
      the list was read), then open the combo or Alt+F1: the UI stays responsive, the other
      drives' icons and the file icons still show, and the app closes at once. Record how long
      the lookup took, or that it never returned;
    - at 100 % and 150 % scaling: the drive buttons are no taller, and the closed combo has
      not moved or changed size;
    - with GDI and USER object counts in Task Manager: no growth after opening the combo list 20
      times.
  - Deps: T92.

### Tasks for going up from a share root (T94)

T93 is the highest done task, and T86-T89 stay reserved by `docs/UX_REVIEW.md`, so this task is
T94. It builds only on the done T80 and T81. It touches no `src/ui/**` file, so it needs the code
review and the tests, but no ux-reviewer approval. It follows the user's decision on Q114 and the
assumptions in section 19 (Q130-Q134).

- [x] T94 (F23): Backspace and Ctrl+PageUp at a share root go up to the server's share list
  (F23.15).
  - `app.rs` (5.14):
    - add `open_server`. The body of `open_typed_path`'s `Server` branch moves into it
      unchanged, and the branch calls it;
    - add `share_root_server`;
    - give the `GoUp` arm its three steps;
    - make `confirm_dialog`'s `Server` retry use `share_list_landing` instead of `Landing::Top`;
    - update the doc comments that describe the old behaviour (the `GoUp` arm,
      `share_list_landing`, and `start_share_list`'s landing note). The comments that say
      `GoUp`/`GoRoot` do nothing in a share *list* are still true and stay.
  - Existing tests that change (`tests/app.rs`). Every other existing test must pass unchanged:
    - `inside_a_share_go_up_stops_at_the_root_and_enter_reads_a_folder_in_the_background`:
      remove the `dispatch(Command::GoUp)` at the share root, and keep the `GoRoot` no-op and its
      assertions. Rename it to
      `inside_a_share_go_root_stays_at_the_root_and_enter_reads_a_folder_in_the_background` and
      fix its comment. The later `await_result` counts (2 and 3) stay;
    - `cd_docs_then_up_twice_and_cd_dotdot_all_stay_at_or_return_to_the_share_root`: follow the
      new F23.13 order:
      - after the first `GoUp` (result 3, cursor on `docs`), `cd ..` gives result 4: still the
        share root, the cursor on `docs`, and no dialog;
      - then `GoUp`: the status is `Connecting to \\srv...`, and the panel is still at the root;
      - after result 5: the path and `floor` are `\\srv`, the rows are `Music`, `private` and
        `share`, and the cursor is on `share`.
      Rename it to `cd_docs_up_and_cd_dotdot_stay_in_the_share_then_up_lists_the_shares` and
      rewrite its comment.
  - Existing tests that must stay unchanged. They pin the parts F23.15 does not change:
    - `tests/panel.rs`: `a_floor_stops_plan_up_and_is_where_plan_root_goes` and
      `plan_up_and_plan_root_are_none_at_a_drive_root`;
    - `tests/app.rs`: `cd_dotdot_in_a_share_list_does_nothing`, and the T80 and T81 `cd \\srv`
      and `\\locked` tests;
    - `src/ui/keys.rs`'s mapping tests;
    - `src/ui/mod.rs`'s F11 tests, including the one where Ctrl+PageUp does nothing at a drive
      root.
  - New tests, in `tests/app.rs` with `net_rig` (5.14 "Test seam"), one for each F23.15 example:
    - `GoUp` at `\\srv\share\`: the pending status and the panel still at the root before the
      result. After it: the path, `floor`, the rows, the cursor on `share`, no marks, and exactly
      one `share_calls` entry, `("srv", None)`;
    - with `command_line = "abc"`, `GoUp` at the share root: the same share list, and
      `command_line` is still `abc`;
    - from `\\srv\share\docs`: the first `GoUp` reads the root and adds no `share_calls` entry.
      The second one lists the shares;
    - at the share root, `GoRoot` and `cd ..` start no `list_shares` call and leave the panel
      there;
    - in the share list reached by `GoUp`: `GoUp` and `GoRoot` change nothing and add no
      `share_calls` entry;
    - `cd \\SRV\share`, then `GoUp`: the path is `\\SRV`, and the cursor is on `share`;
    - `cd \\locked`, OK with `bob`/`pw`, Enter on `data`, then `GoUp`: no dialog, the cursor on
      `data`, and the last `share_calls` entry has `bob`/`pw`;
    - `\\locked\Music` in the mounts:
      - the dialog and its exact text;
      - Cancel: the panel is unchanged, and there is no dialog and no error;
      - `bob`/`bad`: the error line;
      - `bob`/`pw`: the rows `data` and `Music`, with the cursor on `Music`. This checks the
        retry's landing;
    - the `nosrv` and `empty` errors, with the panel still at the share root and `floor`
      unchanged;
    - `\\srv\C$` in the mounts: the cursor on row 0;
    - the blocked fake: the status, `CursorDown` and `SwitchPanel` work, the timeout text, and
      the panel at the share root. After the gate opens, the late result is ignored;
    - `GoUp`, then `cd <L>` before the result: the panel is at `L` and stays there after the
      late result;
    - a quick search open (`QuickSearchType`), then `GoUp`: `search` is `None` and the list
      starts;
    - a modal dialog open (`Dialog::MkDir`), then `GoUp`: nothing starts.
  - Manual check on Windows, recorded in the task report. This is the user's case:
    - open `\\<server>\<share>` on a real server or NAS (for example `\\naska\Other`) and press
      Backspace. The share list appears with the cursor on that share, and Enter goes back in;
    - the same with Ctrl+PageUp, and with Ctrl+PageUp while the command line has focus;
    - Ctrl+\ at the share root does nothing;
    - if one is available, a server that needs other credentials for listing: the dialog, then
      the list with the cursor on the share just left.
  - Deps: T81 (done). The manual check uses T82's backend (done).

### Tasks for F27 (T95) and F28 (T96-T98)

T94 is the highest done task. T52, T53, T55-T59 and T86-T89 stay reserved by
`docs/UX_REVIEW.md`, so these start at T95. They build only on done tasks. T95 and T98 touch
`src/ui/**`, so they also need the ux-reviewer's approval. They go ahead on the assumptions in
section 20 (Q135-Q142).

**T52 is retired.** `docs/UX_REVIEW.md` finding 6's candidate T52 (a weaker row hover tint) is
superseded by F27, which removes the tint (SPEC item 27). It must not be implemented, and its ID
stays unused. T95 resolves finding 6.

Do T95 first. It does not depend on F28, and it changes the row tests that T98's header tests
sit next to.

- [x] T95 (F27): Remove the panel rows' mouse-hover highlight.
  - `ui/panel_view.rs` (5.15): `row.set_hovered(false)` after `row.set_selected(..)`, and the
    comment updates. Nothing else changes.
  - Existing tests that change (in `ui/panel_view.rs`). Every other existing test must pass
    unchanged:
    - `hovering_a_row_keeps_the_base_hover_tint_not_the_scrollbar_override` becomes
      `hovering_a_row_paints_no_hover_tint`, for `Light`, `Dark` and `Warm Paper`. After the two
      hover passes over row 5:
      - no rect in row 5's band is filled with `visuals_for(theme).widgets.hovered.bg_fill` or
        with the T48 thumb hover colour;
      - row 5's fills, left of the scroll bar, equal those of the settled frame before the
        hover;
      - the scroll bar's track and thumb are still painted, once each;
      - a click at the same point reports `PanelClick::Cursor(5)` (the sanity step, 5.15);
    - `table_rows_are_clipped_to_the_table_area_in_end_and_hover_frames`: drop
      `("hover-tint", hover_fill)` from the hover frame's `must_see`, and replace "row f044
      should be hover-tinted" with "no rect in row f044's band is filled with the hover colour".
      Both frames' clip checks stay.
  - New tests (headless, `selectable_labels` off):
    - hovering the cursor row of the active panel: its fills and its `cursor_text` text are the
      same as without hover;
    - hovering a marked row: its text stays `marked_text`, and its fills equal the no-hover
      frame's;
    - hovering a row of an inactive panel (`active = false`): no hover fill;
    - with icons on (`FakeIconProvider`, as the F25 tests use), the pointer on row 5's icon
      slot: no hover fill, and a click there still reports `PanelClick::Cursor(5)`.
  - Manual check (headless screenshots are enough for the themes): in all three built-in themes,
    move the pointer across both panels. No row changes. Click, double-click and Ctrl+click
    still work. The scroll bar thumb still changes under the pointer, and the drive buttons and
    the drive combo still show their hover.
  - Deps: none (T48, T51 and T84 are done).
- [x] T96 (F28): Sort orders and the sort itself.
  - `fs/sort.rs` (new): `SortColumn`, `SortDirection`, `SortOrder` (with `Default` and
    `toggled`) and `sort_entries_by` (5.16 "Sort algorithm"). `fs/mod.rs`: `pub mod sort;`, the
    re-exports, and its module comment. `fs/listing.rs`: `sort_entries` calls
    `sort_entries_by(entries, SortOrder::default())`, and its doc comment names F28.
  - Tests (unit, in `fs/sort.rs`, every OS):
    - the F28.3 table: each of the eight orders gives exactly its row, with `[..]` first;
    - the F28.3 "More examples": the Ext example, a `None` time first under Date ascending and
      last under Date descending, `A.txt`/`a.txt` in both directions, and a list without `[..]`
      (a drive root) that keeps directories before files;
    - the result does not depend on the input order: the F28.3 entries reversed, and rotated by
      three, give the same eight results;
    - `sort_entries` and `sort_entries_by(.., SortOrder::default())` both give F1.2's example
      order;
    - `SortOrder::default()` is Name ascending, and `toggled` gives F28.2's example sequence step
      by step;
    - the existing `tests/listing.rs` F1.2 tests and the `tests/net.rs` share-list tests pass
      unchanged.
  - Deps: none (T2 is done).
- [x] T97 (F28): The per-panel order and the `SortBy` command.
  - `panel.rs` (5.16): the `sort_order` field, `sort_order`, `set_sort_order`, `apply_listing`
    sorting its incoming entries, and the doc comments. `command.rs`: `SortBy(SortColumn)` with
    a doc comment. `app.rs`: the `dispatch` arm.
  - Tests in `tests/panel.rs`:
    - a newly opened panel is Name ascending;
    - `set_sort_order` on the F28.3 entries:
      - the rows match the table for each of the eight orders;
      - the cursor on `README` moves from row 8 to row 4 under Name descending;
      - the cursor on `[..]` stays on row 0;
      - with empty `entries` the cursor stays 0;
    - marks on `b.txt` and `Gamma` survive every order, `is_marked` is true at their new rows,
      and `summary()` does not change;
    - `apply_listing` at Date descending, with the F28.3 entries passed in reversed order: the
      rows are in Date descending order. With `Landing::Focus("Gamma")` the cursor is on row 2,
      with `Landing::Keep` it stays on its name, and with `Landing::Top` it is on row 0;
    - real subdirectories `a`, `b` and `c` at Name descending: the rows are `[..]`, `c`, `b`,
      `a`. `enter` on `a` and then `go_up` keep Name descending with the cursor on `a` (row 3),
      and `refresh` keeps the order.
  - Tests in `tests/app.rs`:
    - F28.2's example sequence with `Command::SortBy` on the left panel, while the right panel
      stays Name ascending. After `SwitchPanel`, `SortBy(Date)` changes only the right panel;
    - `SortBy` closes an open quick search (`search` is `None`) and ends a Shift sweep. It does
      nothing while `Dialog::MkDir` is open;
    - `SortBy` changes neither panel's `path`, nor `command_line`, nor `settings`;
    - F28.5's F7 example: directories `a` and `c`, Name descending, F7 with `b`, OK. The rows
      are `[..]`, `c`, `b`, `a`, and the cursor is on row 2.
  - Deps: T96.
- [x] T98 (F28): The keys, the scrolling and the header mark.
  - `ui/keys.rs`: Ctrl+F3-Ctrl+F6 in `map_key` and `map_command_line_key` (5.16 "Keys"), and
    both doc comments. `ui/mod.rs`: the scroll keys (5.16 "Scroll"). `ui/panel_view.rs`:
    `header_title`, `sort_mark_points`, the three constants and the header closure (5.16
    "Header mark").
  - Existing tests that change (`ui/keys.rs`):
    - `f3_and_f4_with_shift_ctrl_or_alt_give_none`: drop the `Modifiers::CTRL` assertion (F3
      and F4 with Ctrl now sort). The Shift, Alt, Ctrl+Alt and Shift+Alt assertions stay. Rename
      it `f3_and_f4_with_shift_alt_or_ctrl_alt_give_none`;
    - `map_command_line_key_leaves_f3_and_f4_to_the_field`: drop the `Modifiers::CTRL`
      assertion. The others stay.
    Every other existing test must pass unchanged. If a test counts every shape painted in the
    table area and now sees the one mark, let it allow exactly that mark, and say so in the
    report.
  - New tests:
    - `keys.rs`:
      - Ctrl+F3, F4, F5 and F6 give `SortBy(Name)`, `SortBy(Ext)`, `SortBy(Date)` and
        `SortBy(Size)` in `map_key` and in `map_command_line_key`, also with `CTRL | COMMAND`;
      - Ctrl+Shift, Ctrl+Alt, Shift and Alt with F3-F6 give `None` in `map_key`, and plain
        F3-F6 still give View, Edit, Copy and Move;
      - `map_search_key`, `map_drive_menu_key` and `map_bookmark_menu_key` give `None` for
        Ctrl+F3-Ctrl+F6;
    - `panel_view.rs`, `sort_mark_points`: F28.7's geometry for both directions, for a given
      rect;
    - `panel_view.rs`, headless frames, for each of the eight orders:
      - exactly one mark, beside the right title, pointing the right way, filled with
        `strong_text_color()`, its left edge 4 px after the title's right edge, and its centre
        within 1 px of the title's centre height;
      - the four titles' text rects, the table area's fill, the rows' text rects and the status
        line's text rect equal those of the Name ascending frame;
      - the inactive panel (`active = false`) shows its mark too;
    - `ui/mod.rs`, headless `CommanderApp`:
      - Ctrl+F5 sorts the left panel by Date. Tab, then Ctrl+F5 sorts only the right panel;
      - with the command line focused and `abc` typed, Ctrl+F3 sorts, and the field keeps `abc`
        and its focus;
      - with a quick search open, Ctrl+F6 closes it and sorts;
      - with the drive menu or the bookmark popup open, Ctrl+F3 changes no order and the popup
        stays open. With a dialog open, it changes nothing;
    - `ui/mod.rs`, scrolling: a left panel with 60 files and the cursor on row 1 (`f000`).
      Ctrl+F3 gives Name descending with the cursor on `f000` at the last row, and on the next
      frame `f000`'s text is painted inside the table area.
  - Manual check on Windows, recorded in the task report:
    - Ctrl+F3-Ctrl+F6 reach the app (Windows does not take Ctrl+F4) and sort as F28.2-F28.4
      say, in a local folder and in a share;
    - the marks look right in all three themes and in both panels, and nothing moves when the
      order changes;
    - when the scroll bar appears and disappears, the marks stay next to their titles.
  - Deps: T97, T95.

### Tasks for F29 (T99) and F30 (T100-T102)

T98 is the highest done task. T52 (retired), T53, T55-T59 and T86-T89 stay reserved by
`docs/UX_REVIEW.md`, so these start at T99. They build only on done tasks. T99, T101 (its
`ui/keys.rs` part) and T102 touch `src/ui/**`, so they also need the ux-reviewer's approval. They
go ahead on the assumptions in section 21 (Q143-Q155).

Do them in the order listed. T99 is independent of F30. T100 is the storage and the recording,
T101 the egui-free popup model and the keys, and T102 the screen.

- [x] T99 (F29): Hide the command-line row while it is empty and unfocused.
  - `ui/mod.rs` (5.17 "Frame order" step 6 and "Scroll"): compute `bar_visible` after
    `handle_keyboard`, as `!state.command_line.is_empty() || <field has focus>` (T102 adds the
    history popup). Show `egui::Panel::bottom("command_line")` only when it is true. Add the
    `bool` to both scroll keys. Update the F12.1 comment above the panel.
  - `ui/command_line.rs`: the doc comment of `focus_and_move_cursor_to_end` (5.17). `show`'s
    signature does not change in this task.
  - No `AppState` change.
  - Existing tests that change: a test that reads the command-line field's response or rect, or
    that needs the row on screen, in a frame where the field is empty and has no focus, now finds
    no field. Known ones are in `ui/mod.rs`: the control-radius test that reads the command-line
    field's frame, and the two F19.7 rect tests that assert "the command-line field does not
    move". Give each of them a non-empty `state.command_line` in its setup, which does not change
    what it checks. Treat any other test that fails only because the row is hidden the same way,
    and list every changed test in the report. Every other existing test must pass unchanged.
  - New tests (headless `CommanderApp`, a tempdir with the subfolder `sub` in the left panel):
    - every F29.6 example;
    - fresh start: the prompt text is not painted, and no response for `command_line_id()` is
      recorded on that pass;
    - F29.4: with the row hidden and with it shown (text `x`, no focus), both table areas have
      the same top, left and right, and their bottoms differ by the command line panel's height
      (±1 px). The path headers, the drive combo (and, in buttons mode, the drive buttons) and the
      column headers have identical rects;
    - typing `c` on a fresh start: on that same frame the row is shown, the field has focus, its
      text is `c`, and its `TextEditState` cursor is at 1 (this checks the focus request on a
      field that was never built before, 2.30);
    - Esc in a focused field with text: on that frame the text is empty and the row is hidden;
    - the operations strip example of F29.6, with the strip made visible the way the existing
      strip tests do;
    - the 60-file scroll example of F29.6.
  - Manual checks, recorded in the task report:
    - start the app: no command line, and the panels reach the bottom (or the operations strip);
    - type a command: the row appears at once, and the panels' bottom moves up by one row;
    - Esc, a successful `cd`, and a click on a panel row with an empty field each hide it;
    - with a long path (the prompt front-elided) and in all three built-in themes, the row looks
      as before when it is shown;
    - during a copy, the strip stays at the bottom whether the row is shown or hidden.
  - Deps: none (T43 and T44 are done).
- [x] T100 (F30): History storage and recording.
  - `settings.rs`: `COMMAND_HISTORY_CAP`, `CommandHistorySettings` with `record`, `enforce_cap`
    and `matches`, `Settings::command_history`, and `enforce_cap` in `from_toml_str` (5.17).
  - `app.rs`: `run_command_line` records and calls the private `save_history`
    (5.17 "Recording and saving"). `confirm_settings` keeps the live history (5.17 "Settings OK").
  - Tests:
    - `settings.rs` unit tests:
      - `record`: `  dir  ` is stored as `dir`; empty and whitespace-only give `false` and change
        nothing; a new text is appended; an older duplicate moves to the end, with the list
        otherwise in the same order; the newest entry again gives `false` and changes nothing;
        `DIR` and `dir` are both kept (exact comparison); 200 entries plus a new one gives 200
        with the oldest gone; recording an existing entry at 200 keeps 200 and drops nothing;
      - `enforce_cap`: 250 entries keep the last 200 in order; 200 or fewer are unchanged;
      - `matches`: every row of the F30.5 table on the example history, plus `ÄB` matching
        `xäby` (Unicode lowercase);
    - `tests/settings.rs`:
      - the default is an empty list, and the default settings write the `[command_history]`
        table;
      - a round trip with `cd "C:\Program Files"`, `echo 'a' & dir` and `\\srv\share` keeps every
        character and the order;
      - a file without `[command_history]` loads an empty list;
      - `commands = "x"` and `commands = [1]` make the file invalid;
      - a file with 250 entries loads the newest 200 (`load_from`);
    - `tests/app.rs`, with `settings_location` in a tempdir and the recording launcher (each case
      also checks the file):
      - `cd sub` (success), `cd nosuch` (the F12.8 dialog), bare `cd`, and `dir /b` with a
        launcher that succeeds and one that fails (F21.6): each is recorded, newest last;
      - an empty and a whitespace-only field record nothing and write no file;
      - `  dir /b  ` after `dir /b` and `git status`: the list is `git status`, `dir /b`;
      - `run_command_line` while a dialog is open records nothing;
      - with `settings_location = None`: the command is recorded in `state.settings`, no dialog
        opens, and the command is still handled;
      - open Settings, run a command, `confirm_settings`: the command is in `state.settings` and
        in the file; the same with a changed settings folder (the moved file holds it); Cancel
        leaves the history unchanged.
    - Existing tests that compare `state.settings` or the settings file after `run_command_line`
      now also see the history. Adjust them to allow it and list each one in the report. Every
      other existing test must pass unchanged.
  - Deps: none (T76 and T63 are done).
- [x] T101 (F30): History popup model, commands and keys (the egui-free part).
  - `command.rs`: the `History*` commands, with doc comments.
  - `app.rs`: `HistoryMenu`, `history_menu`, `command_line_focus_request`, `history_matches`,
    `sync_history_filter`, `choose_history`, `close_history_menu`, the 5.17 "Dispatch" rules, the
    dispatch-order rule with `is_history_command`, `begin_path_edit` closing the popup, and
    `run_command_line` closing it.
  - `ui/keys.rs`: Ctrl+Up/Ctrl+Down in `map_key` and `map_command_line_key`, the new
    `map_history_menu_key`, and the doc comments of all three.
  - Existing test that changes (`ui/keys.rs`): `ctrl_arrow_up_gives_none` becomes
    `ctrl_arrow_up_opens_the_history_popup`. It asserts `Some(Command::HistoryMenu)`, and that
    the result is not `CursorUp`. Every other existing test must pass unchanged.
  - Tests:
    - `keys.rs` unit tests:
      - Ctrl+Up and Ctrl+Down give `HistoryMenu` in `map_key` and `map_command_line_key`, also
        with `CTRL | COMMAND`;
      - Shift+Ctrl and Ctrl+Alt with Up/Down give `None` in `map_key`. Plain Up/Down still give
        `CursorUp`/`CursorDown`, and Shift+Up/Down still give `SelectUp`/`SelectDown`;
      - the full `map_history_menu_key` table, and `None` for Tab, Space, a letter, Home, End,
        Insert, Delete, Backspace, Shift+Up, Alt+F1 and Ctrl+D;
      - `map_drive_menu_key(ArrowUp, CTRL)` is still `None`, `map_bookmark_menu_key(ArrowUp,
        CTRL)` is still `BookmarkMoveUp`, and `map_search_key(ArrowUp, CTRL)` is still `None`;
    - `tests/app.rs`, with the example history in `state.settings.command_history`:
      - `HistoryMenu` with an empty `command_line`: `highlighted == Some(4)`,
        `query == ""`, and `command_line_focus_request` is set;
      - `HistoryOlder` ×2 gives `Some(2)`; `HistoryNewer` gives `Some(3)`; `HistoryOlder` at the
        oldest and `HistoryNewer` at the newest change nothing;
      - `HistoryChoose` on `Some(3)`: the popup is closed, `command_line == "git log --oneline"`,
        the focus request is set, the launcher recorded nothing, and the history is unchanged;
      - with `command_line = "git"`: `HistoryMenu` gives `Some(3)`, and `HistoryOlder` ×2 gives
        `Some(1)`. Then `command_line = "git s"` and `sync_history_filter()` give `Some(1)`, and
        `command_line = "zz"` gives `None`. `HistoryChoose`, `HistoryOlder` and `HistoryNewer`
        then change nothing, and the popup stays open;
      - an empty history: `HistoryMenu` opens with `None`, and `HistoryChoose` does nothing;
      - the `History*` commands other than `HistoryMenu` are ignored while no popup is open, and
        `HistoryMenu` while it is open changes nothing;
      - `HistoryMenu` is ignored with `Dialog::MkDir` open; it closes a quick search and ends a
        Shift sweep;
      - `CursorDown` while the popup is open closes it first; `DriveMenu(Left)` and `BookmarkMenu`
        close it, and `HistoryMenu` closes an open drive menu and bookmark popup;
      - `begin_path_edit` closes it; `run_command_line` closes it;
      - `choose_history` while a dialog is open does nothing; with an index out of range it only
        closes the popup.
  - Deps: T100.
- [x] T102 (F30): History popup on screen and keyboard routing.
  - `ui/command_line.rs`: `show` returns the field's rect; `history_popup`,
    `HistoryPopupOutput` and the constants (5.17 "History popup").
  - `ui/mod.rs`: the 5.17 "Keyboard (F30)" steps (`history_menu_event`), and the 5.17 "Frame
    order" steps 2, 3, 4, 6 (adding the popup to `bar_visible`), 7 and 9.
  - Headless tests (`ui/mod.rs`, with the example history and `settings_location` in a tempdir;
    `ui/command_line.rs` for the popup on its own):
    - every F30.9 example that involves keys, clicks or the screen;
    - Keys:
      - a Ctrl+Up key event (`Modifiers::CTRL`, no text event) with the panels focused and the row
        hidden: on that frame the row is shown, the field has focus, and the popup is open;
        `state.search` stays `None`;
      - Ctrl+Up followed by `Text("g")` in the same batch: the popup is open and the field holds
        `g`;
      - with the field focused and `abc` typed with the text cursor at 1, Ctrl+Up: the field
        still holds `abc`, and the cursor is at 3;
      - while open: Up/Down move the highlight and change neither the field nor the panel
        cursor; Space and typed text go into the field; Backspace edits the field and does not
        go up a folder; Delete does not delete files; F7 opens no dialog; Tab, Ctrl+PageUp,
        Ctrl+D, Ctrl+F3 and Alt+F1 change nothing;
      - Esc closes the popup, and the field keeps its text and focus; a second Esc clears it, and
        the row is hidden;
      - Enter on the highlighted entry: the field holds that entry with the text cursor at its
        end, the popup is closed, and nothing was launched. A second Enter launches it.
    - Rendering, for each built-in theme where colours are checked:
      - the popup's bottom-left corner is the field's top-left corner, and its width is the
        field's width (±1 px);
      - rows in history order, newest at the bottom; the highlighted row painted in `on_accent`
        on `accent`; the hint visible; `No commands yet.` and `No matching commands.` in their
        cases;
      - on the frame where typing changes the number of rows (from 5 to 2), the painted popup's
        bottom is still on the field's top (±1 px);
      - a command longer than the popup ends with `…`, and starts with the command's first
        characters;
      - with 40 entries, at most 12 rows are visible, the newest is visible when the popup opens,
        and after 39 Ups the oldest is visible;
      - in a window about 300 px tall with the row shown, the popup's top stays inside the
        window, and the hint is visible.
    - Mouse:
      - a click on a row: the field holds that entry, the popup is closed, the field has focus,
        and nothing was launched;
      - a press on a row, then its release on a later frame: the popup stays open between the
        two frames, and the release chooses the row (F30.8, the press-inside rule);
      - a click on the hint keeps the popup open and the field focused;
      - a click inside the field keeps the popup open;
      - a click on a panel row closes the popup and moves the cursor.
    - Closing: a close request in `RawInput` with the popup open opens the F17.3 dialog and leaves
      `history_menu` as `None`.
    - F19.7: with the popup open and closed (the field focused and holding `x` both times),
      these rects are identical: both table areas, both path headers, the combo or the buttons,
      and the command-line field.
  - Manual checks, recorded in the task report:
    - Ctrl+Up and Ctrl+Down from the panels and from the command line, in all three built-in
      themes, with both panels active in turn;
    - type to filter, choose with Enter and with a click, edit the text, then run it;
    - restart the app: the history is the same;
    - Windows does not take Ctrl+Up/Ctrl+Down (no virtual-desktop or IME shortcut fires), on a
      US layout and on a Slovak or Czech layout (AltGr+Up does not open the popup);
    - Alt+F4 with the popup open;
    - a very long command: cut with `…`, and its tooltip shows it in full.
  - Deps: T101, T99.

### Tasks for F31 (T108), F32 (T109) and F33 (T110-T111)

T102 is the highest done task, and T103-T107 stay reserved by `docs/UX_REVIEW.md`, so these
start at T108. They build only on done tasks and on each other as listed. Every one of them
touches `src/ui/**`, so each also needs the ux-reviewer's approval. They go ahead on the
assumptions in section 22 (Q156-Q167). T108, T109 and T110 are independent of each other; do
them in the order listed.

- [x] T108 (F31): Volume labels in the drive menu.
  - `fs/volume.rs` (new) and `fs/mod.rs`: `drive_key`, `clean_label`, `LabelLookup`,
    `VolumeLabels`, and the Windows `system_volume_label` (5.18 "Volume labels").
  - `app.rs`: `DriveMenu::labels`, `AppState::volume_labels` (`disabled()` in `new` and
    `new_with_repaint`), `set_volume_label_lookup`, `poll_volume_labels`, and the refresh in the
    `DriveMenu(side)` dispatch.
  - `ui/mod.rs`: `poll_volume_labels()` once per frame before the panels.
  - `ui/panel_view.rs`: `drive_menu_text`, the menu's entries and its no-wrap style.
  - `main.rs`: install the lookup on Windows.
  - Existing tests that change: every `DriveMenu { .. }` literal gains
    `labels: vec![None; <drive count>]`. Every other existing test, F20's and F26's included,
    must pass unchanged.
  - Tests:
    - `fs/volume.rs` unit tests (every OS):
      - `clean_label`: `Data` -> `Data`; `  Data  ` -> `Data`; `DATA` followed by seven spaces
        -> `DATA`; `Da\tta` -> `Data`; `""`, `"   "` and `"\u{0}"` -> None; `Žilina 2` keeps its
        characters;
      - `drive_key`: `C:\`, `c:\`, `C:` and `c:/` -> `C:\`; a UNC root, `C:\Windows`, a
        relative path and `1:\` -> None;
      - `VolumeLabels` with a fake lookup (a map from root to raw text, a call log, and an
        optional gate that blocks one chosen root until released), polling until
        `!waiting()` with a deadline, never a fixed sleep:
        - `disabled()`: `refresh` calls nothing, `label` is None, `waiting` is false;
        - one `refresh` of four drives calls the lookup four times; `label` gives the cleaned
          answers, and None for an empty or failed one; the repaint callback was called for
          each answer;
        - a second `refresh` while one drive is blocked asks only the other three again;
        - `refresh` with a shorter list forgets the missing drive's answer; the same list again
          forgets nothing;
        - `refresh` and `poll` return at once while a lookup is blocked (each under 100 ms);
        - `poll` returns false when nothing arrived and true when something did;
        - an answer that arrives after its drive was forgotten is stored;
    - Windows-only unit test: `system_volume_label` of `%SystemDrive%\` returns without a
      panic (Some or None); for the first letter from `D` to `Z` not in `list_drives()` it
      returns None (skip if every letter is used); for `\\srv\share\` it returns None without
      an OS call;
    - `tests/app.rs`, with a fake drive list and the fake lookup (no test chooses a fake drive,
      since its root does not exist on disk):
      - `DriveMenu(Left)`: `labels.len() == drives.len()`; after `poll_volume_labels` until
        `C`, `D` and `E` have answered, the labels are `Some("Windows")`, None, `Some("Backup")`,
        None (F still blocked);
      - close and reopen: the earlier labels are in `labels` at once; the call count matches
        F31.9;
      - `DriveMenu(Left)` then `DriveMenu(Right)` refreshes again;
      - with `C: Windows` listed and no `W:` drive, `DriveMenuLetter('W')` changes nothing and
        the menu stays open (F31.7);
      - with no lookup installed, `labels` is all None and nothing is called;
    - headless UI tests (`ui/mod.rs`, F26's helpers for finding painted text):
      - every F31.9 example that involves the screen;
      - with a label longer than any drive letter: the highlighted entry is painted in
        `on_accent` on `accent` in every built-in theme, and its text galley is one row with the
        whole text (no `…`), inside the popup's frame rect, two frames after the answer;
      - with drive icons on (F26's fake factory), the icon is still painted before the text;
      - the closed combo's rect and text, and each drive button's rect and text, are identical
        with the lookup installed and without it, before and after Alt+F1.
  - Manual checks, recorded in the task report: drives with labels, a USB stick with no label
    and one with a FAT label, an optical drive with a disc, a mapped network drive (also with
    its server unreachable: the menu still opens at once and the other labels arrive), renaming
    a volume in Explorer and reopening the menu, choosing a labelled drive with Enter and with
    its letter, all three built-in themes, combo and buttons mode.
  - Deps: none (T61 and T90-T93 are done).
- [x] T109 (F32): Tab and Shift+Tab in every dialog, and Enter on the focused button.
  - `ui/dialogs.rs`: `DialogButton`, `DialogButtons`, `main_dialog_scope`, `focused_button`;
    every dialog registers its buttons; the two `move_focus(FocusDirection::None)` calls are
    removed; the doc comments are rewritten (5.18 "Dialog focus").
  - `ui/mod.rs`: `handle_keyboard`'s dialog branch (5.18 "Keyboard").
  - `ui/settings_view.rs`: `settings_buttons_scope`, the registration from the real bar build,
    and the Enter rule.
  - Every existing test must pass unchanged, the dialog focus tests (`dialog_focus_tests`, the
    F17 focus tests, the Credentials Tab test) and T46's Tab-order test included. If a test
    fails only because Enter now presses a focused non-default button that the test had focused
    on purpose, list it in the report with the reason before changing it.
  - Tests (headless frames through `CommanderApp::frame` unless noted; a Tab is a key press
    event; after each Tab or Shift+Tab, one more idle frame runs before focus is checked):
    - every F32.9 example;
    - the focus is identified by id: the field ids already used by the existing tests, and the
      button ids from `DialogButtons::load(ctx, main_dialog_scope())`;
    - in each of the six dialogs, Tab pressed (number of controls + 1) times from the opening
      focus returns to it, visiting the F32.1 order, and Shift+Tab visits it backwards;
    - after 10 Tabs in each dialog, the focused id is always one of that dialog's controls,
      and `state.active` has not changed;
    - after enough idle frames that nothing else asks for a repaint (the dialog's fade-in and
      the startup frames are over), a frame with a Tab press has a zero `repaint_delay` in
      `FullOutput::viewport_output[ROOT]`, and an idle frame does not;
    - Enter with nothing focused keeps the old rule: Close while running cancels, every other
      dialog confirms;
    - Credentials with an empty user name: Tab goes User name, Password, Cancel (OK disabled),
      and Enter in a field does nothing;
    - `DialogButton::outcome` for all four roles (unit test);
    - Settings (its existing embedded-window test setup): Tab to Cancel, Enter: `cancel_settings`
      ran (the window is closed and a draft change is dropped); Tab to OK, Enter: OK ran; with a
      colour picker popup open, Enter still goes to egui (F6.4).
  - Manual checks, recorded in the task report: each dialog with Tab, Shift+Tab, Enter and Space
    on every control, in all three built-in themes (the focused button must be clearly visible
    in each); the Delete dialog: Tab to No, Enter keeps the file; Alt+F4 with a dialog open.
  - Deps: none (T20, T41, T46 and T70 are done).
- [x] T110 (F33): Track the main window's geometry and save it on exit.
  - `settings.rs`: `WindowSettings`, `NormalPlacement`, `normal`, `with_normal`,
    `Settings::window`.
  - `window_geometry.rs` (new) and `lib.rs`: `PxRect`, `title_bar_rect`, `GeometryTracker`.
  - `app.rs`: `save_window_settings`; `confirm_settings` keeps the live `[window]`.
  - `ui/mod.rs`: `set_window_tracker`, `observe` on pass 0 of each root frame, `on_exit`.
  - `main.rs`: `set_window_tracker(saved)` on Windows.
  - Existing tests that compare whole `Settings` values or whole settings files now also see
    the `[window]` table (`maximized = false` by default). Adjust them to allow it, and list each
    one in the report. Every other existing test must pass unchanged.
  - Tests:
    - `settings.rs` and `tests/settings.rs`:
      - the default writes `[window]` with only `maximized = false`;
      - a round trip with every value set, including negative `x` and `y`;
      - a file without `[window]`, and one with only `maximized = true`, load;
      - `x = "a"`, `width = -5` and `maximized = 1` make the file invalid;
      - `normal()`: Some for valid values and at each boundary (100, 100000, 48, 960,
        ±1000000); None for each value just outside a boundary and for each missing value;
    - `window_geometry.rs` unit tests: `title_bar_rect` at dpi 96 and 144, and its clamping at
      the edges of `i32`; `observe` for every F33.9 headless example and step 1-3 case (minimized,
      fullscreen, `maximized == None`, missing rects, a result outside `normal()`);
    - `tests/app.rs`: `save_window_settings` with a changed value writes the file; with an equal
      value writes nothing (the file stays absent); with no location writes nothing and opens no
      dialog; with the location's folder path taken by a file, fails silently;
      `confirm_settings` after `save_window_settings` keeps the new `[window]`;
    - headless `CommanderApp` (`settings_location` in a tempdir): the F33.9 saving examples
      through frames and `eframe::App::on_exit`; without `set_window_tracker`, `on_exit` writes
      nothing.
  - Manual checks, recorded in the task report: exit through the close button, Alt+F4 and the
    F17 dialog, and from the taskbar while minimized; each time `settings.toml` holds the
    expected `[window]` values.
  - Deps: none (T41 is done).
- [x] T111 (F33): Restore the main window's geometry at start.
  - `window_geometry.rs`: `startup_size`, `startup_position`, `startup_fix`, and the Windows
    `rect_on_any_monitor`.
  - `main.rs`: `NativeOptions` viewport size and maximized, the `window_builder` hook, and
    `set_startup_fix` (5.18 "Restoring").
  - `ui/mod.rs`: `set_startup_fix` and the once-only fix on the first root frame.
  - Tests:
    - `window_geometry.rs` unit tests (every OS):
      - `startup_size`: Some((width, height)) for a valid placement, None otherwise;
      - `startup_position`: the F33.9 example both ways; the rect passed to `on_screen` is
        exactly `title_bar_rect` (recorded by the closure); at dpi 144, `x = 3000` gives
        2000.0 points; None without a valid placement, and then `on_screen` is not called;
      - `startup_fix`: every F33.9 first-frame example; a 2 px difference gives no command and
        a 3 px one gives `OuterPosition`; nothing when `on_screen` rejects the strip, when the
        rects or the scale are missing, or without a valid placement; saved maximized but
        reported normal gives the three commands;
    - Windows-only unit test: `rect_on_any_monitor` is true for (0, 0)-(100, 32), which the
      primary monitor always contains, and false for (-1000000, -1000000)-(-999900, -999968);
    - headless `CommanderApp`: with a fix installed and a mismatching `ViewportInfo` on the first
      frame, that frame's output has the expected commands, and the second frame's has none;
      with matching info, no command; with no fix installed, no command.
  - Manual checks, recorded in the task report: the F33.9 manual list, plus a first start with
    no `[window]` (the window opens as before T111) and a start with hand-edited out-of-range
    values (default size and place, no error).
  - Deps: T110.

### Tasks merged from the UX review backlog (T53-T117)

These were proposed as non-blocking candidate findings in `docs/UX_REVIEW.md` across many
earlier passes, each with its own "What's wrong"/"Why it matters"/"Proposed fix" writeup there -
read the numbered Finding there before implementing each one; the task entries below are
deliberately short pointers, not full restatements. T52 (superseded by F27) and T104 (already
shipped inside T102) are retired/done and excluded. **T44-T48 were ALSO already implemented and
checked off** under the same task numbers in an earlier pass (section "Tasks for the UX review
(T44-T48)" above) - this backlog merge briefly re-added them by mistake; removed again here, no
work needed. T53 was checked against the actual code and found ALSO already resolved, as a side
effect of T54's broader text-field-selection-colour fix (`set_text_field_selection` in
`palette.rs`, applied to every text field in the app including via `command_line.rs`/
`dialogs.rs`/`settings_view.rs`/`panel_view.rs`'s path-edit field, tested across all three
built-in themes) - ticked below with no further work. T56's fix is folded into T112's, since both
are the same `handle_keyboard`-reads-stale-state-before-this-frame's-widgets-run bug class.
T56/T86-T89/T103-T117 keep their own already-assigned numbers from `docs/UX_REVIEW.md`. Each one
touching `src/ui/**` also needs the ux-reviewer's approval, same as any other task.

- [x] T53 (F19): Finding 7. Already resolved - `set_text_field_selection` (palette.rs) sets
  `selection.stroke.color`/`text_cursor.stroke.color` to `palette.cursor_text` (theme-derived,
  not egui's default) at every text-field call site in the app, tested across Light/Dark/Warm
  Paper/a custom theme (`set_text_field_selection_overrides_only_the_three_fields`). No code
  change needed; this entry exists only so the backlog's own bookkeeping reflects it.
- [x] T55 (F19): Finding 8. Make the progress-bar percentage text legible over the `accent` fill
  in every built-in theme. **Decision made**: option (a) - a lighter bar fill (e.g. `accent`
  blended toward `widget_background`) that the existing `text` colour already reads on, keeping
  `ProgressBar::show_percentage()` as-is. Simpler and lower-risk than painting the text ourselves
  (option (b), which would need its own F19.7 layout-invariant check). Confirm the new fill still
  reads clearly as "the accent colour" at a glance (don't lighten it so much it looks grey/inert)
  in all three built-in themes.
- [x] T57 (F19): Finding 10. Decide and apply the colour-swatch radius fix. **Decision made**:
  option (a) - drop colour-picker buttons from F19.5's CONTROL_RADIUS list and add a short note
  there that egui 0.36.2's `color_edit_button_srgb` hard-limits its own radius to 2px, ignoring
  `visuals.widgets.*.corner_radius` (so this is a known, accepted exception, not a bug). Simpler
  and lower-risk than building and maintaining a custom swatch widget (option (b)) for a 2px
  cosmetic difference.
- [x] T58 (F1): Finding 11. Truncate the Date column with an ellipsis at narrow panel widths,
  keeping the scrollbar's reserved space visible.
- [x] T59 (F2): Finding 12. Cap every modal's width to the main window's width minus 32px and let
  long path prompts wrap at any character, so OK/Cancel stay on screen at narrow sizes.
- [x] T86 (F10): Finding 13. Make the Error dialog recompute its width from the current window
  size on every open, instead of keeping a stale width from an earlier, wider open. *(Resolved as
  a side effect of T59's modal_needs_resize mechanism, which is generic over every dialog's
  egui::Id, not Error-specific - confirmed with a dedicated regression test matching this
  finding's exact repro.)*
- [x] T87 (F1): Finding 14. Make Ctrl+click also switch the active panel to the one clicked (like
  a plain click), before toggling its mark - instead of marking a row in a panel that stays
  inactive. *(Done - `ctrl_click_row` sets `self.active = side` right after ending the shift
  sweep/closing the quick search and before the share-list guard, mirroring `click_row`'s own
  order; see F1.12.)*
- [x] T88 (F25): Finding 15. Make the icon cache aware of display-scale changes (key by
  `(IconKey, requested_pixel_size)`, or re-request on a `pixels_per_point` change), instead of
  stretching an icon cached at a different DPI. *(Done - each cache entry is tagged with the `px`
  it was answered at, re-requested on a `native_pixels_per_point` change; the Windows provider
  picks between the OS's small/large icon buckets by target size. Only fully resolves scale
  pairings ~1.75x apart or more; the common 100/125/150% pairings need T119 for an exact match.)*
- [x] T89 (F1/F25): Finding 16. Increase the Name column's minimum width when icons are shown, so
  narrow windows keep a few characters of name visible alongside the icon. *(Done - `shrink_date_width`'s
  budget now uses an icons-aware floor; the Name column's own `at_least` floor stays plain
  `NAME_MIN_WIDTH`, so the table-overflow threshold is unchanged from icons-off. See "Name column
  floor" in section 5.12.)*
- [x] T103 (F29): Finding 17. Add one sentence to the Settings terminal hint saying that typing
  in a file panel opens the hidden command line. *(Done - see F21.7.)*
- [x] T105 (F30): Finding 19. Extend T103's hint sentence to also mention that Ctrl+Up opens the
  command history. Deps: T103 (do T103 first, then this). *(Done - see F21.7; mentions both
  Ctrl+Up and Ctrl+Down per F30.3.)*
- [x] T106 (F30/F24/F20): Finding 20. Call `scroll_to_me` on a popup's highlighted row only on
  frames where the highlight actually changed (opening, Up/Down, a filter change), not on every
  frame, so the mouse wheel and scroll bar can scroll the history popup, the bookmark popup and
  the drive menu freely. Update the "whenever it is not fully visible" wording in 5.17 and the
  matching bookmark-popup/drive-menu wording to match once fixed. *(Done - shared
  `panel_view::highlight_changed` helper; history popup tracks the filtered match list alongside
  the index so a filter change re-scrolls even when the index itself is unchanged. A no-op
  movement key not re-scrolling is a known follow-up, Finding 31/T122.)*
- [x] T112 (F32, absorbs T56/Finding 9): Findings 9 and 21. Fix `CommanderApp::frame`'s dialog
  Enter-handling so it never acts on a same-batch key using state that's stale by one frame: (a)
  Finding 9's original bug - a text field's last keystroke can be dropped when Enter arrives in
  the same batch, because `confirm_dialog()` reads `text` before this frame's `TextEdit` applies
  it; (b) Finding 21's bug - a same-batch Tab-then-Enter can still press the pre-Tab focused
  button, because `focused_button` is read before this frame's Tab is applied. Both are the same
  "read dialog state before this frame's widgets run" class; fix them together (defer the
  Enter's effect to the next frame when either case applies, per Finding 21's own proposed
  mechanism, which Finding 9's writeup explicitly says fits naturally here). Un-ignore
  `tests/transfer_dialog_enter_race.rs`'s test once fixed, and add Finding 21's same-batch
  Tab+Enter headless test on the Delete dialog. *(Done - (b) was already fixed by T109's
  `pending_dialog_enter` deferral; (a) extends the same mechanism to any same-batch text-field
  edit (typed text, paste/cut/IME, Backspace/Delete, Ctrl+H/K/U/W, Ctrl+Z/Y, Shift/Alt+Enter)
  preceding Enter on MkDir/Transfer/Credentials, with a retain-based pre-consume strip so
  keystrokes typed after Enter don't leak in. See 5.18 "Keyboard".)*
- [x] T113 (F14/F32): Finding 22. Make keyboard focus visible on the Settings window's selected
  tab (invisible today - `accent` focus ring on an `accent` fill) in all three built-in themes.
  *(Done - an extra `accent` ring painted outside the tab's pill. See 5.5.)*
- [x] T114 (F32): Finding 23. Give a same-batch wrapping-Tab-then-Enter one extra deferred frame
  before falling back to the dialog's default button, so it resolves against the control Tab
  wrapped to instead of no focus. **Investigate the premise before implementing**: `ui/mod.rs`'s
  own comments from T109/T111's later review rounds say "plain Tab, wrap included, already
  applies within the same pass" (used to justify giving Shift+Tab, but NOT plain Tab, an extra
  deferred frame in T111's `startup_fix`-adjacent work) - this appears to contradict Finding 23's
  premise that a wrapping Tab's focus move isn't visible until the FOLLOWING frame. Reproduce
  Finding 23's exact repro (Close-while-running dialog, No focused, one batch of `[Tab, Enter]`
  wrapping to Yes) against the CURRENT code first; if it's already resolved (or was never actually
  broken this way), say so and tick the box with no code change, mirroring T53 above. Deps: T112
  (touches the same deferral mechanism - do T112 first regardless). *(Premise confirmed real
  against current, post-T112 code - reproduced live: `show_confirm_exit_with_ids` builds Yes then
  No, but F17.5 focuses No by default while a job is running, so a plain Tab from No is a genuine
  wrap (no later widget left in that pass for egui's `give_to_next` to land on); `AppState::
  pending_dialog_enter`'s own doc comment already said as much ("the way a *wrap-around* Tab's
  does") but the code still only ever waited the usual one frame. T109/T111's "already applies
  within the same pass" comments turned out to be about Shift+Tab's `id_next_frame`, a different,
  unaffected mechanism - not actually in conflict with Finding 23 once read against the current
  code. Fixed with a one-shot `pending_dialog_enter_wrap_grace_used` flag: when the one-frame
  countdown reaches 0 but `ctx.memory(|m| m.focused())` is still `None`, wait one more frame before
  resolving instead of falling back to the default immediately. See 5.18 "Keyboard".)*
- [x] T115 (F17): Finding 24. Make the close-request/F17 confirmation check run even while the
  main window is minimized (eframe calls `App::logic` but not `App::ui` then). *(Done - also
  covers occluded, since eframe skips `App::ui` on `!visible()`, not just `minimized`. See 5.4
  "Close handling".)*
- [x] T116 (F33): Finding 25. When a saved window's position is off every monitor and its saved
  size exceeds the fallback monitor's work area, clamp the requested size to the work area (minus
  the window's frame) instead of the monitor's full size, and reposition the window inside that
  work area so its bottom edge stays reachable. *(Confirmed the premise was still real against the
  current, post-T115 code: `startup_size` returned `saved`'s width/height unclamped, relying
  entirely on eframe's own built-in `clamp_size_to_monitor_size` - which limits the request to the
  creation monitor's *full* size, taskbar included, not its work area - exactly Finding 25's bug.
  First fix attempt moved the whole size request into the `window_builder` hook, which the code
  reviewer caught two problems with on review (CHANGES_REQUESTED):
  - MAJOR 1: that move accidentally skipped eframe's own upfront "clamp to the largest connected
    monitor" pass for the ordinary on-screen case too (it runs on `NativeOptions.viewport.
    inner_size` **before** `window_builder` is ever called, so moving the whole request into the
    hook ran too late for it to see). Fixed by splitting the size work in two: `startup_size_raw`
    (the plain, unclamped mapping, restored to `NativeOptions.viewport.inner_size` before
    `run_native`, so eframe's own clamp still runs) and `fallback_size_clamp` (a new function
    returning only the off-screen-fallback **cap**, `None` everywhere else including on-screen,
    consulted from inside the `window_builder` hook to *narrow* `b.inner_size` with
    `b.inner_size.map(|s| s.min(cap))` - a true no-op on-screen, not just one that happens not to
    bind).
  - MAJOR 2: even with the size correctly capped, Windows' own default placement
    (`CW_USEDEFAULT`) is an arbitrary offset from the monitor's top-left (measured live at
    physical (342, 342)), not from the work area's - so the clamped window's bottom edge could
    still sit hundreds of pixels past the work area. Fixed by having `startup_position` request
    the fallback work area's own top-left (converted to logical pixels at the work area's DPI)
    whenever the off-screen fallback applies and a work area is known, instead of leaving the
    position to winit's default.
  `fallback_size_clamp`/`startup_position` take `on_screen` (the same F33.7 check each already
  made) and `fallback_work_area` (`primary_monitor_work_area` for real, via
  `MonitorFromPoint`/`GetMonitorInfoW`/`GetDpiForMonitor`); the size cap is `width`/`height`
  clamped down to the fallback monitor's work-area size in logical pixels, height further reduced
  by the 32-logical-pixel title bar `title_bar_rect` already models as "the frame", both floored
  at `normal()`'s own 100-logical-pixel minimum. Since `startup_position`/`fallback_size_clamp`
  need Win32 monitor calls only safe after the event loop exists, `main.rs` makes both from inside
  the `window_builder` hook, while `startup_size_raw` is set directly on `native_options.viewport.
  inner_size` before `run_native`, same as before T116. See 5.18 "Window geometry".)*
- [x] T117 (F33): Finding 26. When the saved spot is off every monitor and `saved.maximized` is
  true, keep the window hidden until `startup_fix`'s re-maximize cycle has run, so the user never
  sees the small pre-fix frame grow to full screen at launch. Check first that eframe's
  first-frame show logic actually respects `ViewportBuilder::with_visible(false)` before relying
  on it. *(Checked: it does not. eframe's own native backends (`glow_integration`/
  `wgpu_integration`) already force every window hidden at creation, independent of whatever
  `visible` the `window_builder` hook's `ViewportBuilder` requests, AND unconditionally call
  `window.set_visible(true)` right after rendering the first frame's content
  (`EpiIntegration::post_rendering`, upstream's own white-flash-on-startup fix) - both before this
  same first frame's own `ViewportCommand`s (the ones `startup_fix` returns, sent via `ctx.
  send_viewport_cmd` from `CommanderApp::frame`) are applied to the real window. So
  `ViewportBuilder::with_visible(false)` on `NativeOptions`/the `window_builder` hook cannot do
  this job - the window would be shown by eframe itself regardless.
  A first version of this fix bracketed `startup_fix`'s existing off-screen-maximized branch with
  `ViewportCommand::Visible(false)`/`Visible(true)` instead of returning just the two `Maximized`
  commands. Both the code reviewer and the ux-reviewer independently found, from winit 0.30.13's
  own `apply_diff` (`platform_impl/windows/window_state.rs`), that this does not work: every
  `Maximized` change makes winit call Win32 `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)`,
  and both show *and activate* the window regardless of any prior `Visible(false)` - so the real
  sequence was four separate show/hide/activate transitions, not one hidden cycle, and hiding the
  active window again handed window-manager activation to whatever window was previously in the
  foreground; Windows' foreground-lock rules then could not reliably reclaim it. The ux-reviewer
  measured this live: Commander ended up in the foreground 0 times in 12 runs of that build,
  versus 10 of 12 on the pre-T117 baseline - a real, measured regression, worse than the cosmetic
  flash Finding 26 originally reported. That bracket has been reverted; `startup_fix`'s
  off-screen-maximized branch returns just `[Maximized(false), Maximized(true)]` again.
  Fixed instead with a DWM window-cloak, entirely outside `startup_fix`: `window_geometry::
  should_cloak_at_creation(saved, on_screen)` makes the same off-screen-and-maximized check
  `startup_fix` itself does; `main.rs`'s window-creation closure calls it (with the same `saved`/
  `on_screen` given to `set_startup_fix`) and, only if it's `true` AND `window_geometry::
  set_window_cloaked(cc, true)` (`DwmSetWindowAttribute`, `DWMWA_CLOAK` - a new Win32 FFI
  declaration in `window_geometry.rs`'s existing private `win` module) itself returns `true`
  (the cloak genuinely succeeded), calls `app.set_cloaked_at_creation()` - if cloaking fails, the
  state machine below is never armed, so the window falls back to the old, merely cosmetic flash
  rather than being left waiting for an uncloak that will never come. A cloaked window is
  invisible to the user but Win32 still considers it shown for activation/z-order purposes, so the
  `ShowWindow` calls `startup_fix`'s re-maximize cycle triggers can proceed - and leave Commander
  activated - without anything appearing on screen; cloaking never touches activation/z-order
  itself, so it cannot cause the foreground-loss regression a real hide/show cycle did.
  `CommanderApp` tracks a `cloak_state: CloakState` (`NotCloaked`/`WaitingForFix`/
  `ReadyToUncloak`); `frame` advances it to `ReadyToUncloak` the instant it has `take()`n
  `startup_fix` (win or lose) and calls `ctx.request_repaint()` on that transition, guaranteeing
  the uncloak's own frame actually runs rather than depending on some other repaint trigger that
  might not fire. `eframe::App::logic` (the only place with a real `eframe::Frame`/window handle)
  then attempts the uncloak, through a swappable `uncloak_window: fn(&mut eframe::Frame) -> bool`
  field (defaulting to a thin `set_window_cloaked(frame, false)` wrapper, overridable in tests),
  on the next frame's pass 0, once the re-maximize cycle has had a frame boundary to actually
  reach the real window - resetting to `NotCloaked` only if the uncloak itself returns `true`;
  on `false` it stays at `ReadyToUncloak` and calls `ctx.request_repaint_after(250ms)` so a failed
  uncloak retries on a bounded schedule rather than risking the window staying invisible
  indefinitely. No change to `main.rs`'s `window_builder` hook (this all happens later, in the
  window-creation closure and `CommanderApp` itself). `should_cloak_at_creation`, every
  `cloak_state` transition (including the pass-0-only and success-gated-reset rules) and the
  repaint-request timing are all unit-tested headlessly, driven through the real `eframe::App::
  logic`/`ui` trait methods via `eframe::Frame::_new_kittest()` and the `uncloak_window` seam;
  only the real `DwmSetWindowAttribute` call's actual success/failure on a live window cannot be.
  Whether this cloak-based build actually eliminates both the visible flash and the
  foreground-focus regression still needs the ux-reviewer's own live re-verification, the same way
  the regression itself was found. See 5.18 "Window geometry".
  T125/Finding 34 later found the up-front `maximized` request this task left in place for the
  *on-screen* case also visibly flashes a blank window (creation itself shows/hides/shows it,
  before `startup_fix` or this cloak ever run), and widened both the cloak and the re-maximize
  mechanism above to cover every saved-maximized launch, on-screen or off - see 5.18 "Window
  geometry" for the current mechanism; `should_cloak_at_creation` no longer takes an `on_screen`
  parameter, and `startup_fix`'s off-screen branch now sends a single `Maximized(true)` rather
  than the two-command cycle described above.
  T125 round 4 (code review MAJOR): the `ctx.request_repaint_after` scheduling this mechanism
  relies on (both the `WaitingForResize` wait and the failed-uncloak retry) is now re-issued on
  every pass of a frame, not only pass 0 - see 5.18 "Repaint-scheduling must survive a discard
  pass" for why the pass-0-only version could silently fail to ever wake the app up again.)*
- [ ] T119 (F25): Finding 28 (discovered during T88's ux-review). Make the Windows icon provider
  return an image of exactly the requested `px` size - fetch the smallest Windows icon size that
  is at least `px` (Windows' small or large icon, or `SHGetImageList`'s extra-large one through
  the documented `HIMAGELIST` cast plus `ImageList_GetIcon`, no COM vtable call needed), then
  area-average downsample it on the icon thread to `px` x `px` - so a display-scale change between
  any two common scales (100/125/150/175/200%) draws icons 1:1 instead of stretched. T88's
  two-bucket (small/large) choice only fixes 100%+200%-class pairings; the common 100%/125%/150%
  pairings are unchanged by T88 alone. Also correct Q121's "real, visible improvement" wording to
  say which scale pairings T88 alone does and does not change.

### New feature requests (F34, F35)

- [x] T126 (F34): Ctrl+Shift+Enter copies the full path of the active panel's cursor entry to the
  OS clipboard. New `Command::CopyCurrentPath`, mapped from Ctrl+Shift+Enter in `ui/keys.rs::
  map_key` (check it doesn't collide with any existing Ctrl+Shift combination there first).
  `AppState::dispatch`'s arm: for `EntryKind::Dir`/`EntryKind::File`, `panel.path.join(&entry.name)`;
  for `EntryKind::Parent`, the resolved parent path via `panel.plan_up().map(|(p, _)| p)`, falling
  back to `panel.path.clone()` at a root with no parent (same fallback `plan_up` already returns
  `None` for); for an empty panel (`entries.get(cursor)` is `None`), `panel.path.clone()`. Ignored
  while a dialog is open (same guard every other `dispatch` arm that touches the active panel
  already has - check `Command::Enter`/`Command::GoUp`'s own guard, if any, for the exact
  precedent). The resolved `PathBuf`'s `Display` (native separators) is what gets copied - store it
  on a new one-shot field on `AppState` (e.g. `pending_clipboard_text: Option<String>`, following
  the same "`dispatch` sets a field, `ui/mod.rs` drains it where `ctx` is available" convention
  `settings_focus_request`/`pending_dialog_enter` already use) and drain it once, at the point in
  `ui/mod.rs` that already has `ctx` available each frame, with `ctx.copy_text(text)` (egui 0.36.2's
  own clipboard API - no new dependency). Headless tests: for each `EntryKind`
  (`Dir`/`File`/`Parent`-with-a-parent/`Parent`-at-a-root/empty-panel), dispatch the command and
  assert the exact `pending_clipboard_text` value, then a drain test (through `CommanderApp::frame`
  or equivalent) confirming it reaches `ctx.copy_text` and is cleared afterward (so a second,
  unrelated frame doesn't re-copy stale text).
- [x] T127 (F35): Ctrl+Left/Ctrl+Right sync one panel's path to the other. New
  `Command::SyncPanelPath(Side)` (the `Side` is the *destination* panel - the one whose path
  changes), mapped from Ctrl+ArrowLeft -> `SyncPanelPath(Side::Left)` and Ctrl+ArrowRight ->
  `SyncPanelPath(Side::Right)` in `ui/keys.rs::map_key` (check neither collides with an existing
  Ctrl+Arrow mapping - T101's Ctrl+ArrowUp/Down for the history popup is the only existing one;
  Ctrl+Left/Right are currently unmapped). `AppState::dispatch`'s arm: let `source` be the side
  opposite `dest`; the path to copy is `self.side_panel(source).plan_enter().map(|(p, _)| p)`
  *only if* `self.active == source` (the exception: the source pane is also the active one, so its
  cursor is meaningful) - `plan_enter()` already does exactly the right thing for every
  `EntryKind`: `Dir` gives the subfolder's path, `Parent` gives the resolved parent path (or `None`
  at a root, same as T126), `File` gives `None`. Whenever that's `None` (source isn't active, or
  `plan_enter` itself returned `None`), fall back to `self.side_panel(source).path.clone()` (the
  source panel's own current path, unchanged). Then `self.navigate(dest, target, Landing::Top)`
  (same method `select_drive`/`navigate_plan` already use to change a panel's path), showing
  `Dialog::Error` on `Err` exactly like `navigate_plan` does. `self.active` is *not* changed by this
  command (focus stays wherever it was - confirmed with the user: no pane switch). Ignored while a
  dialog is open, same guard as T126. Headless tests, for both directions (`Side::Left`/
  `Side::Right` as destination) crossed with: (a) source is active, cursor on a subfolder -> dest
  gets the subfolder; (b) source is active, cursor on `..` with a parent -> dest gets the resolved
  parent; (c) source is active, cursor on `..` at a root (no parent) -> dest gets source's own
  current path unchanged; (d) source is active, cursor on a file -> dest gets source's own current
  path unchanged; (e) source is *not* active (dest is active, or - if there's a third state -
  neither) -> dest gets source's own current path regardless of what source's cursor sits on; (f)
  `self.active` is unchanged by the command in every case above; (g) a navigation failure (e.g. the
  source's path no longer exists) shows `Dialog::Error` and leaves `dest`'s panel untouched, same
  as the existing `navigate_plan` failure tests. *(Done - with two fixes caught in review: (h) a
  source panel showing a server's share list (`share_list_server(source)` is `Some`) bypasses
  `plan_enter`/`navigate` entirely, since neither handles a bare `\\srv` path or a share row's
  proper connect/credentials flow - it mirrors `enter_row`'s own handling instead: an active
  source with its cursor on a share row goes through `open_unc`, everything else (source not
  active, or active with no share row under the cursor) goes through `open_server`; (i) the
  original test matrix happened to never distinguish `Landing::Top` from `Landing::Keep` (every
  case started `dest` already at row 0, or synced into a near-empty listing) - added a test with
  `dest` starting on a marked, non-zero row to prove `Landing::Top` (row 0, marks cleared) is what
  actually runs.)*

### Built-in file viewer (F36)

Five tasks, in order. They add no new crates: everything uses `std`, the pinned egui/eframe
0.36.2, and the existing `format::format_size`/`launch::program_text`. The settled decisions are
SPEC item 36 plus the user's four answers: F3 opens the built-in viewer when `Viewer` is unset,
an explicit `Viewer` program still wins, one window per opened file with F2 switching Text/Hex,
both modes read in chunks, and both are read-only with F4 unchanged. Every other choice is
Q168-Q178 in F36. T131-T134 touch `src/ui/**`, so each also needs the ux-reviewer's
`VERDICT: APPROVE`. Test helper shared by T130, T132 and T133: a `#[cfg(test)] pub(crate)`
`SyntheticSource` in `viewer/source.rs`. It is a `Read + Seek` of any `len` that computes every
byte from its position and never allocates the file: `b'\n'` when `pos % 64 == 63`, otherwise
`b'a' + (pos % 26) as u8`, so 64-byte lines. It counts the bytes it hands out and records the
largest single `read` buffer it was asked to fill.

- [x] T130 (F36): Chunked, cached file reader. New egui-free module `src/viewer/mod.rs`
  (`pub mod viewer;` in `lib.rs`; its module doc points at F36) with `src/viewer/source.rs`:
  - `pub trait ReadSeek: Read + Seek {}`, with a blanket impl.
  - `pub const PAGE_SIZE: usize = 64 * 1024;` and `pub const MAX_CACHED_PAGES: usize = 16;`.
  - `pub struct FileSource`, holding `Box<dyn ReadSeek>`, `len: u64` and a small LRU of
    `(page_index, Vec<u8>, last_used_tick)`.
  - `FileSource::open(path: &Path) -> io::Result<Self>`: `std::fs::File::open` plus
    `metadata()?.len()`. std's Windows default share mode already allows read, write and delete
    by others (Q175), so no `OpenOptionsExt` is needed.
  - `FileSource::new(reader: Box<dyn ReadSeek>, len: u64)`, the test seam.
  - `len(&self) -> u64`.
  - `read(&mut self, start: u64, max: usize) -> io::Result<Vec<u8>>`: returns the bytes
    `[start, min(start + max, len))`, assembled from pages.
    - A missing page loads with one `seek` and a read loop that fills at most `PAGE_SIZE` bytes,
      stopping early on `Ok(0)`. When the cache is over `MAX_CACHED_PAGES`, the least recently
      used page is evicted.
    - A page that comes back shorter than `len` says it should be (the file shrank) sets `len` to
      the real end, with no error (F36.9).
    - `start >= len` returns an empty `Vec`.
    - An `io::Error` is returned as is, and nothing is cached for that page.
  No `memmap2` (Q175). Unit tests, using `Cursor<Vec<u8>>` and `SyntheticSource`:
  - a read inside one page, a read across a page boundary, at and after EOF, and `max` past the
    end;
  - a repeated identical read makes no new reader call;
  - reading 20 distinct pages leaves 16 cached, and re-reading page 0 reloads it;
  - no underlying `read` is ever asked for more than `PAGE_SIZE` bytes;
  - shrink detection: `new(reader of 70_000 bytes, 200_000)`, then `read(65_536, 10_000)` returns
    4_464 bytes and `len()` becomes 70_000;
  - an 8 GiB `SyntheticSource`: 1 KiB reads at 0, at 4 GiB and at `len - 1024` load exactly 3
    pages, at most 192 KiB handed out in total;
  - `open` on a real `tempfile` file, and `open` on a missing path returns `Err`.
  Deps: none. *(Done - with fixes caught in two review rounds: (1) `SyntheticSource`'s
  `bytes_read`/`max_single_read` counters were unreachable once boxed inside a `FileSource` (no
  `Any`/downcast) - fixed with a cloneable `SyntheticStats` handle (`Rc<Cell<..>>`) taken via
  `stats()` before boxing, so tests can assert real bytes read through the `FileSource`, not just
  cache size; (2) the 20-page eviction test didn't actually prove eviction correctness (it would
  pass even with the wrong entry evicted) - fixed by asserting the exact cached indices and adding
  a recency-vs-insertion-order test; (3) the "no read exceeds PAGE_SIZE" test discarded its result
  and would pass on a no-op reader - fixed to assert the real byte count; (4) a 0-byte page read
  only set `len = page_start`, a lower bound that converges on the true end one page at a time -
  fixed to seek the real end (`SeekFrom::End(0)`) and converge in one step. Tester added one more
  case (far-past-end 0-byte page) and mutation-tested it against the old buggy formula to confirm
  it actually catches the regression.)*
- [x] T131 (F36): F3 opens a viewer window, with its plumbing and the window itself. The content
  area stays empty until T132/T133.
  - **Model** (`src/viewer/mod.rs`):
    - `pub enum ViewMode { Text, Hex }`.
    - `pub enum ViewerAction { ToggleMode, Close, LineUp, LineDown, PageUp, PageDown, Top, Bottom }`.
    - `pub struct Viewer { pub id: u64, pub path: PathBuf, pub mode: ViewMode, pub source: FileSource, pub focus_pending: bool }`.
    - `Viewer::open(id, path) -> io::Result<Self>`, which uses `FileSource::open`, starts in
      `Text` with `focus_pending: true`.
    - `Viewer::from_source(id, path, source)`, the test seam.
    - `Viewer::apply(&mut self, action)`: only `ToggleMode` does anything for now (it flips
      `mode`). The movement actions are no-ops until T132/T133. `Close` is handled by the caller.
  - **`AppState`** (`app.rs`): `pub viewers: Vec<Viewer>`, a private `next_viewer_id: u64`
    (starts at 1, never reused), and `pub fn close_viewer(&mut self, id: u64)`, which removes
    only that id. In `open_cursor_file`, right after `setting` is computed and *before* the
    F22.3 program-file check: when `key` is `OpenKey::View` and
    `launch::program_text(&setting).is_none()`, call the new `open_internal_viewer(path)` and
    return. It pushes `Viewer::open(..)` on success, or on `Err(e)` calls
    `show_error(format!("Cannot open \"{}\": {e}", path.display()))` (F36.3). Everything else in
    `open_cursor_file` stays as it is: the existence check before it, and F4 and an explicit
    viewer program after it. The `dispatch` guards (dialog open, share list via
    `is_blocked_in_share_list`, Shift sweep, quick search) already cover F36.1. Update the doc
    comments of `Command::View` and `open_cursor_file`.
  - **Keys**: `ui/keys.rs::map_viewer_key(key, mods) -> Option<ViewerAction>`, mapping:
    - plain F2 to `ToggleMode`;
    - plain Esc to `Close`;
    - plain ArrowUp/ArrowDown to `LineUp`/`LineDown`;
    - plain PageUp/PageDown to `PageUp`/`PageDown`;
    - Home or Ctrl+Home to `Top`;
    - End or Ctrl+End to `Bottom`;
    - anything else to `None`.
  - **Window**: new `src/ui/viewer_view.rs` with
    `pub fn show_windows(ctx, state: &mut AppState, theme_sync: &mut ThemeSync)`.
    `CommanderApp::frame` calls it right after `queue_view::show_window` and before the final
    `theme_sync.end_pass`. For each viewer id (snapshot the ids first), call
    `ctx.show_viewport_immediate(ViewportId::from_hash_of(("viewer_window", id)), builder, ..)`.
    The builder has the title `<path.display()> - Viewer`, `with_inner_size([900.0, 640.0])`
    and `with_min_inner_size([480.0, 320.0])`. The callback follows `queue_view::show_window`
    line for line:
    - a `begin_pass`/`end_pass` pair around the content, with `end_pass` skipped when the window
      is closing this frame;
    - when `focus_pending` is set, send `ViewportCommand::Focus` to this viewport and clear the
      flag;
    - keys come from this viewport's own input with `consume_key`, through `map_viewer_key`, and
      only when `ctx.current_pass_index() == 0` (5.4 "Repeat passes");
    - `close_requested()` is read only on `Immediate`/`Deferred`;
    - `CentralPanel` wraps the content except on `EmbeddedWindow`.
    The content is a bottom status bar (F36.11: mode, `format_size(len)` + ` bytes`, a fixed
    `100%` until T132, and the `F2 Hex`/`F2 Text`, `Esc Close` hint in `palette.muted_text`) and
    an empty central area. The callback returns whether to close (Esc or close requested), and
    `show_windows` then calls `state.close_viewer(id)` *outside* the closure. Not calling
    `show_viewport_immediate` again is what closes the native window, and dropping the `Viewer`
    drops its file handle.
  - **Settings**: in `settings_view.rs`, the `Viewer (F3)` hint becomes `Built-in viewer`
    (F36.12). The Editor hint stays.
  - **Tests**:
    - Update the F3-default tests in `tests/app.rs` to the new behaviour: they now expect one
      viewer for the right path, in `Text`, no launcher request and no dialog. They are
      `view_on_a_file_opens_it_with_its_association` (about line 9689),
      `view_ignores_marks_and_uses_the_cursor_file` (about 9746), the F3 `setup.exe` test (about
      9837, now: the viewer opens, no error), the F3 case around 9938, and the share-path F3 test
      around 13472 (now: a viewer for `root\a.txt`). F4 tests stay unchanged.
    - New in `tests/app.rs`:
      - `Viewer` = `notepad.exe` gives a `Program` request and `viewers.is_empty()`;
      - `Viewer` = `"  "` and `"\"\""` both open the built-in viewer;
      - F3 twice gives two viewers with different ids;
      - `close_viewer` removes exactly one;
      - F3 while a dialog is open does nothing;
      - `#[cfg(windows)]`: a file held open by the test with
        `OpenOptionsExt::share_mode(0)` gives an Error starting `Cannot open "<path>": ` and
        no viewer.
    - In `keys.rs`: the `map_viewer_key` table, including `None` for F3, F4, Tab, Enter,
      Alt+F2 and Shift+F2.
    - Headless UI (the `EmbeddedWindow` fallback): with one viewer, a frame shows `Text` and
      `<n> bytes`; an F2 event gives `Hex`; Esc removes that viewer and leaves a second one.
      Drive the viewer's input through a `ctx.run` that calls `viewer_view::show_windows` alone,
      like the `render_window` helper for `settings_view`, so the main window's own key
      handling, which shares input under the embedded fallback, cannot interfere.
    - Update `settings_view`'s hint-text test (about line 2995).
  - **Manual check** (real windows): two viewers plus the main window. Esc, the X button and
    Alt+F4 each close only their own viewer. F3 and Tab inside a viewer do nothing. A viewer
    still responds while the main window is minimized. Closing the main window closes all of
    them.
  Deps: T130. *(Done - manual check confirmed live (focus on open/close, Esc/X/Alt+F4 each close
  only their own window, no keyboard trap, multiple windows, dark theme follows live). Code review
  caught and fixed: (1) moving the F22.6 launcher-error test from F3 to F4 had silently dropped
  F3's own external-viewer-launch-failure coverage - added it back as its own test, kept the F4
  one too; (2) the first key-handling pass stopped after the first mapped key per frame, silently
  dropping any other mapped key in the same batch - changed to collect and apply every mapped
  action in order, stopping only at `Close`; (3) a test that existed only to keep an unused import
  "meaningful" - deleted; (4) the F22.3 program-file message's `View` arm was dead code once F3
  no longer reaches it - removed, restricted to `Edit`; (5) three existing do-nothing tests didn't
  assert no viewer opened - added. Tester's mutation pass additionally caught that
  `close_viewer_removes_exactly_one`'s only existing test happened to close index 0, which
  wouldn't have caught an id-vs-position bug - added a three-viewers/close-the-middle-one test
  that does. UX review approved, with three non-blocking follow-ups logged as Findings 37-39 /
  T135-T137 in UX_REVIEW.md (title format, hint format, status-bar inset) - T137 explicitly
  deferred to fold into T132.)*
- [x] T132 (F36): Text mode. New `src/viewer/text.rs`:
  - `pub const MAX_LINE_BYTES: usize = 1024; pub const TAB_WIDTH: usize = 8;`
  - `pub struct DisplayLine { pub start: u64, pub content_end: u64, pub next: u64 }`
  - `line_at(src, start) -> io::Result<DisplayLine>`: reads up to `MAX_LINE_BYTES + 1` bytes and
    ends the line at the first LF (`content_end` drops a CR just before it; `next` is after the
    LF), or at EOF. With no LF within `MAX_LINE_BYTES`, it splits at
    `start + MAX_LINE_BYTES`, moved back over at most 3 UTF-8 continuation bytes
    (`0b10xx_xxxx`), and `content_end == next` there.
  - `prev_line_start(src, start) -> io::Result<u64>`: 0 stays 0. Otherwise it searches back from
    `start - 2`, so a LF at `start - 1` is skipped, through at most `MAX_LINE_BYTES` bytes for a
    LF. The result is the byte after that LF, or `start - MAX_LINE_BYTES` moved forward to a
    UTF-8 boundary, or 0 (Q170 accepts that long lines can split differently in each direction).
  - `line_start_containing(src, offset) -> io::Result<u64>`: a LF belongs to the line it ends.
  - `decode_line(bytes: &[u8], at_file_start: bool) -> String`: drops a leading BOM at the file's
    start, applies the `from_utf8_lossy` rule, expands TABs to multiples of 8 columns, and maps C0
    controls other than TAB, DEL and U+0080-U+009F to `·`.
  - **Model**: `Viewer` gains:
    - `top: u64`, always a display-line start in Text mode;
    - `layout: PageLayout { page_lines: usize, page_end: u64, eof_visible: bool }`, set by the
      renderer through `note_layout(..)`. It starts as `{ 1, 0, false }`;
    - `error: Option<String>`;
    - `wheel_remainder: f32`.
    `apply` in Text mode:
    - `LineDown`: `top = line_at(top).next`, unless `eof_visible`;
    - `LineUp`: `prev_line_start`;
    - `PageDown`: `top = page_end`, unless `eof_visible`;
    - `PageUp`: `prev_line_start`, `page_lines` times;
    - `Top`: 0;
    - `Bottom`: `line_start_containing(len - 1)`, then `prev_line_start` `page_lines - 1` times
      (0 for an empty file).
    Add `scroll_to_fraction(f: f64)`: `Bottom` when `f >= 1.0`, otherwise
    `line_start_containing(floor(f * len))`, computed in `f64`. An `io::Error` from any of these
    sets `error = Some(format!("Cannot read \"{}\": {e}", path.display()))` and leaves `top`
    unchanged. A later successful read clears it.
  - **Rendering** (`viewer_view.rs`): the content rect minus a scroll-bar strip on the right
    (`ui.spacing().scroll.bar_width` wide).
    - From `top`, lay out `decode_line` text in `TextStyle::Monospace`, wrapped to the strip's
      width, one display line after another, until the next one would not fully fit. A first
      line taller than the area is still drawn, clipped, and counts as 1.
    - Then call `note_layout`:
      - `page_lines`: the fully shown lines, at least 1;
      - `page_end`: the `next` of the last fully shown line;
      - `eof_visible`: the last shown line reached `len`, or `len == 0`.
    - Draw `error` in `palette.error_text` instead of the content when it is set.
    - The status bar's `%` (F36.11) is `page_end * 100 / len`, or 100 when `eof_visible`.
    - Mouse wheel: read `egui::Event::MouseWheel { unit, delta, .. }` from this viewport's
      input. `Line` is 3 lines per unit, `Point` is `delta.y / row_height` with the remainder
      kept in `wheel_remainder`, and `Page` is `page_lines` per unit. A positive `delta.y`
      scrolls up.
    - Scroll bar: a custom-painted track and thumb, because egui's `ScrollArea` cannot measure
      multi-GB content (Q171). The thumb's top is at `top / len` and its height is
      `max(16 px, (page_end - top) / len * track)`. Dragging calls `scroll_to_fraction`, and a
      click on the track above or below the thumb is `PageUp`/`PageDown`.
  - **Tests** (unit, in `text.rs` and `viewer/mod.rs`):
    - `"a\r\nb\nc"` gives lines `{0,1,3}`, `{3,4,5}`, `{5,6,6}`;
    - `prev_line_start` of 5 is 3, of 3 is 0, of 0 is 0;
    - `line_start_containing` of 4 is 3, and of 1 (the CR) is 0;
    - a BOM is hidden only at the file's start;
    - lossy decoding: `6F 6B 20 FF FE 20 65 6E 64` gives `"ok \u{FFFD}\u{FFFD} end"`, and
      `E2 82` at EOF gives one U+FFFD;
    - `"日本語 שלום مرحبا 👍 e\u{301}"` round-trips unchanged;
    - `"a\tb"` gives `a`, 7 spaces, then `b`, and `"12345678\tx"` gives 8 spaces before `x`;
    - `00 07 1B 7F` and U+0085 all become `·`;
    - 3000 bytes of `a` with no LF give lines `0..1024`, `1024..2048`, `2048..3000`;
    - with `€` (3 bytes) at 1022..1025, the first line ends at 1022;
    - on 100 lines `line NN\n` with `note_layout(10, 80, false)`: `PageDown` gives `top` 80,
      `Bottom` gives 720 (line 90), `LineDown` with `eof_visible` set does nothing, and
      `scroll_to_fraction(0.5)` gives 400;
    - an 8 GiB `SyntheticSource`: open, lay out 60 lines, `Bottom`, lay out 60 lines; `top` is a
      multiple of 64, the source handed out less than 1 MiB, and no read was larger than
      `PAGE_SIZE`;
    - headless UI: a 1000-line file shows `line 0` at the top; a Down event makes `top` the
      start of line 1.
  Deps: T131. *(Done, with T137's status-bar fix folded in - took 3 review rounds, all real bugs:
  (1) a key/wheel burst or a drag/resize near the end could scroll past EOF, leaving a blank
  page, because each render only checked the *previous* frame's `eof_visible` - fixed with a
  same-frame backward-correction loop in the renderer (walk `top` back and re-measure until the
  page is full or `top` reaches 0, discarding a step that would itself lose EOF) plus a `LineDown`
  guard that refuses to advance past the line already reaching EOF; (2) the scroll bar thumb was
  invisible at rest (track and thumb both resolved to the same palette color) - fixed to match
  the panel scrollbars' own convention (`palette.background`/`muted_text`/blended hover), and
  hidden entirely when nothing scrolls; (3) dragging the thumb snapped its *top* to the pointer
  instead of following the original grab point - fixed by storing the grab offset from
  `pointer.press_origin()` on `drag_started()`; (4) a transient read-error message was cleared
  within one frame regardless of whether the failed action ever succeeded, because egui itself
  schedules 1-2 automatic follow-up repaints after any input frame - fixed by only letting a
  *render's own* fresh read decide a render-origin error, while a *movement's* own error
  (`Viewer::action_error_pending`) now persists until a movement actually succeeds (Top/Home
  always provides an escape even mid-failure); (5) `line_at`'s 1024-byte hard-split missed an LF
  sitting exactly at byte 1024 (spurious blank lines on 1023-byte CRLF/1024-byte LF lines) - fixed
  by searching the full 1025-byte read, with a further CR-at-the-boundary probe for one more
  byte; fixing this in turn put `prev_line_start`/`line_start_containing` out of step with the
  wider forward rule (landing 1-2 bytes inside a line instead of at its start) - fixed by widening
  the backward window to 3 + `MAX_LINE_BYTES` with a `line_at(0)` fallback check at byte 0 (Q171
  updated accordingly); (6) a drastic concurrent file shrink could make the backward-correction
  loop from (1) take millions of one-step iterations in a single frame - fixed with a direct
  `text::clamp_top_into` jump when `top` is already past the shrunk `len`. The tester's own
  mutation pass additionally found the shrink-loop test could only ever catch a regression by
  hanging forever rather than failing cleanly - rewritten to use a bounded timeout - and added
  missing coverage for the wheel's Page/Point units and PageUp's own stepping loop. UX review
  separately confirmed all three MAJOR live-visual fixes (scroll bar visibility, scroll-past-end,
  drag jump) and logged three further non-blocking cosmetic findings as Finding 40/T141 (a
  hard-split visual marker) plus small notes folded into the existing T136/T134 backlog
  entries.)*
- [x] T133 (F36): Hex mode, and keeping the place when switching. New `src/viewer/hex.rs`:
  - `pub const BYTES_PER_ROW: u64 = 16;`
  - `offset_width(len) -> usize`: 8, or the hex digit count of `len - 1` when larger.
  - `format_row(offset, bytes: &[u8], width) -> String`, in exactly F36.7's layout, with
    `ascii_char(b)` giving `0x20..=0x7E` as itself and `.` for anything else.
  - **Model**: in Hex mode `top` is a multiple of 16, with `rows = ceil(len / 16)` and
    `max_top = rows.saturating_sub(page_lines) * 16`.
    - `LineUp`/`LineDown` move `top` by 16, and `PageUp`/`PageDown` by `page_lines * 16`, clamped
      to `0..=max_top`.
    - `Top` gives 0, and `Bottom` gives `max_top`.
    - `scroll_to_fraction` gives `min(floor(f * rows), max_top / 16) * 16`.
    - `ToggleMode` (replacing T131's bare flip): Text to Hex sets `top -= top % 16`. Hex to Text
      sets `top = line_start_containing(top)`. Both are F36.8.
  - **Rendering**: rows in `TextStyle::Monospace`, no wrap, inside `ScrollArea::horizontal()`
    only, so a narrow window can scroll sideways. As many rows as fully fit set `page_lines`,
    `page_end = min(len, top + page_lines * 16)` and
    `eof_visible = page_end == len`. The same scroll bar and wheel handling as T132, with rows in
    place of lines.
  - **Tests**:
    - both F36.7 example rows, byte for byte;
    - `offset_width` gives 8 for 0, 1 and `0x1_0000_0000`, and 9 for `0x1_0000_0001`;
    - an empty file has 0 rows, and 17 bytes give 2 rows;
    - `ascii_char` of 0x7F, 0x80 and 0xFF is `.`;
    - F36.8's two worked examples (96 to 96 to 96; 104 to 96 to 96), and F2 twice from any
      Text position lands on a line start;
    - Hex `Bottom` with `page_lines` 10 on a 1000-byte file gives `top` 848 (63 rows, minus 10,
      times 16);
    - `LineDown` at `max_top` does nothing;
    - an 8 GiB `SyntheticSource`: open, `Bottom` in Text, switch to Hex, format the visible rows;
      the last row starts `1FFFFFFF0  `, under 2 MiB was handed out in total (F36.9), and no read
      was larger than `PAGE_SIZE`;
    - headless UI: after F2 the first row starts `00000000  `, and the status bar shows `Hex`
      and `F2 Text`.
  Deps: T132. *(Done - took one fix round, catching real bugs again: (1) BLOCKER, both
  reviewers independently - hex rows were painted with egui's default 3px `item_spacing.y`
  between them, but the page-row-count math assumed zero spacing, overcounting rows per page by
  about 20%; End/PageDown therefore left the file's true tail permanently unreachable and the
  status bar showed a wrong, too-high `%` - fixed with `item_spacing.y = 0.0` inside the
  `ScrollArea`; (2) MAJOR - Shift+wheel (the standard way to reach the ASCII column in a narrow
  window) scrolled sideways via egui's own handling AND advanced `top` by 3 rows via the viewer's
  own wheel handler reading the raw event regardless of modifiers - fixed by skipping any
  Shift-modified wheel event in Hex mode, confirmed against egui's actual source that sideways
  scrolling itself reads a separately-computed `smooth_scroll_delta`, not the raw event, so
  nothing was lost; (3) MAJOR - a failed Hex-mode mode-switch (F2) could leave its error message
  on screen forever, because Hex movement is pure arithmetic and by design never touched
  `action_error_pending`, but the established convention (from T132's own review) is that a
  movement's error persists only until a movement actually *succeeds* - since every Hex movement
  trivially succeeds, it should have cleared the flag and didn't; fixed to match; (4) a file
  shrink discovered mid-render (partway through a frame's row-formatting loop) could paint a few
  "ghost" rows past the real new end, from using the length captured before the loop instead of
  re-reading it per iteration - fixed to match T132's own `layout_text_page` precedent. Tester's
  mutation pass added the one test the final reviewer found missing for (4) (confirmed to fail
  against the pre-fix code) plus a render-level check that a Hex-mode read error actually paints
  in `palette.error_text`, matching Text mode's own existing coverage. UX review separately
  confirmed both live fixes and logged one further non-blocking finding as Finding 41/T142
  (narrow-window Hex sideways-scrolling has no visible/keyboard-reachable way to get to the ASCII
  column) plus an unconfirmed, out-of-scope aside about Text mode possibly under-filling the
  window on some binary files - not reproduced against this diff, logged separately for a later
  look.)*
- [x] T134 (F36): Unicode glyph coverage through system font fallbacks (F36.10, Q177).
  - Egui-free `src/viewer/fonts.rs`:
    - `fonts_dir() -> PathBuf`: `WINDIR` from the environment, else `C:\Windows`, plus `Fonts`.
    - `fallback_font_files(dir: &Path) -> Vec<(PathBuf, u32)>`: the Q177 list in its order,
      keeping only files that exist (`Nirmala.ttc` face 0, else `Nirmala.ttf`).
  - In `viewer_view.rs` (or `CommanderApp`): a `viewer_fonts_installed: bool` field. On the first
    frame where `state.viewers` is non-empty, `std::fs::read` each file, skipping any that fail.
    Call `ctx.add_font(FontInsert::new(name, FontData { font: bytes.into(), index, tweak: Default::default() }, vec![InsertFontFamily { family: FontFamily::Monospace, priority: FontPriority::Lowest }]))`.
    Set the flag whatever happened, so there are no retries, and `ctx.request_repaint()`, since
    new fonts apply from the next pass.
  - `#[cfg(windows)]` only. Elsewhere it is a no-op.
  - **Tests**:
    - `fallback_font_files` on a temp dir holding only `msyh.ttc` and `Nirmala.ttf` returns
      exactly those two, in Q177's order, with face index 0;
    - the install runs once (two frames with a viewer read the files once; use a counting
      loader seam, `fn(&Path) -> io::Result<Vec<u8>>`);
    - `#[cfg(windows)]`: after installing from the real `fonts_dir()`, for each script whose font
      file exists, `ctx.fonts_mut(|f| f.has_glyphs(&FontId::monospace(14.0), sample))` is true
      (samples: `日本語`, `한국어`, `שלום`, `مرحبا`, `हिन्दी`), and is false before the install for
      at least `日本語`.
  - **Manual check**: a UTF-8 file mixing CJK, Hebrew, Arabic, emoji and `e\u{301}`. Check real
    glyphs, Arabic joining, the accent placed on its `e`, and RTL words in left-to-right word
    order (the documented limitation). Also noticed live during T132's review: before this task's
    fonts are installed, an invalid-UTF-8 byte's U+FFFD replacement character draws with egui's
    own missing-glyph box, indistinguishable from a genuinely unsupported character (e.g. `✓`) in
    the same file - add a line with an invalid byte and a line with `✓` to this manual check, and
    confirm Segoe UI/Segoe UI Symbol (already in this task's font list) give U+FFFD a real glyph
    so the two cases become visually distinct.
  Deps: T131 (can be done any time after it, in parallel with T132/T133). *(Done - one fix
  round: the production wrapper checked its "already installed / no viewer open" guard only
  inside the install loop, so the font-file lookup itself (a `WINDIR` read plus several
  file-existence checks) ran on every single frame forever instead of at most once per run,
  defeating Q177's whole point of lazy-loading to avoid paying this cost when no viewer is ever
  opened - fixed by moving the guard to wrap the lookup itself. A test's doc comment also claimed
  more than it proved (that files after a failing one still get attempted) - strengthened to
  actually verify the no-short-circuit behavior and that both sides of a failure install
  correctly. UX review ran the full manual check live and confirmed: real glyphs for
  CJK/Hangul/Hebrew/Arabic/Devanagari, correct combining-mark shaping and Arabic letter joining,
  no change to the main window (fonts are Monospace-only), no noticeable stall on first open -
  and specifically confirmed the task's own addendum: U+FFFD now renders as a real glyph from
  Segoe UI Symbol, visually distinct from a genuinely-unsupported character's box (verified with
  Ethiopic/Thai/Tibetan, since the originally-suggested `✓` example turned out to now be covered
  by the installed fonts too). One cosmetic finding logged non-blocking as Finding 43/T144
  (Segoe UI's fallback glyphs sit ~2px below the text baseline, an egui font-mixing artifact).
  Tester's mutation pass found the guard-order regression wasn't actually caught by any existing
  test (a correctness-preserving, performance-only bug) and added one that catches it.)*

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
  *(Changed by F20: Alt+F1/Alt+F2 now open a drive menu, Q70. F22 adds F3 view and F4 edit.
  F24 adds Ctrl+D, the bookmark popup, Q96.)*
- **Q3 - Mouse behavior not documented.** *Assumption:* click = cursor + activate panel,
  double-click = Enter, Ctrl+click = toggle mark. No drag-and-drop and no right-click context menu.
- **Q4 - Sort order.** The reference shows per-panel, user-selectable sorting (left by Ext
  ascending, right by Date descending). SPEC does not ask for sorting. *Assumption:* one fixed
  order (`..`, then directories, then files, each by name case-insensitively) and no clickable
  headers. Should header-click sorting (Name/Ext/Size/Date, asc/desc) be added?
  *(Changed by F28, SPEC item 28: Ctrl+F3-Ctrl+F6 sort each panel by Name, Ext, Date or Size, in
  either direction. Clicking a header still does nothing, Q141.)*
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
  associated application is not in the feature list). *(Still true for Enter. F22 opens files
  with F3/F4 instead.)*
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

## 9. Open questions - F10-F18 (resolved)

All of Q41-Q53 have been reviewed with the user. Each entry below states the decision.
- Q42-Q50 and Q52 were confirmed to match the assumption or proposal already written into the
  F10-F18 criteria. They are settled decisions now. Only wording changed in sections 1-6 (the
  "assumed" markers became decisions), plus small clarifications that the decisions imply: F10.1
  and F16.1 (ordinary top-level windows, no Queue menu entry), F13.1 (same event-loop
  iteration), F14.3 (no tab shortcut) and F18.2 (no extra buttons).
- Q41 is a fact established while analysing `reference/`, not a choice (like Q18 and Q19).
- Q51 was confirmed except for one point: the default button of the close dialog while an
  operation is in progress. The earlier text had Enter = Yes there; the decision is No. F17.5,
  sections 2.16 and 5.4, and T41 were changed to match.
- The user decided **Q53 differently** from the original assumption: Ctrl+PageDown and Ctrl+\
  are added. Sections 1, 2.12, 3, F10.2, F11, F12.3, 5.3 and 5.4 and tasks T33 and T43 were
  changed to match. No task was added: T33's scope grew to cover all three keys.

- **Q41 - No artifacts for F10-F18.** This was established as a fact while going through
  `reference/`; it needed no decision. `reference/` has nothing new. Only `f1-screenshot.png`
  bears on these features: its drive bar (2.17). It shows no command line, configuration dialog,
  queue window or close prompt, and there is still no `notes.md`. Everything in F10-F18 beyond
  the SPEC sentences is therefore our own design, and the user's answers to Q42-Q53 settle it in
  place of a `notes.md` walkthrough.
- **Q42 - The separate-window mechanism (F10, F16).**
  - **Decision:** Settings and Queue are real native OS windows, built with egui **immediate
    viewports** (section 3), and they are **ordinary top-level windows**, not always-on-top.
    They can end up behind the main window; the menu entry, Ctrl+, or `Queue: N` brings them
    back to the front (F10.1, F10.3, F16.1). This needs no new crate and no `unsafe` code.
  - Consequences accepted with that choice: on Windows each window gets its own taskbar button;
    window positions and sizes are not remembered between runs; the separate window itself is
    checked by hand, and automated tests cover the same content in its embedded form (F10.9).
  - Rejected: deferred viewports (they need `Arc<Mutex<AppState>>` and a large refactor, because
    `AppState` is not `Sync`); a non-modal `egui::Window` inside the main window (SPEC says "not
    an inner window"; it remains only as egui's automatic fallback and the headless-test form);
    `WindowLevel::AlwaysOnTop` (it would float above every other app too).
- **Q43 - Live theme preview with a non-modal Settings window (F10.5).**
  - **Decision:** while Settings is open, every open window (the main window the user keeps
    working in, the Settings window and the Queue window) shows the draft's theme, as F9.3
    already did for the single window.
  - Rejected: previewing only inside the Settings window. egui keeps one style for all windows
    of the app, so that would mean re-applying styles per window on every frame, which undoes
    F13.3's "one pass unless the theme changed".
- **Q44 - Errors after Settings OK while the main window is busy (F10.6).**
  - **Decision:** the Settings window closes as before (F6.7: the new settings still apply), and
    the Error dialog waits until the main window's current dialog closes. Several waiting errors
    appear one after another, in order.
  - Rejected: keeping the Settings window open and showing the error in its error line, which
    would change F6.7.
- **Q45 - What "atomic" means for themes (F13).**
  - **Decision:** "atomic" means that no painted frame ever mixes old and new colours in any
    window (F13.1). The fix is the discarded repeat pass of 2.14 and 5.4 "Theme sync (F13)". The
    main and Settings windows are updated in the same event-loop iteration; as two OS windows
    they are not guaranteed to reach the screen on the same display refresh, and that is
    accepted. The user confirmed that this matches the problem they saw.
  - **Decision:** the native title bars are not themed. They follow the Windows light/dark
    setting, not the app theme, so with a custom dark theme on light Windows the title bar stays
    light (F13.5). No `DwmSetWindowAttribute` call, `unsafe` code or new crate is added.
- **Q46 - Settings tab breakdown (F14).**
  - **Decision:** three tabs: `General` (exit confirmation, then the settings-file folder),
    `Panels` (drive selector, then quick-search mode) and `Theme` (the theme editor) (F14.2). The
    window opens on `General` every time it opens; an already open window keeps its tab (F14.3).
  - Not done: a tab per feature, reopening on the last-used tab, and a keyboard shortcut for
    switching tabs.
- **Q47 - How the `cd` command is typed (F12).**
  - **Decision:** a permanent one-line command line under the panels (F12.1). Plain typing (no
    Ctrl or Alt) starts it, and Alt+typing stays the quick search (F12.2). While it has focus it
    gets every key except Tab, the F11 Ctrl navigation keys (Ctrl+PageUp, Ctrl+PageDown,
    Ctrl+\) and Ctrl+,. So Delete, Backspace and the F-keys never act on files while the user is
    typing a command (F12.3).
  - The Ctrl+PageDown and Ctrl+\ exceptions follow from the Q53 decision. They were added on the
    same footing as Ctrl+PageUp, because they have no meaning inside a text field.
  - Rejected: (a) a field that only a shortcut (for example Ctrl+E) or a click focuses; (b) a
    popup instead of a permanent bar; (c) Up/Down/PageUp/PageDown and the F-keys keeping their
    panel meaning while the field has focus.
- **Q48 - `cd` semantics (F12.5, F12.6).**
  - **Decision:** cmd.exe rules, with these differences:
    - there is no per-drive current directory, so `D:` goes to `D:\` and `D:x` to `D:\x`;
    - `cd /d` is accepted and the switch is ignored;
    - `cd` alone does nothing and clears the field (cmd.exe would print the current directory);
    - no environment variables, no `~` and no UNC paths (`Network paths are not supported.`);
    - the path keeps the letter case the user typed (`cd c:\users` shows `c:\users`), instead of
      being looked up in the on-disk case;
    - any other command gives the `Unknown command` error (F12.5). *(Changed by F21: any other
      command now runs in the terminal, Q75.)*
- **Q49 - The one-line strip (F15).**
  - **Decision:** `N` counts only jobs waiting to start; the running job is not counted.
    `Queue: 0` is shown whenever the strip is visible, so the Queue window can always be opened
    from it (F15.3). The line shows, in priority order, a conflict, then the running job, then
    the latest finished summary (F15.2). The per-file error list moves out of the strip into the
    Queue window, reached with `Details` (F16.5).
  - Rejected: counting the running job in `N`; hiding the count at 0.
- **Q50 - The Queue window (F16).**
  - **Decision:** a window titled `Queue` that shows the running job, the waiting jobs (with
    sources and destination), and the latest finished summary with its errors. Its actions are
    Cancel the running job, answer a conflict, Remove a waiting job, and Dismiss the summary.
    Esc closes it, and it stays open when the queue empties. It is opened only from the strip
    (`Queue: N` or `Details`), with no menu-bar entry, so not while the strip is hidden (F16.1).
  - Not done: a history of older finished jobs, reordering or pausing jobs.
- **Q51 - Close confirmation (F17).**
  - **Decisions confirmed as written:**
    - an operation counts as in progress (the "always ask" case) when a job is running, is
      paused at a conflict prompt, or is queued without having started (F17.1);
    - the wording of F17.2 and F17.3, with the title `Close`;
    - `Don't ask again` only takes effect on Yes, never on No or Esc (F17.6);
    - it is stored as the normal setting `general.confirm_exit`, shown on the `General` tab so it
      can be turned back on (F17.6);
    - if saving that choice fails while closing, the app closes anyway and asks again next time.
      A settings-save failure never blocks the exit (F17.7);
    - a close request replaces any open modal dialog (F17.8);
    - Windows log-off or shutdown is not intercepted.
  - *Original assumption for the default button:* Enter = Yes in both dialogs, the same rule as
    every other dialog.
  - **Decision:** while an operation is in progress, **No** is the default. In F17.2's dialog No
    is the focused button and Enter closes the dialog, so the app keeps running. F17.3's dialog
    (nothing in progress) keeps Yes as the default, as every other dialog does (F17.5, 5.4
    "Keyboard (F10-F12)" step 2 and "Close handling" steps 3-4, T41).
- **Q52 - Drive buttons (F18).**
  - **Decision:** one button per local drive, labelled `C:`, `D:` (the reference uses an icon and
    a lowercase letter) (F18.2), in a row above each panel's path header that wraps onto more
    lines when it does not fit (F18.4). The list is read at startup, when the mode is switched
    on, and when the main window regains focus, with no background polling (F18.5). The mode
    takes effect on OK, with no live preview (F18.1).
  - **Decision:** the reference's `\` (root) and `..` (parent) buttons, volume label and free
    space are not added. The row holds only the drive buttons. Root and parent stay reachable by
    keyboard (Ctrl+\ and Ctrl+PageUp, F11).
- **Q53 - Other Ctrl navigation keys (F11).**
  - *Original assumption:* only Ctrl+PageUp (SPEC item 11) is added. Ctrl+PageDown and Ctrl+\
    were listed as out of scope.
  - **Decision (user):** add both. Ctrl+PageDown opens the directory under the cursor, the same
    as Enter on that row (F11.5). Ctrl+\ goes to the active panel's drive root (F11.6).
  - How this is built:
    - `map_key`'s Ctrl-only branch maps PageDown to the existing `Command::Enter` and Backslash
      to a new `Command::GoRoot`, next to Comma (`OpenSettings`) and PageUp (`GoUp`, F11.1).
      `PanelState::go_root` does the navigation (5.3, 5.4 "Ctrl navigation keys").
    - No collision: before this, the Ctrl-only branch mapped only Comma, the Shift-only branch
      maps only the four movement keys, and the plain branch needs no modifiers at all. So
      neither Ctrl+PageDown nor Ctrl+Backslash had a meaning. AltGr arrives as Ctrl+Alt, so an
      AltGr `\` never matches the Ctrl-only branch, and it never arms a quick search either
      (that needs Ctrl not held). egui's `TextEdit` gives neither key a meaning, so taking them
      while the command line has focus loses nothing.
    - Like Ctrl+PageUp, both are ordinary commands (F11.3) and also work while the command line
      has focus (F12.3).
    - T33 covers all three keys (the task was renamed and its tests extended); T43's command-line
      tests check all three with the field focused.
  - **Interpretation used** (details the decision did not name):
    - Ctrl+PageDown is Enter itself, so it acts on every row the way Enter does (F1.10): on `[..]`
      it goes to the parent, and on a file it does nothing. With a quick search open it closes
      the search and then opens, the same result as Enter (F8.10).
    - Ctrl+\ behaves exactly as `cd \` (F12.6, F12.7): if the current directory is a direct
      child of the root, the cursor lands on the directory just left, otherwise on row 0. At a
      drive root it does nothing and shows no error, like Ctrl+PageUp (F11.2).
    - Ctrl+\ is matched on egui's `Key::Backslash`. On layouts where `\` is typed with AltGr
      (Slovak, Czech), the key in the US `\` position is expected to arrive as `Key::Backslash`
      through egui-winit's physical-key fallback (section 3). T33 checks this by hand. If no key
      produces it on some layout, that is recorded as a known limitation, as for Q26, and `cd \`
      remains the way to reach the root.

## 10. Open questions - UX review fixes T44-T48 (resolved)

These came up while turning `docs/UX_REVIEW.md` into tasks. Q54 and Q56 have been reviewed with
the user and both confirmed to match the assumption already written into 5.5 and T44-T48 - front
elision, and deriving `on_accent` from existing roles rather than adding a new theme role. Q55,
Q57 and Q58 are minor implementation-detail assumptions, not raised with the user; T44-T48 go
ahead on them as stated below. Q59 was added when T47 was revised after code review (the
`on_accent` override was narrowed from the whole app to two rows). It has not been raised with
the user, and T47 goes ahead on its assumption. Q59 was revised after T49's UX review, because
the F19 accents made its first assumption unreadable. T54 implements the revision.

- **Q54 - Front or middle elision of paths (T44, T45).** The review proposes "front (or middle)".
  Front elision gives `…\testdir\src`. Middle elision keeps the drive, as Windows'
  `PathCompactPath` does: `C:\…\testdir\src`. *Assumption:* front elision. Each panel already
  shows its drive in the drive combo or buttons, and front elision keeps the most of the part of
  the path that actually differs. The cost is that the command-line prompt does not show the
  drive letter for deep paths. If the user prefers middle elision, only the `elide_path_front`
  rule and the T44/T45 test expectations change. The ellipsis character is `…` (U+2026, the same
  one egui uses when it cuts names, F1.7), not three dots. The review's examples use `...`.
- **Q55 - The "error-summary line" in T45.** The review says the `Copy/Move finished` error
  summary "truncates the same way", but gives no reproduction. Per F15.2 that line is
  `Copy finished with N error(s)` and contains no path. *Assumption:* T45 checks the line. If the
  implementation shows a path in it, that path is elided from the front. Otherwise T45 only makes
  sure the summary text, `Details`, `Dismiss` and `Queue: N` are all fully visible. A screenshot
  or the exact text the reviewer saw would settle this.
- **Q56 - Label colour on an `accent` fill (T47).** The review suggests "the same light colour
  used for `cursor_text`", but `cursor_text` is black in `Light` (about 3.8:1 on Light's
  `accent`, below the 4.5:1 guideline for text), and it is meant for a different fill.
  *Assumption:* derive `on_accent` from existing roles: whichever of `list_background` and `text`
  contrasts more with `accent` (5.5). This needs no schema change and works for custom themes
  automatically, but the user cannot set the colour directly. The alternative is a 15th role,
  `accent_text`. It would be editable, but it changes the settings schema, the Theme tab, the F9
  table and the "14 roles" wording in several places, and existing custom themes would take it
  from `Light` (F9.12), which can be wrong for a dark custom theme. The fix is applied to the
  Settings tab row as well as the drive buttons, because the selected tab had the same problem.
  That is intended, but it is a visible change outside F18. It is applied only to those two rows,
  never to the app-wide style (5.5 "Text on an `accent` fill").
- **Q57 - How wide the command-line prompt may be (T44).** F12.1 says the field "fills the rest
  of the width", but not how much of the bar the prompt may take. *Assumption:* at most half of
  the bar's width. The prompt is elided to fit in that, and the field always gets at least the
  other half.
- **Q58 - Scrollbar colours (T48).** The review suggests `border` or a darker
  `widget_background` for the thumb. `border` on a `background` track is only about 1.5:1 in both
  built-ins, so the thumb would still be faint. *Assumption:* a `muted_text` thumb on a
  `background` track (about 3.9:1 in Light and 5.0:1 in Dark, above the 3:1 guideline for
  non-text UI), with the hovered or dragged thumb blended 30% toward `text`. No new role is
  added. The table-scoped overrides leave every other widget unchanged.
- **Q59 - Selected text in fields and the highlighted item in combo lists (T47; revised for
  T54).** Selected items in combo-box popups (the F1.15 drive combo and the Settings theme combo)
  are drawn on `accent`, with their label colour taken from `selection.stroke`. Selected text
  inside a `TextEdit` uses the same pair: glyphs in `selection.stroke.color` on a
  `selection.bg_fill` rectangle. The border of a focused field is `selection.stroke` as well, and
  the caret is the separate `text_cursor.stroke` (5.7).
  - *First assumption (T47, with the pre-F19 palettes):* leave them at egui's base
    `selection.stroke` on `accent`, as they were before T47. The UX review had not reported them,
    and T47 only named the drive buttons and the Settings tabs.
  - *Why it changed:* that assumption relied on the pre-F19 accents. Even then the contrast was
    poor: 1.49:1 in the old `Light` and 2.49:1 in the old `Dark`. With F19's accents, egui's base
    stroke on `accent` is 1.91:1 in `Light` (`#00537D` on `#4C6FEF`), 1.31:1 in `Dark`
    (`#C0DEFF` on `#37D6C4`) and 1.17:1 in `Warm Paper` (`#00537D` on `#6D28D9`). T49's UX review
    reported this as a major bug. The Copy/Move dialog pre-selects the whole destination path
    (F3.1), and that path becomes nearly invisible. The Settings theme combo's highlighted item
    has the same problem. The review also found (`docs/UX_REVIEW.md` finding 7) that `Warm
    Paper`'s focus border and caret use egui's teal-navy, which does not match the palette.
  - *Resolution (T54):* set the selection colours per context and scope them, never app-wide
    (5.7):
    - text fields: `selection.bg_fill = cursor_background`, `selection.stroke.color =
      cursor_text` and `text_cursor.stroke.color = cursor_text`. Selected text then reads like
      the panel's cursor row (9.1, 10.8 and 9.4:1). The focus border and caret are `cursor_text`
      on `widget_background` (8.3, 11.5 and 8.3:1);
    - combo lists: `selection.stroke.color = on_accent` on the unchanged `accent` fill. This is
      the T47 rule (4.35, 8.7 and 7.0:1; `Light` is the Q61 exception).
    The overrides are set inside each combo's `show_ui` closure and around each enabled text
    field only. They are never set on a `Ui` that also holds a `ProgressBar`. `visuals_for` still
    does not set `selection.stroke` or `text_cursor`, so the progress-bar percentage text and
    every other reader keep the F9.9 base value. No colour role is added, so Q56 still holds.
    This was not raised with the user separately. T54 goes ahead on it.

## 11. Open questions - F19 refreshed themes and rounded corners (resolved)

These came up while turning the approved mockups into F19. Q60 and Q61 were reviewed with the
user and confirmed to match the stated assumption - 8px/4px radii, and `#4C6FEF` kept exactly
for Light's accent. Q62-Q66 were not separately raised with the user (none of them are visual
judgment calls the way Q60/Q61 are); T49-T51 go ahead on their stated assumptions below.

- **Q60 - Corner radius values.** *Recommendation and assumption:* `CONTAINER_RADIUS` = 8 px for
  dialogs, popups and the panel table areas, and `CONTROL_RADIUS` = 4 px for buttons, fields,
  combo boxes, drive buttons, tabs, progress bars and scroll bars.
  - 8 px is clearly rounded but moderate on the dialogs and table areas.
  - 4 px makes buttons and fields visibly rounded (egui's default is 2 px) without making
    egui's roughly 18 px tall controls look like pills.
  - A softer alternative is 10 px / 6 px.
  - egui uses one field (`menu_corner_radius`) for dialogs, combo lists and tooltips, so small
    popups get the container radius too. Giving them a different radius would need a custom
    frame on every `Modal`.
  - The panel corner mask scales with the radius automatically.
- **Q61 - `Light` accent and its label contrast.** The approved `#4C6FEF` with white
  `on_accent` text is 4.35:1. That is below the 4.5:1 that T47 requires for the selected drive
  button and Settings tab labels, though it meets the 3:1 guideline for large text and UI parts.
  *Assumption:* keep the approved `#4C6FEF` exactly. T49 asserts the exact `on_accent` value and
  leaves `Light` out of the 4.5:1 check. *Alternative:* `#4A6CEC`, which is visually almost the
  same and gives 4.8:1. Please choose.
- **Q62 - Built-in names and the old palettes.** *Assumption:*
  - The names stay `Light` and `Dark`. "Soft Light" and "Refined Dark" are only the mockup
    names. Existing settings files (`active = "Light"`/`"Dark"`) and the `System` wording keep
    working.
  - The pre-F19 palettes are dropped, not kept as extra built-ins. A user who wants one back can
    recreate it as a custom theme, using the F9 table in DESIGN.md at commit fb0bc49.
  *Alternatives:* rename the built-ins (existing `active = "Light"` would then fall back to
  `System` unless the old name is kept as an alias), or keep the old palettes as, for example,
  `Classic Light`/`Classic Dark`.
- **Q63 - Values not given by the mockups.** These were derived by the F19.4 rules. Please
  confirm them or give values:
  - `active_header`: Light `#2F55D4`; Dark and Warm Paper use `accent`;
  - `list_stripe`: `#F9F7F3`, `#252830`, `#F9F5EC`;
  - `widget_background`: `#EAE6DF`, `#2A2E37`, `#E6E0D5`;
  - `dialog_background`: `#FCFBF8`, `#23262E`, `#FBF8F2`;
  - `error_text`: the same as `marked_text` in Light and Dark; Warm Paper `#B03E33`, because the
    mockup's `#C2483D` is only 4.2:1 on its canvas.
  The mockups give a single "marked/error" colour. The assumption is that `marked_text` is
  exactly that colour. `on_accent` is not a role: it follows from the T47 rule.
- **Q64 - The mockups' scrollbar colours.** The mockups' track/thumb pairs have low contrast:
  - Light: `#C9C3B6` on `#F2EFE8`, about 1.5:1;
  - Dark: `#4A4F5B` on `#262A33`, about 1.75:1;
  - Warm Paper: `#D3C7AF` on `#F3EEE1`, about 1.45:1.
  These are well below T48's 3:1 floor, which fixed UX finding 5 (a thumb that was hard to see).
  *Assumption:* keep T48's rule: the track is `background` and the thumb is `muted_text` (4.8,
  6.2 and 3.7:1). The mockups' track colours are close to their canvas colours anyway, so the
  track looks much as in the mockups, and only the thumb is darker. *Alternative:* adopting the
  mockup values needs either two new roles (a schema change, as discussed in Q56) or values
  hard-coded per built-in that custom themes would not have. It would also bring back the faint
  thumb.
  *Later change (Q68):* inside the panel table the track is now `list_background`, so it no
  longer shows as a strip. The thumb stays `muted_text` (5.2, 5.3 and 4.2:1 on the new track).
- **Q65 - Bars with no visible container, and the panel outline.** The menu bar, command-line
  bar and operations strip are full-width egui panels in the canvas colour that touch the window
  edges. To make them rounded "cards" like the mockups, they would need outer margins, which is
  a spacing change the user ruled out. Rounding their own frames would only show at the window's
  bottom corners, where eframe's clear colour would show through. *Assumption:* round their
  controls only. No outline is added around the table areas either. The mockups' panel border
  maps to `border`, which keeps its existing uses (panel divider, separators, dialog and widget
  outlines). Light's new `#E6E1D7` is fainter than the old `#C8C8C8`, so the divider and
  separators become subtler, which seems to be what the mockup intends.
- **Q66 - An existing custom theme named "Warm Paper".** After F19, `active = "Warm Paper"`
  resolves to the built-in, because built-ins are matched first (F9.8). The custom theme is
  still listed and can be selected. But OK in Settings shows
  `A theme named "Warm Paper" already exists` and switches to the `Theme` tab (F14.4) until the
  custom theme is renamed. *Assumption:* no migration, since this case is rare. Also, a custom
  theme that is missing some roles now takes them from the new `Light` values (F9.12).

## 12. Open questions - selection-highlight fix T54

Q67 came up while designing T54. It was not raised with the user, and T54 goes ahead on the
stated assumption.

- **Q67 - The colour picker's number fields.** On the Theme tab, a custom theme's colour button
  opens egui's colour-picker popup (`color_edit_button_srgb`). That popup has R, G and B
  `DragValue` fields. While one of them is being edited, it is a text field that uses egui's base
  selection colours on `accent`, which is the pair Q59 found unreadable. egui builds this popup's
  `Ui` inside `color_edit_button_srgb`, from the context's style, so there is no `show_ui`
  closure to put a scoped override in (5.7). *Assumption:* leave it out of T54 as a known
  limitation:
  - it shows only while a custom theme is being edited;
  - the value is a few digits;
  - the swatch and the `#RRGGBB` text next to the button show the result.
  Fixing it would need either a global override, which 5.7 rules out, or our own colour-picker
  popup in place of egui's.

## 13. Open questions - T51 table-area corner (resolved)

Q68 came up in the UX review of T51. It was decided in this document and was not raised with the
user. The user has already approved the T48 look (a `muted_text` thumb that is visible at a
glance). This decision only changes what sits under the table area's rounded corner: the thumb
keeps its colour and stays above T48's 3:1.

- **Q68 - The scrollbar track under the rounded table corner (T51).** Since T48 the panel
  scrollbar track was `background`, the canvas colour. T51 rounds the table area, and when the
  list scrolls the track runs along the area's right edge, inside it:
  - the bottom-right rounded corner is hidden under the canvas-coloured track. The visible
    surface ends at the track's left edge with a square corner, while the bottom left is
    rounded;
  - at the top right, the `list_background` behind the header runs across the track's column
    and then steps in to the rows, leaving a ledge;
  - when the thumb reaches the bottom, the mask cuts its outer side on the 8 px curve while its
    inner side keeps its own round end, next to a square track. Before T51 it was symmetric.
  *Decision:* inside the table scope only, the track is `list_background` (5.5 "Panel
  scrollbar", 5.6 "Panel table area"). The surface then reaches the real corner, the mask rounds
  both bottom corners the same way, and the ledge goes away. Stripes and the cursor-row fill now
  end at the track's left edge, next to a 6 px `list_background` strip where the thumb runs,
  instead of next to a canvas-coloured strip. The thumb end at the very bottom is still trimmed
  by the corner, but now as part of the rounded surface. This is accepted (5.6). Checked against
  the stated requirements:
  - F19.6: nothing new is rounded. The rows and the header stay square, and the track keeps the
    control radius that F19.5 gives it;
  - F19.7: this is a colour change. No rect moves;
  - T48's 3:1 rule, `muted_text` thumb on the track:

    | Track | Light | Dark | Warm Paper |
    |---|---|---|---|
    | `background` (T48, before) | 4.8 | 6.2 | 3.7 |
    | `list_background` (Q68, now) | 5.2 | 5.3 | 4.2 |

    `Dark` drops and the two light themes rise. All pass.
  *Alternatives considered:*
  - Keep the `background` track and accept the square bottom-right corner and the ledge. F19.5
    asks for rounded table-area corners, and with this option the corner would look rounded
    only when the list does not scroll.
  - Round the track's own bottom end to the container radius. The track is 6 px wide, and epaint
    limits a corner radius to half the rect's smaller side, so an 8 px curve cannot be drawn on
    it. The ledge at the top right would also remain.
  - Inset the scroll bar from the corner. That is a spacing change (F19.7).
  The same change also clips everything the table paints to the table area (5.6 "Clip the table
  to its area"), so a row fill no longer shows past the rounded bottom-left corner. That is a bug
  fix, not a decision, so it needs no question of its own.

## 14. Open questions - F20-F22

These came up while turning SPEC items 20-22 into F20-F22. None has been raised with the user
yet. T60-T65 go ahead on the assumptions below. Q69 is a fact found while analysing `reference/`
and the code, not a choice (like Q41).

- **Q69 - No artifacts for F20-F22, and the state of F3/F4.**
  - `reference/` has nothing new and still no `notes.md`. No screenshot shows the reference's
    Alt+F1 menu, its command line running a program, or its viewer and editor.
  - At commit f26c72a, F3 and F4 have no key mapping, no `Command`, no feature and no task. Q2's
    key list did not include them. Section 1 listed "file viewer/editor, opening files with their
    associated application" as non-goals, and Q15 kept Enter on a file a no-op. So F22 is new.
  - In the original app, F3 is View (its built-in viewer) and F4 is Edit (an external editor) for
    the file under the cursor. That key assignment and that meaning are the reference behaviour
    F22 keeps. SPEC replaces the programs used.
  - Also found: Alt+F1 and Alt+F2 are swallowed by the quick-search arming and do nothing (2.19).
    A non-`cd` command gives `Unknown command`. Nothing in `src/` starts other programs. Nothing
    of F20-F22 is implemented.
- **Q70 - The drive menu (F20).** *Assumption:*
  - our own popup list in both modes, placed below the panel's drive combo or drive-buttons row;
  - its entries are the drive letters only;
  - Up/Down/Home/End move the highlight, Enter or the drive letter chooses, and Esc closes;
  - the menu's own Alt key closes it, and the other panel's Alt key moves it to the other panel;
  - opening changes nothing. Choosing makes that panel active and goes to the drive root, as the
    combo does. Choosing the root the panel is already at does nothing.
  *Alternatives:*
  - (a) in combo mode, open the egui combo list itself. Its popup cannot be driven by our
    keyboard routing, and buttons mode has no combo box;
  - (b) in buttons mode, move a keyboard focus ring across the drive buttons;
  - (c) make the panel active as soon as its menu opens.
  Which does the reference do?
- **Q71 - Alt+F1/Alt+F2 and the quick search (F8).** *Decision recorded:* their meanings do not
  collide. F1 and F2 produce no character, and F8.1 already says that such Alt keys start no
  search. But `handle_panel_keyboard` arms, and so swallows, every Alt key except Space. So
  `map_key` is tried first for Alt keys, and only Alt+F1/Alt+F2 map to anything (5.8
  "Keyboard (F20-F22)" step 5). With a search open they close it, through the normal dispatch
  order. AltGr arrives as Ctrl+Alt, so it never matches the Alt-exact branch. Alt+F4 and
  Alt+Space keep their current handling. *Risk:* Windows can treat a released Alt as entering
  menu mode (Q26). T61 checks this by hand and records any limitation.
- **Q72 - What "runs it in the default terminal" means (F21).** *Assumption:*
  - open a new terminal window that runs the command in the active panel's folder;
  - `/K` keeps the window open at a prompt, so the output stays readable;
  - the app does not capture the output, does not wait, and does not track the window (F17
    ignores it);
  - the field is cleared once the terminal has started.
  *Alternatives:*
  - `/C`, where the window closes when the command ends, so `dir` would only flash;
  - running the command hidden and showing its output in the app, which would be a new output
    view that SPEC does not ask for;
  - starting `.exe` commands directly without a shell;
  - the reference's Shift+Enter-style variants.
- **Q73 - What "the system's default terminal" is on Windows (F21.3).** *Assumption:*
  - the command interpreter in `%ComSpec%` (normally `C:\Windows\system32\cmd.exe`), or
    `cmd.exe` if `ComSpec` is not set, started in a new console;
  - Windows itself then picks the window for that console. On Windows 11 it uses the "Default
    terminal application" setting: Windows Terminal, Windows Console Host, or "Let Windows
    decide". On Windows 10 it is Windows Console Host;
  - the app does not read that setting, does not start `wt.exe` itself, and does not use
    PowerShell by default.
  *Alternative:* start Windows Terminal (`wt.exe`) when it is installed, or default to
  PowerShell.
- **Q74 - How programs are started, and the limits that brings (F21, F22).**
  - This binary has no `windows_subsystem` attribute, so it is a console program with its own
    console. When a parent has standard handles, Rust's `std` passes them to the child. So a
    terminal spawned directly with `CREATE_NEW_CONSOLE` could read and write the app's console
    instead of its own new window.
  - *Assumption:* every launch goes through a hidden `<ComSpec> /C start "" ...` (5.8
    "Launching"). `start` starts a program or opens a file the way Explorer does: a new console
    with its own handles, file associations, and the default terminal.
  - *Costs:*
    - (a) if a custom program or a file cannot be started, Windows reports it with its own
      message, not the app (F21.6, F22.6);
    - (b) the hidden `cmd` parses the text once more. So `^ & | < > ( )` outside quotes are
      escaped for it. And `%NAME%`, where NAME is a defined environment variable, is expanded
      once by it. With `cmd` as the terminal, the result is the same. With another shell, or in
      a file path containing such a `%NAME%`, it may differ;
    - (c) it needs `cmd.exe`.
  - *Alternatives:*
    - a direct spawn with `CREATE_NEW_CONSOLE`, which needs a check that the output goes to the
      new window, and may only work in a GUI-subsystem build;
    - adding `#![windows_subsystem = "windows"]`, which also removes the console window that
      opens today when the app is started from Explorer. That is a visible change nobody asked
      for;
    - one `unsafe` `ShellExecuteExW` call through `windows-sys` (CLAUDE.md avoids `unsafe`);
    - the `open` crate, for F22 only.
- **Q75 - Which text is a `cd` command (F21.1).** *Assumption:* exactly the forms F12.5 already
  parses as `cd`.
  - They are never sent to the terminal, failures included. `cd nosuch` stays our error, and
    `cd x & dir` is a `cd` to a folder named `x & dir`.
  - Everything else goes to the terminal, where it only changes the terminal's own directory.
    That includes `cdx`, `chdir`, `pushd`, and `cd/d x` with no space (cmd.exe would read that as
    `cd /d x`).
  - An empty line does what F12.4 says.
  *Alternative:* also take `chdir` and `cd/d` as our `cd`.
- **Q76 - Shape and place of the new settings (F21.7, F22.7).** *Assumption:*
  - a fourth Settings tab, `Programs`, after `Theme`. These three settings form one group,
    external programs. `General` is about the app itself and `Panels` about panel behaviour.
    Appending the tab keeps the existing tabs and the T46 layout as they are;
  - stored in a `[programs]` table;
  - the terminal has `Program:` and `Arguments:`, with a `{command}` placeholder and the default
    `/K {command}`, because there is no common way to pass a command to an arbitrary terminal
    program;
  - the viewer and the editor have `Program:` only, because passing the file path as one
    argument works for practically every program;
  - an empty program means the system default;
  - nothing is checked on OK, environment variables are not expanded, and there is no Browse
    button (the Q38 pattern).
  *Alternatives:*
  - put the settings on `General`;
  - a `{file}` template for the viewer and editor;
  - one combined command-template field for the terminal.
- **Q77 - Which file F3/F4 use (F22.1).** SPEC says "the file under the cursor (or the selected
  file)". *Assumption:* the cursor's file, with marks ignored. "(or the selected file)" is read
  as another name for the cursor row; SPEC item 8 also says "cursor/selection box". Directories
  and `[..]` do nothing.
  *Alternatives:*
  - when exactly one file is marked, use it;
  - with several marked files, open each one (the reference's viewer can step through marked
    files).
- **Q78 - F4's default (F22.2).** *Assumption:* the same "open" action as F3, as SPEC words it
  ("opening it in the default application for its file type"). So by default F3 and F4 behave
  the same, until a viewer or an editor is set. *Alternative:* use Windows' "edit" action where
  a file type has one (for example, `.bat` opens in Notepad and images open in Paint), and fall
  back to "open".
- **Q79 - Files whose association runs them (F22.3).** Taken literally, the default would run
  `setup.exe`, `script.bat` or `x.vbs` on F3 ("view"). *Assumption:* refuse with an error that
  points to the viewer and editor settings. "Program" means `PATHEXT` (with Windows' default list
  when it is not set) plus `.msi`, `.scr` and `.lnk`. A custom viewer or editor still gets these
  files. *Alternatives:*
  - run them as Explorer would;
  - open them in Notepad instead.

## 15. Open questions - F23 (Samba shares)

These came up while turning SPEC item 23 into F23. The user settled three things: shares are
reached by typing a UNC path, the app asks for a user name and password on refusal, and Windows,
macOS and Linux are supported. Nothing below has been raised with the user yet. T66-T75 go ahead
on these assumptions. Q80 is a fact found while analysing `reference/` and the code, not a choice
(like Q69).

*Update (Q81):* the user has since decided "Windows first, port later". This pass is T66-T72 and
supports shares on Windows only. macOS and Linux (T73-T75) are a later pass. Q81, Q83 and Q84
record the user's decisions. Any assumption below that describes macOS or Linux behaviour is for
that later pass.

- **Q80 - No artifacts for F23, and what the code does with UNC paths today.**
  - `reference/` has nothing new and still no `notes.md`. Nothing documents how the reference
    handles network paths or credentials.
  - The code facts are in 2.22. In short:
    - on Windows, `std` and most of our code already handle `\\srv\share\x`;
    - `cd` rejects it explicitly;
    - the header cannot be typed into;
    - every directory read blocks the UI thread;
    - two copy and move details assume local disks;
    - the whole app is Windows-only by design.
- **Q81 - Running on macOS and Linux.** The app was designed as Windows-only. SPEC item 23 asks
  for macOS and Linux, which means the app has to run there.
  - *Assumption:* add only the platform layer that item 23's flows need (F23.12):
    - native paths in `cd`, the header field and the dialogs;
    - `/` as the only drive;
    - a per-OS settings folder;
    - F3 and F4 through `open` or `xdg-open`, with a Unix program-file rule;
    - the `EXDEV` move fallback.
  - These stay as they are, as known gaps:
    - F21's terminal says it is Windows-only;
    - F5.1 keeps the words "recycle bin" for the system trash;
    - hidden dot-files are not dimmed;
    - no volume list (`/Volumes`, `/media`) appears in the drive selector.
  - *Alternatives:*
    - a full port, including F21 (Terminal.app through `osascript`, `x-terminal-emulator` or
      `$TERMINAL`), "Trash" wording, and volumes in the drive selector;
    - Windows only for now, keeping macOS and Linux for a later pass (T73-T75 would wait).
  *Decided by the user (Q81):* Windows first, port later. T73, T74 and T75 (the macOS and Linux platform layer and backends) are not in this pass. T66-T72 are the Windows pass.
  In this pass a UNC path on macOS or Linux gives the F23.12 error (`NoNetBackend`'s reason).
  The *Assumption*, the known gaps and F23.12's later-pass part above describe the later pass.
- **Q82 - How a share becomes a folder on macOS and Linux (later pass, Q81).** *Recommendation and assumption:*
  mount it with tools the OS already has: `mount_smbfs` on macOS and GVfs (`gio`) on Linux. The
  existing listing, copy engine, delete and F22 then work on a normal local folder, with no new
  crate.
  - *Trade-offs:*
    - no root is needed (macOS: a mount folder the user owns; Linux: GVfs mounts per user);
    - Linux needs `gvfs-backends` and `gvfsd-fuse`, which GNOME-based desktops have and minimal
      or KDE-only systems may not (F23.8 gives a clear message);
    - error classification parses tool output (Q92);
    - mounts can outlive a crashed app.
  - *Alternatives:*
    - (a) an in-process client: `smb` (smb-rs; pure Rust, MIT, async on `tokio`, young 0.x API)
      or `pavao` (Samba's `libsmbclient`, GPL-3.0, a separate install). That needs its own
      file-system layer for listing, copy, move, delete and mkdir, and temporary copies for F3
      and F4, so it is much larger. Licensing (GPL) for `pavao`. Versions and minimum Rust
      versions were not checked (no network access in this pass);
    - (b) macOS `NetFSMountURLSync` through FFI (mounts at `/Volumes/<share>` like Finder, with
      error codes instead of text, but `unsafe` FFI plus the `core-foundation` crate);
    - (c) `open smb://...` or AppleScript `mount volume`. These show the OS's own login dialog
      (with a keychain option), so the app would not be the one asking, which SPEC requires;
    - (d) Linux `mount -t cifs`, which needs root or an fstab entry.
- **Q83 - Windows credentials.** *Assumption:* `WNetAddConnection2W` with `CONNECT_TEMPORARY`
  and no drive letter, through a local `extern "system"` block (two small `unsafe` calls, the
  existing `kernel32` FFI pattern, no new crate). The first attempt uses no credentials, so
  Windows tries the logged-on user and anything the user saved in Credential Manager before.
  That is the OS's own store, not ours.
  - *Alternatives:*
    - `net use \\srv\share <password> /user:<user> /persistent:no` (no `unsafe`, but the
      password is on a command line other processes of the user can read);
    - the `windows-sys` crate for the same two calls.
  *Decided by the user (Q83):* accepted. The two small unsafe calls to WNetAddConnection2W and WNetCancelConnection2W are declared through a local `#[link(name = "mpr")]` block, with no new crate.
- **Q84 - The password on `mount_smbfs`'s command line (macOS; later pass, Q81).** `mount_smbfs` takes the
  password only inside its URL argument, and without a terminal it cannot prompt.
  *Assumption:* accept it. macOS shows another process's arguments only to the same user and to
  root, who can read the app's memory anyway. The command runs for about a second. T74 records
  what `ps` shows. *Alternative:* NetFS FFI (Q82 b), which takes the password as a parameter.
  *Decided by the user (Q84):* accepted. The password goes on the `mount_smbfs` command line (macOS). The NetFS alternative is not used. This applies to the later macOS pass (Q81, T74).
- **Q85 - Where a UNC path can be typed.** SPEC says "in a panel's path (or with `cd`)".
  *Assumption:*
  - a single click on the path header turns it into a field (F23.2), for local paths too;
  - there is no new key for it, because keyboard users have `cd`;
  - the Copy/Move target field accepts UNC text only for a share that is already open, so no
    unknown server is contacted from a dialog.
  *Alternatives:* a double click; a key (for example Ctrl+L); any UNC path as a copy target.
- **Q86 - When the app asks for credentials.** *Assumption:*
  - only while opening a share that is not open yet in this session, and only when the share
    refuses access;
  - a folder that refuses access inside an open share gives the normal F1.11 error;
  - credentials that worked are reused for other shares on the same server during the session,
    without asking;
  - the user name is prefilled from the last one used for that server;
  - Cancel is silent.
  *Alternatives:* ask on every access-denied error; never reuse across shares.
- **Q87 - What "used for the session only and not saved" means.** *Assumption:*
  - the credentials live in the app's memory until it exits, and are never written anywhere;
  - at exit the app closes the connections and mounts it made (F23.10);
  - Windows connections are `CONNECT_TEMPORARY`, so they are not restored at the next log-on;
  - memory is not actively wiped (no `zeroize` crate);
  - a mount that a stuck worker finishes after exit, or a mount left by a crash, stays until
    log-out or until it is unmounted by hand.
  *Alternative:* forget the credentials right after each connection, and ask again for every
  share.
- **Q88 - How a network folder is shown.** *Assumption:*
  - on every OS, the header, prompt, path field, Copy/Move prefill, status and messages show
    `\\srv\share\...`;
  - on macOS and Linux (later pass, Q81), the Queue window and job errors show the mount-folder paths the job
    really works on, because mapping them too would touch the copy engine;
  - the drive combo shows `\\`.
  *Alternatives:* show the mount folder everywhere on macOS and Linux (simplest, but the GVfs
  path is long, for example `/run/user/1000/gvfs/smb-share:server=srv,share=share`); map the
  Queue window too.
- **Q89 - Delete in a share.** A network folder has no Recycle Bin on Windows, and the `trash`
  crate's behaviour on shares and mounts differs per OS. *Assumption:*
  - delete permanently, with wording that says so (F23.7);
  - Yes stays the default button, as in F5.1;
  - read-only files are deleted too.
  *Alternatives:*
  - use the `trash` crate anyway and report whatever it does;
  - make No the default for permanent deletes (the F17.2 pattern);
  - refuse to delete in shares.
- **Q90 - Never freezing.** *Assumption:*
  - network reads run on background threads, one per request;
  - a new navigation replaces a pending one;
  - the timeout is 20 s;
  - results wait while a modal dialog is open;
  - the `cd` field is cleared when the request starts;
  - there is no cancel key;
  - the few single checks that run when a dialog is confirmed (F3.3/F3.4 target checks, F2
    create, the F22.6 exists check) stay on the UI thread, and are a known limit if a server
    disappears just then.
  *Alternatives:* Esc cancels a pending connection; another timeout; move those checks into the
  job or a worker too (larger change to F2, F3 and F22).
- **Q91 - Drive selector, drive menu and Alt+F1/Alt+F2.** *Assumption (as suggested):*
  unchanged. Shares are not drives: they never appear in the combo, the buttons or the menu, and
  there is no recent-shares list.
  *Alternative:* list open shares in the drive selector and the menu.
- **Q92 - Error classification.** *Assumption:*
  - Windows errors are classified by code (5.9 table);
  - (later pass, Q81) `mount_smbfs` and `gio` errors are classified by keywords in their English output
    (`LC_ALL=C` for `gio`);
  - (later pass, Q81) the exact texts are not documented here and must be recorded during T74 and T75 on real
    systems;
  - anything unrecognised shows the tool's own text as `Cannot open "<path>": <text>`.
- **Q93 - Programs started from a share (F21, F22) on Windows.** `cmd.exe` cannot use a UNC
  folder as its working directory.
  *Assumption:* no change:
  - F22 still opens the file, because it passes the full path;
  - a custom viewer or editor gets the Windows folder as its working directory;
  - a terminal command runs in the Windows folder.
  *Alternative:* start the terminal with `pushd "<unc>" &&` before the command. `pushd` maps a
  temporary drive letter, so the terminal opens in the share.
- **Q94 - The copy engine.** *Assumption:*
  - it is used unchanged for shares, because it only uses `std::fs`, which works on UNC paths
    and on mount folders;
  - there are two fixes: a zero file index is "unknown" in `same_file`, and `EXDEV` counts as
    cross-device;
  - F4.3's "same volume" means the same share;
  - cancelling during a read or write that is blocked in the OS takes effect when the OS
    returns.
- **Q95 - Test strategy.** *Assumption:*
  - no test needs a real server;
  - `NetBackend` is the seam, with `NoNetBackend` as the default and a fake per test file (the
    `NoLauncher`/recording-launcher pattern of T62, and `list_drives_fn` of T60). The fake maps
    shares to tempdirs, scripts errors and credentials, can block, and records calls;
  - the fake's local folders are not UNC paths, so the mapping code is tested on Windows too;
  - every parser and classifier is a pure function tested on every OS;
  - the process and FFI parts are checked by hand on each OS (T72, T74, T75).

*Update (eighth pass):* SPEC item 23 gained the server share list. Q108-Q114 record the
assumptions behind F23.14 and T79-T82. Nothing below has been raised with the user yet. The user
did settle three things in the request for this design: Windows only, enumeration with
`WNetOpenEnumW`/`WNetEnumResourceW` on a container for the one named server, and shares shown
like folders. Q108 is a fact, not a choice.

- **Q108 - No artifacts for the share list, and what changes.** `reference/` has nothing for it.
  SPEC reverses F23.1's old rejection of `\\srv` ("Browsing a server's shares is not
  supported."). The share-missing text stays only for the Copy/Move target field, shortened to
  `Type a share name after the server, for example \\srv\share.`
- **Q109 - How shares are shown.** *Assumption:* exactly like directory rows: `[name]`, `<DIR>`,
  an empty Date, no `[..]`, F1.2's order, F1.14's status line counting them as directories, and
  the path `\\srv`. "Shown like folders" is read literally, so no new row kind is added.
  *Alternatives:* an empty Size column instead of `<DIR>`; a `[..]` row that does nothing; a
  status line such as `3 share(s)`; each share's comment in the Ext or Date column.
- **Q110 - Hidden and non-disk shares.** *Assumption:* names ending in `$` are never listed
  (`C$`, `ADMIN$`, `IPC$`, `print$`). Only disk resources are asked for, so printers are not
  listed. Both can still be opened by typing the UNC path. Windows itself leaves `$` shares out
  of enumerations, so the filter is mostly a safeguard.
  *Alternatives:* list them; a setting to show them.
- **Q111 - What the share list allows.** *Assumption:* it is a picker. Moving, quick search,
  Enter and `cd` work. Marking, F3-F8 and Delete do nothing, silently. F5/F6 *into* it from the
  other panel give an Error dialog (F23.14's text). F21 commands start in the Windows folder.
  *Alternatives:* a short Error dialog for F5-F8 inside the list too; refusing F21 commands
  there with an error; a Copy/Move into the list that asks which share.
- **Q112 - Credentials for listing.** *Assumption:* the same `Connect to server` dialog as
  F23.5, with its own sentence. Listing first tries no credentials (the logged-on user, as
  F23.5). On Windows, typed credentials connect `\\server\IPC$` with `CONNECT_TEMPORARY`, the
  usual way to log on to a server without naming a share. That connection is closed at exit,
  and the credentials are reused for the server's shares in this session.
  *Alternatives:* never ask, and show the error; ask once with no retry.
- **Q113 - Errors and an empty list.** *Assumption:* F23.8's style.
  - An empty list (or one with only `$` shares) is an Error dialog, and the panel stays where it
    was. An empty share list would be a dead end, with no row and no `[..]`.
  - Any failure that is not "unreachable", "refused" or 1219 is
    `Cannot list the shares of "\\srv": <reason>` with the OS text. That covers a server that
    cannot list its shares, for example `ERROR_NOT_SUPPORTED` (50), or a provider error reported
    through `ERROR_EXTENDED_ERROR` (1208).
  - The codes a NAS really returns are recorded during T82.
  *Alternative:* show the empty list, with a `No shares` status line.
- **Q114 - Going up from a share.** *Resolved by the user (tenth pass, after using the app):* the
  alternative below. Backspace and Ctrl+PageUp at a share root go to the server's share list,
  exactly as `cd \\srv` does, with the cursor on the share just left (F23.15, T94). Ctrl+\ still
  goes only to the current share's root, and the share list itself is still a root. The details
  are in section 19 (Q130-Q134).
  *Original assumption:* unchanged. A share root is still a root (F23.4), so Backspace there does
  nothing, and the share list is reached only by typing `\\srv` or through a bookmark. `cd \\srv`
  from inside a share lands on that share. SPEC only asks for typing.
  *Alternative (now chosen):* Backspace or Ctrl+PageUp at a share root goes to the server's share
  list, with the cursor on the share just left, as the reference's network view does.

## 16. Open questions - F24 (bookmarks)

These came up while turning SPEC item 24 into F24. The user settled three things: Ctrl+D opens a
popup (it does not add silently), the popup itself adds, removes and reorders with no Settings
tab, and bookmarks are saved and persist across restarts. Nothing below has been raised with the
user yet. T76-T78 go ahead on these assumptions. Q96 is a fact found while analysing `reference/`
and the code, not a choice (like Q69 and Q80).

- **Q96 - No artifacts for F24, and Ctrl+D today.**
  - `reference/` has nothing new and still no `notes.md`. Nothing shows the reference's Ctrl+D
    list.
  - At commit 646e43d, Ctrl+D has no meaning anywhere: not in `map_key`, `map_command_line_key`
    or `map_drive_menu_key`, and no test mentions it. There is no conflict to resolve.
  - Alt+D (quick search, F8.1) and a plain `d` (command line, F12.2) keep their meaning.
    Ctrl+Alt+D (AltGr) stays unmapped.
  - Nothing of F24 is implemented.
- **Q97 - Where the popup appears.** There is no bookmarks button to anchor it to.
  *Assumption:* over the active panel's file table. Its top-left corner is the table area's
  top-left corner (directly below the path header, in both drive-selector modes), and it is as
  wide as the table area. This keeps it "for the active panel", near the path it is about, and
  off the other panel, and long paths get the most room.
  *Alternatives:*
  - centred in the main window;
  - below the drive selector, exactly like the drive menu (narrow, so most paths would be
    elided);
  - just above the command line.
- **Q98 - The keys inside the popup.** *Assumption:*
  - Up/Down/Home/End move the highlight with no wrap-around, as in the drive menu;
  - Enter goes to the highlighted bookmark;
  - Insert adds the current folder, and Delete removes the highlighted bookmark. Both keys
    already mean "add/mark" and "remove" in the panels;
  - Ctrl+Up/Ctrl+Down move the highlighted bookmark;
  - Esc or Ctrl+D close it;
  - no letter, digit or type-to-filter keys.
  *Alternatives:* `+`/`-` for add and remove; Shift+Up/Down or Alt+Up/Down to move; digits 1-9 to
  go to the N-th bookmark; typing to filter the list.
- **Q99 - The mouse.** SPEC asks for "Enter or a click" to go to a bookmark. A click therefore
  cannot also mean "select this row", so the mouse has no way to pick a row for Delete or a move.
  *Assumption:* a click on a row goes to it, and a click outside closes the popup. Adding,
  removing and reordering are keyboard-only, and the hint line lists the keys.
  *Alternatives:*
  - an `Add current folder` button, which needs no row selection;
  - small remove and up/down buttons on every row;
  - a right-click menu on a row;
  - drag-and-drop reordering.
  These are non-goals unless the user asks for them.
- **Q100 - What going to a bookmark means.** *Assumption:* exactly `cd <bookmark>` in the popup's
  panel, through `open_typed_path` (T68, done):
  - F12.7's landing for local folders, and F12.8's errors;
  - for UNC paths, all of F23: the background connect with its status, the credentials dialog,
    session credentials reused without asking, and F23.8's errors;
  - already in that folder: only the popup closes (the F20.4 pattern);
  - a bookmark whose folder is gone gives the error and stays in the list.
  *Alternatives:* remove dead bookmarks automatically, or offer to remove them in the error;
  Shift+Enter to open the bookmark in the other panel.
- **Q101 - Duplicates and comparing paths.** *Assumption:*
  - Insert never adds a second bookmark for a folder that is already in the list. It highlights
    the existing one instead;
  - two paths are the same folder when `same_folder` (F6.14) says so: trimmed, one trailing `\`
    dropped, and compared case-insensitively. So `\\srv\share\` and `\\SRV\share` are the same,
    and so are `d:\x\` and `D:\X`;
  - duplicates written into the file by hand are kept;
  - `same_folder` is Windows-style. The later macOS and Linux pass (Q81, T73) has to decide
    whether bookmarks compare case-sensitively there.
  *Alternatives:* allow duplicates; compare case-sensitively; normalise the list on load.
- **Q102 - Display text and labels.** SPEC does not mention labels. *Assumption:* the path only.
  A long path is elided at the front, with the full path as a tooltip. A label is not cheap: it
  needs a text field inside the popup (with its own focus and key routing, which the popup's
  "take every key" rule excludes today) or a separate dialog, plus a schema with two fields per
  entry.
  *Alternative:* an optional label per bookmark, renamed with F2 in the popup, shown instead of the
  path (the reference's hotlist shows names).
- **Q103 - Storage.** *Assumption:*
  - a `[bookmarks]` table with one `paths` array of strings in `settings.toml`, the same
    section-struct pattern as `[programs]` and `[panels]`. It moves with the settings folder
    (F6.15) and is loaded with the rest (F6.6);
  - the strings are stored exactly as shown in the panel (the UNC text for shares, F23.6), not as
    `PathBuf`, so the file stays readable and portable;
  - every change is saved at once, not when the popup closes. A crash or a close straight after an
    edit loses nothing;
  - Settings OK keeps the live list, so the Settings draft cannot undo popup changes.
  *Alternatives:*
  - `[[bookmarks]]` with one `path = "..."` per entry, an array of tables, which makes a later
    `label` key easy to add;
  - a separate `bookmarks.toml` next to `settings.toml`, which would need its own F6.15 move rule;
  - save only when the popup closes.
- **Q104 - How a failed save is shown.** *Assumption:* the change applies for this session, and
  an error line in `error_text` appears inside the popup, until the next successful save or until
  the popup closes. No Error dialog, because a dialog closes the popup (F24.8) in the middle of
  editing. This also covers F6.9 (no settings location).
  *Alternatives:* the F6.7 Error dialog; F17.7's silent ignore.
- **Q105 - Maximum number of bookmarks.** *Assumption:* no limit. The list scrolls (F24.2).
  *Alternative:* a cap such as 50 or 100, with a message when it is reached.
- **Q106 - The other popups and the focused fields.** *Assumption:* the F20 conventions, stated
  explicitly:
  - opening ends a Shift sweep and closes a quick search, and the popup never starts one;
  - it works while the command line has focus, which keeps its text and focus;
  - it is ignored while a modal dialog is open, and while the path field (F23.2) has focus;
  - any other command, a click outside, a dialog or the path field opening closes it;
  - at most one of the drive menu and the bookmark popup is open. Inside either one, the other
    one's key does nothing, and its own key closes it.
  *Alternatives:* Alt+F1/Alt+F2 inside the bookmark popup switch to that drive menu (the way the
  drive menu moves between panels), and Ctrl+D inside the drive menu switches to the bookmarks;
  Ctrl+D also opens the popup while the path field has focus.
- **Q107 - Removing without confirmation.** *Assumption:* Delete removes at once. A bookmark is
  easy to add again (go to the folder, Ctrl+D, Insert), and a confirmation dialog would close the
  popup (F24.8).
  *Alternatives:* a Yes/No confirmation; an undo key inside the popup.

## 17. Open questions - F25 (icons)

These came up while turning SPEC item 25 into F25. SPEC settled three things: the OS's own icons
on Windows, icons in the Name column, and room for a later icon-source setting that is not built
now. Nothing below has been raised with the user yet. T83-T85 go ahead on these assumptions.
Q115 is a fact found while analysing `reference/` and the code (like Q69 and Q80).

- **Q115 - The artifact and the layout.** `reference/f1-screenshot.png` shows a small icon at the
  left of every Name cell, then the name, with rows no taller than text-only rows. Nothing else
  documents icons. *Assumption:* a 16-point slot inside the Name cell (F25.1), so no column, row
  or other rect changes. The name starts later inside its own cell. That is the visible change
  SPEC asks for, not a spacing change in F19.7's sense.
  *Alternative:* a separate fixed icon column before Name, which changes F1.7's columns.
- **Q116 - Icons by type, not by file.** *Assumption:* one lookup per extension, with
  `SHGFI_USEFILEATTRIBUTES`, so no file or share is touched, and a folder of thousands of files
  costs a handful of lookups. The price: `.exe`, `.ico`, `.lnk`, `.url`, `.cur` and `.ani` files
  show their type's generic icon instead of their own, and pictures show no thumbnails.
  *Alternative:* look up those few extensions per file (by path, on the icon thread, cached by
  path), and never in network folders.
- **Q117 - The `[..]` icon.** Windows has no "up" icon for file types, and the reference's own
  up icon must not be copied. *Assumption:* `[..]` shows the folder icon, under its own key
  (`IconKey::Parent`), so a later icon source can give it an up arrow.
  *Alternatives:* an empty slot; an up arrow drawn by the app with egui shapes.
- **Q118 - Hidden items.** The reference dims the icon of a hidden item (`.git`). The app does
  not dim hidden items' text either. *Assumption:* no dimming in this pass.
  *Alternative:* draw a hidden item's icon at about 50 % opacity (a tint in `Painter::image`).
- **Q119 - How Win32 is reached.** *Assumption:* local `extern "system"` blocks, as decided for
  `mpr` in Q83: ten functions in four DLLs and four small structs, each call with a
  `// SAFETY:` comment.
  *Alternative:* the `windows-sys` crate (generated bindings, maintained by Microsoft). It removes
  the hand-written declarations, at the cost of a large dependency.
- **Q120 - Where the lookups run.** *Assumption:* one background thread per icon cache, with COM
  initialised there as a single-threaded apartment. Microsoft documents `SHGetFileInfoW` as
  needing COM and recommends a background thread. The slots are empty for the few milliseconds
  until the icons arrive.
  *Alternative:* look up on the UI thread: simpler and no empty slots, but the first lookup can
  take tens of milliseconds while shell extensions load.
- **Q121 - Icon size and DPI.** *Assumption (revised by T88's review, then T119's):* the Windows provider is
  size-aware: `IconCache` computes a target pixel size (`ICON_SIZE` points rounded to the nearest
  pixel at `ctx.native_pixels_per_point()`) and asks for it explicitly. It is not a compound `(key,
  px)` map key, though: there is one `textures` entry per `IconKey`, each tagged with the `px` it
  was last answered at, so a texture is only ever treated as current for the pixel size it was
  actually fetched at (and only one size is ever cached per key at a time - moving back and forth
  between two differently-scaled displays re-fetches each size again every time the scale changes
  back to it, rather than every `(key, px)` pair it has ever seen being asked for only once ever).
  On a display-scale change (the window moved to a different-DPI monitor, or the OS scale changed),
  a key whose cached answer no longer matches the wanted size is asked for again at the new size
  (F25.11) - the old texture goes on being shown in the meantime, so there is no blank gap.
  T88 *by itself* picked whichever of Windows' two fixed icon sizes
  (`GetSystemMetrics(SM_CXSMICON)`/`SM_CXICON`) is numerically closer to the wanted pixel size - a
  real, visible improvement over always fetching the small icon regardless of scale, but only for
  scale pairings roughly 1.75x apart or more (e.g. a 100%+200% pairing, where the switch crosses
  the small/large threshold); on its own it did *not* change anything for the common
  100%/125%/150% pairings, which all landed on the same bucket before and after (Finding 28). T119
  replaced that nearest-bucket choice outright: `choose_icon_bucket` (`src/icons/windows.rs`) now
  picks the *smallest* of Windows' three fixed buckets - small/large `GetSystemMetrics`, or the
  extra-large system image list (`SHIL_EXTRALARGE`, nominally 48px, reached through
  `SHGetFileInfoW(SHGFI_SYSICONINDEX)` then `SHGetImageList`/`ImageList_GetIcon`, with the returned
  `IImageList*` used directly as an `HIMAGELIST` per Microsoft's own documented cast - no COM
  vtable call, satisfying Q119's own constraint) - that is still at least the wanted pixel size,
  and `box_filter_resize` then area-averages whatever bitmap that bucket actually gives back down
  to exactly that size, on the icon thread, before it ever reaches `egui`. So the final image now
  matches the wanted pixel size exactly for every scale pairing up to the extra-large bucket's own
  nominal 48px (which covers every row of Finding 28's own table, including the common
  100%/125%/150% pairings T88 alone left unchanged) - `egui` draws it 1:1 instead of stretching or
  shrinking it. Only the leftover case above 48px (e.g. a 100%-system process with a monitor
  scaled past 250%) still has no bucket that reaches it; `choose_icon_bucket` falls back to the
  largest usable bucket there, and `box_filter_resize` enlarges it (a mild upscale, rather than
  none of them being tried) - still not exact, but a smaller gap than T88 left anywhere. None of
  the three buckets' own `GetSystemMetrics`/`SHGetImageList` sizes track a per-monitor DPI change
  *by themselves* (all three are fixed for the life of this per-monitor-DPI-aware process, tied to
  the system DPI at sign-in rather than the monitor the window is currently on); what makes the
  whole scheme track the live per-monitor scale is that the pixel size `IconCache` *asks for* does
  (via `native_pixels_per_point()`), and `box_filter_resize` always resizes to that, regardless of
  which fixed bucket answered.
  *Alternative (not taken by T119, deliberately):* `SHIL_JUMBO` (256px) as a fourth bucket, or
  `IExtractIconW`/`SHDefExtractIconW`, would close even the above-48px leftover case, but neither
  was judged worth the added surface for a corner case this narrow (a system-DPI-100% process
  with a monitor scaled past 250%) once `SHIL_EXTRALARGE` already covers every pairing in Finding
  28's own table.
- **Q122 - File associations that change while the app runs.** *Assumption:* icons are cached for
  the whole run, so a new association shows its icon after a restart.
  *Alternative:* clear the cache when the main window regains focus (F18.5's drive-list
  trigger).

## 18. Open questions - F26 (drive icons)

These came up while turning SPEC item 26 into F26. SPEC settled the source (Windows' own icon for
each drive), the places (the drive combo and the drive buttons) and the platform (Windows). None
of the points below has been raised with the user yet. T90-T93 go ahead on these assumptions.

- **Q123 - The drive buttons get wider (an exception to F19.7).** The drive button's content is
  only its label, with egui's 4-point padding on each side. An icon cannot fit without adding
  width or changing spacing. *Assumption:* each button grows by exactly the slot plus egui's
  icon gap (about 20 points), and its height does not change. The closed combo already has
  enough unused width, so it keeps its rect exactly. This is the only deliberate rect change
  since F19, and it is limited to the drive buttons (plus the overlay drive menu in buttons
  mode). In a narrow panel the row may wrap one line sooner, by F18.4's existing rule.
  *Alternatives:*
  - reduce the buttons' padding to make room, which is a spacing change elsewhere in the row;
  - icons in the combo only, which drops half of SPEC item 26.
- **Q124 - Icons in the Alt+F1/Alt+F2 drive menu.** SPEC item 26 names the combo box and buttons
  mode. SPEC item 20 calls the Alt+F1 menu "the drive selector", and in combo mode the menu
  stands in for the combo's own list. *Assumption:* the menu shows the same icons as the combo
  list, so opening the drives by mouse or by keyboard looks the same. It costs one call site.
  *Alternative:* no icons in the menu (F25.8 as it was for the menu).
- **Q125 - Real-path lookups, one thread per drive, no timeout.** Windows' icon for an actual
  drive (the f1 drive bar shows cloud-app and custom icons) needs a lookup of the real root. That
  can read the medium or the network, and for a network drive that has gone offline it can take
  a long time. A blocked shell call cannot be cancelled. *Assumption:*
  - each drive is looked up on its own short-lived thread, so a slow drive delays only its own
    slot (F26.4), never another drive's or the file icons (F25's single thread);
  - there is no timeout and no stand-in icon, so the slot just stays empty;
  - at most one thread per drive letter is ever pending.
  *Alternatives:*
  - first ask `GetDriveTypeW`, which is quick and touches no media, and give network drives
    Windows' stock network-drive icon (`SHGetStockIconInfo(SIID_DRIVENET)`) instead of a real
    lookup. That gives up their real icon;
  - show a generic stock drive icon after N seconds without an answer.
- **Q126 - When a drive's icon is asked again.** *Assumption:* once per drive per run, except that
  a drive missing from a freshly read drive list is forgotten and asked again when it comes back
  (F26.5). This catches a stick being removed and another plugged in, or a disc ejected and
  another inserted. That works because an empty drive is not listed, Q128. Swapping media under
  the same letter with no list read in between keeps the old icon until the next run. The drive
  list is still never polled (F18.5).
  *Alternatives:*
  - ask every drive again whenever the main window regains focus. That can spin up optical
    drives each time the user switches back to the app;
  - follow device changes with `WM_DEVICECHANGE` or `SHChangeNotifyRegister`.
- **Q127 - Shares in the combo.** While a panel is in a share, the combo shows `\\` (F23.6), which
  is not a drive. *Assumption:* an empty slot and no lookup, so a server is never contacted for
  an icon (as F25.3).
  *Alternative:* Windows' stock network icon for the `\\` label.
- **Q128 - Empty and disconnected drives are not listed at all.** SPEC's examples include "a
  CD/DVD icon". `list_drives` (F1.15, Q7) keeps only roots for which `Path::exists` succeeds.
  An empty DVD drive, an empty card-reader slot and a disconnected mapped drive fail that test,
  so they have no entry and no icon. A DVD drive shows its icon once a disc is in it.
  *Assumption:* F26 does not change the drive list.
  *Alternative:* list every letter in `GetLogicalDrives`' mask, ready or not. That changes F1.15,
  F18 and F20, and clicking an empty drive then gives the F1.11 error.
- **Q129 - One "icons on" switch.** *Assumption:* drive icons are on only when the F25 file icons
  are on and `main.rs` has also installed a drive provider (F26.9). In this pass both happen
  together on Windows. A later icon-source setting (F25.9) then controls both at once.
  *Alternative:* a separate drive-icon switch or setting (SPEC asks for none).

## 19. Open questions - going up from a share root (F23.15)

The user settled the core in the tenth pass. Backspace and Ctrl+PageUp at a share root go up to
the server's share list, exactly as `cd \\server` does, with the cursor on the share just left
(Q114). Ctrl+\ and the share list's own root stay as they were. The points below have not been
raised with the user. T94 goes ahead on these assumptions.

- **Q130 - `cd ..` at a share root.** *Assumption:* unchanged. `cd ..`, `cd .` and `..` in the
  path field stay at the share root (F23.4, F23.13). The user asked for Backspace and Ctrl+PageUp
  only. The same `floor` clamp also keeps text such as `cd ..\..\x` inside the share.
  *Alternative:* a `cd ..` that folds to above the share root lists the server's shares too, like
  Backspace. `cd ..\other` would then open `\\srv\other`.
- **Q131 - Still no `[..]` row at a share root.** *Assumption:* unchanged (F1.3, F23.4). So Enter,
  a double-click and Ctrl+PageDown cannot go up from a share root. Only Backspace and Ctrl+PageUp
  can.
  *Alternative:* a `[..]` row at a share root that lists the shares, as file managers of this type
  often show. That changes F23.13's rows, `has_parent_row` and several existing tests.
- **Q132 - Failures that a key can now cause.** *Assumption:* the same dialogs and texts as
  `cd \\srv` (F23.14), with no new text. For example, at `\\srv\C$\` on a server whose only shares
  end in `$`, Backspace shows `The server "srv" has no shared folders to show.`. A server that
  refuses to enumerate its shares shows `Cannot list the shares of "\\srv": <reason>`. Either way
  the panel stays at the share root.
  *Alternative:* Backspace silently does nothing when the list is empty or fails. Only a refusal
  would still ask for credentials.
- **Q133 - Pressing again while the list is pending.** *Assumption:* the panel is still at the
  share root while `Connecting to \\srv...` is shown. So another Backspace starts a new request,
  which replaces the pending one (F23.9), and the 20-second timeout starts again.
  *Alternative:* ignore a repeat while a share-list request for the same server is pending in
  that panel.
- **Q134 - The landing after the `Connect to server` dialog.** T80 starts the retried list with
  the cursor on row 0. After a credentials prompt, the cursor would then not land on the share
  just left. *Assumption:* the retry uses the same landing as the first attempt (5.14). That also
  applies to a typed `cd \\srv` from a share of `srv`. From a local folder nothing changes.
  *Alternative:* keep row 0 after the dialog. That breaks F23.15's landing on servers that ask
  for credentials.

## 20. Open questions - F27 and F28

SPEC items 27 and 28 settle the core: no row hover tint; Ctrl+F3-Ctrl+F6 sort by Name, Ext, Date
and Size; the current column's key reverses the direction; directories come before files; `[..]`
stays first. The points below have not been raised with the user. T95-T98 go ahead on these
assumptions.

- **Q135 - The order is not saved.** *Assumption:* each panel's order lasts for the session
  only, and every start is Name ascending. Panel state such as the paths is not saved either
  (Q17), and the reference screenshot does not show whether its orders survive a restart. The
  settings file does not change.
  *Alternative:* save each panel's order in `settings.toml` (for example a `[panels]` table with
  `left_sort = "date-desc"`), loaded at start like the bookmarks (F24). That adds settings
  fields, their parse rules and a save on every change.
- **Q136 - The direction of a newly chosen column.** *Assumption:* ascending for every column,
  so one rule covers all four keys. Date ascending is oldest first, and Size ascending is
  smallest first.
  *Alternative:* Date and Size start descending (newest and largest first), as many file
  managers do, or each column remembers its last direction for the session. The reference's right
  panel is at Date descending, but the screenshot does not show how it got there.
- **Q137 - Ties, and descending.** *Assumption:* entries equal in the chosen column are in name
  order, and descending is the exact reverse of ascending inside each group, ties included. So
  at Size descending two 100-byte files are in reverse name order, and at Ext or Size descending
  the directories, which have no extension and no size, are in reverse name order. Pressing a
  key a second time shows each group exactly upside down.
  *Alternative:* ties are always in ascending name order, whatever the direction. Directories
  would then stay A-Z under Ext and Size in both directions.
- **Q138 - The header mark.** *Assumption:* a small filled triangle painted after the title in
  the title's colour, up for ascending and down for descending, with no cell highlight. The
  reference draws an arrow in front of the title and seems to highlight the cell. In front of
  the title, the title would have to move, or space would have to be reserved for the mark, and
  F19.7 allows neither. A text glyph also depends on the font.
  *Alternative:* the mark in front of the title with its space always reserved (every title
  moves right once, by the mark's width), and/or a tinted header cell for the sorted column.
- **Q139 - The cursor follows its item.** *Assumption:* after a re-sort the cursor stays on the
  same item at its new row, as F1.16's refresh does. A sort changes no folder, and a reset would
  lose the user's place.
  *Alternative:* the cursor goes to row 0.
- **Q140 - With the command line focused.** *Assumption:* Ctrl+F3-Ctrl+F6 sort the active panel,
  and the field keeps its text and its focus, like the other Ctrl panel keys (Ctrl+PageUp,
  Ctrl+\, Ctrl+D, F12.3). The field has no use for them. The path field (F23.2) keeps every key,
  so there they do nothing.
  *Alternative:* the command line keeps them, as it keeps plain F3-F8.
- **Q141 - No header clicks.** *Assumption:* clicking a header still does not sort (Q4). SPEC
  item 28 asks for the shortcuts only.
  *Alternative:* a click on a header acts like its shortcut. That adds a sense on the header
  cells, click routing through `PanelOutput`, and tests.
- **Q142 - What "the panel list's hover highlight" covers.** *Assumption:* every row of both
  panels' file tables, active or not, in local folders, shares and share lists. The drive menu,
  the bookmark popup and the drive combo's list are not the panel list and keep whatever hover
  feedback they have. The scroll bar thumb keeps its hover colour (T48): it is a control's state,
  not a row highlight.
  *Alternative:* also remove hover feedback from those popups' entries and from the scroll bar.

## 21. Open questions - F29 and F30

SPEC items 29 and 30 were written after four questions to the user, which settled three things:
the **whole** row hides, prompt and field together (a); the history **persists** across restarts
(b); and choosing an entry **fills** the command line and does **not** run it (c). These are not
open. Nothing below has been raised with the user. T99-T102 go ahead on these assumptions. Q143 is
a fact found while analysing `reference/` and the code, not a choice (like Q96).

- **Q143 - No artifacts, and Ctrl+Up/Ctrl+Down today.**
  - `reference/` has nothing new and still no `notes.md`. The reference's command line is in no
    screenshot.
  - At commit 5d6963f, Ctrl+Up/Ctrl+Down mean nothing in the panels (`map_key`), in a quick
    search or in the drive menu. In the bookmark popup they move an entry (F24.6). In the focused
    command line and the path field they reach egui's `TextEdit`, which moves the text cursor to
    the start or the end. F30 takes them over in the panels and the command line only.
  - Nothing of F29 or F30 is implemented.
- **Q144 - "Hidden" means gone, and the panels take the space.** The user decided that the whole
  row hides (a), but not what happens to its space. *Assumption:* the row takes no space while
  hidden, and both panels grow down by its height (F29.4). That is the point of hiding it, and it
  is how the operations strip already behaves when hidden (F3.6). It is the second deliberate
  exception to F19.7, after F26's drive buttons (Q123), and it is limited to the bottom edges of
  the table areas and the status lines.
  *Alternatives:*
  - keep the row's space reserved and only leave it blank. Nothing would move, but nothing would
    be decluttered either;
  - collapse it to a thin strip that can be clicked to focus the command line.
- **Q145 - What shows and hides the row.** SPEC: hidden when "empty and unfocused", appears "as
  soon as the user starts typing". *Assumption:*
  - "empty" means no characters at all. A field holding only spaces is not empty;
  - focus also shows it, even with no text. A focused, empty field is visible, so the user sees
    where the typing goes. Typing shows it on the same frame as the first character;
  - while hidden there is nothing to click. Only typing (F12.2) and Ctrl+Up/Ctrl+Down (F30.3)
    reach it;
  - the rule is checked on every frame. Esc, an empty Enter and a successful command hide it at
    once. A click elsewhere hides an empty row from the next frame, because the click is processed
    while the field is drawn.
  *Alternatives:*
  - hide the row as soon as it is empty, even while it has focus. Esc-free deleting would then
    make the field disappear under the user's cursor;
  - treat whitespace-only text as empty;
  - a key (for example Ctrl+L or Ctrl+Enter) that shows and focuses the empty command line
    without opening the history.
- **Q146 - Ctrl+Up/Ctrl+Down from the panels.** SPEC says "in the command line". *Assumption:*
  the keys also work from the panels. They focus and show the command line and open the popup
  in one step, so the user can recall a command without typing a character first. The keys are
  free there (Q143), and otherwise a hidden, empty command line could not reach its own history
  at all. With an empty history the popup still opens, showing `No commands yet.`, so the key
  visibly works.
  *Alternatives:* the keys work only while the command line has focus, and do nothing from the
  panels; or from the panels they do nothing while the history is empty.
- **Q147 - Moving the highlight does not change the field (no shell-style preview).**
  *Assumption:* while the popup is open, Up/Down/Ctrl+Up/Ctrl+Down move the highlight in the
  popup only. The field keeps the text the user typed, which is the filter. Enter or a click
  puts the highlighted entry into the field (F30.7). The reasons:
  - SPEC says "Selecting an entry (Enter or a click) fills the command line". If moving had
    already filled it, selecting would do nothing;
  - SPEC says typing "filters the shown list". If moving rewrote the field, the typed filter would
    be lost, or the field would have to hold two texts at once (the filter and the preview);
  - Esc can then simply close the popup and leave the user's own text, and no stash is needed;
  - it works like the bookmark and drive popups: the highlight moves, Enter acts.
  Recalling the last command is Ctrl+Up, Enter (fill), Enter (run): one key more than in a shell,
  in exchange for the review step the user asked for (c).
  *Alternative:* a shell-style preview (as in fish): each step puts the highlighted entry into
  the field, the text typed before the first step is the filter and is stashed, and stepping
  past the newest entry brings the stash back. Typing then edits the previewed entry and starts
  a new filter from it.
- **Q148 - Order, and what is highlighted first.** *Assumption:* the list is in history order
  with the oldest entry at the top and the newest at the bottom, next to the field. Up (and
  Ctrl+Up) moves up the screen, which is back in time, as in a shell. The popup opens with the
  newest match highlighted, so the first Ctrl+Up shows the last command. The settings file keeps
  the same order (oldest first), so a new command is appended and the oldest is dropped from the
  front, like the bookmarks' "file order is screen order".
  *Alternatives:* newest at the top (then Up would have to mean "newer", or the popup would
  start with the highlight at the top, far from the field); most-recent-first in the file.
- **Q149 - What is recorded, and duplicates.** *Assumption:*
  - every submitted text that is not empty after trimming is recorded, trimmed, whether it is a
    `cd` or a terminal command, and whether it succeeds or fails. A failed command is often the
    one the user wants to fix and retry, and shells record it too. Bare `cd` is recorded as well,
    because the rule is simpler with no exceptions;
  - each text appears once. Submitting a text that is already in the list moves it to the newest
    place. In a list meant for picking, repeated entries waste rows and the 200-entry cap;
  - texts are compared exactly (`cd src` and `CD src` are different entries). Arguments can be
    case-sensitive, so a case-insensitive comparison could merge different commands.
  *Alternatives:*
  - only skip an exact repeat of the newest entry, and keep older duplicates (bash's
    `ignoredups`);
  - keep every submission, duplicates included;
  - record only commands that succeeded (a `cd` that navigated, a terminal that started).
- **Q150 - The size cap.** *Assumption:* at most 200 entries, the oldest dropped first. The whole
  settings file is saved on every command (Q151), so an unbounded list would make each save
  slower and the file harder to read. 200 is more than the 12 visible rows by far, and the
  filter makes a long list usable. A file with more entries (edited by hand) keeps the newest
  200 when it is loaded. There is no setting for the cap.
  *Alternatives:* 100 or 500; no cap; a cap setting in the `General` tab.
- **Q151 - Saving, and save failures.** *Assumption:* the whole settings file is saved
  synchronously after every change, like the bookmarks, so a crash right after a command loses
  nothing. A failed save is silent: the entry stays for the session, and no dialog or message is
  shown. A command is usually submitted with the popup closed, so there is no place for an inline
  error like the bookmarks' (F24.7). An Error dialog after every command, for example while no
  settings location exists (F6.9), would get in the way of every command. F17.7 ignores save
  errors in the same way.
  *Alternatives:* the F6.7 Error dialog on the first failure of a session; save only when the
  app closes.
- **Q152 - The filter.** *Assumption:* the field's whole text, literally, as a case-insensitive
  substring (Unicode lowercase, as F8.4 compares). It is always a substring match, the F8
  match-mode setting (prefix/substring/regex) does not apply, and there is no regex. Spaces are
  kept, so `git l` matches `git log` but not `gitl`. The highlight goes to the newest match after
  every change of the text.
  *Alternatives:* use F8's mode setting here too; split the text into words and match each word
  anywhere (`log git` would then match `git log`); fuzzy matching; keep the highlight on the same
  entry when it still matches.
- **Q153 - Keys while the popup is open.** *Assumption:*
  - Enter with nothing highlighted (no match, or an empty history) does nothing, and the popup
    stays open, as Enter does in an empty bookmark popup (F24.3). Esc and then Enter submits the
    typed text;
  - the keys that act on the panels from a focused command line (Tab, Ctrl+PageUp, Ctrl+PageDown,
    Ctrl+\, Ctrl+, , Ctrl+D, Ctrl+F3-Ctrl+F6, Alt+F1, Alt+F2) do nothing while the popup is open.
    The popup is a short-lived search mode, and the bookmark popup also ignores every other key
    (F24.3);
  - Home/End stay with the field (its text cursor), because the field is still being edited.
    PageUp/PageDown do nothing.
  *Alternatives:* Enter with no match closes the popup and submits the typed text; Tab closes the
  popup and switches panels; PageUp/PageDown move the highlight by a page; Home/End go to the
  oldest/newest entry.
- **Q154 - Place and size of the popup.** *Assumption:* directly above the field, exactly as wide
  as the field (at least half of the window, Q57), so the prompt stays visible. At most 12 rows
  are visible, so the popup covers only the bottom part of the panels.
  *Alternatives:* as wide as the whole command-line row (starting above the prompt); as tall as
  the room allows, like the bookmark popup; centred in the window.
- **Q155 - Privacy and managing entries.** Every submitted command is saved in plain text in
  `settings.toml`, including any password typed as part of a command (for example in a `net use`
  command). *Assumption:* accepted, with no exclusions and no way to remove entries in the app.
  The user can edit or delete the `[command_history]` table in the settings file. This keeps the
  feature as small as SPEC asks.
  *Alternatives:*
  - commands that start with a space are not recorded (bash's `ignorespace`);
  - Shift+Delete in the popup removes the highlighted entry;
  - a `Clear history` button in the Settings window's `General` tab;
  - a setting that turns the saving off (the history is then kept for the session only).

## 22. Open questions - F31, F32 and F33

SPEC items 31-33 were locked in by the user together with items 29 and 30. The four questions
the user answered before that batch were all about items 29 and 30, so nothing about items 31-33
has been raised with the user. T108-T111 go ahead on these assumptions. Q156 is a fact found
while analysing `reference/` and the code, not a choice.

- **Q156 - No artifacts, and what exists today.** `reference/` has nothing new and still no
  `notes.md`. Its only label is the `[Data]` in f1's drive bar. At commit 8ff826a there is no
  volume-label code; Tab already moves the focus in five of the eight rows of 2.31's table (the
  Error dialog's single OK included) and is blocked on purpose in the other three (Delete and
  both Close dialogs); Enter always means the default button; and nothing saves or restores the
  main window (2.31).
- **Q157 - How a label is shown.** *Assumption:* `C: Data`: the letter label the menu already
  uses, one space, then the label, in the entry's one colour. The letter stays first, so the
  entries line up on the letters that F20.3's letter keys choose, and the text reads as "the
  label next to the drive letter" of SPEC item 31. The label is trimmed and cleaned of control
  characters, and an empty label shows `C:` alone.
  *Alternatives:*
  - Explorer's form, `Data (C:)`;
  - the reference drive bar's brackets, `C: [Data]`;
  - the label in `muted_text`, as a second part of the entry;
  - Explorer's display name for every drive (`Local Disk (C:)` for a drive with no label), from
    `SHGetFileInfoW` with `SHGFI_DISPLAYNAME`. That is not the volume label SPEC names.
- **Q158 - When labels are read.** *Assumption:* on a background thread per drive, every time the
  menu opens or moves to the other panel, showing the last answer from this run until the new one
  arrives. Reading on the UI thread could freeze the app on an unreachable network drive or a
  spinning-up disc, the same class of problem F26.4 solved for icons. Reading on every opening
  keeps a renamed volume or a swapped USB stick correct, and is cheap. On a first opening the
  entries can show `C:` for a moment and then gain their labels (the menu may widen once).
  *Alternatives:*
  - read each label once per run, like F26's icons (Q126), and accept stale labels after a
    rename or a swap;
  - read all labels synchronously when the menu opens, and accept the freeze risk;
  - read labels at startup for every drive, before the menu is ever opened.
- **Q159 - Network and other special drives.** *Assumption:* the label is whatever
  `GetVolumeInformationW` reports for the drive root. For a mapped network drive that is the
  remote volume's label, often empty or the server disk's own name, not the share name Explorer
  shows (`share (\\server)`). `subst` drives report their underlying volume's label. A drive that
  is not ready, or that fails, has no label.
  *Alternative:* for a mapped network drive, show its UNC path or share name instead (needs
  `WNetGetConnectionW`).
- **Q160 - Which dialogs, and which already "have this today".** *Assumption:* "the few dialogs
  that have this today" are the dialogs where nothing stops egui's own Tab traversal: Connect to
  server (specified and tested in F23.5), Create directory, Copy and Move, plus the Settings
  window. "Every dialog that has buttons" adds the Error, Delete and both Close dialogs; Delete
  and Close only need their deliberate Tab block removed. The mechanism stays egui's own
  traversal, which is already generic; what is new and shared is the button registry that Enter
  uses (Q161). The Queue window is not a dialog and already works with Tab. The drive menu, the
  bookmark and history popups and the operations strip's conflict prompt are not dialogs and
  are not changed.
  *Alternatives:* also make the conflict prompt's buttons reachable with Tab (Tab would then have
  to stop switching panels while a prompt is shown); write our own Tab handling instead of
  egui's.
- **Q161 - Enter follows the focus.** SPEC asks only for Tab. *Assumption:* once Tab can reach
  `No` or `Cancel`, Enter must press the focused button. Otherwise Tab to `No` and Enter in the
  Delete dialog would still delete, which is exactly why that dialog blocked Tab, and Tab to
  `Cancel` and Enter in Create directory would create the directory, as it does today (2.31).
  This is the convention of Windows dialogs. Enter in a text field, on the checkbox or with
  nothing focused still means the default button, as F2, F3, F5, F6.4 and F17.5 say, and every
  dialog opens with its default button (or its field) focused, so Enter alone behaves as before.
  The Settings window gets the same rule for OK and Cancel. **Settled by the user**: yes, Enter
  should follow the focus, so Tab stays safe in the Delete and Close dialogs.
  *Alternatives:*
  - keep Enter on the default button and keep Tab blocked in Delete and Close (does not meet
    SPEC item 32);
  - allow Tab everywhere and keep Enter on the default button (Tab to `No`, Enter deletes);
  - in the Settings window, leave Enter as OK even on a focused Cancel.
- **Q162 - Details of the traversal.** *Assumption:* the order is the build order, which is the
  on-screen order (top to bottom, then left to right); Shift+Tab goes backwards; both wrap; a
  disabled OK is skipped; the Error dialog's single OK is not focused when it opens (as today),
  so the first Tab focuses it. A consequence of using egui's traversal: the arrow keys can also
  move the focus between buttons in the Delete and Close dialogs, as they already can in the
  other dialogs, and Up/Down in a one-line field can move to the control above or below.
  *Alternatives:* consume the arrow keys while a dialog is open, so only Tab moves the focus;
  focus OK when the Error dialog opens.
- **Q163 - What is saved for a maximized or minimized window.** *Assumption:* the standard
  pattern: the normal (restored) placement plus a separate maximized flag. A window closed
  maximized saves the normal placement it had before it was maximized, so Restore at the next
  start gives a sensible window, not one the size of the screen. A window closed minimized saves
  its state from before it was minimized. The position is stored in physical pixels and the size
  in logical pixels, with the monitor's DPI, so each can be converted exactly whatever the
  monitor's scale.
  *Alternatives:* save the current outer rectangle even when maximized (eframe's own
  persistence does this); save everything in egui points.
- **Q164 - A saved place that is no longer on any monitor.** *Assumption:* the position is used
  only if the window's title-bar strip touches a connected monitor, so the user can always reach
  the window to move it. Otherwise, with the saved maximized state still applying: when a
  fallback monitor's work area is known (T116), the window is placed at that work area's own
  top-left, with the saved size clamped to fit the work area (minus the title bar) so its bottom
  edge stays reachable too; only when no work area is known at all does Windows place it as on a
  first start, with the saved size unclamped. There is no per-monitor identity: a position on a
  monitor that is still connected restores there, whatever changed elsewhere.
  *Alternatives:* move the window onto the nearest monitor, keeping its position as far as
  possible (eframe's own clamping); require the whole window to be on one monitor; remember a
  monitor id and its rectangle.
- **Q165 - Monitors with different scales.** *Assumption:* the position given at creation is
  converted with the scale of the monitor Windows creates the window on, which is not known in
  advance. When that scale is the saved monitor's (every same-scale setup), the window opens in
  place. Otherwise the first frame moves it exactly, and re-maximizes it on the right monitor if
  needed, so one jump can be visible on mixed-scale setups.
  *Alternatives:* create the window hidden and show it only after the move (eframe shows it after
  its first frame, so this needs more control than eframe gives); use the Win32
  `GetWindowPlacement`/`SetWindowPlacement` pair with the window handle (needs the window handle
  through `raw-window-handle`, a new crate, and its own care with scale changes).
- **Q166 - When it is saved, and what may overwrite.** *Assumption:* only when the app exits
  (SPEC: "when the app closes"), only if a value changed, silently on failure. As with the
  bookmarks and the history, a settings file that was invalid at startup (F6.6 then said it
  would be overwritten) is overwritten with the current settings if the window was moved. There
  is no setting to turn this off.
  *Alternatives:* save every few seconds while the app runs; never write when the file was
  invalid at startup; a `Remember window position` checkbox on the `General` tab.
- **Q167 - Other windows and platforms.** *Assumption:* only the main window. The Settings and
  Queue windows still open at their fixed default size wherever Windows puts them (Q42, Q46
  stand). Windows only in this pass, like F25 and F26: on macOS and Linux nothing is installed,
  so nothing is saved or restored (Wayland does not report window positions at all).
  *Alternatives:* remember the Settings and Queue windows too; do the size part on every OS now.
