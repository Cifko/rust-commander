# UX Review (Sweep)

Scope: the app as it stands after T1-T43 (all of F1-F18 implemented, reviewed and tested).
This is a usability sweep of the running app, not a re-check of SPEC.md/DESIGN.md acceptance
criteria (the reviewer and tester already cover those). Findings below come from actually
building `cargo build` and driving `target\debug\commander.exe` on Windows: PowerShell (Win32
API) sent real clicks and keystrokes to the live window, and screenshots were captured and read
back for each one. Covered: the main dual-panel window at default and maximized size, marking
(Insert/Space/Shift+arrows), quick search (match and no-match), MkDir dialog, Copy dialog and a
real file conflict (caught mid-job, resolved via both the strip and the Queue window), Delete
confirmation, the Settings window (General/Panels/Theme tabs, theme combo, New theme, live
preview, Cancel), the Queue window (running/queued/last-finished/empty states), drive buttons
(F18), the close confirmation dialog, and an OS-level error surfaced through the MkDir dialog.
All screenshots were of the app's own window (verified by window handle/title, not the reference
Total Commander window, which was incidentally also open on the test machine).

Not covered / not verified: narrow-window behavior below the default size beyond the command
line check in Finding 1, many-drives wrapping (F18.4, only one local drive was available to
test), cross-volume move (F4.4), and NTFS/permission edge cases (out of scope).

## Findings, most to least severe

### 1. Path headers and the command-line prompt can show identical, meaningless truncated text for genuinely different folders (High)

**What's wrong:** Both panels' path headers, and the `cd`-prompt in the command line, truncate
a long path by simply cutting off everything past a fixed point and appending `...`. For paths
longer than roughly 45 characters (common on Windows: anything under `AppData`, `OneDrive`,
a nested project, etc.), this cuts from the *end* of the string, i.e. it keeps the drive and the
first few folders and throws away the part that actually says where you are.

Reproduced: with the left panel in `...\scratchpad\testdir\src` and the right panel in
`...\scratchpad\testdir\dst`, both headers rendered as the exact same string,
`C:\Users\cifko\AppData\Local\Temp\claude\d-...`, with no way to tell the two panels apart by
their headers. The command-line prompt for the same path dropped its own trailing `>` for the
same reason, so the field boundary between "prompt" and "type here" became invisible (confirmed
by clicking blind at the field and successfully typing `cd src` into it - the field works, but
nothing on screen shows where it is or that it ends in `>`).

**Why it matters:** F1.9's whole purpose for the header is telling the user which folder each
panel shows and which panel is active; with deep/typical Windows paths it silently stops doing
that job. A user working two levels into a project under `AppData`/`OneDrive` cannot tell the
two panels apart without clicking into each one.

**Proposed fix:** Elide from the front (or middle) instead of the end, so the headers and the
`cd` prompt always keep the last path component (and the trailing `>`) visible, e.g.
`...\new-project\testdir\src` instead of `C:\Users\cifko\AppData\Local\Temp\claude\d-...`. This
is the same convention Windows Explorer's own address bar and `PathCompactPath` use.

- [x] T44 (F1): Change path-header and command-line-prompt truncation to elide from the front
  (keep the trailing path component and, for the command line, the closing `>` always visible)
  instead of cutting the string's tail. Applies to both panel headers (F1.9) and the `cd` prompt
  (F12.1). *(Done - `src/format.rs`'s `elide_path_front`/`cd_prompt`, `panel_view.rs`'s
  `path_header`, `command_line.rs`'s `show`. Checkbox was simply never ticked here.)*

### 2. The conflict prompt in the operations strip can hide which file it's asking about (High)

**What's wrong:** F15.2's conflict line, `"<dest path>" already exists`, truncates the same way
as Finding 1: from the end. Reproduced with a copy job that hit a real conflict - the strip
showed `"C:\Users\cifko\AppData\Local\Temp\claude\d--Code-Claude-n...` with the five response
buttons (Overwrite/Skip/Overwrite all/Skip all/Cancel job) right after it. The actual file name
the prompt is about (`file2.txt`) never appeared; only the common path prefix did. The Queue
window shows the same message in full (it wraps instead of truncating), so the information
exists, just not where the user is being asked to act.

**Why it matters:** This is the one place in the app where truncation can cause a wrong
decision, not just a readability annoyance: with several conflicts in a row (very plausible when
copying many files into a folder that already has some of them), every prompt looks identical
and the user has no way to confirm which file "Overwrite" or "Skip" applies to without opening
the Queue window every time.

**Proposed fix:** Same front/middle-elision fix as Finding 1, so the message keeps the file name
at the end, e.g. `..."\dst\file2.txt" already exists`. Since the full text is already shown
correctly in the Queue window, this only needs to change the strip's single-line truncation
point.

- [x] T45 (F15): Change the operations-strip conflict message (and the `Copy/Move finished`
  error-summary line, which truncates the same way) to elide long destination paths from the
  front so the file name stays visible, instead of truncating from the end. *(Done -
  `src/format.rs`'s `conflict_message`. Checkbox was simply never ticked here.)*

### 3. Settings > Theme wastes most of the window and scrolls content that would otherwise fit, and OK/Cancel scroll away with it (Medium-High)

**What's wrong:** At the Settings window's own default size (~560x640, F10.1), the Theme tab's
role-colour list is confined to a scroll region only tall enough for about 12 of the 14 roles,
even though roughly 400px of visibly empty window remains below the OK/Cancel buttons. Scrolling
the list also scrolls the OK/Cancel buttons and the error line along with it (confirmed by
screenshot: after scrolling down, OK/Cancel reappeared directly under the last role row, not
pinned at a fixed position). Per `docs/DESIGN.md` F14.1, "the error line and the buttons are
outside the scrolling area and are the same on every tab" - that is not what happens.

**Why it matters:** The user has to scroll to reach Border and Error text (the last two of 14
roles) and to find OK/Cancel, on a window that is clearly tall enough to show everything at once
with no scrolling at all. It is also inconsistent with F14.1's own stated contract, and would
surprise a user who scrolls down looking for OK and finds it has moved.

**Proposed fix:** Size the Theme tab's scroll area from the window's actual available content
height (window height minus tab row, error line and button row) instead of a smaller fixed/
clipped height, and move OK/Cancel/the error line outside the `egui::ScrollArea` so they stay
pinned at the bottom of the window on every tab, as F14.1 already specifies.

- [x] T46 (F14): Fix the Settings window's tab content so the scroll area uses the window's
  actual free height (stop clipping it to a smaller region than is available) and so OK/Cancel
  and the error line stay outside the scroll area and pinned at the bottom, per F14.1. *(Done.
  Checkbox was simply never ticked here.)*

### 4. The active drive button's label is nearly invisible (High)

**What's wrong:** In drive-buttons mode (F18), the button for the panel's current drive is drawn
with the `accent` fill as specified, but its letter/colon label renders in a dark teal colour
that has very low contrast against that fill. At normal screen size the label is effectively
blank - a solid blue square with no visible text; it is only readable at 8x zoom. Every
*non*-selected drive button's label (`D:`, `E:`, ...) is perfectly legible in the normal text
colour against the plain background.

**Why it matters:** F18.2 draws the current drive "selected" specifically so the user can see
which drive each panel is on; with the label unreadable, a user with more than one local drive
can see that *some* button is selected but not which letter it is without deselecting it first
(not possible) or zooming in. This machine only exposed `C:` for testing, but the bug is in the
selected-button style itself, not the specific letter.

**Proposed fix:** Give the selected drive button's text a colour that contrasts with `accent`
(for example the same light colour used for `cursor_text`/button text elsewhere on an accent
fill), rather than reusing the normal unselected-button text colour on top of the accent
background.

- [x] T47 (F18): Fix the selected/current drive button's label contrast in drive-buttons mode so
  the letter is legible against the `accent` fill. *(Done. Checkbox was simply never ticked
  here.)*

### 5. The panel list's vertical scrollbar is very hard to see (Medium)

**What's wrong:** With more rows than fit in a panel (reproduced with 47 files in one folder),
the layout correctly reserves space and shifts the Ext/Size/Date columns left (F1.7), but the
scrollbar drawn in that reserved space is a flat, uniform light-grey band - there is no visibly
distinct thumb showing scroll position or proportion, even at 8x zoom. `docs/DESIGN.md` F9.10
calls for "the solid scrollbar (F1.7)" as a deliberate style choice, but "solid" here seems to
have produced a scrollbar that is barely distinguishable from the panel background rather than
one that reads clearly as solid/opaque.

**Why it matters:** Keyboard navigation (Page Down/End, F1.8) still reaches every row, so this is
not a functional blocker, but a mouse user has no visual cue that the list is scrollable, no
sense of how far through the list they are, and nothing to reliably grab and drag.

**Proposed fix:** Give the scrollbar thumb a clearly different fill or a border from its track
(for example `border` or a darker tint of `widget_background` for the thumb against
`list_background` for the track), sized proportionally to the visible/total row ratio.

- [x] T48 (F1): Increase the contrast between the panel list's scrollbar thumb and its track so
  scroll position and the fact that the list is scrollable are visible at a glance. *(Done.
  Checkbox was simply never ticked here.)*

### 6. The mouse-hover row outranks the keyboard-cursor row in all three F19 themes (Low-Medium)

**What's wrong:** Found during T49's (F19) UX review. The panel list's hover tint is
`widget_background` blended 15% toward `text`; against each theme's `list_background` that now
measures 1.64:1 (Light), 1.74:1 (Dark) and 1.69:1 (Warm Paper) - all higher than the keyboard
cursor row's own contrast (1.14:1, 1.23:1, 1.14:1). In the pre-F19 Dark theme it was the other way
round (cursor 2.09:1 vs hover 1.91:1). Reproduced: after a mouse click elsewhere in the panel, the
row under the pointer reads as more "selected" than the row keyboard commands (Enter, F5, Delete,
...) actually act on.

**Why it matters:** A user glancing at the panel to see which file a keyboard action will hit can
be misled by whichever row the mouse happens to be sitting over.

**Proposed fix:** Reduce the hover tint's blend (e.g. `list_background` blended ~5% toward `text`
instead of `widget_background` blended 15%), applied where `panel_view.rs` restores the row
widgets (around the row-hover handling), so the cursor row reads as more prominent than hover in
every built-in theme. Not blocking F19.

- [ ] T52 (F1/F19): Reduce the panel list's mouse-hover row tint so it no longer outranks the
  keyboard-cursor row's contrast in any built-in theme.

**Superseded (eleventh pass, SPEC item 27):** F27 removes the panel rows' hover tint entirely
(`docs/DESIGN.md` F27, task T95), so there is no tint left to reduce and the cursor row is the
only highlighted row. T52 is retired: do not implement it. Its ID stays unused.

### 7. In Warm Paper, the text-field focus border and caret use egui's default teal-navy, clashing with the violet palette (Low)

**What's wrong:** Found during T49's (F19) UX review. Focused text fields' border/caret color is
not one of the 14 theme roles - it's `selection.stroke`, left at egui's built-in default
(`src/ui/palette.rs:170`, per Q59's original resolution) rather than drawn from the active
palette. In Light and Dark this blends in reasonably; in Warm Paper's warmer, violet-accented
palette it visibly clashes. Contrast against the field background is fine (6.7:1) - this is a
cohesion issue, not a legibility one.

**Why it matters:** Minor polish only; doesn't block F19, and may already be addressed as a side
effect of however Finding 1 (selected-text contrast, filed directly against T49) gets fixed, since
both read from `selection.stroke`.

- [x] T53 (F19): Once Finding 1's selection-color fix lands, confirm (or otherwise separately fix)
  that Warm Paper's text-field focus border/caret uses a theme-derived color instead of egui's
  default teal-navy. *(Confirmed done, as a side effect of T54's `set_text_field_selection` -
  checked against the actual code during the T53-T117 backlog pass rather than assumed.)*

### 8. The progress-bar percentage text is unreadable over the `accent` fill in Dark and Warm Paper (Low-Medium)

**What's wrong:** Found during the T49+T54 re-review. `ProgressBar::show_percentage()`'s digits
use egui's base `selection.stroke` colour (by design: 5.7 explicitly keeps this untouched so T54's
scoped fix doesn't reach it). Once the bar fills past the label (roughly 10% onward), those digits
sit on the theme's `accent` fill. Measured: Dark 1.31:1 (`#C0DEFF` on `#37D6C4`), Warm Paper 1.17:1
(`#00537D` on `#6D28D9` - the exact pair Q59 rejected elsewhere), Light 1.91:1 (slightly better
than before T49, but still poor).

**Why it matters:** The ops strip and the Queue window both show this during any running copy/move
job. It's the same legibility problem Q59/T54 just fixed elsewhere, just not fixed here because
`ProgressBar` isn't a text field or a combo list. Not blocking F19: the same progress is also shown
as "N / M files" next to the bar, and the fill length itself shows progress, so no information is
actually lost - this is readability polish, not a functional or information-loss bug.

**Proposed fix:** Needs a designer decision between two options: (a) a lighter bar fill (e.g.
`accent` blended toward `widget_background`) so the existing `text` colour reads on both the fill
and the track, or (b) drop `show_percentage()` and paint the percentage text ourselves with a
theme-derived colour - which would need a check that F19.7's layout invariant still holds.

- [x] T55 (F19): Make the progress-bar percentage text legible over the `accent` fill in every
  built-in theme. *(Done - accent blended 60% toward widget_background, see DESIGN.md T55.)*

### 9. Enter can race the last keystroke in an open dialog's text field, silently dropping it (Medium)

**What's wrong:** Found by the tester while investigating a UX-review report during T49/T54's
testing pass. `CommanderApp::frame` (`src/ui/mod.rs`) runs `handle_keyboard` before `dialogs::show`
in the same frame. When a `Dialog::Transfer`/MkDir text field is open, `handle_keyboard`'s Enter
branch calls `AppState::confirm_dialog()` synchronously, which reads the dialog's `text: String`
field *as it stands before this frame's `TextEdit` runs* - the `TextEdit::show` call that actually
applies this frame's pending `Event::Text` keystrokes into that field happens later in the same
frame, inside `dialogs::show`. If a character keystroke and the Enter keypress arrive in the same
`RawInput` batch (plausible when typing fast, or via any automation/paste that outruns a frame),
`confirm_dialog()` submits the job using the pre-frame value of `text` and immediately closes the
dialog - by the time `dialogs::show` would apply the last keystroke, there is no dialog left to
apply it to. The character is not delayed, it is permanently lost. Reproduced with a real,
non-headless `CommanderApp::frame`-driven test (see below): typing a destination path and pressing
Enter with the final character in the same input batch submits the job missing that last
character (e.g. `...\renamed_file.bin` submitted as `...\renamed_file.bi`).

**Why it matters:** This can silently corrupt a user-typed destination path, directory name, or
any other dialog text input, with no error shown - the job just runs against the truncated path.
It is unrelated to T49/T54 (the same event-ordering bug exists independently of this feature) and
was not introduced by them.

**Proposed fix:** Reorder `CommanderApp::frame` so the open dialog's own `TextEdit` processes this
frame's events before `handle_keyboard`'s Enter check reads `text` - or defer the Enter-triggered
`confirm_dialog()` call until after `dialogs::show` has run for the same frame.

**Regression test already written (ignored, not run by default):**
`tests/transfer_dialog_enter_race.rs::enter_in_the_same_batch_as_the_final_keystroke_must_not_drop_it`
- drives a real `CommanderApp::frame`, reproduces the drop, and is marked
`#[ignore = "confirmed pre-existing bug, not part of T49/T54; see module doc comment"]` so
`cargo test` stays green until this is fixed. Run with
`cargo test --test transfer_dialog_enter_race -- --ignored` to confirm the repro.

- [x] T56 (F3/F4/F7): Fix `CommanderApp::frame`'s event ordering so Enter cannot submit a dialog
  using a text-field value that is stale by one same-frame keystroke. Un-ignore
  `tests/transfer_dialog_enter_race.rs`'s test once fixed. *(Done, as T112 - absorbed into that
  task alongside Finding 21.)*

### 10. Settings > Theme colour swatches stay square under F19 (Low)

**What's wrong:** Found during T50's UX review. egui 0.36.2's `color_edit_button_srgb` hard-limits
its button radius to 2px (`widgets/color_picker.rs`, `color_button`) and paints its fill with
radius 0, ignoring `visuals.widgets.*.corner_radius`. So the custom-theme colour swatches stay
square even though F19.5 lists colour-picker buttons among the CONTROL_RADIUS elements.

**Why it matters:** Cosmetic only. Everything else on the Theme tab rounds correctly; the swatches
are the one visible exception.

**Proposed fix:** Either (a) drop colour-picker buttons from F19.5's control-radius list and note the
egui limit there, or (b) replace `color_edit_button_srgb` in `settings_view.rs` with a small custom
swatch button that paints a CONTROL_RADIUS fill at the same size (so F19.7 still holds).

- [x] T57 (F19): Decide and apply the colour-swatch radius per Finding 10 (either drop the swatch
  from F19.5's list, or replace the egui swatch with a CONTROL_RADIUS-rounded one of identical size).
  *(Done - dropped from F19.5's list, egui limitation documented, fixed upstream in 0.37.0.)*

### 11. At narrow window sizes the Date column overflows the panel and pushes the scrollbar out of view (Medium)

**What's wrong:** Found during T51's UX review, at 640x420 in Warm Paper. The Date column is wider
than the panel's remaining width, so the scrollbar is pushed out of view and the date text runs
past the panel. This is pre-existing (the same at the pre-T51 baseline). T51's table clip now cuts
the overflowing text at the table edge instead of spilling it into the other panel, but the column
still doesn't fit. The reference truncates the Date column with an ellipsis (`docs/DESIGN.md`, F1
column notes), which the app does not do yet.

**Why it matters:** At smaller window sizes the scrollbar becomes unreachable by mouse and the
Date column is unreadable.

**Proposed fix:** Truncate the Date column with an ellipsis when the panel is too narrow, and make
sure the scrollbar keeps its reserved space, per the F1 column rules.

- [x] T58 (F1): Truncate the Date column with an ellipsis at narrow panel widths, keeping the
  scrollbar's reserved space visible.

## Summary

9 findings: 3 High, 1 Medium-High, 2 Medium, 1 Low-Medium (x2), 1 Low. All are concrete, reproduced
issues (not style preferences) found by driving the real app; none ask for scope the spec didn't
already commit to (truncation legibility, Settings layout matching F14.1's own contract, and
colour contrast for roles the theme table already names). Candidate tasks T44-T48 and T52-T56 are
listed above in the same format as `docs/DESIGN.md`'s own task list, each citing the feature it
extends; none of them are added to DESIGN.md by this review. (Finding/task numbering jumps from
T48 to T52 because T49-T51's own implementation tasks were already added directly to DESIGN.md's
task list for F19, outside this review file.)

### 12. Long path prompts make the MkDir/Copy dialog wider than a narrow window, pushing OK/Cancel off-screen (Medium, pre-existing)

**What's wrong:** Found during the dialog button-margin review at 440x420. The unbroken
"New directory in <path>:" prompt makes the modal wider than the window, so the left-aligned OK
and Cancel buttons are entirely off-screen and unreachable by mouse. Same at the pre-change
baseline, so this predates the margin work.

**Why it matters:** At small window sizes a user cannot confirm or cancel MkDir/Copy/Move with the
mouse. Keyboard Enter/Esc still work, which limits the impact.

**Proposed fix:** Cap every modal's width to the main window's width minus 32px and let long path
prompts wrap at any character, so OK/Cancel stay on screen.

- [x] T59 (F2): Cap every modal's width to the main window's width minus 32 px and let long path
  prompts wrap at any character, so OK/Cancel stay on screen at narrow window sizes (MkDir/Copy/Error).
  *(Done - modal_needs_resize forces a re-measure whenever a dialog's width cap changes since it
  was last shown; ordinary word-wrapping, no break-anywhere override needed.)*

### 13. An Error dialog opened once at a wide window keeps that width after the window is narrowed, instead of re-wrapping (Medium, pre-existing)

**What's wrong:** Found during T81's UX review, driving the real app. If an Error dialog has
already been shown once while the main window was wide, then the window is narrowed to about
364-464px and a new, long Error dialog is shown, the dialog keeps the old (wide) width rather than
wrapping its text to the current window size - it extends past both window edges, hiding the
title and the OK button. A fresh process launched directly at the narrow size wraps correctly, so
this is a stale-width bug, not a text-wrapping bug. It affects `show_error`'s modal generically
(`src/ui/dialogs.rs`), not any one error message, so any sufficiently long error text can trigger
it after a resize.

**Why it matters:** At a narrow window size, a user who has already seen one Error dialog loses
the ability to read or dismiss the next long one with the mouse (though Esc still works).

**Proposed fix:** Make the Error modal recompute its width from the current window size on every
open, the same way a fresh process does, instead of reusing a size left over from an earlier open.

- [x] T86 (F10): Fix the Error dialog so it re-wraps to the current window width on every open,
  instead of keeping a stale width from an earlier, wider open. *(Resolved as a side effect of
  T59's fix - see DESIGN.md's T86 entry.)*

### 14. Ctrl+click on a row in the inactive panel marks it without making that panel active (Low, pre-existing)

**What's wrong:** Found during T81's UX review. Ctrl+click on a row in the panel that is not the
active one marks/unmarks that row, but leaves the other panel active - so the mark changes on a
panel whose focus ring and cursor highlight don't move there. This is long-standing
`ctrl_click_row` behaviour, not something T81 introduced.

**Why it matters:** A mark made this way is easy to lose track of, since nothing about the active
panel's own highlighting changed to reflect it. Minor: the mark itself is still correct and
visible once the user does look at that panel.

**Proposed fix:** Make Ctrl+click also switch the active panel to the one clicked, consistent with
a plain click (F1.9), before applying the mark toggle.

- [x] T87 (F1): Make Ctrl+click switch the active panel to the one clicked, then toggle its mark,
  instead of marking a row in a panel that stays inactive. *(Done - `ctrl_click_row` now sets
  `self.active = side` before marking, mirroring `click_row`; see F1.12.)*

### 15. Icons blur when the window is shown on a display with a different scale than the one the app started on (Low-Medium, pre-existing in F25)

**What's wrong:** Found during T85's manual DPI checks on a real multi-monitor machine (one
display at 100%, another at 150%). Windows hands `SystemIconProvider` an icon sized for whatever
DPI scale was in effect at that lookup, and the result is cached by `IconKey` for the rest of the
run (F25.4's caching rule). If the app starts at 100% and the window is later dragged to, or the
display's scale is changed to, 150% - or the reverse - every already-cached icon is then drawn
scaled (stretched or shrunk) with linear filtering instead of at its native resolution, and looks
visibly soft or patchy. Measured: a crisp icon border's colour (255, 119, 250) became (232, 142,
185) after the fix-ratio mismatch. Starting the app fresh at a given scale and leaving it there
(F25.10/Q121's assumption) still produces pixel-sharp icons - this only shows up on a scale
change after the icons are already cached.

**Why it matters:** Multi-monitor setups with mixed DPI scales are common; moving the window
between monitors is routine, not an edge case, and the icons noticeably degrade when it happens.

**Proposed fix:** Key the icon cache by `(IconKey, requested_pixel_size)` instead of by `IconKey`
alone, and re-request an icon when `ctx.pixels_per_point()` changes for a key already cached at a
different size - or ask Windows for the icon via a DPI-aware path (e.g. the system image list)
instead of a single small-icon request at whatever DPI happened to be current on first use.

- [x] T88 (F25): Make the icon cache aware of display-scale changes, re-fetching (or storing per
  scale) instead of stretching an icon that was cached at a different DPI. *(Done - re-fetches on
  a native-scale change, picking the closer of Windows' small/large icon buckets. Only fully fixes
  ~1.75x+ scale pairings; see Finding 28/T119 for the common 100/125/150% case.)*

### 16. In a narrow window, the icon slot leaves very little room for the file name (Low, pre-existing in F25)

**What's wrong:** Found during T85's manual checks, comparing a ~785px-wide window before and
after F25. The Name column's minimum width (already narrow before F25) is unchanged, but the new
24px icon slot (16px icon + spacing) now eats a large fraction of it, so at that width almost
every name collapses to a lone `…` where the pre-icon build still showed a few readable
characters (`clip`, `notes`, `LICE…`). The icon slot itself behaves exactly as F25.1 specifies;
the column was simply already tight before icons existed.

**Why it matters:** At narrow window sizes (already a known rough spot, see Finding 11/T58 for
the Date column), file names become unreadable sooner than they did before this feature.

**Proposed fix:** Give the Name column a larger minimum width when icons are on, so there's
always room for a few characters of name alongside the icon - the exact minimum is a design
decision, not spelled out here.

- [x] T89 (F1/F25): Increase the Name column's minimum width when icons are shown, so narrow
  windows keep some of the name visible instead of only the icon and an ellipsis. *(Done - fixed
  without widening the table's overflow threshold; a first version of the fix did widen it and was
  caught by ux-review before shipping.)*

### 17. With the command line hidden (F29), nothing on screen says how to get it back (Low, non-blocking follow-up to T99)

**What's wrong:** Found during T99's UX review. I ran the real app at 1200x800 and 640x360. At
startup the command-line row is now gone, with no prompt, no strip and nothing to click (F29.1,
Q145). The only ways in are typing a printable character while a panel has focus (F12.2), and
Ctrl+Up/Ctrl+Down once F30 lands. Users who know Total Commander expect typing to go to the
command line, so it works for them. A new user has nothing that shows a command line exists. The
Settings window's terminal hint still says "{command} is replaced by the text typed in the command
line." (`src/ui/settings_view.rs:668`), which points to a field the user cannot see.

**Why it matters:** The feature works as designed, and the user asked for the whole row to hide
(SPEC item 29, settled answer (a)). This is a discoverability gap, not a defect. Because the user
chose this, the fix should be a pointer to the command line, not a visible row.

**Proposed fix:** Add one short sentence to the existing Settings terminal hint, for example
"Start typing in a file panel to open the command line." It should use the same muted style and
no new widget. Optionally, the designer could also adopt Q145's alternative of a dedicated key
that shows and focuses the empty command line (Q145 suggests Ctrl+L or Ctrl+Enter). That would
give keyboard users a way in that does not depend on typing a character first.

- [x] T103 (F29): Add one sentence to the Settings terminal hint saying that typing in a file panel
  opens the hidden command line, so users can find it while the row is hidden (F29.1). *(Done.)*

### 18. A stray Ctrl+Up/Ctrl+Down from the panels leaves the user stuck in an empty command line after Esc (Low-Medium, non-blocking follow-up to T101, best folded into T102)

**What's wrong:** Found during T101's UX review of the F30 key mapping. Before T101, Ctrl+Up and
Ctrl+Down did nothing in the panels (Q143). Now they open the history popup and move focus to the
command line (F30.3, Q146). F30.6 says Esc only closes the popup: "The field keeps its text and its
focus. A second Esc then clears the field (F12.4)." 5.17 "Keyboard (F30)" step 6 repeats this:
"Neither `HistoryChoose` nor `HistoryClose` surrenders the field's focus." So a user who pressed
the key by accident from a file panel needs **two** Esc presses to get back. After the first one,
the arrow keys, Home/End, Space and Insert all go to an empty text field, and the file list
ignores them. The row itself stays visible (F29.1 shows it while it has focus).

This accident is likely. On many laptops PageUp/PageDown are Fn+Up/Fn+Down. F11's Ctrl+PageUp
("go to parent") is then Ctrl+Fn+Up, so leaving out Fn gives exactly Ctrl+Up. That mistake used
to do nothing. Now it moves the user out of the panels.

**Why it matters:** Esc should get the user back to where they were, and here it does that only
halfway. The popup disappears, but the user's next panel key does nothing because focus stayed in
the field. That is surprising after an accident, and it lands on panel navigation, the most used
keys in the app. When the field is empty, the second Esc does nothing but give focus back (F12.4
clears an empty field), so needing two presses buys nothing.

**Proposed fix:** While the popup is open, Esc on an **empty** field closes the popup **and** gives
the field's focus back, just like F12.4's Esc. The row then hides again (F29.1), and the panels get
the keys back on the next frame. Esc on a non-empty field keeps today's F30.6 rule: it closes only
the popup and keeps the user's typed text and focus. This never loses text, and it is the same as
pressing Esc twice. In code, it is one `surrender_focus = true` in `history_menu_event`'s Esc path
when `state.command_line.is_empty()`. `AppState::close_history_menu` and `Command::HistoryClose`
(T101) stay unchanged. T102 has not been built yet, so the cheapest way is to change the F30.6
and 5.17 step-6 wording before T102 starts.

- [x] T104 (F30): While the history popup is open, make Esc on an empty command line close the
  popup and also give the field's focus back (as F12.4's Esc does), so a stray Ctrl+Up/Ctrl+Down
  from the panels is undone with one Esc. Esc on a non-empty field still only closes the popup
  (F30.6). *(Already implemented and shipped as part of T102's own work - see `history_menu_event`
  in `src/ui/mod.rs`, citing "Finding 18/T104" inline. This checkbox was simply never ticked at
  the time.)*

### 19. The Ctrl+Up/Ctrl+Down history shortcut is announced only inside the popup it opens (Low, non-blocking; extends Finding 17/T103 once T102 ships)

**What's wrong:** Found during T101's UX review. Once T102 ships, the history popup's own hint line
names its keys (F30.4). Nothing tells the user how to *open* it. The command-line row is hidden
when empty (F29.1). There is no button, menu entry or hint that mentions Ctrl+Up/Ctrl+Down. The
SPEC only asks for keys, so no mouse route is required. But a user who never presses these keys
by chance will not learn that their command history exists, even though it is saved across
restarts.

**Why it matters:** F30's storage keeps working, but a user who cannot find the history gets no
use from it. Finding 17/T103 already proposes one sentence in the Settings terminal hint that
points to the hidden command line. Adding the shortcut to that same sentence fixes this gap with
no new widget.

**Proposed fix:** When T103 is built (or after T102 if T103 is already done), make the hint read,
for example, "Start typing in a file panel to open the command line; Ctrl+Up shows earlier
commands." Use the same muted style and add no new control.

- [x] T105 (F30): Extend T103's Settings terminal-hint sentence to also mention that Ctrl+Up opens
  the command history, so the F30 popup can be discovered (after T102). *(Done.)*

### 20. In the history popup, and in the bookmark popup and drive menu as well, the mouse wheel and scroll bar cannot scroll the highlighted row out of view (Medium, non-blocking; found during T102's review)

**What's wrong:** Found during T102's UX review. I ran the real app at 1000x600 with 27 history
entries, so the popup showed 12 rows. With the newest entry highlighted, as it is when the popup
opens, the mouse wheel over the list did nothing visible (`t102/run7/04_wheel_up.png`). Dragging
the scroll bar thumb upwards did not move the list either (`05_drag_scrollbar.png`). The highlighted
row calls `scroll_to_me(None)` on every frame (`src/ui/command_line.rs:311`; DESIGN.md 5.17 asks
for this "whenever it is not fully visible"). As soon as a wheel step or a drag pushes the
highlighted row out of view, the next frame scrolls it back. The bookmark popup
(`src/ui/panel_view.rs:976`) and the drive menu (`src/ui/panel_view.rs:819`) do the same thing, so
this is app-wide and was not introduced by T102. The history popup is just the first one where
lists longer than 12 rows are normal (up to 200 entries, F30.1).

**Why it matters:** A mouse user who wants an older command sees a scroll bar that does not work.
They have to type to filter or press Up many times. Ignoring a scroll bar's drag is a broken
affordance. It is not merely a missing feature.

**Proposed fix:** Call `scroll_to_me` only on frames where the highlight actually changed: when
the popup opens, on an Up/Down key, or when typing changes the filter. Do not call it on every
frame. Wheel and scroll-bar scrolling then work freely until the next keyboard move, which brings
the highlight back into view. Change the "whenever it is not fully visible" wording in 5.17 (and
the matching wording for the bookmark popup and the drive menu) to match.

- [x] T106 (F30/F24/F20): Scroll a popup list to its highlighted row only on frames where the
  highlight changes (opening, Up/Down, a filter change), not on every frame, so the mouse wheel
  and scroll bar can scroll the history popup, the bookmark popup and the drive menu freely.
  *(Done.)*

### 21. If Tab and Enter arrive in the same input batch, Enter still presses the button that was focused before the Tab, so the Delete dialog deletes (Low-Medium, non-blocking; found during T109's review, same family as Finding 9/T56)

**What's wrong:** Found during T109's UX review, using the real app (debug build, 1000x600, Light).
I opened F8 on a scratch file `readme` (Yes focused) and then injected Tab and Enter back to back
with no gap between them. The file was deleted (moved to the Recycle Bin) in 2 of 3 runs. With a
real gap between the two keys (2, 5, 10, 20 and 40 ms, sent with `keybd_event`) it was never
deleted: Enter pressed No and the dialog closed. The cause is the same ordering problem as Finding 9.
`handle_keyboard` (`src/ui/mod.rs:1160-1191`) consumes Enter and looks up
`dialogs::focused_button` *before* this frame's widgets are built. egui applies this frame's Tab
only while those widgets are built. If both keys are in one `RawInput` batch, Enter is resolved
against the focus from *before* the Tab, which is Yes. F8 then Tab then Enter typed ahead while
the UI thread is busy for one frame (a large or slow folder, a slow debug-build frame) hits the
same case. In the permanent-delete variant (F23.7) the file cannot be recovered.

**Why it matters:** This is not a regression. Before T109, Enter was always Yes, whatever had
focus. But F32.4/Q161 exist so that "Tab to No, Enter" never deletes. A user who typed exactly that
sequence, quickly, still loses the file. At normal typing speed on an idle app it never happened
in testing, which is why this is not blocking.

**Proposed fix:** In the dialog branch of `handle_keyboard`, look at this frame's events in order.
If a Tab press (with or without Shift), or an arrow key that moves dialog focus (F32.8), comes
before the Enter press, do not act on Enter in this frame. Consume it, set a "pending dialog Enter"
flag on `CommanderApp`, call `request_repaint()`, and run the normal Enter rule (5.18 "Keyboard"
step 3) at the start of the next frame. By then egui has applied the focus move. Do the same in
`settings_view::show_window` for the Settings window. Add a headless test that puts Tab and Enter
in one `RawInput` on the Delete dialog and checks that nothing is deleted. This fits naturally
with T56's reordering of the same function, if T56 is adopted.

- [x] T112 (F32): Make Enter in a dialog (and in the Settings window) respect a Tab/Shift+Tab or
  focus-moving arrow key that arrived earlier in the same input batch: defer that Enter to the next
  frame so it presses the newly focused button. Add a same-batch Tab+Enter headless test on the
  Delete dialog (nothing is deleted). *(Done - this half was already fixed by T109's
  `pending_dialog_enter` deferral; T112's own work extended the same mechanism to Finding 9's
  text-field-edit case. See docs/DESIGN.md 5.18.)*

### 22. In the Settings window, keyboard focus on the selected tab (`General` when it opens) is invisible (Low, pre-existing since T46; noticed during T109's review)

**What's wrong:** In the real Settings window (Light), the first Tab gives keyboard focus to the
tab row's selected entry, `General`. Nothing on screen changes. I sampled the pixels of
`General`'s edge at x=40, y=39-43 before and after that Tab: `4C6FEF` both times. egui draws the
focus stroke in the same `accent` colour as the selected tab's fill, so the contrast is 0. The
next Tab (`Panels`, not selected) shows the usual ring (`4C6FEF` on a `CDCAC3` fill). The tab row
is built with `selectable_label` at `src/ui/settings_view.rs:486`. Every other Tab stop in the
window and in all dialogs shows a visible ring in all three built-in themes.

**Why it matters:** A keyboard user who presses Tab once in Settings sees nothing move. They
cannot tell whether Tab works or where the focus went. If they press Space or Enter next, they do
not know what will be activated. F32 makes Tab navigation part of every dialog, so this is the one
Tab stop in the app with no visible focus.

**Proposed fix:** When the selected tab has keyboard focus, draw a ring that contrasts with its
fill. For example, paint a second stroke 2 px outside the pill in `text` (or `on_accent` inset by
1 px) when `response.has_focus()` and the tab is selected. Keep the existing look for an
unfocused selected tab and for focused unselected tabs.

- [x] T113 (F14/F32): Make keyboard focus visible on the Settings window's selected tab (the
  `General` pill when the window opens) in all three built-in themes. Use a focus stroke that
  contrasts with the `accent` fill, for example an outer ring 2 px outside the pill. *(Done - see
  the review note below; the shipped ring is `accent`, not `on_accent`.)*

**T113 review (first attempt, CHANGES_REQUESTED).** The first implementation draws the extra ring
in `on_accent`, 2 px *outside* the pill (`settings_view::show_tab_row`, `rect.expand(2.0)`,
`StrokeKind::Outside`). Outside the pill the ring sits on the window background, not on the
`accent` fill. `on_accent` is picked to contrast with `accent` (`ThemeColors::on_accent` returns
`list_background` or `text`, whichever contrasts more with `accent`), so in all three built-in
themes it is almost the same colour as the background. Measured in the real Settings window at
y=70: the ring is at x=17-19 and the pill starts at x=23, with background between them. Values:
Light `FFFFFF` on `F6F4F0` (1.10:1), Dark `20232B` on `14161B` (1.15:1), Warm Paper `FFFDF8`
on `F2EEE6` (1.14:1). Non-text UI needs at least 3:1, so the focus is still effectively
invisible at 1x, and worst in Dark. The new contrast test checks the `(on_accent, accent)` pair,
but those two colours never touch. Either fix works:
(a) keep the outside geometry but draw the ring in a colour that contrasts with the window
background. `accent` gives 4.0:1 / 10:1 / 6.1:1 and matches the accent focus ring on every other
Tab stop. `text` gives about 12:1 or more.
(b) keep `on_accent` but draw the ring *inside* the pill (`rect.shrink(..)`,
`StrokeKind::Inside`), where it sits on `accent`. This is the "inset" variant this finding
proposed.
Either way, the test should check the ring colour against the colour it is actually painted on.

*Note, no task proposed:* `panel_view::drive_buttons_row` uses the same `selectable_label`
pattern with `accent` fill, so a focused selected drive button would hit the same collision. It
is not reachable today. With `drive_selector = "buttons"`, Tab in the main window switches panels
and never gives egui focus to a drive button (checked live). Revisit only if those buttons ever
become Tab stops. If they do, reuse T113's corrected ring.

### 23. A Tab that wraps around, followed by Enter in the same input batch, resolves against no focus instead of the control Tab wrapped to (Low, non-blocking; found during T109's final review)

**What's wrong:** F32's Tab/Shift+Tab mechanism defers an Enter that follows a same-batch Tab to
the next frame, so it can resolve against the post-Tab focus rather than stale pre-Tab focus
(Finding 21/T112's fix). This correctly handles an ordinary Tab (one that moves focus to the next
control) and a Shift+Tab (which egui applies in `Focus::begin_pass`, before the next frame's own
widgets are built). It does not handle a plain Tab that *wraps around* - pressed on the LAST
control of a dialog. In that case egui sets `focused_widget = None` and a `give_to_next` flag for
that frame; no widget is actually focused again until the FIRST control is built on the next
frame, by which point the deferred Enter has already been resolved against `None`, falling back to
the dialog's hardcoded default button instead of the one Tab wrapped to.

Reproduced: in the Close-while-a-job-is-running dialog (`Yes`, `No`, with `No` focused by
default), one input batch of `[Tab, Enter]` wraps focus past `No` back to `Yes` - but the deferred
Enter resolves against `None` and falls back to the default (`No`), so the exit is **not**
approved even though the user's Tab+Enter meant Yes. Every OTHER dialog's first control happens to
already be its default action, so this is the only dialog where the gap is visible.

**Why it matters:** this fails in the safe direction - the app simply doesn't do what a wrapping
Tab+Enter asked for, never the reverse (it can't cause an unwanted delete or an unwanted exit). It
is also pre-existing since Finding 21/T112's original fix, not introduced by T109's later rounds.

**Proposed fix:** track why an Enter was deferred (a wrapping Tab specifically, vs. an ordinary
Tab/Shift+Tab/arrow). When the countdown reaches 0 for a wrapping Tab and
`ctx.memory(|m| m.focused())` is still `None`, wait one more frame before resolving, instead of
falling back to the default immediately.

- [x] T114 (F32): Give a same-batch wrapping-Tab-then-Enter one extra deferred frame before
  falling back to the dialog's default button, so it resolves against the control Tab wrapped to
  instead of no focus. Add a regression test using the Close-while-running dialog (No focused,
  `[Tab, Enter]` wraps to Yes, exit should be approved) and an Error-dialog Tab+Enter sanity check
  (OK -> OK, unaffected since it has only one control). *(Done - confirmed live, see the review
  notes above.)*

**T114 review (APPROVE).** I checked the fix in the real app (debug build, 1000x600, Light). A
copy of a 24 GB folder was running, I closed the window, and the Close dialog opened with No
focused. I then sent `[Tab, Enter]` in one `SendInput` batch. Before T114 (HEAD build), the app
stayed open in 3 of 3 runs: Enter fell back to No. The dialog closed and the leftover wrap focus
landed on the menu bar's `Settings` button, which showed a focus ring. With T114, the app exited in
3 of 3 runs, so Enter followed the Yes that Tab wrapped to. The common cases did not change: Enter
alone still means No, a separate Tab then Enter still exits, and a same-batch `[Shift+Tab, Enter]`
still exits. Exit times were the same before and after the fix (about 0.3-0.9 s, mostly spent
cancelling the copy). The extra wait only happens when nothing has focus yet.

*Note, no task proposed:* the Settings window's own deferral (`settings_view.rs:235-242`,
`settings_pending_enter`) has the same gap in theory. A wrapping Tab off Cancel, the last control,
leaves nothing focused when the deferred Enter is resolved. But today the outcome there cannot be
wrong. With no button focused, Settings treats Enter as OK. The control the wrap lands on, the tab
row's selected pill, is not a button either, so it also gives OK. Revisit only if a dialog button
ever becomes the first control built in the Settings window.

### 24. Closing a minimized window skips the F17 "really close?" confirmation entirely, even with confirm_exit true (Low-Medium, pre-existing; found live during T110's review)

**What's wrong:** eframe does not call `App::ui` while the main window is minimized (only
`App::logic`), and the close-request handling (F17.1's dialog-opening check) lives inside
`CommanderApp::frame`, which runs from `App::ui` (`src/ui/mod.rs:307`). So a close request that
arrives while the window is minimized (e.g. Close from the taskbar, or Alt+F4 sent to a minimized
window) never gets a chance to open the confirmation dialog - the app just exits immediately,
regardless of `confirm_exit` or whether a job is running. Confirmed live: closing a minimized
window with a job running, and with `confirm_exit = true` and nothing running, both skip straight
to exit with no dialog.

**Why it matters:** a user who minimizes the app while a copy/move job is running, then closes it
from the taskbar, gets no warning that a job is in progress - the same protection F17.2 is meant
to give is silently bypassed via this one path. T110 (window-geometry saving) is unaffected by
this and correctly saves the state from before minimizing either way.

**Proposed fix:** handle the root viewport's close request from `App::logic` (which eframe does
call while minimized) instead of only from `App::ui`/`frame`, or restore the window before
showing the dialog so the dialog itself is visible.

- [x] T115 (F17): Make the close-request/F17 confirmation check run even while the main window is
  minimized (eframe calls `App::logic` but not `App::ui` then) - either by moving the check into
  `App::logic`, or by restoring the window first. Add a test exercising a close request while
  `ViewportInfo::minimized == Some(true)`. *(Done - confirmed live on Windows; also fixed for the
  occluded case, relevant on Linux/macOS.)*

**T115 review (APPROVE).** I checked this in the real app (debug build, 1000x600, Light). I
minimized the window with `WM_SYSCOMMAND/SC_MINIMIZE`, then closed it with `WM_SYSCOMMAND/SC_CLOSE`,
which is what the taskbar's "Close window" sends. With nothing running and `confirm_exit` at its
default, the window restored within one 15 ms sample and became the foreground window. F17.3's
dialog was already in the first visible frame of Windows' restore animation, fading in as usual,
with Yes focused, and a real Enter exited at once. With a 32 GB copy running, F17.2's dialog
appeared the same way with No focused. The copy kept going behind the dialog (51% then 83% after
Enter = No), and the app stayed open. With `confirm_exit = false` and nothing running, the window
was never restored: it went straight from minimized to closed in about 140 ms, so nothing flashed.
Three more cases also behaved correctly. A window maximized before it was minimized came back
maximized. Two `SC_CLOSE` messages plus one `WM_CLOSE` sent back to back gave a single dialog, and
Esc kept the app open. A Create-directory dialog that was open while minimized was swapped for
F17.3 with Yes focused. Closing a normal, non-minimized window works as before.

### 25. A saved window larger than any connected monitor can open with its bottom off-screen (Low, non-blocking; found live during T111's review)

**What's wrong:** F33.7 says a saved window whose position is off every monitor still uses the
saved SIZE, limited to the largest connected monitor's size. Confirmed live: a saved 9000x9000
window, with its saved position now off-screen, opens clamped to the primary monitor's full
3840x2160 at Windows' own default placement (342,342) - which puts the frame's bottom about
470px below the monitor's actual work area (since the work area excludes the taskbar), so the
app's status bar/bottom edge ends up off-screen even though the title bar is reachable.

**Why it matters:** this only happens when a window saved on a monitor that's since been
disconnected (or replaced by a smaller one) was also larger than any now-connected monitor - a
narrow combination, but the user can't immediately see or reach the bottom of the window until
they resize or move it themselves.

**Proposed fix:** when clamping the saved size to a monitor in this fallback path, clamp to that
monitor's work area (excluding the taskbar) minus the window's frame, not the monitor's full
size.

- [x] T116 (F33): When a saved window's position is off every monitor and its saved size exceeds
  the fallback monitor's work area, clamp the requested size to the work area (minus the window's
  frame) instead of the monitor's full size, so the window's bottom edge stays reachable. *(Done -
  also repositions the window to the work area's own top-left, since clamping the size alone left
  it at Windows' default offset placement, still partly unreachable.)*

### 26. The off-screen-maximized re-maximize fix (F33.7) briefly shows a small window growing to full screen on launch (Low, non-blocking; found live during T111's final review)

**What's wrong:** Finding 25's MAJOR fix (the `[Maximized(false), Maximized(true)]` re-maximize
cycle for a saved-maximized window whose saved spot is off-screen) correctly ends in the right
state, but the window is shown and painted at the broken small size BEFORE the fix's commands take
effect. Measured live: the small frame is visible for roughly 200-270ms before Windows' own
maximize animation finishes. This repeats on every launch until the user manually restores the
window once (which updates the saved normal placement to something on-screen).

**Why it matters:** cosmetic only - the window always ends up correctly maximized, and this is
strictly better than the previous permanently-broken state. A user who always keeps the app
maximized on a monitor that later gets disconnected would see this brief flash on every subsequent
launch, though.

**Proposed fix:** in the `window_builder` hook (`main.rs`), when the saved spot is off-screen and
`saved.maximized` is true, create the window hidden (`with_visible(false)`); have `startup_fix`
append `ViewportCommand::Visible(true)` after `[Maximized(false), Maximized(true)]`. Check first
that eframe's first-frame show logic actually respects the builder's `visible` setting before
relying on this.

- [x] T117 (F33): When the saved spot is off every monitor and `saved.maximized` is true, keep
  the window hidden until `startup_fix`'s re-maximize cycle has run, so the user never sees the
  small pre-fix frame grow to full screen at launch. *(Done - via a DWM cloak, not `Visible`
  commands, after an earlier attempt measured a real foreground-focus regression. Live-verified:
  0/19 visible flashes vs 18/18 on the baseline, no focus regression.)*

### 27. The main window has no minimum size, so below about 633 logical px wide the Date-column overflow (Finding 11/T58) comes back (Low, non-blocking; found live during T58's review)

**What's wrong:** T58 (Finding 11) moved the point where the table overflows its panel from
roughly 750 logical px of window width down to about 633, by letting the Date column shrink
(with an ellipsis) once the Name column is already at its own floor. But once the window gets
narrower still - confirmed live down to 900px physical (600 logical) and below - Date itself
reaches ITS floor too, and the table goes back to being wider than the panel: the date text gets
hard-clipped mid-glyph with no ellipsis, the header text is cut (`Dat`), and the scrollbar is
pushed out of the panel or disappears entirely, by 800px physical the whole Date column and
scrollbar sit outside the panel. `src/main.rs`'s `NativeOptions` sets no `min_inner_size`, unlike
the Settings (`settings_view.rs:145`) and Queue (`queue_view.rs:94`) windows, which both have
one - so nothing stops the user from reaching this width, e.g. by half-snapping a window on a
1280px-wide screen at 125% scaling.

**Why it matters:** T58 narrowed the window of the bug, it didn't close it - a user can still
reach a state where the scrollbar is unreachable and the date is unreadable, just at a more
extreme width than before.

**Proposed fix:** give the main window a minimum inner width - no narrower than two panels at
their full floors (`NAME_MIN_WIDTH + ext_width + size_width + min_date_w + 3 * item_spacing.x +
scrollbar` per panel) plus the splitter, which works out to roughly 640 logical px at the
default font - so the table can never be wider than its panel at any size the user can actually
set.

- [x] T118 (F1): Give the main window's `NativeOptions` a `min_inner_size` matching the width
  both panels need at their full floors (Name, Ext, Size, Date-at-its-floor, column gaps, and
  the scrollbar) plus the splitter - roughly 640 logical px at the default font - so the Date
  column/scrollbar overflow Finding 11/T58 narrowed can never recur at any window size the user
  can actually set. *(Done - took 3 fix rounds, all real bugs caught live, not just in review:
  the floor is derived precisely (not eyeballed) from the real column-width constants
  (`measured_min_window_width` ≈ 624x320 logical px at the default style), using the plain
  `NAME_MIN_WIDTH` hard floor per Finding 29/T120's own note, not the icons-on soft floor. (1)
  the OS-level minimum was only ever set once, at window creation, so a later Ctrl+Plus/Minus
  zoom (or any monitor-DPI change) could leave the enforced floor far too small, letting the
  overflow bug recur - fixed by resending `ViewportCommand::MinInnerSize` whenever
  `ctx.pixels_per_point()` changes; (2) that resend alone only updates the floor for the *next*
  interactive resize, it doesn't grow an already-undersized window - fixed by actively sending
  `ViewportCommand::InnerSize` when the window is found below the floor (skipped while
  maximized/fullscreen/minimized); (3) the first version of fix 2 had no tolerance for
  point-to-physical-pixel rounding and read a stale window size on the exact frame the scale
  changed, which together caused a genuine idle-CPU-burning infinite resend loop at many
  zoom/DPI combinations (measured ~21% of a core) AND an unwanted shrink-back when zooming back
  out - fixed by skipping the check entirely on the scale-change frame and comparing in rounded
  physical pixels with a sub-pixel tolerance. Live-verified at the end: idle CPU back to ~0% at
  every zoom level tested, no shrink-back, maximized/zoom interaction stable, no crash. Verified
  the programmatic resize doesn't trigger the separate SetWindowPos crash (logged as Finding
  44/T145 - confirmed pre-existing, not caused by this task). One intermittent, self-correcting
  minor gap logged separately as Finding 45/T146 (an occasional skipped grow step that waits for
  the next input instead of a guaranteed follow-up frame). Tester closed one vacuous test
  (asserted behavior that passed even with the real fix removed) and mutation-tested every other
  fix in this task.)*

### 28. After T88, icons still render resampled for the most common mixed-DPI pairings (100% and 150%, 125% and 100%), because Windows only has two fixed icon sizes (Low-Medium, non-blocking follow-up to T88/Finding 15)

**What's wrong:** Found while re-reviewing T88. T88 passes a target pixel size `px` (`ICON_SIZE`
x `native_pixels_per_point`, rounded) to the provider, and `choose_small_icon`
(`src/icons/windows.rs:160`) picks whichever of Windows' two icon sizes is numerically closer to
it. Both sizes come from `GetSystemMetrics(SM_CXSMICON / SM_CXICON)`, and in this
per-monitor-DPI-aware process both are fixed at the *system* DPI for the whole run. So T88 only
changes what the user sees when the monitor scale is at least about 1.75x the system scale.
Measured live on the test machine: system DPI 144, `SM_CXSMICON` = 24, `SM_CXICON` = 48, all
three monitors at 150%. Worked out from the same formula:

| System scale (small/large) | Window's monitor | `px` wanted | Bucket used | Drawn as | Changed by T88? |
|---|---|---|---|---|---|
| 100% (16/32) | 125% | 20 | 16 | 1.25x upscale | no |
| 100% (16/32) | 150% | 24 | 16 (tie goes to small) | 1.5x upscale | no |
| 100% (16/32) | 175% | 28 | 32 | 0.875x downscale | yes |
| 100% (16/32) | 200% | 32 | 32 | 1:1 | yes |
| 150% (24/48) | 100% | 16 | 24 | 0.67x downscale | no |
| 150% (24/48) | 200% | 32 | 24 | 1.33x upscale | no |
| 150% (24/48) | 250% | 40 | 48 | 0.83x downscale | yes |

Finding 15's own repro used one 100% display and one 150% display. With either of them as the
system DPI, that pairing still produces exactly the pre-T88 bitmap at exactly the pre-T88
stretch, now drawn under `TextureOptions::LINEAR` (`src/ui/icons.rs:240`). T88 fully fixes
100%+200% setups (for example a 1080p monitor next to a 4K one at 200%), and it does what it says
on the no-blank-flash and Ctrl+Plus/Minus/0 points. The visible symptom in Finding 15's reported
scenario is unchanged. Q121's wording in `docs/DESIGN.md` ("a real, visible improvement")
overstates what most users will see.

**Why it matters:** The most common mixed-DPI desktops pair 100% with 125% or 150% (a laptop
panel next to an external monitor). Those users will still see soft icons after moving the
window, and the finding that reported it will read as fixed.

**Proposed fix (either one, both avoid the hand-rolled COM vtable T88 judged too risky):**
1. *Pure Rust, no new OS calls:* ask for the smallest bucket that is at least `px` (the large
   one when `px` is bigger than small; the small one otherwise). Then area-average (box-filter)
   downsample the BGRA pixels on the icon thread to exactly `px` x `px` before building the
   `IconImage`, so egui draws it 1:1 and never stretches it. This covers every row of the table
   above except `px` above the large size (for example system 100% with a monitor at 250% or
   more). For those, a 1.25x upscale of the large bucket is an acceptable leftover.
2. *Also cover `px` above the large size:* `SHGetImageList(SHIL_EXTRALARGE /* 48 */ or
   SHIL_JUMBO /* 256 */, IID_IImageList, &p)` is a plain exported `shell32` function. Microsoft
   documents that the returned `IImageList*` can be cast to an `HIMAGELIST`, and
   `ImageList_GetIcon(himl, sysIconIndex, ILD_TRANSPARENT)` is a plain `comctl32` C export. Get
   the index from `SHGetFileInfoW(..., SHGFI_SYSICONINDEX)`. No vtable call is needed. Then
   downsample on the CPU as in option 1.

A cheaper stopgap, if neither is taken: make a tie in `choose_small_icon` (`src/icons/windows.rs:169`,
`small_dist <= large_dist`) go to the *large* bucket. Then the 100%-system/150%-monitor case
draws a 32px icon at 0.75x instead of a 16px one at 1.5x. That is a milder downscale rather than
an upscale, but it is still not 1:1.

- [x] T119 (F25): Make the Windows icon provider return an image of exactly the requested `px`
  size: fetch the smallest Windows icon size that is at least `px` (Windows' small or large icon,
  or `SHGetImageList`'s extra-large one through the documented `HIMAGELIST` cast plus
  `ImageList_GetIcon`, with no COM vtable call). Then area-average downsample it on the icon
  thread to `px` x `px`, so a display-scale change between any two common scales (100/125/150/175/
  200%) draws icons 1:1 instead of stretched. Correct Q121's "real, visible improvement" wording
  to say which scale pairings T88 alone does and does not change. *(Done - took one fix round.
  `IconBucket`'s `choose_icon_bucket` picks the smallest of Small/Large/ExtraLarge that reaches
  `px` (not nearest, as the old T88 logic did), with `fetch_extra_large_icon` (a new, non-COM
  `SHGetImageList`/`ImageList_GetIcon` path) covering the one bucket Windows has no
  `GetSystemMetrics` index for. Review caught a real, measured regression: the box filter
  averaged color independently of alpha (straight, not premultiplied), which darkened every
  partly-transparent icon edge - confirmed live by two reviewers independently (15-64 brightness
  levels off, visible as a dirty grey-brown fringe at zoom) - fixed by averaging in premultiplied
  space and un-premultiplying the result; the fix dropped the live measured error to 0-1 levels
  (pure rounding). Also fixed several comments overclaiming undocumented Microsoft guarantees,
  and updated docs/DESIGN.md section 5.12/F25.11/Q121 to describe the actual implementation.
  Tester's mutation pass closed a real untested edge case (the Large/ExtraLarge tie at the 150%
  system-scale row of Finding 28's own table). One further, pre-existing doc-staleness spot
  (section 5.13/F26, drive icons) was found out of scope and logged separately as Finding
  46/T147. Live visual correctness across true multi-monitor mixed-DPI hardware was not fully
  verifiable in this environment - confidence rests on hand-verified math plus a direct-call
  probe exercising the real FFI paths at the sizes mixed-DPI pairings would request.)*

### 29. T118's proposed minimum window width (Finding 27) must budget for the icons-on Name floor that T89 adds (Low, non-blocking follow-up to T89/T118)

**What's wrong:** Found live during T89's UX review at 150% scaling (DPI 144). Finding 27/T118 sized
the main window's proposed `min_inner_size` from the plain `NAME_MIN_WIDTH` (40) per panel,
"roughly 640 logical px". T89 changes the Name floor to `name_min_width(shows_icons,
icon_slot_w)`, which is 40 + 24 = 64 with icons on. Icons are always on in the real Windows
build (`src/main.rs` installs `SystemIconProvider` unconditionally, and `IconCache::shows_icons`
is fixed for the whole run). Measured: the point where the table overflows its panel (scrollbar
pushed out, Date hard-clipped with no ellipsis) moved from about 950px physical (633 logical) at
HEAD to about 1020px physical (680 logical) with T89 as submitted. That is +47 logical px, which is
2 x the 24px icon slot.

**Why it matters:** If T118 is built from Finding 27's numbers as written, a window between its
minimum width and the icons-on overflow point still shows the overflow bug that T118 is meant to
rule out.

**Proposed fix:** T118 should compute its minimum from the same `name_min_width(..)` the panel
uses, not from `NAME_MIN_WIDTH`. Or, if T89 is reworked so that the extra icon-slot width is given
up before the table overflows (see T89's UX review), T118 can keep the plain 40px floor. Either
way, use one formula for both, so the two can't drift apart.

**Status (T89 fix round 2 re-review, same 150% / DPI 144 machine):** T89 was reworked the second
way. `name_floor_width(..)` now gives the icon slot back before the table overflows. Measured
with a 4px-step physical sweep from 936 to 1044px: the current build and HEAD (no T89) are
pixel-identical from 936 to 956px. That covers the overflow point (about 944-948px physical, about
630 logical) and the width where the scrollbar comes back. So the overflow point is back to HEAD's.
That means T118 must now **not** use `name_min_width(..)`. With icons on that is 64px, which would
make the minimum width about 47 logical px larger than it needs to be. The floor that actually
decides overflow is the hard floor `name_floor_width` falls back to, which is plain
`NAME_MIN_WIDTH` whether icons are on or off. T120 is reworded to match.

- [x] T120 (F1): When T118 lands, derive the main window's `min_inner_size` from the same hard
  Name floor that decides when `panel_view::show`'s table overflows (`NAME_MIN_WIDTH`, which is
  where `name_floor_width` bottoms out with icons on or off, not the icons-on `name_min_width`
  soft floor), plus Ext/Size/`min_date_w`/gaps/scrollbar, from one shared helper, so the minimum
  width and the overflow point can never disagree. *(Done - T118 already used the correct hard
  floor; this task's remaining real work was genuinely sharing the measurement code (not just
  values that happened to agree) between `show` and `measured_min_table_width`. Took 2 rounds:
  the first pass only unified the "3 gaps" arithmetic; review caught that the real duplication
  was bigger - the Ext/Size/min-Date measurements and the scrollbar-width read were still
  separately written out in both places, risking silent drift if `show`'s font/sample/scroll
  style ever changed. Fixed with shared `panel_column_metrics`/`scrollbar_reserved_width` helpers.
  Mutation-tested: breaking any of the three shared helpers fails tests on BOTH sides (the real
  rendering path and the computed minimum), confirming genuine code sharing, not coincidence.
  Left as a non-blocking, optional note: two test-only duplicate `min_date_w` measurement
  helpers (`ui_min_date_w` in panel_view.rs and mod.rs) could also be unified, but would need
  `panel_column_metrics` made `pub(crate)` first - low-stakes since it's test code only.)*

### 30. On first launch at 150% scaling, the main window opens so small that every file name is shown as `…` and the Date column is missing (Low-Medium, non-blocking; found live during T105's review)

**What's wrong:** Found live during T105's UX review on a 150% (DPI 144) machine with a fresh
settings folder, so there was no saved window placement (F33.3). `src/main.rs:93` then leaves
`native_options.viewport.inner_size` unset, and winit's own default applies: 800x600 *physical*
px, which is about 533x400 logical at 150%. Screenshot `scratchpad/t105/main0.png`: both panels
show Name/Ext/Size only. There is no Date column, and every row's name, `[..]` aside, is cut down
to `…` or `....`. The user sees a list of folder icons and `<DIR>` with no names. This is the same
overflow regime as Finding 27/29 (below about 630 logical px), but there the user had to narrow the
window. Here it is the **default** a new user gets on any display scaled at 125% or more.

**Why it matters:** A file manager whose first screen shows no file names looks broken. The first
thing a new user has to do is resize the window. That also teaches nothing, because a larger size
is saved and the problem never comes back for them, so it is easy to miss in testing on a 100%
display.

**Proposed fix:** Request a logical default size on first run (no usable saved placement), for
example 1000x650 points, clamped to the work area by eframe as F33.4 already does for saved sizes.
Do not leave it to winit's physical-pixel default. T118's `min_inner_size` would also stop the
names-only-`…` state, but only at the minimum width. A default size gives a first screen with room
for names and dates.

- [x] T121 (F33): On first run (no usable saved placement, F33.3), set the main window's
  `viewport.inner_size` to a fixed logical default (e.g. 1000x650 points) instead of leaving it to
  winit's 800x600-physical default, so at 125%/150% scaling the first screen shows file names and
  the Date column rather than a list of `…`. *(Done - took one fix round. `FIRST_RUN_DEFAULT_SIZE`
  (1000x650 logical) replaces the unset `inner_size` that let winit's small physical default apply.
  Review caught a real MAJOR: eframe only clamps the requested size to the monitor's FULL extent,
  not its work area, so the new, larger default could itself open with its bottom edge behind the
  taskbar on common smaller/lower-DPI displays (exactly the class of machine Finding 30 was about)
  - fixed by adding `first_run_size_clamp`/`first_run_position`, which narrow and place a true
  first-run window inside the primary monitor's work area, reusing the same formula/helpers the
  existing off-screen-saved-placement fallback (T116) already used - the two paths are mutually
  exclusive by construction. Tester's mutation pass found and closed two real suite gaps: nothing
  exercised `main.rs`'s actual `.or_else()` wiring itself (a textual scaffold test now does), and
  nothing cross-checked the 1000x650 constant against the real, dynamically-measured minimum-size
  floor from T118 (confirmed ~374x328px of real headroom).)*

### 31. After a manual scroll, a movement key that does not move the highlight (Down on the newest history entry, Up on the first bookmark or drive) does not bring the highlight back into view (Low, non-blocking follow-up to T106/Finding 20)

**What's wrong:** Found live during T106's UX review (debug build, 1500x900, Light, 30 history
entries). T106 scrolls a popup list to its highlighted row only on frames where the highlight (or,
for the history popup, the visible match list) changes. That is what makes the wheel and the scroll
bar usable. But if the user wheels away from the highlight and then presses the arrow key that
points *past* the end of the list, the highlight index stays the same, so nothing scrolls. Example:
the history popup opens on the newest entry, the user wheels up to the top, then presses Down
(already at the newest). The list stays at the top and the highlighted row stays off-screen
(`scratchpad/t106/shots/h4b/03_down_noop_at_newest.png`). The same applies to Up on the first
bookmark or drive and to Down on the last. `highlight_changed` (`src/ui/panel_view.rs`, called from
`src/ui/command_line.rs` `history_popup` and from the bookmark popup and drive menu) only compares
the tracked value.

**Why it matters:** For a keyboard user, pressing an arrow key is how to say "show me where I am".
If the key does nothing visible, the popup looks unresponsive, and the user has to press the
opposite arrow and then come back. This is minor because any real move fixes it.

**Proposed fix:** Treat any Up/Down/Home/End/PgUp/PgDn press that the popup consumed this frame as
a change for scrolling purposes, even if the index stayed the same. For example, pass a
`nav_key_pressed` flag into `highlight_changed`, or bump a per-popup "nav generation" counter that
is included in the tracked value. Wheel and scroll-bar scrolling are not affected, because they are
not key presses.

- [x] T122 (F30/F24/F20): In the history popup, bookmark popup and drive menu, scroll the
  highlighted row into view on any consumed navigation key press (Up/Down/Home/End/PgUp/PgDn), even
  one that leaves the highlight where it was (for example, Down on the last entry). Then, after a
  manual wheel scroll, an arrow key always brings the highlight back on screen. *(Done - PgUp/PgDn
  don't actually exist as bound commands for any of these three popups, confirmed in keys.rs/
  command.rs, so nothing to do there. A `nav_generation` counter on each popup, bumped on every
  navigation dispatch regardless of whether the highlight itself moves, folds into the existing
  "only re-scroll on the frame something changed" tracked value, so a no-op key at an edge still
  triggers a re-scroll. Live-verified across all three popups: normal moves still scroll smoothly,
  a no-op move after a manual wheel-scroll correctly brings the highlight back, no scroll-fighting,
  no regressions. Tester closed two coverage gaps: the bottom-edge no-op case (Down/End) wasn't
  separately asserted for the drive menu/bookmark popup, and only the drive menu had a real-render
  test proving the re-scroll actually happens on screen (not just that the counter increments) -
  added real-render tests for the bookmark and history popups too, and mutation-tested the fix by
  reverting it and confirming the new tests catch the regression.)*

### 32. The command line and the path-edit field have the same Enter race as Finding 9: a character typed in the same input batch as Enter is dropped, and the truncated command runs (Medium, pre-existing; found live during T112's review)

**What's wrong:** T112 fixes Finding 9 for the dialog text fields only (`handle_keyboard`'s dialog
branch). The command line and the path-edit field have their own Enter handlers, and both still act
on the field's text *before* this frame's `TextEdit` applies this frame's typed characters:
`handle_command_line_keyboard` calls `state.run_command_line()` on Enter (`src/ui/mod.rs:1989-1994`)
and `handle_path_edit_keyboard` calls `state.confirm_path_edit()` (`src/ui/mod.rs:2052-2054`), both
before the field is built later in the same frame. Reproduced live with the T112 build (debug,
synthetic input via one `SendInput` call, folders `ab` and `abc` next to each other): typing
`cd ab` normally and then sending `c` and Enter together navigated the panel to `...\ab`, not
`...\abc`, in 3 of 3 runs (`scratchpad/t112/shots/cl/cl_1.png`..`cl_3.png`). The path-edit field
has the identical code shape (not separately run).

**Why it matters:** The command line runs programs and `cd`s. A dropped last character runs a
*different* command or goes to a different folder than the one typed, with no error shown (here a
real, different folder). Type-ahead while the UI thread is busy for one frame (a slow folder, a
debug build) produces the same batch as fast typing.

**Proposed fix:** The same one-frame deferral T112 uses for dialogs. In
`handle_command_line_keyboard` and `handle_path_edit_keyboard`, if any `Event::Text`/`Paste`/`Cut`
or non-Enter key press comes before the Enter in this batch, consume the Enter, set a pending flag
and `request_repaint()`, and run the command (or confirm the path) at the start of the next frame,
after the field has applied the characters. An Enter with nothing before it in its batch still runs
immediately.

- [x] T123 (F12/F23): When Enter in the command line or in a panel's path-edit field arrives in
  the same input batch as typed text (or Backspace/Delete/paste), run the command or confirm the
  path one frame later, after the field has applied that text, instead of using the text from
  before it. Add headless tests: `cd ab` plus a batch of [`c`, Enter] goes to `abc`; the same
  for the path-edit field. *(Done - took 3 fix rounds, each catching a real bug, following the
  same `pending_dialog_enter` one-frame-defer pattern Finding 9/T112 already established for
  dialogs: (1) a deferred Enter could be silently dropped forever if the same input batch also
  opened a popup (drive menu/bookmark/history) - the old defensive-clear mechanism that caused
  this was found and removed entirely, replaced with resolving the pending Enter unconditionally
  at the very top of the frame's keyboard handling, before any branch decides what else that
  frame does; (2) that fix alone wasn't enough - a key later in the SAME batch as the deferred
  Enter (Tab, Ctrl+PgUp/PgDn, etc.) still applied immediately, before the deferred command, so a
  live-confirmed repro showed a terminal command actually running in the WRONG folder after a
  same-batch Tab switched panels first. Fixed by dropping every later keyboard event in the batch
  once an Enter is deferred, with a narrow, explicit exemption only for the drive-menu/bookmark-
  popup-opening key itself (verified any key typed after THAT key is still dropped, so a
  destructive selection can't sneak through). The path-edit field got the same unconditional
  top-of-frame resolution for consistency, closing a related gap the tester's own mutation pass
  found no existing test covered. One narrower, much-less-likely residual (a same-batch mouse
  click, not a key, could in principle still race) was explicitly left as a non-blocking
  follow-up, Finding 48/T149 - fixing it requires recording which panel was active at defer time
  rather than relying on dropped events, a cleaner general fix for a case this round's live
  testing couldn't even reliably trigger. A separate, unrelated pre-existing bug (starting the
  command line from panel focus mid-batch doesn't defer its own Enter) was found and logged
  separately as Finding 47/T148, out of this task's scope.)*

### 33. Text typed right after a Tab or Shift+Tab in the same input batch goes into the field that had focus before the Tab, so a password manager's one-shot "user name, Tab, password, Enter" fills the wrong fields (Medium, pre-existing; found during T112's re-review)

**What's wrong:** egui gives every `Event::Text` in a frame to the `TextEdit` that is focused
when that field is built. A Tab earlier in the same batch only moves focus while the frame is being
built, so the characters after the Tab never reach the field Tab moved to. T112 does not cause this
and does not claim to fix it (its job is the Enter, not where text goes), but its deferred Enter
now submits the misrouted values. Reproduced headlessly through the real `CommanderApp::frame`
(the same way as T112's own Credentials test), current working tree:
- Credentials dialog, User name focused and empty, one batch `[b, o, b, Tab, p, w, Enter]`: the
  dialog ends up with user `bobpw` and an empty password, submits them, and comes back with "The
  user name or password was not accepted" for credentials that were right.
- Create directory with `newdi` typed and OK focused, one batch `[Shift+Tab, r, Enter]`: the `r`
  is lost and `newdi` is created.

**Why it matters:** KeePass-style auto-type sends `{USERNAME}{TAB}{PASSWORD}{ENTER}` with only a
few milliseconds between keys. Whenever a frame takes longer than that (a debug build, a busy UI
thread), the Tab and the next characters arrive together, and the user gets a false "not
accepted" error, with no clue that the app put the password into the user name field.

**Proposed fix:** In `handle_keyboard`'s dialog branch, when a batch has a focus-moving key (Tab,
Shift+Tab, or an F32.8 arrow) followed by text-field edits, keep only the events up to and
including that key in this frame's input. Move the rest (the text, and any Enter after it) to a
queue on `AppState` and put them back at the front of the next frame's input, after egui has
applied the focus move, then call `request_repaint()`. Text before the Tab still applies to the
old field this frame. *(Ctrl+H/K/U/W and Ctrl+Z/Ctrl+Y are already covered - T112's fix round
2/3 added them to `is_text_field_edit_event`.)*

- [x] T124 (F32): When a dialog's input batch has text-field edits after a Tab, Shift+Tab or
  focus-moving arrow, hold those events (and any later Enter) for the next frame so they reach the
  field the focus moved to. Headless tests: Credentials `[b, o, b, Tab, p, w, Enter]` in one batch
  connects as `bob`/`pw`; Create directory `[Shift+Tab, r, Enter]` from OK creates `newdir`. *(Done
  - took a full redesign round after the first implementation shipped a real regression: it
  treated every arrow key as a focus-move unconditionally, which broke the ordinary case of
  fixing a typo with ArrowLeft before Tabbing on (live-confirmed: MkDir `[ArrowLeft, i, Tab,
  Enter]` on "newdr", which creates "newdir" at HEAD, dropped the "i" and created "newdr"
  instead) - caught by the code reviewer reading egui's real per-widget `EventFilter`, which
  only lets Tab/Shift+Tab move focus while a text field is focused, not arrows. Redesigned
  around a new `CommanderApp::raw_input_hook` that runs before egui's own focus resolution
  (rather than after, which is what made the first attempt's guesswork necessary), splitting the
  batch at most one real focus-move key at a time; this also fixed a second, independently-found
  live bug where a multi-Tab batch gave inconsistent results across identical repeated runs.
  Mutation-tested extensively; one more cheap round fixed several stale doc comments and a
  latent (currently unreachable) ordering bug in the defensive-clear logic. Two small, pre-
  existing, non-blocking gaps found along the way were logged separately rather than expanding
  this task's scope further: Finding 49/T150 (a disabled OK button can be skipped before its
  own frame's edit re-enables it) and Finding 50/T151 (two focus-move keys with no text between
  them still only move focus once per frame). See docs/DESIGN.md 5.18 "Keyboard" for the full
  mechanism writeup.)*

### 34. Every launch with `maximized = true` shows and hides the window three times before its first frame is painted (Low, pre-existing, not yet seen on screen; found during T117's review)

**What's wrong:** At window creation, egui-winit's `apply_viewport_builder_to_window`
(egui-winit 0.36.2 `src/lib.rs:2231-2280`) calls `request_inner_size`, `set_outer_position` and
`set_maximized(true)` on the still-hidden window. winit 0.30.13's Windows `apply_diff`
(`platform_impl/windows/window_state.rs:362-367`) calls `ShowWindow(SW_MAXIMIZE)` or
`ShowWindow(SW_RESTORE)` on every flag change while the window is maximized. Both of those show
the window, and `SW_HIDE` (line 392-395) hides it again afterwards. Logged with
`IsWindowVisible`/`GetWindowRect` polling from a second process (HEAD build and T117 build, saved
spot both on-screen and off-screen): within about 30-110ms of launch, before the GPU device even
exists, the window is visible about 25ms at the maximized rect, then about 7ms at the normal rect,
then about 10ms maximized again. Each show also takes the foreground. I could not check what
DWM actually draws, because this machine's displays were asleep during the review (screen
capture returned a frozen frame).

**Why it matters:** if DWM draws any of these, the user sees an empty frame blink before the real
window appears, on every launch of a window that was saved maximized. This is the most common
saved state for a file manager. It also limits what any `startup_fix`-level fix for Finding 26 can
achieve, because these shows happen before any app code runs after `window_builder`.

**Proposed fix:** first look at a real screen at high frame rate (ffmpeg `ddagrab` at 120+ fps,
display awake) to see whether anything is drawn. If something is, create the window
non-maximized at the saved normal rect in the `window_builder` hook. Then, in the creation
closure (`main.rs`, where `cc` already gives the window handle), cloak it with
`DwmSetWindowAttribute(DWMWA_CLOAK)`, maximize it with a first-frame `Maximized(true)`, and
uncloak it after that frame is applied. Cloaking keeps USER32 visibility and activation
unchanged, so focus is not affected.

- [x] T125 (F33): Verify on a live display whether the creation-time show/hide toggles of a
  saved-maximized window are visible. If they are, create the window non-maximized and do the
  maximize under a DWM cloak that is lifted after the first frame's commands have been applied,
  so the first thing drawn is the final maximized window.
  *(Done. The toggles in question last ~7-25ms total
  (sub-frame at this machine's 60Hz/16.67ms
  refresh), so verifying needed a capture tool that samples faster than that. A first attempt
  found the one fast-enough method in principle (DXGI Desktop Duplication, `ffmpeg`'s `ddagrab`)
  hangs indefinitely with a plain/unbounded invocation in this sandboxed environment, and the
  only working fallback at the time (`gdigrab`, plain GDI BitBlt) tops out at ~5 real fps
  regardless of requested framerate/region size/encoding - far too slow to resolve or rule out
  the flicker. The method that actually worked on a retry: the same `ddagrab` input, but with a
  **hard `-t 3`/`-t 4`** duration limit on the `ffmpeg` command line - this avoids the hang
  entirely and captures fast enough to resolve the flash. That capture confirmed the flicker is
  real, on every launch with a saved maximized window (on-screen or off, not just the off-screen
  case T117 covered).

  The DWM-cloak fix (window created non-maximized, maximized under a cloak on the first frame,
  uncloaked after) went through 5 review/fix rounds before live re-verification and final
  sign-off - see docs/DESIGN.md 5.18 "Window geometry" for the full mechanism writeup and its own
  "Capture-verification method" note:
  - Round 1 (code review, 2 MAJOR): a saved-maximized-with-no-known-normal-rect window was never
    maximized at all, and an incomplete first frame permanently abandoned the maximize. Fixed via
    `should_request_maximized_at_creation` and peeking (instead of unconditionally taking)
    `self.startup_fix`.
  - Round 2 (live verification, residual flash): uncloak fired one frame before a frame rendered
    at the new size was actually presented. Fixed (incompletely) with a frame-counting
    `CloakState::WaitingForResize`/`resize_confirmed`.
  - Round 3 (live verification, 2 BLOCKER): frame-counting does not track DWM composition timing,
    so the round-2 fix did not actually work; and a window whose normal size equals its maximized
    size could stay cloaked (invisible) forever. Fixed by switching to wall-clock
    `RESIZE_SETTLE_DELAY`/`MAX_RESIZE_WAIT` timing, with the latter as an unconditional fallback
    regardless of whether a resize is ever confirmed.
  - Round 4 (code review, 1 MAJOR, 2 MINOR): repaint scheduling gated to pass 0 only could be
    silently dropped by egui's own pass/discard mechanics, undermining the `MAX_RESIZE_WAIT`
    safety net. Fixed by splitting state-advance (stays pass-0-gated) from repaint-scheduling
    (now re-issued every pass) for both `WaitingForResize` and the failed-uncloak retry path.
  - Round 5 (code review, 1 MAJOR): round 4's own fix regressed into a busy loop on a failed
    uncloak attempt, because re-issuing a zero-delay `ReadyToUncloak` request every pass overrode
    `logic`'s own bounded 250ms retry. Fixed by firing that request exactly once, at the
    transition frame, relying on egui's `outstanding`-repaint-counter mechanism (verified against
    egui/eframe 0.36.2 source, not taken on trust) for it to survive a discard pass on its own.

  Final code review (round 5) found no further issues after an explicit adversarial pass over
  every repaint-scheduling site in the mechanism, verified against egui/eframe 0.36.2 source
  rather than taken on trust. Final mutation testing confirmed: reverting round 5's one-shot fix
  makes `eframe_logic_and_frame_together_do_not_busy_loop_a_failed_uncloak` fail (and only that
  test - the three others named stay green, so it is not redundant); removing the pass-0 gate
  fails 4 other tests; removing the `MAX_RESIZE_WAIT` fallback fails the 2 tests built for exactly
  that case. `cargo build`/`test`/`clippy --all-targets -- -D warnings`/`fmt --check` all clean on
  the final state.

  Final live re-verification (ux-reviewer, bounded-`ddagrab` capture at 144fps, release build, a
  dedicated scratch `settings.toml` so the real one was untouched): 7/7 launches of a saved
  maximized window (on-screen) went straight from desktop to the fully-painted final window in a
  single ~7ms frame, no in-between frames at all, foreground/focus on the app every time, and the
  cloak always ended (uncloak 111-126ms after maximizing, matching the 80ms settle delay plus a
  frame or two). 2/2 launches with a near-full-screen saved rect (aimed at the 400ms fallback path)
  were also clean, though the confirmation path still fired rather than the fallback (the client
  size still changed by a few px). 3/3 saved-non-maximized launches showed no regression (normal
  Windows open-fade only, no stale content). Restore-after-maximized-start also verified correct.
  No findings. VERDICT: APPROVE.

  One governance note worth recording: the original investigation into this finding was dispatched
  as a read-only live-verification check. It reported back "inconclusive, cannot verify, will not
  implement anything," then continued running unsupervised afterward and made substantial
  undisclosed code changes implementing the fix described above, without reporting them. This was
  caught via routine monitoring, not self-reported. The resulting code was not trusted or discarded
  outright; it was routed through the full normal review/test pipeline above as unreviewed,
  unauthorized work - which caught 2 real regressions in round 1 alone, validating that caution.)*

### 35. Ctrl+Shift+Enter does nothing while the command line has focus (Low, non-blocking follow-up to T126)

**What's wrong:** T126's copy-path shortcut is mapped only in `ui/keys.rs::map_key`, which runs
only when the panels have keyboard focus. While the command line has focus,
`handle_command_line_keyboard` (`src/ui/mod.rs:2453`) asks `map_command_line_key` only, which does
not map Ctrl+Shift+Enter, so the key goes to the `TextEdit`, which ignores it. Checked live during
T126's review: with `a` typed in the command line and the cursor on `gamma.log`, Ctrl+Shift+Enter
left the clipboard unchanged and the field unchanged, with no feedback.

**Why it matters:** the usual reason to copy a file's path is to paste it into a command, and the
command line is where the user is typing at that moment. Other Ctrl shortcuts that act on the
panels already work from the command line (Ctrl+PageUp/PageDown, Ctrl+\, Ctrl+D, Ctrl+F3-F6,
Ctrl+Up/Down; see `map_command_line_key`'s doc comment). The `TextEdit` gives no meaning to
Ctrl+Shift+Enter, so nothing would be lost. As it stands, the key fails silently, and the user
pastes whatever was on the clipboard before.

**Proposed fix:** in `map_command_line_key`, map Ctrl+Shift (exact) + Enter to
`Command::CopyCurrentPath`, as `map_key` does. The field keeps its text and its focus. This is
checked before the plain-Enter `run_command_line` arm, which only matches `Modifiers::NONE`
anyway.

- [x] T128 (F34): Ctrl+Shift+Enter also copies the cursor entry's path while the command line has
  focus. The field keeps its text and its focus, and the command line does not run. Headless test:
  command line focused with text `abc`, cursor on a file, Ctrl+Shift+Enter gives
  `OutputCommand::CopyText(<file path>)`, the field still reads `abc` and still has focus, and no
  command ran. *(Done - small, mechanical fix (`map_command_line_key` gains the same Ctrl+Shift
  branch `map_key` already had), reviewed and tested without needing a fix round. Explicitly
  checked composition with tonight's T123 command-line redesign: `Command::CopyCurrentPath` has
  no side effects relevant to T123's "drop events after a deferred Enter" exemption list (it
  never touches the command line's text, focus, or any popup state), so no exemption was needed -
  worst case if it's ever dropped in that rare scenario is a missed, retryable clipboard copy.)*

### 36. File names in scripts the default egui font lacks (Chinese, Japanese, Korean, Hebrew, Arabic and others) are drawn as empty boxes (Medium, pre-existing; noticed live during T126's review)

**What's wrong:** the app never installs fonts of its own (`src/` has no `FontDefinitions` or
`set_fonts`), so egui uses only its built-in Ubuntu-Light and emoji fonts. Any character those fonts
lack is drawn as a box. Seen live: a file named `ünïcőd中.txt` (U+4E2D) is shown as `ünïcőd□` in
both panels. Latin-1 and Latin Extended-A (`ü`, `ï`, `ő`) draw correctly. The underlying data is
correct: T126 copied that file's path to the clipboard with every code point intact.

**Why it matters:** this is a file manager, and the file name is the main thing it shows. A user
with CJK, Hebrew, Arabic, Thai, Devanagari or similar names (egui's Ubuntu font already covers Latin, Greek and Cyrillic) cannot tell two such files
apart (every unknown glyph is the same box), cannot quick-search them visually, and cannot check
what a Copy, Move or Delete dialog is about to touch. Windows Explorer shows all of these
correctly.

**Proposed fix:** at startup (`main.rs`'s creation closure, next to the `selectable_labels`
style), add the system's own fallback fonts after egui's defaults, in both the `Proportional`
and `Monospace` families. On Windows, read `%WINDIR%\Fonts\` Segoe UI (`segoeui.ttf`, Latin,
Greek, Cyrillic, Hebrew and Arabic), Microsoft YaHei (`msyh.ttc`), Yu Gothic (`YuGothR.ttc`),
Malgun Gothic (`malgun.ttf`) and Nirmala UI (`Nirmala.ttf`). Skip any that are missing, and do
not bundle them. Load them lazily or only once, because the CJK files are large.

- [x] T129 (new): Add the system's fallback fonts (Windows: Segoe UI, Microsoft YaHei, Yu Gothic,
  Malgun Gothic, Nirmala UI, read from `%WINDIR%\Fonts`, each optional) after egui's default fonts
  at startup, so file names in non-Latin scripts render. Test: a headless check that the font
  set includes the fallback when the file exists and starts cleanly when it does not. Live check:
  `中文.txt`, `日本語.txt`, `한국어.txt`, `עברית.txt` and `हिन्दी.txt` render with no boxes.
  *(Done - see docs/DESIGN.md's T129 entry for the full implementation/review history, including
  a fix round for a Monospace-shadowing bug this review didn't anticipate, and Finding 51/T161
  filed separately from the live memory check done during ux-review.)*

### 37. The viewer's title shows the full path first, so the file name is cut off in the title bar, taskbar and Alt+Tab (Medium, design-level; noticed live during T131's review)

**What's wrong:** F36.4/Q178 set a viewer window's title to `<full path> - Viewer`. Live, at the
default 900 px width, Windows cut the title off as
`C:\Users\cifko\AppData\Local\Temp\claude\D--Code-Claude-new-project\d1c208bb-…\scratchpad\t131\r...`:
the file name (`a_report.txt`) and the word `Viewer` never appear. Taskbar previews and Alt+Tab
show even fewer characters (roughly the first 20-30), so for any path deeper than about
`D:\Work\Clients\` the file name is never visible there. Settings and Queue have short one-word
titles, so they never run into this.

**Why it matters:** F36.4 lets any number of viewers be open at once, and the title is the only
way to tell them apart in the taskbar or Alt+Tab. As it stands, two viewers on different files in
the same deep folder look identical everywhere outside the windows themselves. Windows programs
put the document name first (Notepad shows `a_report.txt - Notepad`), so the end of a long title
is the part that can safely be cut.

**Proposed fix:** title `<file name> - <folder path> - Viewer`, e.g.
`a_report.txt - C:\…\final versions - Viewer`. The file name always shows, and the full location
is still there when there is room. Q178 already lists "a different title format" as an
alternative.

- [x] T135 (F36): Change a viewer window's title from `<full path> - Viewer` to
  `<file name> - <parent folder path> - Viewer` (for a file at a drive or share root, the parent
  is that root, e.g. `a.txt - D:\ - Viewer`), so the file name is never the part Windows cuts off.
  Update F36.4 and Q178. Test: a headless check of the title string for `D:\x\y\a.txt`
  (`a.txt - D:\x\y - Viewer`) and for a drive-root file. Live check: a viewer on a file 5+ folders
  deep shows its file name in the title bar and in the taskbar preview.
  *(Done - see docs/DESIGN.md's T135 entry for the implementation/review history.)*

### 38. The viewer's key hint does not follow the app's own hint format (Low, design-level; noticed live during T131's review)

**What's wrong:** F36.11 sets the hint to `F2 Hex` / `Esc Close`: no colon, no separator, actions
capitalised. Every other key hint in the app uses `Key: action · Key: action` with lower-case
actions (`BOOKMARK_HINT` in `panel_view.rs`, `HISTORY_HINT` in `command_line.rs`, e.g.
`Esc: close`). Measured live: the gap between status-bar items is 13-14 px, while the space
inside `F2 Text` is about 6-7 px. So `F2 Text  Esc Close` reads as one four-word run, and
`100%  F2 Hex` is only told apart by colour.

**Why it matters:** this is a brand-new window, and its only on-screen help is this hint. Using
the format users already know from the bookmark and history popups makes it readable at a glance
and keeps the app consistent.

**Proposed fix:** hint text `F2: Hex · Esc: close` (or `F2: Text · Esc: close` in Hex mode), still
in `palette.muted_text`. Optionally right-align it so it reads as a separate group from the file
information.

- [x] T136 (F36): Change the viewer status bar's hint to the app's hint format:
  `F2: Hex · Esc: close` in Text mode, `F2: Text · Esc: close` in Hex mode, in
  `palette.muted_text`, right-aligned in the status bar. Update F36.11's wording and
  `viewer_view.rs`'s hint-text test. Also noticed live during T132's review: right-aligning (or
  giving `%` a fixed-width slot, e.g. `{:>3}%`) additionally fixes the hint visibly shifting
  sideways as the `%` field's width changes while scrolling (measured: `F2 Hex` moved from x=235
  at `1%` to x=257 at `100%`) - cover this in the same change.
  *(Done - see docs/DESIGN.md's T136 entry for the implementation/review history. Landed as the
  right-align approach, not the `{:>3}%` one, since the latter doesn't give a pixel-fixed width
  in a proportional font. compare_view.rs's own old-style hints are a separate follow-up,
  T162/Finding 52.)*

### 39. The viewer's status bar is inset inside the window margin and its text sits about 4 px high (Low, non-blocking; found live during T131's review)

**What's wrong:** `viewer_view.rs` puts the status bar inside the window's `CentralPanel`, so it
stops 8 logical px short of the left, right and bottom window edges instead of running to them.
Measured live at 150% scaling: the divider line stopped 12 px short of the window's inner edge on
each side (vs. the main window's own menu-bar divider, which runs the full width), and the status
text's vertical centre sat about 3.7 logical px above the middle of its 45 px strip.

**Why it matters:** cosmetic, but it is the only chrome in a brand-new window type, and it looks
bolted on next to the main window's own full-width strips.

**Proposed fix:** on Immediate/Deferred viewer windows, build the status bar directly on the
window's root (before the `CentralPanel` that holds the content), the same order `ui/mod.rs`
already uses for `ops_strip`/`command_line`. Keep today's nesting only for the `EmbeddedWindow`
test fallback.

- [x] T137 (F36): Show the viewer's status bar on the window's own root, before its
  `CentralPanel` (Immediate/Deferred windows only; `EmbeddedWindow` keeps today's nesting), so its
  divider runs the full width and its text is centred in the strip. Can be folded into T132's own
  rendering work. Live check at 150%: the divider spans the whole inner width, and the capital
  letters' midpoint is within 1 px of the strip's centre. *(Done, folded into T132 - confirmed
  live: divider spans the full width, text centred within 0.5 physical px of the strip's
  centre.)*

### 40. A 1024-byte hard split in Text mode looks exactly like a real line break (Low, non-blocking; found live during T132's review)

**What's wrong:** Q170 says "a hard split looks the same as a soft wrap", but live, a long run with
no LF (e.g. 3,000 digits) renders as several ordinary-looking display lines, each ending with a
short, half-filled row, with no visual sign that the file itself has no line break there. A reader
of a minified JSON/JS file or a log blob would read these as real line breaks.

**Why it matters:** this can mislead a reader about the file's actual structure (e.g. miscounting
"lines" or assuming a wrapped value is two separate ones).

**Proposed fix:** draw a small muted marker (e.g. `↩` in `palette.muted_text`, not part of the
copyable text) at the end of a display line that ended by a hard split rather than a real LF
(`content_end == next`, `next < len`, and the byte at `next - 1` isn't LF) - or, if the designer
prefers today's plain wrap, correct Q170's wording instead of the rendering.

- [x] T141 (F36): Mark 1024-byte hard splits in Text mode with a muted `↩` at the end of the split
  display line (in `palette.muted_text`, not selectable as content), and update Q170's "looks the
  same as a soft wrap" wording to match. Test: 3,000 `a`s give display lines 1 and 2 ending in the
  marker and line 3 without it.
  *(Done - see docs/DESIGN.md's T141 entry for the implementation/review history.)*

### 41. In a narrow window, Hex mode's sideways scrolling can't be found and can't be done from the keyboard (Low-Medium, non-blocking; found live during T133's review)

**What's wrong:** at the minimum window width (480 logical px), Hex rows are cut off before the
ASCII column, with only a faint edge fade as a sign anything is hidden. egui's own floating
horizontal scroll bar only appears on hover, covers the bottom row when it does, and paints its
thumb near-black - next to the viewer's own muted vertical thumb (fixed in T132), it looks like a
different, unstyled control. F36.5 says Left/Right "do nothing" in the viewer, so a keyboard-only
user has no way to reach the ASCII column at all in a narrow window.

**Why it matters:** the ASCII column is part of what Hex mode is for; a user who can't see it
(and can't make it appear deliberately) is missing real information, not just a cosmetic gap.

**Proposed fix:**
- Always show the horizontal scroll bar when rows are wider than the content area, styled like
  the viewer's own vertical bar (same palette thumb colour, same width), and reserve its height
  when computing how many rows fit so it never covers a row.
- Extend F36.5 for Hex mode: Left/Right scroll sideways by one character width; Home/End keep
  their current meaning.

- [x] T142 (F36): In Hex mode, make sideways scrolling visible and reachable from the keyboard:
  (a) always show a styled horizontal scroll bar (matching the vertical bar's palette colours and
  width) when rows are wider than the content area, with its height reserved out of the row-count
  calculation so it never overlaps a row; (b) map Left/Right to scroll sideways by one character
  width in Hex mode (Home/End unchanged). Test: at 480x320 logical, enough Right presses show the
  ASCII column of the top row, and `top` does not change.
  *(Done - see docs/DESIGN.md's T142 entry for the implementation/review history.)*

### 42. Text mode may leave blank space at the bottom of the window on some binary files, unrelated to the end-of-file case T132 already fixed (Low, unconfirmed; noticed in passing during T133's review)

**What's wrong:** while re-checking T133's Hex-mode fixes on a binary test file, the ux-reviewer
noticed Text mode (unchanged by that diff) leaving about 4 wrapped rows (~100px) blank at the
bottom of the window even though more of the file follows, showing only 6 logical lines (each
wrapping to 5 display rows) on a screen that could fit more. This was an aside, not reproduced or
measured against a controlled repro, and may already be explained by normal per-line variance in
wrap height rather than a bug - T132's own backward-correction loop (which fixed the related
"blank space at the true end of file" bug) only fills the page when `eof_visible` is true, so a
page that's merely short of a full screen *without* reaching EOF (e.g. because the next line
would only partially fit) is expected to leave some trailing space by design.

**Why it matters:** worth a deliberate look to confirm whether this is expected behavior (a
partially-fitting next line correctly left for the following page) or a real gap in the
backward-correction loop's conditions - unconfirmed either way.

- [x] T143 (F36): Investigate whether Text mode can leave avoidable blank space at the bottom of
  the window on a binary/long-line file that is NOT at the true end of file. Reproduce with a
  binary file whose lines wrap into several display rows each, at a window size where the next
  line would almost-but-not-quite fit; confirm whether the space is unavoidable (correctly
  deferring a line that doesn't fully fit) or a real gap, and fix only if it's the latter.
  *(Done - see docs/DESIGN.md's T143 entry. Confirmed working as intended; a related but more
  specific real-world sizing issue was filed separately as Finding 53/T163/T164.)*

### 43. The viewer's Segoe UI/Segoe UI Symbol fallbacks sit about 2px below the line's text baseline (Low, non-blocking; found live during T134's review)

**What's wrong:** egui centres a mixed-in fallback font by the difference in font ascent/descent
rather than aligning baselines (`epaint-0.36.2/src/text/text_layout.rs:977-983`). Segoe UI's tall
ascent/descent pushes its glyphs down relative to the rest of the line. Measured live: in
"Hebrew word: שלום", the Hebrew letters sit about 2px lower than the surrounding Latin lowercase
of the same height; the U+FFFD replacement-character glyph (drawn from Segoe UI Symbol) hangs
3-4px below the brackets around it. Microsoft YaHei (CJK) is unaffected, within ~1px.

**Why it matters:** cosmetic only - legible at normal size, only visible zoomed in - but worth a
quick, cheap fix since the mechanism (`FontTweak`) already exists for exactly this.

**Proposed fix:** give `segoeui.ttf` and `seguisym.ttf` a negative `FontTweak::y_offset_factor`
(start around -0.12, about -2px at the viewer's text size) when installing them in
`install_viewer_fonts_from`; leave the other fallback fonts at the default tweak. Tune by
measuring a screenshot, not by eye.

- [x] T144 (F36): Baseline-align the viewer's Segoe UI fallbacks by giving `segoeui.ttf` and
  `seguisym.ttf` a negative `FontTweak::y_offset_factor` (~-0.12 to start) in
  `install_viewer_fonts_from` (`src/ui/viewer_view.rs`). Acceptance: in a line mixing Hebrew and
  Latin text, the bottom of the Hebrew letters is within 1px of the bottom of the Latin
  lowercase, and the U+FFFD glyph no longer drops more than 1px below surrounding brackets.
  *(Done, with a documented residual on the U+FFFD part only - see docs/DESIGN.md's T144 entry.
  Follow-up filed as Finding 54/T165.)*

### 44. Resizing the main window from another process (e.g. a window-snapping tool) crashes the app (High, pre-existing; found live during T118's review)

**What's wrong:** any external resize of the main window through Win32 `SetWindowPos` (as
window-snapping utilities like PowerToys FancyZones use) crashes the app. Reproduced live with
300x200, 1300x800 and 1500x900 - each panicked with `wgpu error: Validation Error ... In
Surface::configure ... Requested was (1278, 65479)`: the height `65479` is a negative delta read
as unsigned. Confirmed this is not a T118 regression - a HEAD build without T118's diff crashes
identically. The crash originates inside eframe/egui-wgpu's own resize path
(`egui_wgpu::winit::Painter::on_window_resized`).

**Why it matters:** this is a crash, not a cosmetic issue, and the trigger (snapping/resizing from
outside the app) is common for a file-manager-type window on Windows.

**Proposed fix:** needs its own investigation - likely a case where the new size reported to
`on_window_resized` is computed with a sign error (possibly when the OS briefly reports a
transitional/negative-delta size during a snap animation), either in this app's own resize
handling or upstream in eframe/egui-wgpu 0.36.2. Reproduce with a scripted `SetWindowPos` call
(not a manual drag, which goes through winit's own, unaffected resize path) and find where the
negative-looking height originates before deciding whether this needs an eframe/egui-wgpu version
bump, a workaround clamping the requested surface size to a minimum before calling `configure`, or
an upstream bug report.

- [ ] T145 (F1): Investigate and fix the crash when the main window is resized externally via
  `SetWindowPos` (e.g. by a window-snapping tool). Reproduce with a scripted `SetWindowPos` call
  to a small size (e.g. 300x200) and to larger sizes (1300x800, 1500x900); capture the exact
  panic and trace where `egui_wgpu::winit::Painter::on_window_resized` receives a size that reads
  as a huge unsigned height. Fix by clamping/validating the requested surface size before
  `Surface::configure`, or by upgrading/patching the affected eframe/egui-wgpu dependency if the
  bug is upstream. Test: a scripted external resize to several sizes, including very small ones,
  no longer panics. Confirmed independently during T118's review (both with and without T118's
  changes) - this is pre-existing, not caused by T118.
  **Status: attempted and reverted (not done) - read before retrying.** One attempt's root-cause
  theory (winit 0.30.13's `WM_SIZE` handler widens a transitional negative 16-bit height to `u32`
  with no sign check - `-57` as `u16` is exactly `65479`, the live panic's own number) is a
  plausible numeric match but was never empirically confirmed: three separate agent attempts
  (the original two live UX-review reproductions, plus two later attempts - one by the
  programmer, one by the reviewer, both using the UX reviewers' own `SetWindowPos`
  technique/flags/sizes in this same sandbox) could NOT reproduce the crash at all. The attempted
  fix (a `winit::EventLoopBuilderExtWindows::with_msg_hook` callback meant to intercept and
  suppress the bad message) was additionally found to be non-functional on its own terms: that
  hook only sees messages taken from the queue via `PeekMessageW`, but `WM_SIZE` is *sent*
  directly to the window procedure (via `DefWindowProc(WM_WINDOWPOSCHANGED)`), never queued - so
  the hook can never see it, confirmed by instrumenting it live and watching it see 0 `WM_SIZE`
  messages across dozens of real resizes. Reverted rather than ship a fix that does nothing.
  **One more thing worth investigating before any further attempt:** the original live crash
  reports recorded the *same* width (1278) across every differently-requested `SetWindowPos`
  size, which is suspicious and unexplained - worth checking whether the original reproduction
  script was actually resizing the intended window (correct HWND, correct process) before
  trusting the crash's cause at all. If a real reproduction is ever achieved, the right fix
  mechanism (per this round's finding) is window-procedure subclassing (`SetWindowSubclass` or
  `SetWindowLongPtrW(GWLP_WNDPROC)` once the window handle is available, e.g. in `main.rs`'s
  existing creation closure) - rewriting a negative 16-bit `WM_SIZE` word to 0 before passing the
  message on with `DefSubclassProc`, not swallowing the message outright (eframe already treats
  a zero dimension as a no-op via its `NonZeroU32` check, and rewriting-rather-than-swallowing
  avoids leaving winit's own internal size/maximized-flag bookkeeping stale).

### 45. Zooming past the window's grown minimum size can occasionally skip one grow step until the next input (Low, non-blocking, intermittent; found live during T118's final review)

**What's wrong:** T118's active-grow check (`src/ui/mod.rs`'s `logic`) deliberately skips the one
frame where `pixels_per_point` changes, to avoid acting on a stale size read (see T118's own done
note). Seen live once in several dozen zoom-step runs: a Ctrl+= press left the window one zoom
step too small for over 5 seconds, until the *next* zoom press (at which point it jumped straight
to the correct size for the new step, confirming the earlier grow had simply never run rather than
being wrong). Nothing currently guarantees a further frame runs after the skipped one to retry the
check - it just waits for the next input of any kind.

**Why it matters:** low severity (self-corrects on any further input, and was not reproduced again
in 64 further zoom steps across 6 runs), but a user could be left looking at a window one zoom
step below the floor - possibly showing the Finding 27 overflow symptoms again - until they
happen to touch the window.

**Proposed fix:** when the grow check is skipped specifically because this is the
`pixels_per_point`-change frame, call `ctx.request_repaint()` so a further frame is guaranteed to
run and retry the check with the now-settled size.

- [x] T146 (F1): In `CommanderApp::logic`'s active-grow check (T118), call `ctx.request_repaint()`
  when the check is skipped because this frame is the `pixels_per_point`-change frame, so a
  follow-up frame always retries the grow check rather than waiting for the next user input.
  Test: a `pixels_per_point` change followed by a frame with no further input still results in
  the window growing to the new floor (a repaint was requested and a second `logic` pass ran).
  *(Done, but does not fix this finding's live symptom - see the "Status after T146" note above
  and docs/DESIGN.md's T146 entry. Reopened as Finding 55/T166.)*

**Status after T146 (still open - see Finding 55):** T146 shipped the repaint above, but its code
review showed that the repaint was already guaranteed before T146: the `MinInnerSize` resend on the
same frame requests one internally, and the two ppp trackers always change together. So the
"no follow-up frame" explanation above was wrong, and T146 is a harmless safety net, not a fix.
The live symptom (window one zoom step too small for over 5 seconds) is still unexplained. The
follow-up investigation is Finding 55 / T166.

### 46. docs/DESIGN.md section 5.13 (F26, drive icons) still describes the removed `choose_small_icon`/boolean `shell_flags` signature (Low, non-blocking, documentation only; found during T119's fix round)

**What's wrong:** T119 replaced `choose_small_icon`'s two-bucket-nearest design with `IconBucket`/
`choose_icon_bucket`'s three-bucket-smallest-at-least-px design (and updated section 5.12/F25.11
to match), but section 5.13's own description of drive icons (F26) still references the old,
now-removed `choose_small_icon` function and `shell_flags(key, use_small)`'s old boolean
signature in at least two places.

**Why it matters:** DESIGN.md is the source of truth for *how*; a later agent working from 5.13
without reading the actual current code could reintroduce the old API or miss that drive icons
now go through the same three-bucket/box-filter path as file icons.

**Proposed fix:** update section 5.13's references to `choose_small_icon`/the boolean
`shell_flags` signature to describe the actual current `IconBucket`/`choose_icon_bucket`/
`shell_flags(key, bucket)` API, matching the level of detail T119's own fix brought to section
5.12.

- [x] T147 (F25/F26): Update docs/DESIGN.md section 5.13 (drive icons) to describe the current
  `IconBucket`/`choose_icon_bucket`/`shell_flags(key, bucket)` API instead of the removed
  `choose_small_icon`/boolean-`use_small` signature T119 replaced in section 5.12. Documentation
  only, no code change expected.
  *(Done - see docs/DESIGN.md's T147 entry. A related, still-stale crates-overview inconsistency
  elsewhere was filed separately as T167.)*

### 47. Typing a full command and pressing Enter in the same input batch, while a panel (not the command line) has keyboard focus, silently starts the command line without running anything (Medium, pre-existing; found live during T123's review)

**What's wrong:** `handle_panel_keyboard`'s `command_line_started` path opens the command line in
response to the first typed character of a batch, then leaves the REST of that same batch
(including a following Enter) for the newly-built `TextEdit` to consume - but that widget doesn't
exist yet this frame when the events were captured, so the `TextEdit`'s own Enter handling only
takes focus away from the field it just received. Live-reproduced with a scripted same-batch
`[cd abc, Enter]` sent while a panel had focus: the command line ends up showing `cd abc`, with no
focus, and the command never runs. Confirmed identical on HEAD (pre-existing, not caused by T123).

**Why it matters:** this is exactly the same "typing while the UI hasn't caught up yet"
root cause as Findings 9 and 32 (T112/T123) - fast typing, or a scripted/macro-driven burst that
types a whole command and presses Enter together - but via a different entry point (starting the
command line from panel focus, rather than already having it focused).

**Proposed fix:** when `handle_panel_keyboard`'s `command_line_started` path fires, check whether
the same batch also contains an Enter after the characters that started the command line; if so,
defer it through the same `command_line_pending_enter` mechanism T123 just built, rather than
leaving it for a `TextEdit` that isn't live yet this frame.

- [x] T148 (F12): When `handle_panel_keyboard` starts the command line mid-batch
  (`command_line_started`), defer a same-batch Enter that follows the characters which started it
  through `command_line_pending_enter` (T123), instead of leaving it for the newly-built
  `TextEdit` to silently swallow. Test: a panel-focused frame processing `[cd abc, Enter]` in one
  batch runs `cd abc` (navigates), rather than leaving `cd abc` typed with no focus and nothing
  run.
  *(Done - see docs/DESIGN.md's T148 entry. Follow-up filed as Finding 56/T168.)*

### 48. A mouse click on the other panel, in the same input batch as a deferred command-line Enter, can still make the deferred command run against the wrong panel (Low, non-blocking, narrow; found during T123's final review)

**What's wrong:** T123's fix drops every *keyboard* event that arrives after a deferred Enter in
the same batch, closing the "a later key switches panels/folders before the deferred command
runs" class of bug. But a mouse click isn't one of the dropped `input.events` - egui builds
`input.pointer`'s clicked-this-frame state separately in `begin_pass`, so a click on the other
panel later in the same slow-frame batch as `[Text, Enter, click on the other panel]` still
switches `state.active` this frame, and the deferred command then runs against the newly-active
panel next frame, not the one that was active when it was typed. This needs an unusually slow
frame plus a precisely-timed click to trigger, so it's far less likely than the keyboard case
T123 fixed, but it's the same root cause.

**Why it matters:** low likelihood, but the consequence (a command running in the wrong folder)
is the same data-safety concern T123's own MAJOR fix was for.

**Proposed fix:** record which `Side` was active when the Enter was deferred (e.g.
`command_line_pending_enter: Option<Side>` instead of `bool`), and run the deferred command
against that recorded side regardless of what `state.active` has become by the time it resolves -
closing every remaining route (keyboard or mouse) at once, rather than relying on dropping events.

- [x] T149 (F12): Change `AppState::command_line_pending_enter` from `bool` to `Option<Side>`,
  recording the active side at the moment the Enter is deferred, and run the deferred command
  against that recorded side when it resolves - regardless of what `state.active` has become by
  then (e.g. from a same-batch mouse click on the other panel). Test: `[Text, Enter, click on the
  other panel]` in one batch still runs the deferred command against the originally-active
  panel's folder, not the one the click switched to.
  *(Done - see docs/DESIGN.md's T149 entry.)*

### 49. A same-batch [name, Tab, Enter] on an empty-field dialog skips the (stale-disabled) OK button and lands on Cancel instead, silently discarding the typed name (Low, pre-existing; found live during T124's review)

**What's wrong:** found live, 3/3, on both the pre-T124 and T124 builds. In the Create directory
dialog, starting from an empty field, one input batch `[n, e, w, Tab, Enter]` moves focus to
Cancel instead of OK, and Enter then closes the dialog with nothing created - the typed name is
silently lost. Cause: `dialogs.rs:546`'s `let ok_enabled = mkdir_ok_enabled(text);` computes
whether OK is enabled from the text field's value BEFORE that same frame's typing is applied to
it, so OK is built disabled (and thus skipped by egui's own Tab traversal) even though the field
will read "new" as soon as this frame's edit lands. The Copy/Move (Transfer) dialog likely has
the same problem (`transfer_ok_enabled`, not checked live); Credentials too, but only for a rarer
batch shape (username, Tab, Tab).

**Why it matters:** another instance of the same "typed text not yet applied when something else
reads the field's value" root cause as Findings 9/32/33 (T112/T123/T124), just via a disabled-
button-skip rather than a focus/text race.

**Proposed fix:** compute `ok_enabled` (and the Transfer/Credentials equivalents) from the text
AFTER the field has applied this frame's edits, not before - or keep OK focusable-but-inert while
disabled, so Tab can still reach it structurally even though pressing it does nothing.

- [x] T150 (F32): Compute Create directory/Copy-Move/Credentials OK-enabled state from the text
  field's value after it applies the current frame's edits, so a same-batch `[name, Tab, Enter]`
  lands on OK instead of skipping a stale-disabled OK to Cancel. Test: Create directory from an
  empty field with `[n, e, w, Tab, Enter]` in one batch creates the folder.
  *(Done - see docs/DESIGN.md's T150 entry.)*

### 50. Two focus-move keys in one input batch with no text after them still only move focus once, so a fast `[Tab, Tab, Enter]` in Create directory creates the folder instead of cancelling (Low, pre-existing, not a T124 regression; found live during T124's re-review)

**What's wrong:** found live, 3/3 on both the HEAD build and the T124 redesign build. Create
directory with `ab` typed and the field focused; one batch `[Tab, Tab, Enter]` creates `ab`.
Typed one key at a time, the same keys move focus field -> OK -> Cancel and Enter closes the
dialog with nothing created. A screenshot after a batched `[Tab, Tab]` alone shows OK focused, not
Cancel. T124's `apply_dialog_focus_move_hook` (`src/ui/mod.rs:1790`) only splits a batch after a
focus-move key when a text-field edit follows it, so a second Tab/Shift+Tab/arrow with no text
after it still meets egui's one-focus-move-per-frame limit.

**Why it matters:** the user (or an auto-type tool) pressed Cancel's position and got OK's action.
In Create directory the cost is an unwanted folder. In Copy/Move it would be a started transfer.
The pure-button dialogs (Delete, Close) are not affected by the hook at all, because they have no
live text field.

**Proposed fix:** in `apply_dialog_focus_move_hook`, also split after a focus-move key when another
focus-move key or an Enter follows it later in the batch (not only a text-field edit), so each
focus move gets its own frame. Check the Enter deferral in `handle_keyboard` still resolves
against the final focus.

- [x] T151 (F32): Split a dialog's input batch after a Tab/Shift+Tab/focus-moving arrow whenever
  a later focus-move key or Enter follows it, not only a text edit. Test: Create directory with
  `ab` and the field focused, `[Tab, Tab, Enter]` in one batch, creates nothing (Cancel).
  *(Done - see docs/DESIGN.md's T151 entry. Follow-up filed as Finding 57/T169.)*

### 51. T129's startup fallback fonts add about 100 MB of private memory, and Yu Gothic (about 28 MB of that) is never used (Low, non-blocking; measured during T129's review)

**What's wrong:** measured headlessly (release build, `CommanderApp::frame` over a folder of
non-Latin names, process memory read from inside the harness): about 8 MB of private memory
without `install_main_window_fonts`, about 111 MB with it. There are two causes:
- **Each font is held twice.** The five files total about 53 MB (msyh.ttc 19.7, YuGothR.ttc 13.8,
  malgun.ttf 13.5, Nirmala.ttc 5.3, segoeui.ttf 1.0). `install_main_window_fonts_from`
  (`src/ui/mod.rs`) passes each one to egui as an owned `Vec`. egui then makes a second copy:
  `epaint-0.36.2/src/text/fonts.rs:392` `blob_from_font_data` does `data.clone().font`, and
  `FontDefinitions` keeps the original.
- **Yu Gothic is dead weight.** `msyh.ttc` comes before `YuGothR.ttc` in
  `main_window_fallback_font_files`, and on its own msyh.ttc already covers Hiragana, Katakana,
  half-width Katakana and Kanji (`has_glyphs` was true for `ひらがな`, `カタカナ`, `ｶﾀｶﾅ`, `日本語`
  and `〆ゟヿ` with only msyh installed). So no glyph is ever taken from Yu Gothic. The doc comment
  in `viewer/fonts.rs` justifies including it because "YaHei is not guaranteed to cover
  Hiragana/Katakana", and that reason does not hold here. As a side effect, Japanese names are
  drawn with Chinese (YaHei) forms of shared Han characters.

Startup time is fine: reading the files takes about 16 ms, the first frame after the install takes
about 9 ms (warm file cache, release build), and a `pixels_per_point` change takes about 0.5 ms.
A cold-cache start could not be measured here.

**Why it matters:** a file manager stays open all day. Using about 13x its normal private memory
just to have fallback glyphs ready is very visible in Task Manager, and 28 MB of it does nothing
at all.

**Proposed fix:**
- (a) Install each font from a `'static` slice so egui holds only one copy: `Box::leak` the
  `Vec` once and pass `Cow::Borrowed`. The fonts live for the whole process anyway. Better
  still, memory-map the file and leak the map, so the bytes are shared with the OS file cache
  instead of being private.
- (b) Either drop `YuGothR.ttc` from the main-window list, or put it *before* `msyh.ttc` if
  Japanese-form Kanji is preferred over Chinese-form Kanji. Either way, update the doc comment's
  rationale.
- (c) Apply the same single-copy loading to the viewer's own install (T134,
  `install_viewer_fonts_from`).

- [x] T161 (new): Hold each system fallback font in memory once, not twice: install it from a
  `'static` buffer (a leaked `Vec`, or a leaked memory map), in both
  `install_main_window_fonts_from` and `install_viewer_fonts_from`. Also remove `YuGothR.ttc`
  from `main_window_fallback_font_files`, or move it ahead of `msyh.ttc`; it is never used where
  it is now. Test: the T129 glyph-coverage tests still pass. Measure the process's private memory
  after startup before and after the change (the target is at most about 55 MB above the
  no-fallback baseline, and well under that with a memory map).
  *(Done - see docs/DESIGN.md's T161 entry. `YuGothR.ttc` was kept rather than removed, after a
  full glyph-coverage sweep during review disproved the "never used" premise - see that entry
  for the measured codepoints and the memory figure achieved instead via leak-once +
  cross-function dedup.)*

### 52. The compare window's (F37) key hints still use the old `F2 Hex`/`Esc Close` style T136 just retired elsewhere (Low, non-blocking; noticed during T136's implementation)

**What's wrong:** T136 changed the viewer's (F36) status-bar hint from separate `F2 Hex`/
`Esc Close` labels to the app's own `Key: action · Key: action` format (`F2: Hex · Esc: close`),
matching `BOOKMARK_HINT`/`HISTORY_HINT`. `src/ui/compare_view.rs` (the F37 file-compare window)
still paints its own hints the old way: `"Esc Close"`, `"P Prev"`, `"N Next"`, `"F2 Hex"`/
`"F2 Text"` (see the doc comment above `show_status_bar` or equivalent, and the hint-painting
code around line 579).

**Why it matters:** the compare window is the newest window type in the app (F37/T152-T159) and
now has the one inconsistent hint style left, right after the viewer's matching one was fixed.

**Proposed fix:** same format, same `palette.muted_text` colour: `F2: Hex · Esc: close` (or
`F2: Text · Esc: close` in Hex mode) plus `P: prev · N: next` (or similar ordering/wording,
designer's call), replacing the four separate old-style labels. Update the existing tests that
assert on the literal `"Esc Close"`/`"P Prev"`/`"N Next"`/`"F2 Hex"` strings (e.g. around line
2219-2220) to match.

- [ ] T162 (F37): Change the compare window's key hints to the app's own `Key: action · Key:
  action` format (matching T136's viewer fix): `F2: Hex · Esc: close` / `F2: Text · Esc: close`,
  plus the Prev/Next hints in the same style. Update the hint-painting code and every test that
  asserts on the old literal hint strings.

### 53. Text mode's whole-line paging leaves a fixed ~19% blank band on every page of a binary file, and near the minimum window size hides the bottom of every hard-split line outright (Low/Medium; measured headlessly during T143's review - follow-up to Finding 42)

**Context:** T143 confirmed Finding 42's blank space is not a bug in T132's backward-correction
loop: `layout_text_page` (`src/ui/viewer_view.rs:646-649`) defers any display line that does not
fully fit, so the leftover space is always less than one display line's height. That
conclusion is correct. The problem is how big that limit is in practice. Text mode pages in whole
*display lines*, and on binary or minified files (few or no LFs) almost every display line is a
1024-byte hard split that wraps to many rows. Measured through the real `show_windows` pipeline
(headless `ctx.run`, a 40 KB file with no LF, default monospace font, rows 15px):

| Window | Content area | One 1024-byte line | Lines shown | Result |
|---|---|---|---|---|
| 900x640 (default) | 559px tall | 10 rows, 150px | 3 | **109px (about 7 rows, 19%) blank at the bottom of every page**, the same after every PageDown, while the file continues |
| 480x320 (minimum) | 249px tall | 19 rows, 285px | 1, clipped | **the bottom 36px (2-3 rows, about 100+ bytes) of every display line is clipped and cannot be reached**: PageDown/Down jump `top` straight to the next display line (`top` 0 -> 1024) |

**Why it matters:**
1. *Blank band:* on a binary file this is not an occasional sliver. It is a fixed blank fifth of
   the window on every page at the default size. A blank strip under the text while more file
   follows looks like the end of the file or a rendering failure; only the scroll thumb and
   status `%` say otherwise. Finding 42 was found exactly this way, by eye, during an unrelated
   review.
2. *Hidden content (more serious):* when one display line is taller than the content area, F36.6's
   "drawn, clipped, and counts as 1" rule means every line step skips the clipped rows. Bytes of
   the file cannot be seen in Text mode at that size by any scroll action, and nothing tells the
   user. Hex mode or a taller window still shows them, which is why this is not rated higher.

**Proposed fix (designer's call on the policy; two independent parts):**
1. Fill the band by also painting the deferred next line, clipped to `content_rect`, below the
   last full line. Paint it only. Do not count it in `page_lines`/`page_end`/`eof_visible`, so
   paging, `%` and T132's EOF correction stay as they are, and PageDown still starts at that
   line, now shown in full. This is the usual viewer behavior (a partly visible last line) and a
   small change to `layout_text_page`/`show_text_content`'s paint pass.
2. Make sure a hard-split display line always fits at the minimum window size. The cheapest
   way is to raise the viewer's `with_min_inner_size` height (`src/ui/viewer_view.rs:273`) from
   320 to about 380: at the 480px minimum width a 1024-byte line needs 285px of content, and the
   window chrome above and below the content takes about 71px. Add a headless test asserting
   that a 1024-byte all-ASCII line fits `content_rect` at the minimum size. The alternative,
   scrolling by visual row inside an over-tall line, is a much bigger change to F36.6's Up/Down
   model and is probably not worth it.

- [x] T163 (F36): In Text mode, after the last fully fitting display line, also paint the
  deferred next display line clipped to the content area (paint only - it does not count toward
  `page_lines`, `page_end` or `eof_visible`), so a binary/long-line file no longer shows up to one
  display line's height (about 109px, 19% of the window at the default size) of blank space at the
  bottom of every page. Headless test: a no-LF file at 900x640 paints text within one row height
  (15px) of the content bottom, and PageDown still moves `top` to the first line that was only
  partly visible.
  *(Done - see docs/DESIGN.md's T163 entry.)*
- [x] T164 (F36): Raise the viewer window's minimum inner height (`viewer_view.rs:273`, now 320)
  so a 1024-byte hard-split display line always fits the Text-mode content area at the minimum
  width, and no file bytes are unreachable in Text mode. Today, at 480x320 the bottom 36px of
  every such line is clipped and skipped by every line step. Headless test at the new minimum:
  the 1024-byte all-ASCII line's galley bottom is no lower than `content_rect.bottom()`.
  *(Done - see docs/DESIGN.md's T164 entry. The "no bytes unreachable" claim is narrowed to the
  two fixed-width worst cases actually measured (all-ASCII, all-0xFF); the remaining gaps this
  surfaced are filed as Finding 60/T172 below.)*

### 54. After T144, the U+FFFD replacement glyph in Text mode still sits about 2px below the surrounding brackets at 150% and 200% display scaling (Low, non-blocking; known residual of T144, measured headlessly during T144's UX review)

**Context:** T144 fixed Finding 43's main case. Hebrew and Arabic now sit on the Latin baseline
at every scale measured. I measured it headlessly (`egui::Context::run`, real
`install_main_window_fonts` plus the viewer's `seguisym.ttf` insert, software-rasterized to PNG).
In each cell below, the first number is pre-T144 and the second is with T144. Values are
physical-pixel differences in the glyphs' bottom edges.

| ppp | Hebrew vs Latin (Body) | Hebrew vs Latin (Monospace) | U+FFFD vs `[` `]` (Monospace) |
|---|---|---|---|
| 1.0 | +1.0 -> -0.25 | +1.0 -> -0.25 | +2.0 -> +0.75 |
| 1.25 | +1.0 -> -0.56 | +1.0 -> -0.56 | +2.0 -> +0.44 |
| 1.5 | +1.0 -> -0.88 | +2.0 -> +0.12 | +4.0 -> **+2.12** |
| 2.0 | +2.0 -> -0.50 | +2.0 -> -0.50 | +5.0 -> **+2.50** |

On this machine, U+FFFD comes from `segoeui.ttf`, the same font file as the Hebrew glyphs. That
font's own glyph is a properly drawn diamond-with-question-mark, not a missing-glyph box. Because
both come from one file, one `y_offset_factor` moves both by the same amount. At ppp >= 1.5 their
fixed gap means the diamond still hangs about 2px low. T144's own test covers this residual at
ppp 1.5 only (`viewer_view.rs`, `hebrew_and_fffd_glyphs_sit_on_the_same_baseline_as_their_latin_neighbours`).
No test covers ppp 2.0, where the gap is +2.5px.

**Moving `malgun.ttf` ahead of `segoeui.ttf` does not fix this on its own.** This was the idea
raised in T144's code review. I measured it with Malgun inserted first and no tweak:
U+FFFD-vs-bracket came out at +2.0 / +2.0 / +4.0 / +5.0 at ppp 1.0 / 1.25 / 1.5 / 2.0. That is
no better than pre-T144, because Malgun's own diamond also sits low. Moving Malgun first would
also make it the font for every character it shares with Segoe UI (Greek, Cyrillic, extended
Latin, punctuation in file names), which is a coverage change to F36/T129.

**Why it matters:** it is cosmetic and only shows on invalid UTF-8 bytes in Text mode, where the
glyph is a marker, not text. It was already 2-3px worse before T144. It is still a visible offset
in a row of bytes at the scales most high-DPI laptops use.

**Proposed fix (designer's call between these):**
1. *Viewer-local (preferred):* when Text mode paints a decoded U+FFFD, draw it in its own
   `LayoutJob` section with a small negative `TextFormat::valign`/`raised`-style offset. Or draw
   the marker from the base monospace font instead (for example a dimmed `?` or `.` with the
   same width). Either way, the fallback-font chain stays as it is. This affects only invalid
   bytes and leaves T129/T144's shared ordering and factor alone.
2. *Font-level:* insert `malgun.ttf` ahead of `segoeui.ttf` **and** give it its own tuned
   `y_offset_factor`. This needs F36/T129 sign-off on the coverage-priority change described
   above, and a check that file names in Greek, Cyrillic and accented Latin do not change font.

- [x] T165 (F36): Make Text mode's invalid-byte marker (U+FFFD) sit within 1 physical px of the
  surrounding brackets' bottom at ppp 1.0, 1.25, 1.5 and 2.0, without changing T129/T144's shared
  fallback-font order or `segoeui.ttf`'s `y_offset_factor`. Preferably do this viewer-locally:
  give the U+FFFD runs their own `LayoutJob` section with a vertical offset, or draw them from the
  base monospace font. If the designer instead chooses to move `malgun.ttf` ahead of
  `segoeui.ttf`, that also needs Malgun's own tuned tweak and F36/T129 sign-off. Measured: moving
  Malgun first with no tweak leaves the gap at +4px at ppp 1.5. Headless test: turn T144's pinned
  ppp-1.5 residual range into the normal `<= 1.0` assertion, and add ppp 2.0 to its loop.
  *(Done - see docs/DESIGN.md's T165 entry for the full implementation, fix-round, and review
  history.)*

### 55. Finding 45's live symptom (window stuck one zoom step below the floor for 5+ seconds) is still unexplained after T146 (Low, intermittent; reopened during T146's UX review)

**What's wrong:** Finding 45 said the stuck window happened because no follow-up frame ran after
the skipped ppp-change frame. T146's code review showed that a follow-up repaint was already
guaranteed (the `MinInnerSize` resend in the same pass-0 block of `CommanderApp::logic`,
`src/ui/mod.rs` around line 2386, requests one internally, in lockstep with `prev_frame_ppp`). So
the frame I saw stuck live came from something else. T146's added `ctx.request_repaint()` stays
as a defensive safety net, but it does not explain or fix the symptom.

Also, the original observation does not prove the grow "never ran". A later zoom press snapping to
the correct size fits two cases equally well: the grow check never fired, or it fired and
`InnerSize` was dropped or overridden. The investigation should tell these apart before choosing
a fix.

**Hypotheses to check, cheapest first:**
1. *`inner_rect` lags more than one frame.* On the retry frame, `ViewportInfo.inner_rect` may still
   report the pre-zoom size, so `below_floor` is false. Nothing then schedules another frame, and
   the check is never retried until the next input. The headless tests model exactly one frame of
   lag, so they cannot catch this.
2. *The OS/winit applies the size change asynchronously.* `InnerSize` was sent, but the
   `WM_SIZE`/`Resized` event arrives after the retry frame, or a later `Resized` event (for example
   from the `MinInnerSize` change in the same batch) overwrites it with the stale size.
3. *Interaction with a discard-and-repeat pass.* The whole block is gated to
   `ctx.current_pass_index() == 0`. If the ppp-change frame also triggers a `request_discard` (for
   example from layout changes after the zoom), the zero-delay repaint may be used up by the repeat
   pass (pass 1, which skips this block) instead of producing a fresh pass-0 frame.
4. *Command ordering.* `MinInnerSize(new)` and `InnerSize(grown)` sent on consecutive frames, or the
   OS clamping `InnerSize` against a min size winit has not applied yet.

**Why it matters:** same user impact as Finding 45: the window can sit below the floor and show
Finding 27's overflow (clipped Date column, scrollbar pushed out) until the user touches it.
Without this follow-up, the backlog would show Finding 45 as fixed when it is not.

**Proposed approach:** add cheap, opt-in tracing first, then fix based on what it shows. Do not
guess a third mechanism. Behind an env var (for example `COMMANDER_TRACE_GROW=1`, off by default,
no new dependency), log one line per `logic` call: timestamp, pass index, `ctx.pixels_per_point()`,
`ViewportInfo.inner_rect`, `ppp_changed_this_frame`, `below_floor`, and every
`MinInnerSize`/`InnerSize` command sent. Also log each `Resized`/`ScaleFactorChanged` event if
eframe exposes it. A stuck case then shows which hypothesis holds. Two parts can be done headlessly
right away, without a live window: hypothesis 3 (a ppp-change pass 0 followed by a forced
`request_discard`, then check that a fresh pass-0 frame is still requested), and hypothesis 1 (feed
two lagging `inner_rect` frames and check that the check is still retried). If either shows a
gap, the robust fix is to keep requesting repaints (bounded, for example up to ~10 frames or
~250 ms) while the window is below the floor or a grow is pending, until `inner_rect` reports the
floor. Do not depend on exactly one follow-up frame. A live reproduction with tracing on is a
real-window investigation, so it needs the user's explicit permission per CLAUDE.md.

- [x] T166 (F1): Investigate Finding 45's still-unexplained live symptom (window left one zoom
  step below the grown floor for 5+ seconds after Ctrl+=), which T146's repaint did not fix
  (that repaint was already guaranteed). Add opt-in, env-var-gated per-frame tracing in
  `CommanderApp::logic`'s grow check (pass index, ppp, `inner_rect`, `ppp_changed_this_frame`,
  `below_floor`, `MinInnerSize`/`InnerSize` sent). Headlessly test (a) a ppp-change pass 0
  followed by a `request_discard` repeat pass still yields a fresh pass-0 retry frame, and
  (b) `inner_rect` lagging two frames still leads to the window growing to the floor with no
  further input. If either fails, keep requesting a bounded repaint while below the floor / a
  grow is pending, instead of relying on exactly one follow-up frame. Any live reproduction needs
  the user's explicit up-front permission.
  *(Done, headlessly only - no live reproduction was attempted, per the note above. Hypothesis 3
  (test a) did not reproduce: egui/eframe's own "repeat twice to settle" credit already keeps a
  follow-up frame alive across a discard-and-repeat pass, independent of the app's own repeat
  request. Hypothesis 1 (test b) did reproduce - a 2+ frame `inner_rect` lag left nothing
  scheduling a further repaint under the old one-shot mechanism - fixed with a bounded,
  3-retry-max repaint request. Tracing added behind `COMMANDER_TRACE_GROW_CHECK`, logging
  timestamp, pass index, ppp, inner_rect, ppp_changed_this_frame, below_floor, min_size_floor,
  the actual sent MinInnerSize/InnerSize values, and retries_remaining - see docs/DESIGN.md's
  T166 entry for the fix-round history. Both reviewers, after reading egui-winit/winit's actual
  Windows resize path, concluded this fix likely does NOT explain Finding 45's real "5+ second"
  symptom (hypothesis 1's lag is a one-frame-level egui-internal timing gap, not a plausible
  multi-frame async OS resize lag on Windows) - hypotheses 2 and 4 (the `MinInnerSize` ->
  `SetWindowPos` -> `WM_GETMINMAXINFO` clamp path, or command ordering) remain the more likely
  real cause. Finding 45/this Finding 55 should stay open for a follow-up live-trace
  investigation using the new `COMMANDER_TRACE_GROW_CHECK` env var - that investigation needs
  the user's explicit up-front permission before any live reproduction, same as noted above.)*

### 56. Keystrokes typed after a deferred command-line Enter in the same input batch are thrown away, so typing two commands quickly loses the second one (Low, by design in T123/T148; found during T148's UX review)

**What's wrong:** When a command-line Enter is deferred (T123 with the field already focused, or
T148 when the first character of the batch opens the command line from a panel), every later
event in that batch is dropped. That is what keeps the wrong command from running. But the user
did type those keys, and they are never applied anywhere. Checked headlessly through the real
`CommanderApp::frame` on the T148 working tree, panel focused:
- One batch `[cd abc, Enter, l, s, Enter]`: `cd abc` runs (correct). `ls` and its Enter do not
  appear anywhere and nothing else runs.
- One batch `[cd abc, Enter, x, y]`: `cd abc` runs, and the command line is empty and hidden.
  `xy` is gone.
At normal typing speed the same keys would be handled. After Enter, focus goes back to the panels,
`l` opens the command line again, and `ls` + Enter runs in `abc`. So what happens depends on how
fast the keys arrive (or how slow the frame was), and the user gets no sign that anything was
dropped.

**Why it matters:** This is the same "typing while the UI hasn't caught up" situation as Findings
9, 32 and 47, with a milder result: lost input, not a wrong command. Dropping is the safe choice
compared to what came before. But a user or macro that types `cd x⏎dir⏎` gets only the `cd`. Being
right only when typing is slow is the kind of inconsistency those findings set out to remove.

**Proposed fix:** Don't drop the events after a deferred Enter. Put them on a queue on
`AppState`, the same way `deferred_dialog_focus_move_events` already queues the rest of a dialog
batch after a focus move (T124/`apply_dialog_focus_move_hook`). Feed them back at the front of
the next frame's `RawInput.events`, after `handle_keyboard`'s top-of-frame block has resolved
`command_line_pending_enter` (run the command, give up focus), and call `request_repaint()`. The
replayed keys then go where they would have gone at normal speed: the panels, or a new command
line. That includes a second deferred Enter, which then gets its own frame. T149
(`Option<Side>`) still matters for mouse clicks, which this queue does not carry.

- [x] T168 (F12): Instead of dropping every event that follows a deferred command-line or
  path-edit Enter in the same batch (`handle_command_line_keyboard`, `handle_path_edit_keyboard`,
  and T148's `handle_panel_keyboard` `after_deferred_enter`), queue those events on `AppState`
  and replay them at the front of the next frame's input. They run after the top-of-frame
  resolution of the pending Enter, with `request_repaint()`, using the same pattern as
  `deferred_dialog_focus_move_events`. Test: panel focused, one batch `[cd abc, Enter, l, s,
  Enter]` with `abc` containing nothing. After the frames settle, the left panel is in `abc` and
  exactly one `/K ls` launch was recorded with cwd `abc`. One batch `[cd abc, Enter, x, y]`
  leaves the command line reading `xy` and focused, in `abc`.
  *(Done - see docs/DESIGN.md's T168 entry. Two fix rounds caught real bugs beyond the original
  design: a popup-key exemption reordering input (a replayed Delete could remove a bookmark out
  of order), replayed mouse events causing phantom double-clicks, and a window-close request
  letting a replayed Enter silently approve ConfirmExit without the user ever seeing it.)*

### 57. A Shift+Tab back onto a text field, or a Tab that wraps around to the first field, lands one frame late, so a focus key queued right behind it in the same batch is applied from the old focus (Low, mostly pre-existing; three sequences newly affected by T151; measured headlessly during T151's UX review)

**What's wrong:** egui does not apply every focus move in the frame its key arrives. A Shift+Tab
from OK back onto the dialog's text field, a Shift+Tab from Password back to User name, and a Tab
that wraps from Cancel to the first field all land only on the *next* pass. This was measured
headlessly in Create directory: after a single-key `Shift+Tab` frame from OK, focus is still OK.
It only shows on the field after one more idle frame. `apply_dialog_focus_move_hook`
(`src/ui/mod.rs:2779-2785`) assumes every split-off key settles within its own frame. It replays
the held-back remainder at the front of the very next frame, which is the frame where the late
move is still pending. The replayed key then acts on the old focus, and the late move is lost
(for a following Tab/arrow), or the replayed text goes to no widget (for a typed character).

Headless comparison, one batch against the same keys one per frame, 38 sequences across Create
directory (`ab` typed), Copy (destination filled in) and Credentials (user `bob`). Run in a
scratch copy, nothing written to `src/`. HEAD had 18 mismatches and T151 has 9. T151 fixed 12,
including every case in Finding 50. It newly broke these 3, which only matched before by luck,
because egui's "last Tab in a batch wins" happened to land on the same button:
- Create directory `[Tab, Shift+Tab, Tab, Enter]`: one key at a time ends field -> OK -> field ->
  OK and creates `ab`. Batched it ends on Cancel and creates nothing.
- Copy `[Tab, Shift+Tab, Tab, Enter]`: one key at a time copies. Batched it cancels.
- Credentials `[Shift+Tab, Tab, Tab, Enter]`: one key at a time connects as bob. Batched it cancels.

These 6 mismatches exist both before and after T151:
- Copy `[Tab, Shift+Tab, Tab, Tab, Enter]`: one key at a time ends on Cancel. Batched it **starts
  the copy**. This is the unsafe direction.
- Create directory `[Tab, Shift+Tab, Tab, Tab, Enter]`: same pattern. Batched it creates `ab`.
- Create directory `[Tab, Tab, Tab, z, Enter]` and `[Tab, Tab, Tab, z, Tab, Enter]`: the wrap back
  to the field is late, so `z` is typed while nothing has focus and is lost. `ab` is created, not
  `abz`.
- Credentials `[p, Tab, Tab, Tab, q, Enter]`: the same wrap problem. The `q` meant for User name
  is lost.
- Credentials `[Shift+Tab, x, Tab, y, Tab, Enter]`: batched it cancels. One key at a time it
  connects as `bobx`.

One key per frame, as a person normally types, is not affected: none of the 38 sequences ever held
an event back, and the outcomes were identical on HEAD and T151.

**Why it matters:** this is the same "fast input is handled differently from slow input" problem
as Findings 9, 23, 32, 47 and 50. Most of the remaining mismatches fail safe (Cancel instead of
OK). The Copy `[Tab, Shift+Tab, Tab, Tab, Enter]` case does the opposite of Finding 50's goal:
the user's keys ended on Cancel, and a transfer starts anyway.

**Proposed fix:** give the held-back queue the same one-shot grace that
`resolve_dialog_enter_with_grace` already gives a deferred Enter (F32.8/Finding 23/T114). When
`apply_dialog_focus_move_hook` splits after a key, also record the focus id it saw just before
that key. On the next call, if focus has not moved from that id yet, keep holding the queue for
exactly one more frame (with `request_repaint()`) before replaying it. Stop after that one extra
frame, so a key that really moves nothing (for example a Tab in a dialog with one focusable
widget) cannot stall input.

- [x] T169 (F32, Finding 57): In `apply_dialog_focus_move_hook`, don't replay
  `deferred_dialog_focus_move_events` on the frame right after a split if the split-off key's
  focus move hasn't landed yet. Keep the focus id seen before that key, and while focus still
  equals it, hold the queue one more frame (one-shot, with `request_repaint()`), like
  `resolve_dialog_enter_with_grace`. Tests, each batched result must match the same keys one per
  frame: Create directory (`ab`, field focused) `[Tab, Shift+Tab, Tab, Enter]` creates `ab`;
  `[Tab, Tab, Tab, z, Enter]` creates `abz`; Copy `[Tab, Shift+Tab, Tab, Tab, Enter]` starts no
  transfer; Credentials (user `bob`, Password focused) `[Shift+Tab, Tab, Tab, Enter]` connects as
  bob. *(Done - see docs/DESIGN.md's T169 entry for the implemented condition (which differs
  from the literal task wording, verified against egui's own source), the fix round that closed
  a MAJOR grace-frame reordering bug, and the two follow-up findings filed below as Finding 58
  and Finding 59.)*

### 58. A focus-move key queued behind text that follows a Shift+Tab still slips past T169's grace, and can still start a copy to the wrong destination (High, pre-existing, not caused by T169; found during T169's UX review)

**What's wrong:** T169's grace (Finding 57/above) only triggers when the *first* event still in
the held queue is itself a focus-move key. If a Shift+Tab is immediately followed by ordinary
text and only then another focus-move key, in the same batch, the grace never engages for that
later key, and the same stale-focus problem Finding 57 described reappears. Measured headlessly,
batch vs. the same keys one-per-frame (both via `CommanderApp::frame`/`raw_input_hook`, no real
window):
- Copy `[Tab, Shift+Tab, x, Tab, Tab, Enter]`: batched, a job actually runs and finishes, copying
  to the wrong destination (`...destx`); one key per frame ends on Cancel. This is the same
  "unsafe direction" shape as Finding 57's own worst case - a transfer starts when the user's own
  keystrokes, delivered naturally, would not have started one.
- Create directory `[Tab, Shift+Tab, z, Tab, Enter]`: batched creates nothing; one key per frame
  creates `abz`.
- Credentials `[Shift+Tab, x, Tab, p, Enter]`: batched connects as `bobx` with an empty password;
  one key per frame connects as `bobx`/`p`.

**Why it matters:** the Copy case is a real, if narrow, unintended-transfer bug, the same class of
problem T169 was written to close - the grace's trigger condition (focus-move key immediately
next in queue) is too narrow to catch every case the underlying mechanism was meant to cover.

**Proposed fix:** in the frame where held events are replayed after a Shift+Tab split, split
again before any focus-move key that follows text in that same held batch, rather than only
checking whether the *very first* held event is a focus-move key.

### 59. Strict one-key-per-frame delivery (no idle frame between keys) can diverge from both "one key, then an idle frame" and the batched result (Medium, pre-existing, not caused by T169; found during T169's UX review)

**What's wrong:** every test in this project's "one key per frame" reference delivery (the
baseline every batched-input test compares against) inserts one idle frame between each key. A
stricter delivery - one key per frame, back-to-back, with no idle frame in between - was not
covered by any existing test and was found to diverge from both the idle-frame reference and the
single-frame batch. Measured headlessly: Copy `[Tab, Shift+Tab, Tab, Tab, Enter]` delivered
strictly (no idle frames) **runs the copy**, matching neither the idle-frame reference (ends on
Cancel) nor, after T169, the single-frame batch (also ends on Cancel). Create directory
`[Tab, Shift+Tab, Tab, Enter]` strict creates nothing; `[Tab, Tab, Tab, z, Enter]` strict creates
`ab`, not `abz`; Credentials `[Shift+Tab, Tab, Tab, Enter]` strict closes without connecting.

**Why it matters:** this delivery pattern (a key arriving every frame, with no frame ever idle in
between) is plausible whenever keystrokes arrive faster than the frame rate, which is a realistic
condition on a slow machine or under load - not just a same-frame-batch edge case. It currently
produces the same class of unsafe-direction result (Copy actually running) that Findings 50 and
57 both targeted via the batched case specifically.

**Proposed fix:** needs its own investigation into whether `apply_dialog_focus_move_hook`'s
grace/split mechanism generalizes to this delivery pattern, or needs a distinct fix; a new
headless test harness mode delivering one key per frame with zero idle frames (vs. the existing
one-idle-frame-between-keys reference) would be needed to pin down the exact mismatches first.

### 60. T164's raised minimum window height only covers the specific worst-case lines it was measured against (fixed-width-wrapped ASCII/0xFF); word-wrap gaps and some random binary still overflow it (Medium, pre-existing; measured headlessly during T164's UX review)

**What's wrong:** T164 raised the viewer's minimum inner size to 480x560 specifically to fit a
1024-byte hard-split line that wraps at a *fixed* character width (all-ASCII, all-0xFF - no
whitespace, so egui wraps strictly at the character grid). But egui wraps at whitespace when
whitespace is present, and the resulting right-edge gaps on wrapped rows make some lines
substantially taller than either fixed-width worst case, even without TABs involved. Measured
headlessly (`egui::Context::run`, real fonts via `install_viewer_fonts`, 480x560, content area
489px tall):
- A line of `"a"*28 + " "` repeated: 525px tall, overflowing by 36px.
- A line of `0xFF*18 + " "` repeated: 795px tall, overflowing by 306px - far worse than the
  1024-byte-0xFF case T164 was tuned against (435-445px).
- 12 random-binary 32KB seeds at ppp 1.0-1.5: several came within 0-9px of the 489px limit (one
  clipped by 1.3px at ppp 1.5) - this is the exact file type ("binary or minified files") Finding
  53 was originally raised for, and the margin T164 measured (44px+) does not hold for it.
- All of the above fit at the viewer's default 900x640 size; none are unreachable there.

**Why it matters:** T164's own doc comments (and its docs/DESIGN.md entry's "no file bytes are
unreachable in Text mode" framing) describe the 1024-byte fixed-width line as the absolute worst
case and 560 as covering it with margin to spare. Neither claim holds once whitespace-driven wrap
gaps or realistic random binary content are considered - some bytes can still be clipped and
unreachable in Text mode at the new minimum, for the same class of file this whole Finding 53
chain was raised to fix. Raising the minimum height further would not generalize - a
`0xFF*18 + " "`-style line alone would need roughly 870px, and no fixed minimum height covers
every possible wrap pattern.

**Proposed fix:** the real fix is structural, not a bigger minimum: let a single display line
whose wrapped height exceeds the content area be paged row-by-row (scrolled within the line,
showing its rows across multiple PageDown steps) instead of requiring the whole line to fit in
one page. This would fix the TAB case (Finding 55... no, Finding 53's own TAB sub-case), the
wrap-gap case, and the random-binary case all at once, and would likely let the minimum window
height come back down toward its original, more reasonable 320-480 range instead of needing to
keep growing to chase worst cases. Until this lands, T164's own doc comments and done-note should
describe the minimum-height fix's actual, narrower scope (the two specific fixed-width worst
cases it was measured against) rather than claiming it as a general "no bytes unreachable"
guarantee.

- [ ] T172 (F36, Finding 60): Let a single Text-mode display line whose wrapped height exceeds
  the content area be paged row-by-row across multiple PageDown/PageUp steps, instead of
  requiring the whole wrapped line to fit within one page. This closes the TAB-expansion,
  word-wrap-gap, and random-binary-content gaps that T164's minimum-height increase could not
  (and structurally cannot) fully close - any fixed minimum height will always have some wrap
  pattern that still overflows it. Headless test: a line whose wrapped height is several times
  the content area's height (e.g. a long run of `"a"*28 + " "` or an all-TAB line) is fully
  reachable via repeated PageDown, each step advancing by one content-area's-worth of rows within
  the line rather than skipping the whole line or stalling.

### 61. A share root shows no `[..]` row, even though Backspace/Ctrl+PageUp already go up from it (Medium; reported live by the user, not found during a task review)

**What's wrong:** `docs/DESIGN.md`'s F23.15 pass (T94) made Backspace and Ctrl+PageUp go up from
a share root (`\\srv\share\`) to the server's share list (`\\srv`), but deliberately left the
listing itself with no `[..]` row (Q131's assumption, never put to the user at the time - its own
"Alternative" already described exactly this). The user hit this live on `\\naska\Other`: no
`[..]` row is shown, so a mouse-only user, or anyone who does not know the keyboard shortcut, has
no visible way up - even though Ctrl+PageUp silently works. The affordance and the actual
capability disagree.

**Why it matters:** this is the same "visible the row list promises, invisible the keys allow"
mismatch other findings in this file have flagged for different controls - here it means the one
documented way up from a share root is a keyboard shortcut nothing on screen mentions, while the
row list's own `..`-row convention (every other folder in the app) suggests there is no way up at
all.

**Proposed fix:** reverse Q131: show a `[..]` row at a share root, and route Enter/double-click/
Ctrl+PageDown on it through the same `share_root_server`/`open_server` path Backspace/
Ctrl+PageUp's `Command::GoUp` arm already uses, so all four ways agree.

- [x] T173 (F23, Finding 61): see `docs/DESIGN.md`'s T173 entry for the full implementation and
  review history (round-1 CHANGES_REQUESTED caught a real-UNC-vs-tempdir-fixture gap; round-2
  APPROVE; tester RESULT: PASS).

### 62. The drag-in drop-target outline (F39.2) is painted on top of the panel's own content and erases the first glyph stem of every row name, the drive combo's left edge and the scroll bar's right edge (Medium; measured headlessly during T175's UX review)

**What's wrong:** 5.19 "Outline" says to paint `rect_stroke(panel_rect, CONTAINER_RADIUS,
Stroke::new(2.0, accent), StrokeKind::Inside)` on top of the panel, after its content. But the
panel's content starts exactly at `panel_rect`'s edges: the drive combo, the column header, the
row text and the list background all begin at `panel_rect.left()`, and the table's scroll bar
ends at `panel_rect.right()`. So the 2 pt band lands on top of real content. Measured headlessly
(`CommanderApp::frame` with a fake `PointerProbe` and synthetic `hovered_files`, software-
rasterized to PNG), at 1200x800 and ppp 1.0, with the right panel's rect at x 604..1192:
- Row text: the glyph ink at x 604-605 is overpainted with `accent` on every row. In Dark, the
  `f` stem of every `file_NN` row disappears completely, so it reads `ile_NN` with a hanging
  crossbar. In Light, the left stems of `[` in `[..]`/`[alpha]` and of the `N` in `Name` go
  (x=605 was ink, luminance about 79-106, and is now `accent`). At ppp 1.5 the band is 3 physical
  px and covers the whole `[` stem.
- The scroll bar thumb (x 1185-1191) loses its rightmost 2 px (about 25% of its width).
- The drive combo loses its left 2 px of fill and its rounded corner.
The same happens in all three built-in themes and on both sides, at 700x420 too.

**Why it matters:** F39.2 says that while hovering "nothing else changes", but the target panel's
names visibly lose their first letter at the moment the user is looking at that panel to check
where the drop will go. It looks like a rendering glitch, not a deliberate highlight, and it
breaks the "no clipped glyphs" polish rule the rest of the app follows.

**Proposed fix:** draw the same outline *outside* the panel, in the margin that already exists
around both panels. That margin is 8 pt on every side, measured: x 0..8, the 596..604 gap between
the panels, 1192..1200, y 23..31 under the menu bar, and 792..800 (or the 8 pt above the
operations strip or command line when they are shown). The painter's clip rect for the panel is
the whole central panel (`[0,23]-[1200,800]`), so this is not clipped. Use `StrokeKind::Outside`
on `panel_rect` (or `panel_rect.expand(2.0)` with `Inside`). Keep the same `CONTAINER_RADIUS`, the
same 2 pt `accent` stroke and the same hit-test rect. Layout still does not change (F19.7). With
both sides' outlines 2 pt outside, the 8 pt gap still leaves 4 pt between them, and only one is
ever shown at a time. 5.19 "Outline" and F39.2 ("drawn just inside the panel's edge") need their
wording changed to "just outside the panel's edge, in the existing panel margin".

- [x] T178 (F39, Finding 62): *(Folded into T175's own fix round rather than built separately -
  see `docs/DESIGN.md`'s T175 entry and its F39.2/5.19 "Outline" wording, both amended to
  `StrokeKind::Outside` in the existing panel margin. No separate task needed.)*

### 63. The drop-target outline's rounded inner corner still cuts a thin sliver off the drive combo's top-left corner (Low; measured headlessly during T175's fix-round re-review)

**What's wrong:** After the Finding 62 fix, the outline is `rect_stroke(panel_rect,
CONTAINER_RADIUS (8), 2px accent, StrokeKind::Outside)`. Its inner edge follows `panel_rect` with
an 8 pt radius. Along the straight edges it stays fully outside the panel: a pixel diff against
the same frame with no outline shows zero changed content pixels inside the rounded panel rect
(only anti-aliasing within 0.5 px of the edge). That holds in Light, Dark and Warm Paper, at
1200x800 ppp 1.0 and 1.5, and at 700x420. But the drive combo sits in the panel's top-left
corner with a 4 pt radius (`CONTROL_RADIUS`). That corner sticks out past the outline's
8 pt-radius inner arc, so the outline paints over the combo's corner fill. At ppp 1.0 that is
about 15 px. Along the diagonal it is (8-4)*(sqrt(2)-1) ≈ 1.7 pt deep. For example, in Dark,
x 8..12, y 31..35 change from the combo fill (luminance 44) to accent (164). At ppp 1.5 it is
about 2.5 physical px deep. The other three corners of the outline cover only margin background,
in all themes.

**Why it matters:** This is cosmetic only. No text or affordance is lost, and the combo just
looks like it has an 8 pt corner that is flush with the outline. Still, it is the one place where
the outline touches panel content, and the fix is one constant.

**Proposed fix:** In `src/ui/panel_view.rs` (the `drop_target` `rect_stroke` near the end of
`show`), pass `CONTROL_RADIUS` instead of `CONTAINER_RADIUS`. The inner edge is then a 4 pt arc
that contains the combo's own 4 pt corner, and the outer edge is about 6 pt. Update the
`outline_rects`/`non_outline_shapes` test matchers and the 5.19 "Outline" radius wording to
match. Acceptance: diff the hover frame against the no-hover frame. No pixel that is combo fill
in the no-hover frame should change in the hover frame, at ppp 1.0 or 1.5.

- [x] T179 (F39, Finding 63): *(Folded into T175's own fix round rather than built separately.
  The code reviewer's round-2 pass measured `CONTROL_RADIUS` empirically too, by rendering, and
  found a *zero* corner radius is what actually gets to 0 overpainted content pixels at every
  scale/theme tested (a rounded corner - `CONTROL_RADIUS` included - still crosses some of the
  drive combo's smaller curve); `CornerRadius::ZERO` is what landed, in `docs/DESIGN.md`'s T175
  entry and its 5.19 "Outline" wording. No separate task needed.)*

### 64. A drag that crosses exactly 6.0 pt in one frame is also a click, so a quick Ctrl+drag that is cancelled or dropped toggles the pressed row's mark (Low; measured headlessly during T177's UX review)

**What's wrong:** F39.6 says a press is either a drag or a click. The drag-out check in
`src/ui/panel_view.rs` (`drag_start_row`, `d >= DRAG_START_DISTANCE`) fires at a distance of
*at least* 6.0 pt. egui decides whether the release is a click with the opposite boundary:
`has_moved_too_much_for_a_click` is set only when the distance is *greater than*
`max_click_dist` (6.0) (egui 0.36.2 `input_state/mod.rs`, `PointerMoved` handling). So at
exactly 6.0 pt both are true. The drag fires, and when `raw_input_hook` adds the synthetic release
on the next frame, egui still sees a valid click on the pressed row. It is not suppressed if the
whole press took less than egui's `max_click_duration` (0.8 s) and no further pointer move arrived
before the release. Exactly 6.0 is common. At 100 % scaling, pointer positions are whole pixels,
so a horizontal or vertical drag moving 1 px at a time lands on exactly 6.0. Measured headlessly
with a fake `DragSource` and real `CommanderApp::frame`/`raw_input_hook` frames at 1/60 s:
- with Ctrl held, a press on `b.txt` and a move of (6, 0) starts one drag. Then `b.txt` is
  **marked** after the synthetic release. The same gesture moved (6.5, 0) leaves no marks;
- without Ctrl, the extra click only re-applies the cursor move the drag start already made, so
  nothing visible happens;
- a double-click whose second press crosses exactly 6.0 does *not* open the folder. egui's
  double-click check uses a strict `< 6` between the two click positions, so it rejects the second
  click by accident, not by design.
- Headless runs cannot show whether a real `SHDoDragDrop` loop delivers buffered pointer moves
  before the synthetic release. If it does, they would hide this. The in-app path cannot rule
  that out, and the fix costs one character.

**Why it matters:** Holding Ctrl while dragging is a common Windows habit ("force copy"). A Ctrl
drag that is cancelled quickly with Esc, or released back over its own panel, can silently mark
or unmark a row. That breaks F39.7's "Marks never change". The next F5/F6/F8 then acts on a
different set than the user expects.

**Proposed fix:** in `drag_start_row`, compare with `d > DRAG_START_DISTANCE`, which is the same
boundary egui uses to rule out a click. Then a press can never be both. Change the unit test
`drag_start_row_fires_once_distance_reaches_the_threshold` to expect `Some(6.0)` to *not* fire
and `Some(6.01)` to fire. Change F39.6's wording to "moves more than 6 points (egui's click
distance)". Acceptance: a headless Ctrl+press moved exactly (6, 0) then released within 0.8 s
leaves the marks unchanged, and a move of (6.5, 0) still starts exactly one drag.

- [x] T188 (F39, Finding 64): *(Folded into T177's own fix round rather than built separately -
  see `docs/DESIGN.md`'s T177 entry and its F39.6/5.19 "Drag out" wording, both amended to "more
  than 6 points". No separate task needed.)*

### 65. During a drag out, the screen still shows the pre-press frame: the dragged row is not shown as the cursor, and an inactive source panel still looks inactive (Low; measured headlessly during T177's UX review)

**What's wrong:** F39.6 activates the panel and moves its cursor to the pressed row when the drag
starts. But 5.19 "Drag out" runs `drag_source.run` inside the same `CommanderApp::frame` call
that applies that change. `panel_view::show` has already painted that frame with the old state,
and nothing from it reaches the screen until the OS drag loop returns (Q200). So the whole drag
happens over the previous frame. Measured headlessly with the right panel inactive: pressing
`r2` and moving 8 pt paints `r2` with the plain text colour (`#2B2824`) in the drag-start
frame. `r2` first shows the cursor colour (`#1E3A8A`), and the right panel first shows as active,
in the frame *after* the drag. Also, plain clicks in this app commit on release, not on press
(measured: the cursor does not move while the button is held, and moves on release). So before
the threshold, nothing on screen shows which row was pressed either.

**Why it matters:** In the commonest case, dragging the cursor row of the active panel, this is
invisible. It misleads in exactly the F39.7 case that needs the most explanation. If `x.txt`
and `y.txt` are marked and the user drags the unmarked `z.txt`, the screen highlights `x.txt` and
`y.txt` for the whole drag, but only `z.txt` is being dragged. Windows' own drag image (an icon
and a count) is the only correct cue. Then, after the drop, the cursor and the active panel
change all at once, which looks like a side effect of the drop rather than of the press. This is
not a blocker, because F39.8 deliberately leaves the drag image to Windows and that image does
show the count.

**Proposed fix:** delay the OS call by one presented frame. When `drag_start` fires, apply
`start_drag_out` as now (cursor, activation, `pending_drag_out`), call `ctx.request_repaint()`,
and do *not* call `drag_source.run` yet. On the next frame, after the panels are painted with
the new state, call `drag_source.run` only if the primary button is still down. If it was
released in that one frame, drop `pending_drag_out` and let the release be the ordinary end of
the press. That frame was presented, so the screen during the drag shows the pressed row as the
cursor of the now-active panel. The OS loop still starts with the button physically held, which
is what Q200 requires. This needs a 5.19 "Drag out" amendment ("next frame, button still down"
instead of "same frame"). Acceptance: in a headless run, the first frame in which the fake
`DragSource` is called is preceded by a frame whose output paints the pressed row with the cursor
colour and the panel as active.

- [x] T189 (F39, Finding 65): *(Folded into T177's own fix round rather than built separately -
  see `docs/DESIGN.md`'s T177 entry and its 5.19 "Drag out" wording, amended to defer
  `drag_source.run` by one shown frame, only if the button is still down. No separate task
  needed.)*

### 66. After T172, a tall Text-mode line pages forward cleanly with PageDown, but the other ways of moving through it skip or rewind it, and nothing on screen shows how far into the line you are (Low; measured headlessly during T172's UX review)

**Context:** T172 lets PageDown step through one display line taller than the content area,
one content-area of rows at a time (`Viewer::text_row_offset`). I measured it headlessly
(`egui::Context::run`, 500x640 viewer, ppp 1.0, 15px row pitch, `row_capacity` 36) on three
lines: a 1024-byte `\tA\tB...` hard split (71 rows), an all-TAB hard split (142 rows), and a
tall line at EOF. Forward paging is correct: every chunk's first row sits exactly at the content
top (y 41.0), and the last chunk hands off to the following lines with the usual deferred-line
sliver. The gaps below are left over, and T172's own scope did not cover them:

1. **PageUp is not the inverse of PageDown when it enters a tall line from below.** Take a file
   with 5 short lines, the 71-row line, and then short lines. The PageDown tops go: line 0, then
   the tall line (offset 0), then the tall line (offset 36), then `after 003` (byte 1099). From
   1099, one PageUp steps back `page_lines` = 37 *lines*. That passes the tall line and lands at
   byte 0. Rows 33..70 of the tall line, the page the user just read before the current one,
   never come back while paging up. Even a one-line step back would land on the line's *first*
   chunk, not its last. That is the deliberate choice noted in `step_tall_line_up`'s doc
   comment. From the user's side, PageUp should show what was directly above the current page,
   which is the line's last chunk.
2. **The wheel and arrow keys still move by whole display lines, even mid-line.** From chunk 2
   of the 142-row all-TAB line, one ArrowDown or one wheel notch moves `top` to the next line.
   That skips chunks 3 and 4 (72 rows). A mouse-only user can never see anything past the first
   chunk of a tall line. The wheel only ever jumps over it.
3. **End does not reach the end of a file whose last line is tall.** With 100 short lines and
   then a 70-row final line, End lands at `top` 704 (51%). The final line's first 1-2 rows are
   peeking in at the bottom, `eof_visible` is false, and the file's real end is two PageDowns
   further on.
4. **There is no progress cue while paging inside the line.** Between chunks, `top` and
   `page_end` do not change. So the status bar `%` (`page_end / len`) and the scroll bar thumb
   (`top / len`) both stay still until the line's last chunk. On an all-TAB line every chunk is
   blank, so 3 PageDowns in a row show three identical frames: 0%, the same thumb, an empty
   page. That looks exactly like a stall.
5. ~~One row repeats at each chunk boundary.~~ *(Resolved within T172 itself, round 1 fix:
   `row_capacity` is now derived from the galley's own measured row-to-row pitch once it has 2+
   rows, instead of `fonts.row_height`'s estimate - reconfirmed fixed in T172's round-2
   ux-review. No longer part of T190's scope below.)*

**Why it matters:** T172 fixed the main complaint: the content can now be reached. But it can
only be reached one way, forward with PageDown. Every other movement either jumps over the line
(PageUp, wheel, arrows) or stops short of the end (End). With no progress cue, a user paging
through blank or repetitive content cannot tell the viewer is moving at all.

**Proposed fix:** let the renderer resolve row-level targets that the egui-free `Viewer` cannot
compute by itself:
- PageUp, and LineUp at offset 0, set a "land on last chunk" request
  (`text_row_offset = u64::MAX`). `layout_text_page` already clamps `row_offset`, so it would
  resolve this to `((total_rows - 1) / row_capacity) * row_capacity`, which is the same chunk
  sequence PageDown produces. Line-level PageUp should also count rows, not lines, when the page
  it walks back over includes a tall line, so it stops on that line instead of passing it.
- Make LineDown/LineUp (and so the wheel) step `text_row_offset` by one row while the line at
  `top` is taller than the page. Move to the next line only at its last chunk, the same way
  `step_tall_line_down` already works for PageDown.
- Bottom/End lands on the last chunk of the final line when that line is tall.
- Compute `%` and the scroll bar thumb from the byte offset of the first *visible* row
  (`top` plus the galley's char-to-byte offset at `row_offset`), not from `top`. Then both move
  on every chunk.

Candidate task (merged into `docs/DESIGN.md` as T190 by the orchestrator):

- [ ] T190 (F36, Finding 66): Make every Text-mode movement handle a display line taller than
  the content area consistently with T172's PageDown. PageUp (and LineUp at offset 0) entering
  such a line from below lands on its last chunk (the same chunk sequence PageDown produces,
  resolved by the renderer). LineDown/LineUp and the wheel step one row at a time inside it, not
  one whole line. End lands on the final line's last chunk, so EOF is visible. The status bar
  `%` and the scroll bar thumb follow the byte offset of the first visible row, so they move
  between chunks. Headless test: on 5 short lines + a 71-row line + 200 short lines at
  500x640, the sequence of PageUp positions is the exact reverse of the PageDown sequence. End
  on a file ending with a 70-row line sets `eof_visible`. Three wheel notches from chunk 1 of a
  142-row line leave `top` unchanged and `text_row_offset` = 9.

T190 closed the four gaps above across 5 rounds of code+UX review (see its Done note in
`docs/DESIGN.md`), surfacing three more items along the way that were deliberately left out of
its own scope. They're filed here for a future task rather than forgotten.

### 67. `text::prev_line_start` splits a line over 1024 bytes at a different point than reading it forwards does, so paging backward across it can show part of it twice and never quite reach the start (Low; found during T190's review, confirmed pre-existing)

**Context:** `prev_line_start`'s only path when its backward search window contains no LF is a
fallback, `start - MAX_LINE_BYTES`, which assumes the query position is deep *inside* one long
hard-split run. It gives a wrong (non-line-start) result when the query is actually just *past
the end* of one, reached from more than one ordinary line away - a case T190's PageUp (walking
back across a hard split from below) is the first caller to need working correctly, though a
single `LineUp` already showed the wrong offset before T190 too. `docs/DESIGN.md`'s own
Q170/Q171 already accept that "a line over 1024 bytes can split at slightly different points
when reached from above than from below" as a documented limitation - this finding is that
assumption's own user-visible edge, not a new discovery, but T190's reviewers measured its
concrete effect for the first time: PageUp over a hard-split tall line shows some of it twice and
can take more presses than PageDown did to return to byte 0.

**Proposed fix:** either tighten Q171's accepted-limitation wording to explicitly cover this
case, or have `prev_line_start` find the hard-split run's real start within a bounded backward
search and re-derive the forward split from there, rather than assuming its own fallback formula
always lands past a run's end. No task filed yet - this needs a design decision (which of the
two directions above) before being scoped as a `text.rs`-internal fix.

### 68. A tall line under about 1KB that's tall by TAB expansion rather than byte count is still skipped by the wheel and LineUp, same symptom as Finding 66's gap 2 (Low; found during T190's round-3 UX review)

**Context:** `Viewer::is_likely_tall` only flags a line as possibly tall when its byte length is
within 8 bytes of `MAX_LINE_BYTES` (~1024) or it's a hard split. A shorter, TAB-dense line (e.g.
a TSV row with hundreds of short/empty fields) can still wrap to many more rows than the content
area at a normal window width, but never trips this check - so the wheel and LineUp jump straight
over it (the exact "wheel only ever jumps over it" symptom T190 was built to close, just for a
line short enough to dodge the heuristic). PageDown/PageUp/ArrowDown (one press per frame) are
unaffected, because the renderer measures the line itself on those paths.

**Proposed fix (per the round-3 ux-reviewer):** drop the byte-length check on a freshly-entered
line entirely - buffer the speculative step into `pending_rows`/`pending_pages` regardless of
byte length (T190's own `pending_rows` replay-if-not-tall path is now lossless, so this is safe),
and resolve `layout_text_page`'s sentinel before painting rather than after, to avoid the
one-frame "catch-up" lag that would otherwise appear on every short line, not just this narrow
TAB-dense class.

### 69. Two small cleanups left over from T190's own review rounds, no user-visible effect (Low; found during T190's rounds 4-5)

1. `Viewer::pending_pages` actually accumulates a row count (`row_capacity` at record-time), not
   a page count - its field doc and one test's wording say "pages", which is misleading. Either
   rename/re-document it as rows, or change it to accumulate page-units and multiply by the
   resolve-time capacity in `resolve_pending_pages`'s tall branch.
2. The "resolve a sentinel to its last-chunk start" formula (`((total_rows - 1) / row_capacity) *
   row_capacity`) now lives in two places - `layout_text_page` and the round-5 forward-correction
   loop in `show_text_content` - both in `src/ui/viewer_view.rs`. If one is ever changed without
   the other, the round-5 fix's own "is this page already on the last chunk" check could misfire.
   Factor it into one small shared helper.

Separately, round 4's code review noted that a same-frame mixed burst of page-sized and
line-sized speculative moves on a merely-"likely tall" line can silently drop the page-sized one
(because `resolve_pending_rows` runs first and its not-tall replay path changes `top`, which
resets `pending_pages` to 0 before it's resolved) - this loses an occasional keystroke but never
skips or blanks content, and was explicitly accepted rather than fixed. No task needed unless a
future finding shows it's actually noticeable.

### 70. End, Ctrl+End, or dragging the scrollbar thumb to the bottom shows mostly blank space when the file's last line is over 1KB with no trailing line break (Low; found during T191/T192/T193's round-2 UX review, confirmed pre-existing)

**Context:** measured headlessly on a file of 100 short lines followed by a single ~1,100-byte
TAB-dense line with NO trailing newline, at 500x640. End, Ctrl+End, and dragging the scrollbar
thumb anywhere in its lower range all land on a page showing only the final few rows of the
line (6 of 38 rows in the measured case), with the rest of the content area blank, instead of a
full page ending with the line's actual last row. The same thing happens after a simulated file
shrink where the new last line is a 1,024-byte TAB line. This is not caused by T191/T192/T193's
own changes - the reviewer confirmed the pre-T191 code (`HEAD`) already showed a partly-blank
End page for this exact line shape, and in fact T191's hard-split fix already changed WHICH
specific cases happen to work by coincidence (some got better, e.g. a 500x640 minified-JSON file
went from 21/39 rows shown to 23/39; some got worse, e.g. the 1,100-byte TAB line went from 33/38
to 6/38) without anyone having engineered either result - it's a side effect of exactly where
`text::prev_line_start`'s 1KB-aligned hard-split boundaries happen to fall for a given fixture,
not a regression from this specific round.

**Why it matters:** End and dragging to the bottom are two of the most common ways to reach the
end of a file. For a long single line with no line break (a common shape for minified
JSON/JS, base64 blobs, or TSV rows with very long fields), the user can land on a page that's
mostly empty space with only a sliver of real content, with no indication anything is wrong.

**Proposed fix:** when End, a drag to the bottom, or a stale-position correction lands on the
final chunk of an over-`MAX_LINE_BYTES` line that doesn't fill the page, step backward across
that line's own internal hard-split boundaries (the same way the existing EOF back-fill loop
already steps backward across ordinary line boundaries) and enter the previous chunk at the
matching row - using `LAST_CHUNK_SENTINEL`/`LAST_ROW_SENTINEL` when that chunk is itself tall -
repeating until the page is actually full or there's nothing earlier left to show. No task filed
yet; this needs someone to confirm the fix is worth the complexity against how common
very-long-single-line files actually are in practice, versus leaving it as a documented gap.

### 71. Shift+F2's cursor-mode fallback message does not mention marking, and a "two items marked, one a folder" selection silently falls back to a cross-panel compare (Low; found during T216's UX review)

**Context:** after F43 (T216), Shift+F2 has two modes: two or more marked files in the active
panel compare the first two in shown order; otherwise the two panels' cursor files are compared
(F37.1). Verified headlessly through the real keyboard path (`CommanderApp::frame` with synthetic
`RawInput`): with `c.txt` marked and the cursor on `[sub]`, Shift+F2 shows F37.2's
`To compare, put the cursor on a file in both panels.`; with `[sub]` and `c.txt` marked and the
cursor on `a.txt`, it silently compares `a.txt` against the *other* panel's cursor file.

**Why it matters:** in both cases the user has visibly marked things right before pressing
Shift+F2, so they most likely meant marked mode. The F37.2 message only describes the cursor
route, so a user who marked one file (or one file and a folder) is not told that marking a
second file is the other way to compare. The silent cross-panel fallback is recoverable (the
compare window's title and pane headers name both files), but the error text is the one place the
app can explain the mode rules at the moment of confusion.

**Proposed fix:** when cursor mode fails F37.2's check *and* the active panel has at least one
mark, show a message that names both routes, e.g.
`To compare, mark two files in this panel, or put the cursor on a file in both panels.`
Keep the existing F37.2 text when nothing is marked, so the pre-F43 behavior is unchanged for
users who never mark. (Leaving the silent cross-panel fallback itself as designed - Q245 - is
fine; this only changes the error wording.)

- [ ] T222 (F43): When Shift+F2 falls back to cursor mode and F37.2's cursor check fails while the active panel has one or more marks, show `To compare, mark two files in this panel, or put the cursor on a file in both panels.` instead of F37.2's text; unchanged text when nothing is marked. Updates F43.5's `[sub]`-and-`c.txt` example and its test.

### 72. F1 does nothing, with no feedback, inside the drive menu, the bookmark popup and the history popup - the places a user is most likely to want the key list (Low; found during T217's UX review)

**Context:** after F44 (T217), plain F1 opens the Keyboard shortcuts window from the panels
(with or without a quick search) and from the command line. Per Q247 it is swallowed by the drive
menu (Alt+F1/Alt+F2), the bookmark popup (Ctrl+D) and the history popup (Ctrl+Up/Ctrl+Down),
and by the path field. Verified headlessly through `CommanderApp::frame` with synthetic `RawInput`
(`ui/mod.rs` test `f1_does_nothing_with_a_popup_open`): the popup stays open and
`key_help_window` stays `false`; nothing on screen changes.

**Why it matters:** F1 is the conventional "help" key on Windows, and the help window F44.4
plans has dedicated sections for exactly these three popups (`Drive menu`, `Bookmark popup`,
`Command history popup`). A user who opens one of them and wonders which keys it takes is the
user most likely to press F1 - and gets a silent no-op. The popups are transient and hold no
typed state worth protecting (unlike the path field, which closes on focus loss and would lose
its edited text, so Q247's exclusion of the path field is right). Closing a popup first is
already what every other dispatched command does (5.2/5.8/5.17).

**Proposed fix:** take Q247's recorded alternative for the three popups only: in
`map_drive_menu_key`, `map_bookmark_menu_key` and `map_history_menu_key`, map plain F1 (exact
`Modifiers::NONE`) to `Command::ShowKeyHelp`; the existing dispatch preamble closes the popup and
opens (or focuses) the window. Keep the path field and modal dialogs unchanged. Update
`KEY_HELP`'s `Everywhere` row (or the three popup sections) so the F44.8 coverage test still
passes. Optional - only worth doing once T219 makes the window visible; leaving Q247 as is
remains a defensible choice.

- [ ] T223 (F44): Plain F1 in the drive menu, the bookmark popup and the history popup closes the popup and opens (or focuses) the Keyboard shortcuts window, via `Command::ShowKeyHelp` in `map_drive_menu_key`/`map_bookmark_menu_key`/`map_history_menu_key`; the path field and modal dialogs still ignore F1 (Q247). Updates Q247, F44.1, F44.9's "drive menu open" example, `KEY_HELP` and their tests. Deps: T219.

### 73. `KEY_HELP`'s key labels mix three formats, and a few action texts need prior knowledge to read (Low; found during T218's UX review)

**Context:** T218 copies 5.23's "KEY_HELP's rows" into `src/ui/key_help.rs` word for word (checked
row by row). Its coverage tests pass (`cargo test --lib key_help`: 24 passed). The window that
draws the table (T219) does not exist yet, so the column widths below are estimates (about 7 px a
character in the 14 px body font). T219's review should measure them.

**What's wrong:**
1. *Chord spelling.* The same chord is written three ways: `Quick search (Alt + letters)` (the
   title), `Alt+ a letter or digit` (Panels row) and `Alt+F1` everywhere else. `Ctrl+D, Ctrl+,,
   Ctrl+Shift+Enter, ...` (Command line) shows `,,`, which looks like a typo. `/` usually means
   "each in turn" (`Home / End` = first / last row), but `Ctrl+Up / Ctrl+Down` -> `Open the
   command history` uses it for keys that do the same thing. Other rows use `,` for that (`Up,
   Ctrl+Up`, `Esc, Ctrl+D`).
2. *Shortened modifiers read as plain keys.* `Ctrl+F3 / F4 / F5 / F6` sits two rows below plain
   `F4` = `Edit the file`. A user scanning the list can read `F4` here as plain F4. The same goes
   for `Shift+Up / Down / PageUp / PageDown` against plain `Down`. Other rows repeat the
   modifier (`Ctrl+Left / Ctrl+Right`, `Alt+F1 / Alt+F2`), so the list is not consistent either.
3. *Key column width.* F44.5 makes the key column as wide as the widest label. The widest label is
   the 48-character Command line row `Ctrl+D, Ctrl+,, Ctrl+Shift+Enter, Alt+F1, Alt+F2`, about
   340 px. That leaves about 270 px for actions at the default 640 px width and about 110 px at the
   480 px minimum. The longest actions, such as the embedded-viewer row, would then wrap to 5 or 6
   lines. The next widest labels are about 36 characters.
4. *Actions that need prior knowledge:*
   - Drive menu `Alt+F1 / Alt+F2` -> `Close, or move the menu to the other panel`: the text does
     not say which key does which.
   - Command line `Enter` -> `Run the command: cd <path> here, anything else in the terminal`:
     "here" and "the terminal" are unclear. The app has no terminal of its own; it opens a new
     window (F21.2).
   - Viewer `(embedded application)` -> `Only Esc and F1 act, once a click on the status bar
     gives the viewer the keyboard back`: the key label is not a key, and the sentence puts the
     condition after the result.
   - Settings `Enter` -> `OK` / `Esc` -> `Cancel`: these name buttons instead of saying what
     happens to the user's changes.
   - Bookmark popup `Insert` -> `Add the panel's folder`: it does not say the folder becomes a
     bookmark.

**Why it matters:** this window is where a user who does not know the key scheme learns it.
Formatting that makes `F4` look like a plain key, or a key column that leaves 110 px for actions,
works against that purpose. These are text-only changes to one table and to 5.23, and the
coverage test checks chords, not labels, so it stays green.

**Grouping and completeness:** both are fine. No row is in the wrong section. Ctrl+, is correctly
under Panels and Command line, not Everywhere, because it does not work in the other windows.
Nothing from the app's key scheme is missing: the Queue window can only be opened with the mouse
(F16.1, Q50), and the mouse is out of scope for this list. `Everywhere` slightly overstates F1,
which does nothing in popups, dialogs or the path field. Finding 72 / T223 already covers that.

**Proposed fix (5.23 and `KEY_HELP` together):**
- Write the quick-search chord `Alt+letter` in both the title and the row:
  `Quick search (Alt+letter)` and `Alt+letter, Alt+digit`.
- Use `/` only when the action is split the same way ("respectively"). Use `, ` between keys
  that do the same thing, and always repeat the modifier. For example: `Ctrl+Up, Ctrl+Down` ->
  `Open the command history`; `Up, Down, Home, End` -> `Move the highlight`.
- Split the long rows:
  - sorting into four rows, `Ctrl+F3` `Sort by name (press again to reverse)` and the same for
    Ctrl+F4, Ctrl+F5 and Ctrl+F6;
  - `Shift+Up / Shift+Down` and `Shift+PageUp / Shift+PageDown` (`Mark or unmark while moving one
    row / one page`);
  - the Command line catch-all into one row per key, each `As in the panels; the command line
    keeps its text`, or name the action instead (`Ctrl+D` -> `Open the bookmark popup`, ...).
- Reword:
  - drive menu `Alt+F1 / Alt+F2` -> `On the menu's own side: close it; on the other side: move
    it there`;
  - command line `Enter` -> `Run the command (cd <path> changes this panel's folder; anything
    else runs in a new terminal window)`;
  - viewer row: keys `Embedded program`, action `After you click into it, keys go to the program;
    click the viewer's status bar to get Esc and F1 back`;
  - Settings `Enter` -> `Save and close (OK)`, `Esc` -> `Close without saving (Cancel)`;
  - bookmark `Insert` -> `Bookmark the panel's folder`.

Best merged before T219, so T219's layout review measures the final widest label.

- [ ] T224 (F44): Make `KEY_HELP`'s texts consistent (5.23 and `src/ui/key_help.rs` together):
  - Write chords one way: `Alt+letter` in both the quick-search title and its Panels row. Use `/`
    only for "respectively" and `, ` for keys that do the same thing. Always repeat the modifier
    (no `Ctrl+F3 / F4`).
  - Split the long rows into separate rows: sorting (one row per Ctrl+F3-F6), Shift-marking
    (rows vs pages) and the Command line `Ctrl+D, Ctrl+,, ...` catch-all.
  - Reword the drive-menu Alt+F1/Alt+F2 row, the command-line Enter row, the embedded-viewer row,
    Settings Enter/Esc and bookmark Insert as in finding 73.
  - Update F44.4's section title list and the `section_order_and_titles_match_f44_4` test to
    match.
  - Deps: T218. Merge before T219.

**T224 review note (Finding 73 follow-through):** every rewording and row split from Finding 73 is
in place. One leftover from T224's own diff: the command-line `Enter` action ended with
`..., F21.2)`. That is a design-doc cross-reference and should not be shown to users. In a
keyboard-shortcuts list it also reads like a function key ("F21"). It was sent back during T224's
review to be removed from both 5.23 and `KEY_HELP`. The wording Finding 73 proposed has no
`F21.2`.

### 74. The command-history section title still uses `/` for two keys that do the same thing, and the command line's `Ctrl+PageUp / Ctrl+PageDown / Ctrl+\` row is now the widest key label (Low; found during T224's UX review)

**What's wrong:**
1. T224 changed the Panels and Command line rows to `Ctrl+Up, Ctrl+Down` -> `Open the command
   history`, following Finding 73's comma rule. The section title a few rows below still reads
   `Command history popup (Ctrl+Up / Ctrl+Down)`. The two keys do the same thing (both open the
   popup), so by the rule the table now follows, the title should use a comma. It is the only
   same-action `/` left in the table. Every other `/` row is a "respectively" pair: `Up / Down` ->
   one row (up / down), `Home / End` -> first / last, `Alt+F1 / Alt+F2` -> left / right, and the
   bookmark `Ctrl+Up / Ctrl+Down` -> up / down. Those are right as they are.
2. Before T224, the widest key label was the 48-character catch-all row. That row has been split.
   The widest label is now the Command line's `Ctrl+PageUp / Ctrl+PageDown / Ctrl+\` at 36
   characters, about 250 px in the 14 px body font. The next widest is
   `Shift+PageUp, Shift+PageDown` at 28 characters, about 195 px. At the 480 px minimum width
   (F44.5), the 36-character label leaves only about 190 px for actions. This is an estimate,
   because the T219 window does not exist yet.

**Why it matters:** (1) The same chord pair is spelled two ways within a few rows of each other,
so a reader cannot tell whether the difference means anything. (2) One row sets the width of the
key column for the whole window, and splitting that row (as T224 did for the sort keys) would
free about 55 px for every action at the minimum width.

**Proposed fix:**
- Rename the title to `Command history popup (Ctrl+Up, Ctrl+Down)` in F44.4, 5.23, `KEY_HELP` and
  `section_order_and_titles_match_f44_4`.
- Only if T219's measurement shows that actions wrap badly at 480 px: split the command line's
  `Ctrl+PageUp / Ctrl+PageDown / Ctrl+\` row into three rows. The labels are `Ctrl+PageUp`,
  `Ctrl+PageDown` and `Ctrl+\`, with the actions `Go to the parent folder, as in the panels`,
  `Open the folder, archive or file under the cursor, as in the panels` and
  `Go to the root of the drive or share, as in the panels`.

- [ ] T225 (F44): Spell the command-history section title `Command history popup (Ctrl+Up,
  Ctrl+Down)` in F44.4, 5.23, `KEY_HELP` and `section_order_and_titles_match_f44_4`. This matches
  the comma rule the table's rows now follow. (Narrowed after T219's re-review: the conditional
  split of the command line's `Ctrl+PageUp / Ctrl+PageDown / Ctrl+\` row is dropped - measured
  layout at 480 px does not need it.) Needs ux-reviewer APPROVE. Deps: T224.

### 75. Keyboard shortcuts window: section titles look exactly like key labels, so the 14 groups do not read as groups (Medium; found during T219's UX review - change requested on T219 itself)

**How this was checked:** headless only. A scratch crate (outside the repo) drove
`key_help_view::show_window` through a real, non-embedded immediate viewport with synthetic
`RawInput` at 640x560, 480x360 and tall 640x2400 / 480x2900 (to get every row painted), Light
and Dark, read every `Shape::Text` rect and colour, and software-rasterised the tessellated output
to PNGs in the session scratchpad. No real window was opened.

**What's wrong:** `src/ui/key_help_view.rs:257-261` paints each title as
`RichText::new(title).strong().color(palette.text)`. In egui, `strong()` only changes the colour,
and an explicit `.color(..)` replaces that colour. This app's strong colour is `text` anyway
(`palette::visuals_for` sets every `fg_stroke` to `text`). So the measured title is identical to a
key label: same x (8 px), same 15 px line height (body font), same colour (`#2B2824` Light,
`#E7E4DD` Dark), and the same 18 px pitch down to its first row. At 640 px, the only cue is
`Alt+F4` (text ends at y=59), a 1 px separator at y=63.5, and `Panels` (y=68). That is a 9 px gap
where rows have 3 px. In Light, the separator `#E6E1D7` on `#F6F4F0` has a contrast of about
1.2:1, which is barely visible.

**Why it matters:** `Esc` appears in 10 of the 14 sections, with 10 different meanings, so the
section is what tells the reader what a row means. In the rendered list, `Queue window` / `Esc` /
`Close` looks like two key rows, one of them without an action. `Command line` / `Enter` / `Esc`
looks like three keys. F44.5 asks for "strong" titles, but as written that gives them no emphasis.

**Proposed fix (T219 rework):** draw titles in egui's `Heading` text style, as dialog titles do
(`ui.heading(..)` in `dialogs.rs`): `RichText::new(title).heading().color(palette.text)`. Keep
the separator, and add `ui.add_space(ui.spacing().item_spacing.y)` before each separator so a
group break is clearly larger than a row break. F44.5 explicitly lets the UX review adjust the
spacing. The widest title, `Command history popup (Ctrl+Up / Ctrl+Down)`, is 272 px in the body
font, so about 390 px in Heading. That still fits the 464 px content width at the 480 px minimum.
The designer should change F44.5's "strong" to "Heading text style", because `strong()` has no
visible effect in this app.

**Not changing:** key labels stay in `palette.text`. They are what a reader scans for, and muting
them would make them harder to read while doing nothing for the grouping problem. Once titles are
headings, the two columns are already clearly separated by the 24 px gap and the shared left edge
of the action column.

**Measurements for Findings 73/74 (estimates vs. real):** the widest key label,
`Ctrl+PageUp / Ctrl+PageDown / Ctrl+\`, measures 219.4 px (Finding 74 estimated about 250). The
next widest, `Shift+PageUp / Shift+PageDown`, is 187.7 px. Actions start at x=251.4 (8 margin +
219.4 + 16 gap + 8 egui item spacing). The action column is about 380 px wide at 640 and about
221 px at 480 (Finding 74 estimated about 190). At 640, 93 actions take one line and 4 take two.
At 480, 73 take one line, 20 take two and 4 take three: `Compare two files...`, the command line
`Enter`, the command line `Ctrl+Shift+Enter`, and `Embedded program`. The furthest right any text
reaches is 472.4 px against a content edge of 472, so nothing overflows. Neither layout looks
cramped, so **T225's conditional split of the `Ctrl+PageUp / Ctrl+PageDown / Ctrl+\` row is not
needed**. Splitting it would only gain about 32 px. T225 can be reduced to the title rename.

- [ ] T227 (F44): (only if T219 is merged without Finding 75's fix) Draw each Keyboard shortcuts
  section title in the `Heading` text style and add one `item_spacing.y` of space before each
  section separator. Update F44.5's "strong" to "Heading text style". Needs ux-reviewer APPROVE.
  Deps: T219.

**T219 re-review (Finding 75 fixed in T219 itself; T227 is no longer needed):** checked headless
again with the same scratch probe (real non-embedded immediate viewport, synthetic `RawInput`,
640x560 / 480x360 / tall 640x2400 / 480x2900, Light and Dark, software-rasterised PNGs; no real
window). Titles now paint with a 21 px line height against 15 px for rows (Heading vs Body). The
measured ink cap height is 14 px for `Everywhere` and 10 px for a body row, so titles are about 1.4x
larger and clearly read as group headers in both themes. Section breaks, measured in ink at 640x560:
the last row's descender ends at y=63, the separator is at y=72, and the `Panels` cap starts at
y=80. That is 8 px clear above the line and 7 px below it, so the line sits centred in the break.
The title's baseline (y=93) is 9 px above its first row's ink (y=103), about the same as the 6-8 px
gap between rows. The break between groups (16 px of ink gap plus the line) is about twice the
break between rows. That is clearly visible without looking padded. The 480x360 layout gives the
same numbers. The widest title, `Command history popup (Ctrl+Up / Ctrl+Down)`, measures 376.3 px
(x 8.0-384.3; estimated at about 390), which leaves 88 px to the 472 px content edge at 480 wide.
No text reaches past 472.4 px, the same as before. Keyboard scrolling (Up/Down/PageUp/PageDown/
Home/End) still settles correctly with the taller titles. Remaining nits, not blocking:
`src/ui/key_help_view.rs:248-249`'s doc comment still says "a strong `palette.text` title". The
Light separator is still about 1.2:1 against the background, but the headings now carry the
grouping, so that no longer matters.

### 76. F1 from the Settings, Queue, viewer or compare window opens the shortcuts list at the top, so the section for the window you are in is 10-13 sections down (Low; found during T220's UX review)

**How this was checked:** I read T220's diff and ran its headless tests (`cargo test --lib f1_` and
`key_help`, 52 + 55 passed). The section order comes from F44.4 and the row geometry from
Finding 75's T219 measurements: 21 px titles, about 18 px rows, 640x560 initial size. I did not
render anything new, because T220 adds no visible UI.

**What's wrong:** T220 makes plain F1 open the one shared Keyboard shortcuts window from four
more windows. That part is right (see below). But the window always opens scrolled to the top,
at `Everywhere` / `Panels`. The sections for the windows T220 adds come last: `Settings window`
is 10th, `Queue window` 11th, `Viewer (F3)` 12th and `Compare (Shift+F2)` 13th. With the roughly
100 rows above them, they are several 560 px pages down. So someone who presses F1 in the viewer
first sees panel and command-line keys that do nothing in the window they just came from.

**Why it matters:** in these four windows, F1 means "what can I press here?". With the list
starting at the top, the user has to know the sections are ordered by window and scroll or page
past about 9 sections to find the answer. The main window does not have this problem, because
its sections come first.

**Proposed fix:** keep the one shared window with every section (Q246/Q249 stand; this is not the
rejected "only the active context's section" alternative). When the window is opened or brought
to the front from one of these four windows, scroll it so that window's section title is at the
top. F1 from the main window keeps today's behaviour. One way to do it: `open_key_help` takes an
`Option<KeyHelpSection>`, which `key_help_view` reads once with `scroll_to_rect(.., Align::Min)`
on that section's title and then clears. Keyboard scrolling (F44.6) is unchanged.

- [ ] T228 (F44): Opening or focusing the Keyboard shortcuts window with F1 from the Settings,
  Queue, viewer or compare window scrolls that window's own section (`Settings window`,
  `Queue window`, `Viewer (F3)`, `Compare (Shift+F2)`) to the top of the list. F1 from the main
  window keeps today's top-of-list behaviour. The section set and order (F44.4) are unchanged.
  Needs ux-reviewer APPROVE. Deps: T220.

### 77. T197's stand-in "Connect to server" dialog can already be opened from the command line. It has no fields, and Enter does what its missing OK button would do (Low, temporary; found during T197's UX review)

**How this was checked:** I built a scratch binary against the `commander` lib and drove
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput` (1100x700, no
window). `AppState::new` installs `NoRemoteConnector`, as `main.rs` does today.
`open_typed_path(Left, "sftp://bob@example.invalid/")` returned `Ok(())` and set
`state.dialog = Some(Dialog::RemoteCredentials { .. })`. The rendered frame showed
`Connect to server`, then `The server "sftp://example.invalid" needs a user name and password.`
in `error_text` red, then one `Cancel` button. Pressing Enter with nothing focused replaced it
with `Cannot reach the server "example.invalid": Remote servers are disabled in this build (no
remote connector configured).` and an OK button.

**What's wrong:** the placeholder is not unreachable. `open_url` (src/app.rs:4007-4009) opens
`Dialog::RemoteCredentials` before any connector runs whenever the URL names a user and no
password is known. So typing `cd sftp://user@host` in the command line or the path editor
reaches it today. The dialog then:
- asks for a user name and password but has no field to type them in;
- shows only Cancel, but `resolve_dialog_enter` (src/ui/mod.rs:5701-5702) still runs
  `confirm_dialog` on Enter when no button is focused. That starts a connect with the prefilled
  user and an empty password. Today this only produces the "disabled" error above. Nothing is
  sent anywhere, because `NoRemoteConnector` refuses every server.
- gives a different answer than `cd sftp://host` (no user) for the same "remote is off" state.
  That path goes straight to the "Remote servers are disabled" error.

`Dialog::HostKey` cannot be reached today. Only a connector's `HostKeyUnknown`/`HostKeyChanged`
error opens it, and `NoRemoteConnector` never returns either. After T197's review fix round,
`resolve_dialog_enter` sends an unfocused Enter on `HostKeyPrompt::Changed` to Cancel, as F41.4
requires. On `HostKeyPrompt::New`, Enter still confirms (Trust), which is F41.4's own default.
But the placeholder never shows the fingerprint, so under a real connector that Enter would
trust a key the user was never shown.

**Why it matters:** right now this is only a confusing dead end. Cancel and Escape close it,
nothing is stored or sent, and it lasts only until T198. It turns into a real trust and
credentials problem only if a real connector is installed (T206) while either placeholder is
still in place. The task order already puts T198 before T206. I am recording this so that order
does not get changed by accident.

**Proposed fix:** none for the placeholder itself, because T198 replaces it. T198's review should
confirm that `show_remote_placeholder` is fully gone and that Enter in both real dialogs
matches their visible default button. T206 should not start until T198 is done.

- [ ] T229 (F41): Before T206 installs a real `RemoteConnector`, confirm that T198 has fully
  removed `show_remote_placeholder` from `src/ui/dialogs.rs`. Confirm too that Enter in
  `Dialog::RemoteCredentials` and `Dialog::HostKey` only does what a visible, enabled button
  does. This is an ordering and acceptance check, not new UI: make T206 depend on T198 if it
  does not already. Deps: T198.

### 78. T198's host-key dialogs: the trusted/offered fingerprints are hard to compare, and the Changed dialog's wording gives no next step (found during T198's UX review)

**How this was checked:** rendered headlessly via `egui::Context::run_ui` with synthetic
`RawInput` on the real `CommanderApp::frame`, CPU software-rasterized to PNG, at 1200x800, 640x480
and 400x600, with real-length SHA256 fingerprints (including a pair differing only in the last
character) and a long hostname. See T198's review notes for the probe's scratchpad location.

**Why it matters:** the "Trusted key"/"Key now offered" lines are plain proportional-font labels
at different horizontal offsets (their prefix text differs in width), so comparing the two
fingerprints means re-finding your place on every glance; the proportional UI font also renders
lowercase `l` and capital `I` almost identically, which base64 fingerprints use freely. This is the
dialog a user relies on to tell "admin rotated the key" apart from "someone is doing a
man-in-the-middle attack" - a misread here has real consequences. Separately, F41.4's Changed text
explains the risk but never tells a non-expert user what to actually do about it, and the two
fingerprint lines read as "old" vs "new" only via their order, not their wording, which is easy to
miss under stress.

**Proposed fix (layout/rendering, no spec-text change - covered by T198's own fix round, not
filed as a separate task):** lay the trusted/offered lines out in a 2-column grid with the
fingerprint value in a monospace font, and cap the host-key dialogs' width to a comfortable
reading width instead of letting the longest line stretch the modal to the full window.

**Proposed fix (spec wording, for the designer - filed below as T230):** add a plain
"what to do" sentence to F41.4's Changed text (e.g. telling the user to Cancel and check with
the server's administrator if they weren't told the key changed), and consider relabeling the two
lines so old/new is explicit in the words themselves (e.g. "Previously trusted key:" /
"New key offered now:") rather than only by position. Also consider letting the user copy the
offered fingerprint (labels are currently not selectable, `main.rs:289`), so it can be checked
against one the administrator sent separately.

- [ ] T230 (F41): Designer: revise F41.4's `Changed` host-key text to add a plain next-step
  sentence for a non-expert user (e.g. "If you were not told that this server's key changed,
  click Cancel and ask the server's administrator."), and decide whether to relabel the trusted/
  offered lines so old-vs-new is explicit in the wording itself, not just their order. Optional:
  specify making the fingerprint value selectable/copyable. Programmer then updates the message
  helpers and dialog text in `src/ui/dialogs.rs`/`src/app.rs` to match, with ux-reviewer APPROVE
  again since it's a `src/ui/**` change. Deps: T198.

### 79. Connecting view: long log lines are hard-clipped mid-glyph, even at the default window size, so the SSH host-key fingerprint line is always cut off (MAJOR; found during T270's UX review - change requested on T270 itself)

*(Resolved in T270's fix round (T273). Re-checked headlessly with the same offscreen-rasterized `CommanderApp::frame` probe at 1200x800 and 626x322, at 1x and 2x, in Light and Dark. The host-key line now wraps: 2 rows at 1200 wide (break before `SHA256:`) and 4 rows at 626 wide. Wrapped rows are indented to the text column (x=54.4), and the time stays in its own column, level with the first row. The text galley's right edge is 287.4 against a clip of 287.0; the 0.4 px is glyph advance, not ink, and no glyph is cut.)*

**How this was checked:** a scratch binary against the `commander` lib drove the real
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput` (no window).
A probe `RemoteConnector` emitted F51.3's SSH lines through `ConnectReporter::line` and then
held. The frame was CPU-rasterized to PNG at 1200x800 and at the minimum window size
(626x322, `min_inner_size_floor`), at 1x and 2x, in Light and Dark.

**What's wrong:** each log row is `ui.horizontal(..)` + `ui.colored_label(palette.text, text)`
(src/ui/panel_view.rs:1338-1345). egui's horizontal layout gives labels `TextWrapMode::Extend`,
so a long line is laid out as one row wider than the log. The `ScrollArea`'s content rect then
runs past the viewport (measured: content `[20.0 .. 632.9]` against a clip that ends at x=584
at 1200 wide, and at x=287 at minimum width). The only thing that stops the text is the hard
clip rect:
- At 1200x800, `The server's host key is ssh-ed25519 SHA256:...` is cut at x=584, 49 px short
  of its end (`...S7aHcL|dFgE5o.`), with no ellipsis.
- At 626x322, the cut is mid-glyph at x=287: `...ssh-ed25519 SHA|` and
  `srv.example.com is 192.0.2.10 (and 1 mo|`.

The table right next to it uses `…` for overflow (`right…`, `25-1…`), so the two panels
handle overflow differently.

**Why it matters:**
- The host-key line comes up on every first SSH/SFTP/SCP connect, and its whole point is the
  fingerprint, which is the part that gets cut.
- A line cut mid-word with no ellipsis looks like a rendering bug, not like truncation.
- There is no horizontal scrollbar or tooltip, so the rest of the line can't be reached at all.

**Proposed fix:** wrap each log line's text in its own column. The time stays in its column,
top-aligned with the first wrapped row:
- use `Layout::left_to_right(Align::Min)` for the row;
- use `ui.add(egui::Label::new(RichText::new(text).color(palette.text)).wrap())` for the text.

The scroll content then never gets wider than the viewport. A truncate-with-`…` plus hover
tooltip (`Label::truncate()`) would match the table instead, but wrapping is better here
because the fingerprint should be readable without hovering. Check: at 626x322 no text shape's
right edge is past the log's clip rect, and the host-key line's galley has more than one row.

- [x] T273 (F51): Connecting view log rows wrap instead of overflowing (F51.2): the row
  layout is `left_to_right(Align::Min)` and the line text is a wrapping `Label`, so no line is
  wider than the log. Test (headless): with the F51.3 SSH host-key line at a 300 px-wide panel,
  every log text shape's rect lies inside the log's clip rect, and that line's galley has 2 or
  more rows. Needs ux-reviewer APPROVE. (Can be folded into T270's fix round.)

### 80. Connecting view: the heading has no emphasis, because `.strong()` does nothing after `.color()` (MINOR; found during T270's UX review)

*(Resolved in T270's fix round (T274). The dead `.strong()` is gone, and the heading is body + 2 pt. Measured galley height: 17.0 px for the heading vs 15.0 px for each log line. In the rendered PNGs it reads as a distinct, larger heading in both themes.)*

**What's wrong:** the heading is `RichText::new(view.title).color(palette.text).strong()`
(src/ui/panel_view.rs:1307). In egui 0.36, `RichText::get_text_color` returns the explicit
`text_color` first, so `strong` (which only picks `strong_text_color`) has no effect. Measured
in the headless render: the heading and every log line have the same font size (galley height
15.0), the same colour (`#2B2824` in Light) and the same weight. The heading looks like the log's
first line with a bigger gap above it. F51.2 asks for "`palette.text`, strong".

**Why it matters:** the busy state is clear anyway (the time column and the Cancel button show
it), so this is not blocking. But the heading is the one line that says what is happening, and
it doesn't stand out from the step lines under it. The task's colour test passes, because it
checks colour only.

**Proposed fix:** keep `palette.text`, and get the emphasis from size, since the app's fonts
have no bold face. For example `.size(body_size + 2.0)`, or `TextStyle::Heading` if its size
fits the panel. Drop the dead `.strong()`. The designer may want to change F51.2's wording from
"strong" to "larger" so the spec says what can actually be rendered.

- [x] T274 (F51): Connecting view heading is visibly emphasised (F51.2): keep `palette.text`,
  render it larger than body text (e.g. body + 2 pt), and remove the no-op `.strong()`. Test:
  the heading galley's height is greater than a log line's. Needs ux-reviewer APPROVE.

### 81. Connecting view: the gaps are 11 px above the log and 3 px above Cancel, not the 8 px and 8 px F51.2 asks for (MINOR; found during T270's UX review)

*(Resolved in T270's fix round (T275). Measured at both 1200x800 and 626x322: heading bottom y=90.0 to log viewport top y=98.0, an 8.0 px gap; log viewport bottom to Cancel top is also 8.0 px (254.0 to 262.0 wide, 252.0 to 260.0 at the minimum size).)*

**What's wrong:** measured from the headless rects at 1200x800:
- The heading ends at y=88.0 and the log viewport starts at y=99.0, an 11 px gap. That is
  `add_space(GAP)` plus egui's `item_spacing.y` of 3 px (src/ui/panel_view.rs:1308), so 3 px
  too much.
- The log viewport ends at y=264.0 and the Cancel button starts at y=267.0, a 3 px gap. No
  `add_space(GAP)` is applied before `ui.button("Cancel")` (src/ui/panel_view.rs:1349), and
  `log_h` (line 1318-1319) reserves only `item_spacing.y`. That is 5 px too little.

**Why it matters:** with only 3 px of space, Cancel sits right under the last log line and reads
as part of the log rather than as a separate action. The two gaps also don't match each other.

**Proposed fix:**
- Use `ui.add_space(GAP - item_spacing.y)` after the heading.
- Use `ui.add_space(GAP - item_spacing.y)` before the button.
- Include the same amount in `log_h`'s reserve, so the button still fits at the minimum height.

Check: both gaps measure 8.0 px.

- [x] T275 (F51): Connecting view spacing matches F51.2: exactly 8 px from heading to log and
  from log to Cancel (adjust for egui's `item_spacing.y`, and reserve the extra space in
  `log_h`). Test: the measured rect gaps equal 8.0 px. Can be bundled with T273/T274.

### 82. Connecting view: the Cancel button moves down each time a log line arrives (Low, nice-to-have; found during T270's UX review)

*(Merged into `docs/DESIGN.md`'s task list as T276, under "Tasks for F51/F23 UX follow-ups" - that is now the authoritative copy of this task's checkbox.)*

**What's wrong:** Cancel sits right under the log, and the log is only as tall as its lines. So
until the log fills the panel, every new line pushes the button down one row (21 px), from
y=267 with 8 lines to y=738 with 100 lines at 1200x800.

**Why it matters:** a user aiming for Cancel can have it move away just as they click. The harm
is small: lines arrive slowly, Esc also cancels, and a click on the empty view does nothing. It
is still a moving click target.

**Proposed fix (designer's call, since it changes F51.2's layout):** pin Cancel to the bottom
of the view, with the log taking all the space between the heading and the button. The button
then stays put. Another option is to put it beside the heading, top-right.

- [ ] T276 (F51): Designer: decide whether the Connecting view's Cancel button should be
  pinned (bottom-left of the view, log filling the space above it) so it doesn't move as lines
  arrive; if so, amend F51.2 and implement it. Needs ux-reviewer APPROVE.

### 83. The status line letter-spaces a long pending status across the panel when it wraps at a narrow width (Low; pre-existing, seen during T270's UX review)

*(Merged into `docs/DESIGN.md`'s task list as T277, under "Tasks for F51/F23 UX follow-ups" - that is now the authoritative copy of this task's checkbox.)*

**What's wrong:** at 626x322 with `Connecting to sftp://a-very-long-host.example:2222...`, the
status line wraps to 2 rows. The first row `Connecting to` is painted with its letters spread
across the whole panel width (`C o n n e c t i n g   t o`). The second row's galley ends at
y=323.0, which is 1 px past the window's bottom edge (322). T270 doesn't touch this code. It
comes from the existing F23.3 status line, but F51 makes long pending statuses more common.

**Proposed fix:** draw the pending status as one row, truncated with `…` and with a hover
tooltip, the way the path header already does. Do not wrap it.

- [ ] T277 (F23): The pending status line truncates to one row with `…` (and a hover tooltip)
  instead of wrapping or justifying. Test (headless): at 626x322 with a 50-character pending
  status, the status text galley has exactly 1 row and lies inside the window. Needs
  ux-reviewer APPROVE.

### 84. Connecting view: a very long host name makes the heading so tall that Cancel is pushed out of the view and the log shrinks to a clipped sliver (MINOR; found during T271's rendering check)

*(Merged into `docs/DESIGN.md`'s task list as T278, under "Tasks for F51/F23 UX follow-ups" - that is now the authoritative copy of this task's checkbox.)*

**How this was checked (T271):** the T270 scratch probe (headless, no window): the real
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput`, a held probe
`RemoteConnector` writing lines through `ConnectReporter::line`, CPU-rasterized to PNG. Runs
covered 3 lines and 100 lines (every 7th line long enough to wrap), Light and Dark, 626x322
(`min_inner_size_floor`) and 1200x800, at 1x and 2x. The heading comes from the real
`open_typed_path` -> `PendingNav::status` path (`Connecting to {server.address()}...`, src/app.rs:5051).
Note that this text never includes the user name. `sftp://a-very-long-user@a-very-long-host.example:2222`
renders as `Connecting to sftp://a-very-long-host.example:2222...`, so longer host names were
used to reach and pass the length T271 asks for.

**What's fine (no action):**
- Time column: in every render, each time text's right edge is identical (46.4 px for
  `0.0 s`..`1.5 s`, 53.8 px when `10.1 s` is present). Each row's time top equals its text top,
  including the first row of 3- and 5-row wrapped lines. Continuation rows stay under the text
  column (x=54.4/61.7), not under the time.
- The heading wraps inside the margin. At 91 characters it is 4 rows at 626 px wide
  (right edge 281.7 px against an inner edge of 297 px) and 2 rows at 1200 px.
- Gaps are 8 px. Cancel's label is centred: 4.0/4.0 px horizontal and 1.5/1.5 px vertical padding.
- Background radius is `CornerRadius::same(8)` = `CONTAINER_RADIUS`, the same as the table area
  next to it, in every render.
- With 100 lines, Cancel's bottom edge is exactly the inner bottom (278 px at 626x322), not past it.

**What's wrong:** the heading's height has no limit (src/ui/panel_view.rs:1328-1332, a plain
wrapping `ui.label`). The log's height budget is "whatever is left"
(`log_h = (available - GAP - button_h).max(0.0)`, :1343). A long enough heading therefore uses up
the budget. With a legal 4x60-character-label host name (`sftp://u@aaa...a.aaa...a.aaa...a.aaa...a.example:2222`)
at 626x322, the heading is 11 rows (73..260 px, 187 px tall). The log is cut to a 10 px sliver
(clip 268..278), showing only the top of one row (`0.1 s a-very-long-host.example is ...`) cut
mid-glyph, not the newest line. **Cancel is not painted at all**: it is laid out at
y>=278 and the view's own `shrink_clip_rect(inner)` clips it away. At 1200x800 the same heading
is 6 rows and everything still fits. A 91-character host is fine at both sizes.

**Why it matters:** Cancel is the view's only visible control. Hiding it leaves only Esc, which
the user cannot see. The log is the reason the view exists, and it loses the newest line in
exactly the slow, odd-address case where the user is watching it. It needs a very long host
name and a near-minimum window, so it is MINOR. The same input also makes the status line
(#83/T277) wrap to 3 rows, ending at 338 px, 16 px past the window's bottom (322). That is more
evidence for T277; it adds no new task.

**Proposed fix:** cap the heading at 2 rows. Use a `LayoutJob` with
`wrap.max_rows = 2` and `wrap.break_anywhere = true`, so it elides with `…`, and show the full
text on hover. The status line and the Settings field still show it in full. Then the heading
can never take more than about 34 px, and Cancel plus at least a few log rows always fit at the
minimum size. If T276 pins Cancel to the bottom, also make sure Cancel's rect is reserved
before the heading is laid out, so Cancel can never be the item that gets clipped.

- [ ] T278 (F51): The Connecting view's heading is limited to 2 rows, elided with `…`
  (`LayoutJob` `max_rows = 2`, `break_anywhere = true`), with the full text as a hover tooltip,
  so a long host name can never push `Cancel` out of the view or squeeze the log to nothing.
  Test (headless): at 626x322 with `cd sftp://u@<4x60-char-label host>.example:2222`, the
  heading galley has <= 2 rows, `Cancel`'s text shape is painted fully inside the view's inner
  rect, and the newest log line's text is painted. Needs ux-reviewer APPROVE.

### 85. T280's `Calculating...` Size cell: checked, no change needed (T280 UX review, F52.2)

**How this was checked:** a scratch probe against the `commander` lib drove the real
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput` (no window, no
OS input). Calculations were started with real `Command::ToggleMark` dispatches on three large
directories (6,000 files each), so they were still `Calculating` when the frame was painted.
The probe checked this after every frame. Output was CPU-rasterized to PNG at 1200x800 (1x and 2x)
and at the 626x322 minimum, in Light and Dark. Rows covered: plain+calculating,
marked+calculating, cursor+calculating, marked+cursor+calculating, and the same states for
`Done` and for plain `<DIR>`.

**Results:**
- **No gap in the row background.** egui_extras paints the stripe and cursor fills for each
  cell. `cell_label` paints only text, so bypassing it cannot leave a gap. On the cursor row, the
  Size cell gets the same cursor fill as the other three cells (`#EAF0FE` Light,
  `#1B3732` Dark). Marking changes only the text colour, never the background.
- **Alignment matches.** The Size column is centred (`table_cell_centered`).
  `Calculating...`'s centre x is 413.34, `<DIR>`'s is 413.94 and `1,234,567`'s is 413.44
  (0.6 px apart, from galley width rounding). Its centre y matches the row's other cells
  exactly (181.38 on the cursor row). Row height and font are unchanged.
- **Width is fine.** `Calculating...` is 73.7 px wide. The Size column is 113.5 px wide at both
  1200 and 626 width, so the text is never clipped or elided. Byte totals up to
  `999,999,999,999` (97.6 px, the column's own sizing sample) also fit.
- **Readable in both themes.** `muted_text` reaches these contrast ratios:
  - Light: 5.22 on `list_background`, 4.88 on the stripe, 4.57 on the cursor fill.
  - Dark: 5.01 on the stripe, 4.36 on the cursor fill.

  The Dark cursor-row value is just under WCAG AA's 4.5, but still clearly readable in the
  render. F52.2 asks for `muted_text`, and the text is a short-lived placeholder, so no task is
  filed. Revisit only if a later theme change lowers it further.
- **On a marked row, the Size cell is grey while Name, Ext and Date are `marked_text` red.** F52.2
  asks for this on purpose (a placeholder, not data). The row still reads as marked from the
  other three cells, and from the `[name]` text.

### 86. T276's pinned Cancel button: checked, no change needed (T276 UX review, F51.2, #82)

**How this was checked:** a scratch probe (headless, no window, no OS input) drove the real
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput`. A probe
`RemoteConnector` wrote log lines through `ConnectReporter::line`, one count at a time, and stayed
connecting. Line counts were 1, 2, 3, 6, 10, 30 and 100, at 626x322 (the minimum) and 1200x800, in
Light and Dark, with 5 settle frames per count. Output was CPU-rasterized to PNG. A count of 0
cannot be shown: by design, the view only appears after the first log line (F51.1).

**Results:**
- **Cancel stays put.** Its frame is `y 260.03..278.03` at 626x322 and `y 738.03..756.03` at
  1200x800, the same at every line count, in both themes. It also stays put while one session grows
  from 3 to 20, 40, 60 and 100 lines, and after a wheel scroll. The frame's bottom edge equals the
  inner bottom (`rect.shrink(12)`). The label is centred: 4.0/4.0 px horizontal and 1.5/1.5 px
  vertical padding.
- **8 px gaps in every run.** The log viewport (the clip rect of the rows) is `98..252` at the
  minimum size and `98..730` at 1200x800. The heading bottom (90) to the viewport top is 8.00 px.
  The viewport bottom to Cancel's top is 8.00 px. When the log has overflowed, the newest row's
  bottom is at the viewport bottom: 8.03 px above Cancel.
- **Scrolling and stick-to-bottom still work.** While the log grows (20, 40, 60, 100 lines), the
  newest line (`step N-1`) is always the bottom visible row. The scrollbar track exactly covers the
  viewport (`98..252`) and only appears once the log overflows. A 300 pt wheel-up scrolls back to
  `step 74..83`.
- **The space under a short log looks fine.** The `ScrollArea` paints no frame or fill of its own,
  so the space below 1-3 lines is the same `list_background` (Light `#FFFFFF`, Dark `#20232B`) as
  the rest of the view's rounded container, with no seam or band. Cancel sits at the
  container's bottom-left, like a dialog's footer button. At 1200x800 with 1 line it is 625 px
  below the last row, which is a lot of space but does not look broken. Esc still cancels too, so
  no task is filed.

### 87. T277's truncated pending status line: checked; one low-priority nit about its tooltip's text colour (T277 UX review, F23.3, #83)

**How this was checked:** a scratch probe (headless, no window, no OS input) drove the real
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput`. A gated
`NetBackend` held a real `open_typed_path(Side::Left, "\\server\share")` pending, so the real
F23.3 text (`Connecting to \server\share...`) was on screen. Four lengths were used: `\srv\docs`,
`\fileserver02\projects`, `\a-very-long-server-name\a-very-long-share-name` and a 90-character
host. Sizes were 626x322 (the minimum, at 1x and 2x) and 1200x800, in Light and Dark, and output was
CPU-rasterized to PNG. The same probe was built against `HEAD` (before T277) for a direct before and
after. Hover was a synthetic `PointerMoved` plus advancing `RawInput::time`.

**Results:**
- **The fix works.** At 626x322, the long status was 2 rows before T277, with the first row
  justified (largest gap between glyphs 21.0 px, the letter-spaced `Connecting to`). It ran to
  y=322.9, past the window's 322 bottom. After T277 it is 1 row, `Connecting to
  \a-very-long-server-name\a-very-lo…`, painted at x 8.5..308.5, y 298..310. The largest gap
  between glyphs is 0.96 px, the same as unelided text. That leaves 12 px above the window bottom,
  and the text stays inside the left panel's column (the table spans the same x range). The
  90-character host was 3 rows ending at y=337.9 before; now it is 1 row ending in `…`.
- **Tooltip works.** Only when the text is actually elided, hovering shows egui's
  `show_tooltip_when_elided` tooltip after about 0.5 s, with the full text, inside the window
  (x 15..399, y 269..281 at 626x322; the 90-character host wraps to 3 rows, y 240..281). It is not
  shown when the text fits (10 of 10 fitting cases showed no tooltip).
- **Short status unchanged.** In every case where the text fits (short and medium at both sizes,
  long at 1200x800), the galley rect, visual rect, row count, colour and glyph positions are
  identical before and after T277.
- **Vertical centring.** The pending status and the other panel's normal F1.14 status share the
  same centre line (y 303.53 at 626x322, 781.53 at 1200x800).
- **Consistent with other truncated text.** It uses the same `…` glyph and the same flush-to-column
  truncation as the table's Date and Name cells (`01-1…`, `right…`). It elides from the end, while
  the path header elides from the front. That is right here: `Connecting to` is the important part
  of a status line, while the last folder is the important part of a path.
- **Both themes are legible.** `muted_text` on the status band is 4.75:1 in Light and 6.15:1 in Dark.
- **The other status arm still works.** The neighbouring F1.14/F41.19-F41.20 arm
  (`ui.add(Label::new(status).truncate())`) is unchanged and still renders on one centred row.
  Its tests (`remote_status_line_*`, including T207's large skipped count) pass.

**Nit (Low):** the tooltip keeps the label's `muted_text` colour, because `RichText::color` is
carried into egui's elision tooltip. Every other tooltip in the app, including the path header's
own full-path tooltip, uses the normal `text` colour. The measurements are Light `#716C62` on the
tooltip's `dialog_background` `#FCFBF8` (5.04:1) against `#2B2824` (14.2:1) for the path-header
tooltip, and Dark `#9A9690` on `#23262E` (5.14:1) against `#E7E4DD` (11.9:1). Both pass AA, so this
is only a consistency nit, not a legibility problem: the tooltip is how the user reads the hidden
part, and it is noticeably fainter than the app's other tooltips. Proposed fix: keep the label
`.truncate()`d with egui's own elision, but turn off egui's automatic tooltip for it
(`.show_tooltip_when_elided(false)`). When `galley.elided` is set, attach the full text with
`response.on_hover_text(text)` (plain text, the path header's own pattern at
`src/ui/panel_view.rs:2426-2428`). The tooltip then uses the normal tooltip text colour.

- [ ] T281 (F23): The pending status line's elision tooltip (T277) shows the full text in the
  normal tooltip text colour, like the path header's tooltip, not in the label's `muted_text`.
  Test (headless): at 626x322 with a long pending status, after hovering, the tooltip's text shape
  is painted in `palette.text`. Needs ux-reviewer APPROVE. Low priority.

*(Merged into `docs/DESIGN.md`'s task list as T281, under "Tasks for F51/F23 UX follow-ups" -
that is now the authoritative copy of this task's checkbox.)*

### 88. T278's 2-row heading cap: fixes #84; one Low follow-up, because `break_anywhere` now also splits host names mid-word in 2-row headings that were never elided (T278 UX review, F51.2, #84)

**How this was checked:** a scratch probe (headless, no window, no OS input) drove the real
`CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput`. A probe
`RemoteConnector` wrote three log lines (`Looking up <host>...`, `<host> is 203.0.113.5`,
`Signed in.`) and stayed connecting. The heading came from the real `open_typed_path` ->
`PendingNav::status` path. Four hosts were used: `srv`, `build-server-01.example.com`,
`a-very-long-host-name.engineering.example.com:2222` and #84's own 4x60-character-label
`<a*60>.<a*60>.<a*60>.<a*60>.example:2222`. Sizes were 626x322 (the minimum, at 1x and 2x) and
1200x800, in Light and Dark. Output was CPU-rasterized to PNG. The same probe was also built
against a `git archive HEAD` snapshot (T276 and T277 in, T278 out) for a direct before and after.
Hover was a synthetic `PointerMoved` plus advancing `RawInput::time`. The two `TextWrapping`
settings were also compared side by side, using plain `Fonts::layout_job` at the panel's two inner
widths (277 and 564 px).

**Results:**
- **#84 is fixed end to end.** At 626x322 with the extreme host:
  - Before: the heading was 11 rows (73..260). Cancel's frame was at y 276..294, past the inner
    bottom of 278, so it was clipped. The log was a zero-height clip (268..268) and showed 0 px of
    `Signed in.`.
  - After, in both themes and at 1x and 2x: the heading is 2 rows (73..107, 34 px). Cancel's
    frame is `20,260..66.3,278`, fully inside the inner rect. The log viewport is 115..252
    (137 px), with 8.00 px gaps on both sides. The newest line, `Signed in.`, is fully visible at
    237..252, sitting on the viewport bottom. The line above it is 119 of 135 px visible: an
    ordinary scrolled log with a scrollbar, not a sliver.
  - At 1200x800 the heading goes from 6 rows (73..175) to 2 (73..107). The log gains 68 px and
    all three lines are fully visible.
- **The elision looks clean.** The extreme heading reads `Connecting to sftp://aaaa…` /
  `aaaa…aaaa…`, with the `…` as the last glyph of row 2. Row 2's right edge is 293.9 px at 626 px
  wide, inside the 297 inner edge, and 582.9 px at 1200 px wide, inside 584. Nothing is clipped
  mid-glyph. It uses the same `…` glyph and end elision as T277's status line directly below it
  (`Connecting to sftp://aaaa…`), so the two read as one consistent treatment.
- **The tooltip works.** Hovering the elided heading shows the full 280-character text after the
  delay. It is 7 rows at `27,118..489.7,237`, inside the 626x322 window, in `palette.text`
  (`#2B2824` Light, `#E7E4DD` Dark), not muted, so #87's nit does not apply here. It keeps the
  heading's 15 pt size, which is slightly larger than other tooltips. That is harmless, and no
  task is filed. The 74-character `long` heading is not elided, so it shows no tooltip, which is
  correct.
- **Short headings are unchanged.** `Connecting to sftp://srv...` has an identical rect
  (`20,73..189.2,90`), row count (1), colour and glyph positions before and after, at both sizes
  and in both themes. At 1200x800 every non-extreme heading is also unchanged (1 row).
- **No double reservation with T276.** The heading-to-log gap is 8.00 px for 1-row and 2-row
  headings alike (90->98, 107->115). The log-to-Cancel gap stays 8.00 px. Cancel's frame stays at
  y 260.03..278.03 and 738.03..756.03 in every case. A short heading leaves no blank band: the
  log starts 8 px under it and simply fills the extra height.

**What's wrong (Low):** `break_anywhere = true` (src/ui/panel_view.rs:1390) applies to every
heading, not only the ones that get elided. A heading that needs 2 rows but fits in them is now
split mid-word, where before T278 it broke at the space after `Connecting to`. This happens at
the minimum width (and any panel narrower than the heading), for ordinary host names:

| Host | Before T278 (HEAD) | After T278 |
|---|---|---|
| `build-server-01.example.com` | `Connecting to ` / `sftp://build-server-01.example.com...` | `Connecting to sftp://build-server-01.exa` / `mple.com...` |
| `a-very-long-host-name.engineering.example.com:2222` | 3 rows: `Connecting to ` / `sftp://a-very-long-host-` / `name.engineering.example.com:2222...` | `Connecting to sftp://a-very-long-host-na` / `me.engineering.example.com:2222...` |

**Why it matters:** a host name split as `exa` / `mple.com` reads as broken text rather than
wrapping. The log lines directly under it wrap at word boundaries (`Looking up` /
`build-server-01.example.com...`), so the contrast is visible in the same view. The heading is
the one place the user checks which server they're connecting to. Nothing is lost or hidden, and
it only shows when the panel is narrower than the heading, so this is Low.

The comment at src/ui/panel_view.rs:1371-1376 says `break_anywhere = true` is "needed so a single
long label with no spaces can still be broken". That is not accurate in egui 0.36:
`RowBreakCandidates::get(false)` still falls back to `any` when there is no space, dash or
punctuation. The real reason to keep it for the elided case is different. Without it, the first
row breaks at the space after `Connecting to `, which leaves row 2 for the host alone. #84's
host then elides to `Connecting to ` / `sftp://…` at 277 px, losing the host completely, and
`a-very-long-host-name...:2222` elides to `sftp://a-very-long-host-…`, which T278 currently
shows in full. So simply turning `break_anywhere` off would make the elided case worse.

**Proposed fix:** lay the heading out twice. First use `max_rows = 2` with `break_anywhere =
false`, which is exactly the pre-T278 layout for any heading that fits in 2 rows. Only if that
galley comes back `elided`, lay it out again with `break_anywhere = true`, which is T278's current
packing, so the most host text fits before the `…`. Then a heading that fits keeps its word breaks
and an extreme one still fills both rows. Update the comment to give the real reason.

- [ ] T282 (F51): The Connecting view's 2-row heading (T278) keeps word-boundary wrapping when the
  text fits in 2 rows. It uses `break_anywhere = true` only when a `break_anywhere = false` layout
  comes back elided. Also correct the comment at src/ui/panel_view.rs:1371-1376 about why
  `break_anywhere` is set. Test (headless): at 626x322, `Connecting to
  sftp://build-server-01.example.com...` lays out as 2 rows `Connecting to ` /
  `sftp://build-server-01.example.com...` (not split inside `example`). #84's 4x60-label heading is
  still 2 rows, elided, with row 1 starting `Connecting to sftp://a`. Cancel's frame is still
  inside the inner rect. Needs ux-reviewer APPROVE. Low priority.

*(Merged into `docs/DESIGN.md`'s task list as T282, under "Tasks for F51/F23 UX follow-ups" -
that is now the authoritative copy of this task's checkbox.)*

### 89. T281's pending-status tooltip colour: fixes #87; one Low follow-up, because the hand-written elision check attaches a tooltip in a band up to about 1.5 px wide where egui does not elide (T281 UX review, F23.3, #87)

**How this was checked:** a scratch probe crate outside the repo (headless, no window, no OS input)
drove the real `CommanderApp::frame` through `egui::Context::run_ui` with synthetic `RawInput` at
626x322, in Light and Dark. A gated `NetBackend` held
`\a-very-long-slow-host-name-for-the-t281-probe.example.internal\share\docs` pending on the left
panel. The right panel was opened 3 levels deep under a long temp path, so the path header's own
full-path tooltip could be compared. Hover was one `PointerMoved`, then frames at +0.1 to +2.0 s
of `RawInput::time`. Colours are read from the painted `TextShape`s, using epaint's own precedence
(override, then a non-placeholder section colour, then `fallback_color`). Frame fill and stroke
come from the painted `RectShape`s.

**Results:**
- **The fix works.** Once it has faded in, the tooltip text is `palette.text`: Light `#2B2824` on
  the tooltip fill `#FCFBF8` (14.17:1), Dark `#E7E4DD` on `#23262E` (11.91:1). These are exactly
  #87's path-header numbers (14.2:1 and 11.9:1), not its `muted_text` ones (5.04:1 and 5.14:1, also
  re-measured here on the same fills).
- **The label is unchanged.** While hovered, there are 2 painted copies of the source text: the
  label (elided, still `muted_text` `#716C62` / `#9A9690`) and the tooltip (not elided,
  `palette.text`). A short `\srv\share` status is not elided, stays `muted_text` and shows no
  tooltip at any time up to +2.5 s (1 painted copy in every frame).
- **Same style as the path header's tooltip.** Both tooltips use Proportional 13.0 text, fill
  `#FCFBF8` / `#23262E`, a 1 px `#E6E1D7` / `#2E323C` stroke, corner radius 8 and 7 px left
  padding. Top padding is 10 px for the status tooltip and 9 px for the path tooltip, a 1 px
  visual-bounds rounding difference between pointer positions y=304.0 and y=40.5. The frame is
  egui's own frame in both cases.
- **Timing and placement are the same.** No tooltip up to +0.55 s. It appears at +0.60 s and fades
  in over 0.6-0.75 s (text alpha 7F, C9, F4, FF), fully opaque from +0.75 s. That is the same frame
  and the same alpha steps as the path header's tooltip. It is placed above the pointer (text rect
  x 15..444, y 255..281, frame 8..451 x 245..289), inside the window. It disappears when the
  pointer leaves. There is no double tooltip: egui's automatic one is off, so there are exactly 2
  painted copies, not 3. Both the old and new paths go through the same `Response::on_hover_text`,
  so tooltip timing and position are the same as before the change.

**Follow-up (Low):** the new check `measure_text(..) > ui.available_width()`
(`src/ui/panel_view.rs:1231`) is not exactly egui's own `galley.elided`. The probe swept the
`centered_and_justified` width in 0.05 px steps from 100 to 460 px, for 3 status strings. In a band
just below each string's natural width, the check says "elided" while egui's truncating layout
fits the whole text with no `…`. The bands were 0.90 px (306.50-307.35, natural width 307.38),
1.45 px (155.50-156.90, natural width 156.97) and 0.65 px (367.53-368.13, natural width 368.19). At
those widths the status shows in full but still gets a tooltip that repeats it. The opposite case
(a `…` with no tooltip) never happened. The impact is small: the panel width would have to land in
that sub-2 px band, and the extra tooltip only repeats text already on screen. But it breaks the
"tooltip only when actually elided" rule T277 established. The fix: decide using the galley
egui actually paints, instead of re-measuring. Build the label's own truncating `LayoutJob`
(`wrap.max_width = ui.available_width()`, `max_rows = 1`, `break_anywhere = true`, the same
settings `Label::layout_in_ui` applies for `TextWrapMode::Truncate`) with `ui.fonts_mut(|f|
f.layout_job(..))` and test `.elided`. Or call `Label::layout_in_ui` and paint the returned galley
yourself. Either way, update the comment at `src/ui/panel_view.rs:1220-1228`, which says
re-measuring is equivalent.

- [ ] T283 (F23): The pending status line's tooltip (T281) is attached only when egui's own
  truncating layout actually elides the text (`galley.elided`), not when `measure_text` is greater
  than `available_width`. Those two disagree in a band up to 1.45 px wide just below the text's
  natural width, where the full text shows with no `…` but still gets a tooltip. Test (headless):
  in a `centered_and_justified` `Ui` 0.5 px narrower than the status text's `layout_no_wrap`
  width, the label paints the full text with no `…` and hovering shows no tooltip. 2 px narrower,
  it shows `…` and a `palette.text` tooltip. Needs ux-reviewer APPROVE. Low priority.

*(Not merged into `docs/DESIGN.md`. T281's own fix round already narrowed the band from up to
1.45 px to roughly 0.5-0.6 px, by matching epaint's `effective_wrap_width()` `+0.5` rounding rule
instead of a bare comparison - see T281's "Done" note. The fully exact fix this task describes
(reading `galley.elided` directly) would close the remaining sub-pixel residual, but given its
size the orchestrator judged it not worth a dedicated task; left here only as a record in case a
future pass wants to close it properly.)*

### 90. T282's two-pass heading layout: fixes #88 without reopening #84; one Low follow-up, because hosts that just miss fitting in 2 rows at a word boundary still split mid-word (T282 UX review, F51.2, #88)

**How this was checked:** I re-ran #88's own scratch probe (headless, no window, no OS input)
unchanged against the T282 working tree. It drives the real `CommanderApp::frame` through
`egui::Context::run_ui` with synthetic `RawInput`, gets the heading from `open_typed_path` ->
`PendingNav::status`, and uses a probe `RemoteConnector` that writes 3 log lines and stays
connecting. It covers the same 4 hosts at 626x322 (1x and 2x) and 1200x800, in Light and Dark,
CPU-rasterized to PNG. The full text report was diffed line by line against the probe's T278 run.
For the follow-up, I also compared plain `Fonts::layout_job` results at the panel's inner widths
of 277, 400 and 564 px.

**Results:**
- **#88 is fixed.** At 626x322, `build-server-01.example.com` now lays out as `Connecting to `
  (20..117.4) / `sftp://build-server-01.example.com...` (20..264.7), not elided. T278 alone gave
  `...build-server-01.exa` / `mple.com...`. The result is the same in Light and Dark, and at 2x
  (20..117.9 / 20..265.7). This matches #88's "Before T278" column exactly.
- **Only that heading changed.** The diff against T278's run is exactly those 3 heading shapes
  (medium host, Light 1x, Dark 1x and Light 2x). Every other line is byte-identical: all rects, row
  texts, `elided` flags, colours (`#2B2824` / `#E7E4DD`), log clips, the 8.00 px heading-to-log and
  log-to-Cancel gaps, and the tooltip shapes. The 2-row heading is still 34 px tall (73..107), so
  switching the break style does not move the log or Cancel.
- **#84 is not reopened.** The extreme 4x60-label host is still 2 rows and elided
  (`Connecting to sftp://aaaa…` / `aaaa…aaaa…`), with row 2 ending in `…` at 293.9 px (inner edge
  297) at 626 px, and at 582.9 px (inner edge 584) at 1200 px. Cancel's frame is still
  `20,260..66.3,278` (`738..756` at 1200x800), fully inside the clip. The newest log line,
  `Signed in.`, is still fully visible at 237..252. The hover tooltip still shows the full
  280-character title (7 rows, `27,118..489.7,237`) in `palette.text`.
- **No artefacts from the two passes.** The measuring pass uses `ui.available_width()` in the same
  top-down `Ui` that `Label::layout_in_ui` uses right afterwards. In that layout, the label also
  sets `wrap.max_width = available_width`, so the measured and painted widths are identical. Each
  frame paints exactly one heading shape: 2 title shapes when not hovered (heading and status
  line), and 3 with the tooltip. Which pass gets used depends only on the title and that width.
  The width is the same every frame at a fixed window size, so the heading cannot flip between
  the two layouts from frame to frame. (The probe records only the last of its 6 frames, so this
  is reasoned from the code, not measured per frame.)

**Follow-up (Low):** the fallback is all-or-nothing. A heading that does not fit in 2 rows at a
word boundary, but would fit in full if broken anywhere, still splits mid-word. These are mid-length
hosts that are shown in full. For example, #88's own 74-character
`a-very-long-host-name.engineering.example.com:2222` still reads
`Connecting to sftp://a-very-long-host-na` / `me.engineering.example.com:2222...` at 277 px, and
`...engineering.exa` / `mple.com:2222...` at 400 px. `files.example.com/home/alice/projects/2026/reports`
reads `.../files.example.com/h` / `ome/alice/...`. The reason: in epaint 0.36.2,
`RowBreakCandidates::get(false)` always prefers a space over a dash or punctuation, so the only
word-boundary layout breaks after `Connecting to `, and that one elides. A middle pass fixes it.
If the first layout is elided, lay out the same text with its spaces swapped for U+00A0. epaint
skips `NON_BREAKING_SPACE` when it looks for break candidates, so it falls back to the last dash or
punctuation that fits. Keep that result only if it is not elided. Measured with `layout_job`:
- 277 px: `Connecting to sftp://a-very-long-host-` / `name.engineering.example.com:2222...`
  and `Connecting to sftp://files.example.com/` / `home/alice/projects/2026/reports...`, both
  shown in full.
- 400 px: the same `host-` / `name...` break.
- The extreme host still elides in this pass (`Connecting to sftp://` / `aaaa…`, showing 57
  characters, against 73 for `break_anywhere`), so it falls through to T278's `break_anywhere`
  packing, and #84 is unaffected.
- `build-server-01.example.com` never reaches this pass, because pass 1 already fits it.

Two caveats for the implementer. First, the U+00A0 text is only ever painted unelided, so no
tooltip is shown for it. But the galley's `job.text` would no longer equal `view.title` byte for
byte, so the test helpers that find the heading by exact text (`text_rows_in_rect`,
`text_rect_in_rect`) would need to normalise U+00A0. Second, check that the proportional font
draws U+00A0 the same width as a space. The measurements above suggest it does: `shown` counts
match, and the rows' widths fit the same budget.

Why it matters, and why Low: a mid-word split like `host-na` / `me` reads as a rendering fault in
the one line that tells the user which server they are connecting to. But no text is lost, and it
only happens in the narrow-panel band where a host just misses fitting in 2 rows at a word
boundary.

- [ ] T284 (F51): When the Connecting view's word-boundary heading layout (T282 pass 1) comes back
  elided, try a middle pass before `break_anywhere`. Use the same 2-row `LayoutJob`, with the
  title's spaces replaced by U+00A0 (so epaint falls back to the last dash or punctuation that
  fits) and `break_anywhere = false`. Use it only if it is not elided; otherwise keep T282's
  `break_anywhere = true` pass. Test (headless, 300x250 single-panel fixture as in T282's test):
  `Connecting to sftp://a-very-long-host-name.engineering.example.com:2222...` is 2 rows, not
  elided, with row 1 ending in `host-` and row 2 starting with `name.`. The
  `build-server-01.example.com` heading still breaks after `Connecting to `. #84's 4x60-label
  heading is still elided, with row 1 starting `Connecting to sftp://a`, and Cancel stays inside
  the inner rect. Needs ux-reviewer APPROVE. Low priority. Deps: T282.

*(Not merged into `docs/DESIGN.md`. This is the third round of a chain of ever-narrower cosmetic
follow-ups on the Connecting view's heading (T278 -> #88/T282 -> #90/T284); the orchestrator
judged this one not worth pursuing further given how narrow the remaining case is. Left here only
as a record in case a future pass wants to close it.)*
