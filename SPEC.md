# Project spec

## Goal
Rust re-implementation of Total Commander, but only with basic functionality.

## Reference application (no source available)
<!-- We only have the compiled Windows app, not its source. This is a clean-room reimplementation:
     agents work from YOUR description and captured artifacts, never from decompiling or copying
     the app's code or assets. Recreate behavior, not the binary. -->
- **Name / version:** Total Commander
- **Where it comes from:** https://www.ghisler.com/
- **Artifacts folder:** `reference/` - put here, per feature:
  - Screenshots of the relevant screens/dialogs (name them e.g. `reference/f1-main-window.png`)
  - Sample input files it reads and sample output files it produces, if any
  - Exported settings/config files, if any
  - `reference/notes.md` - your own written walkthrough: what you click, in what order, what
    happens, what edge cases/error messages you've seen. This is the most important artifact -
    screenshots show *what*, notes explain *why/when*.

## Features to implement
<!-- Be specific. For each feature, describe the observable behavior (inputs -> outputs, UI flow),
     not implementation - we don't know the implementation. Point to the screenshot(s)/notes that
     document it. -->
1. list directories/files, user should be able to use arrows to go up and down on active dir/file. I should be able to press tab to switch left/right side panel
2. user should be able to create directory in the active folder. The should be confirmation dialog.
3. user should be able to copy selected files/directories to the active folder on the other side. The should be confirmation dialog.
4. user should be able to move selected files/directories to the active folder on the other side. The should be confirmation dialog.
5. user should be able to delete selected files/directories. The should be confirmation dialog.
6. add settings menu, in the later features I will tell if a thing is part of the settings
7. user should be able to (de)select files when holding shift and up/down arrow or page up/down same as the original app
8. user should be able to press alt and type and the cursor/selection box should go to a file/directory which has the text, in the settings choose an option, if it's a regex search, if it's substring or prefix
9. add themes, fully customizable in settings
10. Settings should become a new window, not an inner window, it should not be a modal window, so user can still interact with the app while having the settings window open
11. ctrl+page up should go to the parent directory
12. use should be able to type "cd <path>" command to change the directory of the active panel
13. switching the theme should change it at once, currently the app changes the colors one by one which is seen by the user and it looks unprofessional
14. settings should have tabs, the settings should be group, e.g. theme is one of the tabs, I will leave the splitting up to you
15. copying should be single line, the queue size should be single number in that line as well. Now it's add a line for each queued item with 30 items I don't see anything anymore
16. when user clicks on the queue, there should be a new window (again non-modal) where the user can see the details of the queue
17. when closing application with running task, always ask the user, when no running task ask the user and add a possibility not to ask again (only applies when no tasks is running)
18. currently drive is combobox, user should be able to change it in the settings to have buttons instead of combobox. single button for each drive
19. refresh the look, as approved from the visual-direction mockups: the built-in Light theme gets the "Soft Light" colours and the built-in Dark theme gets the "Refined Dark" colours (System still picks whichever of these two matches the OS), and there is a third built-in theme, "Warm Paper", selectable the same way as Light and Dark. Round the corners of panels, dialogs, buttons and the other controls across the whole app with a moderate radius that is the same in every theme. Keep every existing spacing, padding and gap exactly as it is now - only the corners get rounded, the layout must not become more spacious.
20. Alt+F1 and Alt+F2 open the drive selector for the left and right panel respectively, same as the original app (works whether drives are shown as a combobox or as buttons, F18).
21. typing any command in the command line and pressing Enter runs it in the default terminal (the system's default terminal by default; the terminal program can be changed in settings). The `cd <path>` command (F12) keeps working as it does now and is not sent to the terminal.
22. F3 views and F4 edits the file under the cursor (or the selected file) by opening it in the default application for its file type (the Windows file association by default). The viewer and editor programs can be changed in settings.
23. Samba (SMB) network shares can be opened by typing a UNC path such as `\\server\share\folder` in a panel's path (or with `cd` in the command line), on Windows, macOS and Linux. Once open, a share is handled like a local folder (listing, copy, move, delete, view and edit). If the share refuses access, the app asks for a username and password for that server; the credentials are used for the session only and are not saved. Typing just `\\server` (a known server, no share name) lists that server's available shares, shown like folders, so the user can pick one. Browsing the network to discover what servers exist is not part of this item - only listing the shares of a server the user already named.
24. Ctrl+D opens a bookmark popup for the active panel, similar to the Alt+F1/F2 drive menu. It lists saved paths (local or network/UNC) and lets the user jump to one (Enter or a click), add the active panel's current path, remove an entry, and reorder the list - all from inside the popup itself, with no separate settings tab needed. Bookmarks are saved and persist across restarts.
25. Files and folders in the panel listing show an icon in the Name column, using the OS's own icons (matching the system's real file-type associations, e.g. a folder icon, the app icon registered for `.mp4`, etc.), on Windows for this pass. The design should leave room for a later settings option to choose a different icon source (e.g. a bundled icon set) instead of today's OS-native icons, but that choice does not need to be built now.
26. Drives also show their OS icon (e.g. a hard disk icon, a removable/USB icon, a CD/DVD icon, a network-drive icon - whatever Windows itself gives that drive), both in the drive combo box and in drive-buttons mode (item 18), on Windows for this pass.
27. Remove the panel list's mouse-hover row highlight entirely - no tint or background change on a row just because the mouse is over it. The keyboard-cursor row's own highlight (and marked rows, and the selected/active states elsewhere) are unaffected.
28. Let the user sort the panel listing by column: Ctrl+F3 sorts by Name, Ctrl+F4 by Extension, Ctrl+F5 by Date, and Ctrl+F6 by Size, matching the original app's own shortcuts. Pressing the shortcut for the column already being sorted by reverses the sort direction instead of re-sorting the same way. Directories are sorted by the same chosen column as files (e.g. by their own date when sorting by Date), but directories as a group always come before files, regardless of sort column or direction - `[..]` always stays first of all.
29. The command-line row (its path prompt and the input field together) is hidden whenever it is empty and unfocused, and appears as soon as the user starts typing a character into it.
30. Ctrl+Up and Ctrl+Down in the command line step through its history of previously entered commands (both `cd` and terminal-run ones). Pressing either also opens a popup listing the history, similar to the Ctrl+D bookmark popup, that the user can keep navigating with Ctrl+Up/Down or the arrow keys; typing while it is open filters the shown list by substring match anywhere in each entry's text, not just a prefix match. Selecting an entry (Enter or a click) fills the command line with it for the user to review or edit, rather than running it immediately. The history is saved and persists across restarts, like the bookmarks.
31. When a drive has a volume label, show it next to the drive letter in the Alt+F1/F2 drive menu (not in the drive combo box or drive buttons, which stay as they are).
32. In every dialog that has buttons, pressing Tab switches keyboard focus between those buttons (and any other focusable controls already in the dialog), the same way it already does in the few dialogs that have this today.
33. The main window's position, size and maximized state are saved when the app closes and restored the next time it opens - including which monitor it was on, for a multi-monitor setup.
34. Pressing Ctrl+Shift+Enter copies the full path of the file or directory currently under the cursor in the active panel to the clipboard.
35. Pressing Ctrl+Left or Ctrl+Right copies one panel's path into the other: Ctrl+Left sets the left panel's path to match the right panel's current path, and Ctrl+Right sets the right panel's path to match the left panel's current path. Exception: if the panel the path is being copied *from* is also the active panel, and its cursor is on a directory (including `..`, the parent entry), the path of that highlighted directory is used instead of the source panel's own current path - so, for example, pressing Ctrl+Right while the active (left) panel's cursor sits on a subfolder sends the right panel into that subfolder, not just into the left panel's current folder.
36. An internal file viewer, built into the app (not a separate program), opens when F3 views the cursor's file - replacing the external-program behavior in item 22 as the default. Item 22's `Viewer` setting still works exactly as before for anyone who sets it to an external program's path; only the unset/default case now opens the internal viewer instead of the file's Windows association. Any number of viewer windows can be open at once, each independent of the main window and of each other (closing one affects nothing else), each showing one file. Each viewer window:
    - opens in **Text mode** by default, decoding the file as UTF-8 and displaying Unicode text correctly (CJK, Hebrew/Arabic, emoji, combining marks, etc.); bytes that are not valid UTF-8 are still shown rather than erroring, using a reasonable fallback encoding/placeholder for the invalid parts.
    - has a key to toggle to **Hex mode** and back (same window, same open file) - a classic offset / hex-bytes / ASCII-column layout.
    - is read-only in both modes (viewing only, no editing/saving) - F4/Edit is unchanged and still opens the external editor.
    - reads the file in chunks from disk rather than loading it entirely into memory, so very large files (hundreds of MB to multiple GB) open and scroll smoothly in either mode.
37. A file-compare feature, invoked on the file currently under the cursor in the left panel and the file currently under the cursor in the right panel (a keyboard shortcut; pick one that does not collide with an existing binding). It opens a new window - its own window type, not the single-file viewer from item 36, but reusing that viewer's Text/Hex mode toggle and chunked-from-disk reading approach where it fits, so large files compare smoothly too. The two files are shown side by side in two panes with synced scrolling, with the differing regions highlighted. Defaults to comparing as text; a key toggles to Hex mode (byte-level comparison) and back, same as item 36's viewer. The diff must minimize the number of changed characters/bytes rather than just comparing character-by-character left to right - e.g. comparing `"abbb"` against `"bbb"` must show the leading `a` as an insertion, not as a substitution of the first character plus a deletion at the end.

38. Pressing Enter on the file under the cursor (when the command line is not focused) opens it: if the file is a program, it runs; otherwise it opens in its default application (its Windows file association), the same as double-clicking the file in Explorer. Enter already opens directories (item 1) and this does not change. Double-click on a file does the same thing, matching double-click's existing "acts like Enter" behavior for directories.

39. SFTP, FTPS, and SCP servers can be opened by typing a URL such as `sftp://user@host/path`,
    `ftps://user@host/path`, or `scp://user@host/path` in a panel's path (or with `cd` in the
    command line), on Windows, macOS and Linux - the same entry point item 23 uses for
    `\\server\share`. Once open, the remote path is handled like a local folder to the extent
    each protocol supports (listing, copy, move, delete, view and edit for SFTP/SCP; FTPS the
    same, modulo whatever its server actually implements). If the server asks for a password and
    none was in the URL, the app asks for a username and password for that session, used for the
    session only and not saved by default - matching item 23's own credential behavior - unless
    the user explicitly saves the full URL as a bookmark (item 24), in which case saving the
    password too is a separate, explicit choice the bookmark popup offers, never automatic. The
    first time an SFTP or SCP server's host key is seen, the app shows its fingerprint and asks
    the user to confirm before trusting it (and warns loudly, rather than silently continuing, if
    a previously-trusted host's key ever changes); FTPS validates the server's TLS certificate the
    same way a browser would, with no silent override for an invalid one. Plain, unencrypted FTP
    remains out of scope. Typing just the server with no path (`sftp://host`) opens its
    starting/home directory, the closest equivalent to item 23's bare-server share listing for a
    protocol with no concept of multiple shares.

40. When F3 (item 36's internal viewer) is asked to view a file type the internal viewer cannot
    show at all (anything other than plain text/binary-as-hex - e.g. an image, video, or PDF),
    and an "embed external viewers" setting is turned on (off by default), the viewer window
    launches that file type's default external application (the same one item 22's Windows file
    association would open) and tries to show its window embedded inside the viewer window's own
    content area, in place of today's Text/Hex panes, rather than as a separate floating window.
    This is best-effort: whenever embedding isn't possible (the app can't be found and reparented
    in time, refuses it, or is a kind of app that can't be embedded this way, e.g. a modern
    Windows Store app) the external app still opens, just as its own normal separate window,
    exactly like item 22's existing default-application behavior - the viewer window itself then
    shows a short message that it couldn't embed it rather than sitting blank. When the setting is
    off (the default), or for a file type the setting doesn't apply to, F3 behaves exactly as it
    does today.

41. The file compare from item 37 uses the current selection when there is one, instead of
    always using the two panels' cursor files. If exactly two files are marked (selected),
    compare those two. If more than two are marked, compare just the first two (the exact
    selection order, and which panel's marks count, are defined in docs/DESIGN.md, F43). If none
    are marked, behave exactly as item 37 does today (the file under the left panel's cursor
    against the file under the right panel's cursor); exactly one marked file behaves the same
    as none.

42. Pressing F1 (no modifiers) opens a read-only view listing the app's current keyboard
    shortcuts and what each one does, grouped by where it applies (the panels, the command line,
    the popups, dialogs, the viewer, the compare window, ...), so the user can look up what any
    key does. It is closed with Esc, like the app's other windows and dialogs. The list must
    reflect the real key bindings and must not silently drift out of date when keys are added or
    changed later.

## Differences from the reference
The columns in the UI should show name/extension/size/date (in full, which in the original is not), no attributes. The column should fill the whole length of the panel and if there is a scrollbar the column size should shift. The columns should be fixed in size only name should be flexible.
The copy should use always show progress in the app itself but in a non blocking way.

## Out of scope
No plugins support, no plain unencrypted FTP. Local drives, Samba (SMB) shares (item 23), and
SFTP/FTPS/SCP (item 39) only.

## Fidelity
The UI can be more up-to-date, but still have the same functionality as described and expected in this type of software.
