//! `egui`-facing glue: turning key events into [`crate::command::Command`]s
//! (`keys.rs`), rendering each panel (`panel_view.rs`), and
//! `impl eframe::App for CommanderApp`, which ties both to
//! [`crate::app::AppState`] every frame (T7).

pub mod command_line;
pub mod dialogs;
pub mod icons;
pub mod keys;
pub mod ops_strip;
pub mod palette;
pub mod panel_view;
pub mod queue_view;
pub mod settings_view;

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;

use crate::app::{AppState, CloseDecision, Dialog, Side};
use crate::command::Command;
use crate::fs::SortOrder;
use crate::icons::{IconProvider, IconProviderFactory};
use crate::window_geometry;
use icons::IconCache;

/// Top-level `eframe::App`: owns the egui-free [`AppState`] and renders it
/// every frame.
pub struct CommanderApp {
    pub state: AppState,
    /// The `(path, cursor, sort_order)` each panel had the last time a
    /// frame was rendered, so `ui/panel_view.rs` only scrolls the cursor row
    /// into view when it (or the panel's directory, or its sort order)
    /// actually changed, rather than every frame - which would otherwise
    /// undo the user manually scrolling the table with the mouse wheel.
    /// *Changed by F28 (T98):* the panel's `sort_order()` joined the tuple,
    /// so a re-sort counts as a change even on the frames where it doesn't
    /// also change the cursor's index - `PanelState::set_sort_order` keeps
    /// the cursor on its entry by name across the re-sort, so an unchanged
    /// index does mean that entry's row didn't move either (e.g. the cursor
    /// is already on `[..]`, F28.4). The reason `SortOrder` still needs to
    /// be in the tuple is that the user may have scrolled away from the
    /// cursor row with the mouse wheel *before* sorting - without it here,
    /// an index-unchanged re-sort wouldn't be seen as a change at all, so it
    /// would never re-trigger scrolling the cursor's row back into view,
    /// even though a sort just happened.
    /// *Changed by F29 (T99):* this frame's command-line `bar_visible` also
    /// joined the tuple (5.17 "Scroll"), for the same reason `SortOrder`
    /// did - the row appearing or disappearing changes the table area's own
    /// height (F29.4) without necessarily changing the cursor's index, and
    /// that's exactly the case where the cursor row could end up cut off at
    /// the shrinking edge and needs to be scrolled back into view.
    left_scroll_key: Option<(PathBuf, usize, SortOrder, bool)>,
    right_scroll_key: Option<(PathBuf, usize, SortOrder, bool)>,
    /// Number of frames, from launch, for which `ui` should keep requesting
    /// an immediate repaint. Works around `egui_extras::TableBuilder`'s
    /// per-id column-width state not having converged yet on the very first
    /// frame a table with a given id is shown (so Ext/Size/Date can render
    /// zero-width until a second frame runs) - without this, eframe's
    /// reactive/on-demand repainting means that second frame might not
    /// happen until the user moves the mouse or presses a key, leaving the
    /// broken layout on screen until then. Decremented to 0 after a handful
    /// of frames, after which `ui` goes back to not requesting repaints, so
    /// this doesn't turn the app into a continuous-repaint loop.
    startup_frames: u8,
    /// Whether `state.dialog` was `Some` on the *previous* frame, so this
    /// frame can tell whether a dialog just opened
    /// (`dialogs::show`'s `just_opened`) without `ui/dialogs.rs` needing to
    /// track that itself - the same "only do this once" approach
    /// `left_scroll_key`/`right_scroll_key` already use for the cursor row.
    dialog_was_open: bool,
    /// DESIGN.md section 5.4 "Theme sync (F13)": the atomic-theme-switch
    /// state shared by every viewport's `begin_pass`/`end_pass` calls (T32).
    /// Replaces T29's `last_theme` field/`apply_frame_theme` function - see
    /// `palette::ThemeSync`'s own doc comment.
    theme_sync: palette::ThemeSync,
    /// F18.5/T38: whether `settings.panels.drive_selector` was
    /// `DriveSelector::Buttons` on the *previous* frame, so `frame` can spot
    /// the frame buttons mode is switched on (`false` -> `true`, including
    /// the very first frame when a loaded settings file already has it on,
    /// since this starts `false`) and refresh `state.drives` exactly then -
    /// DESIGN.md 5.4 "Drive list": "on the first frame of buttons mode (at
    /// startup, or after OK switched to it)".
    drive_buttons_was_active: bool,
    /// F18.5/T38: the main viewport's `focused` state
    /// (`ctx.input(|i| i.viewport().focused)`) on the *previous* frame, so
    /// `frame` can spot it going from `Some(false)` to `Some(true)` (the
    /// window regaining focus, e.g. after plugging in a USB drive while
    /// another window was active) and refresh `state.drives` then, per
    /// DESIGN.md 5.4 "Drive list". Tracked every frame regardless of mode,
    /// so a focus change that happens while in combo mode doesn't get
    /// mistaken for one happening on the very next frame after switching to
    /// buttons mode.
    viewport_was_focused: Option<bool>,
    /// F20.2/T61: whether `state.drive_menu` was `Some` at the end of the
    /// previous frame, so `frame` can spot the frame a drive menu opens
    /// (`Popup::close_all` then closes any open drive combo list, the same
    /// way `close_stray_popups_on_dialog_open` does for dialogs).
    drive_menu_was_open: bool,
    /// F24.1/T78: `state.bookmark_menu`'s own version of `drive_menu_was_open`
    /// just above - whether it was `Some` at the end of the previous frame,
    /// so `frame` can spot the frame the bookmark popup opens and call
    /// `Popup::close_all` then too (5.10 "A dialog closes the popup").
    bookmark_menu_was_open: bool,
    /// F30/T102: `state.history_menu`'s own version of `drive_menu_was_open`
    /// just above - whether it was `Some` at the end of the previous frame,
    /// so `frame` can spot the frame the history popup opens and call
    /// `Popup::close_all` then too (5.17 "Frame order" step 4), and compute
    /// `history_popup`'s own `just_opened` the same way.
    history_menu_was_open: bool,
    /// F25 (T84): the icon cache - `IconCache::disabled()` until
    /// `set_icon_provider` installs a real one (`main.rs`, Windows only,
    /// T85), so every test and every non-Windows build has icons off
    /// (F25.7).
    pub icons: IconCache,
    /// F26.5/T91: `state.drives` as of the last time `frame` called
    /// `self.icons.retain_drives` - "retain trigger 2" of 5.13's "Retain
    /// triggers": whenever `state.drives` no longer equals this, a freshly
    /// read drive list has arrived, so `frame` forgets any answered `Drive`
    /// key that fell out of it. Empty in `new`, so the very first frame's
    /// list (if any) counts as "freshly read" too.
    drives_seen: Vec<PathBuf>,
    /// F29/T99 test seam (5.17 "Test seam"): the command-line bottom panel's
    /// own rect on the last frame it was shown, or `None` on a frame it
    /// wasn't - there is no `egui::Id` a test could `ctx.read_response` for
    /// the *panel* itself (unlike the field inside it, keyed by
    /// `command_line::command_line_id()`), so `frame` fills this directly
    /// from `egui::Panel::bottom`'s own returned response instead. Read-only
    /// outside tests; nothing in `frame` branches on it.
    #[cfg(test)]
    command_line_panel_rect: Option<egui::Rect>,
    /// F29/T99 test seam (5.17 "Test seam"), the operations strip's own
    /// version of `command_line_panel_rect` just above: the strip's bottom
    /// panel's own rect on the last frame it was shown, or `None` on a frame
    /// it wasn't. Lets a test check F29.6's "the strip's rect is the same
    /// with the row hidden and shown" by comparing the panel's own rect
    /// directly, rather than only the position of text painted inside it.
    #[cfg(test)]
    ops_strip_panel_rect: Option<egui::Rect>,
    /// F33/T110: `Some` once `set_window_tracker` has installed it (`main.rs`,
    /// Windows only, with the `WindowSettings` loaded at startup), `None` in
    /// `new` - the same "safe default" pattern `icons`/`trasher_factory` use,
    /// so every test and every non-Windows build tracks nothing and
    /// `on_exit` saves nothing (5.18 "Test seam"). `frame` calls
    /// `GeometryTracker::observe` on it every pass-0 root frame; `on_exit`
    /// reads `GeometryTracker::current()` from it once, at exit.
    window_tracker: Option<window_geometry::GeometryTracker>,
    /// F33/T111: `Some` once `set_startup_fix` has installed it (`main.rs`,
    /// Windows only, with the same `WindowSettings` loaded at startup and
    /// `window_geometry::rect_on_any_monitor`), `None` in `new` - the same
    /// "safe default" pattern `window_tracker` just above uses, so every
    /// test and every non-Windows build sends no startup-fix command. Unlike
    /// `window_tracker`, this is a true one-shot: `frame` `take()`s it on
    /// pass 0 of the first root frame it sees it in, so it fires at most
    /// once ever, whether or not that frame's `ViewportInfo` was complete
    /// enough to compute anything from (5.18 "The fix runs once").
    startup_fix: Option<StartupFix>,
}

/// What `CommanderApp::set_startup_fix` installs: the `WindowSettings`
/// loaded at startup and the `on_screen` check to run `window_geometry::
/// startup_fix` with - both needed again on the first frame, alongside that
/// frame's own `ViewportInfo` and `ctx.pixels_per_point()`. `on_screen` is a
/// plain `fn`, not a `Box<dyn Fn>` (matching `set_startup_fix`'s own
/// signature, 5.18's interface list), so `StartupFix` can stay `Copy`-free
/// but still cheap to hold.
struct StartupFix {
    saved: crate::settings::WindowSettings,
    on_screen: fn(window_geometry::PxRect) -> bool,
}

impl CommanderApp {
    /// `state` must already have been built with a real repaint callback
    /// (`AppState::new_with_repaint`, from `main.rs`, using the
    /// `eframe::CreationContext`'s `egui_ctx`) - `CommanderApp` itself has
    /// no `egui::Context` of its own to wire one up with later.
    pub fn new(state: AppState) -> Self {
        Self {
            state,
            left_scroll_key: None,
            right_scroll_key: None,
            startup_frames: 3,
            dialog_was_open: false,
            theme_sync: palette::ThemeSync::new(),
            drive_buttons_was_active: false,
            viewport_was_focused: None,
            drive_menu_was_open: false,
            bookmark_menu_was_open: false,
            history_menu_was_open: false,
            icons: IconCache::disabled(),
            drives_seen: Vec::new(),
            #[cfg(test)]
            command_line_panel_rect: None,
            #[cfg(test)]
            ops_strip_panel_rect: None,
            window_tracker: None,
            startup_fix: None,
        }
    }

    /// F33/T110 (5.18 "Window geometry"): installs a [`window_geometry::
    /// GeometryTracker`] started from `loaded` (the `[window]` values read
    /// at startup), so `frame` tracks the window's geometry from here on and
    /// `on_exit` saves it. `main.rs` calls this (Windows only) right after
    /// construction, before the window is shown; nothing else in this crate
    /// installs a tracker, so every test keeps this `None` unless it calls
    /// this itself.
    pub fn set_window_tracker(&mut self, loaded: crate::settings::WindowSettings) {
        self.window_tracker = Some(window_geometry::GeometryTracker::new(loaded));
    }

    /// F33.6/T111 (5.18 "The fix runs once"): installs the once-only
    /// first-frame correction - `saved` (the same `[window]` values loaded
    /// at startup `set_window_tracker` got) and `on_screen` (`window_geometry
    /// ::rect_on_any_monitor` on Windows). `frame` fires it on pass 0 of the
    /// first root frame it runs on: `take()`s it (so it can never fire
    /// again, even if that frame's `ViewportInfo` turns out incomplete),
    /// computes `window_geometry::startup_fix`'s commands with this frame's
    /// own `ctx.pixels_per_point()` and `ViewportInfo`, and sends each one
    /// with `ctx.send_viewport_cmd`. `main.rs` calls this (Windows only)
    /// right after construction, alongside `set_window_tracker`; nothing
    /// else in this crate installs a fix, so every test keeps this `None`
    /// unless it calls this itself.
    pub fn set_startup_fix(
        &mut self,
        saved: crate::settings::WindowSettings,
        on_screen: fn(window_geometry::PxRect) -> bool,
    ) {
        self.startup_fix = Some(StartupFix { saved, on_screen });
    }

    /// Replaces `icons` with a cache backed by `provider` (5.12 "Wiring"):
    /// the old textures and background thread (if any) are dropped. `main.rs`
    /// calls this with `SystemIconProvider` on Windows only (T85); nothing
    /// else in this crate installs a real provider, so every test keeps
    /// icons off unless it calls this itself with a fake one.
    pub fn set_icon_provider(&mut self, provider: Box<dyn IconProvider>, ctx: &egui::Context) {
        self.icons = IconCache::new(provider, ctx);
    }

    /// F26.9/T91: `self.icons.set_drive_provider(make)`. Must be called
    /// *after* `set_icon_provider`, which replaces the whole cache (and so
    /// drops a drive provider set before it) - `main.rs` (T93) installs both,
    /// in that order, on Windows.
    pub fn set_drive_icon_provider(&mut self, make: IconProviderFactory) {
        self.icons.set_drive_provider(make);
    }

    /// The body of `eframe::App::ui`, minus the `eframe::Frame` parameter
    /// that method takes but this never needs - split out (T32) so headless
    /// tests can drive a whole frame via `ctx.run_ui(input, |ui|
    /// app.frame(ui))`, without needing a real `eframe::Frame` (which has no
    /// public constructor).
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // DESIGN.md section 5.4 "Theme sync (F13)": before anything else
        // that uses the theme, feed `os_theme` (F9.2/F9.11) and resolve/
        // apply this pass's theme via `ThemeSync::begin_pass`, then build
        // this pass's `Palette` from what it returns - see `ThemeSync`'s own
        // doc comment for why this can discard-and-repeat the pass right
        // here, before any `Ui` below is built from a possibly-stale style.
        self.state.os_theme = palette::os_theme_from(ctx.system_theme());
        let built_with = self
            .theme_sync
            .begin_pass(&ctx, &self.state.current_theme());
        let palette = palette::Palette::from(&built_with);

        // Bugs 1/2 of the post-T20 bug-fix round: the app-wide
        // `selectable_labels = false` style change (see `main.rs`'s
        // `eframe::run_native` closure for why and where) is applied once,
        // in `main.rs`, before `CommanderApp` is even constructed - not
        // here, since by the time `CommanderApp::ui` first runs, eframe has
        // already built the root `Ui` for frame 1, so applying it here would
        // leave that very first frame with selectable labels still on.

        if self.startup_frames > 0 {
            self.startup_frames -= 1;
            ctx.request_repaint();
        }

        // DESIGN.md 5.4 "Drive list" (F18.5): in buttons mode only, refresh
        // `state.drives` on the first frame buttons mode is active (at
        // startup, or right after `confirm_settings` switched it on) and on
        // a frame where the main viewport regains focus (e.g. after
        // plugging in a USB drive while another window was active) - never
        // on every frame (no background polling). Combo mode keeps its own
        // lazy list (`ui/panel_view.rs`'s `path_header`), unchanged.
        let drive_selector = self.state.settings.panels.drive_selector;
        let drive_buttons_active = drive_selector == crate::settings::DriveSelector::Buttons;
        let viewport_focused = ctx.input(|i| i.viewport().focused);
        let regained_focus =
            viewport_focused == Some(true) && self.viewport_was_focused == Some(false);
        if drive_buttons_active && (!self.drive_buttons_was_active || regained_focus) {
            self.state.refresh_drives();
        }
        self.drive_buttons_was_active = drive_buttons_active;
        self.viewport_was_focused = viewport_focused;

        // DESIGN.md 5.4 "Close handling" step 1 (F17.1-F17.4, F17.8): a
        // request to close the main window (its close button, Alt+F4, or
        // Close from the taskbar - reported by egui/eframe as a
        // `ViewportEvent::Close` on the *root* viewport's own `ViewportInfo`)
        // never closes it directly - `AppState::on_close_requested` decides
        // whether to let it through (`CloseDecision::Close`, in which case
        // this does nothing further and eframe closes the window once this
        // frame ends) or to hold it off (`CloseDecision::Wait`, cancelled via
        // `ViewportCommand::CancelClose` so the window stays open while a
        // `Dialog::ConfirmExit` needs answering). Guarded to pass 0 for the
        // same reason `handle_keyboard` is (5.4 "Repeat passes (F13.4)"): a
        // discard-and-repeat pass (e.g. `ThemeSync`'s own, below) carries no
        // new `RawInput`, so `close_requested()` would otherwise still read
        // `true` on the repeat pass from the very same close event and call
        // `on_close_requested` a second time for it. T115/Finding 24: this
        // same-pass guard does *not* mean `handle_close_while_minimized`
        // (`App::logic`, run just before this, `App::ui`) never sees the
        // same close request too - see that function's own doc comment for
        // why `on_close_requested` must tolerate (and does) being called
        // from both in one pass.
        //
        // `on_close_requested`'s `has_work_in_progress` and `confirm_exit`
        // branches can each *swap* an already-open, non-`ConfirmExit` dialog
        // (e.g. `Dialog::MkDir`) for `Dialog::ConfirmExit` outright, rather
        // than opening it from no dialog at all. `dialog_was_open` (below, at
        // the bottom of `frame`) only tracks "some dialog or other was open
        // last frame", so
        // it would still read `true` afterward and the `just_opened` check
        // further down would wrongly stay `false` for this brand-new
        // `ConfirmExit` instance - `show_confirm_exit` would then never
        // `request_focus` its default Yes/No button, leaving egui with
        // *nothing* focused (Enter still works, via `handle_keyboard`'s own
        // `ConfirmExit` special case, but Space and the visible focus rect
        // would not). Snapshotting "was a `ConfirmExit` open before this
        // call" here and comparing it against "is one open after" below lets
        // that swap be told apart from both the ordinary "no dialog -> ask"
        // open (where `dialog_was_open` is already `false`, so this is a
        // no-op) and F17.8's "already open, unchanged" case (where the
        // dialog instance is untouched, so `dialog_was_open` staying `true`
        // is correct and this must *not* fire).
        // F23.10 (5.9 "Exit"): snapshotted *before* `on_close_requested` runs,
        // so the F17.4 "nothing to ask, close at once" branch - which sets
        // `exit_approved = true` itself, inside that very call, with no
        // `Dialog::ConfirmExit` involved at all - can still be told apart
        // from "already approved on an earlier frame" below. Without this,
        // `exit_approved_before` (captured further down, *after* this block
        // runs) would already read `true` on the very same frame F17.4 just
        // set it, so the F17 Yes button's own `disconnect_all` call site
        // (below, guarded by `exit_approved && !exit_approved_before`) would
        // never fire for F17.4 - leaving every connection the app made open
        // past exit for anyone with "don't ask again" ticked.
        let approved_at_frame_start = self.state.exit_approved;
        let confirm_exit_open_before =
            matches!(self.state.dialog, Some(Dialog::ConfirmExit { .. }));
        if ctx.current_pass_index() == 0 && ctx.input(|i| i.viewport().close_requested()) {
            // 4th T109 fix round (F32, reviewer MAJOR): snapshotted right
            // before `on_close_requested` runs, since that call is the only
            // place able to *swap* `self.dialog` for a different one from
            // outside `handle_keyboard`/this same frame's own dialog-button
            // clicks, before `handle_keyboard` (below) can read `dialogs::
            // focused_button` against it - see `discard_stale_dialog_
            // buttons_on_swap`'s own doc comment, called right after this
            // match, for why that matters here specifically.
            let dialog_before_close_request = self.state.dialog.clone();
            match self.state.on_close_requested() {
                CloseDecision::Wait => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                CloseDecision::Close => {
                    // F17.4: `on_close_requested` just approved the exit
                    // itself, with no dialog and so no later Yes-button call
                    // site to do this instead - this is disconnect_all's only
                    // chance to run for this path (5.9 "Exit"/F23.10).
                    if !approved_at_frame_start {
                        self.state.disconnect_all(std::time::Duration::from_secs(2));
                    }
                }
            }
            discard_stale_dialog_buttons_on_swap(&ctx, &self.state, &dialog_before_close_request);
        }
        if !confirm_exit_open_before
            && matches!(self.state.dialog, Some(Dialog::ConfirmExit { .. }))
        {
            self.dialog_was_open = false;
        }
        // 5.4 "Close handling" step 5: snapshotted right here, after the
        // close-request handling above (whose own F17.4 "nothing to ask,
        // close at once" branch may itself have just set this true - that
        // case needs no `ViewportCommand::Close` of its own, since it's
        // already in the middle of handling a live close request that eframe
        // will simply let through) but before `handle_keyboard`/the dialog
        // outcome below (whose `Dialog::ConfirmExit` Yes - by Enter or by a
        // real click - is what step 5 is actually about).
        let exit_approved_before = self.state.exit_approved;

        handle_keyboard(&ctx, &mut self.state);

        // 5.17 "Frame order" step 2 (F30.3/F30.7): a command dispatched just
        // above (most commonly `HistoryMenu`, opening the popup) may have
        // asked for the field to be (re)focused with its cursor at the end -
        // applied right here, so it's already in effect by the time
        // `bar_visible`/the field itself are built further down this same
        // frame (`apply_command_line_focus_request`'s own doc comment
        // explains the second call site, inside the history-popup handling
        // below).
        apply_command_line_focus_request(&ctx, &mut self.state);

        // F20.5 (T61): a dialog closes the drive menu, with no change. This
        // runs after the close-request handling above, so the F17 close
        // confirmation closes it too, and before anything below draws the
        // panels, so the menu is never drawn while a dialog is open.
        if self.state.dialog.is_some() {
            self.state.drive_menu = None;
        }
        // F23.2 (T71): a dialog closes the open path edit too, with no
        // change - the same "a dialog closes X" rule as the drive menu just
        // above (5.9 "Path field": "`CommanderApp::frame` clears `path_edit`
        // on every frame where `dialog` is `Some`").
        if self.state.dialog.is_some() {
            self.state.path_edit = None;
        }
        // 5.10 "A dialog closes the popup" (F24.8, T78): the bookmark popup's
        // own version of the drive-menu rule just above - a dialog closes it
        // too, with no other change, before the panels are drawn below.
        if self.state.dialog.is_some() {
            self.state.bookmark_menu = None;
        }
        // 5.17 "Frame order" step 3 (F30.8): the history popup's own version
        // of the two rules just above - a dialog closes it too, with no
        // other change.
        if self.state.dialog.is_some() {
            self.state.history_menu = None;
        }
        // F20.2 (T61): the frame a drive menu opens, close any open popup
        // (the drive combo list), as `close_stray_popups_on_dialog_open`
        // does for dialogs.
        if self.state.drive_menu.is_some() && !self.drive_menu_was_open {
            egui::Popup::close_all(&ctx);
        }
        // 5.10: the frame the bookmark popup opens, same as just above.
        if self.state.bookmark_menu.is_some() && !self.bookmark_menu_was_open {
            egui::Popup::close_all(&ctx);
        }
        // 5.17 "Frame order" step 4 (F30): the frame the history popup
        // opens, same as the two just above - also kept as `history_popup`'s
        // own `just_opened` below, the same re-measure-on-open signal the
        // drive menu and the bookmark popup give their own popups.
        let history_menu_just_opened =
            self.state.history_menu.is_some() && !self.history_menu_was_open;
        if history_menu_just_opened {
            egui::Popup::close_all(&ctx);
        }

        // F6.1: a thin menu bar across the top of the window, above both
        // panels, with a single `Settings` entry (Q20). `egui::Panel::top`
        // has no default outer size (unlike `left`/`right`), so it sizes
        // itself to its content and stays "thin" - just tall enough for one
        // row of buttons. Clicking the entry dispatches `Command::OpenSettings`
        // through the ordinary `AppState::dispatch` path (the same one a
        // keyboard shortcut goes through), rather than a separate "report a
        // click" mechanism like `panel_view::PanelClick`: unlike a panel's
        // row click, there's no state here that isn't already inside
        // `AppState` itself, and `dispatch`'s own "ignored while a dialog is
        // open" guard already covers F6.1's "while another dialog is open,
        // neither opens Settings" - a click landing on this button while a
        // modal is open is in any case swallowed by `egui::Modal`'s
        // click-blocking backdrop before it ever reaches this closure.
        egui::Panel::top("menu_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Settings").clicked() {
                    self.state.dispatch(Command::OpenSettings);
                }
            });
        });

        // Drain whatever job events arrived since the last frame (T15) and
        // fold them into `state.ops`/the panels (F3.6/F3.8/F3.10/F3.11)
        // before anything below renders this frame, the same "consume input,
        // then build widgets" ordering `handle_keyboard` already uses.
        let job_events = self.state.jobs.poll();
        if !job_events.is_empty() {
            self.state.on_job_events(job_events);
        }

        // F23.9: apply the network reads that finished since the last frame
        // (none while a dialog is open), and ask for a repaint at the nearest
        // timeout, so it fires without any input.
        let net_now = Instant::now();
        self.state.poll_net(net_now);
        if let Some(remaining) = self.state.net_repaint_after(net_now) {
            ctx.request_repaint_after(remaining);
        }

        // The operations strip (F3.6: "hidden when no jobs exist"). Shown
        // first (when visible), so it reserves its space (by shrinking the
        // root `Ui`'s cursor) before the `CentralPanel` below measures what's
        // left - unlike the T7-era placeholder this replaces, it now takes no
        // space at all while hidden.
        let now = Instant::now();
        if self.state.ops.is_visible(now) {
            let mut ops_action = None;
            let _ops_panel_response = egui::Panel::bottom("ops_strip").show(ui, |ui| {
                ops_action = ops_strip::show(ui, &self.state.ops, now, &palette);
            });
            // Test seam (5.17 "Test seam"): see `ops_strip_panel_rect`'s own
            // doc comment.
            #[cfg(test)]
            {
                self.ops_strip_panel_rect = Some(_ops_panel_response.response.rect);
            }
            match ops_action {
                Some(ops_strip::OpsStripAction::Cancel(id)) => self.state.cancel_job(id),
                Some(ops_strip::OpsStripAction::AnswerConflict(id, choice)) => {
                    self.state.answer_conflict(id, choice)
                }
                Some(ops_strip::OpsStripAction::DismissFinished) => {
                    self.state.dismiss_finished_summary()
                }
                Some(ops_strip::OpsStripAction::OpenQueue) => self.state.open_queue_window(),
                None => {}
            }
        } else {
            #[cfg(test)]
            {
                self.ops_strip_panel_rect = None;
            }
            if self.state.ops.finished.is_some() {
                // A clean finish summary that has auto-hidden (F3.10) but is
                // still sitting in `state.ops` - drop it now that it's no
                // longer shown, so a later event doesn't make it flash back
                // into view.
                self.state.dismiss_finished_summary();
            }
        }
        // F3.10's ~3s auto-hide needs a repaint to actually happen around
        // that time even if nothing else prompts one (mirrors
        // `startup_frames`'s reasoning for the table-layout convergence
        // frames above): schedule one for whenever the current finished
        // summary (if any) is due to expire on its own.
        if let Some(remaining) = self
            .state
            .ops
            .finished
            .as_ref()
            .and_then(|f| f.time_until_expiry(now))
        {
            ctx.request_repaint_after(remaining);
        }

        // F12.1, changed by F29.1 (T99) and F30 (T102): the command line,
        // below both panels and above the operations strip, is now drawn
        // only while it isn't both empty and unfocused, *or* the history
        // popup is open (5.17 "Frame order" step 6 - T99 deliberately left
        // the popup half out, since `history_menu` didn't exist yet) -
        // `command_line_id()` (not a freshly-built response, since the
        // field itself isn't built at all on a frame where this is `false`)
        // is what `handle_keyboard`, above, already agreed with `ui/command_
        // line.rs::show` on. Checked after `handle_keyboard` (and the focus
        // request just above) so a key that just gave or took the field's
        // focus (Esc/Enter clearing it and surrendering focus, F12.4; the
        // first typed character requesting it, `command_line_started`
        // above; `HistoryMenu`'s own focus request) already decides this
        // very frame, matching F29.2/F29.3's and F30.3's examples exactly.
        let bar_visible = !self.state.command_line.is_empty()
            || self.state.history_menu.is_some()
            || ctx.memory(|m| m.has_focus(command_line::command_line_id()));
        // Shown as another `egui::Panel::bottom`, added *after* the strip's
        // own (above) so it docks against whatever the strip already left,
        // one level in from the window's true bottom edge -
        // `ops_strip::show`'s doc comment explains the same "shown first
        // reserves space first" ordering this relies on. While `bar_visible`
        // is `false` the panel isn't shown at all (the same "not shown at
        // all, not shown-but-empty" treatment the operations strip above
        // already gives F3.6, so the `CentralPanel` built below simply gets
        // that space back by itself, F29.4) - no zero-height panel or spacer
        // stands in for it. The active path is resolved to its F23.6 display
        // form (a UNC path inside an open share) before the closure, since
        // `command_line::show` also needs `&mut self.state.command_line`,
        // and both can't be borrowed from `self.state` at once.
        if bar_visible {
            let command_line_prompt_path = self.state.display_path(&self.state.active_panel().path);
            let panel_response = egui::Panel::bottom("command_line").show(ui, |ui| {
                command_line::show(
                    ui,
                    &command_line_prompt_path,
                    &mut self.state.command_line,
                    &palette,
                )
            });
            // Test seam (5.17 "Test seam"): see `command_line_panel_rect`'s
            // own doc comment.
            #[cfg(test)]
            {
                self.command_line_panel_rect = Some(panel_response.response.rect);
            }
            // 5.17 "Frame order" step 7 (F30.4-F30.8, T102): only while the
            // popup is open - the bar is always visible then, by the
            // `bar_visible` rule just above.
            if self.state.history_menu.is_some() {
                let field_rect = panel_response.inner;
                // The `TextEdit` just built above may have just edited
                // `command_line` (typing filters the list, F30.5).
                self.state.sync_history_filter();
                let matches = self.state.history_matches();
                let highlighted = self
                    .state
                    .history_menu
                    .as_ref()
                    .and_then(|menu| menu.highlighted);
                let out = command_line::history_popup(
                    &ctx,
                    field_rect,
                    &self.state.settings.command_history.commands,
                    &matches,
                    highlighted,
                    history_menu_just_opened,
                    &palette,
                );
                if out.pressed_inside
                    && !ctx.memory(|m| m.has_focus(command_line::command_line_id()))
                {
                    // The press that started inside the popup's `Area` just
                    // took the field's focus away when the `TextEdit` above
                    // was built (2.30) - take it right back, so F30.8's "a
                    // press inside the popup ... does not take the focus
                    // away from the field" holds. Only do this when the
                    // field has actually lost focus: `request_focus` always
                    // installs a fresh `EventFilter` (egui's default, which
                    // doesn't capture Escape), clobbering the locked filter
                    // `TextEdit` sets while it already has focus - otherwise
                    // a held press would re-clobber that filter every frame,
                    // and an Esc arriving mid-hold would then close the
                    // field's focus along with the popup, contradicting
                    // F30.6's "the field keeps its text and its focus" for a
                    // non-empty field (found during T102's final review,
                    // logged as Finding 21/T107 before this fix).
                    ctx.memory_mut(|m| m.request_focus(command_line::command_line_id()));
                }
                if let Some(index) = out.choice {
                    self.state.choose_history(index);
                    // `choose_history` just set `command_line_focus_request`
                    // again (it closed the popup, so step 2's own call,
                    // earlier this frame, ran too soon to see it) - apply it
                    // right away, so the chosen text and its end-of-text
                    // cursor are already in effect before this frame ends.
                    apply_command_line_focus_request(&ctx, &mut self.state);
                    ctx.request_repaint();
                }
                // F30.8: a press outside both the popup and the field has
                // already taken the focus away while the `TextEdit` above
                // was built - closes the popup, with no other change.
                if self.state.history_menu.is_some()
                    && !ctx.memory(|m| m.has_focus(command_line::command_line_id()))
                {
                    self.state.close_history_menu();
                }
            }
        } else {
            #[cfg(test)]
            {
                self.command_line_panel_rect = None;
            }
        }

        // F25.4 (5.12 "Wiring"): drains whatever the icon thread has
        // answered since the last frame, before either panel is drawn -
        // the same "drain background results, then render" ordering the job
        // queue and net reads above already use.
        self.icons.poll(&ctx);

        // F31.4 (5.18 "Frame"): drains whatever `volume_labels`' lookup
        // threads have answered since the last frame, and refreshes the
        // open drive menu's own `labels` if anything arrived - same spot,
        // same reason as `self.icons.poll(&ctx)` just above.
        self.state.poll_volume_labels();

        // F33/T110 (5.18 "Window geometry"): tracks the window's geometry on
        // pass 0 of every root frame only - the same guard `handle_keyboard`
        // and the close-request handling above use (5.4 "Repeat passes
        // (F13.4)"), since a discard-and-repeat pass (e.g. `ThemeSync`'s own)
        // carries no new `ViewportInfo` and would otherwise be observed a
        // second time. With no tracker installed (every test by default, and
        // every non-Windows build), this does nothing.
        if ctx.current_pass_index() == 0 {
            if let Some(tracker) = &mut self.window_tracker {
                tracker.observe(&ctx.input(|i| i.viewport().clone()), ctx.zoom_factor());
            }
        }

        // F33.6/T111 (5.18 "The fix runs once"): the once-only first-frame
        // correction, on pass 0 of the first root frame only - same guard as
        // `window_tracker.observe` just above, for the same reason (a
        // discard-and-repeat pass carries no new `ViewportInfo`). `take()`
        // ensures this can fire at most once ever, win or lose: if that
        // frame's `ViewportInfo` turns out incomplete, `window_geometry::
        // startup_fix` returns no commands and nothing retries later (the
        // fix has already been taken). With none installed (every test by
        // default, and every non-Windows build), nothing happens.
        if ctx.current_pass_index() == 0 {
            if let Some(fix) = self.startup_fix.take() {
                let info = ctx.input(|i| i.viewport().clone());
                let commands = window_geometry::startup_fix(
                    &fix.saved,
                    &info,
                    ctx.pixels_per_point(),
                    &fix.on_screen,
                );
                for command in commands {
                    ctx.send_viewport_cmd(command);
                }
            }
        }

        // F26.5/T91 (5.13 "Retain triggers", 2): a changed `state.drives`
        // means a freshly read drive list has arrived (buttons mode at
        // start/on focus regain, a drive menu opening, or a failed
        // `select_drive` - every `refresh_drives` path), so any answered
        // `Drive` key that fell out of it is forgotten here. "Retain trigger
        // 1" (the combo's own fresh `list_drives` inside `path_header_shown`)
        // is T92's, not this one.
        if self.state.drives != self.drives_seen {
            self.icons.retain_drives(&self.state.drives);
            self.drives_seen = self.state.drives.clone();
        }

        let left_active = self.state.active == Side::Left;
        let right_active = self.state.active == Side::Right;

        let left_key = (
            self.state.left.path.clone(),
            self.state.left.cursor,
            self.state.left.sort_order(),
            bar_visible,
        );
        let left_scroll = self.left_scroll_key.as_ref() != Some(&left_key);
        self.left_scroll_key = Some(left_key);

        let right_key = (
            self.state.right.path.clone(),
            self.state.right.cursor,
            self.state.right.sort_order(),
            bar_visible,
        );
        let right_scroll = self.right_scroll_key.as_ref() != Some(&right_key);
        self.right_scroll_key = Some(right_key);

        // Two equal-width halves of whatever is left after the bottom strip
        // (section 2.1: "two equal-width panels"), rather than an
        // `egui::Panel::left` (which defaults to a resizable, fixed-width
        // 200px that doesn't match the other half and is narrower than the
        // table's fixed columns need).
        //
        // Wrapped in a `CentralPanel` for two reasons: `eframe::App::ui`
        // hands us a root `Ui` with no margin or background (so, unwrapped,
        // the panels would sit flush against the window edges, on eframe's
        // near-black clear colour); and `Ui::columns` sizes each column down
        // to `Ui::max_rect`'s bottom edge, not `available_rect_before_wrap`,
        // so without a `CentralPanel` (whose `max_rect` is exactly what's
        // left after the bottom strip above) the columns would extend
        // underneath the bottom strip rather than stopping above it.
        let (left_out, right_out) = egui::CentralPanel::default()
            .show(ui, |ui| {
                // Thin divider between the two panels (section 2.1), in the
                // gutter `Ui::columns` leaves between equal-width columns.
                let rect = ui.max_rect();
                let mid_x = rect.center().x;
                ui.painter().vline(
                    mid_x,
                    rect.y_range(),
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );

                // F8.3/F8.13: the quick search always belongs to the active
                // panel, so only that side's `show` call gets `Some`.
                let mode = self.state.settings.quick_search.mode;
                let (left_search, right_search) = if left_active {
                    (self.state.search.as_ref(), None)
                } else {
                    (None, self.state.search.as_ref())
                };
                // F23.6: each panel's path as the user sees it - the UNC form
                // inside an open share, unchanged otherwise - computed once
                // per frame here (needs `&self.state`, which `PanelChrome`
                // itself has no access to) and handed down as a plain `&str`,
                // the same "resolve against `AppState` here, pass the result
                // down" shape `pending_status` below already uses.
                let left_shown = self.state.display_path(&self.state.left.path);
                let right_shown = self.state.display_path(&self.state.right.path);
                // F23.2: a local, caller-owned copy of the open path edit's
                // own text (if any), fed to whichever side's `show` call
                // matches `edit_side` below and written back once both calls
                // return - never a live reference into `AppState::path_edit`
                // itself (`panel_view::PanelChrome::path_edit`'s own doc
                // comment: this module never mutates `AppState` itself, so
                // neither does `ui/panel_view.rs`). Computed here, before
                // `self.state.pending_status(..)` below borrows the whole of
                // `self.state` immutably for each side in turn - the same
                // "snapshot it first" reason `left_shown`/`right_shown`
                // already are.
                let mut edit_text = self.state.path_edit.as_ref().map(|edit| edit.text.clone());
                let edit_side = self.state.path_edit.as_ref().map(|edit| edit.side);
                let edit_focus_pending = self
                    .state
                    .path_edit
                    .as_ref()
                    .is_some_and(|edit| edit.focus_pending);
                let (left_out, right_out) = ui.columns(2, |columns| {
                    let (left_edit_text, right_edit_text) = match edit_side {
                        Some(Side::Left) => (edit_text.as_mut(), None),
                        Some(Side::Right) => (None, edit_text.as_mut()),
                        None => (None, None),
                    };
                    let left_out = panel_view::show(
                        &mut columns[0],
                        &self.state.left,
                        Side::Left,
                        left_active,
                        left_scroll,
                        panel_view::PanelChrome {
                            search: left_search,
                            mode,
                            palette: &palette,
                            drive_selector,
                            drives: &self.state.drives,
                            drive_menu: self
                                .state
                                .drive_menu
                                .as_ref()
                                .filter(|menu| menu.side == Side::Left),
                            bookmark_menu: self
                                .state
                                .bookmark_menu
                                .as_ref()
                                .filter(|menu| menu.side == Side::Left),
                            bookmarks: &self.state.settings.bookmarks.paths,
                            pending: self.state.pending_status(Side::Left),
                            shown_path: &left_shown,
                            path_edit: left_edit_text.map(|text| panel_view::PathEditChrome {
                                text,
                                focus_pending: edit_focus_pending,
                            }),
                            // F25 (T84): both calls take the *same* cache,
                            // one after the other - never at once, so this is
                            // just a plain, sequential reborrow of
                            // `self.icons`, not two live mutable references.
                            icons: Some(&mut self.icons),
                        },
                    );
                    let right_out = panel_view::show(
                        &mut columns[1],
                        &self.state.right,
                        Side::Right,
                        right_active,
                        right_scroll,
                        panel_view::PanelChrome {
                            search: right_search,
                            mode,
                            palette: &palette,
                            drive_selector,
                            drives: &self.state.drives,
                            drive_menu: self
                                .state
                                .drive_menu
                                .as_ref()
                                .filter(|menu| menu.side == Side::Right),
                            bookmark_menu: self
                                .state
                                .bookmark_menu
                                .as_ref()
                                .filter(|menu| menu.side == Side::Right),
                            bookmarks: &self.state.settings.bookmarks.paths,
                            pending: self.state.pending_status(Side::Right),
                            shown_path: &right_shown,
                            path_edit: right_edit_text.map(|text| panel_view::PathEditChrome {
                                text,
                                focus_pending: edit_focus_pending,
                            }),
                            icons: Some(&mut self.icons),
                        },
                    );
                    (left_out, right_out)
                });
                // F23.2: write back whatever this frame's in-place typing
                // left `edit_text` with, and this field's one-shot
                // `focus_pending` is always spent after this frame's render
                // (see `PathEditChrome`'s own doc comment) - `path_edit`
                // itself may already be `None` here (Enter/Esc/Tab/the
                // focus-loss rule all run in `handle_keyboard`, earlier this
                // same frame), in which case there is nothing to write back.
                if let Some(edit) = self.state.path_edit.as_mut() {
                    if let Some(text) = edit_text {
                        edit.text = text;
                    }
                    edit.focus_pending = false;
                }
                (left_out, right_out)
            })
            .inner;

        // Both panels are the same height, so either's measurement would do;
        // take whichever panel is active, since that is the one PageUp/
        // PageDown (F1.8) actually applies to this frame.
        self.state.page_rows = if left_active {
            left_out.page_rows
        } else {
            right_out.page_rows
        };

        // F20.4/F20.5 (T61): the drive menu's own clicks. Applied before the
        // row clicks below, so a click on a row outside the menu closes the
        // menu and then does what it normally does (F20.5).
        apply_drive_menu_outcome(
            &mut self.state,
            left_out.drive_menu_choice,
            left_out.drive_menu_dismissed,
        );
        apply_drive_menu_outcome(
            &mut self.state,
            right_out.drive_menu_choice,
            right_out.drive_menu_dismissed,
        );
        // F24.4/F24.8 (T78): the bookmark popup's own clicks, the same
        // "applied before the row clicks below" ordering as the drive menu's
        // just above, so a click on a row outside the popup closes it and
        // then still does what it normally does.
        apply_bookmark_menu_outcome(
            &mut self.state,
            left_out.bookmark_choice,
            left_out.bookmark_dismissed,
        );
        apply_bookmark_menu_outcome(
            &mut self.state,
            right_out.bookmark_choice,
            right_out.bookmark_dismissed,
        );
        apply_click(&mut self.state, Side::Left, left_out.click);
        apply_click(&mut self.state, Side::Right, right_out.click);
        if let Some(drive) = left_out.drive_selected {
            self.state.select_drive(Side::Left, drive);
        }
        if let Some(drive) = right_out.drive_selected {
            self.state.select_drive(Side::Right, drive);
        }
        // F23.2: a click on a panel's own path label this frame
        // (`ui/panel_view.rs::path_header_shown`'s `Sense::click()`, only
        // reported while that side is *not* already being edited - see
        // `PanelOutput::path_clicked`'s own doc comment) opens the field,
        // starting next frame (`AppState::begin_path_edit`, which also makes
        // `side` the active panel).
        //
        // `panel_view::prime_path_edit_focus` is called right here, in the
        // very same frame as the click - *before* the field is ever built
        // (that happens next frame) - so it already has focus from its very
        // first paint onward (post-T71 review finding 2: requesting focus
        // only after the field is built left its first visible frame
        // unfocused, with a one-frame window where a key event landed on
        // `handle_panel_keyboard` instead of the field - see `prime_path_
        // edit_focus`'s own doc comment).
        if left_out.path_clicked {
            self.state.begin_path_edit(Side::Left);
            if let Some(edit) = &self.state.path_edit {
                panel_view::prime_path_edit_focus(&ctx, edit.side, &edit.text);
            }
        }
        if right_out.path_clicked {
            self.state.begin_path_edit(Side::Right);
            if let Some(edit) = &self.state.path_edit {
                panel_view::prime_path_edit_focus(&ctx, edit.side, &edit.text);
            }
        }

        // Rendered last, so the dialog paints on top of the panels above
        // (`egui::Modal`'s foreground ordering already guarantees this
        // regardless of call order, but keeping it last here matches the
        // draw order visually too). Computed via `dialog.as_mut().and_then(..)`
        // rather than a `while let`/`if let` that borrows `self.state.dialog`
        // for the whole block, so the borrow ends before `confirm_dialog`/
        // `cancel_dialog` need to mutate it below. `as_mut` (not `as_ref`)
        // because `dialogs::show` needs a live `&mut String` for a dialog's
        // text field (see `ui/dialogs.rs`'s module doc comment).
        let just_opened = self.state.dialog.is_some() && !self.dialog_was_open;
        close_stray_popups_on_dialog_open(&ctx, just_opened);
        let active_path = self.state.active_panel().path.clone();
        let dialog_outcome =
            self.state.dialog.as_mut().and_then(|dialog| {
                dialogs::show(&ctx, dialog, &active_path, just_opened, &palette)
            });
        match dialog_outcome {
            Some(dialogs::DialogOutcome::Confirm) => self.state.confirm_dialog(),
            Some(dialogs::DialogOutcome::Cancel) => self.state.cancel_dialog(),
            None => {}
        }
        // DESIGN.md 5.4 "Close handling" step 5: "After the dialog outcome is
        // applied, if `exit_approved` became true this frame, `frame` sends
        // `ViewportCommand::Close`." `exit_approved_before` (captured above,
        // before `handle_keyboard`) covers *both* ways a `Dialog::ConfirmExit`
        // Yes can land - a real click, applied via `confirm_dialog` right
        // above, or Enter, which `handle_keyboard` already applied earlier
        // this same frame, before `dialog_outcome` was even computed. There
        // is no live close request to just let through this time (that
        // happened on an earlier frame, and was cancelled) - a later close
        // request then reads `exit_approved` and returns `Close` at once
        // (`on_close_requested`'s first check).
        if self.state.exit_approved && !exit_approved_before {
            // F23.10 (5.9 "Exit"): closes every share the app itself opened,
            // best effort, before the window actually goes away.
            self.state.disconnect_all(std::time::Duration::from_secs(2));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Computed after the outcome above is applied, so it reflects
        // whether a dialog is open going into the *next* frame rather than
        // a stale pre-outcome snapshot: without this ordering, a dialog
        // closed this frame by OK/Cancel would still count as "was open"
        // for `just_opened`'s purposes, so reopening the same dialog type on
        // the very next frame would wrongly skip its focus/select-all.
        self.dialog_was_open = self.state.dialog.is_some();
        self.drive_menu_was_open = self.state.drive_menu.is_some();
        self.bookmark_menu_was_open = self.state.bookmark_menu.is_some();
        // 5.17 "Frame order" step 9: `history_popup`'s own version of the
        // two just above.
        self.history_menu_was_open = self.state.history_menu.is_some();

        // F10/T35: Settings gets a real (or, on a backend/headless test
        // without multi-window support, egui's own `ViewportClass::
        // EmbeddedWindow` fallback, F10.9) OS window of its own -
        // `settings_view::show_window` opens the `settings_window` viewport
        // itself (title, inner/minimum size, F10.1), reads that viewport's
        // own Enter/Esc/close-button input (F10.2, F6.4, F10.4) and applies
        // OK/Cancel directly via `confirm_settings`/`cancel_settings`, and
        // runs its own `ThemeSync::begin_pass`/`end_pass` pair around its
        // content (F10.5/F13) - unlike the dialog above, none of this blocks
        // the rest of the frame, and nothing above this point (panels, the
        // strip, modal dialogs) is skipped or altered by `settings_window`
        // being `Some`. Not calling it (because `settings_window` is `None`)
        // is what closes the native window.
        if self.state.settings_window.is_some() {
            settings_view::show_window(&ctx, &mut self.state, &mut self.theme_sync);
        } else {
            // 3rd T109 fix round (see `AppState::settings_pending_enter`'s
            // own doc comment): the same defensive clear `handle_keyboard`
            // does for `pending_dialog_enter` whenever no dialog is open,
            // mirrored here for whenever the Settings window isn't - so a
            // stale flag can never survive into a later Settings session.
            self.state.settings_pending_enter = false;
        }

        // F16/T40: the Queue window, following exactly the same shape as
        // Settings above (its own OS window, its own Enter/Esc/close-button
        // handling, its own `ThemeSync::begin_pass`/`end_pass` pair) - see
        // `ui/queue_view.rs::show_window`'s own doc comment for how it
        // applies `Cancel`/`AnswerConflict`/`DismissFinished`/`Remove`
        // directly rather than returning them here. Not calling it (because
        // `queue_window` is `false`) is what closes the native window.
        if self.state.queue_window {
            queue_view::show_window(&ctx, &mut self.state, &mut self.theme_sync, now);
        }

        // DESIGN.md section 5.4 "Theme sync (F13)": the last statement of
        // the pass, after everything above (including the dialog and the
        // Settings window, whose `confirm_dialog`/`cancel_dialog`/
        // `confirm_settings`/`cancel_settings`/any draft-colour editing
        // `settings_view::show_window` did earlier this frame - via its own
        // `begin_pass`/`end_pass` pair around the Settings viewport's own
        // content - can have changed the theme being shown *after*
        // `begin_pass` above already built this (root) pass from
        // `built_with`). `end_pass` catches exactly that: when the theme
        // resolved now differs from `built_with`, it applies the new one and
        // requests a discard, so this whole (root) pass is immediately
        // re-run from it - whose repeat pass also redraws the Settings
        // window with the new theme, so both windows present it in the same
        // event-loop iteration - see `palette::ThemeSync`'s own doc comment.
        self.theme_sync
            .end_pass(&ctx, &built_with, &self.state.current_theme());
    }

    /// The body of `eframe::App::logic`, minus the `eframe::Frame` parameter
    /// that method takes but this never needs (mirroring `frame` above,
    /// T32) - split out (T115, Finding 24) so headless tests can drive it
    /// via `ctx.run_logic(input, |ctx| app.handle_close_while_minimized(ctx))`,
    /// without needing a real `eframe::Frame`.
    ///
    /// eframe calls `App::logic` every pass, but only calls `App::ui`
    /// (`frame`'s caller, right after `App::logic` within that same pass,
    /// per `EpiIntegration::update`) when the root viewport's own
    /// `ViewportInfo::visible()` is not `Some(false)` - i.e. not minimized
    /// *and* not occluded (fully covered by another window - reported on
    /// X11/macOS, though never on Windows, where `occluded` stays `None`).
    /// When it is `Some(false)`, with no visible child viewport to keep the
    /// pass alive (see below), eframe runs no egui pass at all
    /// (`EpiIntegration::update_logic_only`), so `frame`'s own close-request
    /// handling (5.4 "Close handling" step 1) never gets a chance to run,
    /// and a close request arriving in that state (Close from the taskbar,
    /// Alt+F4 sent to a minimized window, or the same sent to a window
    /// that's merely occluded) would otherwise fall straight through to
    /// eframe's default "close unless cancelled" behaviour, bypassing F17
    /// entirely regardless of `confirm_exit` or whether a job is running.
    /// The guard below mirrors that exact `visible()` rule rather than just
    /// `minimized`, so the occluded case (Finding 24's follow-up MAJOR) is
    /// covered too, not just minimization.
    ///
    /// This mirrors `frame`'s own close-request handling, and
    /// `AppState::on_close_requested` is written to tolerate being called
    /// more than once for the very same close request - the two are *not*
    /// mutually exclusive: if a child viewport (the separate Settings or
    /// Queue window, each a real OS window opened via `show_viewport_
    /// immediate`) is still visible while the root is not, eframe keeps the
    /// pass alive and calls the full `EpiIntegration::update` anyway, which
    /// runs `App::logic` (this function) immediately followed by `App::ui`
    /// (`frame`, with its own close handling) in that same pass, against
    /// the same `RawInput`. Neither call site lets this run `disconnect_
    /// all` twice: each snapshots `exit_approved` into its own `approved_
    /// at_frame_start` right before calling `on_close_requested` (so
    /// whichever call site runs second already sees whatever the first one
    /// just set), and `disconnect_all` itself early-returns once `mounts.
    /// take_owned()` is already empty regardless. What `on_close_
    /// requested`'s own guards - `exit_approved` and "a `Dialog::
    /// ConfirmExit` is already open" - actually make a no-op on a second
    /// call in the same pass is a second, redundant dialog swap: without
    /// the "already open" guard, that second call would `replace_dialog` a
    /// fresh, default `Dialog::ConfirmExit` over one already open, silently
    /// resetting a ticked "Don't ask again" (F17.6) back to unticked. So
    /// this stays correct either way, but that idempotency is the real
    /// invariant to preserve, not an assumption that this ever runs alone.
    pub fn handle_close_while_minimized(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().visible()).unwrap_or(true) {
            return;
        }
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let approved_at_frame_start = self.state.exit_approved;
        let confirm_exit_open_before =
            matches!(self.state.dialog, Some(Dialog::ConfirmExit { .. }));
        let dialog_before_close_request = self.state.dialog.clone();
        match self.state.on_close_requested() {
            CloseDecision::Wait => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                // A minimized window paints nothing, the confirmation
                // dialog `on_close_requested` just opened (`self.state.
                // dialog`) included - bring the window back so `frame`
                // actually gets to show it once eframe runs a real pass
                // again.
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            CloseDecision::Close => {
                // F23.10 (5.9 "Exit"): mirrors `frame`'s own call site for
                // this branch - nothing else runs this pass to do it
                // instead, since `frame` itself does not run while
                // minimized.
                if !approved_at_frame_start {
                    self.state.disconnect_all(std::time::Duration::from_secs(2));
                }
            }
        }
        discard_stale_dialog_buttons_on_swap(ctx, &self.state, &dialog_before_close_request);
        if !confirm_exit_open_before
            && matches!(self.state.dialog, Some(Dialog::ConfirmExit { .. }))
        {
            self.dialog_was_open = false;
        }
    }
}

impl eframe::App for CommanderApp {
    /// Called every pass, including (unlike `ui`, below) while the root
    /// viewport is not visible (minimized or occluded) - see `handle_close_
    /// while_minimized`'s own doc comment (T115, Finding 24) for why a close
    /// request needs handling here too, and for why that can still run in
    /// the very same pass as `ui`/`frame` below (not only instead of it).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_close_while_minimized(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    /// F33.2 (5.18 "Saving"): called once by eframe, after the last frame,
    /// whichever way the app is exiting (the close button, Alt+F4, Close
    /// from the taskbar, or the F17 confirmation). With a tracker installed,
    /// saves its `current()` placement; with none (every test by default,
    /// and every non-Windows build), this does nothing at all.
    fn on_exit(&mut self) {
        if let Some(tracker) = &self.window_tracker {
            self.state.save_window_settings(tracker.current());
        }
    }
}

/// Applies a panel's click/double-click/Ctrl+click result (if any) to
/// `state` (Q3): `ui/panel_view.rs` only reports what happened, it never
/// touches `AppState` itself.
fn apply_click(state: &mut AppState, side: Side, click: Option<panel_view::PanelClick>) {
    match click {
        Some(panel_view::PanelClick::Cursor(row)) => state.click_row(side, row),
        Some(panel_view::PanelClick::CtrlMark(row)) => state.ctrl_click_row(side, row),
        Some(panel_view::PanelClick::Open(row)) => state.double_click_row(side, row),
        None => {}
    }
}

/// Consumes this frame's keyboard input and dispatches it, per DESIGN.md
/// section 5's "Keyboard" rule: while no dialog is open, the navigation/
/// marking/operation keys are consumed and mapped to `Command`s, in the
/// order the key presses occurred, *before* any widget is built. While a
/// dialog is open, only Enter (OK/Yes) and Esc (Cancel) are consumed here;
/// the dialog's own widgets (`ui/dialogs.rs::show`) get the rest of this
/// frame's input when they are built below.
///
/// This walks `ctx`'s raw key events in order (rather than one
/// `input.consume_key` call per key from a fixed list), removing only the
/// events `ui/keys.rs` understands and leaving everything else (different
/// modifiers, keys with no mapping, ...) untouched for egui/a future dialog
/// to use. That preserves both repeats and cross-key ordering within a
/// frame - e.g. an Insert then an ArrowUp pressed in the same frame are
/// dispatched as Insert-then-Up, not reordered.
///
/// T23 stops forcing `egui::Modifiers::NONE` into `keys::map_key` here: the
/// event's *real* modifiers are passed through instead, so F6.1's Ctrl+,
/// shortcut can be recognised at all - `map_key` itself is what now decides
/// which modifier combinations mean something (Modifiers::NONE for the
/// pre-T23 scheme, Ctrl-only for Comma) and which don't (`None`, left for
/// egui/a dialog).
///
/// T27 adds F8's Alt-arming/text-routing on top, per DESIGN.md section 5.2's
/// "Keyboard (F6-F8)" step 2/3: while `state.search` is open, a key press
/// first tries `keys::map_search_key` (Esc/Backspace/Up/Down), then - if
/// that gives nothing - a plain Space is consumed and silently dropped
/// (F8.2: its own `Text(" ")` event does the actual typing, so this only
/// stops Space from falling through to `map_key`'s `ToggleMark`), then
/// falls through to the ordinary `map_key` step (F8.10/F8.11: Enter, Tab,
/// Insert, ... all close the search first via `AppState::dispatch`'s own
/// dispatch-order rule, then run their normal command). While the search is
/// closed, a key pressed with Alt held and Ctrl not held is instead
/// "armed" (except Space, which is never armed - see below), remembered
/// locally, for this call only, and its event consumed with nothing
/// dispatched yet - `Event::Text` events are otherwise left
/// alone by every branch below, *except* while the search is open or a key
/// is armed, in which case each of their non-control `char`s becomes a
/// `Command::QuickSearchType`, clearing the armed key. If a key is still
/// armed once every event has been walked (no accompanying text event
/// arrived this frame - some platforms send none for an Alt combination at
/// all), `keys::alt_fallback_char` supplies a fallback character for plain
/// letter/digit keys; every other armed key (arrows, F-keys, Enter, Tab,
/// Alt+F4, ...) simply starts nothing, leaving its normal meaning (e.g.
/// Alt+F4 still closes the window, handled entirely outside egui's own
/// input queue - consuming its `Event::Key` here does not stop the OS/
/// winit's own window-close handling) intact.
///
/// T32/DESIGN.md section 5.4 "Repeat passes (F13.4)": egui hands this
/// frame's raw input events only to a pass's *first* run
/// (`egui::RawInput::take`) - a repeat pass triggered by `ThemeSync`'s
/// `request_discard` (e.g. a theme change) therefore carries no new events
/// of its own. Returning at once on any pass after the first keeps every
/// `AppState`-mutating decision this function makes from an input event -
/// dispatching a `Command` above all - to exactly once per frame, per
/// F13.4 ("keyboard and mouse input is handled exactly once per frame, even
/// on a frame that is drawn twice"), the documented, forward-safe rule
/// rather than a fix for one specific symptom: it is *not* because the
/// F7.4 "Shift not held -> end the sweep" check below would otherwise
/// misread Shift as released on the repeat pass - egui's own
/// `InputState::begin_pass` carries `modifiers` forward from the previous
/// pass on its own (egui 0.36.2's `input_state/mod.rs`), so that check
/// alone would in fact still see Shift held correctly even without this
/// guard. The guard still matters for anything here that reacts to an
/// *event* (a key press dispatching a `Command`), which a repeat pass must
/// never re-run.
fn handle_keyboard(ctx: &egui::Context, state: &mut AppState) {
    if ctx.current_pass_index() > 0 {
        return;
    }
    // F23.2 (T71, 5.9 "Path field"): "On any frame after the first where the
    // field does not have focus, `cancel_path_edit` runs. That covers a
    // click elsewhere." Checked up front, every frame, regardless of which
    // branch below ends up running - `focus_pending` (still `true` on the
    // very first frame) exempts that one frame as a defensive fallback, the
    // same way `ui/dialogs.rs`'s focus-snapshot machinery treats a field's
    // first-ever build specially. In the normal case this exemption never
    // actually has to fire: `panel_view::prime_path_edit_focus` (called
    // from the click handler that opens the edit, before this very frame)
    // already gives the field focus one frame earlier than this, so
    // `has_focus` below is already `true` on this, the field's first frame
    // too.
    if let Some(edit) = &state.path_edit {
        if !edit.focus_pending && !ctx.memory(|m| m.has_focus(panel_view::path_edit_id(edit.side)))
        {
            state.cancel_path_edit();
        }
    }
    if state.dialog.is_none() {
        // 3rd T109 fix round (see `AppState::pending_dialog_enter`'s own
        // doc comment): a second, defensive line of clearing it, on every
        // frame no dialog is open at all - so even if some path through
        // `confirm_dialog`/`cancel_dialog` were ever missed, a stale flag
        // still could not survive into a frame with no dialog to resolve it
        // against, and so could never leak forward into whatever dialog
        // opens next.
        state.pending_dialog_enter = 0;
        state.pending_dialog_enter_wrap_grace_used = false;
        // F12.3/5.4 "Keyboard (F10-F12)" step 3 vs step 4: which of the two
        // branches below applies this frame depends on whether the command
        // line's own field already has focus - checked once, up front, since
        // both branches otherwise run before `ui/command_line.rs::show` ever
        // builds the field this frame (so its `Response` isn't available
        // yet; `ctx.memory`'s stable `has_focus` is what both this check and
        // the field itself agree on instead).
        // F20.3/5.8 "Keyboard (F20-F22)" step 3 (T61): an open drive menu
        // takes every key and every typed character, whichever part of the
        // window had focus, so it is checked before the command-line branch.
        // 5.10 "Keyboard (F24)" step 4 (T78): a new step right after it - an
        // open bookmark popup takes every key the same way (and `Ctrl+D` is
        // not in `map_drive_menu_key`, so the two never both claim a frame).
        // F23.2 (T71, 5.9 "Path field"): a new step before the command-line
        // branch - a path edit's own field, once it actually has focus,
        // takes Enter/Esc/Tab the same way the command line does below.
        // 5.17 "Keyboard (F30)" step 6 (T102): the command-line branch's own
        // condition grows an `||` - "the history popup is open, **or** the
        // command line has focus" - since the popup can briefly outlive the
        // field's own focus for part of a frame (closing it, F30.8) or
        // precede it by one frame (opening it from the panels, F30.3; see
        // that branch's own comment below).
        if state.drive_menu.is_some() {
            handle_drive_menu_keyboard(ctx, state);
        } else if state.bookmark_menu.is_some() {
            handle_bookmark_menu_keyboard(ctx, state);
        } else if state
            .path_edit
            .as_ref()
            .is_some_and(|edit| ctx.memory(|m| m.has_focus(panel_view::path_edit_id(edit.side))))
        {
            handle_path_edit_keyboard(ctx, state);
        } else if state.history_menu.is_some()
            || ctx.memory(|m| m.has_focus(command_line::command_line_id()))
        {
            // 5.17 "Keyboard (F30)" step 6 (T102): "the history popup is
            // open, or the command line has focus" - on the frame the
            // popup opens from the panels (no dialog, drive menu, bookmark
            // popup or path edit; `Command::HistoryMenu` via the plain
            // `map_key` arm, Ctrl held), the field doesn't have focus yet
            // (the request below applies after this call returns), so that
            // one frame is still `handle_panel_keyboard`'s own mid-batch
            // check (5.17's step 7) - this branch is what every frame
            // *after* that one takes instead, once the field's focus (and
            // `history_menu`) both already carry over from before this call
            // started.
            handle_command_line_keyboard(ctx, state);
        } else {
            handle_panel_keyboard(ctx, state);
        }

        // `egui::Context::begin_pass` reads this frame's raw key events to
        // decide whether Tab/the arrows should move keyboard *focus*
        // between focusable widgets, before `App::ui` (and so the
        // `input_mut` consumption above) ever runs; that decision is then
        // applied once this frame's `Ui` has been built. Consuming the
        // events above therefore isn't enough on its own to stop egui from
        // also moving focus - explicitly clearing the pending focus move
        // here does. (Table rows are additionally built with
        // `Sense::CLICK`, not `Sense::click()`, so they aren't focusable
        // targets in the first place; this covers any other focusable
        // widget. The menu bar's `Settings` button (F6.1) is a normal
        // clickable button, so it's covered the same way - Tab never moves
        // egui focus onto or off of it while no dialog is open. F12.3's own
        // Tab exception keeps the command line field's focus by never
        // letting it get this far in the first place - `handle_command_line_
        // keyboard` consumes Tab itself, below.)
        ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    } else {
        // F10: the Settings exception this branch used to carry (F6.4's
        // "while a popup of Dialog::Settings's own is open, leave Enter/Esc
        // for egui") is gone, now that Settings has its own window (T34) and
        // can no longer be the dialog open here - no other dialog ever opens
        // an egui popup of its own, so every dialog left in `Dialog` always
        // wants Enter/Esc as OK/Cancel.

        // Finding 21/T112: an Enter deferred by *this same function*, on an
        // earlier frame, because that frame's input batch had a Tab/
        // Shift+Tab or a focus-moving arrow key (F32.8) before the Enter -
        // see the bottom of this branch. By now (the next frame to reach
        // here at all) egui has applied that move while building last
        // frame's widgets, so `resolve_dialog_enter` below sees the real,
        // settled focus instead of the stale one from before the move.
        // Resolved first, and before this frame's own events are even read,
        // so a fresh Tab/Enter pair typed into this same frame (vanishingly
        // unlikely, but possible if a repaint is slow to land) is still
        // handled in order, as its own, independent case below.
        //
        // 4th T109 fix round (reviewer MINOR 4, `pending_dialog_enter`'s own
        // doc comment): decremented once per call, resolved only once it
        // reaches `0`. Every focus-moving key this mechanism defers for
        // (plain Tab, Shift+Tab, the arrows) needs exactly one more call:
        // egui applies the move while building the *same* frame's own `Ui`
        // the key was read on (`egui::Memory::Focus::begin_pass` resolves
        // and applies `id_next_frame` before that frame's widgets are ever
        // visited - 5th T109 fix round, reviewer MAJOR 2, re-derived from
        // egui 0.36.2's own source, `memory/mod.rs`), so it has already
        // landed by the top of the very next call either way. (A 4th-round
        // fix round briefly started this countdown at `2` for Shift+Tab
        // specifically, on the mistaken premise that its move lands one
        // frame later than a plain Tab's; it does not - reverted.)
        //
        // Finding 23/T114: a *wrapping* plain Tab (pressed while the last
        // focusable control in the dialog's build order is focused) is the
        // one case the paragraph above does not cover -
        // `pending_dialog_enter_wrap_grace_used`'s own doc comment explains
        // why in full. `ctx.memory(|m| m.focused())` is still `None` at this
        // exact point when that happens (the widget Tab wrapped to is not
        // built until *this* frame's own `Ui`, further down), which an
        // ordinary, non-wrapping Tab/Shift+Tab/arrow never leaves `None` by
        // now - so that single check is enough to tell the two apart without
        // having to track which key caused the original deferral. One extra
        // frame (and the one-shot grace flag, so a dialog with truly nothing
        // focusable still falls back after exactly one extra frame rather
        // than waiting forever) is enough: the first widget this frame's
        // `Ui` build visits picks up the still-pending `give_to_next` that
        // the wrap left unconsumed, so `focused()` is settled by the top of
        // the *following* call.
        if state.pending_dialog_enter > 0 {
            state.pending_dialog_enter -= 1;
            if state.pending_dialog_enter == 0 {
                if ctx.memory(|m| m.focused()).is_none()
                    && !state.pending_dialog_enter_wrap_grace_used
                {
                    state.pending_dialog_enter = 1;
                    state.pending_dialog_enter_wrap_grace_used = true;
                    ctx.request_repaint();
                } else {
                    state.pending_dialog_enter_wrap_grace_used = false;
                    resolve_dialog_enter(ctx, state);
                }
            }
        }

        // F32.2/5.18 "Keyboard" step 1: a Tab (or Shift+Tab) key press this
        // frame means egui's own focus-move traversal will only actually
        // apply once this frame's `Ui` is built (wrap-around on the last/
        // first control, and every Shift+Tab, in particular are resolved as
        // widgets are visited, not before) - request a repaint so that move
        // shows up without waiting for more input. Read-only: this does not
        // consume the event, so egui's own `begin_pass` still sees it.
        let tab_pressed = ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Tab,
                        pressed: true,
                        ..
                    }
                )
            })
        });
        if tab_pressed {
            ctx.request_repaint();
        }

        // Finding 9/T112: whether the dialog open right now has a live text
        // field (`AppState::confirm_dialog` reads it directly - see that
        // function's own `Dialog::MkDir`/`Dialog::Transfer`/`Dialog::
        // Credentials` arms) that this frame's own `TextEdit` (built later,
        // in `dialogs::show`) is what actually applies this frame's typed
        // text-field edits to (see `is_text_field_edit_event` below for
        // exactly which events those are). `ConfirmDelete`'s/
        // `ConfirmExit`'s own live state (a message/checkbox) and `Error`'s
        // (a message) are never the target of such an edit, so an Enter
        // immediately after one there can only mean something odd happened;
        // there's nothing to lose by resolving it normally.
        //
        // MAJOR (T112 review round): deliberately an exhaustive `match`, with
        // no `_`/wildcard arm, rather than the `matches!(.., Some(Dialog::
        // MkDir { .. }) | Some(Dialog::Transfer { .. }))` this used to be -
        // that shape silently answered `false` for `Dialog::Credentials`
        // (which has two such fields, `user` and `password`) and would do
        // the same for any future `Dialog` variant added without updating
        // this check. A new arm is now a compile error until it makes a
        // deliberate choice.
        let has_live_text_field = match &state.dialog {
            None => false,
            Some(Dialog::MkDir { .. })
            | Some(Dialog::Transfer { .. })
            | Some(Dialog::Credentials { .. }) => true,
            Some(Dialog::Error { .. })
            | Some(Dialog::ConfirmDelete { .. })
            | Some(Dialog::ConfirmExit { .. }) => false,
        };

        // Finding 21/T112: whether this same frame's event list already has
        // a Tab/Shift+Tab or an arrow key that moves dialog focus (F32.8)
        // *before* an Enter key press, in that order, within the one
        // `RawInput` batch. Mirrors egui 0.36.2's own `Memory::Focus::
        // begin_pass` key/modifier match (`memory/mod.rs`) so this agrees
        // with whatever egui itself is about to treat as a focus move -
        // read-only, like `tab_pressed` above.
        //
        // Finding 9/T112: the same question for a text-field edit - any of
        // the events `is_text_field_edit_event` below recognizes as one -
        // *before* the Enter, while `has_live_text_field` is true, means
        // this frame's `TextEdit` has not applied it to the dialog's
        // `text`/`user`/`password` field yet (it runs later this same frame,
        // in `dialogs::show`, only reached at all if the dialog is still
        // open once this function returns). Resolving Enter immediately
        // would have `AppState::confirm_dialog` read the field as it stood
        // *before* that edit - and, on success, close the dialog before
        // `dialogs::show` ever runs this frame, permanently dropping the
        // edit rather than merely delaying it (there's nothing left to apply
        // it to afterwards).
        //
        // MINOR (T112 review round): broadened from `Event::Text` alone -
        // `Event::Paste`/`Event::Cut`/`Event::Ime` and Backspace/Delete edit
        // the field exactly the same way and were missed by the original,
        // narrower check. Deliberately *not* widened to "any non-Enter key
        // press": a dialog button can be focused instead of the text field
        // (F32.4, e.g. after a Tab), and a later key in the same batch - e.g.
        // Space, pressing that button directly - must stay able to resolve
        // this same frame (see `stale_pending_enter_from_a_space_closed_
        // dialog_does_not_leak_into_the_next_one` and its `Dialog::Transfer`
        // counterpart below, both of which rely on exactly that); only a key
        // that is itself a text edit belongs in this check.
        //
        // If Enter never appears, or nothing above applies before it, this
        // is `None` and Enter (below) is resolved immediately, exactly as
        // before this fix.
        //
        // 4th T109 fix round (reviewer MINOR 4): `Some` now carries how many
        // frames (`pending_dialog_enter`) the deferred Enter must wait - `1`
        // for every key/event this mechanism defers for (a plain Tab, a
        // Shift+Tab, an arrow key, or - Finding 9/T112 - a text-field edit):
        // egui applies a focus move, and `dialogs::show` applies a text-field
        // edit, while *this* frame's own `Ui` is built (the dialog stays
        // open specifically so that still happens), so either has already
        // landed by the top of the very next call regardless of which one it
        // was (5th T109 fix round, reviewer MAJOR 2: a Shift+Tab is not
        // special-cased to wait `2` here any more - see `pending_dialog_
        // enter`'s own doc comment for why the premise behind that used to
        // be wrong).
        let defer_enter_frames: Option<u8> = ctx.input(|input| {
            for event in &input.events {
                match event {
                    egui::Event::Key {
                        key: egui::Key::Tab,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.shift_only() || !modifiers.any() => return Some(1),
                    egui::Event::Key {
                        key:
                            egui::Key::ArrowUp
                            | egui::Key::ArrowDown
                            | egui::Key::ArrowLeft
                            | egui::Key::ArrowRight,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.any() => return Some(1),
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.matches_logically(egui::Modifiers::NONE) => return None,
                    _ => {}
                }
                if has_live_text_field && is_text_field_edit_event(event) {
                    return Some(1);
                }
            }
            None
        });

        // MINOR 2 (T112 follow-up round, reworking the T112 review round's
        // own MINOR 3 fix): when deferring, this frame's Enter must not be
        // the only thing stripped from this frame's input - a text-field
        // edit typed *at or after* it in the very same batch (e.g.
        // `[Text("r"), Enter, Text("x")]`) must not reach this frame's
        // `TextEdit` either, since the user pressed Enter before typing it.
        //
        // The previous version of this fix recorded the Enter's position in
        // `input.events` *before* `consume_key` below removed it, then
        // stripped every `is_text_field_edit_event` match at or after that
        // now-stale index. The reviewer found this fragile: `consume_key`
        // uses `Modifiers::matches_logically`, which ignores Shift/Alt, so
        // an Esc or a Shift+Enter positioned earlier in the same batch could
        // also match and be removed by one of the two `consume_key` calls
        // below - shifting every index after it by one in a way the
        // recorded position never accounted for, silently stripping the
        // wrong event (or none at all).
        //
        // Reworked to need no index at all: a single `retain` pass, run
        // *before* either `consume_key` call so nothing has shifted yet,
        // walks `input.events` in order with a `seen_enter` flag. The flag
        // is set the first time this loop reaches the exact Enter press
        // `defer_enter_frames` above reacted to - that event is always kept
        // (it still needs to be there for `consume_key` to remove, just
        // below); every `is_text_field_edit_event` match from then on is
        // dropped. Nothing before the flag is touched, so an Esc earlier in
        // the batch is left exactly where it was, whatever `consume_key`
        // itself goes on to do with it. Scoped to the same `is_text_field_
        // edit_event` events the deferral check above reacts to - not every
        // event after Enter, so e.g. a Space that presses an already-focused
        // button in the same batch (see this block's sibling `defer_enter_
        // frames` above) still applies this same frame, exactly as before
        // this fix.
        //
        // MINOR (T112 second follow-up round): the `seen_enter` match below
        // now uses the same `modifiers.matches_logically(egui::Modifiers::
        // NONE)` check as `defer_enter_frames`'s own Enter arm above, rather
        // than `!modifiers.any()`. Both used to disagree with `consume_key`
        // below, which resolves "is this event the Enter?" via `Modifiers::
        // matches_logically` (Shift/Alt-insensitive) - so a Shift+Enter or
        // Alt+Enter was never recognized as the deferred Enter by either
        // check here, even though `consume_key` was about to treat it as
        // exactly that. A batch like `[Text("r"), Shift+Enter, Text("x")]`
        // would then defer correctly (the `r` is a text edit) but never set
        // `seen_enter`, so the trailing `x` was never stripped and leaked
        // into the field alongside the deferred `r`. All three checks -
        // this one, `defer_enter_frames`'s, and `consume_key`'s own - must
        // agree on which single event in the batch is "the" Enter.
        if defer_enter_frames.is_some() {
            ctx.input_mut(|input| {
                let mut seen_enter = false;
                input.events.retain(|event| {
                    let is_the_deferred_enter = !seen_enter
                        && matches!(
                            event,
                            egui::Event::Key {
                                key: egui::Key::Enter,
                                pressed: true,
                                modifiers,
                                ..
                            } if modifiers.matches_logically(egui::Modifiers::NONE)
                        );
                    if is_the_deferred_enter {
                        seen_enter = true;
                    }
                    is_the_deferred_enter || !(seen_enter && is_text_field_edit_event(event))
                });
            });
        }

        let (enter, esc) = ctx.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            )
        });
        if enter {
            if let Some(frames) = defer_enter_frames {
                // Finding 21/T112: do not resolve this Enter against
                // `focused_button` now - the move that was seen earlier in
                // this very batch has not been applied yet (above), so the
                // answer would still be the button focused *before* it.
                // Finding 9/T112: for the same reason, do not let
                // `resolve_dialog_enter` call `confirm_dialog` now either,
                // when what's stale is a text field rather than focus -
                // either way, resolving now would act on this frame's
                // pre-`dialogs::show` state. Consumed (so egui's own "fake
                // primary click" on whatever currently has focus never also
                // fires), deferred for `frames` more calls instead, and a
                // repaint is requested so that frame isn't held up waiting
                // on more input (the bug needs this, since the two keys
                // already arrived together with nothing further to prompt a
                // frame). Every text-field edit that followed the Enter in
                // this same batch was already dropped above, before this
                // Enter was even consumed, so this deferred frame's
                // `TextEdit` only ever applies what was typed *before* the
                // Enter. Other events after it (a Space on an
                // already-focused button, say) are left alone and still
                // apply this same frame, exactly as before this fix.
                state.pending_dialog_enter = frames;
                ctx.request_repaint();
            } else {
                resolve_dialog_enter(ctx, state);
            }
        } else if esc {
            state.cancel_dialog();
        }
    }
}

/// MINOR (T112 review round, broadened in the T112 follow-up round): whether
/// `event` edits a text field the way `egui::TextEdit` itself would react to
/// it - a typed character, a paste, a cut, an IME commit, a Backspace/Delete
/// key press, or one of the Emacs-style editing/undo shortcuts egui's own
/// `TextEdit` also mutates the field on (egui 0.36.2, `widgets/text_edit/
/// builder.rs`'s `check_for_mutating_key_press` for Ctrl+H/K/U/W, and the
/// undo/redo arms just above it in `TextEditOutput::mutate_text` for
/// Ctrl+Z/Ctrl+Y). Shared by `handle_keyboard`'s `defer_enter_frames` scan
/// (deciding whether a same-batch Enter must wait) and its pre-consume
/// stripping (deciding which events at/after that Enter must not reach this
/// frame's `TextEdit`) - deliberately narrower than "any key press", so a
/// key that does something else entirely (Space pressing a focused button,
/// say) is never mistaken for a text edit by either call site.
///
/// T112 follow-up round (reviewer MINOR 1, confirmed live by both the code
/// reviewer and the ux-reviewer: `[Ctrl+H, Enter]` after typing "newdirX" in
/// the MkDir dialog used to still create "newdirX", the Ctrl+H's deletion
/// dropped the same way an unhandled Backspace would be): Ctrl+H/K/U/W use
/// the raw `modifiers.ctrl` field, matching `check_for_mutating_key_press`'s
/// own check exactly (not `matches_logically`, which would also accept
/// `mac_cmd` on macOS - a platform mismatch not worth chasing here); Ctrl+Z/
/// Ctrl+Y use `modifiers.command` (egui's own cross-platform ctrl-or-cmd
/// field) rather than replicating egui's own `matches_logically`-based
/// distinction between undo (`Ctrl+Z`) and redo (`Ctrl+Y`/`Ctrl+Shift+Z`) -
/// both ends of that distinction mutate the field, so it does not matter
/// which one this function reports.
fn is_text_field_edit_event(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_)
    ) || matches!(
        event,
        egui::Event::Key {
            key: egui::Key::Backspace | egui::Key::Delete,
            pressed: true,
            ..
        }
    ) || matches!(
        event,
        egui::Event::Key {
            key: egui::Key::H | egui::Key::K | egui::Key::U | egui::Key::W,
            pressed: true,
            modifiers,
            ..
        } if modifiers.ctrl
    ) || matches!(
        event,
        egui::Event::Key {
            key: egui::Key::Z | egui::Key::Y,
            pressed: true,
            modifiers,
            ..
        } if modifiers.command
    )
}

/// F32.4/5.18 "Keyboard" step 3: while a dialog button has keyboard focus,
/// Enter does what a click on it does - looked up via `dialogs::
/// focused_button`, against the buttons the dialog itself registered the
/// previous frame. Only while nothing registered there is focused (a text
/// field, the checkbox, or nothing at all) does the old rule still apply
/// unchanged: 5.4 "Keyboard (F10-F12)" step 2/"Close handling" step 4
/// (F17.5), `Dialog::ConfirmExit { in_progress: true, .. }` is the one
/// dialog whose default button is No, not Yes. Shared by `handle_keyboard`'s
/// dialog-open branch between the ordinary, immediate case and the Finding
/// 21/T112 deferred case (a pending Enter from an earlier frame, resolved at
/// the top of this one), so the two can never drift apart.
fn resolve_dialog_enter(ctx: &egui::Context, state: &mut AppState) {
    if let Some(button) = dialogs::focused_button(ctx, dialogs::main_dialog_scope()) {
        match button.outcome() {
            dialogs::DialogOutcome::Confirm => state.confirm_dialog(),
            dialogs::DialogOutcome::Cancel => state.cancel_dialog(),
        }
    } else if matches!(
        state.dialog,
        Some(Dialog::ConfirmExit {
            in_progress: true,
            ..
        })
    ) {
        state.cancel_dialog();
    } else {
        state.confirm_dialog();
    }
}

/// 4th T109 fix round (F32, reviewer MAJOR): the `egui::Context` half of
/// `AppState::replace_dialog`'s chokepoint (see its own doc comment) -
/// clears the stale `dialogs::DialogButtons` entry `ctx.data` holds for
/// `dialogs::main_dialog_scope()` whenever `state.dialog` is `Some` *now*
/// and differs from `before` (a snapshot of `state.dialog` taken right
/// before a call that can replace it from *outside* `handle_keyboard`,
/// within this same frame) - a same-frame swap of one dialog for a
/// different one (`Some -> Some(different)`), or a fresh open that follows
/// a dialog which closed through some *other*, untracked path (`None ->
/// Some`, 5th T109 fix round below) - but not a plain close (`Some ->
/// None`) or "unchanged" (F17.8's "already open" case).
///
/// Without this, `dialogs::focused_button`, read by `handle_keyboard` later
/// in this very same frame (which runs before the newly swapped-in/opened
/// dialog is ever drawn, so nothing has re-registered its own buttons yet,
/// and before egui's own focus tracking has had a chance to notice the
/// previously-focused widget wasn't rebuilt - that only happens once this
/// frame's own `Ui` is actually built), could still answer with a button
/// that belonged to a dialog that is no longer the one open now: for
/// example a close request swapping a `ConfirmDelete` (Yes focused by
/// default) for `Dialog::ConfirmExit { in_progress: true, .. }` (No is the
/// right default, F17.5) in the same frame as an Enter - reading the stale
/// list would still answer `Yes`, approving the exit outright with a job
/// running, bypassing F17.2/F17.5 entirely.
///
/// `AppState::on_close_requested` is the only call reachable this way
/// today: it runs here, in `CommanderApp::frame`, *before* `handle_keyboard`
/// ever runs this same frame. A swap made from *inside* `handle_keyboard`
/// instead (`confirm_dialog`'s own `Dialog::MkDir` refresh-error-to-
/// `Dialog::Error` swap, or `cancel_dialog`'s/`confirm_dialog`'s own
/// `open_next_pending_error` swap) needs no such clearing: the newly
/// swapped-in dialog's own buttons are registered when it draws, later in
/// the very same frame, before `focused_button` is ever read again (next
/// frame, by which time they are already correct) - `AppState::
/// pending_dialog_enter` being cleared by `replace_dialog` is the only part
/// of the fix those sites actually need.
///
/// 5th T109 fix round (reviewer MAJOR 1): `before.is_some() &&` used to
/// guard this too, on the theory that `before` is `None` only for an
/// ordinary fresh open with nothing stale left behind. That missed a real
/// case: a dialog can close through a path that never goes through this
/// same close-request snapshot at all - e.g. a Space press on its own
/// already-focused button, resolved inside that dialog's own draw call,
/// later in the frame it happened on - leaving `state.dialog` at `None`
/// (so `before.is_some()` is false, this frame) while its `DialogButtons`
/// entry from that same draw is still sitting in `ctx.data`, never cleared.
/// On the very next frame that opens a *fresh* dialog (`before` is `None`
/// again, now accurately), that stale entry is still there to be
/// misread - exactly the scenario the new `close_confirmation_tests`
/// regression test below reproduces. Dropping the `before.is_some()` guard
/// means every frame that opens a dialog it hadn't already recorded as
/// open discards whatever `ctx.data` still holds first, regardless of why
/// `before` reads `None`.
fn discard_stale_dialog_buttons_on_swap(
    ctx: &egui::Context,
    state: &AppState,
    before: &Option<Dialog>,
) {
    if state.dialog.is_some() && *before != state.dialog {
        ctx.data_mut(|d| d.remove::<dialogs::DialogButtons>(dialogs::main_dialog_scope()));
    }
}

/// 5.17 "Frame order" step 2 (F30.3/F30.7): if `state.command_line_focus_
/// request` is set, focuses the command-line field and moves its text
/// cursor to the end of its current text (`command_line::focus_and_move_
/// cursor_to_end`), then clears the flag - a no-op otherwise. `CommanderApp
/// ::frame` calls this twice: once right after `handle_keyboard` (so a
/// command dispatched there - `HistoryMenu` opening the popup, most
/// commonly - already takes effect this same frame, before `bar_visible`
/// and the field itself are built further down), and once more inside the
/// history-popup's own handling, since `AppState::choose_history` can set
/// the flag again partway through this same frame, after the first call
/// already ran and so never saw it.
fn apply_command_line_focus_request(ctx: &egui::Context, state: &mut AppState) {
    if state.command_line_focus_request {
        command_line::focus_and_move_cursor_to_end(ctx, &state.command_line);
        state.command_line_focus_request = false;
    }
}

/// `handle_keyboard`'s step 4 (DESIGN.md 5.4 "Keyboard (F10-F12)"): no
/// dialog is open and the command line does not have focus - the pre-F12
/// (5.2 "Keyboard (F6-F8)") keyboard handling, unchanged, plus one more
/// event case after the existing ones (F12.2): a frame's first `Event::Text`
/// with no search open, nothing armed, and at least one non-whitespace
/// character starts the command line - appended to `state.command_line`,
/// consumed, and (once the whole event list has been walked) given the
/// field's focus with its text cursor at the end. Once that has happened,
/// every event still left in the list (this frame's remaining Key/Text
/// events, including whatever character the user kept typing) is left
/// alone, for the `TextEdit` to pick up once it is actually built later this
/// same frame (`command_line_started` is what makes the `retain` closure
/// stop touching anything further, "stop walking the events" per the design
/// note). A text event that is only spaces (Space's own text) never matches
/// this new case, so Space still marks (F1.12) instead of starting the
/// command line.
fn handle_panel_keyboard(ctx: &egui::Context, state: &mut AppState) {
    // F7.4/section 5.2 "Keyboard (F6-F8)" step 1: releasing Shift always
    // ends whatever sweep is in progress, even on a frame that dispatches
    // no command at all (e.g. Shift alone is released with no key pressed
    // alongside it that frame).
    let shift_held = ctx.input(|input| input.modifiers.shift);
    if !shift_held {
        state.end_shift_sweep();
    }

    // The Alt+letter/digit key currently "armed" (F8.1), local to this one
    // call: a key press with Alt held and Ctrl not held while the search is
    // closed sets this instead of dispatching anything yet; an `Event::Text`
    // later in the same frame's event list (the ordinary case) clears it
    // again once it has supplied the actual typed character. Nothing
    // carries this across frames - if no text event ever arrives for an
    // armed key, the post-loop fallback below runs once, on this same call.
    let mut armed: Option<egui::Key> = None;
    // F12.2: set once this frame's first qualifying `Event::Text` has been
    // appended to `state.command_line` - from then on the `retain` closure
    // leaves every remaining event untouched ("stop walking the events"),
    // so the rest of this frame's typing reaches the field instead of
    // `map_key`/quick search.
    let mut command_line_started = false;
    // 5.17 "Keyboard (F30)" step 7/Finding 18 (T104): set by `history_menu_
    // event` (see its own doc comment for why it's an out-param rather than
    // an immediate `ctx.memory_mut` call from inside this closure) and
    // applied once, after `ctx.input_mut` returns below.
    let mut history_surrender_focus = false;

    ctx.input_mut(|input| {
        input.events.retain(|event| {
            if command_line_started {
                return true;
            }
            // T61 (5.8 "Keyboard (F20-F22)" step 5): a drive menu opened by
            // an earlier event in this same batch takes the rest of it, as
            // step 3 does for a whole frame.
            if state.drive_menu.is_some() {
                return drive_menu_event(event, state);
            }
            // 5.10 "Keyboard (F24)" step 8 (T78): the bookmark popup's own
            // version of the rule just above - opened mid-batch, it takes
            // the rest of the batch too.
            if state.bookmark_menu.is_some() {
                return bookmark_menu_event(event, state);
            }
            // 5.17 "Keyboard (F30)" step 7 (T102): the history popup's own
            // version of the two rules just above - `Command::HistoryMenu`
            // (dispatched by the plain `map_key` arm below, Ctrl is held so
            // it is never armed) may open the popup partway through this
            // same batch, and then the rest of it goes through
            // `history_menu_event` instead, which (unlike the two calls
            // above) leaves typed text in the queue for the field (F30.5) -
            // it already has focus by the time it is built, via the focus
            // request `CommanderApp::frame` applies right after this call
            // returns.
            if state.history_menu.is_some() {
                return history_menu_event(event, state, &mut history_surrender_focus);
            }
            match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let key = *key;
                    let modifiers = *modifiers;
                    if state.search.is_some() {
                        if let Some(cmd) = keys::map_search_key(key, modifiers) {
                            state.dispatch(cmd);
                            false
                        } else if key == egui::Key::Space {
                            // F8.2: Space is swallowed here so it never
                            // falls through to `map_key`'s `ToggleMark` -
                            // its own `Event::Text(" ")` (handled below)
                            // does the actual typing.
                            false
                        } else if let Some(cmd) = keys::map_key(key, modifiers) {
                            state.dispatch(cmd);
                            false
                        } else {
                            true
                        }
                    } else if let Some(cmd) =
                        keys::map_key(key, modifiers).filter(|_| modifiers.alt)
                    {
                        // T61 (5.8 "Keyboard (F20-F22)" step 5, Q71): an
                        // Alt-held key that `map_key` maps (only Alt+F1/
                        // Alt+F2 do, F20.1) is dispatched before the arming
                        // test below, which would otherwise swallow it.
                        state.dispatch(cmd);
                        false
                    } else if modifiers.alt && !modifiers.ctrl && key != egui::Key::Space {
                        // Alt+Space is deliberately excluded from arming a
                        // quick search: Windows treats it as the window's
                        // system-menu shortcut regardless of what this app
                        // consumes at the egui level (the same
                        // can't-be-overridden-without-unsafe-Win32-hooking
                        // situation as Alt+F4). Arming it anyway would
                        // make the app ALSO open a quick search with a
                        // literal space as the query - which can never
                        // match a real file name - stacking a confusing
                        // "(no match)" search line on top of the native
                        // system menu. Leaving the event (and its Event::
                        // Text(" "), via the guard below) unconsumed lets
                        // Windows/winit handle Alt+Space purely natively.
                        armed = Some(key);
                        false
                    } else if let Some(cmd) = keys::map_key(key, modifiers) {
                        state.dispatch(cmd);
                        false
                    } else {
                        true
                    }
                }
                egui::Event::Text(text) if state.search.is_some() || armed.is_some() => {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        state.dispatch(Command::QuickSearchType(c));
                    }
                    armed = None;
                    false
                }
                // F12.2: the search is closed and nothing is armed here
                // (both cases are already caught by the arm above), so this
                // is exactly "no modal dialog and no quick search is open"
                // (checked by the caller) with a plain, unmodified text
                // event left over - Ctrl/Alt-held key presses never produce
                // an `Event::Text` egui hands to app code the same way (the
                // F11 Ctrl keys are read off `Event::Key` above/in
                // `map_key`, not this event), so this is reached only by
                // ordinary typing. `state.dialog.is_none()` is checked again
                // here (not just by `handle_keyboard`'s caller, before this
                // function even started) because a dialog can open *mid-
                // frame*: an earlier `Event::Key` in this same batch (e.g.
                // F7) may have just dispatched a command that opened one
                // (via the `map_key` arm above), and F12.10 says the command
                // line "cannot be used while a modal dialog is open" -
                // without this check a character typed right after such a
                // key, in the same input batch, would still get appended to
                // `state.command_line` and steal focus for the field even
                // though a dialog is now open.
                egui::Event::Text(text)
                    if state.dialog.is_none() && text.chars().any(|c| !c.is_whitespace()) =>
                {
                    state.command_line.push_str(text);
                    command_line_started = true;
                    false
                }
                _ => true,
            }
        });
    });

    // T61/T78/T102 (5.8 "Keyboard (F20-F22)" step 5, 5.10 "Keyboard (F24)"
    // step 8, 5.17 "Keyboard (F30)" step 7): a key armed earlier in this
    // batch is dropped when any of the three popups opened after it (each
    // takes every key), instead of starting a quick search on the way out.
    if let Some(key) = armed.filter(|_| {
        state.drive_menu.is_none() && state.bookmark_menu.is_none() && state.history_menu.is_none()
    }) {
        if let Some(c) = keys::alt_fallback_char(key) {
            state.dispatch(Command::QuickSearchType(c));
        }
    }
    if command_line_started {
        command_line::focus_and_move_cursor_to_end(ctx, &state.command_line);
    }
    if history_surrender_focus {
        ctx.memory_mut(|m| m.surrender_focus(command_line::command_line_id()));
    }
}

/// `handle_keyboard`'s drive-menu step (DESIGN.md 5.8 "Keyboard (F20-F22)"
/// step 3, T61): no dialog is open and a drive menu is open. The Shift sweep
/// ends, then every event of the frame goes through [`drive_menu_event`]:
/// each key press may dispatch a menu command, and every `Key` and `Text`
/// event is consumed whether or not it mapped, so nothing reaches the panels,
/// the quick search or the command line (F20.3). Egui focus is not touched,
/// so a focused command line keeps its focus and text (F20.1).
fn handle_drive_menu_keyboard(ctx: &egui::Context, state: &mut AppState) {
    state.end_shift_sweep();
    ctx.input_mut(|input| input.events.retain(|event| drive_menu_event(event, state)));
}

/// `handle_keyboard`'s bookmark-popup step (DESIGN.md 5.10 "Keyboard (F24)"
/// step 4, T78): no dialog is open and the bookmark popup is open. The same
/// shape as [`handle_drive_menu_keyboard`] just above, through
/// [`bookmark_menu_event`] in place of [`drive_menu_event`] - each key press
/// may dispatch a popup command, and every `Key`/`Text`/`Paste`/`Cut`/`Copy`/
/// `Ime` event is consumed, so nothing reaches the panels, the quick search
/// or the command line (F24.3). Egui focus is not touched, so a focused
/// command line keeps its focus and text (F24.1).
fn handle_bookmark_menu_keyboard(ctx: &egui::Context, state: &mut AppState) {
    state.end_shift_sweep();
    ctx.input_mut(|input| {
        input
            .events
            .retain(|event| bookmark_menu_event(event, state))
    });
}

/// Shared by [`drive_menu_event`] and [`bookmark_menu_event`] (5.10
/// "Keyboard (F24)" step 4: "The programmer may share one helper between the
/// two popups."): one event while a popup that takes every key is open
/// (F20.3/F24.3). Returns whether the event stays in the queue. A key press
/// that `map` maps is dispatched; every other `Key` event (releases
/// included), every `Text` event, and the clipboard and IME events
/// egui-winit derives from Ctrl+V/Shift+Insert, Ctrl+X and Ctrl+C (`Paste`,
/// `Cut`, `Copy`) and from IME input (`Ime`) are consumed, so none of them
/// reaches the focused command-line field. Any other event (pointer movement
/// and so on) is left alone.
fn popup_key_event(
    event: &egui::Event,
    state: &mut AppState,
    map: impl Fn(egui::Key, egui::Modifiers) -> Option<Command>,
) -> bool {
    match event {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            if let Some(cmd) = map(*key, *modifiers) {
                state.dispatch(cmd);
            }
            false
        }
        egui::Event::Key { .. }
        | egui::Event::Text(_)
        | egui::Event::Paste(_)
        | egui::Event::Cut
        | egui::Event::Copy
        | egui::Event::Ime(_) => false,
        _ => true,
    }
}

/// One event while a drive menu is open (F20.3, 5.8 "Keyboard (F20-F22)"
/// step 3): [`popup_key_event`] with `keys::map_drive_menu_key`.
fn drive_menu_event(event: &egui::Event, state: &mut AppState) -> bool {
    popup_key_event(event, state, keys::map_drive_menu_key)
}

/// One event while the bookmark popup is open (F24.3, 5.10 "Keyboard (F24)"
/// step 4): [`popup_key_event`] with `keys::map_bookmark_menu_key`.
fn bookmark_menu_event(event: &egui::Event, state: &mut AppState) -> bool {
    popup_key_event(event, state, keys::map_bookmark_menu_key)
}

/// One event while the history popup is open (F30.6, 5.17 "Keyboard (F30)"
/// step 6/7, T102) - unlike [`popup_key_event`] (shared by the drive menu
/// and the bookmark popup, which each take *every* key and every typed
/// character), the history popup leaves the field working as an ordinary
/// text field (F30.5), so this has three outcomes instead of two:
/// - a key press [`keys::map_history_menu_key`] maps (Up/Down/Ctrl+Up/
///   Ctrl+Down/Enter/Esc) dispatches that command and is consumed;
/// - otherwise, a key press [`keys::map_command_line_key`] would map (Tab,
///   the F11 Ctrl keys, Ctrl+Comma, Ctrl+D, Ctrl+F3-Ctrl+F6, Alt+F1/Alt+F2)
///   is consumed too, but does nothing (F30.6: no panel switch, no
///   navigation, no Settings, no bookmark popup, no sorting and no drive
///   menu while the popup is open);
/// - every other event (every other key press, every key release, `Text`,
///   `Paste`, `Cut`, `Copy`, `Ime`, and pointer events) is left in the queue,
///   for the field's own `TextEdit` to handle once it is built later this
///   same frame (F30.5's typing/editing).
///
/// **Finding 18/T104 (ux-review follow-up logged after T101, deliberate
/// deviation from 5.17's literal "Esc closes the popup, the field keeps its
/// text and focus"):** when the chosen command is `HistoryClose` (Esc) *and*
/// the field is already empty, this also sets `*surrender_focus`, so the
/// caller surrenders the field's focus too, the same thing F12.4's ordinary
/// "Esc on an empty field" does - merging the two into one keystroke instead
/// of leaving F30.6's exact behaviour (close the popup, keep focus) in place
/// for that case too. Rationale: with nothing left in the field for the user
/// to act on, F30.6's own behaviour would otherwise mean a *second*,
/// otherwise-pointless Esc is needed to get back to the panels - annoying on
/// its own, and actively confusing after an accidental Ctrl+Up (e.g. a
/// laptop keyboard's missing Fn key turning an intended Ctrl+PageUp into a
/// Ctrl+Up that opens this popup instead) - the user's first instinct, one
/// Esc, should fully undo that accident. A *non-empty* field keeps F30.6's
/// exact behaviour (close the popup only): there is real text here the user
/// may still want to edit or submit, so this Esc stays scoped to the popup,
/// same as every other `History*` command.
///
/// `surrender_focus` is an out-param, not an immediate `ctx.memory_mut` call
/// here, deliberately: this function (like [`drive_menu_event`]/
/// [`bookmark_menu_event`]) is always called from inside the very
/// `ctx.input_mut` closure whose events it is filtering, and `egui::Context`
/// guards its whole `ContextImpl` (input *and* memory alike) behind one lock
/// (`Context::write`) - a nested `ctx.memory_mut` call from in here would
/// try to re-acquire that same lock and deadlock. The caller applies
/// `*surrender_focus` afterwards, the same way `handle_command_line_
/// keyboard`'s own `surrender_focus` local (for Enter/Esc) already does.
fn history_menu_event(
    event: &egui::Event,
    state: &mut AppState,
    surrender_focus: &mut bool,
) -> bool {
    if let egui::Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
    {
        let key = *key;
        let modifiers = *modifiers;
        if let Some(cmd) = keys::map_history_menu_key(key, modifiers) {
            if cmd == Command::HistoryClose && state.command_line.is_empty() {
                *surrender_focus = true;
                // MINOR 6 (code review of T102): an earlier event in this
                // very same batch (a `HistoryMenu`-dispatching Ctrl+Up, most
                // commonly, from either caller - `handle_panel_keyboard` or
                // `handle_command_line_keyboard`) may have already set this
                // flag. Left set, `apply_command_line_focus_request` (called
                // right after `handle_keyboard` returns, before the field is
                // built) would re-focus the field this very frame, undoing
                // the surrender just above and leaving the field re-focused
                // and empty instead of Finding 18's fully-recovered panels.
                state.command_line_focus_request = false;
            }
            state.dispatch(cmd);
            return false;
        }
        if keys::map_command_line_key(key, modifiers).is_some() {
            return false;
        }
    }
    true
}

/// Applies one panel's drive-menu outcome (T61, F20.4/F20.5): a clicked entry
/// chooses that drive (which also closes the menu), otherwise a click outside
/// the menu closes it. Both are no-ops when no menu is open.
fn apply_drive_menu_outcome(state: &mut AppState, choice: Option<usize>, dismissed: bool) {
    if let Some(index) = choice {
        state.choose_drive(index);
    } else if dismissed {
        state.close_drive_menu();
    }
}

/// Applies one panel's bookmark-popup outcome (T78, F24.4/F24.8): a clicked
/// row goes to that bookmark (which also closes the popup, F24.4), otherwise
/// a click outside the popup closes it (F24.8). Both are no-ops when no
/// popup is open.
fn apply_bookmark_menu_outcome(state: &mut AppState, choice: Option<usize>, dismissed: bool) {
    if let Some(index) = choice {
        state.jump_to_bookmark(index);
    } else if dismissed {
        state.close_bookmark_menu();
    }
}

/// `handle_keyboard`'s step 3 (DESIGN.md 5.4 "Keyboard (F10-F12)"): no
/// dialog is open and the command line already has focus. Keys go to the
/// field and never to the panels (F12.3), with four exceptions handled here
/// instead: Tab (F1.9) and the F11 Ctrl-only navigation keys/Ctrl+, (F6.1)
/// keep their ordinary panel meaning (`keys::map_command_line_key`,
/// dispatched the same way `handle_panel_keyboard` dispatches every other
/// command) without taking the field's focus or touching its text; Enter
/// (F12.5) runs the command line and surrenders focus; Esc (F12.4) clears it
/// and surrenders focus. Every other event (typing, Backspace, Delete, the
/// arrows, Home/End, Space, Insert, the F-keys, and every other Ctrl
/// combination such as Ctrl+A/Ctrl+C/Ctrl+V) is left in the input queue for
/// the `TextEdit` to handle itself once it is built later this same frame.
fn handle_command_line_keyboard(ctx: &egui::Context, state: &mut AppState) {
    // F11.3/F12.3: every key this function handles is an ordinary command
    // (or acts like one) as far as a Shift sweep is concerned, so this ends
    // one unconditionally - unlike `handle_panel_keyboard`'s own step 1,
    // this doesn't wait for Shift to actually be released, since none of
    // Tab/Ctrl+PageUp/Ctrl+PageDown/Ctrl+\/Ctrl+,/Enter/Esc are `Select*`
    // commands.
    state.end_shift_sweep();

    let mut surrender_focus = false;
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            // T61 (5.8 "Keyboard (F20-F22)" step 4): Alt+F1/Alt+F2 may have
            // opened a drive menu earlier in this same batch, and then the
            // rest of the batch is the menu's, as in `handle_panel_keyboard`.
            if state.drive_menu.is_some() {
                return drive_menu_event(event, state);
            }
            // 5.10 "Keyboard (F24)" step 8 (T78): Ctrl+D may have opened the
            // bookmark popup earlier in this same batch (`map_command_line_
            // key` maps it too, F24.1), and then the rest of the batch is the
            // popup's, the same way as just above.
            if state.bookmark_menu.is_some() {
                return bookmark_menu_event(event, state);
            }
            // 5.17 "Keyboard (F30)" step 6 (T102): the history popup's own
            // version of the two rules just above - it is either already
            // open when this function starts (the outer `handle_keyboard`
            // dispatch, below, now also routes here while it is), or
            // `map_command_line_key`'s own Ctrl+Up/Ctrl+Down (dispatched by
            // the match below) may have just opened it partway through this
            // same batch - either way, the rest of the batch (or, in the
            // first case, all of it) goes through `history_menu_event`
            // instead.
            if state.history_menu.is_some() {
                return history_menu_event(event, state, &mut surrender_focus);
            }
            match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let key = *key;
                    let modifiers = *modifiers;
                    if let Some(cmd) = keys::map_command_line_key(key, modifiers) {
                        state.dispatch(cmd);
                        false
                    } else if modifiers.matches_exact(egui::Modifiers::NONE)
                        && key == egui::Key::Enter
                    {
                        state.run_command_line();
                        surrender_focus = true;
                        false
                    } else if modifiers.matches_exact(egui::Modifiers::NONE)
                        && key == egui::Key::Escape
                    {
                        state.command_line.clear();
                        surrender_focus = true;
                        false
                    } else {
                        // F12.3: every other key (typing, Backspace, Delete, the
                        // arrows, Home/End, Space, Insert, the F-keys, and every
                        // other Ctrl combination) is left for the `TextEdit`.
                        true
                    }
                }
                _ => true,
            }
        });
    });

    if surrender_focus {
        ctx.memory_mut(|m| m.surrender_focus(command_line::command_line_id()));
    }
}

/// `handle_keyboard`'s new step before step 4 (DESIGN.md 5.9 "Path field",
/// F23.2): a path edit's own field already has keyboard focus. Enter
/// confirms it the same way `cd <text>` would (`AppState::confirm_path_edit`),
/// Esc cancels it with no navigation, and Tab cancels it and then dispatches
/// `Command::SwitchPanel` - the same "Tab still switches panels, even from
/// inside a text field" exception `map_command_line_key` gives the command
/// line. Every other key and text event (typing, Backspace, Delete, the
/// arrows, Alt+F1/Alt+F2, every other Ctrl combination, ...) is left alone
/// in the input queue, for the `TextEdit` to pick up once it is built later
/// this same frame - unlike the command line, nothing else is mapped here,
/// per 5.9's "every other key and text event stays with the field and
/// reaches nothing else".
fn handle_path_edit_keyboard(ctx: &egui::Context, state: &mut AppState) {
    // F7.4/F11.3-style: every key this function handles on its own (Enter/
    // Esc/Tab) acts like an ordinary command as far as a Shift sweep is
    // concerned, so this ends one unconditionally, the same as
    // `handle_command_line_keyboard`'s own first step.
    state.end_shift_sweep();

    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if !modifiers.matches_exact(egui::Modifiers::NONE) {
                return true;
            }
            match key {
                egui::Key::Enter => {
                    state.confirm_path_edit();
                    false
                }
                egui::Key::Escape => {
                    state.cancel_path_edit();
                    false
                }
                egui::Key::Tab => {
                    state.cancel_path_edit();
                    state.dispatch(Command::SwitchPanel);
                    false
                }
                _ => true,
            }
        });
    });
}

/// F6.4 fix-up (post-T23 review, finding 2): closes every currently-open
/// egui popup (`egui::Popup::close_all`) the instant a dialog transitions
/// from `None` to `Some` (`just_opened`, computed by `CommanderApp::ui`
/// exactly the way it already is for `dialogs::show`'s own `just_opened`
/// parameter), *before* `dialogs::show` builds that dialog's widgets this
/// frame.
///
/// `egui::Popup::is_any_open` counts *every* open popup in the whole app -
/// so a panel's own popup left open from before the dialog opened (e.g. T8's
/// drive-selector combo box: `panel_view` keeps rendering it regardless of
/// `state.dialog`) would otherwise linger open behind the modal and get
/// mistaken for one of the dialog's own popups, silently swallowing the
/// first Enter/Esc meant for the dialog instead of confirming/cancelling it.
/// Before T34 this mattered for `handle_keyboard`'s Settings-only popup
/// exception (F6.4); none of the dialogs left in `Dialog` open a popup of
/// their own today, but this stays as a general guard for any that might.
///
/// This only ever fires on the single frame a dialog opens - `just_opened`
/// is `false` on every later frame the same dialog stays open - so it can
/// never close a popup that legitimately belongs to the dialog itself:
/// nothing inside the dialog has had a chance to open a popup of its own yet
/// at this point in the frame, since `dialogs::show` hasn't run yet.
fn close_stray_popups_on_dialog_open(ctx: &egui::Context, just_opened: bool) {
    if just_opened {
        egui::Popup::close_all(ctx);
    }
}

/// A fixed `Palette` (built from the `LIGHT` built-in) for tests below that
/// drive `dialogs::show`/`mkdir_with_focus_snapshot` through a real
/// `egui::Context` but aren't themselves about theming (T29) - the same role
/// `MatchMode::Prefix` plays for `panel_view::show`'s own tests.
#[cfg(test)]
fn test_palette() -> palette::Palette {
    palette::Palette::from(&crate::theme::LIGHT)
}

#[cfg(test)]
mod close_stray_popups_on_dialog_open_tests {
    use super::*;

    /// The direct unit test for [`close_stray_popups_on_dialog_open`]:
    /// `just_opened: true` closes an already-open popup, regardless of what
    /// opened it (`egui::Popup::open_id` here, a panel's drive combo box in
    /// the real app).
    #[test]
    fn just_opened_closes_every_open_popup() {
        let ctx = egui::Context::default();
        egui::Popup::open_id(&ctx, egui::Id::new("some_popup"));
        assert!(egui::Popup::is_any_open(&ctx), "sanity: popup opened");

        close_stray_popups_on_dialog_open(&ctx, true);

        assert!(!egui::Popup::is_any_open(&ctx));
    }

    /// This must only fire on the exact frame a dialog opens, not on every
    /// frame while it stays open - otherwise it would also close a popup
    /// that's legitimately part of the dialog itself (e.g. T30's theme
    /// combo/colour picker) on every later frame, not just leftover panel
    /// popups on the opening frame.
    #[test]
    fn not_just_opened_leaves_open_popups_alone() {
        let ctx = egui::Context::default();
        egui::Popup::open_id(&ctx, egui::Id::new("some_popup"));

        close_stray_popups_on_dialog_open(&ctx, false);

        assert!(
            egui::Popup::is_any_open(&ctx),
            "a popup open on a frame the dialog didn't just open must be left alone"
        );
    }
}

/// Regression test for bugs 1/2 of the post-T20 bug-fix round: reproduces,
/// with a real (headless) `egui::Context`, the exact mechanism described in
/// `CommanderApp::style_initialized`'s doc comment - a click landing on a
/// selectable `egui::Label`'s own text competes with, and can steal, a
/// click meant for the `Sense::CLICK` region it's inside of (a stand-in for
/// `ui/panel_view.rs`'s table row, which is built the same way: a
/// `Sense::CLICK` region containing `Label`s) - confirming both that this
/// is the real cause of "clicking row text doesn't register as a row
/// click", and that disabling `selectable_labels` (this round's fix) makes
/// the click land on the row again. Widget interaction is hit-tested using
/// the *previous* pass's rects (see `egui::Context::read_response`'s own
/// doc comment), so this drives two passes: one to lay out the row/label
/// and learn their rects, and a second that delivers a synthetic
/// press-and-release at the label's text and checks whether the row (not
/// the label) reports the click.
#[cfg(test)]
mod row_click_through_label_tests {
    use super::*;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    /// Builds a `Sense::CLICK` region (standing in for a table row) with a
    /// text label inside it (standing in for a cell's `cell_label`), the
    /// same nesting `ui/panel_view.rs::show`'s rows use. Returns the row's
    /// own response plus the label's rect, so the caller can click
    /// precisely on the label's text on the next pass.
    fn build_row(ui: &mut egui::Ui) -> (egui::Response, egui::Rect) {
        let mut label_rect = egui::Rect::NOTHING;
        let row = ui
            .scope_builder(egui::UiBuilder::new().sense(egui::Sense::CLICK), |ui| {
                label_rect = ui.label("hello world").rect;
            })
            .response;
        (row, label_rect)
    }

    /// Runs the two-pass click described in the module doc comment and
    /// returns whether the *row* (the outer `Sense::CLICK` scope) reported
    /// `clicked()` for a press-and-release landing on the label's text,
    /// with `selectable` controlling `style.interaction.selectable_labels`
    /// for both passes.
    fn row_sees_click_through_its_label(selectable: bool) -> bool {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = selectable);

        // Pass 1: pure layout, no pointer input yet - just to learn the
        // label's rect.
        let mut label_rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(windowed_input(), |ui| {
            let (_, rect) = build_row(ui);
            label_rect = rect;
        });
        out.textures_delta.clear();
        assert!(
            label_rect.is_positive(),
            "sanity: the label got a real rect"
        );

        // Pass 2: a synthetic click squarely on the label's text, checking
        // the *row's* response, not the label's.
        let mut row_clicked = false;
        let mut out = ctx.run_ui(click_input(label_rect.center()), |ui| {
            let (row, _) = build_row(ui);
            row_clicked = row.clicked();
        });
        out.textures_delta.clear();
        row_clicked
    }

    #[test]
    fn selectable_label_text_can_steal_a_click_from_its_row() {
        // This documents the actual, observed egui behavior bug 1 is about:
        // with the default style (`selectable_labels: true`), a click that
        // lands on a label's own text does *not* reliably register as a
        // click on the row it's inside of, because the label's own
        // click-and-drag sense (added for text selection) competes with the
        // row's `Sense::CLICK` for the same pointer-down.
        assert!(
            !row_sees_click_through_its_label(true),
            "a selectable label swallowing a click meant for its row is \
             the bug being reproduced here - if this starts failing, egui's \
             hit-testing behavior has changed and this whole regression \
             test (and the bug 1/2 fix rationale) should be revisited"
        );
    }

    #[test]
    fn disabling_selectable_labels_lets_the_row_see_the_click() {
        // The actual fix (`CommanderApp::style_initialized`): with
        // `selectable_labels: false`, a `Label` only ever senses hover, so
        // it can no longer compete with its row's `Sense::CLICK` - the same
        // click now reaches the row.
        assert!(
            row_sees_click_through_its_label(false),
            "disabling selectable_labels should let a click on a row's \
             text register as a click on the row"
        );
    }

    /// `main.rs` sets `selectable_labels = false` exactly once, on
    /// `cc.egui_ctx` before `CommanderApp` is even constructed - not once
    /// per frame inside `CommanderApp::ui`. This checks that a one-time
    /// `all_styles_mut` call like that one actually stays in effect across
    /// several later frames of ordinary widget-building (rather than, say,
    /// some per-frame egui bookkeeping quietly reverting an interaction
    /// style set outside of a frame), so a regression where the fix only
    /// happens to hold for whichever single frame it was last checked on
    /// would be caught here even though this crate has no way to unit-test
    /// `main` itself.
    #[test]
    fn selectable_labels_false_set_once_stays_false_across_many_later_frames() {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);

        for frame in 0..5 {
            let mut out = ctx.run_ui(windowed_input(), |ui| {
                // Ordinary widget building each frame, like a real app
                // would do - not just an idle frame - so this also covers
                // "building widgets doesn't quietly reset interaction
                // styles".
                let _ = build_row(ui);
            });
            out.textures_delta.clear();

            assert!(
                !ctx.style_of(egui::Theme::Dark)
                    .interaction
                    .selectable_labels,
                "selectable_labels should still be false on frame {frame}, \
                 not just on the frame it was set on"
            );
            assert!(
                !ctx.style_of(egui::Theme::Light)
                    .interaction
                    .selectable_labels,
                "selectable_labels should still be false (light theme too) \
                 on frame {frame}"
            );
        }
    }
}

/// Regression tests for the F7/F5/F6 "focus + select all on open" bug
/// (bug 5 of the post-T20 bug-fix round): drives `handle_keyboard` and
/// `dialogs::show` (the real functions `CommanderApp::ui` calls, not a
/// simplified stand-in) through a real, headless `egui::Context`, exactly
/// the way `CommanderApp::ui` does frame by frame, including feeding it a
/// real key-press event via `egui::Context::run_ui`'s `RawInput` (rather
/// than calling `AppState::dispatch` directly) - that distinction matters
/// here, because the bug only reproduces when `egui`'s own per-pass
/// machinery runs (see the module doc comment on
/// `ui::dialogs::text_input_modal` for the full root-cause explanation): a
/// brand-new `egui::Modal`/`egui::Area` id's very first frame is rendered
/// disabled (`egui`'s "sizing pass", used to measure a not-yet-shown
/// window/modal's size before ever positioning it for real), and
/// `egui::Context::create_widget` silently surrenders any focus requested
/// on a disabled widget - so a naive `ctx.memory_mut(|m|
/// m.request_focus(field_id))` issued *before* the field widget is built
/// (as T10 originally did) never actually sticks, on exactly the one frame
/// (`just_opened`) it was meant to take effect. This is invisible to a
/// simpler test that only checks memory state right after calling
/// `dialogs::show` once with `just_opened: true` and no surrounding
/// `egui::Context::run_ui` pass, since the surrender only happens as part
/// of `egui`'s real widget-registration bookkeeping.
#[cfg(test)]
mod dialog_focus_tests {
    use super::*;
    use crate::app::{AppState, Dialog};
    use crate::panel::PanelState;

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// F7 (a keyboard-triggered dialog open, computed directly in
    /// `dispatch`, T11) must end up with its text field focused and fully
    /// selected - not necessarily on the exact frame it opens (egui's
    /// sizing-pass frame is disabled and invisible, so the user never sees
    /// it), but by the very next frame, which is the first one the dialog
    /// is actually shown on.
    #[test]
    fn f7_mkdir_dialog_ends_up_focused_and_selected_after_the_open_frame() {
        let dir = tempfile::tempdir().unwrap();
        // A non-empty prefill (a real file under the cursor) makes the
        // "fully selected" assertion meaningful - an empty field's
        // selection range is trivially (0, 0) either way.
        std::fs::write(dir.path().join("readme"), b"hi").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.move_cursor(1); // off `..`, onto `readme`, so F2.1's
                                   // prefill rule actually fills the field with something to select.

        let ctx = egui::Context::default();
        let active_path = state.active_panel().path.clone();
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");

        // Frame 0: idle, matching the app's normal startup frames - no
        // dialog, nothing focused.
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Frame 1: F7 is pressed. `handle_keyboard` consumes it and
        // dispatches `Command::MkDir`, which opens `Dialog::MkDir`
        // *during* this same frame (`AppState::dispatch`, T11) - so this is
        // also the frame `dialogs::show` is called with `just_opened:
        // true`, exactly mirroring `ui/mod.rs`'s `dialog_was_open`
        // bookkeeping (`state.dialog` was `None` going into this frame).
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F7));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, true, &test_palette());
            }
        });
        out.textures_delta.clear();
        assert!(state.dialog.is_some(), "F7 should have opened a dialog");

        // Frame 2: the dialog is still open, but is no longer "just
        // opened" (matching `ui/mod.rs`'s one-frame-back `dialog_was_open`
        // tracking) - this is the first frame egui's sizing pass is done,
        // so the dialog is actually enabled/visible for the first time.
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, false, &test_palette());
            }
        });
        out.textures_delta.clear();

        assert!(
            ctx.memory(|m| m.has_focus(field_id)),
            "the mkdir dialog's text field should be focused by the frame \
             it first becomes visible"
        );
        let saved_state = egui::text_edit::TextEditState::load(&ctx, field_id)
            .expect("the field's TextEditState should have been stored");
        let selected_range = saved_state
            .cursor
            .char_range()
            .expect("a selection range should be stored");
        let expected_len = "readme".chars().count();
        assert_eq!(
            selected_range.as_sorted_char_range(),
            egui::text::CharIndex(0)..egui::text::CharIndex(expected_len),
            "the whole prefilled name should be selected"
        );
    }

    /// Finding 2 of the post-approval fix-up round: a *repeat* open of the
    /// same dialog id (unlike the first-ever-open case above) skips egui's
    /// disabled sizing pass entirely, so its `just_opened: true` frame is
    /// already enabled/visible - there is no later "first visible frame" to
    /// wait for. `ui/dialogs.rs::text_input_modal` now requests focus (and
    /// writes the select-all state) both before *and* after building the
    /// field specifically so this frame already ends up focused, not just
    /// the frame after. Reproduced by actually opening, closing and
    /// reopening the mkdir dialog (rather than only ever opening it once,
    /// as `f7_mkdir_dialog_ends_up_focused_and_selected_after_the_open_frame`
    /// does), so `egui`'s `AreaState` for "mkdir_dialog" is genuinely
    /// cached by the second open, the same way it would be after a real
    /// user closes and reopens the dialog.
    ///
    /// Asserts against the field's build-time focus snapshot (via
    /// `dialogs::mkdir_with_focus_snapshot`), not
    /// `ctx.memory(|m| m.has_focus(field_id))` checked after the frame
    /// completes: `TextEdit`'s post-build-only `request_focus` call still
    /// makes memory report focused by the *end* of a repeat-open's first
    /// frame either way (nothing un-focuses it afterwards), so that
    /// end-of-frame check alone can't tell a fixed repeat-open apart from a
    /// regressed one - only whether the field's own `Response` already saw
    /// itself focused *while it was being built* (i.e. what its own
    /// rendering that frame, like a cursor/selection highlight, was
    /// actually based on) can.
    #[test]
    fn f7_mkdir_dialog_focuses_immediately_on_a_repeat_open() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("readme"), b"hi").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.move_cursor(1); // off `..`, onto `readme`

        let ctx = egui::Context::default();
        let active_path = state.active_panel().path.clone();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // First open/close cycle: exists only to warm up "mkdir_dialog"'s
        // cached `AreaState`, the same two frames
        // `f7_mkdir_dialog_ends_up_focused_and_selected_after_the_open_frame`
        // already covers on their own - nothing is asserted here.
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F7));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, true, &test_palette());
            }
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, false, &test_palette());
            }
        });
        out.textures_delta.clear();
        state.cancel_dialog();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Second open: "mkdir_dialog"'s size is already cached from above,
        // so this `just_opened: true` frame skips the sizing pass and is
        // enabled/visible immediately - the exact repeat-open scenario
        // finding 2 is about.
        let mut focused_at_build = false;
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F7));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
            if let Some(Dialog::MkDir { text, error }) = state.dialog.as_mut() {
                let (_, focused) = dialogs::mkdir_with_focus_snapshot(
                    &ctx,
                    text,
                    error.as_deref(),
                    &active_path,
                    true,
                    &test_palette(),
                );
                focused_at_build = focused;
            }
        });
        out.textures_delta.clear();
        assert!(
            state.dialog.is_some(),
            "F7 should have reopened the mkdir dialog"
        );

        assert!(
            focused_at_build,
            "on a repeat open, the mkdir dialog's text field should already \
             be focused on the very frame it opens - i.e. as of the moment \
             it was built, not only by the time the frame ends (there's no \
             sizing-pass frame to wait out this time)"
        );
    }

    /// The same guarantee for F8/Delete's confirm dialog (T20): Yes must end
    /// up keyboard-focused by the first frame the dialog is actually shown,
    /// so Enter (which `ui/mod.rs::handle_keyboard` always maps to
    /// "confirm" while a dialog is open) visibly does what the focus ring
    /// shows, not just what the always-Enter-means-Yes structural rule
    /// alone would already guarantee. Checks focus against Yes's *specific*
    /// `egui::Id` (via `dialogs::confirm_modal_with_yes_id`, finding 4 of the
    /// post-approval fix-up round), not merely `ctx.memory(|m|
    /// m.focused()).is_some()` - the latter would still pass even if focus
    /// had wrongly landed on No or Cancel instead.
    #[test]
    fn f8_delete_dialog_focuses_yes_after_the_open_frame() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"hi").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.move_cursor(1); // off `..`, onto `a.txt`

        let ctx = egui::Context::default();
        let active_path = state.active_panel().path.clone();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F8));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, true, &test_palette());
            }
        });
        out.textures_delta.clear();
        assert!(state.dialog.is_some(), "F8 should have opened a dialog");

        let (yes_id, _) = confirm_delete_yes_focus(&ctx, &state, false);

        assert!(
            ctx.memory(|m| m.has_focus(yes_id)),
            "the delete dialog's Yes button specifically should be focused \
             by the frame it first becomes visible"
        );
    }

    /// Finding 2's repeat-open scenario (see
    /// `f7_mkdir_dialog_focuses_immediately_on_a_repeat_open`'s doc comment
    /// for the full explanation), applied to `confirm_modal`/`ConfirmDelete`
    /// as well: a repeat open of the same confirm dialog id skips egui's
    /// sizing pass, so Yes must already be focused on the very
    /// `just_opened: true` frame it reopens on, not one frame later.
    #[test]
    fn f8_delete_dialog_focuses_yes_immediately_on_a_repeat_open() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"hi").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.move_cursor(1); // off `..`, onto `a.txt`

        let ctx = egui::Context::default();
        let active_path = state.active_panel().path.clone();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // First open/close cycle, only to warm up "confirm_delete_dialog"'s
        // cached `AreaState` - nothing is asserted here.
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F8));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, true, &test_palette());
            }
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            if let Some(dialog) = state.dialog.as_mut() {
                let _ = dialogs::show(&ctx, dialog, &active_path, false, &test_palette());
            }
        });
        out.textures_delta.clear();
        state.cancel_dialog();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Second open: "confirm_delete_dialog"'s size is already cached
        // from above, so this `just_opened: true` frame skips the sizing
        // pass and is enabled/visible immediately. The build-time focus
        // snapshot has to be captured from *this exact* frame (via
        // `confirm_modal_with_yes_id` in place of the generic
        // `dialogs::show`) rather than a later, separate frame: by the next
        // frame, memory would already report Yes as focused regardless of
        // whether the pre-build request fix is present, since nothing
        // un-focuses it in between - only this frame's own build-time state
        // can tell a fixed repeat-open apart from a regressed one (see
        // `confirm_delete_yes_focus`'s doc comment).
        let mut focused_at_build = false;
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F8));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
            if let Some(Dialog::ConfirmDelete { message, .. }) = state.dialog.as_ref() {
                let (_, _, focused) = dialogs::confirm_modal_with_yes_id(
                    &ctx,
                    egui::Id::new("confirm_delete_dialog"),
                    "Delete",
                    message,
                    true,
                );
                focused_at_build = focused;
            }
        });
        out.textures_delta.clear();
        assert!(
            state.dialog.is_some(),
            "F8 should have reopened the delete confirm dialog"
        );

        assert!(
            focused_at_build,
            "on a repeat open, the delete dialog's Yes button should \
             already be focused as of the moment it was built, not only by \
             the time the frame ends"
        );
    }

    /// Re-renders the currently-open `Dialog::ConfirmDelete` via
    /// `dialogs::confirm_modal_with_yes_id` (rather than the generic
    /// `dialogs::show`, which discards the id and the build-time focus
    /// snapshot) to learn Yes's `egui::Id`, and whether Yes's own `Response`
    /// already reported `has_focus()` at the moment it was built - see that
    /// function's doc comment for why the latter matters specifically for
    /// the repeat-open case (finding 2), on top of `egui::Id` specificity
    /// (finding 4). Mirrors `ui/dialogs.rs::show_confirm_delete`'s own call
    /// exactly (same dialog id, title and message), so this is the same
    /// widget tree `dialogs::show` would have built.
    fn confirm_delete_yes_focus(
        ctx: &egui::Context,
        state: &AppState,
        just_opened: bool,
    ) -> (egui::Id, bool) {
        let Some(Dialog::ConfirmDelete { message, .. }) = state.dialog.as_ref() else {
            panic!("expected an open Dialog::ConfirmDelete");
        };
        let mut result = None;
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            let (_, id, focused_at_build) = dialogs::confirm_modal_with_yes_id(
                ctx,
                egui::Id::new("confirm_delete_dialog"),
                "Delete",
                message,
                just_opened,
            );
            result = Some((id, focused_at_build));
        });
        out.textures_delta.clear();
        result.expect("confirm_modal_with_yes_id always returns an id")
    }
}

/// T109 (F32): Tab and Shift+Tab move keyboard focus through every main-
/// window dialog's controls (not just the handful that already worked before
/// F32), and Enter presses whichever button is actually focused rather than
/// always the dialog's own default. Every test here drives the real
/// `CommanderApp::frame` (so `handle_keyboard`, `dialogs::show` and egui's
/// own focus traversal all run exactly as they do for a real key press), and
/// identifies focus by `egui::Id` - the field ids `dialog_focus_tests` above
/// already uses, and the button ids `dialogs::DialogButtons::load` reports
/// under `dialogs::main_dialog_scope()` - never merely "something is
/// focused".
#[cfg(test)]
mod dialog_tab_order_tests {
    use super::*;
    use crate::app::{AppState, Dialog};
    use crate::net::{parse_unc, Credentials, Mount, NetBackend, NetError, ShareName, UncTarget};
    use crate::ops::delete::Trasher;
    use crate::ops::OpKind;
    use crate::panel::PanelState;
    use crate::ui::dialogs::{self, DialogButton};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// A `NetBackend` that only counts how many times `connect` is called -
    /// enough to prove F32.9's Credentials example ("Enter: the dialog
    /// closes and no new connection is attempted") without needing
    /// `AppState::net_pending` itself, which is private to `crate::app` and
    /// so not readable from this module. Always refuses, like
    /// `NoNetBackend`, so a bug that *did* attempt a connection could never
    /// be mistaken for success either.
    #[derive(Clone, Default)]
    struct ConnectCounter(Arc<AtomicUsize>);

    impl ConnectCounter {
        fn calls(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl NetBackend for ConnectCounter {
        fn connect(
            &self,
            _share: &ShareName,
            _creds: Option<&Credentials>,
        ) -> Result<Mount, NetError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(NetError::Other("test backend refuses".to_string()))
        }

        fn disconnect(&self, _mount: &Mount) {}
    }

    /// A gate's shared state: closed (`false`) by default.
    type Gate = Arc<(Mutex<bool>, Condvar)>;

    /// A gate, closed by default: `GatedTrasher::trash` blocks until
    /// [`open_gate`] is called. Used so a test can check `AppState::ops`
    /// right after Enter submits a delete job without a race against the
    /// job's own background worker thread already finishing it (the
    /// default `trasher_factory` "refuses" a trash at once, F23's own
    /// `default_trasher_factory_refuses_instead_of_using_system_trash` -
    /// fast enough that `Started` and `Finished` could both already have
    /// been polled by the time the test's own assertion runs, moving the
    /// job out of both `queued` and `running` before this test ever gets to
    /// look).
    struct GatedTrasher {
        gate: Gate,
    }

    impl Trasher for GatedTrasher {
        fn trash(&self, _path: &std::path::Path) -> Result<(), String> {
            let (lock, cvar) = &*self.gate;
            let mut open = lock.lock().expect("gate lock");
            while !*open {
                open = cvar.wait(open).expect("gate wait");
            }
            Ok(())
        }
    }

    /// A closed gate and a `trasher_factory`-compatible closure that hands
    /// out a fresh [`GatedTrasher`] sharing it, for `AppState::
    /// trasher_factory`.
    fn gated_trasher_factory() -> (Gate, Box<dyn Fn() -> Box<dyn Trasher>>) {
        let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
        let factory_gate = gate.clone();
        let factory: Box<dyn Fn() -> Box<dyn Trasher>> = Box::new(move || {
            Box::new(GatedTrasher {
                gate: factory_gate.clone(),
            }) as Box<dyn Trasher>
        });
        (gate, factory)
    }

    fn open_gate(gate: &Gate) {
        let (lock, cvar) = &**gate;
        *lock.lock().expect("gate lock") = true;
        cvar.notify_all();
    }

    /// Opens its gate unconditionally on drop - including when unwinding
    /// out of a panic, not just on a normal return. Every test that uses
    /// [`GatedTrasher`] declares one of these (`gate_guard`, right below)
    /// textually AFTER its `app`/`AppState` value, so Rust's reverse-
    /// declaration-order drop runs this guard's `drop` BEFORE `AppState`'s
    /// own (`JobQueue::drop`, `src/jobs.rs`, which joins the delete job's
    /// background worker thread): without this, an assertion panicking
    /// before the test's own explicit `open_gate` call would leave that
    /// worker blocked forever on the gate's condvar, and `AppState::drop`
    /// joining it would then hang the whole test binary - turning a real
    /// regression into a hang instead of a clean failure. Opening an
    /// already-open gate again (the normal, non-panic path, where the
    /// test's own `open_gate` call already ran) is harmless, so this is
    /// always safe to have alongside those explicit calls, not only
    /// instead of them.
    struct GateGuard(Gate);

    impl Drop for GateGuard {
        fn drop(&mut self) {
            open_gate(&self.0);
        }
    }

    fn gate_guard(gate: &Gate) -> GateGuard {
        GateGuard(gate.clone())
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A tempdir with one real file (`readme`), two panels open on it, and a
    /// fresh `CommanderApp` - the standard test seam this task's own
    /// description calls for.
    fn app_rig() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("readme"), b"hi").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        (dir, CommanderApp::new(AppState::new(left, right)))
    }

    fn frame(
        app: &mut CommanderApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut input = windowed_input();
        input.events = events;
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    fn idle(app: &mut CommanderApp, ctx: &egui::Context) -> egui::FullOutput {
        frame(app, ctx, Vec::new())
    }

    /// A Tab (or Shift+Tab) key-press frame, followed by one more idle frame
    /// before returning - this task's own test list: "after each Tab or
    /// Shift+Tab, one more idle frame runs before focus is checked", since
    /// F32.2 says the move "shows at once, also when egui applies it on the
    /// following frame".
    fn tab(app: &mut CommanderApp, ctx: &egui::Context, shift: bool) -> egui::FullOutput {
        let modifiers = if shift {
            egui::Modifiers::SHIFT
        } else {
            egui::Modifiers::NONE
        };
        let _ = frame(app, ctx, vec![key_event(egui::Key::Tab, modifiers)]);
        idle(app, ctx)
    }

    fn enter(app: &mut CommanderApp, ctx: &egui::Context) -> egui::FullOutput {
        frame(
            app,
            ctx,
            vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
        )
    }

    fn space(app: &mut CommanderApp, ctx: &egui::Context) -> egui::FullOutput {
        frame(
            app,
            ctx,
            vec![key_event(egui::Key::Space, egui::Modifiers::NONE)],
        )
    }

    fn focused(ctx: &egui::Context) -> Option<egui::Id> {
        ctx.memory(|m| m.focused())
    }

    /// Two frames past setting `app.state.dialog`: the frame the dialog is
    /// freshly set on is also egui's own disabled "sizing pass" for a
    /// brand-new modal id (`dialog_focus_tests`' own module doc comment), so
    /// the field/button a dialog focuses on open only actually shows
    /// focused by the frame after that.
    fn open_and_settle(app: &mut CommanderApp, ctx: &egui::Context) {
        let _ = idle(app, ctx);
        let _ = idle(app, ctx);
    }

    /// The id of the registered button with role `button`, among whatever
    /// `scope` had stored as of the last frame - panics if none matches,
    /// since every test calling this already knows the dialog it just
    /// rendered registers one.
    fn button_id(ctx: &egui::Context, scope: egui::Id, button: DialogButton) -> egui::Id {
        dialogs::DialogButtons::load(ctx, scope)
            .0
            .into_iter()
            .find(|(_, b)| *b == button)
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("no {button:?} button registered under {scope:?}"))
    }

    fn ok_id(ctx: &egui::Context) -> egui::Id {
        button_id(ctx, dialogs::main_dialog_scope(), DialogButton::Ok)
    }

    fn cancel_id(ctx: &egui::Context) -> egui::Id {
        button_id(ctx, dialogs::main_dialog_scope(), DialogButton::Cancel)
    }

    fn yes_id(ctx: &egui::Context) -> egui::Id {
        button_id(ctx, dialogs::main_dialog_scope(), DialogButton::Yes)
    }

    fn no_id(ctx: &egui::Context) -> egui::Id {
        button_id(ctx, dialogs::main_dialog_scope(), DialogButton::No)
    }

    /// F32.2: starting from whatever is already focused (`order[0]`),
    /// pressing Tab `order.len()` times visits `order[1..]` in turn and
    /// returns to `order[0]` - the F32.1 order, wrapped - and pressing
    /// Shift+Tab the same number of times from the same start visits them
    /// in reverse.
    fn assert_full_tab_cycle(app: &mut CommanderApp, ctx: &egui::Context, order: &[egui::Id]) {
        assert_eq!(
            focused(ctx),
            Some(order[0]),
            "sanity: should already be focused on order[0]"
        );
        let n = order.len();
        for step in 1..=n {
            let _ = tab(app, ctx, false);
            assert_eq!(
                focused(ctx),
                Some(order[step % n]),
                "tab #{step} should focus order[{}]",
                step % n
            );
        }
        for step in 1..=n {
            let _ = tab(app, ctx, true);
            assert_eq!(
                focused(ctx),
                Some(order[(n - step) % n]),
                "shift+tab #{step} should focus order[{}]",
                (n - step) % n
            );
        }
    }

    /// F32.2: after 10 Tabs, focus is always one of `allowed`'s ids, and the
    /// active panel (`AppState::active`, F1.9's panel-switch shortcut) never
    /// changed - Tab never leaves the dialog and never falls through to the
    /// main window's own Tab handling.
    fn assert_ten_tabs_stay_within(
        app: &mut CommanderApp,
        ctx: &egui::Context,
        allowed: &[egui::Id],
    ) {
        let active_before = app.state.active;
        for i in 0..10 {
            let _ = tab(app, ctx, false);
            let current = focused(ctx);
            assert!(
                current.is_some_and(|id| allowed.contains(&id)),
                "tab #{i}: focus should stay within the dialog's own controls, got {current:?}"
            );
        }
        assert_eq!(
            app.state.active, active_before,
            "the active panel must not change while a dialog is open (F1.9 applies only \
             while no dialog is open)"
        );
    }

    /// Finding 1 (MAJOR) follow-up: proves `GateGuard` actually prevents the
    /// hang the reviewer found by mutation-testing `focused_button` (forcing
    /// it to always return `None` made a real assertion below fail before
    /// ever reaching that test's own `open_gate` call, leaving the delete
    /// job's worker thread permanently blocked and `AppState::drop` unable
    /// to join it). `std::panic::catch_unwind` stands in for that assertion
    /// failure: a deliberate panic, reached only once the worker has
    /// actually started running the gated delete job (so it really is
    /// blocked on the still-closed gate by then, not merely still queued -
    /// `run_job`, `src/jobs.rs`, sends `JobEvent::Started` before ever
    /// calling into the trasher, so `ops.running` becoming `Some` here means
    /// the worker is already committed to that call), unwinds through this
    /// closure's own `app`/`GateGuard` locals exactly as a real failed
    /// assertion would. If `GateGuard` does its job, the gate ends up open
    /// once the closure below returns (checked directly against `gate`,
    /// which outlives it) - and, just as importantly, this test actually
    /// *finishes* at all, rather than hanging forever in `AppState::drop`
    /// trying to join a worker that would otherwise never unblock.
    #[test]
    fn gate_guard_opens_the_gate_even_if_the_test_panics_before_its_own_open_gate_call() {
        let (gate, factory) = gated_trasher_factory();

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (dir, mut app) = app_rig();
            let readme = dir.path().join("readme");
            let ctx = egui::Context::default();
            app.state.trasher_factory = factory;
            // Declared after `app`, exactly like every real `GatedTrasher`
            // test in this module - this is what must open `gate` once this
            // closure unwinds.
            let _gate_guard = gate_guard(&gate);

            app.state.dialog = Some(Dialog::ConfirmDelete {
                sources: vec![readme.clone()],
                message: "Delete readme?".to_string(),
                permanent: false,
            });
            open_and_settle(&mut app, &ctx);
            assert_eq!(
                focused(&ctx),
                Some(yes_id(&ctx)),
                "sanity: Yes should be focused when Delete opens"
            );
            let _ = enter(&mut app, &ctx);

            // Waits for the worker to actually dequeue and start the job,
            // not merely sit in the queue, before panicking below.
            let mut started = false;
            for _ in 0..500 {
                let _ = idle(&mut app, &ctx);
                if app.state.ops.running.is_some() {
                    started = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(started, "sanity: the delete job should have started");

            // The deliberate panic standing in for a real, early assertion
            // failure (the reviewer's own repro: forcing `focused_button` to
            // always return `None`).
            panic!("deliberate early panic, standing in for a real assertion failure");
        }));

        assert!(
            panicked.is_err(),
            "sanity: the closure above should have panicked"
        );
        let (lock, _cvar) = &*gate;
        assert!(
            *lock.lock().expect("gate lock"),
            "GateGuard::drop should have opened the gate while unwinding, \
             even though the panic above happened before any explicit \
             open_gate call"
        );
    }

    // ---- F32.9 examples ----

    /// "F7 on `readme`: the field is focused. Tab: OK. Tab: Cancel. Tab: the
    /// field. Shift+Tab: Cancel. Enter: the dialog closes and no directory
    /// is created."
    #[test]
    fn f7_mkdir_on_readme_tab_cycle_and_shift_tab_then_enter_cancels() {
        let (dir, mut app) = app_rig();
        app.state.left.move_cursor(1); // onto `readme`
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: "readme".to_string(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");
        assert_eq!(
            focused(&ctx),
            Some(field_id),
            "the field should be focused when F7 opens"
        );

        let ok = ok_id(&ctx);
        let cancel = cancel_id(&ctx);

        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(ok),
            "Tab from the field should focus OK"
        );
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(cancel),
            "Tab from OK should focus Cancel"
        );
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(field_id),
            "Tab from Cancel should wrap to the field"
        );
        let _ = tab(&mut app, &ctx, true);
        assert_eq!(
            focused(&ctx),
            Some(cancel),
            "Shift+Tab from the field should focus Cancel"
        );

        let entries_before = std::fs::read_dir(dir.path()).unwrap().count();
        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the dialog"
        );
        let entries_after = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(
            entries_before, entries_after,
            "no directory should have been created"
        );
    }

    /// "F7 on `[..]` (empty name): Tab goes from the field to Cancel, and
    /// Tab again to the field."
    #[test]
    fn f7_mkdir_on_dotdot_empty_name_skips_disabled_ok() {
        let (_dir, mut app) = app_rig();
        // The cursor starts on `..` (index 0), so F2.1's prefill leaves the
        // field empty - `mkdir_ok_enabled` then disables OK.
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");
        assert_eq!(focused(&ctx), Some(field_id));

        let cancel = cancel_id(&ctx);
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(cancel),
            "Tab from the field should skip the disabled OK and focus Cancel"
        );
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(field_id),
            "Tab from Cancel should wrap to the field"
        );
    }

    /// "F8 on `readme`: Yes is focused. Tab: No. Enter: the dialog closes
    /// and nothing is deleted. F8 again: Tab, Tab, Tab: Yes. Shift+Tab:
    /// Cancel. Space: the dialog closes and nothing is deleted. F8 again:
    /// Tab, Shift+Tab, Enter: a delete job for `readme` is queued."
    #[test]
    fn f8_delete_dialog_full_f32_9_example() {
        let (dir, mut app) = app_rig();
        let readme = dir.path().join("readme");
        let ctx = egui::Context::default();
        // See `GatedTrasher`'s own doc comment: blocks the final part's
        // delete job so the assertion right after Enter can't race its
        // background worker thread.
        let (gate, factory) = gated_trasher_factory();
        // See `GateGuard`'s own doc comment: declared after `app`, so it
        // drops (opening the gate) before `app` does, even if an assertion
        // below panics first.
        let _gate_guard = gate_guard(&gate);
        app.state.trasher_factory = factory;
        let open_delete = |app: &mut CommanderApp| {
            app.state.dialog = Some(Dialog::ConfirmDelete {
                sources: vec![readme.clone()],
                message: "Delete readme?".to_string(),
                permanent: false,
            });
        };

        open_delete(&mut app);
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        let no = no_id(&ctx);
        let cancel = cancel_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused when Delete opens"
        );

        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(no), "Tab from Yes should focus No");
        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the dialog"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "Tab to No, Enter must not queue a delete job"
        );
        assert!(readme.exists(), "nothing should have been deleted");

        // "F8 again" - a repeat open of the same "confirm_delete_dialog"
        // modal id skips egui's sizing pass, so Yes is focused immediately,
        // with no extra settle frame needed (`dialog_focus_tests`'
        // `f8_delete_dialog_focuses_yes_immediately_on_a_repeat_open`).
        open_delete(&mut app);
        let _ = idle(&mut app, &ctx);
        assert_eq!(focused(&ctx), Some(yes));

        let _ = tab(&mut app, &ctx, false);
        let _ = tab(&mut app, &ctx, false);
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "three Tabs from Yes should wrap back to Yes"
        );
        let _ = tab(&mut app, &ctx, true);
        assert_eq!(
            focused(&ctx),
            Some(cancel),
            "Shift+Tab from Yes should focus Cancel"
        );
        let _ = space(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Space on the focused Cancel should have closed the dialog"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "Space on Cancel must not queue a delete job"
        );
        assert!(readme.exists(), "nothing should have been deleted");

        // "F8 again": Tab, Shift+Tab, Enter.
        open_delete(&mut app);
        let _ = idle(&mut app, &ctx);
        assert_eq!(focused(&ctx), Some(yes));
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(no));
        let _ = tab(&mut app, &ctx, true);
        assert_eq!(focused(&ctx), Some(yes));
        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the dialog"
        );
        let queued_delete =
            app.state.ops.queued.iter().any(|(_, meta)| {
                meta.kind == OpKind::Delete && meta.sources == vec![readme.clone()]
            }) || app.state.ops.running.as_ref().is_some_and(|r| {
                r.meta.kind == OpKind::Delete && r.meta.sources == vec![readme.clone()]
            });
        assert!(
            queued_delete,
            "Tab, Shift+Tab, Enter should have queued a delete job for readme"
        );

        // Let the gated job finish so its worker thread isn't left hanging
        // once this test ends.
        open_gate(&gate);
    }

    /// Finding 21/T112 regression: Tab and Enter land in the very *same*
    /// input batch/frame (no gap at all, unlike every other test in this
    /// module, which always gives Tab its own frame via the `tab` helper
    /// before pressing Enter in a later one). Before the fix, `handle_
    /// keyboard` read `focused_button` against the stale, pre-Tab focus
    /// (Yes) within that same call, so Enter confirmed the delete - in the
    /// real app this deleted the file outright (Finding 21's own repro, F8
    /// then Tab then Enter sent back to back). With the fix, that Enter is
    /// deferred (`AppState::pending_dialog_enter`) rather than resolved
    /// against stale focus: right after the combined frame, the dialog
    /// must still be open and the file must still exist (not merely "not
    /// deleted yet" - no delete job may be queued/running either). One more
    /// idle frame lets the fix resolve the deferred Enter against the by-
    /// then-correct focus (No, exactly as the normal, separate-frames case
    /// below resolves it) - after that frame, the dialog must be closed via
    /// No/Cancel's outcome and the file must still exist.
    #[test]
    fn same_batch_tab_then_enter_on_delete_dialog_does_not_delete() {
        let (dir, mut app) = app_rig();
        let readme = dir.path().join("readme");
        let ctx = egui::Context::default();
        let (gate, factory) = gated_trasher_factory();
        // See `GateGuard`'s own doc comment: declared after `app`, so it
        // drops (opening the gate) before `app` does, even if an assertion
        // below panics first.
        let _gate_guard = gate_guard(&gate);
        app.state.trasher_factory = factory;

        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        let no = no_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused when Delete opens"
        );

        // One single frame carries both the Tab and the Enter key presses,
        // in that order, in one `RawInput` batch - the exact scenario
        // Finding 21 describes, with zero gap between the two keys.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert!(
            app.state.dialog.is_some(),
            "the combined Tab+Enter frame must not resolve Enter against the \
             stale pre-Tab focus - the dialog must still be open"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "the combined Tab+Enter frame must not queue a delete job"
        );
        assert!(
            readme.exists(),
            "the combined Tab+Enter frame must not delete readme"
        );
        // The dialog's widgets were still built this same frame (it never
        // closed), so egui's own Tab traversal already moved focus to No by
        // now - within the same pass as the Tab event itself (wrap-around
        // is the only case that needs an extra frame, per the `tab`
        // helper's own doc comment); this is what the deferred Enter below
        // will be resolved against.
        assert_eq!(
            focused(&ctx),
            Some(no),
            "the Tab from the combined frame should already have moved focus to No"
        );

        // The deferred Enter resolves at the start of the next frame. Once
        // it closes the dialog, this frame builds no dialog widgets at all,
        // so `focused(&ctx)` stops being meaningful here (egui's own "dead
        // man's switch" clears it once `no`'s id isn't built again this
        // frame) - the three assertions below are what actually matters.
        let _ = idle(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "the deferred Enter should close the dialog, following No"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "the deferred Enter (following No) must not queue a delete job"
        );
        assert!(readme.exists(), "nothing should ever have been deleted");

        open_gate(&gate);
    }

    /// Finding 23/T114 regression: unlike the test above (a plain, non-
    /// wrapping Tab, Yes -> No), this one Tabs off the *last* control the
    /// Close-while-a-job-is-running dialog builds (No - `dialogs.rs::
    /// show_confirm_exit_with_ids` builds Yes, then No, and F17.5 gives No
    /// the initial focus even though it is built second). A plain Tab
    /// pressed there is a genuine wrap-around: egui's `give_to_next` has no
    /// later widget left to land on this same pass, so it carries over,
    /// unconsumed, into the *next* frame's own `Ui` build, where Yes (built
    /// first) finally picks it up. Before the fix, `pending_dialog_enter`'s
    /// one-frame wait resolved the deferred Enter against `None` (nothing
    /// focused yet) at the top of that very next call - before this frame's
    /// own widgets were built - falling back to the dialog's hard-coded
    /// default (No) and leaving the exit un-approved even though Tab+Enter
    /// asked for Yes.
    #[test]
    fn same_batch_wrapping_tab_then_enter_on_close_running_dialog_approves_exit() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: true,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        let no = no_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(no),
            "sanity: No should be focused by default while a job is running (F17.5)"
        );

        // One single frame carries both the Tab and the Enter key presses,
        // in that order, in one `RawInput` batch.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: true,
                    ..
                })
            ),
            "the combined Tab+Enter frame must not resolve Enter yet - the \
             dialog must still be open, got {:?}",
            app.state.dialog
        );
        assert!(
            !app.state.exit_approved,
            "the combined Tab+Enter frame must not approve the exit"
        );
        // Unlike a plain, non-wrapping Tab (the sibling test above), No was
        // the *last* widget this frame's `Ui` build visited, so there was no
        // later widget left this same pass to consume the wrap's `give_to_
        // next` - nothing is focused yet.
        assert_eq!(
            focused(&ctx),
            None,
            "wrap-around is the one case that does not resolve within the \
             same pass - nothing should be focused yet"
        );

        // One idle frame: `pending_dialog_enter`'s countdown reaches `0`
        // here, but `focused()` is still `None` (checked above), so the fix
        // gives it one more frame instead of falling back to No - the
        // dialog must still be open, un-approved, and this frame's own `Ui`
        // build (Yes first) should have resolved the wrap, landing focus on
        // Yes by the time it returns.
        let _ = idle(&mut app, &ctx);
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: true,
                    ..
                })
            ),
            "the extra grace frame must not have resolved Enter yet either, \
             got {:?}",
            app.state.dialog
        );
        assert!(
            !app.state.exit_approved,
            "the extra grace frame must not approve the exit"
        );
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "the wrap should have landed focus on Yes by now"
        );

        // A second idle frame: the deferred Enter finally resolves, now
        // against the settled, post-wrap focus (Yes) - the exit must be
        // approved.
        let _ = idle(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "the deferred Enter should close the dialog, following Yes"
        );
        assert!(
            app.state.exit_approved,
            "the deferred Enter (following the wrapped-to Yes) must approve the exit"
        );
    }

    /// Finding 23/T114 reviewer MINOR: the sibling test above only ever
    /// exercises the "grace granted" branch of the fix (`ctx.memory(|m| m.
    /// focused())` is `None` at the countdown's `0`, and the one-shot flag
    /// has *not* been used yet, so one more frame is granted). This test
    /// covers the other branch right next to it: the grace flag has
    /// *already* been used, so the fallback must resolve Enter anyway
    /// (against no focus, landing on the dialog's hard-coded default)
    /// instead of granting a second grace frame and deferring forever. With
    /// nothing ever focused here, an ArrowDown (F32.8) defers the Enter
    /// exactly like a wrapping Tab would, but `find_widget_in_direction`
    /// has nothing to move *from* and leaves focus `None` - the same
    /// observable state a wrap leaves until its one extra frame lands, so
    /// without the one-shot guard this would grant another grace frame
    /// (and, since focus stays `None` forever this way, do so again on
    /// every frame after that, never terminating).
    #[test]
    fn grace_already_used_falls_back_to_default_instead_of_deferring_forever() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: true,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);

        // Clear focus entirely - nothing is focused going into the batch
        // below, matching a dialog with truly nothing left to land on.
        ctx.memory_mut(|m| m.stop_text_input());
        let _ = idle(&mut app, &ctx);
        assert_eq!(
            focused(&ctx),
            None,
            "sanity: nothing should be focused after clearing it"
        );

        // One single frame carries both the ArrowDown and the Enter key
        // presses, in that order, in one `RawInput` batch. ArrowDown tries
        // to move dialog focus (F32.8), but `find_widget_in_direction` has
        // nothing focused to move from, so focus is still `None` once this
        // frame returns.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::ArrowDown, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert_eq!(
            focused(&ctx),
            None,
            "nothing should be focused after the combined ArrowDown+Enter frame"
        );

        // One idle frame: `pending_dialog_enter`'s countdown reaches `0`
        // here, but `focused()` is still `None`, and the one-shot grace
        // flag has not been used yet - the fix grants one extra frame
        // rather than resolving immediately.
        let _ = idle(&mut app, &ctx);
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: true,
                    ..
                })
            ),
            "the grace frame must not have resolved Enter yet, got {:?}",
            app.state.dialog
        );
        assert_eq!(
            app.state.pending_dialog_enter, 1,
            "the grace frame should have re-armed the one-frame countdown"
        );
        assert!(
            app.state.pending_dialog_enter_wrap_grace_used,
            "the one-shot grace flag should now be marked used"
        );

        // One more idle frame: focus is still `None` (there was never
        // anything for it to land on), and the grace flag is already used,
        // so the fallback must resolve Enter now, against no focus -
        // falling back to the dialog's hard-coded default (No) - rather
        // than granting yet another grace frame.
        let _ = idle(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "the fallback must resolve the deferred Enter rather than defer forever"
        );
        assert!(
            !app.state.exit_approved,
            "resolving against no focus must fall back to the hard-coded default, No"
        );
        assert!(
            !app.state.pending_dialog_enter_wrap_grace_used,
            "the one-shot grace flag must be cleared again, ready for the next Enter"
        );
    }

    /// Finding 9/T112 regression: a typed character and Enter land in the
    /// very *same* input batch/frame, with `Dialog::MkDir`'s text field
    /// focused. Before the fix, `handle_keyboard` read `Dialog::MkDir`'s
    /// `text` (via `AppState::confirm_dialog`) before this frame's own
    /// `TextEdit` (built later, in `dialogs::show`) ever applied the typed
    /// character to it, so the directory got created one character short -
    /// and the dropped character was gone for good, since the dialog had
    /// already closed by the time `dialogs::show` would have built the
    /// field. With the fix, that Enter is deferred (`AppState::pending_
    /// dialog_enter`) rather than resolved against the stale, pre-character
    /// text: right after the combined frame, the dialog must still be open,
    /// now holding the complete name, and no directory may exist yet. One
    /// more idle frame lets the fix resolve the deferred Enter against the
    /// by-then-complete name.
    #[test]
    fn same_batch_text_then_enter_on_mkdir_dialog_does_not_drop_the_last_character() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");
        assert_eq!(
            focused(&ctx),
            Some(field_id),
            "the field should be focused when F7 opens"
        );

        // All but the intended name's last character, its own frame, well
        // before Enter - settles normally, exactly like typing at ordinary
        // speed.
        let _ = frame(
            &mut app,
            &ctx,
            "newdi"
                .chars()
                .map(|c| egui::Event::Text(c.to_string()))
                .collect(),
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdi",
                    "sanity: that frame alone should have applied all of its \
                     own Event::Text characters to the field"
                );
            }
            other => panic!("expected the dialog still open as Dialog::MkDir, got {other:?}"),
        }

        // The final character and Enter arrive together, in the same
        // RawInput - what a very fast typist/automation hitting Enter right
        // after the last keystroke looks like from egui's perspective.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("r".to_string()),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdir",
                    "the combined Text+Enter frame must still let this \
                     frame's TextEdit apply the final character before the \
                     deferred Enter resolves"
                );
            }
            other => panic!(
                "the combined Text+Enter frame must defer Enter rather than \
                 resolve it against the stale, pre-character text - expected \
                 the dialog still open as Dialog::MkDir, got {other:?}"
            ),
        }
        assert!(
            !dir.path().join("newdir").exists(),
            "the combined Text+Enter frame must not create the directory yet"
        );

        // The deferred Enter resolves on the next (idle) frame, against the
        // now-complete name.
        let _ = idle(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "the deferred Enter should have confirmed and closed the dialog"
        );
        assert!(
            dir.path().join("newdir").is_dir(),
            "the deferred Enter should have created `newdir`, with its full \
             name including the character typed in the same batch as Enter"
        );
    }

    /// MINOR (T112 review round, both the code reviewer and the
    /// ux-reviewer independently): the Finding 9/T112 fix originally only
    /// checked for a same-batch `Event::Text` before Enter, missing
    /// Backspace/Delete and other text-editing key presses, which edit the
    /// field exactly the same way. Typing `newdirX`, then sending a
    /// Backspace (removing the stray `X`) and Enter together in the same
    /// batch, used to resolve Enter against the stale, pre-Backspace
    /// `newdirX` - creating the wrong directory - instead of deferring until
    /// this frame's own `TextEdit` applies the Backspace first.
    #[test]
    fn same_batch_backspace_then_enter_on_mkdir_dialog_defers_until_the_backspace_applies() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);

        let _ = frame(
            &mut app,
            &ctx,
            "newdirX"
                .chars()
                .map(|c| egui::Event::Text(c.to_string()))
                .collect(),
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => assert_eq!(text, "newdirX"),
            other => panic!("expected the dialog still open as Dialog::MkDir, got {other:?}"),
        }

        // The Backspace (meant to drop the stray `X`) and Enter arrive
        // together, in the same batch.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Backspace, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdir",
                    "the combined Backspace+Enter frame must still let this \
                     frame's TextEdit apply the Backspace before the \
                     deferred Enter resolves"
                );
            }
            other => panic!(
                "the combined Backspace+Enter frame must defer Enter rather \
                 than resolve it against the stale, pre-Backspace text - \
                 expected the dialog still open as Dialog::MkDir, got \
                 {other:?}"
            ),
        }
        assert!(
            !dir.path().join("newdirX").exists() && !dir.path().join("newdir").exists(),
            "the combined Backspace+Enter frame must not create any \
             directory yet"
        );

        let _ = idle(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            dir.path().join("newdir").is_dir(),
            "the deferred Enter should have created `newdir`, not the \
             stale `newdirX`"
        );
        assert!(!dir.path().join("newdirX").exists());
    }

    /// MINOR (T112 follow-up review round): same as the Backspace case just
    /// above, but for Ctrl+H - egui's `TextEdit` treats it as a second
    /// spelling of Backspace (`egui::widgets::text_edit::builder::check_for_
    /// mutating_key_press`, egui 0.36.2), deleting the character before the
    /// cursor exactly the same way, and `is_text_field_edit_event` originally
    /// missed it along with Ctrl+K/U/W and the Ctrl+Z/Ctrl+Y undo/redo keys -
    /// all of which mutate the field the same way a Backspace does, and so
    /// need the same deferral.
    #[test]
    fn same_batch_ctrl_h_then_enter_on_mkdir_dialog_defers_until_the_ctrl_h_applies() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);

        let _ = frame(
            &mut app,
            &ctx,
            "newdirX"
                .chars()
                .map(|c| egui::Event::Text(c.to_string()))
                .collect(),
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => assert_eq!(text, "newdirX"),
            other => panic!("expected the dialog still open as Dialog::MkDir, got {other:?}"),
        }

        // Ctrl+H (meant to drop the stray `X`, the same way Backspace would)
        // and Enter arrive together, in the same batch.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::H, egui::Modifiers::CTRL),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdir",
                    "the combined Ctrl+H+Enter frame must still let this \
                     frame's TextEdit apply the Ctrl+H before the deferred \
                     Enter resolves"
                );
            }
            other => panic!(
                "the combined Ctrl+H+Enter frame must defer Enter rather \
                 than resolve it against the stale, pre-Ctrl+H text - \
                 expected the dialog still open as Dialog::MkDir, got \
                 {other:?}"
            ),
        }
        assert!(
            !dir.path().join("newdirX").exists() && !dir.path().join("newdir").exists(),
            "the combined Ctrl+H+Enter frame must not create any directory \
             yet"
        );

        let _ = idle(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            dir.path().join("newdir").is_dir(),
            "the deferred Enter should have created `newdir`, not the \
             stale `newdirX`"
        );
        assert!(!dir.path().join("newdirX").exists());
    }

    /// MINOR (T112 review round): same as the Backspace case just above, but
    /// for a paste (`Event::Paste`) landing in the same batch as Enter -
    /// also missed by the original `Event::Text`-only check.
    #[test]
    fn same_batch_paste_then_enter_on_mkdir_dialog_defers_until_the_paste_applies() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);

        let _ = frame(
            &mut app,
            &ctx,
            "newdi"
                .chars()
                .map(|c| egui::Event::Text(c.to_string()))
                .collect(),
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => assert_eq!(text, "newdi"),
            other => panic!("expected the dialog still open as Dialog::MkDir, got {other:?}"),
        }

        // A paste of the final character and Enter arrive together, in the
        // same batch.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Paste("r".to_string()),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdir",
                    "the combined Paste+Enter frame must still let this \
                     frame's TextEdit apply the pasted character before the \
                     deferred Enter resolves"
                );
            }
            other => panic!(
                "the combined Paste+Enter frame must defer Enter rather \
                 than resolve it against the stale, pre-paste text - \
                 expected the dialog still open as Dialog::MkDir, got \
                 {other:?}"
            ),
        }
        assert!(!dir.path().join("newdir").exists());

        let _ = idle(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            dir.path().join("newdir").is_dir(),
            "the deferred Enter should have created `newdir`, with the \
             pasted character included"
        );
    }

    /// MINOR (T112 review round, code reviewer, independently reproduced by
    /// the ux-reviewer): when an Enter deferred this way resolves, it must
    /// act on what was typed *before* it in that same batch only - not on
    /// anything typed *after* it in the very same batch. Before the fix,
    /// deferring left every event from that frame's input in place, so a
    /// trailing `Event::Text` after the Enter (e.g. `[Text("r"), Enter,
    /// Text("x")]`) still reached this (deferred) frame's `TextEdit`,
    /// creating `newdirx` instead of the `newdir` the user actually asked
    /// for by pressing Enter.
    #[test]
    fn same_batch_text_after_enter_is_not_applied_to_the_deferred_frame() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);

        let _ = frame(
            &mut app,
            &ctx,
            "newdi"
                .chars()
                .map(|c| egui::Event::Text(c.to_string()))
                .collect(),
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => assert_eq!(text, "newdi"),
            other => panic!("expected the dialog still open as Dialog::MkDir, got {other:?}"),
        }

        // The final character, Enter, and then *more* typing, all in the
        // same batch - the trailing `Text("x")` was typed after the user
        // already pressed Enter and must never reach the field.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("r".to_string()),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
                egui::Event::Text("x".to_string()),
            ],
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdir",
                    "the deferred frame must apply only what was typed \
                     before the Enter in this batch, not the trailing \
                     Text(\"x\") typed after it"
                );
            }
            other => panic!(
                "expected the dialog still open as Dialog::MkDir holding \
                 \"newdir\", got {other:?}"
            ),
        }
        assert!(!dir.path().join("newdirx").exists());
        assert!(!dir.path().join("newdir").exists());

        let _ = idle(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            dir.path().join("newdir").is_dir(),
            "the deferred Enter should have created `newdir`, never the \
             `newdirx` a trailing post-Enter keystroke in the same batch \
             would have produced"
        );
        assert!(!dir.path().join("newdirx").exists());
    }

    /// MINOR (T112 second follow-up round, code reviewer): the Enter arm in
    /// `defer_enter_frames`'s scan, and the `seen_enter` flag in the
    /// post-Enter stripping `retain` pass just above, both used to require
    /// the Enter be unmodified (`!modifiers.any()`) to count as "the" Enter -
    /// but the `consume_key` call below matches via `Modifiers::
    /// matches_logically`, which ignores extra Shift/Alt, so it treats a
    /// Shift+Enter or Alt+Enter as a plain confirm-Enter too. A batch like
    /// `[Text("r"), Shift+Enter, Text("x")]` would therefore defer correctly
    /// (the `r` is a text edit) but neither check ever flagged the
    /// Shift+Enter as the Enter `consume_key` was about to consume, so the
    /// trailing `Text("x")` was never stripped and leaked into the field
    /// alongside the deferred `r`, producing `newdirx` instead of `newdir`.
    /// Fixed by switching both checks to the same `modifiers.
    /// matches_logically(egui::Modifiers::NONE)` test, so all three agree on
    /// which single event in the batch is "the" Enter.
    #[test]
    fn same_batch_shift_enter_is_recognized_as_the_deferred_enter_too() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);

        let _ = frame(
            &mut app,
            &ctx,
            "newdi"
                .chars()
                .map(|c| egui::Event::Text(c.to_string()))
                .collect(),
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => assert_eq!(text, "newdi"),
            other => panic!("expected the dialog still open as Dialog::MkDir, got {other:?}"),
        }

        // The final character, a Shift+Enter, and then *more* typing, all in
        // the same batch - the trailing `Text("x")` was typed after the user
        // already pressed Shift+Enter and must never reach the field, just
        // like a plain Enter's own case just above.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("r".to_string()),
                key_event(egui::Key::Enter, egui::Modifiers::SHIFT),
                egui::Event::Text("x".to_string()),
            ],
        );
        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "newdir",
                    "the deferred frame must apply only what was typed \
                     before the Shift+Enter in this batch, not the trailing \
                     Text(\"x\") typed after it"
                );
            }
            other => panic!(
                "expected the dialog still open as Dialog::MkDir holding \
                 \"newdir\", got {other:?}"
            ),
        }
        assert!(!dir.path().join("newdirx").exists());
        assert!(!dir.path().join("newdir").exists());

        let _ = idle(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            dir.path().join("newdir").is_dir(),
            "the deferred Shift+Enter should have created `newdir`, never \
             the `newdirx` a trailing post-Enter keystroke in the same \
             batch would have produced"
        );
        assert!(!dir.path().join("newdirx").exists());
    }

    /// Reviewer finding, 5th T109 fix round (MAJOR 2, correcting the 4th
    /// round's own MINOR 4 fix): egui applies a Shift+Tab's focus move - like
    /// a plain Tab's - while building the *very next* frame's `Ui`, not the
    /// one after that; `egui::Memory::Focus::begin_pass` resolves and applies
    /// a pending `id_next_frame` (set the same way by both keys) before that
    /// next frame's own `App::ui` ever runs, so `handle_keyboard`, called at
    /// the top of it, already sees the settled focus. A deferred Enter that
    /// follows a same-batch Shift+Tab therefore only needs to wait one frame,
    /// exactly like a plain Tab's - not one frame longer, as a previous round
    /// mistakenly assumed. Shift+Tab from Yes wraps backward to Cancel
    /// (F32.1's order for Delete is Yes, No, Cancel); the deferred Enter must
    /// end up resolved against Cancel (closing the dialog, no delete), never
    /// against the stale, pre-move Yes (which would have queued one).
    #[test]
    fn same_batch_shift_tab_then_enter_on_delete_dialog_resolves_against_cancel_one_frame_later() {
        let (dir, mut app) = app_rig();
        let readme = dir.path().join("readme");
        let ctx = egui::Context::default();
        let (gate, factory) = gated_trasher_factory();
        let _gate_guard = gate_guard(&gate);
        app.state.trasher_factory = factory;

        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused when Delete opens"
        );

        // One single frame carries both the Shift+Tab and the Enter key
        // presses, in that order, in one `RawInput` batch.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::SHIFT),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert!(
            app.state.dialog.is_some(),
            "the combined Shift+Tab+Enter frame must not resolve Enter at \
             all yet - the dialog must still be open"
        );
        // Egui has not applied the Shift+Tab's move while building this same
        // frame's widgets - focus is still Yes.
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "the Shift+Tab from the combined frame should not have moved \
             focus yet - egui only applies it on the following frame"
        );

        // One idle frame: egui's own `begin_pass` applies the Shift+Tab's
        // move before this frame's `Ui` is built at all, so by the time
        // `handle_keyboard` runs (at the very top of it) focus has already
        // landed on Cancel - the deferred Enter, resolved first thing this
        // same call, is therefore resolved against it right here, one frame
        // after the combined batch, exactly like a plain Tab's.
        let _ = idle(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "the deferred Enter should close the dialog, following Cancel, \
             one frame after the combined Shift+Tab+Enter batch"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "the deferred Enter (following Cancel) must not queue a \
             delete job"
        );
        assert!(readme.exists(), "nothing should ever have been deleted");

        open_gate(&gate);
    }

    /// Reviewer finding, 5th T109 fix round (MAJOR 2): the regression a
    /// previous round's own "give Shift+Tab 2 frames" fix introduced. With
    /// that 2-frame wait, the deferred Enter from a same-batch Shift+Tab (Yes
    /// -> Cancel intended) would still be pending one frame later - and a
    /// plain Tab typed by the user in that very next, intervening frame
    /// (moving focus again, Cancel -> Yes, wrapping forward) would apply
    /// *first*; the still-pending deferred Enter then resolved on the frame
    /// after *that* against whatever focus existed by then (Yes again), not
    /// against the Cancel the user actually intended when they pressed
    /// Enter. Concretely, that queued a delete job the user meant to cancel.
    /// With the fix (every deferred key waits exactly one frame), the
    /// Shift+Tab+Enter batch's deferred Enter is already resolved - against
    /// Cancel, closing the dialog - by the time the later, separate Tab is
    /// ever read, so that Tab finds no open dialog left to act on at all.
    #[test]
    fn shift_tab_enter_then_a_later_plain_tab_does_not_misapply_the_deferred_enter() {
        let (dir, mut app) = app_rig();
        let readme = dir.path().join("readme");
        let ctx = egui::Context::default();
        let (gate, factory) = gated_trasher_factory();
        let _gate_guard = gate_guard(&gate);
        app.state.trasher_factory = factory;

        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused when Delete opens"
        );

        // One single frame carries both the Shift+Tab and the Enter key
        // presses (Yes -> Cancel intended, then confirm/cancel whichever
        // ends up focused).
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::SHIFT),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert!(
            app.state.dialog.is_some(),
            "the combined Shift+Tab+Enter frame must not resolve Enter yet"
        );

        // A *separate*, later frame with a plain Tab - unrelated to the
        // deferred Enter above, from the user's point of view. If the
        // deferred Enter had not already resolved (the 2-frame-wait
        // regression), this Tab's own focus move would land first and the
        // still-pending Enter would misapply against whatever focus this
        // Tab leaves behind instead of the Cancel the user actually meant.
        let _ = frame(
            &mut app,
            &ctx,
            vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)],
        );

        // A few more idle frames for good measure - nothing left pending
        // should ever fire later either.
        for _ in 0..3 {
            let _ = idle(&mut app, &ctx);
        }

        assert!(
            app.state.dialog.is_none(),
            "the deferred Enter must have already resolved (against Cancel) \
             by the time the later Tab was processed - the dialog should be \
             closed by now either way"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "no delete job may have been queued - the deferred Enter must \
             have resolved against Cancel, not against whatever focus the \
             later Tab left behind"
        );
        assert!(readme.exists(), "nothing should ever have been deleted");

        open_gate(&gate);
    }

    /// Reviewer finding, 3rd T109 fix round: a stale `AppState::
    /// pending_dialog_enter`, left `true` by the Finding 21/T112 fix above,
    /// must not survive the dialog it was deferred *for* and leak into a
    /// later, unrelated one. Here the very same combined input batch that
    /// defers the Enter (Tab then Enter) also carries a third key, Space -
    /// which presses the just-Tab-focused No *directly* (egui applies Tab's
    /// focus move while this frame's own widgets are built, before Space is
    /// read by them), closing the dialog via that click, not via the
    /// deferred Enter, which is therefore never actually resolved against
    /// *this* dialog at all. Before this round's fix, nothing cleared the
    /// flag when the dialog closed this way, so it survived into the next
    /// frame with `dialog == None`, and from there into whatever dialog
    /// happened to open afterwards - a fresh `ConfirmDelete` here - silently
    /// confirming (Yes is its default focus) on that dialog's very first
    /// idle frame, with no key pressed by the user at all.
    #[test]
    fn stale_pending_enter_from_a_space_closed_dialog_does_not_leak_into_the_next_one() {
        let (dir, mut app) = app_rig();
        let readme = dir.path().join("readme");
        let ctx = egui::Context::default();
        let (gate, factory) = gated_trasher_factory();
        // See `GateGuard`'s own doc comment: declared after `app`, so it
        // drops (opening the gate) before `app` does, even if an assertion
        // below panics first.
        let _gate_guard = gate_guard(&gate);
        app.state.trasher_factory = factory;

        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused when Delete opens"
        );

        // One single frame/input batch: Tab (moves focus to No), Enter
        // (deferred, per the T112 fix, since it follows the Tab in this same
        // batch) and Space (presses the by-then-focused No directly).
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
                key_event(egui::Key::Space, egui::Modifiers::NONE),
            ],
        );
        assert!(
            app.state.dialog.is_none(),
            "Space on the newly Tab-focused No should have closed the dialog \
             itself, not the deferred Enter"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "closing via Space on No must not queue a delete job"
        );
        assert!(readme.exists(), "nothing should have been deleted yet");

        // A few idle frames with no dialog open at all - if the stale
        // pending Enter survived this far, there is nothing yet for it to
        // misapply to; this must stay a quiet no-op.
        for _ in 0..3 {
            let _ = idle(&mut app, &ctx);
        }
        assert!(app.state.dialog.is_none());
        assert!(readme.exists());

        // A later, unrelated Delete dialog opens - no key pressed for it at
        // all yet.
        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes_id(&ctx)),
            "Yes should be focused when the new Delete dialog opens"
        );

        // One more idle frame - exactly where the pre-fix bug resolved the
        // leaked flag against Yes, confirming the delete with no key pressed
        // at all.
        let _ = idle(&mut app, &ctx);
        assert!(
            app.state.dialog.is_some(),
            "the new dialog must not resolve on its own - a stale pending \
             Enter must not have leaked forward from the previous dialog"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "the new dialog must not have queued a delete with no key pressed"
        );
        assert!(readme.exists());

        // The new dialog still works normally: a real Enter (Yes is still
        // focused) confirms it for real.
        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "a real Enter on the new dialog should close it"
        );
        let queued_delete =
            app.state.ops.queued.iter().any(|(_, meta)| {
                meta.kind == OpKind::Delete && meta.sources == vec![readme.clone()]
            }) || app.state.ops.running.as_ref().is_some_and(|r| {
                r.meta.kind == OpKind::Delete && r.meta.sources == vec![readme.clone()]
            });
        assert!(
            queued_delete,
            "a real Enter on the new dialog should queue a delete job for readme"
        );

        open_gate(&gate);
    }

    /// Reviewer finding, 3rd T109 fix round, item 3: `AppState::cancel_
    /// dialog`'s own `open_next_pending_error` (5.4 "Errors from windows",
    /// F10.6) swaps a freshly queued `Dialog::Error` in *within the same
    /// call*, with no frame boundary at all between the old dialog closing
    /// and the new one opening - unlike the test above, `state.dialog` is
    /// never actually `None` on any frame edge here, so `handle_keyboard`'s
    /// own defensive `state.dialog.is_none()` clear can never run between
    /// the two dialogs either. `cancel_dialog` clearing `pending_dialog_
    /// enter` itself, *before* this swap, stops a stale flag (left pending
    /// by the very same Tab+Enter+Space batch as the test above) from
    /// immediately resolving the brand new Error dialog's `OK` with no key
    /// pressed at all, on its very next idle frame. (4th T109 fix round:
    /// `AppState::replace_dialog`'s own clear, which `open_next_pending_
    /// error` now goes through, independently covers this same scenario
    /// too - the two are mutually redundant here, as the sibling `stale_
    /// pending_enter_does_not_leak_into_an_error_dialog_swapped_in_by_
    /// confirm_dialog` test below's own doc comment explains for the
    /// `confirm_dialog` counterpart. `cancel_dialog`'s clear is kept
    /// regardless, for the same reason that one is.)
    #[test]
    fn stale_pending_enter_does_not_leak_into_an_error_dialog_swapped_in_by_cancel_dialog() {
        let (dir, mut app) = app_rig();
        let readme = dir.path().join("readme");
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused when Delete opens"
        );

        // Queued while the Delete dialog is open (F10.6): `show_error` sees
        // `dialog.is_some()`, so this goes to `pending_errors` rather than
        // opening at once.
        app.state.show_error("boom".to_string());
        assert!(
            app.state.dialog.is_some(),
            "sanity: the error should be queued, not opened yet"
        );

        // The same combined batch as the test above: Tab moves focus to No,
        // Enter is deferred, and Space presses the now-focused No directly -
        // `cancel_dialog` closes the Delete dialog and, in the very same
        // call, swaps the queued error in via `open_next_pending_error`.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
                key_event(egui::Key::Space, egui::Modifiers::NONE),
            ],
        );
        assert!(
            matches!(app.state.dialog, Some(Dialog::Error { .. })),
            "the queued error should have opened in the very same frame \
             Delete closed, with no `dialog.is_none()` frame in between"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "closing Delete via Space on No must not queue a delete job"
        );
        assert!(readme.exists());

        // A few idle frames - if the stale pending Enter had leaked into the
        // swapped-in Error dialog, this is where the pre-fix bug resolved
        // it, closing the dialog with no key pressed at all.
        for _ in 0..3 {
            let _ = idle(&mut app, &ctx);
        }
        assert!(
            matches!(app.state.dialog, Some(Dialog::Error { .. })),
            "the Error dialog must stay open on its own - a stale pending \
             Enter from the Delete dialog it replaced must not have leaked \
             forward and silently confirmed it"
        );

        // It still works normally: a real Enter closes it for real.
        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "a real Enter on the Error dialog should close it"
        );
    }

    /// Reviewer finding, 4th T109 fix round (MINOR 2): the `Dialog::Transfer`
    /// counterpart of the `ConfirmDelete` test above - this time Space
    /// presses the Tab-focused OK, which *confirms* the copy (not Cancel),
    /// closing `Dialog::Transfer` via `confirm_dialog` and, in the very same
    /// call, swapping a queued F10.6 error in via `open_next_pending_error`.
    /// Mutation-tested against both `confirm_dialog`'s own unconditional
    /// `pending_dialog_enter` clear *and* `AppState::replace_dialog`'s own
    /// (`open_next_pending_error` goes through it): removing either one
    /// alone still passes, since the other now independently covers this
    /// exact scenario (the 4th round's centralized chokepoint made them
    /// redundant with each other here); removing *both* together fails it,
    /// confirming the mechanism as a whole still does real work, even
    /// though neither single clear is this scenario's sole protection any
    /// longer the way it was before `replace_dialog` existed.
    #[test]
    fn stale_pending_enter_does_not_leak_into_an_error_dialog_swapped_in_by_confirm_dialog() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        std::fs::create_dir(dir.path().join("dest")).unwrap();

        app.state.dialog = Some(Dialog::Transfer {
            kind: OpKind::Copy,
            sources: vec![dir.path().join("readme")],
            text: "dest".to_string(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("transfer_dialog").with("text_field");
        assert_eq!(
            focused(&ctx),
            Some(field_id),
            "sanity: the field should be focused when Copy opens"
        );

        // Queued while Transfer is open (F10.6): `show_error` sees
        // `dialog.is_some()`, so this goes to `pending_errors` rather than
        // opening at once.
        app.state.show_error("boom".to_string());
        assert!(
            app.state.dialog.is_some(),
            "sanity: the error should be queued, not opened yet"
        );

        // The same combined batch shape as the test above: Tab moves focus
        // to OK, Enter is deferred, and Space presses the now-focused OK
        // directly - `confirm_dialog` resolves the (valid) destination,
        // submits the copy job, closes Transfer and, in the very same call,
        // swaps the queued error in via `open_next_pending_error`.
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                key_event(egui::Key::Tab, egui::Modifiers::NONE),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
                key_event(egui::Key::Space, egui::Modifiers::NONE),
            ],
        );
        assert!(
            matches!(app.state.dialog, Some(Dialog::Error { .. })),
            "the queued error should have opened in the very same frame \
             Transfer closed, with no `dialog.is_none()` frame in between, \
             got {:?}",
            app.state.dialog
        );

        // A few idle frames - if the stale pending Enter had leaked into
        // the swapped-in Error dialog, this is where the pre-fix bug would
        // have resolved it, closing the dialog with no key pressed at all.
        for _ in 0..3 {
            let _ = idle(&mut app, &ctx);
        }
        assert!(
            matches!(app.state.dialog, Some(Dialog::Error { .. })),
            "the Error dialog must stay open on its own - a stale pending \
             Enter from the Transfer dialog it replaced must not have \
             leaked forward and silently confirmed it"
        );

        // It still works normally: a real Enter closes it for real.
        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "a real Enter on the Error dialog should close it"
        );
    }

    /// "F5 on `readme`: the field is focused. Tab: OK. Tab: Cancel. Enter:
    /// no job is queued."
    #[test]
    fn f5_copy_on_readme_tab_to_cancel_then_enter_queues_nothing() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::Transfer {
            kind: OpKind::Copy,
            sources: vec![dir.path().join("readme")],
            text: "dest".to_string(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("transfer_dialog").with("text_field");
        assert_eq!(focused(&ctx), Some(field_id));

        let ok = ok_id(&ctx);
        let cancel = cancel_id(&ctx);
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(ok));
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(cancel));

        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the dialog"
        );
        assert!(
            app.state.ops.queued.is_empty() && app.state.ops.running.is_none(),
            "Tab to Cancel, Enter must not queue a copy job"
        );
    }

    /// "Close requested with a job queued: No is focused. Shift+Tab: Yes.
    /// Enter: the exit is approved." Driven by directly setting
    /// `Dialog::ConfirmExit { in_progress: true, .. }` - F17.5's focus rule
    /// depends only on `in_progress`, not on whether a job is actually
    /// running (`ui/dialogs.rs::show_confirm_exit_with_ids`), so this is the
    /// same dialog a real close request with work in progress would open
    /// (`close_confirmation_tests` above already covers that wiring).
    #[test]
    fn close_in_progress_shift_tab_to_yes_enter_approves_exit() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: true,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);
        let no = no_id(&ctx);
        let yes = yes_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(no),
            "No should be focused while an operation is running"
        );

        let _ = tab(&mut app, &ctx, true);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Shift+Tab from No should focus Yes"
        );

        let _ = enter(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            app.state.exit_approved,
            "Enter on the focused Yes should approve the exit"
        );
    }

    /// "With nothing running: Yes is focused. Shift+Tab: `Don't ask again`.
    /// Space: it is ticked. Tab: Yes. Enter: `confirm_exit = false` is saved
    /// and the exit is approved."
    #[test]
    fn close_nothing_running_checkbox_tick_and_enter_saves_and_approves() {
        let (_dir, mut app) = app_rig();
        let app_dir = tempfile::tempdir().unwrap();
        app.state.settings_location = Some(crate::settings::SettingsLocation::in_app_dir(
            app_dir.path().to_path_buf(),
        ));
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: false,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Yes should be focused with nothing running"
        );

        let _ = tab(&mut app, &ctx, true);
        let checkbox = focused(&ctx).expect("Shift+Tab from Yes should focus the checkbox");
        assert_ne!(checkbox, yes);

        let _ = space(&mut app, &ctx);
        match &app.state.dialog {
            Some(Dialog::ConfirmExit { dont_ask: true, .. }) => {}
            other => panic!("Space on the checkbox should have ticked it, got {other:?}"),
        }

        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(yes),
            "Tab from the checkbox should focus Yes"
        );

        let _ = enter(&mut app, &ctx);
        assert!(app.state.dialog.is_none());
        assert!(
            app.state.exit_approved,
            "Enter on the focused Yes should approve the exit"
        );
        assert!(
            !app.state.settings.general.confirm_exit,
            "ticking the checkbox then Enter/Yes should have saved confirm_exit = false"
        );
        match crate::settings::load_from(&app.state.settings_location.as_ref().unwrap().file()) {
            crate::settings::LoadOutcome::Loaded(saved) => {
                assert!(
                    !saved.general.confirm_exit,
                    "the saved file should reflect confirm_exit = false"
                );
            }
            other => panic!("expected the settings file to have been saved, got {other:?}"),
        }
    }

    /// "Again with nothing running: Tab: No. Enter: the app keeps running
    /// and nothing is saved."
    #[test]
    fn close_nothing_running_tab_to_no_enter_keeps_running_and_saves_nothing() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: false,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        let no = no_id(&ctx);
        assert_eq!(focused(&ctx), Some(yes));

        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(no), "Tab from Yes should focus No");

        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the dialog"
        );
        assert!(
            !app.state.exit_approved,
            "Enter on the focused No must not approve the exit"
        );
        assert!(
            app.state.settings.general.confirm_exit,
            "nothing should have been saved - confirm_exit stays at its default"
        );
    }

    /// "Connect to server with the user name `bob`: Password is focused.
    /// Tab: OK. Tab: Cancel. Enter: the dialog closes and no new connection
    /// is attempted. Tab ten more times from a fresh dialog: the focus is
    /// always on one of its four controls."
    #[test]
    fn credentials_with_bob_tab_cycle_and_ten_more_tabs_stay_within_four_controls() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        // See `ConnectCounter`'s own doc comment: proves "no new connection
        // is attempted" below, not merely "the dialog closed" (which Cancel
        // and OK would both do).
        let connect_counter = ConnectCounter::default();
        app.state.net_backend = Arc::new(connect_counter.clone());

        app.state.dialog = Some(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Path(parse_unc(r"\\srv\share").unwrap()),
            user: "bob".to_string(),
            password: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let user_id = egui::Id::new("credentials_dialog").with("user");
        let password_id = egui::Id::new("credentials_dialog").with("password");
        assert_eq!(
            focused(&ctx),
            Some(password_id),
            "Password should be focused when the user name is already filled in"
        );

        let ok = ok_id(&ctx);
        let cancel = cancel_id(&ctx);
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(ok));
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(cancel));

        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter on the focused Cancel should have closed the dialog"
        );
        // `start_open`'s own connection attempt (`AppState::start_read`)
        // runs on a background worker thread, so a regression that ran OK
        // instead of Cancel might not have incremented `connect_counter`
        // yet right after `enter` returns - a few idle frames (with a short
        // sleep between them so that worker gets a chance to run) give such
        // a regression a real chance to show up before this asserts it
        // never did.
        for _ in 0..20 {
            let _ = idle(&mut app, &ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            connect_counter.calls(),
            0,
            "Enter on the focused Cancel must not attempt a new connection"
        );

        // A fresh dialog, then the full four-control cycle check plus ten
        // more Tabs.
        app.state.dialog = Some(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Path(parse_unc(r"\\srv\share").unwrap()),
            user: "bob".to_string(),
            password: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let ok = ok_id(&ctx);
        let cancel = cancel_id(&ctx);
        assert_full_tab_cycle(&mut app, &ctx, &[password_id, ok, cancel, user_id]);
        assert_ten_tabs_stay_within(&mut app, &ctx, &[password_id, ok, cancel, user_id]);
    }

    /// "Credentials with an empty user name: Tab goes User name, Password,
    /// Cancel (OK disabled), and Enter in a field does nothing."
    #[test]
    fn credentials_with_empty_user_name_tab_order_skips_disabled_ok() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Path(parse_unc(r"\\srv\share").unwrap()),
            user: String::new(),
            password: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let user_id = egui::Id::new("credentials_dialog").with("user");
        let password_id = egui::Id::new("credentials_dialog").with("password");
        let cancel = cancel_id(&ctx);
        assert_eq!(
            focused(&ctx),
            Some(user_id),
            "User name should be focused while it is empty"
        );

        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(password_id));
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(cancel),
            "Tab from Password should skip the disabled OK"
        );
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(user_id),
            "Tab from Cancel should wrap to User name"
        );

        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_some(),
            "Enter in a field with OK disabled must leave the dialog open"
        );
    }

    /// "An Error dialog: Tab focuses OK. Tab again: still OK. Enter: it
    /// closes."
    #[test]
    fn error_dialog_tab_focuses_ok_and_stays_there() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::Error {
            message: "boom".to_string(),
        });
        open_and_settle(&mut app, &ctx);
        assert_eq!(
            focused(&ctx),
            None,
            "F32.3: nothing is focused when an Error dialog opens"
        );

        let ok = ok_id(&ctx);
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(ok));
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(
            focused(&ctx),
            Some(ok),
            "Tab again should still focus the only control, OK"
        );

        let _ = enter(&mut app, &ctx);
        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the dialog"
        );
    }

    // ---- The full-cycle/wrap-around and ten-tabs checks, for every main
    // dialog that has more than one focusable control on its own (Error has
    // only one, already covered above). ----

    #[test]
    fn mkdir_dialog_full_tab_cycle_and_ten_tabs_stay_within_its_controls() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::MkDir {
            text: "readme".to_string(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");
        let order = [field_id, ok_id(&ctx), cancel_id(&ctx)];
        assert_full_tab_cycle(&mut app, &ctx, &order);
        assert_ten_tabs_stay_within(&mut app, &ctx, &order);
        drop(dir);
    }

    #[test]
    fn transfer_dialog_full_tab_cycle_and_ten_tabs_stay_within_its_controls() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::Transfer {
            kind: OpKind::Copy,
            sources: vec![dir.path().join("readme")],
            text: "dest".to_string(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let field_id = egui::Id::new("transfer_dialog").with("text_field");
        let order = [field_id, ok_id(&ctx), cancel_id(&ctx)];
        assert_full_tab_cycle(&mut app, &ctx, &order);
        assert_ten_tabs_stay_within(&mut app, &ctx, &order);
    }

    #[test]
    fn delete_dialog_full_tab_cycle_and_ten_tabs_stay_within_its_controls() {
        let (dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![dir.path().join("readme")],
            message: "Delete readme?".to_string(),
            permanent: false,
        });
        open_and_settle(&mut app, &ctx);
        let order = [yes_id(&ctx), no_id(&ctx), cancel_id(&ctx)];
        assert_full_tab_cycle(&mut app, &ctx, &order);
        assert_ten_tabs_stay_within(&mut app, &ctx, &order);
    }

    #[test]
    fn close_in_progress_full_tab_cycle_and_ten_tabs_stay_within_its_controls() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: true,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);
        let order = [no_id(&ctx), yes_id(&ctx)];
        assert_full_tab_cycle(&mut app, &ctx, &order);
        assert_ten_tabs_stay_within(&mut app, &ctx, &order);
    }

    #[test]
    fn close_nothing_running_full_tab_cycle_and_ten_tabs_stay_within_its_controls() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::ConfirmExit {
            in_progress: false,
            dont_ask: false,
        });
        open_and_settle(&mut app, &ctx);
        let yes = yes_id(&ctx);
        let no = no_id(&ctx);
        // The checkbox has no fixed id (it isn't a `DialogButton`) - find it
        // by moving focus there and back, the same rotation
        // `assert_full_tab_cycle` would apply starting from Yes.
        let _ = tab(&mut app, &ctx, true);
        let checkbox = focused(&ctx).expect("Shift+Tab from Yes should focus the checkbox");
        let _ = tab(&mut app, &ctx, false);
        assert_eq!(focused(&ctx), Some(yes), "sanity: back on Yes");

        let order = [yes, no, checkbox];
        assert_full_tab_cycle(&mut app, &ctx, &order);
        assert_ten_tabs_stay_within(&mut app, &ctx, &order);
    }

    #[test]
    fn credentials_dialog_full_tab_cycle_and_ten_tabs_stay_within_its_controls() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Path(parse_unc(r"\\srv\share").unwrap()),
            user: "bob".to_string(),
            password: String::new(),
            error: None,
        });
        open_and_settle(&mut app, &ctx);
        let user_id = egui::Id::new("credentials_dialog").with("user");
        let password_id = egui::Id::new("credentials_dialog").with("password");
        let order = [password_id, ok_id(&ctx), cancel_id(&ctx), user_id];
        assert_full_tab_cycle(&mut app, &ctx, &order);
        assert_ten_tabs_stay_within(&mut app, &ctx, &order);
    }

    /// 5.18 "Keyboard" step 3's fallback: with nothing registered under
    /// `dialogs::main_dialog_scope()` focused, Enter still follows the old
    /// default rule - a brand-new `egui::Context` has never run a pass when
    /// the dialog is set directly (no prior frame ever requested focus on
    /// anything), so `ctx.memory(|m| m.focused())` is `None` the one frame
    /// `handle_keyboard` reads it, before `dialogs::show` (later, same
    /// frame) ever requests focus on the dialog's own default button.
    #[test]
    fn enter_with_nothing_focused_keeps_the_old_default_rule() {
        {
            let (_dir, mut app) = app_rig();
            let ctx = egui::Context::default();
            app.state.dialog = Some(Dialog::ConfirmExit {
                in_progress: true,
                dont_ask: false,
            });
            let _ = enter(&mut app, &ctx);
            assert!(
                app.state.dialog.is_none(),
                "Enter should have closed the dialog"
            );
            assert!(
                !app.state.exit_approved,
                "the old default (No while an operation is running) must still apply"
            );
        }
        {
            let (dir, mut app) = app_rig();
            let readme = dir.path().join("readme");
            let ctx = egui::Context::default();
            // See `GatedTrasher`'s own doc comment: blocks the job so this
            // check can't race its background worker thread.
            let (gate, factory) = gated_trasher_factory();
            // See `GateGuard`'s own doc comment: declared after `app`, so it
            // drops (opening the gate) before `app` does, even if an
            // assertion below panics first.
            let _gate_guard = gate_guard(&gate);
            app.state.trasher_factory = factory;
            app.state.dialog = Some(Dialog::ConfirmDelete {
                sources: vec![readme.clone()],
                message: "Delete readme?".to_string(),
                permanent: false,
            });
            let _ = enter(&mut app, &ctx);
            assert!(
                app.state.dialog.is_none(),
                "Enter should have closed the dialog"
            );
            let queued_delete = app
                .state
                .ops
                .queued
                .iter()
                .any(|(_, meta)| meta.kind == OpKind::Delete)
                || app
                    .state
                    .ops
                    .running
                    .as_ref()
                    .is_some_and(|r| r.meta.kind == OpKind::Delete);
            assert!(
                queued_delete,
                "the old default (confirm) must still apply to every other dialog"
            );
            open_gate(&gate);
        }
    }

    /// F32.2: a Tab (or Shift+Tab) key press while a dialog is open asks for
    /// an immediate repaint, so the move egui applies (wrap-around, and
    /// every Shift+Tab) shows up without waiting for more input; an idle
    /// frame does not. Settled well past the modal's own fade-in
    /// (`Style::animation_time`, 0.2s default) and `CommanderApp::
    /// startup_frames` (3 frames) first, so neither is still asking for its
    /// own repaint by the time the checks below run.
    #[test]
    fn tab_press_while_a_dialog_is_open_requests_an_immediate_repaint() {
        let (_dir, mut app) = app_rig();
        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::Error {
            message: "boom".to_string(),
        });

        for i in 0..6 {
            let mut input = windowed_input();
            input.time = Some(f64::from(i) * 0.5);
            let mut out = ctx.run_ui(input, |ui| app.frame(ui));
            out.textures_delta.clear();
        }

        let mut idle_input = windowed_input();
        idle_input.time = Some(10.0);
        let mut idle_out = ctx.run_ui(idle_input, |ui| app.frame(ui));
        idle_out.textures_delta.clear();
        let idle_delay = idle_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            idle_delay > Duration::ZERO,
            "an idle frame should not ask for an immediate repaint, got {idle_delay:?}"
        );

        let mut tab_input = windowed_input();
        tab_input.time = Some(10.1);
        tab_input
            .events
            .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
        let mut tab_out = ctx.run_ui(tab_input, |ui| app.frame(ui));
        tab_out.textures_delta.clear();
        let tab_delay = tab_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert_eq!(
            tab_delay,
            Duration::ZERO,
            "a Tab press while a dialog is open should request an immediate repaint"
        );
    }
}

/// F6.1/F10 (T23, changed by T34): drives the real `handle_keyboard` (not
/// `AppState::dispatch` directly) through a headless `egui::Context`, the
/// same way `dialog_focus_tests` above does, to check the whole path end to
/// end: `map_key`'s Ctrl-only-Comma case, `handle_keyboard` now passing real
/// (not forced-`NONE`) modifiers through to it, and F10.7's "Settings cannot
/// be opened while a modal dialog is open" via a real key event rather than
/// `AppState::dispatch` directly.
///
/// T34 (F10): Settings moved out of `Dialog` into `AppState::settings_window`
/// and out of `handle_keyboard`'s dialog-open branch entirely - opening it no
/// longer touches `state.dialog` at all, so `handle_keyboard` takes the
/// "no dialog open" branch even while it's open (F10.2). Esc/Enter for
/// Settings itself are no longer wired here either: T35's `settings_view::
/// show_window` reads them from the Settings viewport's own input instead
/// (see `settings_window_tests` below for the Esc/OK coverage that replaces
/// this module's old `ctrl_comma_opens_settings_and_esc_closes_it_unchanged`
/// second half, and the F6.4 popup exception, both from before T34). The old
/// `ctrl_comma_closes_a_stray_panel_popup_when_settings_opens` test (a T23
/// fix-up for `handle_keyboard`'s now-removed F6.4 popup exception, which
/// only ever fired for `Dialog::Settings`) has no equivalent left to test
/// here for the same reason: nothing in this module's dialog-open branch
/// ever runs for Settings any more, so there is no stray-popup interaction
/// with it left in `ui/mod.rs` to protect (`settings_view::show_window`'s
/// own `egui::Popup::is_any_open` check, scoped to the Settings viewport, is
/// what replaces it).
#[cfg(test)]
mod settings_shortcut_tests {
    use super::*;
    use crate::app::{AppState, Dialog};
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// F10.1/F10.2: with no dialog open, Ctrl+, opens the Settings window
    /// (`settings_window`, not `state.dialog`) through the real
    /// `handle_keyboard`; a later ArrowDown still moves the panel cursor on
    /// the very next frame, since `handle_keyboard`'s dialog-open branch
    /// never engages for it (F10.2 - the main window keeps working).
    #[test]
    fn ctrl_comma_opens_the_settings_window_and_the_panel_keeps_taking_input() {
        let dir = tempfile::tempdir().unwrap();
        // At least one real entry below the `..` row, so ArrowDown from row 0
        // has somewhere to move the cursor to.
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);

        let ctx = egui::Context::default();

        // Frame 0: idle, matching the app's normal startup - no dialog,
        // nothing focused.
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Frame 1: Ctrl+, is pressed, with no dialog open yet. Uses
        // `Modifiers::CTRL | Modifiers::COMMAND`, not bare `Modifiers::CTRL`,
        // since that's what a real Windows Ctrl+, key event actually carries
        // (egui-winit mirrors ctrl into command on non-macOS platforms) - so
        // this pins the real-world modifier combination `map_key` must
        // handle via `matches_exact`, the same as `keys::tests::
        // ctrl_comma_opens_settings_with_mirrored_command_modifier`.
        // `handle_keyboard` should consume it via `map_key` and dispatch
        // `Command::OpenSettings`.
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(
            state.settings_window.is_some(),
            "Ctrl+, should have opened the Settings window"
        );
        assert!(
            state.dialog.is_none(),
            "F10: opening Settings must not touch the modal dialog slot"
        );

        // Frame 2: ArrowDown while the Settings window is (still) open must
        // still move the active panel's cursor (F10.2).
        let cursor_before = state.left.cursor;
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert_eq!(
            state.left.cursor,
            cursor_before + 1,
            "F10.2: the main window's panels keep taking keyboard input while \
             Settings is open"
        );
        assert!(
            state.settings_window.is_some(),
            "moving the panel cursor must not close the Settings window"
        );
    }

    /// F10.7: "Settings cannot be opened while a modal dialog is open."
    /// Unlike `tests/app.rs`'s `dispatch_is_ignored_while_a_dialog_is_open`
    /// (which drives `AppState::dispatch` directly and so only proves
    /// `dispatch`'s own dialog-open guard), this drives a real
    /// Ctrl+, key event through `handle_keyboard` itself while
    /// `Dialog::MkDir` is already open, checking the *other* code path that
    /// must also respect the rule: `handle_keyboard`'s dialog-open branch,
    /// which only ever consumes Enter/Esc and never even calls `map_key`
    /// while any dialog is open. Esc is then still Cancel for the
    /// already-open `MkDir` dialog, exactly as it would be had Ctrl+, never
    /// been pressed at all - Ctrl+, must be a complete no-op, not merely
    /// "does not replace" the dialog.
    #[test]
    fn ctrl_comma_does_nothing_while_another_dialog_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Ctrl+, while `Dialog::MkDir` is open must not open Settings, nor
        // touch the `MkDir` dialog in any other way.
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(
            matches!(state.dialog, Some(Dialog::MkDir { .. })),
            "Ctrl+, must not open Settings (or do anything else) while \
             another dialog is already open"
        );
        assert!(
            state.settings_window.is_none(),
            "F10.7: Ctrl+, must not open the Settings window while a modal \
             dialog is open"
        );

        // Esc still cancels the (unaffected) MkDir dialog afterwards.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(
            state.dialog.is_none(),
            "Esc should still cancel MkDir normally after the ignored Ctrl+,"
        );
    }
}

/// T35 (F10): drives the real [`CommanderApp::frame`] end to end - unlike
/// `settings_shortcut_tests` above (which only drives `handle_keyboard`
/// directly), these tests exercise `settings_view::show_window` too, so they
/// cover the whole path a real frame takes while the Settings window is
/// open: opening it, the main panels still taking input while it's open
/// (F10.2), and the window's own Esc/OK handling, read from its own input
/// (F10.4) - all through the same headless, embedded-viewport fallback
/// (`egui::Context::default()`) every other test in this crate uses
/// (DESIGN.md section 3: "Tests therefore exercise the same content in its
/// embedded form").
#[cfg(test)]
mod settings_window_tests {
    use super::*;
    use crate::app::AppState;
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting, the same as `ui/
    /// settings_view.rs`'s own `painted_text_color` test helper) - used here
    /// to find a button's clickable position without hard-coding window
    /// placement, which egui/eframe choose on its own.
    fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text))
    }

    fn app_over_one_dir() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        // At least one real entry below `..`, so ArrowDown from row 0 has
        // somewhere to move the cursor to.
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        (dir, CommanderApp::new(AppState::new(left, right)))
    }

    /// F10.2, driven through a real frame this time (`settings_shortcut_
    /// tests::ctrl_comma_opens_the_settings_window_and_the_panel_keeps_
    /// taking_input` above already covers the same thing through
    /// `handle_keyboard` alone): opening Settings and rendering
    /// `settings_view::show_window` on top of the main panels does not stop
    /// a later ArrowDown from moving the active panel's cursor.
    #[test]
    fn ctrl_comma_opens_settings_and_arrow_down_still_moves_the_cursor_through_a_real_frame() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.settings_window.is_some(),
            "Ctrl+, should have opened the Settings window"
        );

        let cursor_before = app.state.left.cursor;
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            app.state.left.cursor,
            cursor_before + 1,
            "F10.2: the main window's panels keep taking keyboard input \
             while Settings is open, even once settings_view::show_window \
             is actually rendering it every frame"
        );
        assert!(
            app.state.settings_window.is_some(),
            "moving the panel cursor must not close the Settings window"
        );
    }

    /// The T23-era test (`ctrl_comma_opens_settings_and_esc_closes_it_
    /// unchanged`, removed by T34 since Settings stopped being a modal
    /// dialog), updated for T35's real window: Esc, read from the Settings
    /// window's own input by `settings_view::show_window`, closes it without
    /// changing `AppState::settings` at all (F6.3/F10.4) - not just the
    /// theme (`theme_frame_tests::settings_dialog_cancel_restores_the_old_
    /// theme_atomically` covers that one specifically), every field.
    #[test]
    fn esc_closes_settings_without_changing_settings() {
        let (_dir, mut app) = app_over_one_dir();
        let original_settings = app.state.settings.clone();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.settings_window.is_some(),
            "Ctrl+, should have opened the Settings window"
        );

        // A second edit-bearing frame (the quick-search mode, unrelated to
        // theme), so this test also proves Esc drops a non-theme edit too.
        {
            let draft = app
                .state
                .settings_window
                .as_deref_mut()
                .expect("the Settings window should still be open");
            draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
        }
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_none(),
            "Esc pressed in the Settings window should close it (F10.4)"
        );
        assert_eq!(
            app.state.settings, original_settings,
            "Esc must drop the draft without changing the current settings \
             (F6.3/F10.4), including the quick-search mode edited above"
        );
        assert!(
            app.state.dialog.is_none(),
            "Settings never touches the modal dialog slot"
        );
    }

    /// OK, clicked for real on the Settings window's own "OK" button, saves
    /// the draft to a (temporary-directory) settings location and closes the
    /// window (F6.3/F6.5/F10.4) - the dedicated real-click counterpart to
    /// `theme_frame_tests`' `confirm_settings()`-direct-call tests, which are
    /// about F13's atomicity rather than the click/save mechanics.
    #[test]
    fn ok_click_saves_settings_and_closes_the_window() {
        let (_dir, mut app) = app_over_one_dir();
        let app_dir = tempfile::tempdir().unwrap();
        app.state.settings_location = Some(crate::settings::SettingsLocation::in_app_dir(
            app_dir.path().to_path_buf(),
        ));
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        // Frame 1: Ctrl+, opens the window - a brand-new embedded-fallback
        // `egui::Window` id's very first frame is egui's own disabled
        // sizing pass (see `ui::dialog_focus_tests`'s module doc comment for
        // the general mechanism), so it isn't interactive yet.
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(app.state.settings_window.is_some());

        // Edit the draft directly (a real quick-search-mode change, so the
        // saved file is checked against something other than the default),
        // then render one more, now-visible frame to learn the "OK"
        // button's painted rect.
        {
            let draft = app
                .state
                .settings_window
                .as_deref_mut()
                .expect("the Settings window should still be open");
            draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
        }
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let ok_rect =
            text_rect(&out, "OK").expect("the OK button should be visible by the second frame");
        out.textures_delta.clear();

        // Frame 3: click "OK".
        let mut out = ctx.run_ui(click_input(ok_rect.center()), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_none(),
            "clicking OK should have closed the Settings window"
        );
        assert_eq!(
            app.state.settings.quick_search.mode,
            crate::settings::MatchMode::Regex,
            "clicking OK should have saved the edited draft"
        );

        let loc = app
            .state
            .settings_location
            .as_ref()
            .expect("sanity: a settings location was set above");
        match crate::settings::load_from(&loc.file()) {
            crate::settings::LoadOutcome::Loaded(saved) => {
                assert_eq!(
                    saved.quick_search.mode,
                    crate::settings::MatchMode::Regex,
                    "the file written to the tempfile settings location \
                     should reflect the OK'd draft"
                );
            }
            other => panic!("expected the settings file to have been saved, got {other:?}"),
        }
    }

    /// MAJOR fix (T35 review): the `ViewportClass::EmbeddedWindow` fallback
    /// (F10.9 - what a headless `egui::Context::default()` always hits,
    /// since `embed_viewports()` defaults to `true`) draws the Settings
    /// window's content straight inside the *root* viewport's own
    /// `egui::Window`, not a separate one - so a close request reported on
    /// the ROOT viewport (`RawInput::viewports[ViewportId::ROOT]`, exactly
    /// what a real native close on the main window would look like) must
    /// never be misread by `settings_view::show_window` as a click on
    /// Settings' own close button, which this fallback doesn't even draw.
    /// Before the fix, `close_requested()` was read from whichever viewport
    /// happened to be current without checking `ViewportClass`, so this
    /// exact input silently ran `cancel_settings()` and dropped the draft.
    #[test]
    fn root_close_request_does_not_close_settings() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.settings_window.is_some(),
            "Ctrl+, should have opened the Settings window"
        );

        // A second edit-bearing frame, so a false "close" reading would
        // also be caught by a lost edit, not just `settings_window`
        // flipping to `None`.
        {
            let draft = app
                .state
                .settings_window
                .as_deref_mut()
                .expect("the Settings window should still be open");
            draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
        }
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        // Simulate the ROOT window itself being asked to close (e.g. the
        // OS close button) - exactly what egui-winit reports a real native
        // close request as, via `ViewportInfo::events`.
        let mut raw_input = windowed_input();
        raw_input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_some(),
            "a close request on the ROOT window must not be misread as a \
             click on Settings' own close button (F10.9's EmbeddedWindow \
             fallback draws no such button at all)"
        );
        assert_eq!(
            app.state
                .settings_window
                .as_deref()
                .expect("still open")
                .settings
                .quick_search
                .mode,
            crate::settings::MatchMode::Regex,
            "the draft edited above must survive the ROOT close request too"
        );
    }

    /// F10.4: "The window closes on OK ..., on Cancel, on Esc or Enter ...,
    /// and on the window's own close button." `ok_click_saves_settings_and_
    /// closes_the_window` above and `esc_closes_settings_without_changing_
    /// settings` cover OK and Esc; this is the dedicated real-click test for
    /// the "Cancel" button specifically - a different code path than Esc:
    /// `show_content`'s own `DialogOutcome::Cancel` (`button_outcome`),
    /// checked by `show_window` *before* it ever reads this viewport's own
    /// Enter/Esc/close-button input at all.
    #[test]
    fn cancel_click_closes_the_window_without_changing_settings() {
        let (_dir, mut app) = app_over_one_dir();
        let original_settings = app.state.settings.clone();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(app.state.settings_window.is_some());

        {
            let draft = app
                .state
                .settings_window
                .as_deref_mut()
                .expect("the Settings window should still be open");
            draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
        }
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let cancel_rect = text_rect(&out, "Cancel")
            .expect("the Cancel button should be visible by the second frame");
        out.textures_delta.clear();

        let mut out = ctx.run_ui(click_input(cancel_rect.center()), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_none(),
            "clicking Cancel should have closed the Settings window (F10.4)"
        );
        assert_eq!(
            app.state.settings, original_settings,
            "Cancel must drop the edited draft without changing settings \
             (F6.3/F10.4), the same as Esc/the close button"
        );
    }

    /// F6.4's popup exception, applied to `settings_view::show_window`'s own
    /// `popup_open` guard for the first time (every other Settings test
    /// above only covers the no-popup-open case): with a popup left open
    /// going into this frame (standing in for the theme combo or an open
    /// colour picker - opened here the same synthetic way
    /// `close_stray_popups_on_dialog_open_tests` above already uses for the
    /// equivalent modal-dialog exception, via `egui::Popup::open_id`
    /// directly rather than actually opening a combo box), Esc must be left
    /// for the popup - not close the Settings window. The real "which popup,
    /// opened how" manual check (Esc in an open colour picker closes only
    /// the picker) is left for the orchestrator per this task's own report,
    /// since a headless test can't drive the OS-level popup dismissal a real
    /// colour picker also depends on - this proves the `show_window`-level
    /// wiring the manual check exercises end to end.
    #[test]
    fn esc_does_not_close_settings_while_a_popup_is_open() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(app.state.settings_window.is_some());

        // A popup open going into the next frame.
        egui::Popup::open_id(&ctx, egui::Id::new("settings_popup_stand_in"));
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            egui::Popup::is_any_open(&ctx),
            "sanity: the stand-in popup should still be open"
        );

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_some(),
            "F6.4: Esc must be left for an open popup, not close the \
             Settings window, while one is open"
        );
    }

    /// Renders `settings_view::show_window` directly, bypassing
    /// `CommanderApp::frame`/`handle_keyboard` entirely - see
    /// `settings_focus_tests` below for why its own F32 tests need this
    /// instead of the full pipeline every other test in this module uses.
    fn render_window(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut palette::ThemeSync,
        input: egui::RawInput,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(input, |_ui| {
            settings_view::show_window(ctx, state, theme_sync);
        });
        out.textures_delta.clear();
        out
    }

    fn settings_rig(
        tab: crate::app::SettingsTab,
    ) -> (tempfile::TempDir, AppState, palette::ThemeSync) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        let mut draft_settings = state.settings.clone();
        // An observable edit, the same way `ok_click_saves_settings_and_
        // closes_the_window` above uses a quick-search-mode change, so OK
        // and Cancel can be told apart by more than just the window closing.
        draft_settings.quick_search.mode = crate::settings::MatchMode::Regex;
        state.settings_window = Some(Box::new(crate::app::SettingsDraft {
            settings: draft_settings,
            selected: crate::theme::ThemeSel::System,
            folder_text: String::new(),
            error: None,
            tab,
        }));
        (dir, state, palette::ThemeSync::new())
    }

    fn settings_button_id(ctx: &egui::Context, role: dialogs::DialogButton) -> egui::Id {
        dialogs::DialogButtons::load(ctx, settings_view::settings_buttons_scope())
            .0
            .into_iter()
            .find(|(_, b)| *b == role)
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("no {role:?} registered under settings_buttons_scope()"))
    }

    /// T109 (F32.7): "Settings on the `General` tab: Tab until Cancel is
    /// focused, then Enter: the window closes and the settings are
    /// unchanged. With the `On close` checkbox focused, Enter is OK."
    ///
    /// Driven directly through `settings_view::show_window`
    /// ([`render_window`]), not the full `CommanderApp::frame`/`handle_
    /// keyboard` pipeline every other test in this module uses: under the
    /// headless `ViewportClass::EmbeddedWindow` fallback every test here
    /// runs on, Settings' content shares the *same* `InputState` as the
    /// root viewport (`settings_viewport_isolation_tests`' own module doc
    /// comment) - a plain Enter sent through the full pipeline is consumed
    /// first by `handle_keyboard`'s ordinary panel handling (`Command::
    /// Enter`, mapped by `map_key`), so `show_window`'s own Enter handling
    /// would never even see it that way. Cancel's (and the checkbox's) focus
    /// is forced directly, the same way T46's own `layout_tests::
    /// tab_from_the_general_checkbox_moves_focus_to_ok` forces the
    /// checkbox's, rather than relying on real Tab presses: this harness's
    /// own `egui::Window` chrome (the `EmbeddedWindow` fallback's title bar)
    /// is a real, extra Tab stop ahead of Settings' own controls that a true
    /// separate OS window would never have, so a literal Tab-press count
    /// here would not mean anything comparable to the real app.
    #[cfg(test)]
    mod settings_focus_tests {
        use super::*;

        #[test]
        fn cancel_focused_enter_cancels_without_changing_settings() {
            let (_dir, mut state, mut theme_sync) = settings_rig(crate::app::SettingsTab::General);
            let original_settings = state.settings.clone();
            let ctx = egui::Context::default();

            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

            let cancel = settings_button_id(&ctx, dialogs::DialogButton::Cancel);
            ctx.memory_mut(|m| m.request_focus(cancel));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(cancel),
                "sanity: Cancel should be focused"
            );

            let mut enter_input = windowed_input();
            enter_input
                .events
                .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, enter_input);

            assert!(
                state.settings_window.is_none(),
                "Enter on the focused Cancel should have closed the window"
            );
            assert_eq!(
                state.settings, original_settings,
                "Cancel must drop the edited draft, unlike OK"
            );
        }

        #[test]
        fn checkbox_focused_enter_runs_ok() {
            let (_dir, mut state, mut theme_sync) = settings_rig(crate::app::SettingsTab::General);
            let ctx = egui::Context::default();

            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

            // With no settings location (`settings_rig` sets none), `General`'s
            // `Settings file` section is a single disabled field - so the `On
            // close` checkbox (`show_close_confirmation_section`, built right
            // before it) is the last *focusable* control before the bottom
            // bar. Forcing focus onto OK and then Shift+Tab-ing once reaches
            // it directly, the same "force, don't rely on a real click"
            // technique this module's own doc comment explains (a checkbox's
            // `Response` doesn't request focus on click the way a `TextEdit`
            // does, so clicking it does not actually focus it).
            let ok = settings_button_id(&ctx, dialogs::DialogButton::Ok);
            ctx.memory_mut(|m| m.request_focus(ok));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(ok),
                "sanity: OK should be focused"
            );

            let mut shift_tab_input = windowed_input();
            shift_tab_input.events.push(egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::SHIFT,
            });
            let _ = render_window(&ctx, &mut state, &mut theme_sync, shift_tab_input);
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            let checkbox = ctx
                .memory(|m| m.focused())
                .expect("Shift+Tab from OK should focus the On close checkbox");
            assert_ne!(checkbox, ok, "sanity: the checkbox isn't OK itself");

            let mut enter_input = windowed_input();
            enter_input
                .events
                .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, enter_input);

            assert!(
                state.settings_window.is_none(),
                "Enter with the checkbox (not Cancel) focused should have run OK"
            );
            assert_eq!(
                state.settings.quick_search.mode,
                crate::settings::MatchMode::Regex,
                "OK should have saved the edited draft"
            );
        }

        /// Reviewer finding, 3rd T109 fix round (F32.7 MINOR): the Settings
        /// window had the exact same stale-focus Enter race Finding 21/T112
        /// fixed for the main dialogs (`ui/mod.rs::handle_keyboard`), just
        /// never patched here - Tab and Enter landing in the very same
        /// input batch used to resolve Enter against the *pre-Tab* focus
        /// (OK), running OK's action (saving the edited draft) even though
        /// Tab had already moved focus to Cancel this same frame. OK is
        /// forced focused directly (this module's own doc comment explains
        /// why a real Tab-from-scratch count isn't used), then one single
        /// `render_window` call carries a real Tab press followed by a real
        /// Enter press, in that order, in one `RawInput` batch - mirroring
        /// `ui::dialog_tab_order_tests::same_batch_tab_then_enter_on_delete_
        /// dialog_does_not_delete`'s own combined-frame technique for the
        /// main dialogs.
        #[test]
        fn same_batch_tab_then_enter_defers_and_resolves_against_cancel_not_ok() {
            let (_dir, mut state, mut theme_sync) = settings_rig(crate::app::SettingsTab::General);
            let original_settings = state.settings.clone();
            let ctx = egui::Context::default();

            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

            let ok = settings_button_id(&ctx, dialogs::DialogButton::Ok);
            ctx.memory_mut(|m| m.request_focus(ok));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(ok),
                "sanity: OK should be focused"
            );

            // One single `RawInput` batch carries both the Tab and the
            // Enter key presses, in that order - the exact scenario the
            // reviewer described, with zero gap between the two keys.
            let mut combined_input = windowed_input();
            combined_input
                .events
                .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
            combined_input
                .events
                .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, combined_input);

            assert!(
                state.settings_window.is_some(),
                "the combined Tab+Enter frame must not resolve Enter against \
                 the stale pre-Tab focus (OK) - the window must still be open"
            );
            assert_eq!(
                state.settings, original_settings,
                "the combined Tab+Enter frame must not have run OK's action \
                 (saved the edited draft) either"
            );
            let cancel = settings_button_id(&ctx, dialogs::DialogButton::Cancel);
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(cancel),
                "the Tab from the combined frame should already have moved \
                 focus to Cancel"
            );

            // The deferred Enter resolves at the start of the next frame,
            // against the by-then-settled focus (Cancel).
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert!(
                state.settings_window.is_none(),
                "the deferred Enter should close the window, following Cancel"
            );
            assert_eq!(
                state.settings, original_settings,
                "Cancel must drop the edited draft, unlike OK"
            );
        }

        /// Reviewer finding, 4th T109 fix round (MINOR 3): `settings_pending_
        /// enter`'s own doc comment says `cancel_settings`/`confirm_settings`
        /// both clear it "on every outcome path", but had no test proving
        /// that clear specifically matters - this one mutation-tests it,
        /// mirroring `ui::dialog_tab_order_tests::stale_pending_enter_from_a_
        /// space_closed_dialog_does_not_leak_into_the_next_one`'s own
        /// technique. OK is forced focused, then one combined batch (Tab to
        /// Cancel, Enter deferred since Tab precedes it, Space pressing the
        /// now Tab-focused Cancel directly) closes the window via Cancel in
        /// the very same `render_window` call the deferral was set up in -
        /// since every test in this module drives `show_window` directly,
        /// bypassing `CommanderApp::frame` entirely, there is no other,
        /// separate "window isn't open" defensive clear (`ui/mod.rs::frame`'s
        /// own, right next to its `settings_view::show_window` call) that
        /// could paper over a missing clear here, unlike some of the main-
        /// dialog equivalents. A later, unrelated Settings session is then
        /// opened with no key pressed for it at all; without `cancel_
        /// settings`'s own clear, the leftover deferred flag would resolve
        /// against whatever this stale session left focused/registered,
        /// closing the brand new session on its very first frame.
        #[test]
        fn stale_settings_pending_enter_from_a_space_closed_window_does_not_leak_into_a_later_session(
        ) {
            let (_dir, mut state, mut theme_sync) = settings_rig(crate::app::SettingsTab::General);
            let ctx = egui::Context::default();

            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

            let ok = settings_button_id(&ctx, dialogs::DialogButton::Ok);
            ctx.memory_mut(|m| m.request_focus(ok));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(ok),
                "sanity: OK should be focused"
            );

            // One single `RawInput` batch carries the Tab, Enter and Space
            // key presses, in that order - Tab moves focus to Cancel (the
            // move applies within this same pass, like a main dialog's
            // plain Tab), Enter is deferred since Tab precedes it, and Space
            // presses the now-focused Cancel directly.
            let mut combined_input = windowed_input();
            combined_input
                .events
                .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
            combined_input
                .events
                .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
            combined_input
                .events
                .push(key_event(egui::Key::Space, egui::Modifiers::NONE));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, combined_input);

            assert!(
                state.settings_window.is_none(),
                "Space on the newly Tab-focused Cancel should have closed \
                 the window itself, not the deferred Enter"
            );

            // A later, unrelated Settings session opens - no key pressed for
            // it at all yet.
            let mut draft_settings = state.settings.clone();
            draft_settings.quick_search.mode = crate::settings::MatchMode::Regex;
            state.settings_window = Some(Box::new(crate::app::SettingsDraft {
                settings: draft_settings,
                selected: crate::theme::ThemeSel::System,
                folder_text: String::new(),
                error: None,
                tab: crate::app::SettingsTab::General,
            }));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

            assert!(
                state.settings_window.is_some(),
                "the new session must not resolve on its own - a stale \
                 pending Enter must not have leaked forward from the \
                 previous session"
            );

            // It still works normally: a real Esc closes it for real.
            let mut esc_input = windowed_input();
            esc_input
                .events
                .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, esc_input);
            assert!(
                state.settings_window.is_none(),
                "a real Esc on the new session should close it"
            );
        }

        /// F6.4, extended to Enter (`esc_does_not_close_settings_while_a_
        /// popup_is_open` above already covers Esc): with a popup left open
        /// going into this frame, Enter is left for the popup, not run OK -
        /// checked here through the direct `show_window` harness (not the
        /// full pipeline), since that is the only way this frame's Enter
        /// ever reaches `show_window`'s own popup-aware consumption at all
        /// (see this module's own doc comment).
        #[test]
        fn enter_does_not_run_ok_while_a_popup_is_open() {
            let (_dir, mut state, mut theme_sync) = settings_rig(crate::app::SettingsTab::General);
            let original_settings = state.settings.clone();
            let ctx = egui::Context::default();

            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());

            egui::Popup::open_id(&ctx, egui::Id::new("settings_popup_stand_in"));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert!(
                egui::Popup::is_any_open(&ctx),
                "sanity: the stand-in popup should still be open"
            );

            let mut enter_input = windowed_input();
            enter_input
                .events
                .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
            let _ = render_window(&ctx, &mut state, &mut theme_sync, enter_input);

            assert!(
                state.settings_window.is_some(),
                "F6.4: Enter must be left for an open popup, not run OK, while one is open"
            );
            assert_eq!(
                state.settings, original_settings,
                "OK must not have run while the popup was open"
            );
        }

        /// T109 (F32.7) reviewer finding: every test above drives
        /// `settings_view::show_window` directly (`render_window`),
        /// bypassing `CommanderApp::frame`/`handle_keyboard` and real Tab
        /// key presses entirely (this module's own doc comment explains
        /// why, for the `EmbeddedWindow` fallback every other test in this
        /// file uses). This test instead borrows `settings_viewport_
        /// isolation_tests::install_real_immediate_viewports`'s own
        /// technique (a real, separate `ViewportClass::Immediate` viewport,
        /// not sharing `InputState` with the root), so Tab and Enter can be
        /// sent as real key events through the *full* production pipeline
        /// and still land on Settings' own input - proving F32.7's "Tab to
        /// Cancel, Enter cancels" case end to end, not merely through
        /// `show_window` in isolation.
        #[test]
        fn real_viewport_tab_to_cancel_then_enter_cancels_through_the_full_pipeline() {
            use std::cell::RefCell;
            use std::rc::Rc;

            let (_dir, mut app) = app_over_one_dir();
            let ctx = egui::Context::default();

            ctx.set_embed_viewports(false);
            let next_child_events: Rc<RefCell<Vec<egui::Event>>> =
                Rc::new(RefCell::new(Vec::new()));
            let cancel_focused: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
            let renderer_events = Rc::clone(&next_child_events);
            let renderer_cancel_focused = Rc::clone(&cancel_focused);
            egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
                let egui::ImmediateViewport {
                    ids,
                    builder: _,
                    mut viewport_ui_cb,
                } = immediate_viewport;
                let mut input = egui::RawInput {
                    viewport_id: ids.this,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 640.0),
                    )),
                    focused: true,
                    ..Default::default()
                };
                input
                    .viewports
                    .insert(ids.this, egui::ViewportInfo::default());
                input.events = renderer_events.borrow_mut().drain(..).collect();
                let mut out = ctx.run_ui(input, |ui| {
                    viewport_ui_cb(ui);
                    // Still inside the Settings viewport's own pass here -
                    // `Context::end_pass` only pops the viewport stack back
                    // to the root after this closure returns - so this
                    // reads Settings' own focus (via its own `DialogButtons`
                    // registration, built this same pass), not the root's.
                    let focus =
                        dialogs::focused_button(ui.ctx(), settings_view::settings_buttons_scope());
                    *renderer_cancel_focused.borrow_mut() =
                        focus == Some(dialogs::DialogButton::Cancel);
                });
                out.textures_delta.clear();
            });

            // Opens Settings through the real Ctrl+, shortcut, then warms up
            // the viewport (an `egui::Window`/viewport's first pass is a
            // disabled sizing pass), the same way `settings_viewport_
            // isolation_tests::open_settings` does.
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
            let mut raw_input = windowed_input();
            raw_input.events.push(key_event(
                egui::Key::Comma,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            ));
            let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
            out.textures_delta.clear();
            assert!(
                app.state.settings_window.is_some(),
                "Ctrl+, should have opened the Settings window"
            );
            next_child_events.borrow_mut().clear();
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();

            let original_settings = app.state.settings.clone();
            {
                let draft = app
                    .state
                    .settings_window
                    .as_deref_mut()
                    .expect("the Settings window should still be open");
                draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
            }

            // Real Tab presses, sent only to the Settings viewport's own
            // input, until Cancel is focused - bounded well past any
            // plausible control count so a regression that breaks the Tab
            // cycle fails loudly instead of looping forever.
            let mut reached_cancel = false;
            for _ in 0..30 {
                *next_child_events.borrow_mut() =
                    vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)];
                let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
                out.textures_delta.clear();
                if *cancel_focused.borrow() {
                    reached_cancel = true;
                    break;
                }
            }
            assert!(
                reached_cancel,
                "real Tab presses sent to the Settings viewport should eventually focus Cancel"
            );

            *next_child_events.borrow_mut() =
                vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)];
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();

            assert!(
                app.state.settings_window.is_none(),
                "Enter on the focused Cancel, sent through the real Settings \
                 viewport's own input, should have closed the window"
            );
            assert_eq!(
                app.state.settings, original_settings,
                "Cancel must drop the edited draft, unlike OK"
            );
        }
    }
}

/// T35 review, MINOR: every test above (and everywhere else in this file)
/// runs the Settings window through `ViewportClass::EmbeddedWindow`
/// (`egui::Context::default()`'s `embed_viewports()` defaults to `true`),
/// where `settings_view::show_window`'s callback runs *inside the root
/// viewport's own pass* - so it shares the root's `InputState` outright,
/// rather than merely "behaving as if" isolated by construction. That is
/// good enough to prove F10.2's outward behaviour, but not to prove the
/// underlying per-viewport input separation DESIGN.md 5.4 and section 3
/// ("keyboard separation between windows comes for free") actually rely on.
///
/// egui 0.36.2 exposes that machinery to a backend/integration -
/// `Context::set_embed_viewports(false)` plus `Context::
/// set_immediate_viewport_renderer` - and nothing stops a test from being
/// that integration. `install_real_immediate_viewports` below installs a
/// renderer modeled on eframe's own `render_immediate_viewport`
/// (`eframe::native::wgpu_integration`, `render_immediate_viewport`,
/// roughly lines 1139-1203 of 0.36.2's `wgpu_integration.rs`): it hands
/// `settings_view::show_window`'s viewport callback a `RawInput` scoped to
/// the Settings viewport's own id via a real, nested `ctx.run_ui` call, the
/// same as a real multi-window backend would, giving the Settings window a
/// genuinely separate `InputState`/`Memory::viewport_id` from the root for
/// the rest of these tests to prove isolation against.
#[cfg(test)]
mod settings_viewport_isolation_tests {
    use super::*;
    use crate::app::AppState;
    use crate::panel::PanelState;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn app_over_one_dir() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        (dir, CommanderApp::new(AppState::new(left, right)))
    }

    /// Installs a real per-viewport immediate-viewport renderer on `ctx`
    /// (see this module's own doc comment) and returns the `Rc<RefCell<Vec
    /// <egui::Event>>>` a test uses to hand the *next* Settings-viewport
    /// pass its own events - read and cleared exactly once per pass, the
    /// same way a real backend's per-window event queue would be drained by
    /// `egui_winit::State::take_egui_input`. Events left in the root
    /// `RawInput` passed to `ctx.run_ui` for the outer (root) pass are, by
    /// construction, never seen by this renderer at all: they go straight
    /// to the root viewport's own `InputState`, exactly as they would on a
    /// real multi-window backend.
    fn install_real_immediate_viewports(ctx: &egui::Context) -> Rc<RefCell<Vec<egui::Event>>> {
        ctx.set_embed_viewports(false);
        let next_child_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
        let renderer_events = Rc::clone(&next_child_events);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 640.0),
                )),
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .insert(ids.this, egui::ViewportInfo::default());
            input.events = renderer_events.borrow_mut().drain(..).collect();
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });
        next_child_events
    }

    /// Opens the Settings window through a real (non-embedded) immediate
    /// viewport, warming it up (an `egui::Window`/viewport's very first
    /// pass is a disabled sizing pass) so later frames are interactive.
    fn open_settings(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        next_child_events: &Rc<RefCell<Vec<egui::Event>>>,
    ) {
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.settings_window.is_some(),
            "Ctrl+, should have opened the Settings window"
        );

        // A second, now-interactive pass through the Settings viewport, no
        // events on either side.
        next_child_events.borrow_mut().clear();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
    }

    /// ArrowDown and Delete, sent only to the Settings viewport's own input
    /// (never to the root's), leave the active panel's cursor and marked
    /// set exactly as they were - proving the isolation is real, not just
    /// "there happened to be no event to misroute" (the embedded-fallback
    /// tests above can't tell the difference, since they never give the
    /// root any competing input to begin with).
    #[test]
    fn settings_viewport_arrow_and_delete_do_not_reach_the_main_panel() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();
        let next_child_events = install_real_immediate_viewports(&ctx);
        open_settings(&ctx, &mut app, &next_child_events);

        let cursor_before = app.state.left.cursor;

        *next_child_events.borrow_mut() = vec![
            key_event(egui::Key::ArrowDown, egui::Modifiers::NONE),
            key_event(egui::Key::Delete, egui::Modifiers::NONE),
        ];
        // The root pass itself gets no events at all this frame.
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            app.state.left.cursor, cursor_before,
            "ArrowDown sent only to the Settings viewport must not move \
             the main panel's cursor"
        );
        assert!(
            app.state.dialog.is_none(),
            "Delete sent only to the Settings viewport must not open the \
             main window's Delete confirmation dialog"
        );
        assert!(
            app.state.settings_window.is_some(),
            "the Settings window should still be open"
        );
    }

    /// Enter, sent only to the Settings viewport's own input, runs
    /// Settings' own OK (closes it, saves the edited draft) - the positive
    /// counterpart to the isolation test above, proving events sent to the
    /// Settings viewport's own `RawInput` genuinely do reach it.
    #[test]
    fn enter_sent_only_to_the_settings_viewport_runs_its_own_ok() {
        let (_dir, mut app) = app_over_one_dir();
        let app_dir = tempfile::tempdir().unwrap();
        app.state.settings_location = Some(crate::settings::SettingsLocation::in_app_dir(
            app_dir.path().to_path_buf(),
        ));
        let ctx = egui::Context::default();
        let next_child_events = install_real_immediate_viewports(&ctx);
        open_settings(&ctx, &mut app, &next_child_events);

        {
            let draft = app
                .state
                .settings_window
                .as_deref_mut()
                .expect("the Settings window should still be open");
            draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
        }

        *next_child_events.borrow_mut() = vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)];
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_none(),
            "Enter sent to the Settings viewport's own input should have \
             run Settings' own OK and closed it"
        );
        assert_eq!(
            app.state.settings.quick_search.mode,
            crate::settings::MatchMode::Regex,
            "OK should have saved the edited draft"
        );
    }

    /// Esc, sent only to the ROOT viewport's own input (never to the
    /// Settings viewport's), does not close Settings - the genuine,
    /// real-viewport counterpart to `settings_window_tests::
    /// root_close_request_does_not_close_settings`, which covers the
    /// `EmbeddedWindow` fallback's `ViewportEvent::Close` reading; this one
    /// covers the same misrouting risk for a plain key, under a real
    /// separate `InputState` rather than a shared one.
    #[test]
    fn esc_sent_only_to_the_root_viewport_does_not_close_settings() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();
        let next_child_events = install_real_immediate_viewports(&ctx);
        open_settings(&ctx, &mut app, &next_child_events);

        // The Settings viewport gets no events this frame; only the root
        // does.
        next_child_events.borrow_mut().clear();
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_some(),
            "Esc sent only to the ROOT viewport must not close Settings"
        );
    }

    /// A variant of `install_real_immediate_viewports` that also lets a test
    /// deliver a `ViewportEvent` (e.g. `Close`) on the Settings viewport's
    /// own `ViewportInfo`, rather than only plain key/text `Event`s -
    /// needed for `close_event_on_the_settings_viewport_itself_closes_it_
    /// as_cancel` below, the genuine real-viewport counterpart to
    /// `settings_window_tests::root_close_request_does_not_close_settings`
    /// (which only proves the *negative*, that a close read on the wrong -
    /// root - viewport under the `EmbeddedWindow` fallback must not be
    /// misread as Settings' own close button). This proves the *positive*:
    /// under a real, separate `ViewportClass::Immediate` viewport, where
    /// `settings_view::show_window` does read `close_requested()` (its own
    /// doc comment: only for `Immediate`/`Deferred`), a close event actually
    /// delivered on the Settings viewport's own input reaches that read and
    /// runs `cancel_settings()`.
    type EventQueue = Rc<RefCell<Vec<egui::Event>>>;
    type ViewportEventQueue = Rc<RefCell<Vec<egui::ViewportEvent>>>;

    fn install_real_immediate_viewports_with_close(
        ctx: &egui::Context,
    ) -> (EventQueue, ViewportEventQueue) {
        ctx.set_embed_viewports(false);
        let next_child_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
        let next_child_viewport_events: Rc<RefCell<Vec<egui::ViewportEvent>>> =
            Rc::new(RefCell::new(Vec::new()));
        let renderer_events = Rc::clone(&next_child_events);
        let renderer_viewport_events = Rc::clone(&next_child_viewport_events);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 640.0),
                )),
                focused: true,
                ..Default::default()
            };
            input.viewports.insert(
                ids.this,
                egui::ViewportInfo {
                    events: renderer_viewport_events.borrow_mut().drain(..).collect(),
                    ..Default::default()
                },
            );
            input.events = renderer_events.borrow_mut().drain(..).collect();
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });
        (next_child_events, next_child_viewport_events)
    }

    /// F10.4's close-button rule ("acts exactly as Cancel: the draft is
    /// dropped, the theme is restored and nothing is written"), proven under
    /// a real, separate immediate viewport this time (see this test's own
    /// helper's doc comment for how this differs from `settings_window_
    /// tests::root_close_request_does_not_close_settings`): a
    /// `ViewportEvent::Close` delivered on the Settings viewport's own
    /// `ViewportInfo` (not the root's) closes it and drops the edited draft,
    /// exactly as a real native close button would.
    #[test]
    fn close_event_on_the_settings_viewport_itself_closes_it_as_cancel() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();
        let (next_child_events, next_child_viewport_events) =
            install_real_immediate_viewports_with_close(&ctx);
        open_settings(&ctx, &mut app, &next_child_events);

        let original_settings = app.state.settings.clone();
        {
            let draft = app
                .state
                .settings_window
                .as_deref_mut()
                .expect("the Settings window should still be open");
            draft.settings.quick_search.mode = crate::settings::MatchMode::Regex;
        }

        *next_child_viewport_events.borrow_mut() = vec![egui::ViewportEvent::Close];
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.settings_window.is_none(),
            "a close event delivered on the Settings viewport's own input \
             should act as Cancel and close it (F10.4)"
        );
        assert_eq!(
            app.state.settings, original_settings,
            "Cancel via the close button must drop the edited draft, not \
             save it"
        );
    }

    /// F10.1: title `Settings`, initial inner size 560x640, minimum
    /// 420x360, and no window level (an ordinary top-level window, not
    /// always-on-top) - checked directly against the `ViewportBuilder`
    /// `settings_view::show_window` hands egui, via `FullOutput::
    /// viewport_output`'s per-viewport `builder` field. This needs the real,
    /// non-embedded immediate-viewport machinery this module installs, not
    /// the plain `egui::Context::default()` every other Settings test uses:
    /// under the `EmbeddedWindow` fallback, `Context::show_viewport_
    /// immediate` never registers a real `self.viewports` entry at all (it
    /// falls straight through to `show_embedded_viewport`, an ordinary
    /// `egui::Window`), so `viewport_output` would never contain a
    /// "settings_window" entry to inspect there. Everything else F10.1 asks
    /// for (a real, separate, movable/resizable OS window with its own
    /// taskbar button that can go behind the main window) is a manual check
    /// (DESIGN.md T35's own task line) - this is the part of F10.1 that is a
    /// plain code fact and needs no real window to prove.
    #[test]
    fn viewport_builder_matches_f10_1_size_title_and_level() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();
        let next_child_events = install_real_immediate_viewports(&ctx);
        open_settings(&ctx, &mut app, &next_child_events);

        next_child_events.borrow_mut().clear();
        let out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));

        let viewport_id = egui::ViewportId::from_hash_of("settings_window");
        let viewport_output = out
            .viewport_output
            .get(&viewport_id)
            .expect("settings_view::show_window should have shown its own viewport this frame");
        let builder = &viewport_output.builder;

        assert_eq!(
            builder.title.as_deref(),
            Some("Settings"),
            "F10.1: the window's title must be exactly \"Settings\""
        );
        assert_eq!(
            builder.inner_size,
            Some(egui::vec2(560.0, 640.0)),
            "F10.1: the window's initial size must be 560x640 logical pixels"
        );
        assert_eq!(
            builder.min_inner_size,
            Some(egui::vec2(420.0, 360.0)),
            "F10.1: the window's minimum size must be 420x360 logical pixels"
        );
        assert_eq!(
            builder.window_level, None,
            "F10.1: Settings must be an ordinary top-level window - no \
             window level set (e.g. not always-on-top)"
        );
    }

    /// F10.3's UI-facing half, on top of `tests/app.rs::
    /// f10_3_opening_settings_again_keeps_the_draft_and_requests_focus`
    /// (which only proves `AppState::dispatch` sets `settings_focus_request`;
    /// `AppState` alone has no `egui::Context` to send a viewport command
    /// through): a second Ctrl+, while Settings is already open must, within
    /// that very frame, make `settings_view::show_window` notice the flag,
    /// clear it (DESIGN.md 5.4 "Windows": "send `ViewportCommand::Focus` to
    /// that viewport ... and clear the flag" - the one and only place that
    /// does, so it never leaks into a later frame) and send
    /// `ViewportCommand::Focus` to the Settings viewport, read back here via
    /// `FullOutput::viewport_output`'s per-viewport `commands`. Like the test
    /// above, this needs the real, non-embedded immediate-viewport machinery
    /// (`viewport_output` has no entry for Settings at all under the
    /// `EmbeddedWindow` fallback - see that test's doc comment).
    #[test]
    fn second_open_clears_the_focus_request_and_sends_a_focus_command() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();
        let next_child_events = install_real_immediate_viewports(&ctx);
        open_settings(&ctx, &mut app, &next_child_events);

        // A second Ctrl+,, still through the real `handle_keyboard` ->
        // `AppState::dispatch` path, sets `settings_focus_request` earlier
        // in this same frame; `settings_view::show_window`, called later in
        // the same `CommanderApp::frame`, is what reacts to it. The Settings
        // viewport's own (nested) pass gets no events this frame either -
        // only the root's Ctrl+, matters here.
        next_child_events.borrow_mut().clear();
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::Comma,
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        ));
        let out = ctx.run_ui(raw_input, |ui| app.frame(ui));

        assert!(
            !app.state.settings_focus_request,
            "show_window should have cleared settings_focus_request once it \
             acted on it, this same frame"
        );
        assert!(
            app.state.settings_window.is_some(),
            "the draft must still be open (and kept) after the second open"
        );

        let viewport_id = egui::ViewportId::from_hash_of("settings_window");
        let viewport_output = out
            .viewport_output
            .get(&viewport_id)
            .expect("the Settings viewport should have been shown this frame");
        assert!(
            viewport_output
                .commands
                .contains(&egui::ViewportCommand::Focus),
            "F10.3: a second OpenSettings should send ViewportCommand::Focus \
             to the Settings viewport, to bring it to the front"
        );
    }
}

/// F7/T24: drives the real `handle_keyboard` through a headless
/// `egui::Context`, the same way `settings_shortcut_tests` does, to check
/// the Shift+arrow wiring end to end: `map_key`'s new Select* mappings,
/// `handle_keyboard` reading `input.modifiers.shift` each frame (via
/// `egui::Event::ModifiersChanged`, which is how a real winit integration
/// reports modifier changes - not each key event's own `modifiers` field,
/// which egui's `InputState` never folds into `input.modifiers` on its
/// own), and `AppState::end_shift_sweep` actually being called on a frame
/// where Shift is not held, even with no command dispatched that frame.
#[cfg(test)]
mod shift_sweep_keyboard_tests {
    use super::*;
    use crate::app::{AppState, Dialog};
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Builds a state whose left (active) panel matches DESIGN.md F7.5's
    /// exact fixture: rows `0:[..] 1:a 2:b 3:c 4:d`.
    fn f7_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c", "d"] {
            std::fs::File::create(left_dir.path().join(name)).unwrap();
        }
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (left_dir, right_dir, AppState::new(left, right))
    }

    /// Two Shift+Down key presses while Shift stays held (no
    /// `ModifiersChanged` in between, exactly like two key-repeat/press
    /// events during one real held-Shift gesture) are one sweep: `a` and
    /// `b` end up marked and the cursor lands on 3 (F7.5's first example,
    /// driven through the real keyboard path this time).
    #[test]
    fn shift_down_twice_while_held_marks_a_and_b() {
        let (_left_dir, _right_dir, mut state) = f7_state();
        state.left.cursor = 1;

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Frame 1: Shift goes down alongside the first ArrowDown.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(state.left.is_marked(1), "a should be marked after frame 1");
        assert_eq!(state.left.cursor, 2);

        // Frame 2: Shift is still held (no `ModifiersChanged` this frame -
        // `InputState::modifiers` is sticky across frames, matching a real
        // winit integration), second ArrowDown.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(state.left.is_marked(1), "a");
        assert!(state.left.is_marked(2), "b");
        assert_eq!(state.left.cursor, 3);
    }

    /// Section 5.2's "Keyboard (F6-F8)" step 1: releasing Shift ends the
    /// sweep even on a frame that dispatches no command at all - here, a
    /// frame with no key events whatsoever, just the modifier release.
    /// Starting a fresh Shift+Down sweep afterward, from the very row the
    /// previous sweep marked, must then recompute `s` from that row's
    /// current mark (now marked, so `s = false`), not reuse the previous
    /// sweep's `s = true`.
    #[test]
    fn releasing_shift_with_no_command_still_ends_the_sweep() {
        let (_left_dir, _right_dir, mut state) = f7_state();
        state.left.cursor = 1;

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // Frame 1: Shift+Down marks `a` and starts the sweep.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(state.left.is_marked(1));
        assert_eq!(state.left.cursor, 2);

        // Frame 2: Shift is released, with no key event alongside it at
        // all - `handle_keyboard`'s per-frame "Shift not held" check must
        // still fire and end the sweep.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        // Frame 3: the cursor moves back onto the now-marked row 1 (without
        // Shift, e.g. the mouse or a plain arrow key - simulated directly
        // here), then a brand-new Shift+Down sweep starts from it.
        state.left.cursor = 1;
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            !state.left.is_marked(1),
            "the sweep must have been ended by the shift-released frame (even \
             though it dispatched no command), so this new Shift+Down \
             recomputes s fresh (row 1 is marked, so s = false) instead of \
             reusing the previous sweep's s = true"
        );
    }

    /// F7.8: `Select*` commands are ignored while a dialog is open, the same
    /// as every other command - checked here through the real
    /// `handle_keyboard` dialog-open branch (which only ever consumes
    /// Enter/Esc while a dialog is open, never reaching `map_key` at all).
    #[test]
    fn shift_down_does_nothing_while_a_dialog_is_open() {
        let (_left_dir, _right_dir, mut state) = f7_state();
        state.left.cursor = 1;
        state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert_eq!(state.left.cursor, 1, "cursor must not move");
        assert!(!state.left.is_marked(1));
    }
}

/// T32/F13.4: proves `handle_keyboard`'s `current_pass_index() > 0` early
/// return actually suppresses something, unlike `shift_sweep_keyboard_tests`'
/// `shift_down_twice_while_held_marks_a_and_b` (with a theme-change frame
/// grafted on, in `theme_frame_tests`) - a real `ThemeSync`-triggered repeat
/// pass never carries a new key event of its own (`RawInput::take` hands
/// this frame's events only to a pass's first run), so those tests still
/// pass even with the guard deleted; there is normally nothing for it to
/// suppress. The test below manufactures a repeat pass that *does* carry a
/// key event - something a real repeat pass never actually does today, but
/// exactly the situation the guard defends `AppState` against - so it fails
/// if `if ctx.current_pass_index() > 0 { return; }` is removed from
/// `handle_keyboard`.
#[cfg(test)]
mod handle_keyboard_repeat_pass_tests {
    use super::*;
    use crate::app::AppState;
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    #[test]
    fn repeat_pass_guard_suppresses_key_event_processing() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(left_dir.path().join("a")).unwrap();
        std::fs::File::create(left_dir.path().join("b")).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.cursor = 0;

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            if ctx.current_pass_index() == 0 {
                // Pass 0: force a real repeat pass, exactly like a theme
                // change would via `ThemeSync`.
                ctx.request_discard("force a repeat pass for this test");
                return;
            }
            // Pass 1 (the repeat pass): manually inject a fresh `ArrowDown`
            // key event straight into `ctx`'s input queue - a real repeat
            // pass never has one of its own (see the module doc comment
            // above) - then run the real dispatcher on it.
            ctx.input_mut(|i| {
                i.events.push(egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            });
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "sanity: the discard was actually honoured"
        );
        assert_eq!(
            state.left.cursor, 0,
            "the current_pass_index() > 0 guard should have suppressed this \
             manually injected key event on the repeat pass"
        );
    }
}

/// T27 (F8): drives the real `handle_keyboard` through a headless
/// `egui::Context`, the same way `shift_sweep_keyboard_tests`/
/// `settings_shortcut_tests` above do, to check DESIGN.md section 5.2's
/// "Keyboard (F6-F8)" Alt-arming/text-routing algorithm end to end - the
/// five cases the task names.
#[cfg(test)]
mod quick_search_keyboard_tests {
    use super::*;
    use crate::app::{AppState, QuickSearch, SearchStatus};
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A left (active) panel with one file whose name starts with `c`
    /// (rows `0:[..] 1:cats.txt`), so a query of `c` in the default Prefix
    /// mode has a real match to move the cursor onto - just enough fixture
    /// for these tests to exercise the real `AppState::dispatch`/
    /// `quick_search_apply` path, not only `handle_keyboard`'s own event
    /// bookkeeping.
    fn search_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(left_dir.path().join("cats.txt")).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (left_dir, right_dir, AppState::new(left, right))
    }

    /// (a) An Alt+C key event plus a `Text("č")` event opens the search
    /// with query `č` - the real `Event::Text` character, not `c`, which
    /// `alt_fallback_char(Key::C)` would *also* produce (it only ever maps
    /// `A`-`Z` to their plain ASCII lowercase form), so this proves the real
    /// text event actually took priority over the fallback rather than
    /// merely happening to agree with it.
    #[test]
    fn alt_c_with_text_event_opens_search_with_c() {
        let (_left_dir, _right_dir, mut state) = search_state();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::C, egui::Modifiers::ALT));
        raw_input.events.push(egui::Event::Text("č".to_string()));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        let search = state.search.expect("Alt+C should have opened the search");
        assert_eq!(search.query, "č");
    }

    /// (b) Alt+C with no accompanying text event uses `alt_fallback_char`
    /// instead - still ending up with query `c`, this time via the
    /// fallback derivation from `Key::C` itself rather than an
    /// `Event::Text`.
    #[test]
    fn alt_c_with_no_text_event_uses_the_fallback() {
        let (_left_dir, _right_dir, mut state) = search_state();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::C, egui::Modifiers::ALT));
        // Deliberately no `Event::Text` this frame - some platforms send
        // none at all for an Alt-held combination.
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        let search = state
            .search
            .expect("Alt+C should have opened the search via the fallback");
        assert_eq!(search.query, "c");
    }

    /// (c) Space while the search is open adds a space to the query and
    /// does not toggle a mark on the cursor row (F8.2) - unlike a plain
    /// Space with no search open, which `map_key` maps to
    /// `Command::ToggleMark`. The cursor is moved onto the real file first
    /// (not left on `..`, whose mark `PanelState::set_mark_at` always
    /// ignores regardless - see its own doc comment - which would make the
    /// "does not mark" half of this assertion trivially true either way).
    #[test]
    fn space_while_open_adds_to_query_and_does_not_mark() {
        let (_left_dir, _right_dir, mut state) = search_state();
        state.left.cursor = 1; // off `..`, onto `cats.txt`
        state.search = Some(QuickSearch {
            query: "c".to_string(),
            status: SearchStatus::Found,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Space, egui::Modifiers::NONE));
        raw_input.events.push(egui::Event::Text(" ".to_string()));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        let search = state.search.expect("the search should still be open");
        assert_eq!(search.query, "c ");
        assert!(
            !state.left.is_marked(1),
            "Space must not toggle a mark while the search is open"
        );
    }

    /// (d) Backspace with an empty query does not change directory (F8.8:
    /// it never falls through to `GoUp`, even though the two share a
    /// physical key).
    #[test]
    fn backspace_with_empty_query_does_not_go_up() {
        let (left_dir, _right_dir, mut state) = search_state();
        state.search = Some(QuickSearch {
            query: String::new(),
            status: SearchStatus::Empty,
        });
        let path_before = state.left.path.clone();
        assert_eq!(path_before, left_dir.path());

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Backspace, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert_eq!(
            state.left.path, path_before,
            "Backspace on an empty query must never go to the parent directory"
        );
        assert!(
            state.search.is_some(),
            "the search must stay open, not fall through to GoUp/close"
        );
    }

    /// (e) An Alt+F4 key event starts nothing: `Key::F4` has no
    /// `alt_fallback_char`, so no search opens (F8.1's "Alt with a key that
    /// produces no character ... starts nothing and keeps its normal
    /// meaning"). Actually closing the window on Alt+F4 is native OS/winit
    /// behaviour outside of `AppState`'s own command dispatch (see
    /// `handle_keyboard`'s own doc comment) and cannot be exercised by a
    /// headless `egui::Context` - this only checks the one thing under this
    /// crate's control, that quick search does not start (the manual
    /// "Alt+F4 still closes the window" check is left for the orchestrator
    /// to run by hand, per Q26).
    #[test]
    fn alt_f4_starts_nothing() {
        let (_left_dir, _right_dir, mut state) = search_state();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::F4, egui::Modifiers::ALT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.search.is_none(),
            "Alt+F4 must not start a quick search"
        );
    }

    /// (e2) An Alt+Space key event (plus its own `Text(" ")` event, matching
    /// real egui/winit behaviour) also starts nothing: `Key::Space` is
    /// explicitly excluded from arming (see `handle_keyboard`'s own comment
    /// on that exclusion), so neither the key event nor the text event is
    /// consumed here - both are left for Windows to handle as the native
    /// system-menu shortcut (the same can't-be-overridden-without-unsafe-
    /// Win32-hooking situation as Alt+F4 above, and likewise not exercisable
    /// by a headless `egui::Context`; the manual "Alt+Space still opens only
    /// the native system menu, with no quick search stacked on top" check is
    /// left for the orchestrator to run by hand). Before this exclusion
    /// existed, arming on Space and then reading its `Text(" ")` would have
    /// opened a search with a literal-space query that can never match a
    /// real file name. This also checks, from *inside* the `run_ui` closure
    /// (egui's input queue does not survive past `run_ui` returning), that
    /// both the `Event::Key` and the `Event::Text(" ")` are still sitting
    /// unconsumed in `ctx.input(...).events` afterwards - proving the fix's
    /// actual mechanism (leaving the events alone for Windows/winit), not
    /// just its `AppState`-visible effect.
    #[test]
    fn alt_space_starts_nothing() {
        let (_left_dir, _right_dir, mut state) = search_state();
        state.left.cursor = 1; // off `..`, onto `cats.txt` - see (c) above for
                               // why this matters for the mark assertion

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Space, egui::Modifiers::ALT));
        raw_input.events.push(egui::Event::Text(" ".to_string()));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);

            ctx.input(|input| {
                assert_eq!(
                    input.events.len(),
                    2,
                    "both the Alt+Space key event and its Text(\" \") event \
                     must be left unconsumed for Windows/winit"
                );
                assert!(
                    matches!(
                        &input.events[0],
                        egui::Event::Key {
                            key: egui::Key::Space,
                            modifiers,
                            ..
                        } if modifiers.alt
                    ),
                    "the Alt+Space key event must still be in the queue"
                );
                assert!(
                    matches!(&input.events[1], egui::Event::Text(t) if t == " "),
                    "the Text(\" \") event must still be in the queue"
                );
            });
        });
        out.textures_delta.clear();

        assert!(
            state.search.is_none(),
            "Alt+Space must not start a quick search"
        );
        assert!(
            !state.left.is_marked(1),
            "Alt+Space must not toggle a mark either"
        );
    }

    /// Q26: AltGr is reported as Ctrl+Alt on Windows. A key press with both
    /// held while the search is closed must not arm a quick search - the
    /// `modifiers.alt && !modifiers.ctrl` guard in `handle_keyboard` exists
    /// precisely so typing `[`, `\` or `$` on a Slovak/Czech layout never
    /// starts one by accident (DESIGN.md's Q26). `map_key` also has no
    /// mapping for Ctrl+Alt+OpenBracket, so the key event is simply left
    /// unconsumed for egui/the OS, same as any other unmapped combination.
    #[test]
    fn ctrl_alt_key_press_does_not_arm_a_search_altgr_simulation() {
        let (_left_dir, _right_dir, mut state) = search_state();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::OpenBracket,
            egui::Modifiers::ALT | egui::Modifiers::CTRL,
        ));
        raw_input.events.push(egui::Event::Text("[".to_string()));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.search.is_none(),
            "AltGr (Ctrl+Alt on Windows) must never arm/open a quick search"
        );
    }

    /// Q26's other half: once a search *is* already open, a character typed
    /// with AltGr held (Ctrl+Alt reported together on Windows) must still
    /// reach the query, exactly like any other typed character (F8.2) - the
    /// `map_search_key` "Shift or Ctrl held gives None" guard only rules out
    /// Ctrl/Shift being mistaken for one of the four search-specific keys
    /// (Esc/Backspace/Up/Down); it must not also swallow the accompanying
    /// `Event::Text`, since `handle_keyboard` routes text to the query
    /// whenever `state.search.is_some()`, regardless of modifiers.
    #[test]
    fn altgr_text_while_search_is_open_is_added_to_the_query() {
        let (_left_dir, _right_dir, mut state) = search_state();
        state.search = Some(QuickSearch {
            query: "c".to_string(),
            status: SearchStatus::Found,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(
            egui::Key::OpenBracket,
            egui::Modifiers::ALT | egui::Modifiers::CTRL,
        ));
        raw_input.events.push(egui::Event::Text("[".to_string()));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        let search = state
            .search
            .expect("the search must stay open through an AltGr character");
        assert_eq!(
            search.query, "c[",
            "an AltGr-typed character must still be appended to the query (F8.2, Q26)"
        );
    }

    /// (f) Plain Space (with its own `Text(" ")` event, matching real
    /// egui/winit behaviour) while no search is open still toggles the mark
    /// on the cursor row (F1.12) via `map_key`'s ordinary `ToggleMark`
    /// mapping, and does not start a search - unlike (c) above, where the
    /// same key is instead swallowed and typed into an already-open query.
    #[test]
    fn plain_space_with_no_search_open_toggles_mark() {
        let (_left_dir, _right_dir, mut state) = search_state();
        state.left.cursor = 1; // off `..`, onto `cats.txt`

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Space, egui::Modifiers::NONE));
        raw_input.events.push(egui::Event::Text(" ".to_string()));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.left.is_marked(1),
            "Space with no search open must toggle the mark on the cursor row"
        );
        assert!(
            state.search.is_none(),
            "Space with no search open must not start a quick search"
        );
    }

    /// (g) Plain ArrowDown while a search is open is treated *only* as
    /// `QuickSearchNext` (F8.7) - it must not also move the cursor via the
    /// normal `CursorDown` path. Three files starting with `c` (rows
    /// `0:[..] 1:cars.txt 2:cats.txt 3:cubs.txt`) give three matches for the
    /// default Prefix mode's query `c`, so with the cursor starting on the
    /// first match, a bug that ran both `QuickSearchNext` (cursor 1 -> 2)
    /// and `CursorDown` (cursor 2 -> 3) in the same key event would land one
    /// row past the correct next-match row - this checks the cursor ends up
    /// on exactly row 2, not row 3.
    #[test]
    fn arrow_down_while_open_only_moves_to_the_next_match() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(left_dir.path().join("cars.txt")).unwrap();
        std::fs::File::create(left_dir.path().join("cats.txt")).unwrap();
        std::fs::File::create(left_dir.path().join("cubs.txt")).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.cursor = 1; // "cars.txt", the first match
        state.search = Some(QuickSearch {
            query: "c".to_string(),
            status: SearchStatus::Found,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert_eq!(
            state.left.cursor, 2,
            "ArrowDown must move to exactly the next match (cats.txt), not \
             one row further, which would mean CursorDown also fired"
        );
    }

    /// F8.10, driven through the real `handle_keyboard` routing (unlike
    /// `tests/app.rs`'s `f8_10_enter_closes_search_and_opens_a_directory_match`,
    /// which calls `AppState::dispatch(Command::Enter)` directly and so only
    /// proves `AppState`'s own dispatch-order rule): a single Enter key
    /// event, in one frame/one call to `handle_keyboard`, must (a) not be
    /// treated as a search-specific key (`map_search_key` has no mapping for
    /// Enter), (b) fall through to `map_key`'s ordinary `Command::Enter`
    /// mapping and dispatch it exactly once, and (c) end up with the search
    /// closed *and* the directory it left the cursor on opened - all within
    /// this one call, not spread across a later frame.
    #[test]
    fn enter_through_handle_keyboard_closes_search_and_opens_a_directory_in_one_frame() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(left_dir.path().join("cave")).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.left.cursor = 1; // "cave", the directory the search below left the cursor on
        state.search = Some(QuickSearch {
            query: "c".to_string(),
            status: SearchStatus::Found,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.search.is_none(),
            "Enter must close the search (F8.10), through the real \
             handle_keyboard routing, not just AppState::dispatch called \
             directly"
        );
        assert_eq!(
            state.left.path,
            left_dir.path().join("cave"),
            "Enter must then open the directory the search left the cursor \
             on, in the same call that closed the search"
        );
        assert_eq!(
            state.left.cursor, 0,
            "opening a directory resets the cursor (F1.10)"
        );
    }

    /// The same F8.10 sequence as above, but exercising `handle_keyboard`'s
    /// documented cross-key ordering guarantee (its own doc comment: "an
    /// Insert then an ArrowUp pressed in the same frame are dispatched as
    /// Insert-then-Up, not reordered") together with F8.10: within *one*
    /// frame's event list, ArrowDown (`QuickSearchNext`, F8.7) moves the
    /// cursor to the next match first, and only then does the Enter event
    /// later in that same event list close the search and open the
    /// directory ArrowDown left it on - not the row the search was on when
    /// the frame started, and not out of order. This also rules out the
    /// ArrowDown event leaving any stray state (the locally-scoped `armed`
    /// key in particular, which this path never even touches since the
    /// search stays open throughout) that could make the Enter event later
    /// in the very same `handle_keyboard` call misbehave or dispatch twice.
    #[test]
    fn search_next_then_enter_in_the_same_frame_moves_first_then_closes_and_opens() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(left_dir.path().join("cats")).unwrap();
        std::fs::create_dir(left_dir.path().join("cave")).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        assert_eq!(
            state
                .left
                .entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["..", "cats", "cave"],
            "sanity: alphabetical order, both entries matching query 'c'"
        );
        state.left.cursor = 1; // "cats", the first match
        state.search = Some(QuickSearch {
            query: "c".to_string(),
            status: SearchStatus::Found,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        raw_input
            .events
            .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.search.is_none(),
            "the search must end up closed after this one frame"
        );
        assert_eq!(
            state.left.path,
            left_dir.path().join("cave"),
            "Enter must open 'cave' - where ArrowDown (processed first, \
             within the same frame) left the cursor - not 'cats', the row \
             the search was on when the frame started"
        );
        assert_eq!(
            state.left.cursor, 0,
            "opening a directory resets the cursor (F1.10)"
        );
    }
}

/// F11/T33 (Q53): drives the real `handle_keyboard` through a headless
/// `egui::Context`, the same way `settings_shortcut_tests`/
/// `shift_sweep_keyboard_tests`/`quick_search_keyboard_tests` above do, to
/// check the three Ctrl navigation keys (Ctrl+PageUp -> `GoUp`, Ctrl+PageDown
/// -> `Enter`, Ctrl+\ -> `GoRoot`) end to end: `map_key`'s new Ctrl-only
/// cases, the F11.3 "ends a sweep / closes a search first / ignored while a
/// dialog is open" ordinary-command rules, and F11.5's Enter-on-the-cursor-
/// row distinctions for Ctrl+PageDown.
#[cfg(test)]
mod ctrl_navigation_keyboard_tests {
    use super::*;
    use crate::app::{AppState, Dialog, QuickSearch, SearchStatus};
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// The real Windows modifier combination a Ctrl+key event carries
    /// (egui-winit mirrors ctrl into command on non-macOS platforms), the
    /// same form `settings_shortcut_tests` pins for Ctrl+,.
    fn ctrl() -> egui::Modifiers {
        egui::Modifiers::CTRL | egui::Modifiers::COMMAND
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn press(
        state: &mut AppState,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(key, modifiers));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(ctx, state);
        });
        out.textures_delta.clear();
    }

    /// A `<tmp>\sub` tree: the active (left) panel starts in `sub`, its
    /// parent `<tmp>` has another entry (`zzz_after`) so `sub`'s row in it
    /// isn't trivially row 0 by coincidence.
    fn tmp_and_sub() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, AppState) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let sub = left_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::create_dir(left_dir.path().join("zzz_after")).unwrap();
        let left = PanelState::open(sub.clone()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (left_dir, right_dir, sub, AppState::new(left, right))
    }

    /// F11.1: Ctrl+PageUp in `<tmp>\sub` shows `<tmp>` with the cursor on
    /// `[sub]`, the same as Backspace (F1.10).
    #[test]
    fn ctrl_page_up_goes_to_parent_with_cursor_on_directory_just_left() {
        let (left_dir, _right_dir, _sub, mut state) = tmp_and_sub();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::PageUp, ctrl());

        assert_eq!(state.left.path, left_dir.path());
        assert_eq!(state.left.entries[state.left.cursor].name, "sub");
    }

    /// F11.3/F8.11: with a quick search open, Ctrl+PageUp closes the search
    /// first and then goes up, in the same `handle_keyboard` call.
    #[test]
    fn ctrl_page_up_closes_an_open_search_first_then_goes_up() {
        let (left_dir, _right_dir, _sub, mut state) = tmp_and_sub();
        state.search = Some(QuickSearch {
            query: "s".to_string(),
            status: SearchStatus::Found,
        });
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::PageUp, ctrl());

        assert!(state.search.is_none(), "the search must be closed");
        assert_eq!(state.left.path, left_dir.path());
        assert_eq!(state.left.entries[state.left.cursor].name, "sub");
    }

    /// F11.5: Ctrl+PageDown with the cursor on `[sub]` in `<tmp>` shows
    /// `<tmp>\sub` with the cursor on row 0 and the marks cleared - the same
    /// as Enter on a directory row.
    #[test]
    fn ctrl_page_down_on_directory_row_opens_it_with_marks_cleared() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let sub = left_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        left.focus_name("sub");
        left.toggle_mark();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::PageDown, ctrl());

        assert_eq!(state.left.path, sub);
        assert_eq!(state.left.cursor, 0);
        assert!((0..state.left.entries.len()).all(|i| !state.left.is_marked(i)));
    }

    /// F11.5: Ctrl+PageDown on a file row does nothing, the same as Enter.
    #[test]
    fn ctrl_page_down_on_file_row_does_nothing() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(left_dir.path().join("a.txt")).unwrap();
        let mut left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        left.focus_name("a.txt");
        let cursor_before = left.cursor;
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::PageDown, ctrl());

        assert_eq!(state.left.path, left_dir.path());
        assert_eq!(state.left.cursor, cursor_before);
    }

    /// F11.5: Ctrl+PageDown on `[..]` goes to the parent, the cursor landing
    /// on the directory just left - the same as Enter on `..`.
    #[test]
    fn ctrl_page_down_on_parent_row_goes_up() {
        let (left_dir, _right_dir, sub, mut state) = tmp_and_sub();
        assert_eq!(state.left.path, sub);
        assert_eq!(state.left.entries[state.left.cursor].name, "..");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::PageDown, ctrl());

        assert_eq!(state.left.path, left_dir.path());
        assert_eq!(state.left.entries[state.left.cursor].name, "sub");
    }

    /// F11.5/F8.10: with a quick search open on `[sub]`, Ctrl+PageDown
    /// closes the search and then opens `sub`, the same result as Enter.
    #[test]
    fn ctrl_page_down_closes_an_open_search_then_opens_the_match() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let sub = left_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        left.focus_name("sub");
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.search = Some(QuickSearch {
            query: "s".to_string(),
            status: SearchStatus::Found,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::PageDown, ctrl());

        assert!(state.search.is_none(), "the search must be closed");
        assert_eq!(state.left.path, sub);
        assert_eq!(state.left.cursor, 0);
    }

    /// F11.6: Ctrl+\ in `<tmp>\sub` shows the drive root.
    #[test]
    fn ctrl_backslash_goes_to_the_drive_root() {
        let (_left_dir, _right_dir, sub, mut state) = tmp_and_sub();
        let root: PathBuf = sub.components().take(2).collect();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::Backslash, ctrl());

        assert_eq!(state.left.path, root);
    }

    /// F11.3: with `Dialog::MkDir` open, Ctrl+PageUp, Ctrl+PageDown and
    /// Ctrl+\ change nothing - `handle_keyboard`'s dialog-open branch only
    /// ever consumes Enter/Esc while a dialog is open, never reaching
    /// `map_key` at all.
    #[test]
    fn all_three_keys_do_nothing_while_a_dialog_is_open() {
        let (_left_dir, _right_dir, sub, mut state) = tmp_and_sub();
        state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        for key in [egui::Key::PageUp, egui::Key::PageDown, egui::Key::Backslash] {
            press(&mut state, &ctx, key, ctrl());
            assert_eq!(state.left.path, sub, "the panel must not move");
            assert!(
                matches!(state.dialog, Some(Dialog::MkDir { .. })),
                "the dialog must stay open and untouched"
            );
        }
    }

    /// F11.3/F7.4: Ctrl+PageDown ends an in-progress Shift sweep, checked
    /// while the cursor sits on a file row so the key press itself is a
    /// guaranteed no-op (F11.5) and never disturbs the panel or its marks by
    /// itself - isolating the "ends the sweep" dispatch-order rule from any
    /// side effect of the command it ends up running. Modelled on
    /// `shift_sweep_keyboard_tests::releasing_shift_with_no_command_still_ends_the_sweep`:
    /// row 1 starts pre-marked so the first sweep's own `s` comes out
    /// `false` (unmark), which a fresh, correctly-recomputed sweep afterward
    /// (`s = true`, since row 1 is unmarked by then) can be told apart from a
    /// stale, not-ended `s`, which would still be `false` and leave row 1
    /// unmarked instead.
    #[test]
    fn ctrl_page_down_ends_an_in_progress_shift_sweep() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::File::create(left_dir.path().join(name)).unwrap();
        }
        let mut left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        left.cursor = 1; // "a.txt"
        left.toggle_mark_at(1);
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        assert!(state.left.is_marked(1), "sanity: pre-marked");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // First sweep: row 1 is marked, so s = false; Shift+Down unmarks it
        // and moves the cursor to row 2 ("b.txt", also a file row).
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(!state.left.is_marked(1), "sanity: first sweep unmarked it");
        assert_eq!(state.left.cursor, 2);

        // Ctrl+PageDown on the file row at cursor 2: a no-op for `Enter`
        // itself (F11.5), but must still end the sweep as an ordinary
        // command (F11.3).
        press(&mut state, &ctx, egui::Key::PageDown, ctrl());
        assert_eq!(state.left.path, left_dir.path(), "no navigation happened");

        // Cursor moves back onto row 1 without Shift, then a fresh sweep
        // starts from it.
        state.left.cursor = 1;
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.left.is_marked(1),
            "Ctrl+PageDown must have ended the sweep, so this new \
             Shift+Down recomputes s fresh (row 1 unmarked -> s = true) \
             instead of reusing the previous sweep's stale s = false"
        );
    }

    /// F11.3/F7.4: Ctrl+PageUp ends an in-progress Shift sweep, checked at a
    /// real drive root, where `go_up` is a true no-op (F11.2) that never
    /// even re-reads the directory - so, like
    /// `ctrl_page_down_ends_an_in_progress_shift_sweep` above, only the
    /// "ends the sweep" dispatch-order rule is being exercised, nothing the
    /// command itself does. Reads the real drive root (never writes to it),
    /// the same allowance `tests/panel.rs`'s `go_root` tests use.
    #[test]
    fn ctrl_page_up_ends_an_in_progress_shift_sweep_at_a_drive_root() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let root: PathBuf = left_dir.path().components().take(2).collect();
        let mut left = PanelState::open(root.clone()).unwrap();
        assert!(
            left.entries.len() >= 2,
            "sanity: the drive root has at least two entries to sweep over"
        );
        left.cursor = 0;
        left.toggle_mark_at(0);
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        assert!(state.left.is_marked(0), "sanity: pre-marked");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        // First sweep: row 0 is marked, so s = false; Shift+Down unmarks it
        // and moves the cursor to row 1.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(!state.left.is_marked(0), "sanity: first sweep unmarked it");
        assert_eq!(state.left.cursor, 1);

        // Ctrl+PageUp at the drive root: a no-op for `GoUp` itself (F11.2),
        // but must still end the sweep as an ordinary command (F11.3).
        press(&mut state, &ctx, egui::Key::PageUp, ctrl());
        assert_eq!(state.left.path, root, "no navigation happened");

        state.left.cursor = 0;
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.left.is_marked(0),
            "Ctrl+PageUp must have ended the sweep, so this new Shift+Down \
             recomputes s fresh (row 0 unmarked -> s = true) instead of \
             reusing the previous sweep's stale s = false"
        );
    }

    /// F11.3/F7.4: Ctrl+\ ends an in-progress Shift sweep, checked at a real
    /// drive root, where `go_root` is a true no-op (F11.2/F11.6) - the same
    /// approach and reasoning as
    /// `ctrl_page_up_ends_an_in_progress_shift_sweep_at_a_drive_root` above.
    #[test]
    fn ctrl_backslash_ends_an_in_progress_shift_sweep_at_a_drive_root() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let root: PathBuf = left_dir.path().components().take(2).collect();
        let mut left = PanelState::open(root.clone()).unwrap();
        assert!(
            left.entries.len() >= 2,
            "sanity: the drive root has at least two entries to sweep over"
        );
        left.cursor = 0;
        left.toggle_mark_at(0);
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        assert!(state.left.is_marked(0), "sanity: pre-marked");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert!(!state.left.is_marked(0), "sanity: first sweep unmarked it");
        assert_eq!(state.left.cursor, 1);

        // Ctrl+\ at the drive root: a no-op for `GoRoot` itself (F11.2/
        // F11.6), but must still end the sweep as an ordinary command
        // (F11.3).
        press(&mut state, &ctx, egui::Key::Backslash, ctrl());
        assert_eq!(state.left.path, root, "no navigation happened");

        state.left.cursor = 0;
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::SHIFT));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(&ctx, &mut state);
        });
        out.textures_delta.clear();

        assert!(
            state.left.is_marked(0),
            "Ctrl+\\ must have ended the sweep, so this new Shift+Down \
             recomputes s fresh (row 0 unmarked -> s = true) instead of \
             reusing the previous sweep's stale s = false"
        );
    }
}

/// F28.2/T98 (5.16 "Keys"): drives the real `handle_keyboard` through a
/// headless `egui::Context`, the same way `ctrl_navigation_keyboard_tests`
/// above does, to check Ctrl+F3-Ctrl+F6 end to end against the F28.2 rules
/// that aren't already covered elsewhere: only the active panel sorts, a
/// quick search closes first, the drive menu/bookmark popup/a dialog block
/// the key entirely (they take every key, so there's no new exclusion to
/// add - `map_search_key`/`map_drive_menu_key`/`map_bookmark_menu_key`
/// simply have no case for Ctrl+F3-F6), and the scroll-into-view rule (5.16
/// "Scroll") actually moves the viewport, not just the cursor index.
#[cfg(test)]
mod sort_shortcut_keyboard_tests {
    use super::*;
    use crate::app::{AppState, Dialog, QuickSearch, SearchStatus, Side};
    use crate::command::Command;
    use crate::fs::{SortColumn, SortDirection, SortOrder};
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// The real Windows modifier combination a Ctrl+key event carries
    /// (egui-winit mirrors ctrl into command on non-macOS platforms), the
    /// same form `ctrl_navigation_keyboard_tests::ctrl` pins.
    fn ctrl() -> egui::Modifiers {
        egui::Modifiers::CTRL | egui::Modifiers::COMMAND
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn press(
        state: &mut AppState,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(key, modifiers));
        let mut out = ctx.run_ui(raw_input, |_ui| {
            handle_keyboard(ctx, state);
        });
        out.textures_delta.clear();
    }

    fn two_panel_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (left_dir, right_dir, AppState::new(left, right))
    }

    /// F28.2's worked example, step one: Ctrl+F5 sorts the active (left)
    /// panel by Date, ascending (a new column always starts ascending,
    /// F28.2/Q136) - the right panel does not change. The left panel is
    /// then toggled a second time (to Date descending) so it is
    /// distinguishable from the still-default right panel; `Tab` switches
    /// the active panel, and a second Ctrl+F5 sorts *only* the now-active
    /// right panel - the left panel's order stays exactly as it was.
    #[test]
    fn ctrl_f5_sorts_only_the_active_panel() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::F5, ctrl());
        press(&mut state, &ctx, egui::Key::F5, ctrl());
        let left_order = state.left.sort_order();
        assert_eq!(
            left_order,
            SortOrder {
                column: SortColumn::Date,
                direction: SortDirection::Descending
            }
        );
        assert_eq!(
            state.right.sort_order(),
            SortOrder::default(),
            "sanity: the right panel must still be untouched"
        );

        press(&mut state, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
        assert_eq!(state.active, Side::Right);
        press(&mut state, &ctx, egui::Key::F5, ctrl());

        assert_eq!(
            state.right.sort_order(),
            SortOrder {
                column: SortColumn::Date,
                direction: SortDirection::Ascending
            },
            "Ctrl+F5 should sort the now-active right panel"
        );
        assert_eq!(
            state.left.sort_order(),
            left_order,
            "the left panel's order must stay untouched once it is inactive"
        );
    }

    /// F28.2/F8.11: with a quick search open, Ctrl+F6 closes it first and
    /// then still sorts (by Size, F28.2's key table) - the same "closes an
    /// open quick search first" rule every other command follows.
    #[test]
    fn ctrl_f6_closes_an_open_search_then_sorts() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.search = Some(QuickSearch {
            query: "a".to_string(),
            status: SearchStatus::Found,
        });
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::F6, ctrl());

        assert!(state.search.is_none(), "the search must be closed");
        assert_eq!(
            state.left.sort_order(),
            SortOrder {
                column: SortColumn::Size,
                direction: SortDirection::Ascending
            }
        );
    }

    /// F28.2: while the drive menu is open, Ctrl+F3 changes no order and
    /// the popup stays open - `map_drive_menu_key` simply has no case for
    /// it (the menu takes every key, 5.8 "Keyboard"), so this is `None`
    /// there, not any new exclusion.
    #[test]
    fn ctrl_f3_does_nothing_while_the_drive_menu_is_open() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.dispatch(Command::DriveMenu(Side::Left));
        assert!(state.drive_menu.is_some(), "sanity: the menu is open");
        let order_before = state.left.sort_order();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::F3, ctrl());

        assert_eq!(state.left.sort_order(), order_before);
        assert!(state.drive_menu.is_some(), "the drive menu must stay open");
    }

    /// F28.2: the bookmark popup's own version of the test above - it takes
    /// every key too (5.10 "Keyboard"), so Ctrl+F3 does nothing while it is
    /// open.
    #[test]
    fn ctrl_f3_does_nothing_while_the_bookmark_popup_is_open() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.dispatch(Command::BookmarkMenu);
        assert!(state.bookmark_menu.is_some(), "sanity: the popup is open");
        let order_before = state.left.sort_order();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::F3, ctrl());

        assert_eq!(state.left.sort_order(), order_before);
        assert!(
            state.bookmark_menu.is_some(),
            "the bookmark popup must stay open"
        );
    }

    /// F28.2: while a modal dialog is open, Ctrl+F3 changes nothing -
    /// `handle_keyboard`'s dialog-open branch only ever consumes Enter/Esc,
    /// never reaching `map_key` at all (the same guard
    /// `ctrl_navigation_keyboard_tests::all_three_keys_do_nothing_while_a_
    /// dialog_is_open` checks for F11's keys).
    #[test]
    fn ctrl_f3_does_nothing_while_a_dialog_is_open() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        let order_before = state.left.sort_order();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::F3, ctrl());

        assert_eq!(state.left.sort_order(), order_before);
        assert!(
            matches!(state.dialog, Some(Dialog::MkDir { .. })),
            "the dialog must stay open and untouched"
        );
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting), mirroring every other
    /// module's own small `text_rect` helper in this file.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The table area's own `list_background` fill whose horizontal span
    /// contains `x` - the same T51 technique `panel_view::tests::
    /// table_area_rects` uses (the `CONTAINER_RADIUS` corner radius tells
    /// the table area apart from the scrollbar track, painted in the same
    /// colour but with the smaller `CONTROL_RADIUS`), picked by `x` here
    /// since a frame paints one such fill per panel and a text's own x
    /// position says which panel it was painted in.
    fn table_area_rect_at(
        shapes: &[egui::epaint::ClippedShape],
        palette: &palette::Palette,
        x: f32,
    ) -> egui::Rect {
        fn walk(shape: &egui::Shape, palette: &palette::Palette, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r)
                    if r.fill == palette.list_background
                        && r.corner_radius
                            == egui::CornerRadius::same(palette::CONTAINER_RADIUS) =>
                {
                    out.push(r.rect);
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, palette, out);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, palette, &mut rects);
        }
        rects
            .into_iter()
            .find(|r| r.x_range().contains(x))
            .expect("a table area fill should exist at that x position")
    }

    /// A left panel of 60 files (`f000.txt`-`f059.txt`, plus `..` at row 0)
    /// - more than fit in one screen, so scrolling is actually exercised.
    fn panel_with_60_files() -> (tempfile::TempDir, PanelState) {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..60 {
            std::fs::write(dir.path().join(format!("f{i:03}.txt")), b"x").unwrap();
        }
        let panel = PanelState::open(dir.path().to_path_buf()).unwrap();
        (dir, panel)
    }

    /// 5.16 "Scroll": a re-sort scrolls the cursor row into view even
    /// though, in this example, the cursor's *index* also changes (F28.4's
    /// own worked example in 5.16 and F28.2's task test both use this same
    /// shape) - the real proof that the scroll genuinely happened is that
    /// `f000`'s text is actually painted on the next frame, not just that
    /// `left.cursor` moved. With the cursor starting on row 1 (`f000`, the
    /// first file row under the default Name ascending order) in a panel
    /// with 60 files, Ctrl+F3 flips to Name descending - `f000` becomes the
    /// *last* row (F28.3: `..` first, then the files, reversed) - which
    /// without a fresh scroll would sit far below the visible ~15-row
    /// window the 800px-tall test window gives the table.
    #[test]
    fn ctrl_f3_scrolls_the_cursor_row_into_view_after_a_resort() {
        let (_dir, mut left) = panel_with_60_files();
        left.cursor = 1;
        assert_eq!(left.entries[left.cursor].name, "f000.txt", "sanity");
        let right_dir = tempfile::tempdir().unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut app = CommanderApp::new(AppState::new(left, right));
        let ctx = egui::Context::default();

        // Settle the table's column-width state and F1.8's initial
        // scroll-to-cursor before pressing the sort key, the same reason
        // `ui/panel_view.rs`'s `show_until_scroll_settles` runs more than
        // one pass.
        for _ in 0..5 {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
        }

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F3, ctrl()));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            app.state.left.sort_order(),
            SortOrder {
                column: SortColumn::Name,
                direction: SortDirection::Descending
            }
        );
        assert_eq!(
            app.state.left.entries[app.state.left.cursor].name,
            "f000.txt"
        );
        assert_eq!(
            app.state.left.cursor,
            app.state.left.entries.len() - 1,
            "f000 should now be the last row (F28.3)"
        );

        // The animated scroll needs a few passes to settle (same reason
        // `show_until_scroll_settles` runs 40 of them) - once it has,
        // `f000`'s text is actually painted, and inside the table's own
        // visible area rather than merely somewhere on screen:
        // `egui_extras::TableBody` never paints a row that's scrolled out
        // of view, so this proves the scroll genuinely happened, not just
        // the cursor index.
        let mut shapes = Vec::new();
        for _ in 0..40 {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            shapes = std::mem::take(&mut out.shapes);
            out.textures_delta.clear();
        }
        let text = text_rect(&shapes, "f000")
            .expect("'f000' should be painted after the re-sort scrolled it into view");
        let palette = super::test_palette();
        let table = table_area_rect_at(&shapes, &palette, text.left());
        assert!(
            table.contains_rect(text),
            "'f000' ({text:?}) should be painted inside the table's visible \
             area ({table:?}), not merely painted somewhere"
        );
    }
}

/// T43/F12: `handle_keyboard`'s command-line routing (DESIGN.md 5.4
/// "Keyboard (F10-F12)" steps 3/4), driven the same headless-`egui::Context`
/// way `ctrl_navigation_keyboard_tests`/`quick_search_keyboard_tests` drive
/// `handle_keyboard` itself, rather than through `AppState::run_command_line`
/// directly (that method's own behaviour is covered by `tests/app.rs`).
#[cfg(test)]
mod command_line_keyboard_tests {
    use super::*;
    use crate::app::AppState;
    use crate::launch::{LaunchRequest, Launcher};
    use crate::panel::PanelState;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// The real Windows modifier combination a Ctrl+key event carries
    /// (egui-winit mirrors ctrl into command on non-macOS platforms), the
    /// same form `ctrl_navigation_keyboard_tests::ctrl` pins.
    fn ctrl() -> egui::Modifiers {
        egui::Modifiers::CTRL | egui::Modifiers::COMMAND
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Runs one headless pass: `handle_keyboard`, then (exactly like the real
    /// `CommanderApp::frame`) `command_line::show` itself - egui's own
    /// "dead man's switch" (`Focus::end_pass`) drops a widget's focus if it
    /// wasn't actually built with a matching id during the pass that just
    /// ran, so a test that only ever called `handle_keyboard` (never the
    /// field it's deciding the focus of) would see focus silently vanish
    /// between passes regardless of what `handle_keyboard` itself did.
    fn run(state: &mut AppState, ctx: &egui::Context, raw_input: egui::RawInput) {
        let mut out = ctx.run_ui(raw_input, |ui| {
            handle_keyboard(ctx, state);
            let path = state.display_path(&state.active_panel().path);
            command_line::show(ui, &path, &mut state.command_line, &test_palette());
        });
        out.textures_delta.clear();
    }

    fn press(
        state: &mut AppState,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(key, modifiers));
        run(state, ctx, raw_input);
    }

    fn focus_command_line(ctx: &egui::Context) {
        ctx.memory_mut(|m| m.request_focus(command_line::command_line_id()));
    }

    fn has_command_line_focus(ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(command_line::command_line_id()))
    }

    /// A left (active) panel with one real file (`a.txt`, row 1 - row 0 is
    /// `..`), the same shape `quick_search_keyboard_tests::search_state`
    /// uses, so marking/cursor tests have a real row to act on.
    fn state_with_a_file() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(left_dir.path().join("a.txt")).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (left_dir, right_dir, AppState::new(left, right))
    }

    /// A `<tmp>\sub` tree, the same shape `ctrl_navigation_keyboard_tests::
    /// tmp_and_sub` uses: the active (left) panel starts in `sub`, whose
    /// parent has another entry (`zzz_after`) so `sub`'s own row in it isn't
    /// trivially row 0 by coincidence.
    fn tmp_and_sub() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, AppState) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let sub = left_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::create_dir(left_dir.path().join("zzz_after")).unwrap();
        let left = PanelState::open(sub.clone()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (left_dir, right_dir, sub, AppState::new(left, right))
    }

    /// F12.2: typing a plain character with the panels focused (no dialog,
    /// no search open, nothing armed) gives the command line focus and adds
    /// the character to its text.
    #[test]
    fn typing_a_plain_character_focuses_the_field_and_seeds_its_text() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::C, egui::Modifiers::NONE));
        raw_input.events.push(egui::Event::Text("c".to_string()));
        run(&mut state, &ctx, raw_input);

        assert_eq!(state.command_line, "c");
        assert!(has_command_line_focus(&ctx));
    }

    /// F12.2/F12.10: a character typed in the same input batch as a key
    /// that just opened a dialog (F7 -> `Dialog::MkDir` here) must not seed
    /// or focus the command line - the field "cannot be used while a modal
    /// dialog is open" (F12.10), and `state.dialog` only becomes `Some`
    /// partway through this very frame's event loop (from the F7 press
    /// itself), so the check has to be made per-event, not just once by
    /// `handle_keyboard`'s caller before the loop starts.
    #[test]
    fn typed_character_after_a_dialog_opens_mid_frame_does_not_seed_the_field() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::F7, egui::Modifiers::NONE));
        raw_input
            .events
            .push(key_event(egui::Key::X, egui::Modifiers::NONE));
        raw_input.events.push(egui::Event::Text("x".to_string()));
        run(&mut state, &ctx, raw_input);

        assert!(
            matches!(state.dialog, Some(Dialog::MkDir { .. })),
            "F7 should have opened Dialog::MkDir"
        );
        assert_eq!(
            state.command_line, "",
            "the command line must not be seeded while a dialog is open"
        );
        assert!(
            !has_command_line_focus(&ctx),
            "the command line must not gain focus while a dialog is open"
        );
    }

    /// F12.2/F1.12: Space alone (no search open) still only toggles the
    /// cursor row's mark - it must not start the command line, even though
    /// `Event::Text(" ")` arrives alongside `Key::Space` the same way a real
    /// typed character's text event would.
    #[test]
    fn space_alone_still_marks_and_does_not_start_the_command_line() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        state.left.cursor = 1; // off `..`, onto `a.txt`
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Space, egui::Modifiers::NONE));
        raw_input.events.push(egui::Event::Text(" ".to_string()));
        run(&mut state, &ctx, raw_input);

        assert!(state.left.is_marked(1), "Space must still toggle the mark");
        assert_eq!(state.command_line, "");
        assert!(!has_command_line_focus(&ctx));
    }

    /// F8.1/F12.2: Alt+C still arms and opens a quick search - the new
    /// F12.2 text-starting case must not steal the accompanying `Event::
    /// Text` from the pre-existing "search or armed" handling.
    #[test]
    fn alt_c_still_starts_a_quick_search() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::C, egui::Modifiers::ALT));
        raw_input.events.push(egui::Event::Text("c".to_string()));
        run(&mut state, &ctx, raw_input);

        let search = state.search.expect("Alt+C should have opened the search");
        assert_eq!(search.query, "c");
        assert_eq!(state.command_line, "");
    }

    /// F12.3: with the command line focused, Delete opens no delete dialog
    /// and Backspace does not go up - both are left entirely to the field
    /// instead of reaching `map_key`'s `Delete`/`GoUp` commands. The cursor
    /// is moved onto row 1 (`a.txt`, a real file) first: row 0 is `..`, for
    /// which `PanelState::targets()` is always empty (F1.13), so a Delete
    /// press there would open no dialog regardless of whether the
    /// field-focused guard being tested here actually works - see
    /// `field_focused_delete_targets_a_real_row_a_sanity_check` right below,
    /// which presses the exact same key with the panel (not the field)
    /// focused and confirms that DOES open the dialog, proving this test's
    /// setup is capable of catching the bug it's meant to catch.
    #[test]
    fn field_focused_delete_and_backspace_do_not_trigger_panel_actions() {
        let (left_dir, _right_dir, mut state) = state_with_a_file();
        state.left.cursor = 1;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::Delete, egui::Modifiers::NONE);
        assert!(
            state.dialog.is_none(),
            "Delete must not open a delete confirmation while the field has focus"
        );

        press(
            &mut state,
            &ctx,
            egui::Key::Backspace,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            state.left.path,
            left_dir.path(),
            "Backspace must not go up while the field has focus"
        );
    }

    /// Sanity check for the test above: the same Delete press, on the same
    /// row 1 (`a.txt`), with the panel (not the field) focused, DOES open
    /// `Dialog::ConfirmDelete` - proving `state_with_a_file`'s cursor-on-a-
    /// real-file setup is actually capable of catching a broken
    /// field-focused guard, rather than the Delete assertion above passing
    /// vacuously no matter what `map_command_line_key` does.
    #[test]
    fn field_focused_delete_targets_a_real_row_a_sanity_check() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        state.left.cursor = 1;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();

        press(&mut state, &ctx, egui::Key::Delete, egui::Modifiers::NONE);

        assert!(
            matches!(state.dialog, Some(Dialog::ConfirmDelete { .. })),
            "Delete on a real row with the panel focused should open the \
             delete confirmation dialog"
        );
    }

    /// F1.9/F12.3: Tab switches panels (like it always does) but leaves the
    /// command line's own focus and text untouched.
    #[test]
    fn field_focused_tab_switches_panels_and_keeps_focus_and_text() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        state.command_line = "cd a".to_string();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::Tab, egui::Modifiers::NONE);

        assert_eq!(state.active, crate::app::Side::Right);
        assert_eq!(state.command_line, "cd a");
        assert!(has_command_line_focus(&ctx));
    }

    /// F11.3/F12.3: Ctrl+PageUp goes up (exactly like it does with the
    /// panels focused) while the field keeps its own text and focus.
    #[test]
    fn field_focused_ctrl_page_up_goes_up_keeping_focus_and_text() {
        let (left_dir, _right_dir, _sub, mut state) = tmp_and_sub();
        state.command_line = "cd x".to_string();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::PageUp, ctrl());

        assert_eq!(state.left.path, left_dir.path());
        assert_eq!(state.left.entries[state.left.cursor].name, "sub");
        assert_eq!(state.command_line, "cd x");
        assert!(has_command_line_focus(&ctx));
    }

    /// F11.3/F12.3: Ctrl+PageDown opens the directory under the panel's
    /// cursor while the field keeps its own text and focus.
    #[test]
    fn field_focused_ctrl_page_down_opens_cursor_directory_keeping_focus_and_text() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let sub = left_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        left.focus_name("sub");
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.command_line = "cd x".to_string();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::PageDown, ctrl());

        assert_eq!(state.left.path, sub);
        assert_eq!(state.left.cursor, 0);
        assert_eq!(state.command_line, "cd x");
        assert!(has_command_line_focus(&ctx));
    }

    /// F11.3/F12.3: Ctrl+\ goes to the active panel's drive root (reading
    /// the real, pre-existing root - the same approach `tests/panel.rs`'s
    /// `go_root` tests already use, T33) while the field keeps its own text
    /// and focus.
    #[test]
    fn field_focused_ctrl_backslash_goes_to_drive_root_keeping_focus_and_text() {
        let (left_dir, _right_dir, _sub, mut state) = tmp_and_sub();
        state.command_line = "cd x".to_string();
        let root: PathBuf = left_dir.path().components().take(2).collect();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::Backslash, ctrl());

        assert_eq!(state.left.path, root);
        assert_eq!(state.command_line, "cd x");
        assert!(has_command_line_focus(&ctx));
    }

    /// F12.3: Ctrl+A is left entirely to the field - it must not be
    /// dispatched as a Commander shortcut (nothing in `AppState` reacts to
    /// it), and the field's own focus/text are untouched. Beyond just
    /// checking nothing was dispatched (trivially true, since `map_key`
    /// doesn't map Ctrl+A to any `Command` regardless of whether the field
    /// ever saw the event), this also reads the field's own
    /// `TextEditState` back and confirms Ctrl+A actually reached and was
    /// handled by the `TextEdit` itself (its own select-all), the same way
    /// `dialog_focus_tests` reads a dialog field's `TextEditState` back
    /// (via `as_sorted_char_range`) to prove a selection was really made.
    #[test]
    fn field_focused_ctrl_a_is_left_to_the_field_and_dispatches_nothing() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        state.command_line = "cd a".to_string();
        let path_before = state.left.path.clone();
        let cursor_before = state.left.cursor;
        let active_before = state.active;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::A, ctrl());

        assert_eq!(state.left.path, path_before);
        assert_eq!(state.left.cursor, cursor_before);
        assert_eq!(state.active, active_before);
        assert!(state.dialog.is_none());
        assert_eq!(state.command_line, "cd a");
        assert!(has_command_line_focus(&ctx));

        let field_state =
            egui::text_edit::TextEditState::load(&ctx, command_line::command_line_id())
                .expect("the field's TextEditState should have been stored");
        let selected_range = field_state
            .cursor
            .char_range()
            .expect("Ctrl+A should have left a selection range stored");
        let expected_len = state.command_line.chars().count();
        assert_eq!(
            selected_range.as_sorted_char_range(),
            egui::text::CharIndex(0)..egui::text::CharIndex(expected_len),
            "Ctrl+A should have selected the field's whole text"
        );
    }

    /// F12.4: Esc clears the field and gives focus back to the panels.
    #[test]
    fn esc_clears_the_field_and_removes_its_focus() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        state.command_line = "cd a".to_string();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);
        // One neutral pass that actually builds the field while it has
        // focus first, so `TextEdit`'s own `escape: true` event filter
        // (`ui/command_line.rs::show`) is the one active for the Esc press
        // below - `egui` only starts applying a focused widget's *own*
        // event filter from the pass *after* it was last built while
        // focused (`TextEdit`'s `set_focus_lock_filter` call), so without
        // this priming pass `egui`'s default filter (`escape: false`) would
        // still be in effect and clear focus on its own, before
        // `handle_keyboard` ever got to look at it - never a real concern
        // in the actual app, where the field is built while focused every
        // single frame from the moment it first gains focus onward.
        run(&mut state, &ctx, windowed_input());

        press(&mut state, &ctx, egui::Key::Escape, egui::Modifiers::NONE);

        assert_eq!(state.command_line, "");
        assert!(!has_command_line_focus(&ctx));
    }

    /// F12.5: Enter with `cd sub` changes the active panel's directory and
    /// clears the field.
    #[test]
    fn enter_with_cd_sub_changes_directory_and_clears_the_text() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let sub = left_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.command_line = "cd sub".to_string();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);

        press(&mut state, &ctx, egui::Key::Enter, egui::Modifiers::NONE);

        assert_eq!(state.left.path, sub);
        assert_eq!(state.command_line, "");
        assert!(!has_command_line_focus(&ctx));
    }

    /// F22.1: with the command line focused, F3 and F4 are not mapped - they
    /// start nothing, open no dialog, leave the cursor alone, and the field
    /// keeps its focus. `a.txt` is under the cursor, so a mapped key would
    /// have something to act on.
    #[test]
    fn view_and_edit_with_the_command_line_focused_start_nothing() {
        struct RecordingLauncher {
            requests: Rc<RefCell<Vec<LaunchRequest>>>,
        }
        impl Launcher for RecordingLauncher {
            fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
                self.requests.borrow_mut().push(request.clone());
                Ok(())
            }
        }

        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        let requests = Rc::new(RefCell::new(Vec::new()));
        state.launcher = Box::new(RecordingLauncher {
            requests: Rc::clone(&requests),
        });
        state.left.focus_name("a.txt");
        let cursor_before = state.left.cursor;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);
        // A neutral pass that builds the field while it has focus, so the
        // key presses below see it as focused (as in the real app).
        run(&mut state, &ctx, windowed_input());
        assert!(has_command_line_focus(&ctx), "sanity: the field has focus");

        press(&mut state, &ctx, egui::Key::F3, egui::Modifiers::NONE);
        press(&mut state, &ctx, egui::Key::F4, egui::Modifiers::NONE);

        assert_eq!(requests.borrow().len(), 0, "F3 and F4 start nothing");
        assert!(state.dialog.is_none(), "no dialog opens");
        assert_eq!(state.left.cursor, cursor_before, "the cursor is unchanged");
        assert!(has_command_line_focus(&ctx), "the field keeps its focus");
    }

    /// F28.2/Q140/T98: "it also works while the command line has focus. The
    /// field keeps its text and its focus" - unlike plain F3/F4 just above,
    /// Ctrl+F3 *does* sort the active panel (by Name, F28.2's key table),
    /// while the field's own text and focus are untouched, the same shape
    /// `field_focused_ctrl_page_up_goes_up_keeping_focus_and_text` (in
    /// `ctrl_navigation_keyboard_tests`) checks for F11's own Ctrl keys.
    #[test]
    fn ctrl_f3_sorts_while_the_command_line_keeps_its_text_and_focus() {
        let (_left_dir, _right_dir, mut state) = state_with_a_file();
        state.command_line = "abc".to_string();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |_ui| {});
        out.textures_delta.clear();
        focus_command_line(&ctx);
        // A neutral pass that builds the field while it has focus, so the
        // key press below sees it as focused (as in the real app).
        run(&mut state, &ctx, windowed_input());
        assert!(has_command_line_focus(&ctx), "sanity: the field has focus");

        press(&mut state, &ctx, egui::Key::F3, ctrl());

        assert_eq!(
            state.left.sort_order(),
            crate::fs::SortOrder {
                column: crate::fs::SortColumn::Name,
                direction: crate::fs::SortDirection::Descending
            },
            "Ctrl+F3 on the already Name-ascending default panel should \
             flip it to Name descending (F28.2)"
        );
        assert_eq!(state.command_line, "abc", "the field keeps its text");
        assert!(has_command_line_focus(&ctx), "the field keeps its focus");
    }
}

/// T99/F29: the command-line row (F12.1) is now drawn only on a frame where
/// its field's text isn't empty or it has keyboard focus (F29.1-F29.3),
/// with the panels taking the row's space while it is hidden (F29.4) -
/// driven, unlike `command_line_keyboard_tests` above (which only exercises
/// `handle_keyboard`/`command_line::show` directly), through the real
/// [`CommanderApp::frame`] end to end, since F29.4's own table-area-height
/// claim and F29.1's "is the panel even built at all" both need the whole
/// frame, not just the field. Every example here uses a left (active) panel
/// over a tempdir with the subfolder `sub` (F29.6's own setup).
#[cfg(test)]
mod command_line_visibility_tests {
    use super::*;
    use crate::app::{AppState, Dialog, JobMeta, RunningJob, Side};
    use crate::jobs::{JobOutcome, JobQueue};
    use crate::ops::OpKind;
    use crate::panel::PanelState;
    use crate::settings::DriveSelector;

    const SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A primary-button press and release at `pos`, as one frame's events.
    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        [true, false]
            .into_iter()
            .map(|pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
    }

    /// One whole frame of `app` with `events`, at `size`.
    fn frame(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// `passes` whole frames with no input, returning the last one's output.
    fn settle(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        size: egui::Vec2,
        passes: usize,
    ) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..passes {
            last = Some(frame(ctx, app, Vec::new(), size));
        }
        last.expect("at least one pass")
    }

    fn focus_command_line(ctx: &egui::Context) {
        ctx.memory_mut(|m| m.request_focus(command_line::command_line_id()));
    }

    fn has_command_line_focus(ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(command_line::command_line_id()))
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting), mirroring every other
    /// module's own small `text_rect` helper in this file.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Every `Shape::Text` painted rect whose text is exactly `text`
    /// (walking into `Shape::Vec` nesting) - unlike `text_rect` above, which
    /// stops at the first match, this collects all of them: each column
    /// header title is painted once per panel, so a loop that wants to
    /// check both panels needs every match, not just the left one's.
    fn text_rects(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    out.push(egui::Rect::from_min_size(
                        text_shape.pos,
                        text_shape.galley.size(),
                    ));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, text, &mut out);
        }
        out
    }

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text_shape) => out.push(text_shape.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        shapes
            .iter()
            .flat_map(|clipped| {
                let mut out = Vec::new();
                walk(&clipped.shape, &mut out);
                out
            })
            .collect()
    }

    /// Every painted rect: each `Shape::Rect`'s rect and each text's own
    /// painted rect (walking into `Shape::Vec` nesting) - mirrors every
    /// other module's own `painted_rects` helper in this file.
    fn painted_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push(rect_shape.rect),
                egui::Shape::Text(text_shape) => out.push(egui::Rect::from_min_size(
                    text_shape.pos,
                    text_shape.galley.size(),
                )),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// `side`'s own table area rect: among the `list_background` fills, the
    /// ones with the table area's own `CONTAINER_RADIUS` (not
    /// `CONTROL_RADIUS`, the scrollbar track's own corner radius painted in
    /// the same colour - `sort_shortcut_keyboard_tests::table_area_rect_at`'s
    /// own doc comment explains this is needed once a panel actually has a
    /// scrollbar), sorted left to right.
    fn table_area_rect(shapes: &[egui::epaint::ClippedShape], side: Side) -> egui::Rect {
        fn walk(shape: &egui::Shape, fill: egui::Color32, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape)
                    if rect_shape.fill == fill
                        && rect_shape.corner_radius
                            == egui::CornerRadius::same(palette::CONTAINER_RADIUS) =>
                {
                    out.push(rect_shape.rect);
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, fill, out)),
                _ => {}
            }
        }
        let fill = super::test_palette().list_background;
        let mut rects = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, fill, &mut rects);
        }
        rects.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(
            rects.len(),
            2,
            "both panels' table areas should be painted, got {rects:?}"
        );
        match side {
            Side::Left => rects[0],
            Side::Right => rects[1],
        }
    }

    /// A left panel over `left_dir` (with its own `sub` subfolder, active)
    /// and a right panel over `right_dir`, in `mode`, with a fixed
    /// `[C:\, D:\]` drive list so buttons mode has something to draw.
    fn app_in(
        left_dir: &std::path::Path,
        right_dir: &std::path::Path,
        mode: DriveSelector,
    ) -> CommanderApp {
        let left = PanelState::open(left_dir.to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings.panels.drive_selector = mode;
        state.active = Side::Left;
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        CommanderApp::new(state)
    }

    /// A tempdir pair for [`app_in`]: the left one has the `sub` subfolder
    /// F29.6's own examples ask for.
    fn tmp_pair() -> (tempfile::TempDir, tempfile::TempDir) {
        let left_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(left_dir.path().join("sub")).unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        (left_dir, right_dir)
    }

    /// The exact `cd` prompt `command_line::show` paints for `path` (F12.1) -
    /// used instead of a loose `ends_with('>')` check, since a directory
    /// row's own `<DIR>` text (`panel_view.rs::row_size_text`) ends with `>`
    /// too.
    fn prompt_for(path: &std::path::Path) -> String {
        format!("{}>", path.display())
    }

    /// F29.1: at startup (empty text, no focus) the row isn't drawn at
    /// all - no prompt text among the painted shapes, and (since the field
    /// itself was never built) no `Response` recorded for its id either,
    /// unlike a merely-empty-but-still-built field.
    #[test]
    fn fresh_start_hides_the_row_and_records_no_field_response() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        let out = settle(&ctx, &mut app, SIZE, 1);

        let texts = collect_texts(&out.shapes);
        assert!(
            !texts.contains(&prompt_for(left_dir.path())),
            "no cd prompt should be painted on a fresh start, got {texts:?}"
        );
        assert!(
            ctx.read_response(command_line::command_line_id()).is_none(),
            "the field must not have been built at all on a fresh start"
        );
        assert!(app.command_line_panel_rect.is_none());
    }

    /// F29.4's basic example: a fresh start's table areas reach further
    /// down, by the row's own height, than a frame where it is shown (text
    /// `x`, no focus) - the panels are given the row's space back while it
    /// is hidden.
    #[test]
    fn fresh_start_table_areas_are_taller_than_with_the_row_shown() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        let hidden = settle(&ctx, &mut app, SIZE, 3);
        let hidden_left = table_area_rect(&hidden.shapes, Side::Left);
        let hidden_right = table_area_rect(&hidden.shapes, Side::Right);

        app.state.command_line = "x".to_string();
        let shown = settle(&ctx, &mut app, SIZE, 3);
        let shown_left = table_area_rect(&shown.shapes, Side::Left);
        let shown_right = table_area_rect(&shown.shapes, Side::Right);
        let panel_height = app
            .command_line_panel_rect
            .expect("the panel's rect should have been recorded while shown")
            .height();

        for (hidden_rect, shown_rect) in [(hidden_left, shown_left), (hidden_right, shown_right)] {
            assert!(
                (hidden_rect.bottom() - shown_rect.bottom() - panel_height).abs() <= 1.0,
                "hidden {hidden_rect:?} and shown {shown_rect:?} should differ \
                 by the command-line panel's own height ({panel_height}) ±1px"
            );
        }
    }

    /// F29.4's full rule: besides each table area's bottom edge (checked
    /// above), nothing above the tables - the menu bar, the path headers,
    /// the drive combo/buttons and the column headers - moves at all between
    /// the row hidden and shown. Run in both drive selector modes, as
    /// `assert_rects_unchanged_by_the_menu`/`_popup` do above.
    fn assert_nothing_above_the_tables_moves(mode: DriveSelector) {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), mode);
        let ctx = egui::Context::default();

        let hidden = settle(&ctx, &mut app, SIZE, 3);
        let hidden_left = table_area_rect(&hidden.shapes, Side::Left);
        let hidden_right = table_area_rect(&hidden.shapes, Side::Right);

        app.state.command_line = "x".to_string();
        let shown = settle(&ctx, &mut app, SIZE, 3);
        let shown_left = table_area_rect(&shown.shapes, Side::Left);
        let shown_right = table_area_rect(&shown.shapes, Side::Right);

        assert!((hidden_left.top() - shown_left.top()).abs() <= 1.0);
        assert!((hidden_left.left() - shown_left.left()).abs() <= 1.0);
        assert!((hidden_left.right() - shown_left.right()).abs() <= 1.0);
        assert!((hidden_right.top() - shown_right.top()).abs() <= 1.0);
        assert!((hidden_right.left() - shown_right.left()).abs() <= 1.0);
        assert!((hidden_right.right() - shown_right.right()).abs() <= 1.0);

        let cutoff = hidden_left.top().min(hidden_right.top());
        let above = |shapes: &[egui::epaint::ClippedShape]| -> Vec<egui::Rect> {
            painted_rects(shapes)
                .into_iter()
                .filter(|r| r.bottom() <= cutoff + 0.5)
                .collect()
        };
        let hidden_above = above(&hidden.shapes);
        let shown_above = above(&shown.shapes);
        // A sanity check against this whole loop vacuously passing over an
        // empty collection (the table area's own rect/fill, which includes
        // the header row, sits right at the cutoff, so there should always
        // be at least the menu bar and the path headers left above it).
        assert!(
            !hidden_above.is_empty() && !shown_above.is_empty(),
            "the \"above the tables\" collection must not be empty, or this \
             loop proves nothing"
        );
        let mut shown_above_remaining = shown_above.clone();
        for rect in &hidden_above {
            let at = shown_above_remaining
                .iter()
                .position(|r| r == rect)
                .unwrap_or_else(|| {
                    panic!("{rect:?} (above the tables, hidden) moved or vanished once shown")
                });
            shown_above_remaining.swap_remove(at);
        }

        // The cutoff above excludes the table area's own rect/fill, which
        // includes the column-header row, so the headers' own painted text
        // rects (T99's task description explicitly asks for these) are
        // checked directly here instead. Each title is painted once per
        // panel, so `text_rects` (not `text_rect`, which would only give
        // the left panel's) collects both, sorted by x so the left and
        // right panel's rects line up between the two frames.
        let by_x = |a: &egui::Rect, b: &egui::Rect| a.left().partial_cmp(&b.left()).unwrap();
        for title in ["Name", "Ext", "Size", "Date"] {
            let mut hidden_titles = text_rects(&hidden.shapes, title);
            let mut shown_titles = text_rects(&shown.shapes, title);
            assert_eq!(
                hidden_titles.len(),
                2,
                "the '{title}' column header should be painted once per \
                 panel while hidden, got {hidden_titles:?}"
            );
            assert_eq!(
                shown_titles.len(),
                2,
                "the '{title}' column header should be painted once per \
                 panel while shown, got {shown_titles:?}"
            );
            hidden_titles.sort_by(by_x);
            shown_titles.sort_by(by_x);
            assert_eq!(
                hidden_titles, shown_titles,
                "the '{title}' column header's rects (one per panel) must \
                 not move between the row hidden and shown"
            );
        }
    }

    #[test]
    fn combo_mode_nothing_above_the_tables_moves_when_the_row_appears() {
        assert_nothing_above_the_tables_moves(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_nothing_above_the_tables_moves_when_the_row_appears() {
        assert_nothing_above_the_tables_moves(DriveSelector::Buttons);
    }

    /// F29.2/F29.6: typing `c` from a fresh start shows the row on that same
    /// frame, focused, holding `c`, with the text cursor at 1 - the focus
    /// request landing on a field that was never built before (2.30).
    #[test]
    fn typing_c_on_a_fresh_start_shows_the_row_focused_with_the_cursor_at_1() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        let _ = settle(&ctx, &mut app, SIZE, 1);

        let mut events = vec![key_press(egui::Key::C, egui::Modifiers::NONE)];
        events.push(egui::Event::Text("c".to_string()));
        let out = frame(&ctx, &mut app, events, SIZE);

        assert_eq!(app.state.command_line, "c");
        assert!(
            collect_texts(&out.shapes).iter().any(|t| t == "c"),
            "the row should be shown with 'c' painted on this very frame"
        );
        assert!(has_command_line_focus(&ctx));
        let state = egui::text_edit::TextEditState::load(&ctx, command_line::command_line_id())
            .expect("the field's TextEditState should have been stored");
        let range = state
            .cursor
            .char_range()
            .expect("a cursor range should be set");
        assert_eq!(range.primary, egui::text::CCursor::new(1));
        assert_eq!(range.secondary, egui::text::CCursor::new(1));
    }

    /// F29.6: typing `c` then Backspace leaves the row shown, empty and
    /// still focused (it still has focus) - then a click on a panel row
    /// moves the cursor and only hides the row starting the *next* frame
    /// (this frame still shows it, since `bar_visible` was decided from the
    /// focus the field still had going into the frame - egui only surrenders
    /// that focus once the field is actually rebuilt during this very
    /// frame, which happens before the click's own row is even built, 2.30).
    #[test]
    fn backspace_keeps_the_empty_focused_row_then_a_click_hides_it_next_frame() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        // T99's own tests are the first in this file to click directly on a
        // panel row's own `Label` text through a bare headless `Context` -
        // `row_click_through_label_tests`' own doc comment explains why
        // that needs this (the app-wide fix `main.rs` applies for real, but
        // never runs here).
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let _ = settle(&ctx, &mut app, SIZE, 1);

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::C, egui::Modifiers::NONE),
                egui::Event::Text("c".to_string()),
            ],
            SIZE,
        );
        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Backspace, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(app.state.command_line, "");
        assert!(has_command_line_focus(&ctx), "the field keeps its focus");
        assert!(
            app.command_line_panel_rect.is_some(),
            "the row should still be shown on this frame"
        );

        let sub_rect = text_rect(&out.shapes, "[sub]").expect("the 'sub' row should be painted");
        frame(&ctx, &mut app, click_events(sub_rect.center()), SIZE);
        assert_eq!(
            app.state.left.entries[app.state.left.cursor].name, "sub",
            "the click should have moved the cursor onto that row"
        );
        assert!(
            app.command_line_panel_rect.is_some(),
            "the row stays shown for the frame the click itself lands on"
        );
        assert!(
            !has_command_line_focus(&ctx),
            "but the field has already surrendered its focus by the end of \
             that same frame (2.30)"
        );

        let next = settle(&ctx, &mut app, SIZE, 1);
        assert!(
            !collect_texts(&next.shapes).contains(&prompt_for(left_dir.path())),
            "the row must be hidden from the next frame on"
        );
        assert!(app.command_line_panel_rect.is_none());
    }

    /// F29.6: `cd sub`, Enter navigates into it and hides the row on that
    /// same frame (F12.5/F12.7's success path clears the text and gives
    /// focus back).
    #[test]
    fn cd_sub_enter_navigates_and_hides_the_row() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        app.state.command_line = "cd sub".to_string();
        let ctx = egui::Context::default();
        focus_command_line(&ctx);
        let _ = settle(&ctx, &mut app, SIZE, 1);

        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(app.state.left.path, left_dir.path().join("sub"));
        assert_eq!(app.state.command_line, "");
        assert!(
            !collect_texts(&out.shapes).contains(&prompt_for(&app.state.left.path)),
            "the row should be hidden on the very frame the cd succeeds"
        );
        assert!(app.command_line_panel_rect.is_none());
    }

    /// F29.6: `cd nosuch`, Enter opens the Error dialog and keeps the text
    /// shown (behind the dialog) - and it is still shown, without focus,
    /// after OK closes the dialog (F12.8's failure path never clears the
    /// text or touches focus beyond the Enter press's own surrender).
    #[test]
    fn cd_nosuch_enter_opens_the_error_dialog_and_keeps_the_text_shown_without_focus_after_ok() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        app.state.command_line = "cd nosuch".to_string();
        let ctx = egui::Context::default();
        focus_command_line(&ctx);
        let _ = settle(&ctx, &mut app, SIZE, 1);

        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(
            matches!(app.state.dialog, Some(Dialog::Error { .. })),
            "a failed cd should open the Error dialog"
        );
        assert_eq!(app.state.command_line, "cd nosuch");
        assert!(
            collect_texts(&out.shapes).iter().any(|t| t == "cd nosuch"),
            "the row must stay shown, with its text, behind the dialog"
        );

        let after_ok = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(app.state.dialog.is_none(), "OK should have closed it");
        assert_eq!(app.state.command_line, "cd nosuch");
        assert!(
            collect_texts(&after_ok.shapes)
                .iter()
                .any(|t| t == "cd nosuch"),
            "the row still shows 'cd nosuch' after OK"
        );
        assert!(!has_command_line_focus(&ctx), "without focus");
    }

    /// F29.6: typing `dir` and then clicking a panel row leaves the row
    /// shown (its non-empty text alone keeps `bar_visible` true), without
    /// focus.
    #[test]
    fn typing_dir_then_clicking_a_panel_row_keeps_the_row_shown_without_focus() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        // See `backspace_keeps_the_empty_focused_row_then_a_click_hides_it_
        // next_frame`'s own comment on why this is needed to click a row's
        // own text through a bare headless `Context`.
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let _ = settle(&ctx, &mut app, SIZE, 1);

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::D, egui::Modifiers::NONE),
                egui::Event::Text("d".to_string()),
            ],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::I, egui::Modifiers::NONE),
                egui::Event::Text("i".to_string()),
            ],
            SIZE,
        );
        let typed = frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::R, egui::Modifiers::NONE),
                egui::Event::Text("r".to_string()),
            ],
            SIZE,
        );
        assert_eq!(app.state.command_line, "dir");

        let sub_rect = text_rect(&typed.shapes, "[sub]").expect("the 'sub' row should be painted");
        let _ = frame(&ctx, &mut app, click_events(sub_rect.center()), SIZE);

        let next = settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(app.state.command_line, "dir", "the text stays");
        assert!(
            collect_texts(&next.shapes).iter().any(|t| t == "dir"),
            "the row stays shown since the text is not empty"
        );
        assert!(!has_command_line_focus(&ctx), "but without focus");
    }

    /// F29.3/F29.6: Esc in a focused field with text clears it and gives
    /// focus back on that very frame, hiding the row.
    #[test]
    fn esc_in_a_focused_field_with_text_hides_the_row() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        app.state.command_line = "c".to_string();
        let ctx = egui::Context::default();
        focus_command_line(&ctx);
        let _ = settle(&ctx, &mut app, SIZE, 1);

        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(app.state.command_line, "");
        assert!(
            !has_command_line_focus(&ctx),
            "Esc should have surrendered the field's focus"
        );
        assert!(
            !collect_texts(&out.shapes).contains(&prompt_for(left_dir.path())),
            "the row should be hidden on the same frame as the Esc"
        );
        assert!(app.command_line_panel_rect.is_none());
    }

    /// F29.3: Enter on a literally empty, focused field runs nothing
    /// (`cmdline::parse` gives `CommandLine::Empty`, and `run_command_line`
    /// returns without touching `command_line`), but `handle_keyboard`
    /// unconditionally surrenders the field's focus on Enter regardless of
    /// what was run - so with the text staying empty and the focus gone,
    /// `bar_visible` is `false` and the row is hidden on that very frame.
    #[test]
    fn enter_on_an_empty_focused_field_gives_focus_back_and_hides_the_row() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        focus_command_line(&ctx);
        let _ = settle(&ctx, &mut app, SIZE, 1);
        assert!(
            has_command_line_focus(&ctx),
            "sanity: the field has focus going into the Enter press"
        );

        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(app.state.command_line, "");
        assert!(
            !has_command_line_focus(&ctx),
            "Enter should always surrender the field's focus"
        );
        assert!(
            !collect_texts(&out.shapes).contains(&prompt_for(left_dir.path())),
            "the row should be hidden on the same frame as the Enter"
        );
        assert!(app.command_line_panel_rect.is_none());
    }

    /// F29.3: "a field holding only spaces keeps its text (F12.4), so that
    /// row stays" - `cmdline::parse` treats whitespace-only text the same as
    /// empty (`CommandLine::Empty`), so `run_command_line` leaves the spaces
    /// untouched; Enter still surrenders focus unconditionally, but the row
    /// stays shown (without focus) since the text is not empty.
    #[test]
    fn enter_on_a_whitespace_only_field_keeps_its_text_and_the_row_shown_without_focus() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        app.state.command_line = "   ".to_string();
        let ctx = egui::Context::default();
        focus_command_line(&ctx);
        let _ = settle(&ctx, &mut app, SIZE, 1);

        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(
            app.state.command_line, "   ",
            "the whitespace-only text must be left exactly as it was"
        );
        assert!(
            !has_command_line_focus(&ctx),
            "Enter should always surrender the field's focus"
        );
        assert!(
            collect_texts(&out.shapes).iter().any(|t| t == "   "),
            "the row must stay shown, with its whitespace text, since the \
             field is not empty"
        );
        assert!(app.command_line_panel_rect.is_some());
    }

    /// F29.6: typing `c` then Tab switches the active panel but keeps the
    /// command line's own focus (F12.3) - so the row stays shown, with `c`.
    #[test]
    fn tab_with_the_field_focused_switches_panels_and_keeps_the_row_shown_focused() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        let _ = settle(&ctx, &mut app, SIZE, 1);

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::C, egui::Modifiers::NONE),
                egui::Event::Text("c".to_string()),
            ],
            SIZE,
        );
        let out = frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Tab, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(app.state.active, Side::Right);
        assert_eq!(app.state.command_line, "c");
        assert!(has_command_line_focus(&ctx));
        assert!(
            collect_texts(&out.shapes).iter().any(|t| t == "c"),
            "the row stays shown with its text"
        );
    }

    /// A job id from a throwaway `JobQueue`, the same way `spacing_invariant_
    /// tests::fresh_job_id` builds one (`JobId`'s constructor is private to
    /// `jobs`).
    fn fresh_job_id() -> crate::jobs::JobId {
        let queue = JobQueue::new(Box::new(|| {}));
        queue.submit(Box::new(|_ctx| JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }))
    }

    /// F29.6: with the operations strip shown (a running job), its own rect
    /// is the same whether the command-line row is hidden or shown; while
    /// the row is hidden the table areas end directly above the strip, with
    /// no leftover row-sized gap (not merely "don't overlap it", which would
    /// also hold if the hidden row's own space were left as an unused gap
    /// above the strip); and while it is shown, the command-line panel
    /// itself sits directly above the strip's own panel.
    ///
    /// Each table area's bottom edge sits a fixed distance above whatever
    /// comes right after it (the status band, F1.14) - that distance is set
    /// by the status band alone and does not change between the row hidden
    /// and shown (`table_area_rect` only measures the inner list fill, not
    /// the status band below it). So "no leftover gap" is checked by
    /// comparing that fixed distance - from the table area's own bottom
    /// edge to whatever panel/strip sits directly below the whole column -
    /// between the hidden and shown frames, rather than against the
    /// command-line panel's height directly, which would wrongly count the
    /// status band's own, unrelated, height as part of it.
    #[test]
    fn operations_strip_rect_is_unchanged_and_tables_end_above_it_when_hidden() {
        let (left_dir, right_dir) = tmp_pair();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        app.state.ops.running = Some(RunningJob {
            id: fresh_job_id(),
            meta: JobMeta {
                kind: OpKind::Copy,
                sources: vec![PathBuf::from("src")],
                destination: None,
            },
            progress: None,
        });
        let ctx = egui::Context::default();

        let hidden = settle(&ctx, &mut app, SIZE, 3);
        let hidden_left = table_area_rect(&hidden.shapes, Side::Left);
        let hidden_strip = text_rect(&hidden.shapes, "Copying")
            .expect("the running job's 'Copying' verb should be painted");
        let hidden_strip_panel_rect = app
            .ops_strip_panel_rect
            .expect("the strip's panel rect should be recorded while visible");
        assert!(
            app.command_line_panel_rect.is_none(),
            "the row must actually be hidden on this frame for this test to \
             prove anything"
        );

        app.state.command_line = "x".to_string();
        let shown = settle(&ctx, &mut app, SIZE, 3);
        let shown_left = table_area_rect(&shown.shapes, Side::Left);
        let shown_strip = text_rect(&shown.shapes, "Copying")
            .expect("the running job's 'Copying' verb should still be painted");
        let shown_strip_panel_rect = app
            .ops_strip_panel_rect
            .expect("the strip's panel rect should still be recorded while visible");
        let shown_command_line_rect = app
            .command_line_panel_rect
            .expect("the row must actually be shown on this frame for this test to prove anything");
        let panel_h = shown_command_line_rect.height();

        assert_eq!(
            hidden_strip, shown_strip,
            "the operations strip's own content must not move between the \
             row hidden and shown"
        );
        assert_eq!(
            hidden_strip_panel_rect, shown_strip_panel_rect,
            "the operations strip's own panel rect must be identical \
             between the row hidden and shown, not just its painted text"
        );
        assert!(
            (hidden_left.bottom() - shown_left.bottom() - panel_h).abs() <= 1.0,
            "the table area should be taller while hidden by exactly the \
             command-line panel's own height ({panel_h}): hidden \
             {hidden_left:?}, shown {shown_left:?}"
        );
        assert!(
            (shown_command_line_rect.bottom() - shown_strip_panel_rect.top()).abs() <= 0.5,
            "with the row shown, the command-line panel {shown_command_line_rect:?} \
             should sit directly above the strip's own panel {shown_strip_panel_rect:?}"
        );

        // The fixed distance from each table area's own bottom edge to
        // whatever sits directly below the whole column - the strip itself
        // while hidden, the command-line panel while shown - must be the
        // same in both frames. If hiding the row left its own space as an
        // unused gap instead of giving it to the panels, the hidden distance
        // would be `panel_h` larger than the shown one instead of equal.
        let hidden_gap_below_the_table = hidden_strip_panel_rect.top() - hidden_left.bottom();
        let shown_gap_below_the_table = shown_command_line_rect.top() - shown_left.bottom();
        assert!(
            (hidden_gap_below_the_table - shown_gap_below_the_table).abs() <= 1.0,
            "with the row hidden, the gap below the table area \
             ({hidden_gap_below_the_table}) must equal the same gap with the \
             row shown ({shown_gap_below_the_table}), not be `panel_h` \
             ({panel_h}) larger - a larger gap would mean the hidden row's \
             own space was left unused instead of being given to the panels"
        );
    }

    /// A left panel of 60 files (`f000.txt`-`f059.txt`, plus `..` at row 0,
    /// and `sub`) - more than fit on one screen, so scrolling is actually
    /// exercised - mirrors `sort_shortcut_keyboard_tests::panel_with_60_files`.
    fn left_dir_with_60_files() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..60 {
            std::fs::write(dir.path().join(format!("f{i:03}.txt")), b"x").unwrap();
        }
        dir
    }

    /// F29.6's last example: with the cursor on the last row that is fully
    /// visible while the row is hidden, typing `x` shows the row - and on
    /// the next frame, the cursor row's text is painted inside the now
    /// shorter table area (the same "scroll on a visibility change, like a
    /// re-sort" rule 5.17 "Scroll" adds).
    #[test]
    fn typing_shows_the_row_and_scrolls_the_cursor_row_into_the_shorter_table_area() {
        let left_dir = left_dir_with_60_files();
        let right_dir = tempfile::tempdir().unwrap();
        let mut app = app_in(left_dir.path(), right_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        // Settle the table's column-width state and the initial
        // scroll-to-cursor, the same reason other tests here run more than
        // one pass before measuring anything.
        let mut out = settle(&ctx, &mut app, SIZE, 5);

        // Find the last fully-visible row's name by scanning the painted
        // `fNNN` texts inside the (hidden-row) table area and taking the one
        // with the greatest top, then move the cursor onto it.
        let table = table_area_rect(&out.shapes, Side::Left);
        let mut last_visible: Option<(String, egui::Rect)> = None;
        for i in 0..60 {
            let name = format!("f{i:03}");
            if let Some(rect) = text_rect(&out.shapes, &name) {
                if table.contains_rect(rect)
                    && last_visible
                        .as_ref()
                        .map(|(_, r)| rect.top() > r.top())
                        .unwrap_or(true)
                {
                    last_visible = Some((name, rect));
                }
            }
        }
        let (last_name, _) = last_visible.expect("at least one file row should be visible");
        let cursor_index = app
            .state
            .left
            .entries
            .iter()
            .position(|e| e.name == format!("{last_name}.txt"))
            .expect("the row should be a real entry");
        app.state.left.cursor = cursor_index;
        out = settle(&ctx, &mut app, SIZE, 3);
        let table = table_area_rect(&out.shapes, Side::Left);
        let cursor_rect = text_rect(&out.shapes, &last_name)
            .expect("the cursor row should still be painted before typing");
        assert!(
            table.contains_rect(cursor_rect),
            "sanity: the cursor row must be fully visible before typing"
        );

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::X, egui::Modifiers::NONE),
                egui::Event::Text("x".to_string()),
            ],
            SIZE,
        );

        // The animated scroll needs a few passes to settle, as every other
        // scroll test here does.
        let mut shapes = Vec::new();
        for _ in 0..40 {
            let out = settle(&ctx, &mut app, SIZE, 1);
            shapes = out.shapes;
        }
        let table = table_area_rect(&shapes, Side::Left);
        let cursor_rect = text_rect(&shapes, &last_name)
            .expect("the cursor row should still be painted once the scroll settles");
        assert!(
            table.contains_rect(cursor_rect),
            "'{last_name}' ({cursor_rect:?}) should be painted inside the \
             now-shorter table area ({table:?}) once the scroll settles"
        );
    }
}

/// T32/F13: drives the real [`CommanderApp::frame`] through a headless
/// `egui::Context`, the exact end-to-end path DESIGN.md section 5.4's
/// "Theme sync (F13)" describes - not just `ThemeSync`/`palette::apply_theme`
/// checked separately (`ui/palette.rs`'s own tests) - covering F13.2's test
/// form, F13.3's "single pass unless the theme changed", and F13.4's
/// "keyboard input handled exactly once per frame". Also carries forward
/// T29's F9.2/F9.11 "OS theme feed" coverage, adapted from the pre-T32
/// `apply_frame_theme` function (removed) to drive `frame` instead.
#[cfg(test)]
mod theme_frame_tests {
    use super::*;
    use crate::panel::PanelState;
    use crate::theme::{Rgb, ThemeSel, DARK, LIGHT, WARM_PAPER};

    fn windowed_input(system_theme: Option<egui::Theme>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            system_theme,
            ..Default::default()
        }
    }

    fn color32(rgb: Rgb) -> egui::Color32 {
        egui::Color32::from_rgb(rgb.r, rgb.g, rgb.b)
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A fresh `CommanderApp` over two empty temporary directories, plus
    /// `names` as files under the left panel's directory (F7.5-style
    /// fixtures for the sweep test below; an empty slice for the tests that
    /// don't care about panel contents).
    fn app_with_left_files(names: &[&str]) -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::File::create(left_dir.path().join(name)).unwrap();
        }
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        (
            left_dir,
            right_dir,
            CommanderApp::new(AppState::new(left, right)),
        )
    }

    /// Every `Color32` any `Shape::Rect` in `out.shapes` (the root
    /// viewport's painted output) is filled with, walking into `Shape::Vec`
    /// nesting - F13.2's test form is stated in terms of exactly these
    /// painted rectangles ("a rectangle filled with ...").
    fn rect_fill_colors(out: &egui::FullOutput) -> Vec<egui::Color32> {
        fn walk(shape: &egui::Shape, colors: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Rect(r) => colors.push(r.fill),
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, colors);
                    }
                }
                _ => {}
            }
        }
        let mut colors = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut colors);
        }
        colors
    }

    /// F13.2's exact test form: `out`'s painted rectangles include `new`'s
    /// `background` (`egui::Visuals::panel_fill`, painted by `CentralPanel`)
    /// and `list_background` (painted directly from this frame's `Palette`
    /// by `panel_view::show`), and none filled with `old`'s.
    fn assert_atomically_switched(
        out: &egui::FullOutput,
        new: &crate::theme::ThemeColors,
        old: &crate::theme::ThemeColors,
    ) {
        let colors = rect_fill_colors(out);
        assert!(
            colors.contains(&color32(new.background)),
            "the change frame's output should contain a rectangle filled \
             with the new theme's background"
        );
        assert!(
            colors.contains(&color32(new.list_background)),
            "the change frame's output should contain a rectangle filled \
             with the new theme's list_background"
        );
        assert!(
            !colors.contains(&color32(old.background)),
            "the change frame's output should contain no rectangle filled \
             with the old theme's background"
        );
        assert!(
            !colors.contains(&color32(old.list_background)),
            "the change frame's output should contain no rectangle filled \
             with the old theme's list_background"
        );
    }

    /// F13.2/F13.3, for a `settings.theme.active` change (OK in Settings, in
    /// the real app - T32 doesn't yet have a Settings window of its own to
    /// drive, so the draft/state change is made directly): the frame the
    /// active theme changes on paints only the new theme's colours and took
    /// two passes; the next, unchanged frame is back to one.
    #[test]
    fn settings_theme_change_is_atomic_and_single_pass_otherwise() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        app.state.settings.theme.active = "Light".to_string();
        let ctx = egui::Context::default();

        // Frame 1: the very first frame the app's `ThemeSync` ever sees
        // necessarily applies+discards once too (it has no "previously
        // applied" theme yet to compare against) - not what F13.3 is about,
        // so not asserted here.
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        // Frame 2: LIGHT is now already applied, so resolving it again
        // takes a single pass - the real "no change" sanity check.
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            out.platform_output.num_completed_passes, 1,
            "sanity: settling on the already-active theme takes one pass"
        );

        // Frame 3: the change frame.
        app.state.settings.theme.active = "Dark".to_string();
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "F13.3: the frame the theme actually changes on takes an extra pass"
        );
        assert_atomically_switched(&out, &DARK, &LIGHT);
        out.textures_delta.clear();

        // Frame 4: no change.
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            out.platform_output.num_completed_passes, 1,
            "F13.3: a frame with no theme change is back to a single pass"
        );
    }

    /// F19/T49, in the same F13.2-form shape as the test above: switching
    /// `active` to the third built-in, `Warm Paper`, in a single frame (OK
    /// in Settings, in the real app) paints only `WARM_PAPER`'s colours in
    /// that frame, none of the old theme's - proving the new built-in's
    /// fills actually appear through the same atomic switch F13 already
    /// guarantees for `Light`/`Dark`.
    #[test]
    fn settings_theme_change_to_warm_paper_is_atomic() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        app.state.settings.theme.active = "Light".to_string();
        let ctx = egui::Context::default();

        // Frame 1: settle on LIGHT.
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        // Frame 2: the change frame, Light -> Warm Paper.
        app.state.settings.theme.active = "Warm Paper".to_string();
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "F13.3: the frame the theme actually changes on takes an extra pass"
        );
        assert_atomically_switched(&out, &WARM_PAPER, &LIGHT);
        out.textures_delta.clear();
    }

    /// F13.2/F13.3/F9.11, for an OS light/dark switch while `System` is
    /// active: same shape, fed through `RawInput::system_theme` instead of a
    /// `settings.theme.active` edit.
    #[test]
    fn os_theme_change_while_system_is_active_is_atomic_and_single_pass_otherwise() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        assert_eq!(
            app.state.settings.theme.active, "System",
            "sanity: default active theme"
        );
        let ctx = egui::Context::default();

        // Frame 1: `ThemeSync`'s first-ever apply, not asserted (see the
        // sibling test above for why).
        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Light)), |ui| app.frame(ui));
        out.textures_delta.clear();

        // Frame 2: LIGHT (from `Some(Light)`) is already applied.
        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Light)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(out.platform_output.num_completed_passes, 1);

        // Frame 3: the OS reports Dark - the change frame.
        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Dark)), |ui| app.frame(ui));
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "F13.3: the frame the OS report actually changes on takes an extra pass"
        );
        assert_atomically_switched(&out, &DARK, &LIGHT);
        out.textures_delta.clear();

        // Frame 4: no change.
        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Dark)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(out.platform_output.num_completed_passes, 1);
    }

    /// F9.2/F9.11, carried over from T29's `theme_feed_tests` (formerly
    /// `system_active_follows_every_system_theme_report`, driving
    /// `apply_frame_theme` directly) and rewritten through
    /// `CommanderApp::frame` now that theme resolution goes through
    /// `ThemeSync` instead: with the default `theme.active = "System"`,
    /// every frame's `RawInput::system_theme` report is followed -
    /// `Some(Dark)` resolves to `DARK`, a later frame's `Some(Light)`
    /// resolves to `LIGHT`, and a later frame's `None` (no OS preference
    /// reported) also resolves to `LIGHT` (F9.2's "`Light` while it reports
    /// light mode or reports nothing at all").
    #[test]
    fn system_active_follows_every_system_theme_report() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        assert_eq!(
            app.state.settings.theme.active, "System",
            "sanity: default active theme"
        );
        let ctx = egui::Context::default();

        // Frame 1: `ThemeSync`'s first-ever apply, not asserted (see the
        // sibling tests above for why).
        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Dark)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(DARK.background),
            "Some(Dark) should resolve to DARK"
        );

        // Frame 2: the OS switches to Light - resolves to LIGHT.
        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Light)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(LIGHT.background),
            "a later frame reporting Some(Light) should resolve to LIGHT"
        );

        // Frame 3: no OS preference reported at all - also resolves to
        // LIGHT, per F9.2's documented fallback.
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(LIGHT.background),
            "no OS preference reported (None) should also resolve to LIGHT"
        );
    }

    /// F9.2/F9.11, carried over from T29's `theme_feed_tests` (formerly
    /// `light_active_ignores_the_system_theme_report`) and rewritten through
    /// `CommanderApp::frame`: with `theme.active = "Light"`, `Some(Dark)`
    /// must still resolve to `LIGHT` - the OS report only affects the
    /// colours actually shown while `System` is the active theme.
    #[test]
    fn light_active_ignores_the_system_theme_report() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        app.state.settings.theme.active = "Light".to_string();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(Some(egui::Theme::Dark)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            color32(LIGHT.background),
            "with theme.active = \"Light\", Some(Dark) must still resolve to LIGHT"
        );
    }

    /// F13.4: an ArrowDown key event on a theme-change frame moves the
    /// cursor by exactly one row - not zero (input lost to the discarded
    /// pass) and not two (input processed again on the repeat pass).
    #[test]
    fn arrow_down_on_a_theme_change_frame_moves_the_cursor_by_one_row() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&["a", "b"]);
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();
        let cursor_before = app.state.left.cursor;

        app.state.settings.theme.active = "Dark".to_string();
        let mut raw_input = windowed_input(None);
        raw_input.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "sanity: this was a theme-change frame"
        );
        assert_eq!(
            app.state.left.cursor,
            cursor_before + 1,
            "ArrowDown on a theme-change frame should move the cursor by \
             exactly one row"
        );
    }

    /// F13.4: a Shift sweep is not ended by a theme-change frame's extra
    /// pass - modelled on `shift_sweep_keyboard_tests::
    /// shift_down_twice_while_held_marks_a_and_b` (T24), but with the second
    /// Shift+Down landing on a frame that also changes the theme. This is a
    /// behaviour test, not a regression test for the
    /// `current_pass_index() > 0` guard itself: egui's own
    /// `InputState::begin_pass` already carries `modifiers` forward from the
    /// previous pass, so the repeat pass still reads Shift as held with or
    /// without the guard, and the sweep survives either way. See
    /// `handle_keyboard_repeat_pass_tests::
    /// repeat_pass_guard_suppresses_key_event_processing` above for a test
    /// that actually fails without the guard.
    #[test]
    fn shift_sweep_is_not_ended_by_a_theme_change_frames_extra_pass() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&["a", "b", "c", "d"]);
        app.state.left.cursor = 1;
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(None), |_ui| {});
        out.textures_delta.clear();

        // Frame 1: Shift goes down alongside the first ArrowDown, no theme
        // change - marks `a`, cursor lands on 2.
        let mut raw_input = windowed_input(None);
        raw_input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        raw_input.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        });
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.left.is_marked(1),
            "a should be marked after frame 1"
        );
        assert_eq!(app.state.left.cursor, 2);

        // Frame 2: Shift is still held (sticky, no `ModifiersChanged` this
        // frame - matching a real winit integration), second ArrowDown -
        // *and* the theme changes, so this frame takes an extra, input-less
        // repeat pass.
        app.state.settings.theme.active = "Dark".to_string();
        let mut raw_input = windowed_input(None);
        raw_input.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        });
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "sanity: frame 2 was a theme-change frame"
        );
        assert!(app.state.left.is_marked(1), "a should still be marked");
        assert!(
            app.state.left.is_marked(2),
            "b should be marked - the sweep must not have been ended by \
             the extra pass"
        );
        assert_eq!(app.state.left.cursor, 3);
    }

    /// F13.1's "every live-preview change in the Settings window: combo
    /// selection" and "OK in Settings with another theme selected", driven
    /// through the *real* `settings_window`/`AppState::confirm_settings` path
    /// (T30's `current_theme_uses_the_draft_selection_...` test pattern),
    /// not just a direct `settings.theme.active` write like the sibling
    /// `settings_theme_change_is_atomic_and_single_pass_otherwise` above.
    /// Unlike the realistic "preview settles on its own frame, OK comes
    /// later" sequence `settings_dialog_ok_after_a_settled_preview_takes_a_
    /// single_pass` below covers, here the combo change and OK are both
    /// applied before the preview is ever given a frame of its own to paint,
    /// so the DARK preview is never actually shown mid-edit; the very first
    /// frame that paints anything after the combo change already shows the
    /// final, OK'd DARK, in a single atomic (two-pass) step.
    ///
    /// T35 (F10): OK is a real button click inside `settings_view::
    /// show_window`'s own content, applied from there via `state.
    /// confirm_settings()` - not a key press (`ui/mod.rs::handle_keyboard`'s
    /// own "no dialog" branch still maps a bare Enter to `Command::Enter`,
    /// "open the item under the cursor", since Settings never touches
    /// `state.dialog`; F10.2 keeps that working, but it does mean a literal
    /// `Key::Enter` event can't stand in for OK from a test driving the
    /// *root* window's input the way this one does - `settings_view::
    /// show_window`'s own Enter handling only ever sees a real OS window's
    /// own, separate input in the shipped app). Calling `confirm_settings()`
    /// directly, right after the draft edit and before the next frame,
    /// exercises the exact same OK sequence a real click runs, without the
    /// added complexity of locating and clicking the OK button's painted
    /// rect for a test that is about F13's atomicity, not about the click
    /// itself (`settings_window_tests::ok_click_saves_settings_and_closes_
    /// the_window` below is the dedicated real-click test for that).
    #[test]
    fn settings_dialog_combo_change_and_ok_in_the_same_frame_is_atomic() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        app.state.settings.theme.active = "Light".to_string();
        // A real, writable settings location, so `confirm_settings`'s F6.5
        // save succeeds and it actually closes the window (F6.3) instead of
        // replacing it with the F6.9 "no location" `Dialog::Error` - this
        // test is about F13's atomicity, not F6's settings-location error
        // handling.
        let app_dir = tempfile::tempdir().unwrap();
        app.state.settings_location = Some(crate::settings::SettingsLocation::in_app_dir(
            app_dir.path().to_path_buf(),
        ));
        let ctx = egui::Context::default();

        // Frame 1: settle at LIGHT, window closed.
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        // Frame 2: open Settings and settle with the draft mirroring the
        // active theme (LIGHT) - not itself a change.
        app.state.dispatch(Command::OpenSettings);
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            out.platform_output.num_completed_passes, 1,
            "sanity: opening Settings with the draft matching the active \
             theme takes one pass"
        );

        // Frame 3: the combo is switched to Dark (simulated the same way
        // T30's own `current_theme` tests do: mutating the open draft
        // directly) and OK (`confirm_settings`) is applied before this very
        // same frame runs.
        {
            let Some(draft) = &mut app.state.settings_window else {
                panic!("the Settings window should still be open");
            };
            draft.selected = ThemeSel::Builtin(1); // "Dark"
        }
        app.state.confirm_settings();
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));

        assert!(
            app.state.settings_window.is_none(),
            "confirm_settings should have closed the Settings window"
        );
        assert_eq!(
            app.state.settings.theme.active, "Dark",
            "OK should have saved the combo's Dark selection"
        );
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "F13.3: the frame the combo selection actually changes on \
             takes an extra pass"
        );
        assert_atomically_switched(&out, &DARK, &LIGHT);
        out.textures_delta.clear();
    }

    /// The realistic counterpart to the test above: the live-preview change
    /// settles on its own frame first (already covered atomic by the
    /// combo-change half of the test above), and OK (Enter) only comes on a
    /// later frame once Dark is already both previewed and applied - so OK
    /// itself has no colour left to switch and closes Settings in a single
    /// pass (F13.3: "frames in which the theme does not change are drawn in
    /// a single pass").
    #[test]
    fn settings_dialog_ok_after_a_settled_preview_takes_a_single_pass() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        app.state.settings.theme.active = "Light".to_string();
        // See the sibling test above for why a real settings location is
        // needed for OK to actually close the dialog.
        let app_dir = tempfile::tempdir().unwrap();
        app.state.settings_location = Some(crate::settings::SettingsLocation::in_app_dir(
            app_dir.path().to_path_buf(),
        ));
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        app.state.dispatch(Command::OpenSettings);
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        {
            let Some(draft) = &mut app.state.settings_window else {
                panic!("the Settings window should still be open");
            };
            draft.selected = ThemeSel::Builtin(1); // "Dark"
        }
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "sanity: the live preview change is itself a change frame"
        );

        // See the sibling test above for why `confirm_settings()` is called
        // directly here rather than through a real button click or key
        // event.
        app.state.confirm_settings();
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));

        assert!(app.state.settings_window.is_none());
        assert_eq!(app.state.settings.theme.active, "Dark");
        assert_eq!(
            out.platform_output.num_completed_passes, 1,
            "F13.3: OK after an already-settled preview shows no new \
             colour, so it takes a single pass"
        );
        out.textures_delta.clear();
    }

    /// F13.1's "Cancel, Esc or the close button restoring the old theme"
    /// (F6.3): a live preview is applied (settling on Dark, its own change
    /// frame), then a real Esc key event, pressed *within* the very frame
    /// this test checks, must show the reverted LIGHT atomically in that
    /// same frame (no frame ever paints a mix of the two) - this is T35's
    /// own required test ("a theme change made in the Settings content
    /// produces F13.2-conformant output in the same frame"): `settings_view::
    /// show_window`'s `begin_pass` (at the very top of its callback) still
    /// resolves this pass from the old, already-applied Dark (no mismatch of
    /// its own there), and it's only *after* Esc is consumed and
    /// `cancel_settings()` runs, later in the very same callback, that the
    /// theme has moved to LIGHT - by then `cancel_settings()` has already
    /// cleared `state.settings_window`, so `show_window`'s own `end_pass`
    /// call is skipped (its guard against painting one empty `CentralPanel`
    /// frame into a window that's about to be dropped), and it's the
    /// *root* pass's own `end_pass`, in `CommanderApp::frame`, that sees
    /// `current_theme()` has moved and discards-and-repeats the root pass -
    /// exactly the `ThemeSync::end_pass` discard branch that T34's interim
    /// (no Settings input at all) couldn't reach from a real key event, and
    /// that `palette::tests::
    /// end_pass_applies_a_theme_that_changed_during_the_pass_and_requests_a_
    /// discard` only ever proved for `ThemeSync` in isolation, not through
    /// real `AppState`/`settings_view` wiring.
    #[test]
    fn settings_dialog_cancel_restores_the_old_theme_atomically() {
        let (_left_dir, _right_dir, mut app) = app_with_left_files(&[]);
        app.state.settings.theme.active = "Light".to_string();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        app.state.dispatch(Command::OpenSettings);
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        out.textures_delta.clear();

        {
            let Some(draft) = &mut app.state.settings_window else {
                panic!("the Settings window should still be open");
            };
            draft.selected = ThemeSel::Builtin(1); // "Dark"
        }
        let mut out = ctx.run_ui(windowed_input(None), |ui| app.frame(ui));
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "sanity: the live preview to Dark is itself a change frame"
        );
        assert_atomically_switched(&out, &DARK, &LIGHT);
        out.textures_delta.clear();

        // A real Esc key event, read by `settings_view::show_window`'s own
        // Enter/Esc handling from this (headless-fallback, so shared with
        // the root's) input - not a direct `cancel_settings()` call. No
        // dialog is open (Settings never touches `state.dialog`) and no
        // quick search is open, so `handle_keyboard`'s own "no dialog"
        // branch leaves a bare Esc completely unconsumed (`keys::map_key`
        // has no mapping for it - see `keys::tests`), letting it reach
        // `show_window`'s own consumption further down the very same pass.
        let mut raw_input = windowed_input(None);
        raw_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));

        assert!(
            app.state.settings_window.is_none(),
            "Esc, read from the Settings window's own input, should have \
             closed it (F10.4)"
        );
        assert_eq!(
            app.state.settings.theme.active, "Light",
            "Cancel must never have written the Dark preview to settings"
        );
        assert_eq!(
            out.platform_output.num_completed_passes, 2,
            "F13.1/F13.2: end_pass, not begin_pass, must catch this - Esc \
             is consumed and cancel_settings() applied *during* this pass, \
             after begin_pass already resolved it from the still-applied \
             Dark"
        );
        assert_atomically_switched(&out, &LIGHT, &DARK);
        out.textures_delta.clear();
    }
}

/// T38/F18.6: a real click on a drive button, driven through the full
/// `CommanderApp::frame` (not just `panel_view::path_header` in isolation,
/// unlike `ui/panel_view.rs`'s own T38 tests), must not leave any stray
/// keyboard focus behind that would break the ordinary Tab-switches-panels
/// behaviour (F1.9).
#[cfg(test)]
mod drive_buttons_tab_tests {
    use super::*;
    use crate::app::AppState;
    use crate::panel::PanelState;
    use crate::settings::DriveSelector;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting), mirroring `settings_
    /// window_tests`'s own `text_rect` helper above.
    fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text))
    }

    /// A `CommanderApp` over one real tempdir (on `C:` - see `ui/
    /// panel_view.rs`'s own `panel_on_drive_c` for why this holds on every
    /// machine this runs on), in F18.1's buttons mode, with a fake `[C:\,
    /// D:\]` drive list injected directly into `AppState::drives` (rather
    /// than a real `refresh_drives()` probe, which this test has no need
    /// to exercise).
    fn app_in_buttons_mode() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings.panels.drive_selector = DriveSelector::Buttons;
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        (dir, CommanderApp::new(state))
    }

    #[test]
    fn tab_after_a_drive_button_click_still_switches_the_active_panel() {
        let (_dir, mut app) = app_in_buttons_mode();
        assert_eq!(app.state.active, Side::Left, "sanity: starts on Left");
        let ctx = egui::Context::default();

        // Frame 1: plain layout, just to find the left panel's own "C:"
        // button (F18.3: clicking it still reports a click, and navigates
        // that panel to the drive root, even though it's already there).
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let c_rect = text_rect(&out, "C:").expect("C: button painted");
        out.textures_delta.clear();

        // Frame 2: click it for real.
        let mut out = ctx.run_ui(click_input(c_rect.center()), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            app.state.active,
            Side::Left,
            "sanity: clicking the left panel's own drive button should \
             (re)activate it, same as any other mouse action on it"
        );
        assert!(
            app.state.dialog.is_none(),
            "sanity: navigating to the drive root the panel is already \
             under should not fail"
        );
        assert_eq!(
            app.state.left.path,
            PathBuf::from(r"C:\"),
            "sanity: the click must have actually landed on the C: button \
             (not, say, missed onto the file table), otherwise the Tab \
             check below would pass even if the button were never hit"
        );
        assert!(
            ctx.memory(|m| m.focused()).is_none(),
            "sanity: clicking a drive button must not give it keyboard \
             focus - egui 0.36 doesn't focus on click, but this pins that \
             down explicitly rather than relying on it as an accident"
        );

        // Frame 3: a bare Tab keypress right after the click above.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            app.state.active,
            Side::Right,
            "Tab must still switch the active panel right after a drive- \
             button click (F18.6)"
        );
    }
}

/// T38/F18.5: `CommanderApp::frame` refreshes `state.drives` at exactly the
/// points DESIGN.md 5.4 "Drive list" calls for - the first frame buttons
/// mode is active (startup or a mode switch) and a frame where the main
/// viewport regains focus - and never otherwise, driven through the real
/// `CommanderApp::frame` (not `AppState::refresh_drives` called directly),
/// since what's actually under test is `frame`'s own `drive_buttons_was_
/// active`/`viewport_was_focused` bookkeeping, not `refresh_drives` itself
/// (already covered on its own by `src/app.rs`'s `refresh_drives`/
/// `select_drive` tests).
#[cfg(test)]
mod drive_list_refresh_tests {
    use super::*;
    use crate::app::AppState;
    use crate::panel::PanelState;
    use crate::settings::DriveSelector;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// `windowed_input` plus an explicit `ViewportInfo::focused` on the root
    /// viewport (`None` by default otherwise, per egui's own
    /// `ViewportInfo::default()`), the same way `settings_shortcut_tests`'s
    /// `root_close_request_does_not_close_settings` sets other root
    /// `ViewportInfo` fields - this is what `frame`'s own `ctx.input(|i|
    /// i.viewport().focused)` reads, *not* `RawInput::focused` (a different,
    /// unrelated top-level field).
    fn focus_input(focused: Option<bool>) -> egui::RawInput {
        let mut input = windowed_input();
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                focused,
                ..Default::default()
            },
        );
        input
    }

    fn app_over_one_dir() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        let state = AppState::new(left, right);
        (dir, CommanderApp::new(state))
    }

    /// F18.5 "read at startup": an app that already starts in buttons mode
    /// (e.g. loaded from a settings file with `drive_selector = "buttons"`)
    /// has an empty `drives` list until the very first frame runs -
    /// `AppState::new`/`new_with_repaint` never probe the filesystem
    /// themselves (see `AppState::drives`'s own doc comment) - and it is
    /// populated by that first frame.
    #[test]
    fn buttons_mode_from_the_start_refreshes_drives_on_the_first_frame() {
        let (_dir, mut app) = app_over_one_dir();
        app.state.settings.panels.drive_selector = DriveSelector::Buttons;
        assert!(
            app.state.drives.is_empty(),
            "sanity: nothing has refreshed the drive list yet"
        );

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            !app.state.drives.is_empty(),
            "the drive list should have been read on the very first frame \
             buttons mode is active (F18.5's \"at startup\") - this \
             machine's own C: drive, at least, should always be found"
        );
    }

    /// F18.5 "when buttons mode is switched on", plus its combo-mode mirror
    /// (5.4 \"Drive list\": \"Combo mode keeps its own lazy list,
    /// unchanged\"): combo mode never populates `state.drives` on its own,
    /// but switching to buttons mode (as `confirm_settings` does on OK,
    /// F18.1) refreshes it on the very next frame.
    #[test]
    fn switching_to_buttons_mode_refreshes_drives_but_combo_mode_never_does() {
        let (_dir, mut app) = app_over_one_dir();
        assert_eq!(
            app.state.settings.panels.drive_selector,
            DriveSelector::Combo,
            "sanity: starts in combo mode"
        );
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.drives.is_empty(),
            "combo mode must never probe the drive list into state.drives - \
             it lists lazily on its own popup instead (DESIGN.md 5.4 \
             \"Drive list\")"
        );

        app.state.settings.panels.drive_selector = DriveSelector::Buttons;
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            !app.state.drives.is_empty(),
            "switching to buttons mode should refresh the drive list on the \
             very next frame (F18.5's \"when buttons mode is switched on\")"
        );
    }

    /// F18.5 "each time the main window regains focus": with buttons mode
    /// already active (so the startup refresh above is not what's being
    /// measured here), a frame where the root viewport's `focused` goes
    /// from `Some(false)` to `Some(true)` refreshes the list again; losing
    /// focus does not. `state.drives` is deliberately cleared right after
    /// the startup refresh so a later refresh is directly observable
    /// (populated again) rather than indistinguishable from "never
    /// changed".
    #[test]
    fn regaining_main_window_focus_in_buttons_mode_refreshes_drives_again() {
        let (_dir, mut app) = app_over_one_dir();
        app.state.settings.panels.drive_selector = DriveSelector::Buttons;
        let ctx = egui::Context::default();

        // Frame 1: the startup refresh (covered on its own above) - just
        // needed here to get `drive_buttons_was_active` past its initial
        // transition, with the window focused throughout.
        let mut out = ctx.run_ui(focus_input(Some(true)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            !app.state.drives.is_empty(),
            "sanity: the startup refresh happened"
        );
        app.state.drives.clear();

        // Frame 2: the window loses focus - buttons mode is already active
        // and this isn't a focus *gain*, so no refresh happens.
        let mut out = ctx.run_ui(focus_input(Some(false)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.drives.is_empty(),
            "losing focus must not refresh the drive list"
        );

        // Frame 3: the window regains focus (e.g. after plugging in a USB
        // drive while another window was active, F18.5's worked example) -
        // exactly the transition under test.
        let mut out = ctx.run_ui(focus_input(Some(true)), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            !app.state.drives.is_empty(),
            "regaining focus while in buttons mode should refresh the \
             drive list again (F18.5)"
        );
    }

    /// The combo-mode counterpart of the focus-regain test above: 5.4
    /// "Drive list" scopes the whole focus-regain refresh to buttons mode
    /// only ("In buttons mode only, ... state.refresh_drives() ...") - a
    /// focus regain while still in combo mode must not start populating
    /// `state.drives` either.
    #[test]
    fn regaining_focus_in_combo_mode_never_refreshes_drives() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(focus_input(Some(false)), |ui| app.frame(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(focus_input(Some(true)), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.drives.is_empty(),
            "combo mode must never populate AppState::drives, even across a \
             focus regain"
        );
    }
}

/// T41 (F17): headless, real-frame tests for `AppState::on_close_requested`
/// wired into `CommanderApp::frame` (5.4 "Close handling" steps 1 and 5) and
/// `handle_keyboard`'s `Dialog::ConfirmExit { in_progress: true, .. }` Enter
/// exception (5.4 "Keyboard (F10-F12)" step 2). `tests/app.rs` covers
/// `on_close_requested`/`confirm_dialog`/`cancel_dialog` themselves
/// (egui-free); this module is only about the two things that need a real
/// `egui::Context` on top of that: reading a close request off the *root*
/// viewport's own `RawInput` at all, and the `ViewportCommand::CancelClose`/
/// `Close` commands `frame` sends back in response.
#[cfg(test)]
mod close_confirmation_tests {
    use super::*;
    use crate::app::{AppState, Dialog, JobMeta};
    use crate::jobs::JobOutcome;
    use crate::ops::OpKind;
    use crate::panel::PanelState;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` - the same lookup `settings_shortcut_tests`/`drive_list_refresh_
    /// tests` and others in this file already use to click a button without
    /// hard-coding window placement.
    fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text))
    }

    fn app_over_one_dir() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        (dir, CommanderApp::new(AppState::new(left, right)))
    }

    /// A `RawInput` reporting a close request on the *root* viewport
    /// (`ViewportInfo::events` carrying `ViewportEvent::Close`) - exactly
    /// what egui-winit reports a real native close (the window's close
    /// button, Alt+F4, or Close from the taskbar) as, and the only kind of
    /// close request `CommanderApp::frame` ever reads (5.4 "Close handling"
    /// step 1: `ctx.input(|i| i.viewport().close_requested())`).
    fn close_request_input() -> egui::RawInput {
        let mut input = windowed_input();
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        input
    }

    fn job_meta(kind: OpKind) -> JobMeta {
        JobMeta {
            kind,
            sources: vec![PathBuf::from("src")],
            destination: None,
        }
    }

    /// Re-renders the currently-open `Dialog::ConfirmExit` via
    /// `dialogs::show_confirm_exit_with_ids` (rather than the generic
    /// `dialogs::show`, which discards the ids) purely to learn Yes's and
    /// No's specific `egui::Id`s - mirrors `dialog_focus_tests::
    /// confirm_delete_yes_focus`'s own extra-pass technique exactly, and,
    /// like that helper, is only ever called with `just_opened: false`, so
    /// it never itself requests focus - the ids it returns are then checked
    /// against whatever `app.frame` already left focused for real.
    fn confirm_exit_focus_ids(ctx: &egui::Context, state: &AppState) -> (egui::Id, egui::Id) {
        let Some(Dialog::ConfirmExit {
            in_progress,
            dont_ask,
        }) = state.dialog.as_ref()
        else {
            panic!("expected an open Dialog::ConfirmExit");
        };
        let in_progress = *in_progress;
        let mut dont_ask = *dont_ask;
        let mut result = None;
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            let (_, yes_id, no_id) =
                dialogs::show_confirm_exit_with_ids(ctx, in_progress, &mut dont_ask, false);
            result = Some((yes_id, no_id));
        });
        out.textures_delta.clear();
        result.expect("show_confirm_exit_with_ids always returns ids")
    }

    /// 5.4 "Close handling" steps 1, 4 and 5, with nothing in progress: a
    /// close request delivered on the root viewport's own input is cancelled
    /// (`ViewportCommand::CancelClose`, so the window doesn't actually close
    /// this frame) and opens F17.3's dialog (no work in progress,
    /// `confirm_exit` at its default `true`, F14.2's setting untouched). A
    /// following Enter (F17.5: Yes is the default while nothing is in
    /// progress, so `handle_keyboard`'s ordinary dialog-Enter path applies)
    /// confirms it and, since `exit_approved` just became `true` outside of
    /// a live close request, `frame` sends `ViewportCommand::Close` itself,
    /// this same frame (step 5) - a later close request would then read
    /// `exit_approved` and return `Close` at once, letting eframe actually
    /// close the window.
    #[test]
    fn close_request_with_nothing_in_progress_is_cancelled_then_enter_approves_and_closes() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let root = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("the root viewport always has an entry in viewport_output");
        assert!(
            root.commands.contains(&egui::ViewportCommand::CancelClose),
            "a close request must be cancelled while F17.3 still needs \
             answering, got {:?}",
            root.commands
        );
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: false,
                    dont_ask: false
                })
            ),
            "no work in progress and confirm_exit at its default should \
             open F17.3's dialog, unticked, got {:?}",
            app.state.dialog
        );

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::Enter));
        let out = ctx.run_ui(raw_input, |ui| app.frame(ui));

        assert!(
            app.state.dialog.is_none(),
            "Enter (F17.3's default is Yes) should have closed the dialog"
        );
        assert!(app.state.exit_approved, "Enter/Yes should approve the exit");
        let root = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("the root viewport always has an entry in viewport_output");
        assert!(
            root.commands.contains(&egui::ViewportCommand::Close),
            "5.4 step 5: exit_approved becoming true outside of a live \
             close request must send ViewportCommand::Close itself, got {:?}",
            root.commands
        );
    }

    /// 5.4 "Close handling"/F17.5, with a job actually running: a close
    /// request opens F17.2's always-ask dialog instead of F17.3's; a
    /// following Enter (F17.2's default is No) must close the dialog
    /// *without* approving the exit - `handle_keyboard`'s `ConfirmExit {
    /// in_progress: true, .. }` exception is what makes Enter call
    /// `cancel_dialog` here instead of the usual `confirm_dialog` - so no
    /// `ViewportCommand::Close` is sent, `exit_approved` stays `false`, and
    /// the job is left running untouched. A later close request, this time
    /// answered with a real click on "Yes", does approve the exit.
    #[test]
    fn close_request_with_a_running_job_opens_f17_2_and_enter_means_no() {
        let (_dir, mut app) = app_over_one_dir();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        app.state.submit_job(
            job_meta(OpKind::Copy),
            Box::new(move |_ctx| {
                let _ = gate_rx.recv();
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );
        // Wait until the job has actually started, so it's guaranteed still
        // running (not finished) by the time the close request below runs -
        // mirroring `tests/app.rs`'s own
        // `cancel_job_on_the_second_queued_job_removes_exactly_that_one`.
        let start = Instant::now();
        while app.state.ops.running.is_none() {
            let events = app.state.jobs.poll();
            app.state.on_job_events(events);
            if app.state.ops.running.is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for the job to start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: true,
                    ..
                })
            ),
            "a running job should give F17.2's dialog, got {:?}",
            app.state.dialog
        );

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::Enter));
        let out = ctx.run_ui(raw_input, |ui| app.frame(ui));

        assert!(
            app.state.dialog.is_none(),
            "Enter should still have closed the dialog (F17.2's default is No)"
        );
        assert!(
            !app.state.exit_approved,
            "F17.5: Enter in the 'operation in progress' dialog must mean \
             No, not approve the exit"
        );
        let root = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("the root viewport always has an entry in viewport_output");
        assert!(
            !root.commands.contains(&egui::ViewportCommand::Close),
            "no ViewportCommand::Close should be sent when Enter meant No, \
             got {:?}",
            root.commands
        );
        assert!(
            app.state.ops.running.is_some(),
            "the job must still be running - Enter/No must not cancel it"
        );

        // A later close request, this time answered for real with a click on
        // "Yes" - the repeat-open half of `egui::Modal`'s own sizing-pass
        // behaviour (see `ui::dialog_focus_tests`'s module doc comment)
        // means "confirm_exit_dialog" is already visible/interactive on the
        // very frame it reopens, since it was already shown once above.
        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        let yes_rect =
            text_rect(&out, "Yes").expect("the Yes button should be visible on this frame");
        out.textures_delta.clear();

        let out = ctx.run_ui(click_input(yes_rect.center()), |ui| app.frame(ui));

        assert!(
            app.state.dialog.is_none(),
            "clicking Yes should close the dialog"
        );
        assert!(
            app.state.exit_approved,
            "clicking Yes should approve the exit"
        );
        let root = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("the root viewport always has an entry in viewport_output");
        assert!(
            root.commands.contains(&egui::ViewportCommand::Close),
            "clicking Yes should have sent ViewportCommand::Close, got {:?}",
            root.commands
        );

        // Let the blocking job finish so the worker thread isn't left
        // hanging once this test ends.
        let _ = gate_tx.send(());
    }

    /// F17.5's focused-button rule, checked directly against
    /// `egui::Context::memory`'s notion of what is actually focused, rather
    /// than only through Enter's behaviour (which the test above already
    /// covers): with nothing in progress, F17.3's dialog must focus Yes.
    /// "confirm_exit_dialog" is a brand-new modal id the first time it's
    /// ever shown, so - like `dialog_focus_tests`' own first-ever-open
    /// cases - it needs one frame past the one that opens it (an egui
    /// disabled sizing pass) before it is actually visible/focused.
    #[test]
    fn f17_3_dialog_focuses_yes_by_default() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: false,
                    ..
                })
            ),
            "expected F17.3's dialog to have opened, got {:?}",
            app.state.dialog
        );

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let (yes_id, _no_id) = confirm_exit_focus_ids(&ctx, &app.state);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(yes_id),
            "F17.5: F17.3's dialog (nothing in progress) must focus Yes"
        );
    }

    /// The `in_progress` counterpart of the test above: with a job running,
    /// F17.2's dialog must focus No instead.
    #[test]
    fn f17_2_dialog_focuses_no_by_default() {
        let (_dir, mut app) = app_over_one_dir();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        app.state.submit_job(
            job_meta(OpKind::Copy),
            Box::new(move |_ctx| {
                let _ = gate_rx.recv();
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );
        let start = Instant::now();
        while app.state.ops.running.is_none() {
            let events = app.state.jobs.poll();
            app.state.on_job_events(events);
            if app.state.ops.running.is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for the job to start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: true,
                    ..
                })
            ),
            "expected F17.2's dialog to have opened, got {:?}",
            app.state.dialog
        );

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let (_yes_id, no_id) = confirm_exit_focus_ids(&ctx, &app.state);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(no_id),
            "F17.5: F17.2's dialog (an operation in progress) must focus No"
        );

        let _ = gate_tx.send(());
    }

    /// Regression test for the reviewer-found bug in F17.8's "a close
    /// request replaces any open modal dialog" handling: swapping an
    /// already-open, *different* dialog (`Dialog::MkDir` here) for
    /// `Dialog::ConfirmExit` used to leave `ui/mod.rs::CommanderApp::
    /// dialog_was_open` stuck at `true` from the dialog that got replaced,
    /// so the `just_opened` check further down in `frame` stayed `false` for
    /// the brand-new `ConfirmExit` instance - `show_confirm_exit` then never
    /// called `request_focus` on Yes/No at all, leaving egui with *nothing*
    /// focused (only Enter, via `handle_keyboard`'s own `ConfirmExit`
    /// special case, still worked; a Space press or the visible focus rect
    /// would not have). `frame` now special-cases exactly this swap (see its
    /// own comment just above the `on_close_requested` call) so
    /// `dialog_was_open` is forced back to `false` whenever a non-
    /// `ConfirmExit` dialog is replaced by `ConfirmExit` this frame.
    ///
    /// Nothing is in progress here, so the swapped-in dialog is F17.3's,
    /// whose default is Yes.
    #[test]
    fn f17_8_close_request_replacing_mkdir_still_focuses_yes_when_nothing_in_progress() {
        let (_dir, mut app) = app_over_one_dir();
        let ctx = egui::Context::default();

        // Open Dialog::MkDir (F7) and let it become visible - "run enough
        // frames for it to render" is exactly what makes `dialog_was_open`
        // true going into the close request below, which is what the swap
        // needs to actually happen through `frame`'s bookkeeping rather than
        // trivially (a fresh `None` dialog would already have
        // `dialog_was_open == false`).
        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F7));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(app.state.dialog, Some(Dialog::MkDir { .. })),
            "F7 should have opened Dialog::MkDir, got {:?}",
            app.state.dialog
        );

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        // A close request swaps MkDir for ConfirmExit outright (F17.8) -
        // nothing is in progress and `confirm_exit` is on by default, so
        // this is F17.3's dialog.
        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: false,
                    ..
                })
            ),
            "a close request should have replaced MkDir with F17.3's \
             dialog, got {:?}",
            app.state.dialog
        );

        // "confirm_exit_dialog" is a brand-new modal id as of the frame
        // above (MkDir's own cached size doesn't carry over to a
        // differently-id'd modal), so - exactly like any other first-ever
        // open - it needs one more frame past its `just_opened: true` one to
        // leave egui's disabled sizing pass before it is actually
        // visible/focused.
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let (yes_id, _no_id) = confirm_exit_focus_ids(&ctx, &app.state);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(yes_id),
            "regression: swapping MkDir for ConfirmExit via a close request \
             must still end up with Yes focused (F17.5), not nothing \
             focused at all"
        );
    }

    /// The `in_progress` counterpart of the regression test above: a running
    /// job makes the swapped-in dialog F17.2's instead, whose default is No.
    #[test]
    fn f17_8_close_request_replacing_mkdir_still_focuses_no_when_in_progress() {
        let (_dir, mut app) = app_over_one_dir();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        app.state.submit_job(
            job_meta(OpKind::Copy),
            Box::new(move |_ctx| {
                let _ = gate_rx.recv();
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );
        let start = Instant::now();
        while app.state.ops.running.is_none() {
            let events = app.state.jobs.poll();
            app.state.on_job_events(events);
            if app.state.ops.running.is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for the job to start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let ctx = egui::Context::default();

        let mut raw_input = windowed_input();
        raw_input.events.push(key_event(egui::Key::F7));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(app.state.dialog, Some(Dialog::MkDir { .. })),
            "F7 should have opened Dialog::MkDir even with a job running, \
             got {:?}",
            app.state.dialog
        );

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: true,
                    ..
                })
            ),
            "a close request should have replaced MkDir with F17.2's \
             dialog while a job is running, got {:?}",
            app.state.dialog
        );

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let (_yes_id, no_id) = confirm_exit_focus_ids(&ctx, &app.state);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(no_id),
            "regression: swapping MkDir for ConfirmExit via a close request \
             while a job is running must still end up with No focused \
             (F17.5), not nothing focused at all"
        );

        let _ = gate_tx.send(());
    }

    /// Reviewer finding, 4th T109 fix round (MAJOR), repro variant 2 ("no
    /// deferral needed at all"): `Dialog::ConfirmDelete` is open with Yes
    /// focused by default (F32.3) - untouched by any Tab - and a job is
    /// running. A close request and an Enter key press land in the very
    /// same `RawInput` batch: `on_close_requested` swaps `ConfirmDelete` for
    /// `Dialog::ConfirmExit { in_progress: true, .. }` (F17.2's "always ask",
    /// No is the right default per F17.5) *before* `handle_keyboard` ever
    /// runs this same frame - the newly swapped-in dialog has not been drawn
    /// yet, so nothing has re-registered its own buttons into `ctx.data`.
    /// Before this round's fix, `dialogs::focused_button` still read the
    /// stale `DialogButtons` list `ConfirmDelete` stored there (and the
    /// still-focused Yes), so the Enter wrongly resolved as Confirm -
    /// approving the exit outright with a job running, bypassing F17.2/
    /// F17.5 entirely. `discard_stale_dialog_buttons_on_swap` must leave
    /// `focused_button` with nothing to match, falling back to the hard-
    /// coded `Dialog::ConfirmExit { in_progress: true, .. }` default (No):
    /// Enter closes the dialog without approving the exit or deleting
    /// anything.
    #[test]
    fn close_request_and_enter_in_one_batch_replacing_confirm_delete_does_not_approve_exit() {
        let (dir, mut app) = app_over_one_dir();
        let readme = dir.path().join("a.txt");
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        app.state.submit_job(
            job_meta(OpKind::Copy),
            Box::new(move |_ctx| {
                let _ = gate_rx.recv();
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );
        let start = Instant::now();
        while app.state.ops.running.is_none() {
            let events = app.state.jobs.poll();
            app.state.on_job_events(events);
            if app.state.ops.running.is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for the job to start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete a.txt?".to_string(),
            permanent: false,
        });
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(dialogs::DialogButton::Yes),
            "sanity: Yes should be focused when Delete opens"
        );

        let mut combined = close_request_input();
        combined.events.push(key_event(egui::Key::Enter));
        let mut out = ctx.run_ui(combined, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            app.state.dialog.is_none(),
            "Enter should have closed the swapped-in ConfirmExit dialog \
             (F17.2's default is No), got {:?}",
            app.state.dialog
        );
        assert!(
            !app.state.exit_approved,
            "F17.5: Enter must mean No while a job is running, not approve \
             the exit - the dialog that was open before the swap (Yes \
             focused) must never leak its own answer into the new one"
        );
        assert!(
            app.state.ops.running.is_some(),
            "the job must still be running - nothing here may cancel it"
        );
        assert!(readme.exists(), "nothing should have been deleted");

        let _ = gate_tx.send(());
    }

    /// Reviewer finding, 5th T109 fix round (MAJOR 1): `discard_stale_
    /// dialog_buttons_on_swap`'s old `before.is_some() && ...` guard missed
    /// a `None -> Some` transition. `Dialog::ConfirmDelete` opens with Yes
    /// focused by default (untouched by any Tab); a lone Space press, in a
    /// frame with no close request at all, presses that still-focused Yes
    /// directly - resolved inside `ConfirmDelete`'s own draw call, which
    /// runs later in the frame than the close-request handling block (and
    /// so never goes through `discard_stale_dialog_buttons_on_swap` at
    /// all) - closing the dialog via `confirm_dialog` (queuing a delete,
    /// which stays queued behind the already-running job below and so
    /// never actually reaches the `NoTrasher` it would otherwise error
    /// against). `state.dialog` is `None` by the end of that frame, but the
    /// `DialogButtons` entry `ConfirmDelete`'s draw stored in `ctx.data`
    /// this same frame - Yes marked focused - is left untouched; nothing
    /// about closing this way clears it.
    ///
    /// The *next* frame carries a close request and an Enter in the same
    /// batch. `on_close_requested` sees the job below still running and
    /// swaps the (already-`None`) dialog for a brand new `Dialog::
    /// ConfirmExit { in_progress: true, .. }` (F17.2/F17.5's default is
    /// No) - a `None -> Some` transition, so `before.is_some()` was false
    /// and the old guard left the stale, Yes-focused `DialogButtons` entry
    /// in place. `handle_keyboard`'s Enter, resolved the same frame (no
    /// Tab/arrow precedes it in this batch, so nothing defers it), then
    /// read `dialogs::focused_button` against that stale entry and found
    /// `Yes` still "focused" there - wrongly resolving as `Confirm` and
    /// approving the exit outright with a job running, bypassing F17.2/
    /// F17.5 entirely. With the fix (dropping `before.is_some()`), this
    /// frame's fresh `None -> Some` open discards the stale entry too, so
    /// `focused_button` finds nothing to match and falls back to `Dialog::
    /// ConfirmExit { in_progress: true, .. }`'s hard-coded default, No:
    /// Enter must merely close the dialog, never approve the exit.
    #[test]
    fn space_closed_confirm_delete_then_close_request_and_enter_next_frame_does_not_approve_exit() {
        let (dir, mut app) = app_over_one_dir();
        let readme = dir.path().join("a.txt");
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        app.state.submit_job(
            job_meta(OpKind::Copy),
            Box::new(move |_ctx| {
                let _ = gate_rx.recv();
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );
        let start = Instant::now();
        while app.state.ops.running.is_none() {
            let events = app.state.jobs.poll();
            app.state.on_job_events(events);
            if app.state.ops.running.is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for the job to start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let ctx = egui::Context::default();
        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete a.txt?".to_string(),
            permanent: false,
        });
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(dialogs::DialogButton::Yes),
            "sanity: Yes should be focused when Delete opens"
        );

        // A lone Space, no close request this frame: presses the
        // already-focused Yes directly, closing the dialog outright.
        let mut space_input = windowed_input();
        space_input.events.push(key_event(egui::Key::Space));
        let mut out = ctx.run_ui(space_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.dialog.is_none(),
            "Space on the already-focused Yes should have closed the \
             dialog, got {:?}",
            app.state.dialog
        );
        assert!(readme.exists(), "the queued delete must not have run yet");

        // The *next* frame: a close request and an Enter in the same batch.
        // `on_close_requested` opens a brand-new `ConfirmExit` from `None`
        // (not a same-dialog swap) - exactly the transition the old
        // `before.is_some()` guard let through unprotected.
        let mut combined = close_request_input();
        combined.events.push(key_event(egui::Key::Enter));
        let mut out = ctx.run_ui(combined, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            !app.state.exit_approved,
            "F17.5: Enter must mean No while a job is running, not approve \
             the exit - a `DialogButtons` entry left over from the Space- \
             closed Delete dialog must never leak its own answer into a \
             freshly-opened one"
        );
        assert!(
            app.state.ops.running.is_some(),
            "the job must still be running - nothing here may cancel it"
        );

        let _ = gate_tx.send(());
    }

    /// Reviewer finding, 4th T109 fix round (MAJOR), repro variant 1
    /// ("Tab+Enter+Space+close-request in sequence across frames"): unlike
    /// the same-frame variant above, here the deferred-Enter mechanism
    /// (`AppState::pending_dialog_enter`) is itself what must not leak
    /// across the swap. `Dialog::ConfirmDelete` is open; Tab (Yes -> No,
    /// F32.2) and Enter land in one batch, deferring the Enter
    /// (`pending_dialog_enter`'s own doc comment) - the dialog is still
    /// open, unresolved, when a *separate*, later frame delivers a close
    /// request with nothing in progress (`confirm_exit` at its F17.6
    /// default): `on_close_requested` swaps `ConfirmDelete` for `Dialog::
    /// ConfirmExit { in_progress: false, .. }` (F17.3's "always ask", Yes is
    /// the right default). Before this round's fix, `on_close_requested`
    /// never cleared `pending_dialog_enter` at all, so the leftover deferred
    /// Enter would resolve on this very same frame, *before* the swapped-in
    /// dialog has even drawn itself once, let alone been given a real Space,
    /// approving the exit with no new key pressed on `Dialog::ConfirmExit`
    /// at all. `AppState::replace_dialog` must clear it, so the swapped-in
    /// dialog starts clean and only resolves once a real Space is sent to
    /// its own, by-then-focused Yes.
    #[test]
    fn deferred_tab_enter_on_confirm_delete_then_close_request_does_not_auto_approve_exit() {
        let (dir, mut app) = app_over_one_dir();
        let readme = dir.path().join("a.txt");
        let ctx = egui::Context::default();

        app.state.dialog = Some(Dialog::ConfirmDelete {
            sources: vec![readme.clone()],
            message: "Delete a.txt?".to_string(),
            permanent: false,
        });
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(dialogs::DialogButton::Yes),
            "sanity: Yes should be focused when Delete opens"
        );

        // One single frame carries both the Tab and the Enter key presses -
        // Tab moves focus to No within this same pass (a plain, non-
        // wrapping Tab), and the Enter that follows it in the same batch is
        // deferred rather than resolved now.
        let mut combined = windowed_input();
        combined.events.push(key_event(egui::Key::Tab));
        combined.events.push(key_event(egui::Key::Enter));
        let mut out = ctx.run_ui(combined, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(app.state.dialog, Some(Dialog::ConfirmDelete { .. })),
            "the combined Tab+Enter frame must not resolve Enter yet - the \
             dialog must still be open, got {:?}",
            app.state.dialog
        );

        // A *separate*, later frame: a close request alone, with nothing in
        // progress - `on_close_requested` swaps ConfirmDelete for F17.3's
        // dialog outright.
        let mut out = ctx.run_ui(close_request_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            matches!(
                app.state.dialog,
                Some(Dialog::ConfirmExit {
                    in_progress: false,
                    ..
                })
            ),
            "a close request should have replaced ConfirmDelete with \
             F17.3's dialog, got {:?}",
            app.state.dialog
        );
        assert!(
            !app.state.exit_approved,
            "the swapped-in dialog must wait for a real answer, not \
             self-resolve from the leftover deferred Enter"
        );
        assert!(readme.exists(), "nothing should have been deleted");

        // One more frame past the swap, exactly like `f17_8_close_request_
        // replacing_mkdir_still_focuses_yes_when_nothing_in_progress` - a
        // brand-new modal id's own disabled sizing-pass frame.
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        let (yes_id, _no_id) = confirm_exit_focus_ids(&ctx, &app.state);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(yes_id),
            "F17.5: Yes should be focused while nothing is in progress"
        );
        assert!(
            app.state.dialog.is_some(),
            "the dialog must still be waiting for a real answer after this \
             idle frame too"
        );

        // A real Space, on the now correctly-focused Yes, approves the exit
        // for real.
        let mut space_input = windowed_input();
        space_input.events.push(key_event(egui::Key::Space));
        let mut out = ctx.run_ui(space_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.state.dialog.is_none(),
            "a real Space on Yes should have closed the dialog"
        );
        assert!(
            app.state.exit_approved,
            "a real Space on Yes should approve the exit"
        );
    }

    /// T115 (F17), Finding 24: headless tests for `CommanderApp::
    /// handle_close_while_minimized` - the `App::logic` half of F17's close
    /// confirmation, exercised the same way the tests above exercise the
    /// `App::ui`/`frame` half, but through `egui::Context::run_logic` (what
    /// eframe actually calls while the root viewport is minimized,
    /// `EpiIntegration::update_logic_only`) instead of `run_ui`. Nested here
    /// (rather than a sibling module) so it can reuse this module's own
    /// private helpers (`app_over_one_dir`, `windowed_input`, `close_
    /// request_input`, ...) via `use super::*`.
    mod close_while_minimized_tests {
        use super::*;

        /// A `RawInput` reporting a close request (`ViewportEvent::Close`) on a
        /// root viewport whose `ViewportInfo::minimized` is `Some(true)` -
        /// exactly what a real close request (the taskbar's "Close window", or
        /// Alt+F4) delivered to a minimized window looks like.
        fn minimized_close_request_input() -> egui::RawInput {
            let mut input = windowed_input();
            input.viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    events: vec![egui::ViewportEvent::Close],
                    minimized: Some(true),
                    ..Default::default()
                },
            );
            input
        }

        /// MAJOR (T115 review round): a `RawInput` reporting a close request
        /// on a root viewport that is explicitly *not* minimized
        /// (`minimized: Some(false)`) but fully occluded by another window
        /// (`occluded: Some(true)`) - what X11/macOS report for a window
        /// closed from the taskbar/pager/dock while completely covered,
        /// never minimized. `ViewportInfo::visible()` is `Some(false)` here
        /// exactly as it is for `minimized_close_request_input` above, which
        /// is the behaviour `handle_close_while_minimized`'s guard must
        /// match - a guard that only checked `minimized` would wrongly do
        /// nothing for this input at all.
        fn occluded_close_request_input() -> egui::RawInput {
            let mut input = windowed_input();
            input.viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    events: vec![egui::ViewportEvent::Close],
                    minimized: Some(false),
                    occluded: Some(true),
                    ..Default::default()
                },
            );
            input
        }

        /// A `RawInput` reporting the window as minimized but with no close
        /// request - the common case `handle_close_while_minimized` must do
        /// nothing for (every other frame spent minimized).
        fn minimized_idle_input() -> egui::RawInput {
            let mut input = windowed_input();
            input.viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    minimized: Some(true),
                    ..Default::default()
                },
            );
            input
        }

        /// Runs `app.handle_close_while_minimized` through `egui::Context::
        /// run_logic`, the same entry point eframe's `update_logic_only` uses
        /// while the root viewport is minimized, and returns the commands it
        /// sent the root viewport (if any).
        fn run_logic_commands(
            ctx: &egui::Context,
            app: &mut CommanderApp,
            input: egui::RawInput,
        ) -> Vec<egui::ViewportCommand> {
            let logic_output = ctx.run_logic(&input, |ctx| app.handle_close_while_minimized(ctx));
            logic_output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .cloned()
                .unwrap_or_default()
        }

        /// No close request: a minimized idle frame must leave everything
        /// alone - no dialog opens, no viewport command is sent, and (unlike a
        /// close request) nothing about `exit_approved` changes either.
        #[test]
        fn minimized_idle_frame_does_nothing() {
            let (_dir, mut app) = app_over_one_dir();
            let ctx = egui::Context::default();

            let commands = run_logic_commands(&ctx, &mut app, minimized_idle_input());

            assert!(
                commands.is_empty(),
                "an idle minimized frame must send no viewport commands, got {commands:?}"
            );
            assert!(app.state.dialog.is_none());
            assert!(!app.state.exit_approved);
        }

        /// Finding 24's exact repro, nothing running: a close request delivered
        /// while minimized (confirm_exit at its F17.6 default of `true`) must
        /// cancel the automatic close, un-minimize and focus the window, and
        /// open F17.3's dialog - exactly like `close_confirmation_tests::
        /// close_request_with_nothing_in_progress_is_cancelled_then_enter_
        /// approves_and_closes`'s first half, just reached through `App::logic`
        /// instead of `App::ui`.
        #[test]
        fn close_request_while_minimized_with_nothing_in_progress_opens_f17_3_and_restores() {
            let (_dir, mut app) = app_over_one_dir();
            let ctx = egui::Context::default();

            let commands = run_logic_commands(&ctx, &mut app, minimized_close_request_input());

            assert!(
                commands.contains(&egui::ViewportCommand::CancelClose),
                "the close must be cancelled while F17.3 still needs \
             answering, got {commands:?}"
            );
            assert!(
                commands.contains(&egui::ViewportCommand::Minimized(false)),
                "the window must be restored so the dialog is actually \
             visible, got {commands:?}"
            );
            assert!(
                commands.contains(&egui::ViewportCommand::Focus),
                "the restored window should also be focused, got {commands:?}"
            );
            assert!(
                matches!(
                    app.state.dialog,
                    Some(Dialog::ConfirmExit {
                        in_progress: false,
                        dont_ask: false
                    })
                ),
                "no work in progress and confirm_exit at its default should \
             open F17.3's dialog, got {:?}",
                app.state.dialog
            );
            assert!(
                !app.state.exit_approved,
                "the exit must wait for a real answer, not self-approve"
            );
        }

        /// MAJOR (T115 review round): the occlusion counterpart of the test
        /// above - `minimized: Some(false)`, `occluded: Some(true)` - must
        /// behave identically, since `ViewportInfo::visible()` treats the two
        /// the same and eframe itself skips `App::ui` for either. A guard
        /// that only checked `minimized` would wrongly let this close request
        /// fall through with no `CancelClose` and no dialog at all - exactly
        /// Finding 24's bug, just reached via occlusion (X11/macOS) instead
        /// of minimization.
        #[test]
        fn close_request_while_occluded_with_nothing_in_progress_opens_f17_3_and_restores() {
            let (_dir, mut app) = app_over_one_dir();
            let ctx = egui::Context::default();

            let commands = run_logic_commands(&ctx, &mut app, occluded_close_request_input());

            assert!(
                commands.contains(&egui::ViewportCommand::CancelClose),
                "the close must be cancelled while F17.3 still needs \
             answering, got {commands:?}"
            );
            assert!(
                commands.contains(&egui::ViewportCommand::Minimized(false)),
                "the window must be restored so the dialog is actually \
             visible, got {commands:?}"
            );
            assert!(
                commands.contains(&egui::ViewportCommand::Focus),
                "the restored window should also be focused, got {commands:?}"
            );
            assert!(
                matches!(
                    app.state.dialog,
                    Some(Dialog::ConfirmExit {
                        in_progress: false,
                        dont_ask: false
                    })
                ),
                "no work in progress and confirm_exit at its default should \
             open F17.3's dialog even while merely occluded (not minimized), \
             got {:?}",
                app.state.dialog
            );
            assert!(
                !app.state.exit_approved,
                "the exit must wait for a real answer, not self-approve"
            );
        }

        /// Finding 24's exact repro, with a job running: a close request
        /// delivered while minimized must open F17.2's always-ask dialog
        /// (`in_progress: true`) instead of silently letting the app close with
        /// a job in progress, and the job itself must be left running.
        #[test]
        fn close_request_while_minimized_with_a_running_job_opens_f17_2_and_restores() {
            let (_dir, mut app) = app_over_one_dir();
            let (gate_tx, gate_rx) = mpsc::channel::<()>();
            app.state.submit_job(
                JobMeta {
                    kind: OpKind::Copy,
                    sources: vec![PathBuf::from("src")],
                    destination: None,
                },
                Box::new(move |_ctx| {
                    let _ = gate_rx.recv();
                    JobOutcome {
                        cancelled: false,
                        errors: Vec::new(),
                        completed: Vec::new(),
                    }
                }),
            );
            let start = Instant::now();
            while app.state.ops.running.is_none() {
                let events = app.state.jobs.poll();
                app.state.on_job_events(events);
                if app.state.ops.running.is_some() {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "timed out waiting for the job to start"
                );
                std::thread::sleep(Duration::from_millis(5));
            }

            let ctx = egui::Context::default();
            let commands = run_logic_commands(&ctx, &mut app, minimized_close_request_input());

            assert!(
                commands.contains(&egui::ViewportCommand::CancelClose),
                "the close must be cancelled while F17.2 still needs \
             answering, got {commands:?}"
            );
            assert!(
                commands.contains(&egui::ViewportCommand::Minimized(false)),
                "the window must be restored so the dialog is actually \
             visible, got {commands:?}"
            );
            assert!(
                matches!(
                    app.state.dialog,
                    Some(Dialog::ConfirmExit {
                        in_progress: true,
                        ..
                    })
                ),
                "a running job should give F17.2's dialog even while \
             minimized, got {:?}",
                app.state.dialog
            );
            assert!(
                app.state.ops.running.is_some(),
                "the running job must be left untouched - this must never \
             cancel it"
            );
            assert!(
                !app.state.exit_approved,
                "the exit must wait for a real answer, not self-approve"
            );

            let _ = gate_tx.send(());
        }

        /// Already approved (an earlier frame's real Yes click/Enter):
        /// `on_close_requested`'s first check still applies while minimized -
        /// the close must be let through with no `CancelClose` and no dialog,
        /// exactly as it would via `App::ui`.
        #[test]
        fn close_request_while_minimized_already_approved_closes_with_no_dialog() {
            let (_dir, mut app) = app_over_one_dir();
            app.state.exit_approved = true;
            let ctx = egui::Context::default();

            let commands = run_logic_commands(&ctx, &mut app, minimized_close_request_input());

            assert!(
                !commands.contains(&egui::ViewportCommand::CancelClose),
                "an already-approved exit must be let through, got {commands:?}"
            );
            assert!(
                !commands.contains(&egui::ViewportCommand::Minimized(false)),
                "no need to restore the window for a close that is just \
             going to proceed, got {commands:?}"
            );
            assert!(app.state.dialog.is_none());
        }

        /// MINOR (T115 review round), F17.4 while minimized: with `confirm_
        /// exit` off and nothing running, a close request delivered while
        /// minimized must approve the exit at once and let it through - no
        /// `CancelClose`, no restoring the window (there is nothing to show
        /// it), and no dialog, exactly like the live, not-minimized F17.4
        /// path (`close_confirmation_tests::...`, covered in `tests/app.rs`'s
        /// `f17_4_close_path_disconnects_owned_mounts_through_the_real_ui_
        /// wiring`), just reached through `App::logic` instead of `App::ui`.
        #[test]
        fn close_request_while_minimized_with_confirm_exit_off_closes_with_no_dialog() {
            let (_dir, mut app) = app_over_one_dir();
            app.state.settings.general.confirm_exit = false;
            let ctx = egui::Context::default();

            let commands = run_logic_commands(&ctx, &mut app, minimized_close_request_input());

            assert!(
                commands.is_empty(),
                "F17.4's fast path needs no viewport command at all - the \
             close is simply let through, got {commands:?}"
            );
            assert!(
                app.state.exit_approved,
                "confirm_exit off and nothing in progress must self-approve \
             the exit (F17.4)"
            );
            assert!(
                app.state.dialog.is_none(),
                "F17.4 never opens a dialog, got {:?}",
                app.state.dialog
            );
        }

        /// Not minimized and not occluded (`ViewportInfo::visible()` reads
        /// `true`, or `None` on a platform that reports neither):
        /// `handle_close_while_minimized` must do nothing at all for this
        /// input, even for a live close request - that case is `frame`'s
        /// (`App::ui`'s) job. This does *not* mean the two can never both run
        /// for the same close request in the same pass (they can, if a
        /// visible child viewport keeps the pass alive while the root is
        /// not visible - see `handle_close_while_minimized`'s own doc
        /// comment, and `tests/app.rs`'s `handle_close_while_minimized_and_
        /// frame_in_the_same_pass_*` tests for that scenario) - only that
        /// this specific, ordinary input (root fully visible) gives this
        /// function nothing to do.
        #[test]
        fn close_request_while_not_minimized_is_left_to_frame() {
            let (_dir, mut app) = app_over_one_dir();
            let ctx = egui::Context::default();

            let commands = run_logic_commands(&ctx, &mut app, close_request_input());

            assert!(
                commands.is_empty(),
                "a close request on a window that isn't minimized must be \
             left for `frame` to handle, got {commands:?}"
            );
            assert!(
                app.state.dialog.is_none(),
                "handle_close_while_minimized must not itself open a dialog \
             while the window is not minimized"
            );
        }

        /// MINOR (T115 review round): every test above drives `CommanderApp::
        /// handle_close_while_minimized` directly - none of them would catch
        /// `eframe::App::logic`'s body being unwired from it entirely (e.g.
        /// reverted to the default, no-op `App::logic`). This instead goes
        /// through the real trait method, `<CommanderApp as eframe::App>::
        /// logic`, via `egui::Context::run_logic` - the same entry point
        /// `EpiIntegration::update_logic_only` calls in a real build - using
        /// `eframe::Frame::_new_kittest()` (a `#[doc(hidden)]` but public
        /// constructor eframe itself ships for exactly this: driving an
        /// `App` in tests with no real window) in place of the `&mut
        /// eframe::Frame` eframe would otherwise own.
        #[test]
        fn eframe_app_logic_is_actually_wired_to_handle_close_while_minimized() {
            let (_dir, mut app) = app_over_one_dir();
            let ctx = egui::Context::default();
            let mut frame = eframe::Frame::_new_kittest();

            let logic_output = ctx.run_logic(&minimized_close_request_input(), |ctx| {
                <CommanderApp as eframe::App>::logic(&mut app, ctx, &mut frame);
            });

            let commands = logic_output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .cloned()
                .unwrap_or_default();
            assert!(
                commands.contains(&egui::ViewportCommand::CancelClose),
                "eframe::App::logic must still reach handle_close_while_\
             minimized through the real trait method, got {commands:?}"
            );
            assert!(
                matches!(app.state.dialog, Some(Dialog::ConfirmExit { .. })),
                "got {:?}",
                app.state.dialog
            );
        }
    }
}

/// T44/F1.9, F12.1 (UX review finding 1): the path headers and the `cd`
/// prompt elide from the *front* (keeping the trailing path component, and
/// the prompt's closing `>`, visible) instead of cutting the string's tail -
/// driven through the real `CommanderApp::frame`, about 900x600, per the
/// task's own "headless (embedded) main-window frame" test description.
#[cfg(test)]
mod front_elision_tests {
    use super::*;
    use crate::app::AppState;
    use crate::format::ELLIPSIS;
    use crate::panel::PanelState;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Every string painted by a `Shape::Text` shape, walking into
    /// `Shape::Vec` nesting (mirroring `drive_buttons_tab_tests::text_rect`'s
    /// own walk).
    fn collect_texts(out: &egui::FullOutput) -> Vec<String> {
        fn walk(shape: &egui::Shape, acc: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text_shape) => acc.push(text_shape.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, acc)),
                _ => {}
            }
        }
        let mut acc = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut acc);
        }
        acc
    }

    /// The x position of the thin divider `frame` paints between the two
    /// panels (`ui.painter().vline(mid_x, ..)`, right where `egui::
    /// CentralPanel`'s columns meet) - the *real* boundary between the left
    /// and right panel, read back from the frame's own output rather than
    /// assumed to be some hardcoded fraction of the window width (the code
    /// reviewer's finding: a header regressed to measure against the whole
    /// panel width instead of "the width left after the drive combo" would
    /// overflow by about one combo-width but still have passed the old,
    /// looser "before the right panel starts, with 1px slack" check).
    /// `Shape::vline` always paints a `Shape::LineSegment` whose two points
    /// share the same `x` (walking into `Shape::Vec` nesting, same as
    /// `text_rect` below).
    fn divider_x(out: &egui::FullOutput) -> f32 {
        fn walk(shape: &egui::Shape) -> Option<f32> {
            match shape {
                egui::Shape::LineSegment { points, .. }
                    if (points[0].x - points[1].x).abs() < 0.01 =>
                {
                    Some(points[0].x)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(walk),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape))
            .expect("the panel divider vline should have been painted")
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting), mirroring
    /// `drive_buttons_tab_tests::text_rect`.
    fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Deeply nested sibling folders under one tempdir - long enough that
    /// the left (`src`) and right (`dst`) panels' headers must actually
    /// elide (far wider than a 900px window's half can show unelided), but
    /// still kept under T44's own 240-character budget - the UX review's
    /// reproduction of finding 1 (two sibling folders under `AppData\Local\
    /// Temp`).
    fn app_with_long_sibling_paths() -> (tempfile::TempDir, CommanderApp) {
        let root = tempfile::tempdir().unwrap();
        let mut nested = root.path().to_path_buf();
        for i in 0..5 {
            nested = nested.join(format!("nested-dir-name-{i:02}"));
        }
        std::fs::create_dir_all(&nested).unwrap();
        let src = nested.join("src");
        let dst = nested.join("dst");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&dst).unwrap();
        assert!(
            src.to_string_lossy().chars().count() < 240,
            "sanity: test path must stay under T44's own 240-character budget, \
             got {} characters",
            src.to_string_lossy().chars().count()
        );
        let left = PanelState::open(src).unwrap();
        let right = PanelState::open(dst).unwrap();
        (root, CommanderApp::new(AppState::new(left, right)))
    }

    #[test]
    fn panel_headers_elide_from_the_front_and_differ_for_sibling_folders() {
        let (_root, mut app) = app_with_long_sibling_paths();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        let left_header = texts
            .iter()
            .find(|t| t.ends_with("src") && t.starts_with(ELLIPSIS))
            .unwrap_or_else(|| panic!("no elided left header (ending in src) among {texts:?}"));
        let right_header = texts
            .iter()
            .find(|t| t.ends_with("dst") && t.starts_with(ELLIPSIS))
            .unwrap_or_else(|| panic!("no elided right header (ending in dst) among {texts:?}"));
        assert_ne!(
            left_header, right_header,
            "two panels in sibling folders must never show the same header \
             (the finding's reproduction)"
        );

        let left_rect = text_rect(&out, left_header).expect("left header painted");
        let right_rect = text_rect(&out, right_header).expect("right header painted");
        assert!(
            left_rect.right() <= right_rect.left() + 1.0,
            "the left panel's header {left_rect:?} must not overlap the \
             right panel's {right_rect:?}"
        );

        // The real boundary check (not just "before the right panel
        // starts", which has an entire column gutter's worth of slack): the
        // left header must stay within the left panel's actual width, i.e.
        // not cross the real divider `frame` painted between the two
        // panels - this is what would catch a header regressed to measure
        // against the whole panel width instead of "the width left after
        // the drive combo" (5.5), which would overflow past the divider by
        // about one combo-width while still fitting comfortably before
        // `right_rect.left()`.
        let divider_x = divider_x(&out);
        assert!(
            left_rect.right() <= divider_x + 2.0,
            "the left panel's header {left_rect:?} crosses the real panel \
             divider at x={divider_x} - it must be measured against the \
             left panel's own width, not the whole window"
        );
        assert!(
            right_rect.left() >= divider_x - 2.0,
            "the right panel's header {right_rect:?} starts before the real \
             panel divider at x={divider_x}"
        );
        assert!(
            left_rect.left() >= -1.0 && right_rect.right() <= 901.0,
            "both headers must lie within the 900px window: \
             left {left_rect:?}, right {right_rect:?}"
        );
    }

    #[test]
    fn command_line_prompt_elides_and_follows_the_active_panel_after_tab() {
        let (_root, mut app) = app_with_long_sibling_paths();
        // F29.1/T99: keeps the command-line row (and so its prompt, which
        // this test reads) shown - a non-empty text does not change
        // anything else this test checks.
        app.state.command_line = "x".to_string();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();
        assert!(
            texts
                .iter()
                .any(|t| t.ends_with("src>") && t.starts_with(ELLIPSIS)),
            "expected an elided prompt ending in src> among {texts:?}"
        );

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert_eq!(
            app.state.active,
            Side::Right,
            "sanity: Tab should have switched the active panel"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.ends_with("dst>") && t.starts_with(ELLIPSIS)),
            "expected the prompt to follow the active panel to dst> among \
             {texts:?}"
        );
    }

    /// Short, hard-coded paths (not a real tempdir's, whose length can vary
    /// by machine/username) that comfortably fit a 900px window unelided -
    /// `PanelState::open`'s own tempdir is only used to produce a valid
    /// `PanelState` to open, then `path` is overwritten the same way
    /// `panel_view.rs`'s own `path_header_of_a_short_path_stays_within_its_
    /// panel_ui` test does, since nothing here re-reads the directory from
    /// disk after `open`.
    fn app_with_short_paths() -> CommanderApp {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let mut left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let mut right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        left.path = PathBuf::from(r"C:\src");
        right.path = PathBuf::from(r"C:\dst");
        CommanderApp::new(AppState::new(left, right))
    }

    #[test]
    fn short_paths_show_the_full_header_with_no_ellipsis() {
        let mut app = app_with_short_paths();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(
            texts.iter().any(|t| t == r"C:\src"),
            "expected the left panel's full, unelided path among {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == r"C:\dst"),
            "expected the right panel's full, unelided path among {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains(ELLIPSIS)),
            "no painted text should contain the ellipsis when both paths \
             fit: {texts:?}"
        );
    }
}

/// T70 (F23, "Screens for shares"): the path header, the `cd` prompt, the
/// drive combo/buttons and the F23.3 status line all show a panel inside an
/// open share as its UNC path (F23.6) - driven through the real
/// `CommanderApp::frame`, the same "headless (embedded) main-window frame"
/// shape `front_elision_tests` above already uses - plus the F23.9 pending/
/// timeout behaviour, driven with a fake, gateable `NetBackend` (5.9 "Test
/// seam", the same pattern `tests/app.rs`'s own `FakeNet` uses), and the
/// Credentials dialog's Tab order and empty-user-name Enter rule.
#[cfg(test)]
mod f23_screens_tests {
    use super::*;
    use crate::app::{AppState, Dialog, Side};
    use crate::net::{
        share_entries, Credentials, Mount, NetBackend, NetError, ShareName, UncTarget,
    };
    use crate::panel::PanelState;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn collect_texts(out: &egui::FullOutput) -> Vec<String> {
        fn walk(shape: &egui::Shape, acc: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text_shape) => acc.push(text_shape.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, acc)),
                _ => {}
            }
        }
        let mut acc = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut acc);
        }
        acc
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn srv_share() -> ShareName {
        ShareName {
            server: "srv".to_string(),
            share: "share".to_string(),
        }
    }

    fn bob_pw() -> Credentials {
        Credentials {
            user: "bob".to_string(),
            password: "pw".to_string(),
        }
    }

    /// The fake backend (5.9 "Test seam"): `\\srv\share` maps to `root`
    /// unconditionally when `needs_creds` is `false`, or only for `bob`/`pw`
    /// otherwise (any other attempt, including the first, with no
    /// credentials, is refused). `gate`, when given, blocks every `connect`
    /// until the test drops the sender - the same "hold a pending read open
    /// on purpose" technique `tests/app.rs`'s own `FakeNet` uses to drive
    /// F23.3/F23.9's pending/timeout behaviour.
    struct FakeNet {
        root: PathBuf,
        needs_creds: bool,
        gate: Option<Mutex<Receiver<()>>>,
    }

    impl NetBackend for FakeNet {
        fn connect(
            &self,
            share: &ShareName,
            creds: Option<&Credentials>,
        ) -> Result<Mount, NetError> {
            if let Some(gate) = &self.gate {
                let _ = gate.lock().expect("gate").recv();
            }
            if *share != srv_share() {
                return Err(NetError::NoShare);
            }
            if self.needs_creds && creds != Some(&bob_pw()) {
                return Err(NetError::AccessDenied(String::new()));
            }
            Ok(Mount {
                share: share.clone(),
                local_root: self.root.clone(),
                owned: false,
            })
        }

        fn disconnect(&self, _mount: &Mount) {}
    }

    /// A left/right panel pair on plain local tempdirs, plus the share
    /// tempdir (`docs\` inside it) the fake backend maps `\\srv\share` to -
    /// not yet mounted or navigated to (callers do that themselves, directly
    /// via `mounts.add`/panel field overrides for the synchronous tests
    /// below, or through the real `open_typed_path`/`poll_net` flow for the
    /// asynchronous ones).
    fn app_rig() -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
        let share_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(share_dir.path().join("docs")).unwrap();
        let local_dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(local_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(local_dir.path().to_path_buf()).unwrap();
        (
            share_dir,
            local_dir,
            CommanderApp::new(AppState::new(left, right)),
        )
    }

    /// Puts the left panel inside the (already-mounted, per `app_rig`'s
    /// fake share) `\\srv\share\docs` folder directly - `mounts.add`/
    /// `path`/`floor` are all `pub` exactly so a test can do this without
    /// going through a real background `Open`/`List` job (5.9 "Display":
    /// `Mounts::display_path` only ever reads `mounts`/`path`, so this is a
    /// faithful, synchronous stand-in for what `poll_net` would have left
    /// behind).
    fn mount_left_panel_in_the_share(app: &mut CommanderApp, share_dir: &std::path::Path) {
        app.state.mounts.add(Mount {
            share: srv_share(),
            local_root: share_dir.to_path_buf(),
            owned: false,
        });
        app.state.left.path = share_dir.join("docs");
        app.state.left.floor = Some(share_dir.to_path_buf());
    }

    /// Puts the left panel into a `\\srv` share list directly (F23.14, T81):
    /// `path`/`floor` both equal `\\srv` (`share_list_server`'s own rule, 5.11
    /// "Share-list panels"), and `entries` are `share_entries`' own rows for
    /// `Music`/`private`/`share` - no real navigation/`list_shares` call, the
    /// same synchronous stand-in `mount_left_panel_in_the_share` above is for
    /// an open share.
    fn mount_left_panel_as_a_share_list(app: &mut CommanderApp) {
        app.state.left.path = PathBuf::from(r"\\srv");
        app.state.left.floor = Some(PathBuf::from(r"\\srv"));
        app.state.left.entries =
            share_entries(["Music", "private", "share"].map(String::from).as_ref());
        app.state.left.cursor = 0;
    }

    #[test]
    fn header_and_prompt_show_the_unc_path_for_a_panel_in_a_share() {
        let (share_dir, _local_dir, mut app) = app_rig();
        mount_left_panel_in_the_share(&mut app, share_dir.path());
        // F29.1/T99: keeps the command-line row (and so its prompt, which
        // this test reads) shown - a non-empty text does not change
        // anything else this test checks.
        app.state.command_line = "x".to_string();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(
            texts.iter().any(|t| t == r"\\srv\share\docs"),
            "expected the UNC header text among {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == r"\\srv\share\docs>"),
            "expected the UNC cd prompt among {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t.contains(&share_dir.path().display().to_string())),
            "the share's real, local tempdir path must never be shown, got {texts:?}"
        );
    }

    #[test]
    fn combo_label_is_double_backslash_for_a_panel_in_a_share() {
        let (share_dir, _local_dir, mut app) = app_rig();
        mount_left_panel_in_the_share(&mut app, share_dir.path());
        app.state.settings.panels.drive_selector = crate::settings::DriveSelector::Combo;

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(
            texts.iter().any(|t| t == r"\\"),
            "expected the combo's own closed-box text to be exactly \\\\, got {texts:?}"
        );
    }

    /// Every painted colour of a `Shape::Text` whose full text equals
    /// `text`, across every panel's own button for that drive letter (there
    /// is one per panel in `buttons_mode_has_no_drive_button_selected_for_a_panel_in_a_share`
    /// below, `C:` for both the share panel and the local one).
    ///
    /// Deliberately **not** `galley.job.sections[..].format.color` (unlike
    /// `ui/dialogs.rs`'s own `theme_wiring_tests::painted_text_color`, which
    /// is fine for an ordinary `Label`): a `selectable_label` (what
    /// `drive_buttons_row` builds each button from) lays its text out with
    /// `Color32::PLACEHOLDER` sections and only gets its real colour at
    /// *paint* time, via `TextShape::override_text_color` (if set) or else
    /// `fallback_color` - exactly as `panel_view.rs`'s own
    /// `buttons_mode_paints_the_selected_buttons_label_in_on_accent` test
    /// already documents and relies on. Reading `format.color` here would
    /// always see the placeholder sentinel (`#40_FE_00_80`) and never
    /// `on_accent`, regardless of whether the button is actually drawn
    /// selected - silently passing even with `in_share` wired to always be
    /// `false`.
    fn painted_text_colors(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Vec<egui::Color32> {
        fn walk(shape: &egui::Shape, text: &str, acc: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    acc.push(
                        text_shape
                            .override_text_color
                            .unwrap_or(text_shape.fallback_color),
                    );
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, acc)),
                _ => {}
            }
        }
        let mut acc = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, text, &mut acc);
        }
        acc
    }

    #[test]
    fn buttons_mode_has_no_drive_button_selected_for_a_panel_in_a_share() {
        let (share_dir, _local_dir, mut app) = app_rig();
        mount_left_panel_in_the_share(&mut app, share_dir.path());
        app.state.settings.panels.drive_selector = crate::settings::DriveSelector::Buttons;
        app.state.drives = vec![PathBuf::from(r"C:\")];
        let palette = palette::Palette::from(&app.state.current_theme());

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        // F23.6/F23.11: no local drive letter should be drawn selected
        // (its label painted in `on_accent`, T47/F18.2) while the panel is
        // in a share, even though the panel's own real (local, fake-backend)
        // path happens to sit on a real local drive underneath. The right
        // panel is a genuinely local one on the same drive, so its own `C:`
        // button legitimately *is* selected (on_accent) - only the share
        // panel's own button must not be.
        let texts = collect_texts(&out);
        assert!(
            texts.iter().any(|t| t == "C:"),
            "expected the C: drive button to still be drawn, got {texts:?}"
        );
        let colors = painted_text_colors(&out.shapes, "C:");
        assert_eq!(
            colors.len(),
            2,
            "expected one C: button per panel (share, local), got {colors:?}"
        );
        assert!(
            colors.contains(&palette.on_accent),
            "the local (non-share) panel's own C: button should still be \
             drawn selected, got {colors:?}"
        );
        assert!(
            colors.iter().any(|c| *c != palette.on_accent),
            "no drive button should be drawn selected for the panel that is \
             in a share, got {colors:?}"
        );
    }

    /// F23.14 (T81): in a share list the header reads `\\srv` (as typed, no
    /// trailing `\`) and, in combo mode, the drive combo's own closed-box
    /// text is `\\` - the exact same `in_share` rendering F23.6 already gives
    /// an open share's own root, reached here through a share-list-shaped
    /// panel (`path`/`floor` both `\\srv`) instead.
    #[test]
    fn header_and_combo_show_the_server_path_for_a_share_list() {
        let (_share_dir, _local_dir, mut app) = app_rig();
        mount_left_panel_as_a_share_list(&mut app);
        app.state.settings.panels.drive_selector = crate::settings::DriveSelector::Combo;

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(
            texts.iter().any(|t| t == r"\\srv"),
            "expected the share list's own header text among {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == r"\\"),
            "expected the combo's own closed-box text to be exactly \\\\, got {texts:?}"
        );
    }

    /// F23.14 (T81): the same "no drive button is drawn selected" invariant
    /// `buttons_mode_has_no_drive_button_selected_for_a_panel_in_a_share`
    /// above checks for an open share, now for a share list.
    #[test]
    fn buttons_mode_has_no_drive_button_selected_for_a_share_list() {
        let (_share_dir, _local_dir, mut app) = app_rig();
        mount_left_panel_as_a_share_list(&mut app);
        app.state.settings.panels.drive_selector = crate::settings::DriveSelector::Buttons;
        app.state.drives = vec![PathBuf::from(r"C:\")];
        let palette = palette::Palette::from(&app.state.current_theme());

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let texts = collect_texts(&out);
        assert!(
            texts.iter().any(|t| t == "C:"),
            "expected the C: drive button to still be drawn, got {texts:?}"
        );
        let colors = painted_text_colors(&out.shapes, "C:");
        assert_eq!(
            colors.len(),
            2,
            "expected one C: button per panel (share list, local), got {colors:?}"
        );
        assert!(
            colors.contains(&palette.on_accent),
            "the local (non-share-list) panel's own C: button should still \
             be drawn selected, got {colors:?}"
        );
        assert!(
            colors.iter().any(|c| *c != palette.on_accent),
            "no drive button should be drawn selected for the panel showing \
             a share list, got {colors:?}"
        );
    }

    /// F23.14 (T81): the share list's rows read `[Music]`, `[private]` and
    /// `[share]` (sorted, `share_entries`' own rule), each with `<DIR>` in
    /// the Size column - shown exactly like directories (F1.4/F1.5), with no
    /// `[..]` row.
    #[test]
    fn share_list_rows_show_bracketed_names_with_dir() {
        let (_share_dir, _local_dir, mut app) = app_rig();
        mount_left_panel_as_a_share_list(&mut app);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        for name in ["[Music]", "[private]", "[share]"] {
            assert!(
                texts.iter().any(|t| t == name),
                "expected {name:?} among the painted rows, got {texts:?}"
            );
        }
        let parent_row_count = texts.iter().filter(|t| t.as_str() == "[..]").count();
        assert_eq!(
            parent_row_count, 1,
            "the share list itself has no `[..]` row, so the only painted \
             `[..]` must be the right (local) panel's own parent row, got \
             {parent_row_count} among {texts:?}"
        );
        // `row_size_text` (`src/ui/panel_view.rs`) gives `<DIR>` for both
        // `EntryKind::Dir` and `EntryKind::Parent`, so the expected count is
        // the 3 share rows plus the right panel's one `[..]` row, not just
        // the share rows alone.
        let dir_count = texts.iter().filter(|t| t.as_str() == "<DIR>").count();
        assert_eq!(
            dir_count, 4,
            "expected 4 `<DIR>` cells (the 3 share rows plus the right \
             panel's `[..]` row), got {dir_count} among {texts:?}"
        );
    }

    /// F23.3/F23.9: while the fake backend's `connect` is blocked on the
    /// gate, the left panel's status line shows `Connecting to
    /// \\srv\share...` instead of F1.14's usual text, and the panel stays on
    /// its old (local) listing.
    #[test]
    fn status_line_shows_connecting_while_the_open_is_blocked() {
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (_share_dir, _local_dir, mut app) = app_rig();
        app.state.net_backend = Arc::new(FakeNet {
            root: PathBuf::new(),
            needs_creds: false,
            gate: Some(Mutex::new(gate_rx)),
        });

        app.state
            .open_typed_path(Side::Left, r"\\srv\share\docs")
            .expect("starting a background Open should not itself fail");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(
            texts.iter().any(|t| t == r"Connecting to \\srv\share..."),
            "expected the F23.3 connecting status among {texts:?}"
        );

        let _ = gate_tx.send(());
    }

    /// F23.9's timeout (20s in production, shortened here via the public
    /// `net_timeout` test seam): with no result and no input events at all,
    /// a later frame's `poll_net` (called every frame by `CommanderApp::
    /// frame` itself, after `on_job_events`) turns the still-blocked open
    /// into the F23.8 timeout error - driven by nothing but repeated real
    /// `app.frame` passes with no key/pointer events at all (unlike every
    /// other `CommanderApp::frame` test in this file, which only ever
    /// builds one or two frames to inspect, this one must actually run
    /// enough of them for `net_timeout`, shortened here via the public test
    /// seam, to elapse), each of which calls `poll_net` and
    /// `ctx.request_repaint_after(net_repaint_after)` exactly as the real
    /// app does. `tests/app.rs`'s own `wait_for_net_condition`'s "poll with
    /// a deadline, never sleep a fixed time" pattern is reused for the loop
    /// itself, since a headless test has no real OS event loop to let
    /// `request_repaint_after`'s wakeup actually interrupt.
    #[test]
    fn a_timeout_fires_with_no_input_events_through_the_repaint_after() {
        let (_gate_tx, gate_rx) = mpsc::channel::<()>();
        let (_share_dir, _local_dir, mut app) = app_rig();
        app.state.net_timeout = Duration::from_millis(20);
        app.state.net_backend = Arc::new(FakeNet {
            root: PathBuf::new(),
            needs_creds: false,
            gate: Some(Mutex::new(gate_rx)),
        });

        app.state
            .open_typed_path(Side::Left, r"\\srv\share\docs")
            .expect("starting a background Open should not itself fail");

        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut first_frame_repaint_delay = None;
        loop {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            // Captured on the very first pass only: this is what actually
            // proves `request_repaint_after(net_repaint_after)` is the thing
            // waking this loop up with no input events at all - without it,
            // this test would still pass (just by polling fast enough on its
            // own `std::thread::sleep`) even if that call were deleted
            // outright.
            first_frame_repaint_delay
                .get_or_insert(out.viewport_output[&egui::ViewportId::ROOT].repaint_delay);
            out.textures_delta.clear();
            if matches!(app.state.dialog, Some(Dialog::Error { .. })) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the timeout error never appeared"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        assert!(
            first_frame_repaint_delay.is_some_and(|delay| delay <= app.state.net_timeout),
            "expected the very first frame to have scheduled a repaint no \
             later than net_timeout ({:?}) via request_repaint_after, got \
             {:?}",
            app.state.net_timeout,
            first_frame_repaint_delay
        );

        let Some(Dialog::Error { message }) = &app.state.dialog else {
            unreachable!("checked by the loop above");
        };
        assert_eq!(
            message, "The server \"srv\" did not respond within 20 seconds.",
            "unexpected timeout message: {message} (F23.8's wording always \
             quotes the real `NET_TIMEOUT` constant, not the shortened \
             `net_timeout` this test uses to make the trigger itself fast)"
        );
    }

    /// F23.5: Tab moves from `User name:` to `Password:` while the
    /// Credentials dialog is open - the generic "no dialog is open" keyboard
    /// interception in `handle_keyboard` only ever consumes Enter/Esc for an
    /// open dialog, so Tab reaches egui's own default focus-traversal
    /// unobstructed.
    #[test]
    fn tab_moves_from_user_name_to_password_in_the_credentials_dialog() {
        let (_share_dir, _local_dir, mut app) = app_rig();
        app.state.dialog = Some(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Path(crate::net::parse_unc(r"\\srv\share").unwrap()),
            user: String::new(),
            password: String::new(),
            error: None,
        });

        let ctx = egui::Context::default();
        let mut warm_up = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        warm_up.textures_delta.clear();

        let user_field_id = egui::Id::new("credentials_dialog").with("user");
        let password_field_id = egui::Id::new("credentials_dialog").with("password");
        assert!(
            ctx.memory(|m| m.has_focus(user_field_id)),
            "User name should be focused once the dialog is visible (empty user)"
        );

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            ctx.memory(|m| m.has_focus(password_field_id)),
            "Tab should move focus from User name: to Password:"
        );
    }

    /// F23.5: "OK is disabled while the user name is blank" - Enter with an
    /// empty user name must leave the Credentials dialog open rather than
    /// confirming it (`AppState::confirm_dialog`'s own `credentials_ok_enabled`
    /// guard, exercised here through the real keyboard path, not called
    /// directly).
    #[test]
    fn enter_with_an_empty_user_name_keeps_the_credentials_dialog_open() {
        let (_share_dir, _local_dir, mut app) = app_rig();
        app.state.dialog = Some(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Path(crate::net::parse_unc(r"\\srv\share").unwrap()),
            user: String::new(),
            password: String::new(),
            error: None,
        });

        let ctx = egui::Context::default();
        let mut warm_up = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        warm_up.textures_delta.clear();

        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            matches!(app.state.dialog, Some(Dialog::Credentials { .. })),
            "the dialog should stay open, got {:?}",
            app.state.dialog
        );
    }

    /// F23.5's whole dialog flow, driven through the real app rather than
    /// `ui/dialogs.rs`'s own direct `show_credentials` calls: the message,
    /// both labels and the typed password's bullets (not plaintext) appear
    /// once the share's first attempt (no credentials at all) is refused; a
    /// wrong retry shows the F23.5 "not accepted" error line and reopens the
    /// same dialog; and the correct `bob`/`pw` (`bob_pw`) finally closes it
    /// and opens the share. Each background attempt is driven to completion
    /// with the same deadline-polling loop `a_timeout_fires_with_no_input_
    /// events_through_the_repaint_after` above uses, since `FakeNet` here has
    /// no gate at all (every `connect` returns immediately on its own
    /// worker thread).
    #[test]
    fn credentials_dialog_shows_text_bullets_and_error_then_opens_the_share() {
        let (share_dir, _local_dir, mut app) = app_rig();
        app.state.net_backend = Arc::new(FakeNet {
            root: share_dir.path().to_path_buf(),
            needs_creds: true,
            gate: None,
        });

        app.state
            .open_typed_path(Side::Left, r"\\srv\share\docs")
            .expect("starting a background Open should not itself fail");

        let ctx = egui::Context::default();

        // First attempt (no credentials at all): wait for the Credentials
        // dialog to open.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
            if matches!(app.state.dialog, Some(Dialog::Credentials { .. })) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the credentials dialog never opened"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        // One more settled frame to inspect exactly what is painted.
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(
            texts.iter().any(|t| {
                t == r#"The share "\\srv\share" refused access. Enter a user name and password for the server "srv"."#
            }),
            "expected the F23.5 message among {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "User name:"),
            "expected the User name: label among {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Password:"),
            "expected the Password: label among {texts:?}"
        );
        assert!(
            !matches!(
                &app.state.dialog,
                Some(Dialog::Credentials { error: Some(_), .. })
            ),
            "the very first attempt tried no credentials at all, so there \
             should be no error line yet, got {:?}",
            app.state.dialog
        );

        // Type a user name and a wrong password.
        {
            let Some(Dialog::Credentials { user, password, .. }) = &mut app.state.dialog else {
                panic!("expected the credentials dialog to still be open");
            };
            *user = "bob".to_string();
            *password = "wrong".to_string();
        }

        // The typed password must be painted as bullets, never plaintext.
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();
        assert!(
            texts.iter().any(|t| t == "•••••"),
            "expected the typed password to be painted as 5 bullets, \
             got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "wrong"),
            "the typed password must never be painted in plaintext, \
             got {texts:?}"
        );

        // Submit the wrong credentials (Enter = OK) and wait for the
        // refusal to come back as the F23.5 error line.
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
            if matches!(
                &app.state.dialog,
                Some(Dialog::Credentials { error: Some(_), .. })
            ) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the refusal error never came back, got {:?}",
                app.state.dialog
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        let texts = collect_texts(&out);
        out.textures_delta.clear();
        assert!(
            texts
                .iter()
                .any(|t| t == "The user name or password was not accepted"),
            "expected the F23.5 refusal line among {texts:?}"
        );
        assert!(
            matches!(&app.state.dialog, Some(Dialog::Credentials { password, .. }) if password.is_empty()),
            "the retried dialog should have an empty password, got {:?}",
            app.state.dialog
        );

        // Now type the accepted credentials and submit again.
        {
            let Some(Dialog::Credentials { user, password, .. }) = &mut app.state.dialog else {
                panic!("expected the credentials dialog to still be open after the refusal");
            };
            *user = bob_pw().user;
            *password = bob_pw().password;
        }
        let mut raw_input = windowed_input();
        raw_input
            .events
            .push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
            if app.state.dialog.is_none() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the dialog never closed after the accepted credentials, got {:?}",
                app.state.dialog
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        // The share should now be open at the typed folder. `confirm_dialog`
        // clears `self.dialog` as soon as the typed credentials are
        // well-formed (src/app.rs's `Dialog::Credentials` arm), *before* the
        // background `Open` job it starts has actually run and `poll_net`
        // has applied its result - so the dialog closing is not proof the
        // share has finished opening yet. Poll with the same deadline
        // pattern as the loops above instead of inspecting a single frame,
        // so a loaded machine gets more than one chance to let that
        // background job land before this gives up.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            let texts = collect_texts(&out);
            out.textures_delta.clear();
            if texts.iter().any(|t| t == r"\\srv\share\docs") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "expected the share to be open at the typed folder, got {texts:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// F19.5/T50 (DESIGN.md's "headless frame" test under T50's own entry):
/// a real `CommanderApp::frame` paints the menu bar's `Settings` button and
/// the command-line field's frame both with the control radius.
#[cfg(test)]
mod corner_radius_tests {
    use super::*;
    use crate::panel::PanelState;
    use crate::ui::palette::CONTROL_RADIUS;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn app_over_one_dir() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let left = PanelState::open(dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(dir.path().to_path_buf()).unwrap();
        (dir, CommanderApp::new(AppState::new(left, right)))
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting - the same walk every other
    /// test module in this file uses).
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting) that
    /// fully contains `inner`, once expanded by up to 2px - mirrors `ui/
    /// panel_view.rs`'s own `tightest_containing_rect` test helper, used
    /// here to find the `Settings` button's and the command-line field's
    /// own painted frame from their text's/response's rect. The 2px
    /// expansion (mirroring `ui/command_line.rs`'s own `rect.expand(1.0)` in
    /// its border-finding test) absorbs a `TextEdit`'s own frame being a
    /// touch smaller than its `Response::rect` (`egui::widgets::text_edit::
    /// builder`'s `outer_margin(Margin::same(-(visuals.expansion as i8)))`),
    /// so an exact containment check wouldn't otherwise find it.
    fn tightest_containing_rect(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<(egui::Rect, egui::CornerRadius)> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            best: &mut Option<(egui::Rect, egui::CornerRadius)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.expand(2.0).contains_rect(inner) {
                        let better = match best {
                            Some((b, _)) => candidate.area() < b.area(),
                            None => true,
                        };
                        if better {
                            *best = Some((candidate, rect_shape.corner_radius));
                        }
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, inner, best);
                    }
                }
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    #[test]
    fn menu_bar_settings_button_and_command_line_field_have_the_control_radius() {
        let (_dir, mut app) = app_over_one_dir();
        // F29.1/T99: the row (and so the field whose frame this test reads)
        // is only drawn while it isn't both empty and unfocused - a non-empty
        // text keeps it shown without changing anything this test checks.
        app.state.command_line = "x".to_string();
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();

        let settings_text_rect =
            text_rect(&out.shapes, "Settings").expect("the Settings button should be painted");
        let (_, settings_radius) = tightest_containing_rect(&out.shapes, settings_text_rect)
            .expect("the Settings button's frame should be painted");
        assert_eq!(
            settings_radius,
            egui::CornerRadius::same(CONTROL_RADIUS),
            "the menu bar's Settings button should have the control radius"
        );

        let field_rect = ctx
            .read_response(crate::ui::command_line::command_line_id())
            .expect("the command-line field's response should have been recorded this pass")
            .rect;
        let (_, field_radius) = tightest_containing_rect(&out.shapes, field_rect)
            .expect("the command-line field's frame should be painted");
        assert_eq!(
            field_radius,
            egui::CornerRadius::same(CONTROL_RADIUS),
            "the command-line field should have the control radius"
        );
    }
}

/// F19.7/T51: spacing does not change. Every painted rect (each `Shape::Rect`'s
/// rect and each `Shape::Text`'s painted rect, in paint order) must be the same
/// with the F19 corner radii as with every corner radius set to zero - corner
/// shapes are the only thing F19 changes. The "without" side is the same
/// frame with the style's radii zeroed (the only layout-neutral baseline
/// reachable headlessly: egui's corner radius never affects layout, and the
/// table area's own radius is painted by `panel_view::show`, not read from
/// the style). Run in both drive selector modes, with and without a running
/// job (so the operations strip's controls are in the layout too), with the
/// F7 mkdir dialog open.
#[cfg(test)]
mod spacing_invariant_tests {
    use super::*;
    use crate::app::{AppState, JobMeta, RunningJob};
    use crate::jobs::{JobOutcome, JobQueue};
    use crate::ops::OpKind;
    use crate::panel::PanelState;
    use crate::settings::DriveSelector;

    /// A 900x600 window, the size F19.7's layout check asks for.
    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        }
    }

    /// `windowed_input` plus one F7 press, which opens `Dialog::MkDir` during
    /// the frame it is handled in (`handle_keyboard`, as in the F7 tests).
    fn f7_input() -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::Key {
            key: egui::Key::F7,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    /// A job id from a throwaway `JobQueue`, the same way `ops_strip`'s own
    /// tests build one (`JobId`'s constructor is private to `jobs`).
    fn fresh_job_id() -> crate::jobs::JobId {
        let queue = JobQueue::new(Box::new(|| {}));
        queue.submit(Box::new(|_ctx| JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }))
    }

    /// A `CommanderApp` over two real tempdirs (three files under the left
    /// one, so the table has a few rows), with the given drive selector mode.
    /// Buttons mode gets a fixed `[C:\, D:\]` drive list, as `drive_buttons_
    /// tab_tests` does. `with_job` puts a running copy job in
    /// `state.ops.running`, so the operations strip is shown.
    fn app_for(
        mode: DriveSelector,
        with_job: bool,
    ) -> (tempfile::TempDir, tempfile::TempDir, CommanderApp) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::File::create(left_dir.path().join(name)).unwrap();
        }
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings.panels.drive_selector = mode;
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        if with_job {
            state.ops.running = Some(RunningJob {
                id: fresh_job_id(),
                meta: JobMeta {
                    kind: OpKind::Copy,
                    sources: vec![PathBuf::from("src")],
                    destination: None,
                },
                progress: None,
            });
        }
        (left_dir, right_dir, CommanderApp::new(state))
    }

    /// Every painted rect in paint order: a `Shape::Rect`'s rect, or a
    /// `Shape::Text`'s painted rect (walking into `Shape::Vec` nesting).
    fn painted_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push(rect_shape.rect),
                egui::Shape::Text(text_shape) => out.push(egui::Rect::from_min_size(
                    text_shape.pos,
                    text_shape.galley.size(),
                )),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// How many painted `Shape::Rect`s (walking into `Shape::Vec` nesting)
    /// have a non-zero corner radius.
    fn rounded_rect_count(shapes: &[egui::epaint::ClippedShape]) -> usize {
        fn walk(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    usize::from(rect_shape.corner_radius != egui::CornerRadius::ZERO)
                }
                egui::Shape::Vec(shapes) => shapes.iter().map(walk).sum(),
                _ => 0,
            }
        }
        shapes.iter().map(|clipped| walk(&clipped.shape)).sum()
    }

    /// How many painted `Shape::Rect`s are filled with exactly `fill`.
    fn rects_filled_with(shapes: &[egui::epaint::ClippedShape], fill: egui::Color32) -> usize {
        fn walk(shape: &egui::Shape, fill: egui::Color32) -> usize {
            match shape {
                egui::Shape::Rect(rect_shape) => usize::from(rect_shape.fill == fill),
                egui::Shape::Vec(shapes) => shapes.iter().map(|s| walk(s, fill)).sum(),
                _ => 0,
            }
        }
        shapes
            .iter()
            .map(|clipped| walk(&clipped.shape, fill))
            .sum()
    }

    /// Runs `passes` whole frames of `app` with no input, returning the last
    /// one's output (so layout, scroll offsets and the dialog's own
    /// animation have all settled).
    fn settle(ctx: &egui::Context, app: &mut CommanderApp, passes: usize) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..passes {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
            last = Some(out);
        }
        last.expect("at least one pass")
    }

    fn assert_spacing_unchanged_by_corner_radii(mode: DriveSelector, with_job: bool) {
        let (_left, _right, mut app) = app_for(mode, with_job);
        let ctx = egui::Context::default();

        let mut opened = ctx.run_ui(f7_input(), |ui| app.frame(ui));
        opened.textures_delta.clear();
        assert!(
            app.state.dialog.is_some(),
            "F7 should have opened the mkdir dialog"
        );
        if with_job {
            assert!(
                app.state.ops.is_visible(std::time::Instant::now()),
                "a running job should show the operations strip"
            );
        }

        let before = settle(&ctx, &mut app, 40);
        let palette = palette::Palette::from(&app.state.current_theme());
        assert_eq!(
            rects_filled_with(&before.shapes, palette.list_background),
            2,
            "both panels' table areas should be painted"
        );
        let rects_before = painted_rects(&before.shapes);
        let rounded_before = rounded_rect_count(&before.shapes);

        ctx.all_styles_mut(|style| {
            let widgets = &mut style.visuals.widgets;
            for visuals in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                visuals.corner_radius = egui::CornerRadius::ZERO;
            }
            style.visuals.window_corner_radius = egui::CornerRadius::ZERO;
            style.visuals.menu_corner_radius = egui::CornerRadius::ZERO;
        });
        let after = settle(&ctx, &mut app, 5);

        assert!(
            rounded_rect_count(&after.shapes) < rounded_before,
            "sanity: zeroing the style's radii should remove some painted corner radii \
             ({rounded_before} rounded before, {} after)",
            rounded_rect_count(&after.shapes)
        );
        assert_eq!(
            painted_rects(&after.shapes),
            rects_before,
            "no painted rect (panel, table area, header, drive control, command line, \
             Settings button, dialog field or buttons, operations strip) may move or \
             change size when only the corner radii change"
        );
    }

    #[test]
    fn drive_buttons_mode_spacing_is_unchanged_by_corner_radii() {
        assert_spacing_unchanged_by_corner_radii(DriveSelector::Buttons, false);
    }

    #[test]
    fn drive_combo_mode_spacing_is_unchanged_by_corner_radii() {
        assert_spacing_unchanged_by_corner_radii(DriveSelector::Combo, false);
    }

    #[test]
    fn drive_buttons_mode_with_a_running_job_spacing_is_unchanged_by_corner_radii() {
        assert_spacing_unchanged_by_corner_radii(DriveSelector::Buttons, true);
    }

    #[test]
    fn drive_combo_mode_with_a_running_job_spacing_is_unchanged_by_corner_radii() {
        assert_spacing_unchanged_by_corner_radii(DriveSelector::Combo, true);
    }
}

/// T61 (F20.2-F20.5): the drive menu popup and its keyboard routing, driven
/// through the real `CommanderApp::frame` with a fake `list_drives_fn` (a
/// thread-local list, since `list_drives_fn` is a plain `fn` pointer).
#[cfg(test)]
mod drive_menu_tests {
    use super::*;
    use crate::app::{AppState, Dialog, Side};
    use crate::fs::volume::{LabelLookup, VolumeLabels};
    use crate::panel::PanelState;
    use crate::settings::DriveSelector;
    use crate::ui::panel_view::drive_root;
    use std::cell::RefCell;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    const SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

    thread_local! {
        static FAKE_DRIVES: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    fn fake_list_drives() -> Vec<PathBuf> {
        FAKE_DRIVES.with(|drives| drives.borrow().clone())
    }

    fn set_fake_drives(list: Vec<PathBuf>) {
        FAKE_DRIVES.with(|drives| *drives.borrow_mut() = list);
    }

    /// The fake list's wide entry: `W:` has a much wider label than the
    /// narrow `I:` of [`missing_root`], so in buttons mode the popup is wider
    /// than the narrow entries' labels (the justified layout is what fills
    /// them out to the popup's width).
    fn wide_root() -> PathBuf {
        PathBuf::from(r"W:\")
    }

    /// A drive root from `I:` upward (skipping [`wide_root`]'s letter) that
    /// does not exist on this machine, so choosing it fails with the F1.11
    /// error. Starting at `I:` keeps its label narrow.
    fn missing_root() -> PathBuf {
        ('I'..='Y')
            .filter(|&c| c != 'W')
            .map(|c| PathBuf::from(format!(r"{c}:\")))
            .find(|p| !p.exists())
            .expect("a drive letter with no drive")
    }

    /// The menu label (`I:`) of [`missing_root`].
    fn missing_label() -> String {
        let root = missing_root();
        root.to_string_lossy().trim_end_matches('\\').to_string()
    }

    /// A `CommanderApp` with both panels on `dir`, the fake list
    /// `[dir's drive root, missing_root(), wide_root()]`, and the given drive
    /// selector.
    fn app_in(dir: &Path, mode: DriveSelector) -> CommanderApp {
        let root = drive_root(dir).expect("the tempdir is on a drive");
        set_fake_drives(vec![root, missing_root(), wide_root()]);
        let left = PanelState::open(dir.to_path_buf()).unwrap();
        let right = PanelState::open(dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.list_drives_fn = fake_list_drives;
        state.settings.panels.drive_selector = mode;
        CommanderApp::new(state)
    }

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// One whole frame of `app` with `events`, at `size`.
    fn frame(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// `passes` whole frames with no input, returning the last one's output
    /// (so layout, scroll offsets and `scroll_to_me` have settled).
    fn settle(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        size: egui::Vec2,
        passes: usize,
    ) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..passes {
            last = Some(frame(ctx, app, Vec::new(), size));
        }
        last.expect("at least one pass")
    }

    /// Alt+F1 (`Side::Left`) or Alt+F2 (`Side::Right`) as one frame.
    fn open_menu(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        side: Side,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        let key = match side {
            Side::Left => egui::Key::F1,
            Side::Right => egui::Key::F2,
        };
        frame(ctx, app, vec![key_press(key, egui::Modifiers::ALT)], size)
    }

    /// Gives the command-line field focus: settles one frame so the field
    /// exists, then requests focus and runs a frame that holds it.
    fn focus_command_line(ctx: &egui::Context, app: &mut CommanderApp) {
        settle(ctx, app, SIZE, 1);
        ctx.memory_mut(|m| m.request_focus(command_line::command_line_id()));
        settle(ctx, app, SIZE, 1);
        assert!(
            ctx.memory(|m| m.has_focus(command_line::command_line_id())),
            "sanity: the command-line field should have focus"
        );
    }

    fn collect_text_shapes<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text_shape) => out.push(text_shape),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect_text_shapes(s, out)),
            _ => {}
        }
    }

    /// Every painted text shape, in paint order.
    fn text_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::epaint::TextShape> {
        let mut out = Vec::new();
        for clipped in shapes {
            collect_text_shapes(&clipped.shape, &mut out);
        }
        out
    }

    /// The painted rect of a text shape.
    fn painted_rect(text: &egui::epaint::TextShape) -> egui::Rect {
        egui::Rect::from_min_size(text.pos, text.galley.size())
    }

    /// The painted text shapes whose text is exactly `name`, in paint order.
    fn texts_named<'a>(
        shapes: &'a [egui::epaint::ClippedShape],
        name: &str,
    ) -> Vec<&'a egui::epaint::TextShape> {
        text_shapes(shapes)
            .into_iter()
            .filter(|t| t.galley.job.text == name)
            .collect()
    }

    /// The smallest painted `Shape::Rect` containing `inner`, with its fill.
    fn tightest_rect_containing(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<(egui::Rect, egui::Color32)> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            best: &mut Option<(egui::Rect, egui::Color32)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.contains_rect(inner)
                        && best.is_none_or(|(b, _)| candidate.area() < b.area())
                    {
                        *best = Some((candidate, rect_shape.fill));
                    }
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, inner, best)),
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    /// The painted frame rect around the first text named `name` (the drive
    /// combo's or the buttons row's own label, painted before the popup).
    fn selector_rect_of(shapes: &[egui::epaint::ClippedShape], name: &str) -> egui::Rect {
        let text = texts_named(shapes, name)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("{name} should be painted"));
        tightest_rect_containing(shapes, painted_rect(text))
            .unwrap_or_else(|| panic!("{name}'s frame should be painted"))
            .0
    }

    /// Every painted rect: each `Shape::Rect`'s rect and each text's painted rect.
    fn painted_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push(rect_shape.rect),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut rects: Vec<egui::Rect> =
            text_shapes(shapes).into_iter().map(painted_rect).collect();
        for clipped in shapes {
            walk(&clipped.shape, &mut rects);
        }
        rects
    }

    fn assert_close(actual: egui::Pos2, expected: egui::Pos2, what: &str) {
        assert!(
            (actual.x - expected.x).abs() <= 1.0 && (actual.y - expected.y).abs() <= 1.0,
            "{what}: expected about {expected:?} (within 1px), got {actual:?}"
        );
    }

    /// A primary-button press and release at `pos`, as one frame's events.
    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        [true, false]
            .into_iter()
            .map(|pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
    }

    fn menu_is_open(app: &CommanderApp, side: Side) -> bool {
        app.state
            .drive_menu
            .as_ref()
            .is_some_and(|menu| menu.side == side)
    }

    fn highlighted(app: &CommanderApp) -> usize {
        app.state
            .drive_menu
            .as_ref()
            .expect("the drive menu should be open")
            .highlighted
    }

    // ---- keys and quick search ----

    #[test]
    fn alt_f1_opens_the_left_menu_on_the_current_drive_and_starts_no_search() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        open_menu(&ctx, &mut app, Side::Left, SIZE);

        assert!(
            menu_is_open(&app, Side::Left),
            "Alt+F1 should open the left menu"
        );
        assert_eq!(highlighted(&app), 0, "the panel's own drive is highlighted");
        assert!(
            app.state.search.is_none(),
            "Alt+F1 must never start a quick search"
        );
    }

    #[test]
    fn alt_c_still_opens_a_quick_search_while_no_menu_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::C, egui::Modifiers::ALT)],
            SIZE,
        );

        assert!(
            app.state.search.is_some(),
            "Alt+C should still start a quick search"
        );
        assert!(app.state.drive_menu.is_none());
    }

    #[test]
    fn plain_f1_and_shift_alt_f1_open_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(
                egui::Key::F1,
                egui::Modifiers::ALT | egui::Modifiers::SHIFT,
            )],
            SIZE,
        );

        assert!(app.state.drive_menu.is_none());
    }

    #[test]
    fn alt_f2_with_a_search_open_closes_the_search_and_opens_the_right_menu() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.dispatch(Command::QuickSearchType('a'));
        assert!(app.state.search.is_some(), "sanity: the search is open");

        open_menu(&ctx, &mut app, Side::Right, SIZE);

        assert!(
            app.state.search.is_none(),
            "the menu's command closes the search (F8.11)"
        );
        assert!(menu_is_open(&app, Side::Right));
    }

    // ---- the command line has focus ----

    #[test]
    fn command_line_focused_alt_f1_opens_the_menu_and_keeps_focus_and_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);

        open_menu(&ctx, &mut app, Side::Left, SIZE);

        assert!(menu_is_open(&app, Side::Left));
        assert_eq!(app.state.command_line, "dir", "the field keeps its text");
        assert!(
            ctx.memory(|m| m.has_focus(command_line::command_line_id())),
            "the field keeps its focus (F20.1)"
        );
    }

    #[test]
    fn command_line_focused_arrow_down_moves_the_highlight_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::File::create(dir.path().join("a.txt")).unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let cursor_before = app.state.left.cursor;

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(highlighted(&app), 1, "ArrowDown moves the menu highlight");
        assert_eq!(
            app.state.command_line, "dir",
            "the field's text is unchanged"
        );
        assert_eq!(
            app.state.left.cursor, cursor_before,
            "the panel cursor is unchanged"
        );
    }

    #[test]
    fn command_line_focused_escape_closes_the_menu_and_keeps_the_field() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(app.state.drive_menu.is_none(), "Esc closes the menu");
        assert!(ctx.memory(|m| m.has_focus(command_line::command_line_id())));
        assert_eq!(app.state.command_line, "dir");
    }

    // ---- while the menu is open ----

    #[test]
    fn a_text_event_does_not_reach_the_command_line_or_a_search() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![egui::Event::Text("x".to_string())],
            SIZE,
        );

        assert!(
            app.state.command_line.is_empty(),
            "typed text must not start the field"
        );
        assert!(
            app.state.search.is_none(),
            "and must not start a quick search"
        );
        assert!(menu_is_open(&app, Side::Left));
    }

    #[test]
    fn space_does_not_mark_while_the_menu_is_open() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::File::create(dir.path().join("a.txt")).unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Space, egui::Modifiers::NONE)],
            SIZE,
        );

        let marked = (0..app.state.left.entries.len()).any(|i| app.state.left.is_marked(i));
        assert!(
            !marked,
            "Space must not mark anything while the menu is open"
        );
    }

    #[test]
    fn f7_opens_no_dialog_while_the_menu_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F7, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(
            app.state.dialog.is_none(),
            "F7 must not open the mkdir dialog"
        );
    }

    #[test]
    fn down_then_enter_chooses_the_highlighted_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        let path_before = app.state.left.path.clone();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(
            app.state.drive_menu.is_none(),
            "choosing closes the menu (F20.4)"
        );
        assert!(
            matches!(app.state.dialog, Some(Dialog::Error { .. })),
            "the missing drive shows the F1.11 error"
        );
        assert_eq!(
            app.state.left.path, path_before,
            "the panel stays where it was"
        );
    }

    #[test]
    fn enter_on_the_current_drive_root_moves_the_panel_to_it_and_activates_it() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut app = app_in(&sub, DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.active = Side::Right;
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(app.state.drive_menu.is_none());
        assert_eq!(
            app.state.active,
            Side::Left,
            "the chosen panel becomes active"
        );
        assert_eq!(app.state.left.path, drive_root(&sub).unwrap());
    }

    /// 5.8 "Keyboard (F20-F22)" step 5: a menu opened by an earlier event in
    /// the same frame takes the rest of that frame's events.
    #[test]
    fn a_text_event_after_alt_f1_in_the_same_frame_stays_out_of_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::F1, egui::Modifiers::ALT),
                egui::Event::Text("x".to_string()),
            ],
            SIZE,
        );

        assert!(menu_is_open(&app, Side::Left));
        assert!(app.state.command_line.is_empty());
    }

    /// F20.3: the other panel's Alt key moves an open menu; the menu's own
    /// panel's Alt key closes it.
    #[test]
    fn alt_f2_moves_an_open_left_menu_to_the_right_and_alt_f2_again_closes_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        open_menu(&ctx, &mut app, Side::Right, SIZE);
        assert!(
            menu_is_open(&app, Side::Right),
            "the menu moves to the right panel"
        );

        open_menu(&ctx, &mut app, Side::Right, SIZE);
        assert!(
            app.state.drive_menu.is_none(),
            "the same panel's key closes it"
        );
    }

    // ---- a dialog, and the close request ----

    #[test]
    fn a_dialog_closes_the_drive_menu_with_no_other_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let path_before = app.state.left.path.clone();
        app.state.dialog = Some(Dialog::Error {
            message: "something".to_string(),
        });

        frame(&ctx, &mut app, Vec::new(), SIZE);

        assert!(
            app.state.drive_menu.is_none(),
            "a dialog closes the menu (F20.5)"
        );
        assert_eq!(app.state.left.path, path_before);
    }

    #[test]
    fn a_close_request_with_the_menu_open_opens_the_confirmation_and_closes_the_menu() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            ..Default::default()
        };
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            matches!(app.state.dialog, Some(Dialog::ConfirmExit { .. })),
            "the close request opens the F17 confirmation"
        );
        assert!(
            app.state.drive_menu.is_none(),
            "and the menu is closed (F20.5)"
        );
    }

    // ---- rendering ----

    #[test]
    fn combo_mode_popup_top_left_is_at_the_combo_bottom_left() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        let closed = settle(&ctx, &mut app, SIZE, 3);
        let combo = selector_rect_of(&closed.shapes, "C:");

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle(&ctx, &mut app, SIZE, 2);

        let area = ctx
            .memory(|m| m.area_rect(egui::Id::new("drive_menu_left")))
            .expect("the popup should have been drawn");
        assert_close(
            area.left_top(),
            combo.left_bottom(),
            "combo mode popup corner",
        );
    }

    #[test]
    fn buttons_mode_popup_top_left_is_at_the_buttons_row_bottom_left() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Buttons);
        let ctx = egui::Context::default();
        let closed = settle(&ctx, &mut app, SIZE, 3);
        // The first button is the panel's own drive, so its left edge is the
        // row's left edge and its bottom edge is the row's bottom edge.
        let button = selector_rect_of(&closed.shapes, "C:");

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle(&ctx, &mut app, SIZE, 2);

        let area = ctx
            .memory(|m| m.area_rect(egui::Id::new("drive_menu_left")))
            .expect("the popup should have been drawn");
        assert_close(
            area.left_top(),
            button.left_bottom(),
            "buttons mode popup corner",
        );
    }

    #[test]
    fn combo_mode_the_popup_is_on_the_foreground_layer() {
        popup_is_on_the_foreground_layer(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_the_popup_is_on_the_foreground_layer() {
        popup_is_on_the_foreground_layer(DriveSelector::Buttons);
    }

    /// The popup is an overlay (`Order::Foreground`, F20.2), so the topmost
    /// layer under its centre is its own foreground layer, not the window's
    /// middle layer. Both drive selector modes share the same `Area`.
    fn popup_is_on_the_foreground_layer(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), mode);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle(&ctx, &mut app, SIZE, 2);

        let centre = popup_area(&ctx, Side::Left).center();
        let layer = ctx
            .layer_id_at(centre)
            .expect("a layer should be under the popup's centre");
        assert_eq!(
            layer.id,
            egui::Id::new("drive_menu_left"),
            "the topmost layer under the popup is the popup's own"
        );
        assert_eq!(
            layer.order,
            egui::Order::Foreground,
            "the popup should be on the foreground layer"
        );
    }

    /// The popup's `Area` keeps its size while hidden, so a menu opened in
    /// combo mode (wide, as wide as the combo box) must not stay that wide
    /// when it is reopened in buttons mode: the reopening frame runs a sizing
    /// pass, so the popup is as wide as a fresh buttons-mode popup.
    #[test]
    fn reopened_in_buttons_mode_after_combo_mode_the_popup_is_as_wide_as_a_fresh_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle(&ctx, &mut app, SIZE, 3);
        let combo_width = popup_area(&ctx, Side::Left).width();

        // Alt+F1 again closes the menu; switch to buttons mode while closed.
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle(&ctx, &mut app, SIZE, 2);
        assert!(app.state.drive_menu.is_none(), "sanity: the menu is closed");
        app.state.settings.panels.drive_selector = DriveSelector::Buttons;

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle(&ctx, &mut app, SIZE, 3);
        let reopened_width = popup_area(&ctx, Side::Left).width();

        let fresh_ctx = egui::Context::default();
        let mut fresh = app_in(dir.path(), DriveSelector::Buttons);
        open_menu(&fresh_ctx, &mut fresh, Side::Left, SIZE);
        settle(&fresh_ctx, &mut fresh, SIZE, 3);
        let fresh_width = popup_area(&fresh_ctx, Side::Left).width();

        assert!(
            combo_width > fresh_width + 10.0,
            "sanity: the combo mode popup ({combo_width} px) is wider than a buttons one ({fresh_width} px)"
        );
        assert!(
            (reopened_width - fresh_width).abs() <= 1.0,
            "the reopened buttons mode popup is {reopened_width} px wide, a fresh one is {fresh_width} px"
        );
    }

    /// The painted popup's `Area` rect for `side`.
    fn popup_area(ctx: &egui::Context, side: Side) -> egui::Rect {
        let id = egui::Id::new(match side {
            Side::Left => "drive_menu_left",
            Side::Right => "drive_menu_right",
        });
        ctx.memory(|m| m.area_rect(id))
            .expect("the popup should have been drawn")
    }

    /// The painted text shapes named `name` that lie inside `side`'s popup.
    /// In buttons mode the drive-buttons row paints the same labels, so the
    /// popup's own entries are picked out by their rect.
    fn popup_texts_named<'a>(
        ctx: &egui::Context,
        shapes: &'a [egui::epaint::ClippedShape],
        side: Side,
        name: &str,
    ) -> Vec<&'a egui::epaint::TextShape> {
        let area = popup_area(ctx, side);
        texts_named(shapes, name)
            .into_iter()
            .filter(|t| area.contains_rect(painted_rect(t)))
            .collect()
    }

    #[test]
    fn combo_mode_the_popup_lists_the_fake_drives() {
        the_popup_lists_the_fake_drives(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_the_popup_lists_the_fake_drives() {
        the_popup_lists_the_fake_drives(DriveSelector::Buttons);
    }

    fn the_popup_lists_the_fake_drives(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), mode);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        let out = settle(&ctx, &mut app, SIZE, 2);

        assert_eq!(
            popup_texts_named(&ctx, &out.shapes, Side::Left, &missing_label()).len(),
            1,
            "the missing drive is listed once, in the popup"
        );
        assert!(
            !popup_texts_named(&ctx, &out.shapes, Side::Left, "C:").is_empty(),
            "the panel's own drive is listed"
        );
    }

    #[test]
    fn combo_mode_the_highlighted_entry_is_on_accent_over_accent() {
        the_highlighted_entry_is_on_accent_over_accent(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_the_highlighted_entry_is_on_accent_over_accent() {
        the_highlighted_entry_is_on_accent_over_accent(DriveSelector::Buttons);
    }

    fn the_highlighted_entry_is_on_accent_over_accent(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), mode);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        // Down highlights the missing drive, whose label appears only once in
        // the popup.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        // The popup fades in over several frames (egui `Area`), so read the
        // colours once it has settled.
        let out = settle(&ctx, &mut app, SIZE, 30);
        let palette = palette::Palette::from(&app.state.current_theme());
        let text = popup_texts_named(&ctx, &out.shapes, Side::Left, &missing_label())
            .into_iter()
            .next()
            .expect("the highlighted entry should be painted");

        let color = text.override_text_color.unwrap_or(text.fallback_color);
        assert_eq!(
            color, palette.on_accent,
            "the highlighted label is on_accent"
        );
        let (_, fill) = tightest_rect_containing(&out.shapes, painted_rect(text))
            .expect("the highlighted entry's fill should be painted");
        assert_eq!(fill, palette.accent, "over accent");
    }

    #[test]
    fn combo_mode_after_end_the_last_of_26_drives_is_inside_a_short_window() {
        after_end_the_last_of_26_drives_is_inside_a_short_window(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_after_end_the_last_of_26_drives_is_inside_a_short_window() {
        after_end_the_last_of_26_drives_is_inside_a_short_window(DriveSelector::Buttons);
    }

    fn after_end_the_last_of_26_drives_is_inside_a_short_window(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), mode);
        set_fake_drives(
            ('A'..='Z')
                .map(|c| PathBuf::from(format!(r"{c}:\")))
                .collect(),
        );
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 300.0);
        open_menu(&ctx, &mut app, Side::Left, size);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
            size,
        );
        let out = settle(&ctx, &mut app, size, 120);

        assert_eq!(highlighted(&app), 25, "End highlights the last drive");
        let last = popup_texts_named(&ctx, &out.shapes, Side::Left, "Z:")
            .into_iter()
            .next()
            .expect("the last drive should be listed");
        let rect = painted_rect(last);
        assert!(
            rect.top() >= 0.0 && rect.bottom() <= size.y,
            "the highlighted last entry must be scrolled into the window, got {rect:?}"
        );
    }

    #[test]
    fn combo_mode_the_highlighted_fill_spans_the_popup_inner_width() {
        the_highlighted_fill_spans_the_popup_inner_width(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_the_highlighted_fill_spans_the_popup_inner_width() {
        the_highlighted_fill_spans_the_popup_inner_width(DriveSelector::Buttons);
    }

    /// The highlighted entry's accent fill is as wide as the popup's inner
    /// width (the popup less its frame margins), so the whole row is the
    /// highlight, as in egui's combo list. In combo mode that inner width is
    /// the combo box's own width (F20.2), the same as the combo list's row.
    fn the_highlighted_fill_spans_the_popup_inner_width(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), mode);
        let ctx = egui::Context::default();
        let closed = settle(&ctx, &mut app, SIZE, 3);
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        // Down highlights the missing drive, whose label appears once in the
        // popup.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 30);
        let area = popup_area(&ctx, Side::Left);
        let margin = egui::Frame::popup(&ctx.global_style()).total_margin().sum();
        let text = popup_texts_named(&ctx, &out.shapes, Side::Left, &missing_label())
            .into_iter()
            .next()
            .expect("the highlighted entry should be painted");
        let (fill, _) = tightest_rect_containing(&out.shapes, painted_rect(text))
            .expect("the highlighted entry's fill should be painted");

        let inner_width = area.width() - margin.x;
        assert!(
            (fill.width() - inner_width).abs() <= 1.0,
            "the highlight is {} px wide, the popup's inner width is {inner_width} px",
            fill.width()
        );
        if mode == DriveSelector::Combo {
            let combo = selector_rect_of(&closed.shapes, "C:");
            assert!(
                (fill.width() - (combo.width() - margin.x)).abs() <= 1.0,
                "the highlight is as wide as the combo box's list row, got {} px",
                fill.width()
            );
        }
    }

    #[test]
    fn combo_mode_a_click_right_of_the_label_chooses_the_entry() {
        a_click_right_of_the_label_chooses_the_entry(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_a_click_right_of_the_label_chooses_the_entry() {
        a_click_right_of_the_label_chooses_the_entry(DriveSelector::Buttons);
    }

    /// A click on the empty right-hand part of a row, away from its label,
    /// still hits that entry: the menu closes (a click elsewhere in the popup
    /// would leave it open). The missing drive is not the highlighted entry,
    /// so its row is not the accent fill; the choice then fails as F1.11
    /// says, and the panel stays where it was.
    fn a_click_right_of_the_label_chooses_the_entry(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut app = app_in(&sub, mode);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let shapes = settle(&ctx, &mut app, SIZE, 30);
        let area = popup_area(&ctx, Side::Left);
        let frame_margin = egui::Frame::popup(&ctx.global_style()).total_margin();
        let label = popup_texts_named(&ctx, &shapes.shapes, Side::Left, &missing_label())
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("the missing drive's entry should be painted");
        // Two pixels in from the popup's inner right edge, on the label's row.
        let right_of_label = egui::pos2(area.right() - frame_margin.right - 2.0, label.center().y);
        // The point must lie well outside the label's own text (and so
        // outside any hugging, non-justified row), in both modes.
        assert!(
            right_of_label.x - label.right() > 4.0,
            "the point should be more than 4px right of the label, got {} px",
            right_of_label.x - label.right()
        );
        if mode == DriveSelector::Combo {
            // Only the combo's popup is at least as wide as the combo box.
            assert!(
                right_of_label.x > label.right() + 20.0,
                "the point should be well right of the label"
            );
        }

        frame(&ctx, &mut app, click_events(right_of_label), SIZE);

        assert!(
            app.state.drive_menu.is_none(),
            "a click on the row's empty right-hand part chooses the entry (F20.4)"
        );
        assert_eq!(
            app.state.left.path, sub,
            "the missing drive cannot be opened, so the panel stays where it was"
        );
    }

    #[test]
    fn alt_c_then_alt_f1_in_one_frame_opens_the_menu_and_no_quick_search() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        // Alt+C arms a quick search (no text event follows); Alt+F1 then opens
        // the menu in the same batch, which must drop the armed key.
        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::C, egui::Modifiers::ALT),
                key_press(egui::Key::F1, egui::Modifiers::ALT),
            ],
            SIZE,
        );

        assert!(menu_is_open(&app, Side::Left), "Alt+F1 opens the menu");
        assert!(
            app.state.search.is_none(),
            "the armed Alt+C must not start a quick search (F20.3)"
        );
    }

    #[test]
    fn alt_f1_then_text_and_arrow_in_one_frame_with_the_command_line_focused_leave_the_field_alone()
    {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::F1, egui::Modifiers::ALT),
                egui::Event::Text("x".to_string()),
                key_press(egui::Key::ArrowDown, egui::Modifiers::NONE),
            ],
            SIZE,
        );

        assert!(menu_is_open(&app, Side::Left), "Alt+F1 opens the menu");
        assert_eq!(
            app.state.command_line, "dir",
            "the events after Alt+F1 in the same frame must not reach the field"
        );
        assert_eq!(highlighted(&app), 1, "the ArrowDown went to the menu");
    }

    #[test]
    fn command_line_focused_paste_ime_and_cut_with_the_menu_open_leave_the_field_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);
        open_menu(&ctx, &mut app, Side::Left, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::Paste("x".to_string()),
                egui::Event::Ime(egui::ImeEvent::Commit("y".to_string())),
            ],
            SIZE,
        );

        assert!(menu_is_open(&app, Side::Left), "the menu stays open");
        assert_eq!(
            app.state.command_line, "dir",
            "Ctrl+V/Shift+Insert and IME input must not reach the field"
        );

        // Select the whole field first, so that a Cut that reached the
        // `TextEdit` would take the text.
        let id = command_line::command_line_id();
        let mut edit = egui::text_edit::TextEditState::load(&ctx, id).unwrap_or_default();
        edit.cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(3),
            )));
        edit.store(&ctx, id);

        frame(&ctx, &mut app, vec![egui::Event::Cut], SIZE);

        assert!(menu_is_open(&app, Side::Left), "the menu stays open");
        assert_eq!(
            app.state.command_line, "dir",
            "Ctrl+X must not cut the field's text"
        );
    }

    // ---- mouse ----

    #[test]
    fn a_click_on_an_entry_chooses_it() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut app = app_in(&sub, DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let shapes = settle(&ctx, &mut app, SIZE, 2);
        // The popup is painted last, so its own "C:" entry is the last one
        // (the combo box's label comes before it).
        let entry = texts_named(&shapes.shapes, "C:")
            .last()
            .copied()
            .map(painted_rect)
            .expect("the popup's C: entry");

        frame(&ctx, &mut app, click_events(entry.center()), SIZE);

        assert!(
            app.state.drive_menu.is_none(),
            "a click on an entry closes the menu"
        );
        assert_eq!(
            app.state.left.path,
            drive_root(&sub).unwrap(),
            "the clicked drive's root is opened"
        );
    }

    #[test]
    fn a_click_on_a_row_outside_the_menu_closes_it_and_moves_the_cursor() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::File::create(dir.path().join("a.txt")).unwrap();
        std::fs::File::create(dir.path().join("b.txt")).unwrap();
        let mut app = app_in(dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let shapes = settle(&ctx, &mut app, SIZE, 2);
        let row = texts_named(&shapes.shapes, "b")
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("b.txt should be painted");
        let row_index = app
            .state
            .left
            .entries
            .iter()
            .position(|e| e.name == "b.txt")
            .expect("b.txt is in the listing");

        // The popup covers the left part of the table, so click the same row
        // further right, outside the popup.
        frame(
            &ctx,
            &mut app,
            click_events(row.center() + egui::vec2(200.0, 0.0)),
            SIZE,
        );

        assert!(
            app.state.drive_menu.is_none(),
            "a click outside the menu closes it (F20.5)"
        );
        assert_eq!(
            app.state.left.cursor, row_index,
            "and the click still moves the cursor"
        );
    }

    // ---- F19.7 ----

    /// With the menu open, every rect painted with it closed is still painted
    /// at the same place (the popup only adds rects), and the command-line
    /// field is where it was.
    fn assert_rects_unchanged_by_the_menu(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::File::create(dir.path().join("a.txt")).unwrap();
        let mut app = app_in(dir.path(), mode);
        // F29.1/T99: keeps the command-line row (and so its field) shown, so
        // this can still check it does not move - a non-empty text does not
        // change anything else this test checks.
        app.state.command_line = "x".to_string();
        let ctx = egui::Context::default();

        let closed = settle(&ctx, &mut app, SIZE, 3);
        let field_closed = ctx
            .read_response(command_line::command_line_id())
            .expect("the command-line field should be laid out")
            .rect;

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let open = settle(&ctx, &mut app, SIZE, 3);
        let field_open = ctx
            .read_response(command_line::command_line_id())
            .expect("the command-line field should be laid out")
            .rect;
        assert_eq!(
            field_closed, field_open,
            "the command-line field does not move"
        );

        let mut open_rects = painted_rects(&open.shapes);
        for rect in painted_rects(&closed.shapes) {
            let at = open_rects
                .iter()
                .position(|r| *r == rect)
                .unwrap_or_else(|| panic!("{rect:?} moved or vanished with the menu open"));
            open_rects.swap_remove(at);
        }
    }

    #[test]
    fn combo_mode_no_rect_moves_when_the_menu_opens() {
        assert_rects_unchanged_by_the_menu(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_no_rect_moves_when_the_menu_opens() {
        assert_rects_unchanged_by_the_menu(DriveSelector::Buttons);
    }

    // ---- T108 (F31): volume labels -----------------------------------

    /// F31.9's own four-drive example: `C:\` -> `Windows`, `D:\` -> empty
    /// (no label after cleaning), `E:\` -> `  Backup  ` (cleaned to
    /// `Backup`), `F:\` blocks on `gate` until released, then answers
    /// `Win11`. Every call is recorded in `calls`, before any blocking -
    /// matching F31.9's wording ("the lookup is called once for each of the
    /// four drives").
    fn f31_lookup(
        calls: Arc<Mutex<Vec<PathBuf>>>,
        gate: Arc<(Mutex<bool>, Condvar)>,
    ) -> LabelLookup {
        Arc::new(move |root: &Path| {
            calls.lock().expect("calls").push(root.to_path_buf());
            let text = root.to_str().unwrap_or("").to_ascii_uppercase();
            if text == "F:\\" {
                let (is_open, condvar) = &*gate;
                let mut open = is_open.lock().expect("gate");
                while !*open {
                    open = condvar.wait(open).expect("gate wait");
                }
            }
            match text.as_str() {
                "C:\\" => Some("Windows".to_string()),
                "D:\\" => Some(String::new()),
                "E:\\" => Some("  Backup  ".to_string()),
                "F:\\" => Some("Win11".to_string()),
                _ => None,
            }
        })
    }

    /// A `CommanderApp` with both panels on `dir`, the fake drive list
    /// `C:\ D:\ E:\ F:\` (F31.9) and `lookup` installed as the real
    /// volume-label lookup.
    fn app_with_labels(dir: &Path, mode: DriveSelector, lookup: LabelLookup) -> CommanderApp {
        set_fake_drives(vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
            PathBuf::from(r"F:\"),
        ]);
        let left = PanelState::open(dir.to_path_buf()).unwrap();
        let right = PanelState::open(dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.list_drives_fn = fake_list_drives;
        state.settings.panels.drive_selector = mode;
        state.set_volume_label_lookup(lookup);
        CommanderApp::new(state)
    }

    /// [`app_with_labels`]'s own setup, but with a counting `repaint`
    /// installed directly via the public `AppState::volume_labels` field
    /// (rather than `set_volume_label_lookup`'s real one), so a test can
    /// wait for a specific number of answers to have genuinely landed - the
    /// fake lookup's `repaint` only fires once an answer is actually sent
    /// (`VolumeLabels::refresh`'s spawned thread calls it only after
    /// `tx.send` succeeds), so counting it is a reliable proxy for "this
    /// many drives have answered", unlike checking any one specific drive's
    /// label (which may still be `None` only because that drive has no
    /// label to begin with, as `D:` never does in [`f31_lookup`]).
    fn app_with_labels_and_repaint_count(
        dir: &Path,
        mode: DriveSelector,
        lookup: LabelLookup,
    ) -> (CommanderApp, Arc<AtomicUsize>) {
        set_fake_drives(vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
            PathBuf::from(r"F:\"),
        ]);
        let left = PanelState::open(dir.to_path_buf()).unwrap();
        let right = PanelState::open(dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.list_drives_fn = fake_list_drives;
        state.settings.panels.drive_selector = mode;
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        state.volume_labels = VolumeLabels::new(lookup, repaint);
        (CommanderApp::new(state), count)
    }

    /// [`app_with_labels`]'s own fixed `C:\ D:\ E:\ F:\` drive list, but
    /// with no lookup installed at all (`AppState::new`'s own
    /// `VolumeLabels::disabled()` default) - so
    /// [`selector_identical_with_and_without_labels`] can compare every
    /// drive's selector/button, not just `C:`'s, against
    /// [`app_with_labels`]'s own identical list, rather than [`app_in`]'s
    /// different one (which only ever shares `C:` with it).
    fn app_with_fixed_drives_and_no_labels(dir: &Path, mode: DriveSelector) -> CommanderApp {
        set_fake_drives(vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
            PathBuf::from(r"F:\"),
        ]);
        let left = PanelState::open(dir.to_path_buf()).unwrap();
        let right = PanelState::open(dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.list_drives_fn = fake_list_drives;
        state.settings.panels.drive_selector = mode;
        CommanderApp::new(state)
    }

    /// Runs frames (no input) until `pred(app)` is true, or panics once
    /// `deadline` has passed - never a fixed sleep (the same test-seam
    /// approach `IconCache`'s own tests use).
    fn settle_until(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        size: egui::Vec2,
        deadline: Duration,
        mut pred: impl FnMut(&CommanderApp) -> bool,
    ) -> egui::FullOutput {
        let start = Instant::now();
        loop {
            let out = frame(ctx, app, Vec::new(), size);
            if pred(app) {
                return out;
            }
            if start.elapsed() > deadline {
                panic!("condition not met within {deadline:?}");
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn combo_mode_f31_9_example_on_screen() {
        f31_9_example_on_screen(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_f31_9_example_on_screen() {
        f31_9_example_on_screen(DriveSelector::Buttons);
    }

    /// F31.9's whole worked example, on screen: before any Alt+F1 the
    /// lookup has not been called; once open, every entry reads its letter
    /// plus its label (or just the letter, pending or with no label); while
    /// `F:` is blocked the menu keeps working (Down/Down, `W`, Esc); and
    /// reopening with `F:` still blocked asks `C:`, `D:` and `E:` again (not
    /// `F:`) and shows the earlier labels at once.
    fn f31_9_example_on_screen(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (mut app, repaint_count) = app_with_labels_and_repaint_count(
            dir.path(),
            mode,
            f31_lookup(calls.clone(), gate.clone()),
        );
        let ctx = egui::Context::default();

        // Before any Alt+F1: the lookup has not been called.
        settle(&ctx, &mut app, SIZE, 2);
        {
            let before = calls.lock().expect("calls").len();
            assert_eq!(before, 0, "the lookup must not be called before Alt+F1");
        }

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        // First, wait (outside any frame) until C, D and E (the three
        // non-blocked drives) have all genuinely sent their answers - not
        // just until any one of them shows up as `Some` in a frame's own
        // painted output, which races against `D:`'s own answer always
        // being `None` (so checking specific drives' labels alone can
        // never tell "D: has answered" apart from "D: has not been asked
        // yet"). Only once that is true does polling through real frames
        // begin, below: `VolumeLabels::poll` drains every answer already
        // sitting in its channel in one call, so the very first such frame
        // picks up C, D and E together.
        let deadline = Instant::now() + Duration::from_secs(5);
        while repaint_count.load(Ordering::SeqCst) < 3 {
            if Instant::now() > deadline {
                panic!("C, D and E did not all answer within the deadline");
            }
            std::thread::yield_now();
        }
        let out = settle_until(&ctx, &mut app, SIZE, Duration::from_secs(5), |app| {
            let menu = app.state.drive_menu.as_ref().expect("menu open");
            menu.labels[0].is_some() && menu.labels[2].is_some()
        });

        assert!(!popup_texts_named(&ctx, &out.shapes, Side::Left, "C: Windows").is_empty());
        assert!(!popup_texts_named(&ctx, &out.shapes, Side::Left, "D:").is_empty());
        assert!(!popup_texts_named(&ctx, &out.shapes, Side::Left, "E: Backup").is_empty());
        assert!(!popup_texts_named(&ctx, &out.shapes, Side::Left, "F:").is_empty());

        // While F: is blocked: Down, Down highlight E: Backup.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(highlighted(&app), 2, "Down, Down highlights E: Backup");

        // W does nothing: there is no W: drive (F31.7 - matching by letter
        // only, never by label text).
        let path_before = app.state.left.path.clone();
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::W, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(menu_is_open(&app, Side::Left), "W does nothing");
        assert_eq!(app.state.left.path, path_before);

        // Esc closes the menu.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(app.state.drive_menu.is_none(), "Esc closes the menu");

        // Alt+F1 again with F: still blocked: the entries show the earlier
        // labels at once, with no further polling needed.
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        {
            let menu = app.state.drive_menu.as_ref().expect("menu reopened");
            assert_eq!(
                menu.labels,
                vec![
                    Some("Windows".to_string()),
                    None,
                    Some("Backup".to_string()),
                    None,
                ],
                "the earlier labels are shown at once"
            );
        }

        // F31.9: "That is 7 calls in all" - C, D and E asked again, F not.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            frame(&ctx, &mut app, Vec::new(), SIZE);
            let len = calls.lock().expect("calls").len();
            if len >= 7 {
                break;
            }
            if Instant::now() > deadline {
                panic!("expected 7 calls total, got {len} within the deadline");
            }
            std::thread::yield_now();
        }
        let total = calls.lock().expect("calls").len();
        assert_eq!(total, 7, "C, D and E asked again; F: is not");
    }

    #[test]
    fn combo_selector_rect_and_text_are_unaffected_by_labels() {
        selector_identical_with_and_without_labels(DriveSelector::Combo);
    }

    #[test]
    fn buttons_selector_rect_and_text_are_unaffected_by_labels() {
        selector_identical_with_and_without_labels(DriveSelector::Buttons);
    }

    /// F31.1: the closed combo's (or each drive button's) own rect and text
    /// never change because of volume labels - identical with no lookup
    /// installed and with one installed and already answered, before and
    /// after Alt+F1. In buttons mode this checks every drive's own button
    /// (`C:`, `D:`, `E:` and `F:`), matching F31.1's own "each drive
    /// button's rect and text" wording, not just `C:`'s; in combo mode
    /// there is only ever the one closed widget (always `C:` here, the
    /// active drive), so only that one applies.
    fn selector_identical_with_and_without_labels(mode: DriveSelector) {
        let dir = tempfile::tempdir().unwrap();
        let letters: &[&str] = match mode {
            DriveSelector::Combo => &["C:"],
            DriveSelector::Buttons => &["C:", "D:", "E:", "F:"],
        };

        let mut app_off = app_with_fixed_drives_and_no_labels(dir.path(), mode);
        let ctx_off = egui::Context::default();
        let closed_off = settle(&ctx_off, &mut app_off, SIZE, 3);
        let rects_closed_off: Vec<egui::Rect> = letters
            .iter()
            .map(|letter| selector_rect_of(&closed_off.shapes, letter))
            .collect();
        open_menu(&ctx_off, &mut app_off, Side::Left, SIZE);
        let open_off = settle(&ctx_off, &mut app_off, SIZE, 3);
        let rects_open_off: Vec<egui::Rect> = letters
            .iter()
            .map(|letter| selector_rect_of(&open_off.shapes, letter))
            .collect();

        let calls = Arc::new(Mutex::new(Vec::new()));
        // Pre-opened: nothing blocks, so every answer lands at once.
        let gate = Arc::new((Mutex::new(true), Condvar::new()));
        let mut app_on = app_with_labels(dir.path(), mode, f31_lookup(calls, gate));
        let ctx_on = egui::Context::default();
        let closed_on = settle(&ctx_on, &mut app_on, SIZE, 3);
        let rects_closed_on: Vec<egui::Rect> = letters
            .iter()
            .map(|letter| selector_rect_of(&closed_on.shapes, letter))
            .collect();
        open_menu(&ctx_on, &mut app_on, Side::Left, SIZE);
        let open_on = settle_until(&ctx_on, &mut app_on, SIZE, Duration::from_secs(5), |app| {
            app.state
                .drive_menu
                .as_ref()
                .expect("menu open")
                .labels
                .first()
                .cloned()
                .flatten()
                .is_some()
        });
        let rects_open_on: Vec<egui::Rect> = letters
            .iter()
            .map(|letter| selector_rect_of(&open_on.shapes, letter))
            .collect();

        assert_eq!(
            rects_closed_off, rects_closed_on,
            "every closed selector's rect/text must be unaffected by labels"
        );
        assert_eq!(
            rects_open_off, rects_open_on,
            "every selector's rect/text while the menu is open must be \
             unaffected by labels too"
        );
    }

    /// T108/F31.3: with a label longer than any drive letter, the
    /// highlighted entry is painted whole (one row, no `…`), in `on_accent`
    /// on `accent`, inside the popup's own frame rect, in every built-in
    /// theme - checked two frames after the answer arrives, matching the
    /// task's own wording.
    #[test]
    fn long_label_highlighted_entry_is_on_accent_in_every_theme() {
        const LONG_LABEL: &str = "A Very Long Volume Label Indeed For Testing No Wrap";
        for (name, _colors) in crate::theme::BUILTIN_THEMES {
            let dir = tempfile::tempdir().unwrap();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let long_label = LONG_LABEL.to_string();
            let lookup: LabelLookup = Arc::new(move |root: &Path| {
                calls.lock().expect("calls").push(root.to_path_buf());
                let text = root.to_str().unwrap_or("").to_ascii_uppercase();
                if text == "C:\\" {
                    Some(long_label.clone())
                } else {
                    None
                }
            });
            let mut app = app_with_labels(dir.path(), DriveSelector::Combo, lookup);
            app.state.settings.theme.active = name.to_string();
            let ctx = egui::Context::default();

            open_menu(&ctx, &mut app, Side::Left, SIZE);
            settle_until(&ctx, &mut app, SIZE, Duration::from_secs(5), |app| {
                app.state
                    .drive_menu
                    .as_ref()
                    .expect("menu open")
                    .labels
                    .first()
                    .cloned()
                    .flatten()
                    .is_some()
            });
            // Two frames after the answer: the label's own text and geometry
            // (no extra sizing pass is needed for either, 5.18 "Drawing").
            settle(&ctx, &mut app, SIZE, 1);
            let out = settle(&ctx, &mut app, SIZE, 1);

            let expected_text = format!("C: {LONG_LABEL}");
            let text = popup_texts_named(&ctx, &out.shapes, Side::Left, &expected_text)
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("the long label should be painted whole, for {name:?}"));
            assert_eq!(
                text.galley.rows.len(),
                1,
                "one row, never wrapped, for {name:?}"
            );
            // T108 cleanup (3rd T109 fix round): egui adds the `…` during
            // layout, never into `job.text` itself, so a `job.text.contains
            // ('…')` check here is vacuous - it can never fail regardless of
            // whether truncation actually happened. `Galley::elided` is
            // the field egui itself sets when layout truncates, so that's
            // what actually proves "no truncation".
            assert!(!text.galley.elided, "no truncation, for {name:?}");
            let area = popup_area(&ctx, Side::Left);
            assert!(
                area.contains_rect(painted_rect(text)),
                "the label stays inside the popup's own frame rect for {name:?}"
            );

            // egui's own "selected" fill/text colour fades in over several
            // frames once a widget is first painted (the same transition
            // `the_highlighted_entry_is_on_accent_over_accent` above settles
            // well past before reading colours) - continue settling before
            // checking `on_accent`/`accent`, which is a separate claim from
            // the "two frames" one just checked above.
            let settled = settle(&ctx, &mut app, SIZE, 30);
            let palette = palette::Palette::from(&app.state.current_theme());
            let settled_text = popup_texts_named(&ctx, &settled.shapes, Side::Left, &expected_text)
                .into_iter()
                .next()
                .unwrap_or_else(|| {
                    panic!("the long label should still be painted once settled, for {name:?}")
                });
            let color = settled_text
                .override_text_color
                .unwrap_or(settled_text.fallback_color);
            assert_eq!(color, palette.on_accent, "on_accent for {name:?}");
            let (_, fill) = tightest_rect_containing(&settled.shapes, painted_rect(settled_text))
                .expect("the highlighted entry's fill should be painted");
            assert_eq!(fill, palette.accent, "over accent for {name:?}");
        }
    }

    /// Opens `gate`, as [`crate::fs::volume::tests`]'s own `open_gate` does
    /// for its lookup tests.
    fn open_gate(gate: &Arc<(Mutex<bool>, Condvar)>) {
        let (is_open, condvar) = &**gate;
        *is_open.lock().expect("gate") = true;
        condvar.notify_all();
    }

    /// F31.9's own last worked example: a fake lookup that answers `C:\`
    /// with `Windows` the first time it is called, then blocks on `gate`
    /// and answers `Win11` every time after - so a second `refresh` (a
    /// reopened menu, here) starts a lookup for a *new* answer while the
    /// earlier one is still the entry's only stored answer.
    #[test]
    fn a_newly_gated_answer_for_c_keeps_the_earlier_one_until_released() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let lookup: LabelLookup = {
            let calls = calls.clone();
            let gate = gate.clone();
            Arc::new(move |root: &Path| {
                let text = root.to_str().unwrap_or("").to_ascii_uppercase();
                if text != "C:\\" {
                    return None;
                }
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Some("Windows".to_string());
                }
                let (is_open, condvar) = &*gate;
                let mut open = is_open.lock().expect("gate");
                while !*open {
                    open = condvar.wait(open).expect("gate wait");
                }
                Some("Win11".to_string())
            })
        };
        let mut app = app_with_labels(dir.path(), DriveSelector::Combo, lookup);
        let ctx = egui::Context::default();

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        settle_until(&ctx, &mut app, SIZE, Duration::from_secs(5), |app| {
            app.state
                .drive_menu
                .as_ref()
                .expect("menu open")
                .labels
                .first()
                .cloned()
                .flatten()
                .as_deref()
                == Some("Windows")
        });

        // Close and reopen: a second lookup for C: starts, gated to answer
        // Win11 - but the entry must keep showing the earlier answer,
        // Windows, until that gate is released.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(app.state.drive_menu.is_none(), "sanity: Esc closed it");
        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 5);
        assert_eq!(
            app.state
                .drive_menu
                .as_ref()
                .expect("menu reopened")
                .labels
                .first()
                .cloned()
                .flatten(),
            Some("Windows".to_string()),
            "the earlier answer is kept while the new one is gated"
        );
        assert!(
            popup_texts_named(&ctx, &out.shapes, Side::Left, "C: Win11").is_empty(),
            "Win11 must not be shown before the gate is released"
        );

        open_gate(&gate);
        // No further input is needed beyond polling: the same real frames
        // this test already runs with no events drain `poll_volume_labels`.
        settle_until(&ctx, &mut app, SIZE, Duration::from_secs(5), |app| {
            app.state
                .drive_menu
                .as_ref()
                .expect("menu open")
                .labels
                .first()
                .cloned()
                .flatten()
                .as_deref()
                == Some("Win11")
        });
    }

    /// F31.9's own last-line example: in buttons mode, the popup is at
    /// least as wide as its widest entry (`E: Backup`, F31.9's own example)
    /// plus that entry's own padding.
    #[test]
    fn buttons_mode_popup_is_at_least_as_wide_as_its_widest_entry_plus_padding() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        // Pre-opened: nothing blocks, so every answer lands at once.
        let gate = Arc::new((Mutex::new(true), Condvar::new()));
        let mut app = app_with_labels(dir.path(), DriveSelector::Buttons, f31_lookup(calls, gate));
        let ctx = egui::Context::default();

        open_menu(&ctx, &mut app, Side::Left, SIZE);
        let out = settle_until(&ctx, &mut app, SIZE, Duration::from_secs(5), |app| {
            app.state
                .drive_menu
                .as_ref()
                .expect("menu open")
                .labels
                .get(2)
                .cloned()
                .flatten()
                .is_some()
        });

        let entry_text = popup_texts_named(&ctx, &out.shapes, Side::Left, "E: Backup")
            .into_iter()
            .next()
            .expect("E: Backup, the widest entry, should be painted");
        // T108 cleanup (3rd T109 fix round): `entry_text`'s own painted
        // width shrinks if its text was truncated - comparing the popup's
        // width against an *already-truncated* width could pass even when
        // truncation incorrectly happened at all, so this must also prove
        // `E: Backup` itself was painted in full, not elided down to
        // something shorter.
        assert!(
            !entry_text.galley.elided,
            "E: Backup, the widest entry, should not have been truncated - \
             a truncated painted width would make the assertion below \
             meaningless"
        );
        let entry_width = painted_rect(entry_text).width();
        let padding = ctx.style_of(ctx.theme()).spacing.button_padding.x;
        let popup_width = popup_area(&ctx, Side::Left).width();

        assert!(
            popup_width >= entry_width + 2.0 * padding - 1.0,
            "the popup ({popup_width} px) should be at least as wide as \
             E: Backup ({entry_width} px) plus its own padding ({padding} px each side)"
        );
    }
}

/// T78 (F24): the bookmark popup's rendering and keyboard/mouse routing,
/// driven through the real `CommanderApp::frame` - the same "real frames,
/// real input events" approach `drive_menu_tests` above uses for its own
/// popup. Every app built here has `settings_location` already pointing at a
/// fresh tempdir (the task's own "settings_location in a tempdir" test-list
/// instruction), even in tests that never save, so a change that *does*
/// save never silently fails for the wrong reason.
#[cfg(test)]
mod bookmark_menu_tests {
    use super::*;
    use crate::app::{AppState, Dialog, Side};
    use crate::panel::PanelState;
    use crate::settings::{DriveSelector, SettingsLocation};

    const SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

    /// [`BOOKMARK_HINT`](panel_view)/[`NO_BOOKMARKS_TEXT`](panel_view)'s own
    /// literals (`ui/panel_view.rs`'s private constants), duplicated here the
    /// same way other test modules duplicate exact expected strings.
    const HINT: &str =
        "Enter: go to folder · Insert: add current folder · Delete: remove · Ctrl+Up/Down: move · Esc: close";
    const NO_BOOKMARKS: &str = "No bookmarks yet.";

    /// A `CommanderApp` with the left panel in `l_dir`, the right panel in
    /// `r_dir`, left active, a fixed `[C:\, D:\]` drive list (so buttons mode
    /// has something to draw) and `settings_location` already pointing at a
    /// fresh tempdir - no bookmarks yet. Returns the settings tempdir (kept
    /// alive) and its location alongside the app.
    fn app_in(
        l_dir: &std::path::Path,
        r_dir: &std::path::Path,
        mode: DriveSelector,
    ) -> (tempfile::TempDir, SettingsLocation, CommanderApp) {
        let settings_dir = tempfile::tempdir().unwrap();
        let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
        let left = PanelState::open(l_dir.to_path_buf()).unwrap();
        let right = PanelState::open(r_dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings_location = Some(loc.clone());
        state.settings.panels.drive_selector = mode;
        state.active = Side::Left;
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        (settings_dir, loc, CommanderApp::new(state))
    }

    /// [`app_in`] plus `l_dir`/`r_dir` already bookmarked, in that order (the
    /// common setup most tests below build on).
    fn app_with_bookmarks(
        l_dir: &std::path::Path,
        r_dir: &std::path::Path,
        mode: DriveSelector,
    ) -> (tempfile::TempDir, SettingsLocation, CommanderApp) {
        let (settings_dir, loc, mut app) = app_in(l_dir, r_dir, mode);
        app.state
            .settings
            .bookmarks
            .paths
            .push(l_dir.display().to_string());
        app.state
            .settings
            .bookmarks
            .paths
            .push(r_dir.display().to_string());
        (settings_dir, loc, app)
    }

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A primary-button press and release at `pos`, as one frame's events.
    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        [true, false]
            .into_iter()
            .map(|pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
    }

    /// One whole frame of `app` with `events`, at `size`.
    fn frame(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// `passes` whole frames with no input, returning the last one's output.
    fn settle(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        size: egui::Vec2,
        passes: usize,
    ) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..passes {
            last = Some(frame(ctx, app, Vec::new(), size));
        }
        last.expect("at least one pass")
    }

    /// Like [`frame`], but with `RawInput::time` set explicitly to `time`
    /// instead of left for egui to derive from the real wall clock (`frame`/
    /// `settle` above never set it at all). Needed so a `scroll_to_me`
    /// animation (`ScrollAnimation::default()`'s own bounded duration)
    /// reliably runs - and, just as importantly, reliably *fails to
    /// complete* when it must not - within a fixed, known number of test
    /// passes, the same reason `panel_view.rs`'s own `drive_menu_lets_a_
    /// manual_wheel_scroll_stick_until_the_highlight_changes` advances
    /// simulated time explicitly rather than relying on however much real
    /// time a test happens to take to run.
    fn frame_timed(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
        size: egui::Vec2,
        time: f64,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// A vertical mouse-wheel scroll of `delta_y`, with the pointer at `pos`
    /// (a wheel event only scrolls whatever is under the pointer), as one
    /// frame's events - mirrors `panel_view.rs`'s own drive-menu scroll test.
    fn wheel_events(pos: egui::Pos2, delta_y: f32) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, delta_y),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// Ctrl+D as one frame's events.
    fn open_popup(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        frame(
            ctx,
            app,
            vec![key_press(egui::Key::D, egui::Modifiers::CTRL)],
            size,
        )
    }

    fn popup_open(app: &CommanderApp) -> bool {
        app.state.bookmark_menu.is_some()
    }

    fn highlighted(app: &CommanderApp) -> usize {
        app.state
            .bookmark_menu
            .as_ref()
            .expect("the bookmark popup should be open")
            .highlighted
    }

    /// Gives the command-line field focus: settles one frame so the field
    /// exists, then requests focus and runs a frame that holds it.
    fn focus_command_line(ctx: &egui::Context, app: &mut CommanderApp) {
        settle(ctx, app, SIZE, 1);
        ctx.memory_mut(|m| m.request_focus(command_line::command_line_id()));
        settle(ctx, app, SIZE, 1);
        assert!(
            ctx.memory(|m| m.has_focus(command_line::command_line_id())),
            "sanity: the command-line field should have focus"
        );
    }

    fn collect_text_shapes<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text_shape) => out.push(text_shape),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect_text_shapes(s, out)),
            _ => {}
        }
    }

    /// Every painted text shape, in paint order.
    fn text_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::epaint::TextShape> {
        let mut out = Vec::new();
        for clipped in shapes {
            collect_text_shapes(&clipped.shape, &mut out);
        }
        out
    }

    /// The painted rect of a text shape.
    fn painted_rect(text: &egui::epaint::TextShape) -> egui::Rect {
        egui::Rect::from_min_size(text.pos, text.galley.size())
    }

    /// The painted text shapes whose text is exactly `name`, in paint order.
    fn texts_named<'a>(
        shapes: &'a [egui::epaint::ClippedShape],
        name: &str,
    ) -> Vec<&'a egui::epaint::TextShape> {
        text_shapes(shapes)
            .into_iter()
            .filter(|t| t.galley.job.text == name)
            .collect()
    }

    /// The smallest painted `Shape::Rect` containing `inner`, with its fill.
    fn tightest_rect_containing(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<(egui::Rect, egui::Color32)> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            best: &mut Option<(egui::Rect, egui::Color32)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.contains_rect(inner)
                        && best.is_none_or(|(b, _)| candidate.area() < b.area())
                    {
                        *best = Some((candidate, rect_shape.fill));
                    }
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, inner, best)),
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    /// Every painted rect: each `Shape::Rect`'s rect and each text's painted
    /// rect.
    fn painted_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push(rect_shape.rect),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut rects: Vec<egui::Rect> =
            text_shapes(shapes).into_iter().map(painted_rect).collect();
        for clipped in shapes {
            walk(&clipped.shape, &mut rects);
        }
        rects
    }

    fn assert_close(actual: egui::Pos2, expected: egui::Pos2, what: &str) {
        assert!(
            (actual.x - expected.x).abs() <= 1.0 && (actual.y - expected.y).abs() <= 1.0,
            "{what}: expected about {expected:?} (within 1px), got {actual:?}"
        );
    }

    /// The painted popup `Area` rect for `side`.
    fn popup_area(ctx: &egui::Context, side: Side) -> egui::Rect {
        let id = egui::Id::new(match side {
            Side::Left => "bookmark_menu_left",
            Side::Right => "bookmark_menu_right",
        });
        ctx.memory(|m| m.area_rect(id))
            .expect("the popup should have been drawn")
    }

    /// The painted text shapes named `name` that lie inside `side`'s popup.
    fn popup_texts_named<'a>(
        ctx: &egui::Context,
        shapes: &'a [egui::epaint::ClippedShape],
        side: Side,
        name: &str,
    ) -> Vec<&'a egui::epaint::TextShape> {
        let area = popup_area(ctx, side);
        texts_named(shapes, name)
            .into_iter()
            .filter(|t| area.contains_rect(painted_rect(t)))
            .collect()
    }

    /// Every rect filled with exactly `fill` (walking into `Shape::Vec`
    /// nesting) - used to find each panel's own table area (F19.5/F9.1's
    /// `list_background` fill, painted once per side).
    fn rects_filled_with(
        shapes: &[egui::epaint::ClippedShape],
        fill: egui::Color32,
    ) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, fill: egui::Color32, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) if rect_shape.fill == fill => {
                    out.push(rect_shape.rect);
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, fill, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, fill, &mut out);
        }
        out
    }

    /// `side`'s own table area rect (sorted left to right, since the left
    /// panel's table area is always to the left of the right panel's).
    fn table_area_rect(
        shapes: &[egui::epaint::ClippedShape],
        list_background: egui::Color32,
        side: Side,
    ) -> egui::Rect {
        let mut rects = rects_filled_with(shapes, list_background);
        rects.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(
            rects.len(),
            2,
            "both panels' table areas should be painted, got {rects:?}"
        );
        match side {
            Side::Left => rects[0],
            Side::Right => rects[1],
        }
    }

    // ---- keys ----

    #[test]
    fn ctrl_d_opens_the_popup_and_leaves_search_none() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        open_popup(&ctx, &mut app, SIZE);

        assert!(popup_open(&app), "Ctrl+D should open the bookmark popup");
        assert!(
            app.state.search.is_none(),
            "Ctrl+D must never start a quick search"
        );
    }

    #[test]
    fn ctrl_d_with_a_search_open_closes_the_search_and_opens_the_popup() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.dispatch(Command::QuickSearchType('a'));
        assert!(app.state.search.is_some(), "sanity: the search is open");

        open_popup(&ctx, &mut app, SIZE);

        assert!(
            app.state.search.is_none(),
            "the popup's command closes the search (F8.11)"
        );
        assert!(popup_open(&app));
    }

    #[test]
    fn ctrl_d_does_nothing_with_the_drive_menu_open_and_alt_f1_does_nothing_with_the_popup_open() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
            SIZE,
        );
        assert!(
            app.state.drive_menu.is_some(),
            "sanity: the drive menu is open"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::D, egui::Modifiers::CTRL)],
            SIZE,
        );
        assert!(
            app.state.bookmark_menu.is_none(),
            "Ctrl+D must do nothing while the drive menu is open (F20.3)"
        );
        assert!(app.state.drive_menu.is_some(), "the drive menu stays open");

        // Close the drive menu (Alt+F1 again), then open the popup for real.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
            SIZE,
        );
        assert!(
            app.state.drive_menu.is_none(),
            "sanity: the drive menu closed"
        );
        open_popup(&ctx, &mut app, SIZE);
        assert!(popup_open(&app), "sanity: the popup is now open");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
            SIZE,
        );
        assert!(
            popup_open(&app),
            "Alt+F1 must do nothing while the popup is open (F24.3)"
        );
        assert!(
            app.state.drive_menu.is_none(),
            "and must not open the drive menu"
        );
    }

    #[test]
    fn ctrl_d_does_not_open_the_popup_while_the_path_field_has_focus() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        let shown = app.state.display_path(&app.state.left.path);

        let out = settle(&ctx, &mut app, SIZE, 1);
        let label_rect = texts_named(&out.shapes, &shown)
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("the path label should be painted");
        frame(&ctx, &mut app, click_events(label_rect.center()), SIZE);
        settle(&ctx, &mut app, SIZE, 1);
        assert!(
            ctx.memory(|m| m.has_focus(panel_view::path_edit_id(Side::Left))),
            "sanity: the path field should have focus"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::D, egui::Modifiers::CTRL)],
            SIZE,
        );

        assert!(
            app.state.bookmark_menu.is_none(),
            "Ctrl+D must go to the path field and do nothing else (F24.1)"
        );
    }

    // ---- command line ----

    #[test]
    fn command_line_focused_ctrl_d_opens_the_popup() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);

        open_popup(&ctx, &mut app, SIZE);

        assert!(popup_open(&app));
        assert_eq!(app.state.command_line, "dir", "the field keeps its text");
        assert!(
            ctx.memory(|m| m.has_focus(command_line::command_line_id())),
            "the field keeps its focus (F24.1)"
        );
    }

    #[test]
    fn command_line_focused_arrow_down_moves_the_highlight_only() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);
        open_popup(&ctx, &mut app, SIZE);
        let cursor_before = app.state.left.cursor;

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );

        assert_eq!(highlighted(&app), 1, "ArrowDown moves the popup highlight");
        assert_eq!(
            app.state.command_line, "dir",
            "the field's text is unchanged"
        );
        assert_eq!(
            app.state.left.cursor, cursor_before,
            "the panel cursor is unchanged"
        );
    }

    #[test]
    fn command_line_focused_escape_closes_the_popup_and_keeps_the_field() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "dir".to_string();
        focus_command_line(&ctx, &mut app);
        open_popup(&ctx, &mut app, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(app.state.bookmark_menu.is_none(), "Esc closes the popup");
        assert!(ctx.memory(|m| m.has_focus(command_line::command_line_id())));
        assert_eq!(app.state.command_line, "dir");
    }

    // ---- while the popup is open ----

    #[test]
    fn a_text_event_does_not_reach_the_command_line() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![egui::Event::Text("x".to_string())],
            SIZE,
        );

        assert!(
            app.state.command_line.is_empty(),
            "typed text must not start the field"
        );
        assert!(popup_open(&app));
    }

    #[test]
    fn space_does_not_mark_and_f7_opens_no_dialog() {
        let l_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(l_dir.path().join("a.txt")).unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Space, egui::Modifiers::NONE)],
            SIZE,
        );
        let marked = (0..app.state.left.entries.len()).any(|i| app.state.left.is_marked(i));
        assert!(
            !marked,
            "Space must not mark anything while the popup is open"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F7, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(
            app.state.dialog.is_none(),
            "F7 must not open the mkdir dialog while the popup is open"
        );
    }

    #[test]
    fn insert_adds_the_current_folder_and_ctrl_up_moves_it() {
        let l_dir = tempfile::tempdir().unwrap();
        let sub = l_dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.left = PanelState::open(sub.clone()).unwrap();
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        assert_eq!(app.state.settings.bookmarks.paths.len(), 2, "sanity");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Insert, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(
            highlighted(&app),
            2,
            "the new bookmark is appended and highlighted"
        );
        assert_eq!(
            app.state.settings.bookmarks.paths,
            vec![
                l_dir.path().display().to_string(),
                r_dir.path().display().to_string(),
                sub.display().to_string(),
            ]
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::CTRL)],
            SIZE,
        );
        assert_eq!(highlighted(&app), 1, "Ctrl+Up moves it up one place");
        assert_eq!(
            app.state.settings.bookmarks.paths,
            vec![
                l_dir.path().display().to_string(),
                sub.display().to_string(),
                r_dir.path().display().to_string(),
            ]
        );
    }

    #[test]
    fn down_then_enter_jumps_to_the_highlighted_bookmark() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        assert_eq!(highlighted(&app), 0, "sanity: l_dir itself is highlighted");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(app.state.bookmark_menu.is_none());
        assert_eq!(app.state.left.path, r_dir.path().to_path_buf());
    }

    // ---- rendering ----

    fn popup_top_left_and_width_match_the_table_area(mode: DriveSelector, side: Side) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_with_bookmarks(l_dir.path(), r_dir.path(), mode);
        app.state.active = side;
        let ctx = egui::Context::default();
        let palette = palette::Palette::from(&app.state.current_theme());

        let closed = settle(&ctx, &mut app, SIZE, 3);
        let table = table_area_rect(&closed.shapes, palette.list_background, side);

        open_popup(&ctx, &mut app, SIZE);
        settle(&ctx, &mut app, SIZE, 2);

        let area = popup_area(&ctx, side);
        assert_close(area.left_top(), table.left_top(), "popup top-left corner");
        assert!(
            (area.width() - table.width()).abs() <= 1.0,
            "popup width {} vs table area width {}",
            area.width(),
            table.width()
        );
    }

    #[test]
    fn combo_mode_left_popup_matches_the_table_area() {
        popup_top_left_and_width_match_the_table_area(DriveSelector::Combo, Side::Left);
    }

    #[test]
    fn combo_mode_right_popup_matches_the_table_area() {
        popup_top_left_and_width_match_the_table_area(DriveSelector::Combo, Side::Right);
    }

    #[test]
    fn buttons_mode_left_popup_matches_the_table_area() {
        popup_top_left_and_width_match_the_table_area(DriveSelector::Buttons, Side::Left);
    }

    #[test]
    fn buttons_mode_right_popup_matches_the_table_area() {
        popup_top_left_and_width_match_the_table_area(DriveSelector::Buttons, Side::Right);
    }

    fn the_popup_lists_the_bookmarks_in_order(mode: DriveSelector, side: Side) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_with_bookmarks(l_dir.path(), r_dir.path(), mode);
        app.state.active = side;
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 3);

        let l_text = l_dir.path().display().to_string();
        let r_text = r_dir.path().display().to_string();
        let l_rect = popup_texts_named(&ctx, &out.shapes, side, &l_text)
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("l_dir's bookmark should be painted");
        let r_rect = popup_texts_named(&ctx, &out.shapes, side, &r_text)
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("r_dir's bookmark should be painted");
        assert!(
            l_rect.top() < r_rect.top(),
            "bookmarks should be listed in their saved order"
        );
    }

    #[test]
    fn combo_mode_left_the_popup_lists_the_bookmarks_in_order() {
        the_popup_lists_the_bookmarks_in_order(DriveSelector::Combo, Side::Left);
    }

    #[test]
    fn combo_mode_right_the_popup_lists_the_bookmarks_in_order() {
        the_popup_lists_the_bookmarks_in_order(DriveSelector::Combo, Side::Right);
    }

    #[test]
    fn buttons_mode_left_the_popup_lists_the_bookmarks_in_order() {
        the_popup_lists_the_bookmarks_in_order(DriveSelector::Buttons, Side::Left);
    }

    #[test]
    fn buttons_mode_right_the_popup_lists_the_bookmarks_in_order() {
        the_popup_lists_the_bookmarks_in_order(DriveSelector::Buttons, Side::Right);
    }

    fn the_highlighted_entry_is_on_accent_over_accent(mode: DriveSelector, side: Side) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_with_bookmarks(l_dir.path(), r_dir.path(), mode);
        app.state.active = side;
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        // Down highlights r_dir's entry (l_dir's own is highlighted first).
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 30);
        let palette = palette::Palette::from(&app.state.current_theme());
        let r_text = r_dir.path().display().to_string();
        let text = popup_texts_named(&ctx, &out.shapes, side, &r_text)
            .into_iter()
            .next()
            .expect("the highlighted entry should be painted");

        let color = text.override_text_color.unwrap_or(text.fallback_color);
        assert_eq!(
            color, palette.on_accent,
            "the highlighted label is on_accent"
        );
        let (_, fill) = tightest_rect_containing(&out.shapes, painted_rect(text))
            .expect("the highlighted entry's fill should be painted");
        assert_eq!(fill, palette.accent, "over accent");
    }

    #[test]
    fn combo_mode_left_the_highlighted_entry_is_on_accent_over_accent() {
        the_highlighted_entry_is_on_accent_over_accent(DriveSelector::Combo, Side::Left);
    }

    #[test]
    fn combo_mode_right_the_highlighted_entry_is_on_accent_over_accent() {
        the_highlighted_entry_is_on_accent_over_accent(DriveSelector::Combo, Side::Right);
    }

    #[test]
    fn buttons_mode_left_the_highlighted_entry_is_on_accent_over_accent() {
        the_highlighted_entry_is_on_accent_over_accent(DriveSelector::Buttons, Side::Left);
    }

    #[test]
    fn buttons_mode_right_the_highlighted_entry_is_on_accent_over_accent() {
        the_highlighted_entry_is_on_accent_over_accent(DriveSelector::Buttons, Side::Right);
    }

    fn the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text(
        mode: DriveSelector,
        side: Side,
    ) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_in(l_dir.path(), r_dir.path(), mode);
        app.state.active = side;
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 3);

        assert!(
            !popup_texts_named(&ctx, &out.shapes, side, HINT).is_empty(),
            "the hint line should be visible"
        );
        assert!(
            !popup_texts_named(&ctx, &out.shapes, side, NO_BOOKMARKS).is_empty(),
            "'No bookmarks yet.' should be visible with no bookmarks"
        );
    }

    #[test]
    fn combo_mode_left_the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text() {
        the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text(
            DriveSelector::Combo,
            Side::Left,
        );
    }

    #[test]
    fn combo_mode_right_the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text() {
        the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text(
            DriveSelector::Combo,
            Side::Right,
        );
    }

    #[test]
    fn buttons_mode_left_the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text() {
        the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text(
            DriveSelector::Buttons,
            Side::Left,
        );
    }

    #[test]
    fn buttons_mode_right_the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text() {
        the_hint_line_is_visible_and_with_no_bookmarks_so_is_the_empty_text(
            DriveSelector::Buttons,
            Side::Right,
        );
    }

    fn after_a_failed_save_the_error_line_is_visible(mode: DriveSelector, side: Side) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(l_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(r_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings_location = None; // F6.9: no settings location configured
        state.settings.panels.drive_selector = mode;
        state.active = side;
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        let mut app = CommanderApp::new(state);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Insert, egui::Modifiers::NONE)],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 3);

        let expected = "Bookmarks could not be saved: no settings file location is configured";
        let text = popup_texts_named(&ctx, &out.shapes, side, expected)
            .into_iter()
            .next()
            .expect("the error line should be visible");
        let palette = palette::Palette::from(&app.state.current_theme());
        // An ordinary `Label` (unlike a `selectable_label`) bakes its real
        // colour straight into the galley's own section format at layout
        // time, rather than relying on `TextShape::override_text_color`/
        // `fallback_color` (`ui/dialogs.rs`'s own `painted_text_color`, and
        // its doc comment on why `ui::bookmark_menu_tests`' sibling
        // `..._on_accent_over_accent` tests must read the *other* way for a
        // `selectable_label`).
        let color = text
            .galley
            .job
            .sections
            .first()
            .map(|s| s.format.color)
            .expect("the error line should have at least one formatted section");
        assert_eq!(color, palette.error_text);
    }

    #[test]
    fn combo_mode_left_after_a_failed_save_the_error_line_is_visible() {
        after_a_failed_save_the_error_line_is_visible(DriveSelector::Combo, Side::Left);
    }

    #[test]
    fn combo_mode_right_after_a_failed_save_the_error_line_is_visible() {
        after_a_failed_save_the_error_line_is_visible(DriveSelector::Combo, Side::Right);
    }

    #[test]
    fn buttons_mode_left_after_a_failed_save_the_error_line_is_visible() {
        after_a_failed_save_the_error_line_is_visible(DriveSelector::Buttons, Side::Left);
    }

    #[test]
    fn buttons_mode_right_after_a_failed_save_the_error_line_is_visible() {
        after_a_failed_save_the_error_line_is_visible(DriveSelector::Buttons, Side::Right);
    }

    fn a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name(
        mode: DriveSelector,
        side: Side,
    ) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_in(l_dir.path(), r_dir.path(), mode);
        app.state.active = side;
        let long_path =
            r"C:\aaaaaaaaaa\bbbbbbbbbb\cccccccccc\dddddddddd\eeeeeeeeee\lastfolder".to_string();
        app.state.settings.bookmarks.paths.push(long_path);
        let ctx = egui::Context::default();
        // A narrow window, so the popup's own width cannot fit the long path.
        let size = egui::vec2(500.0, 400.0);
        open_popup(&ctx, &mut app, size);
        let out = settle(&ctx, &mut app, size, 3);

        let area = popup_area(&ctx, side);
        let candidates: Vec<String> = text_shapes(&out.shapes)
            .into_iter()
            .filter(|t| area.contains_rect(painted_rect(t)))
            .map(|t| t.galley.job.text.clone())
            .collect();
        assert!(
            candidates
                .iter()
                .any(|t| t.starts_with('…') && t.ends_with("lastfolder")),
            "expected a row starting with … and ending with lastfolder, got {candidates:?}"
        );
    }

    #[test]
    fn combo_mode_left_a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name() {
        a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name(
            DriveSelector::Combo,
            Side::Left,
        );
    }

    #[test]
    fn combo_mode_right_a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name() {
        a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name(
            DriveSelector::Combo,
            Side::Right,
        );
    }

    #[test]
    fn buttons_mode_left_a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name() {
        a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name(
            DriveSelector::Buttons,
            Side::Left,
        );
    }

    #[test]
    fn buttons_mode_right_a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name() {
        a_long_path_is_elided_with_a_leading_ellipsis_and_its_last_folder_name(
            DriveSelector::Buttons,
            Side::Right,
        );
    }

    /// Review finding (T78, MAJOR): a path whose unwrapped width lands in the
    /// "near miss" band between the row's bare `available_width` and the
    /// narrower width a `selectable_label`'s `Button` actually wraps text at
    /// (`available_width - 2 * button_padding.x`, 5.10's own "Bookmark
    /// popup") must still be front-elided, not left to wrap onto a second
    /// line inside the row. Built by growing a probe path one (deliberately
    /// narrower-than-the-band) character at a time and measuring it with the
    /// same `Fonts` metrics the popup itself lays text out with, rather than
    /// guessing a fixed string that might stop being a near miss if the
    /// default font or spacing ever changes.
    #[test]
    fn a_near_miss_path_elides_instead_of_wrapping_onto_two_lines() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        let palette = palette::Palette::from(&app.state.current_theme());

        // The table area's width, measured with the popup closed - the same
        // width `bookmark_menu_popup` sets its frame's content to
        // (`list_rect.width() - margin.x`, 5.10's "Bookmark popup").
        let closed = settle(&ctx, &mut app, SIZE, 3);
        let table = table_area_rect(&closed.shapes, palette.list_background, Side::Left);
        let style = ctx.style_of(ctx.theme());
        let frame_margin = egui::Frame::popup(&style).total_margin().sum();
        let content_width = (table.width() - frame_margin.x).max(0.0);
        let button_padding = style.spacing.button_padding;
        // `row_width`: the fixed width (post-padding), which is what the
        // `fits` check must be measured against; `content_width`: the bare
        // width the bug used instead. The gap between them is the "near
        // miss" band this test targets.
        let row_width = (content_width - 2.0 * button_padding.x).max(0.0);
        let font_id = egui::TextStyle::Body.resolve(&style);
        let measure = |ctx: &egui::Context, text: &str| {
            ctx.fonts_mut(|f| {
                f.layout_no_wrap(text.to_string(), font_id.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            })
        };

        let dot_width = measure(&ctx, ".");
        assert!(
            dot_width < 2.0 * button_padding.x,
            "sanity: a period ({dot_width}) must be narrower than the padding \
             band itself ({})",
            2.0 * button_padding.x
        );

        // Grow a probe path one period at a time until it first exceeds
        // `row_width`. Since each step is narrower than the band
        // (`content_width - row_width`), the first string that exceeds
        // `row_width` is still at or under `content_width` - exactly the
        // near-miss band the bug mishandled.
        let mut probe = r"C:\".to_string();
        loop {
            probe.push('.');
            assert!(
                probe.len() < 4096,
                "could not find a near-miss width below {content_width}"
            );
            if measure(&ctx, &probe) > row_width {
                break;
            }
        }
        assert!(
            measure(&ctx, &probe) <= content_width,
            "sanity: the probe path should still land inside the near-miss band"
        );

        app.state.settings.bookmarks.paths.push(probe);
        open_popup(&ctx, &mut app, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 3);

        let area = popup_area(&ctx, Side::Left);
        let elided = text_shapes(&out.shapes)
            .into_iter()
            .filter(|t| area.contains_rect(painted_rect(t)))
            .find(|t| t.galley.job.text.starts_with('…'))
            .expect("the near-miss path should be elided, not left to wrap");
        assert_eq!(
            elided.galley.rows.len(),
            1,
            "an elided row must still render on a single line, got {:?}",
            elided.galley.job.text
        );
    }

    fn after_end_the_last_of_40_bookmarks_and_the_hint_are_inside_a_short_window(
        mode: DriveSelector,
    ) {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_in(l_dir.path(), r_dir.path(), mode);
        app.state.settings.bookmarks.paths = (0..40).map(|i| format!(r"C:\bm{i:02}")).collect();
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 300.0);
        open_popup(&ctx, &mut app, size);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
            size,
        );
        let out = settle(&ctx, &mut app, size, 120);

        assert_eq!(highlighted(&app), 39, "End highlights the last bookmark");
        let last = popup_texts_named(&ctx, &out.shapes, Side::Left, r"C:\bm39")
            .into_iter()
            .next()
            .expect("the last bookmark should be listed");
        let rect = painted_rect(last);
        assert!(
            rect.top() >= 0.0 && rect.bottom() <= size.y,
            "the highlighted last entry must be scrolled into the window, got {rect:?}"
        );
        let hint = popup_texts_named(&ctx, &out.shapes, Side::Left, HINT)
            .into_iter()
            .next()
            .expect("the hint line should be visible");
        let hint_rect = painted_rect(hint);
        assert!(
            hint_rect.top() >= 0.0 && hint_rect.bottom() <= size.y,
            "the hint line must stay inside the window, got {hint_rect:?}"
        );
    }

    #[test]
    fn combo_mode_after_end_the_last_of_40_bookmarks_and_the_hint_are_inside_a_short_window() {
        after_end_the_last_of_40_bookmarks_and_the_hint_are_inside_a_short_window(
            DriveSelector::Combo,
        );
    }

    #[test]
    fn buttons_mode_after_end_the_last_of_40_bookmarks_and_the_hint_are_inside_a_short_window() {
        after_end_the_last_of_40_bookmarks_and_the_hint_are_inside_a_short_window(
            DriveSelector::Buttons,
        );
    }

    // ---- mouse ----

    #[test]
    fn a_click_on_a_row_jumps_to_that_bookmark() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let r_text = r_dir.path().display().to_string();
        let rect = popup_texts_named(&ctx, &out.shapes, Side::Left, &r_text)
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("r_dir's row should be painted");

        frame(&ctx, &mut app, click_events(rect.center()), SIZE);

        assert!(app.state.bookmark_menu.is_none());
        assert_eq!(app.state.left.path, r_dir.path().to_path_buf());
    }

    #[test]
    fn a_click_on_a_panel_row_outside_the_popup_closes_it_and_moves_the_cursor() {
        let l_dir = tempfile::tempdir().unwrap();
        for i in 0..20 {
            std::fs::File::create(l_dir.path().join(format!("f{i:02}.txt"))).unwrap();
        }
        std::fs::File::create(l_dir.path().join("target.txt")).unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let row = texts_named(&out.shapes, "target")
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("target.txt should be painted");
        let popup_bottom = popup_area(&ctx, Side::Left).bottom();
        assert!(
            row.top() > popup_bottom,
            "sanity: the clicked row ({row:?}) should be below the popup (bottom {popup_bottom})"
        );
        let row_index = app
            .state
            .left
            .entries
            .iter()
            .position(|e| e.name == "target.txt")
            .expect("target.txt is in the listing");

        // Click well clear of the row's own label text: with no `main.rs`
        // ever having run here to apply the app-wide `selectable_labels =
        // false` style override (`CommanderApp::style_initialized`'s own doc
        // comment), a label built in a headless test context is still
        // click-selectable, and can steal a click aimed at its own text from
        // the row's `Sense::CLICK` region underneath it - the same reason
        // `drive_menu_tests`'s own near-identical test clicks well right of
        // its row's label instead of the label itself.
        frame(
            &ctx,
            &mut app,
            click_events(row.center() + egui::vec2(200.0, 0.0)),
            SIZE,
        );

        assert!(
            app.state.bookmark_menu.is_none(),
            "a click outside the popup closes it (F24.8)"
        );
        assert_eq!(
            app.state.left.cursor, row_index,
            "and the click still moves the cursor"
        );
    }

    #[test]
    fn a_click_on_the_hint_line_keeps_the_popup_open() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let hint_rect = popup_texts_named(&ctx, &out.shapes, Side::Left, HINT)
            .into_iter()
            .next()
            .map(painted_rect)
            .expect("the hint line should be painted");

        frame(&ctx, &mut app, click_events(hint_rect.center()), SIZE);

        assert!(
            popup_open(&app),
            "a click on the hint line must not close the popup"
        );
    }

    // ---- closing ----

    #[test]
    fn a_close_request_with_the_popup_open_opens_the_confirmation_and_clears_it() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup(&ctx, &mut app, SIZE);

        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            ..Default::default()
        };
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(
            matches!(app.state.dialog, Some(Dialog::ConfirmExit { .. })),
            "the close request opens the F17.3 confirmation"
        );
        assert!(app.state.bookmark_menu.is_none(), "and the popup is closed");
    }

    // ---- F19.7 ----

    /// With the popup open, every rect painted with it closed is still
    /// painted at the same place (the popup only adds rects), and the
    /// command-line field is where it was.
    fn assert_rects_unchanged_by_the_popup(mode: DriveSelector) {
        let l_dir = tempfile::tempdir().unwrap();
        std::fs::File::create(l_dir.path().join("a.txt")).unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) = app_with_bookmarks(l_dir.path(), r_dir.path(), mode);
        // F29.1/T99: keeps the command-line row (and so its field) shown, so
        // this can still check it does not move - a non-empty text does not
        // change anything else this test checks.
        app.state.command_line = "x".to_string();
        let ctx = egui::Context::default();

        let closed = settle(&ctx, &mut app, SIZE, 3);
        let field_closed = ctx
            .read_response(command_line::command_line_id())
            .expect("the command-line field should be laid out")
            .rect;

        open_popup(&ctx, &mut app, SIZE);
        let open = settle(&ctx, &mut app, SIZE, 3);
        let field_open = ctx
            .read_response(command_line::command_line_id())
            .expect("the command-line field should be laid out")
            .rect;
        assert_eq!(
            field_closed, field_open,
            "the command-line field does not move"
        );

        let mut open_rects = painted_rects(&open.shapes);
        for rect in painted_rects(&closed.shapes) {
            let at = open_rects
                .iter()
                .position(|r| *r == rect)
                .unwrap_or_else(|| panic!("{rect:?} moved or vanished with the popup open"));
            open_rects.swap_remove(at);
        }
    }

    #[test]
    fn combo_mode_no_rect_moves_when_the_popup_opens() {
        assert_rects_unchanged_by_the_popup(DriveSelector::Combo);
    }

    #[test]
    fn buttons_mode_no_rect_moves_when_the_popup_opens() {
        assert_rects_unchanged_by_the_popup(DriveSelector::Buttons);
    }

    // ---- gap check: resizing the main window while the popup is open ----

    /// T78 gap check: `bookmark_menu_popup` is called afresh every frame
    /// with that frame's own `list_rect` (computed inside the same
    /// `StripBuilder` pass, just like the table itself), so the popup's
    /// anchor/width must track a window resize on the very next frame
    /// rather than staying stuck at the size/position from when it opened.
    #[test]
    fn resizing_the_window_while_open_updates_the_popups_rect_not_just_on_reopen() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_with_bookmarks(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        let palette = palette::Palette::from(&app.state.current_theme());

        open_popup(&ctx, &mut app, SIZE);
        settle(&ctx, &mut app, SIZE, 2);
        let area_before = popup_area(&ctx, Side::Left);

        let bigger = egui::vec2(SIZE.x + 400.0, SIZE.y + 300.0);
        let resized = settle(&ctx, &mut app, bigger, 3);
        assert!(
            popup_open(&app),
            "resizing the window must not close the popup"
        );

        let table = table_area_rect(&resized.shapes, palette.list_background, Side::Left);
        let area_after = popup_area(&ctx, Side::Left);
        assert_close(
            area_after.left_top(),
            table.left_top(),
            "popup top-left corner after resize",
        );
        assert!(
            (area_after.width() - table.width()).abs() <= 1.0,
            "popup width {} vs table area width {} after resize",
            area_after.width(),
            table.width()
        );
        assert_ne!(
            area_after, area_before,
            "sanity: the resize should actually have moved/resized the popup"
        );
    }

    /// MAJOR (code reviewer, T106 round 4): no end-to-end test exercised the
    /// bookmark popup's own `highlight_changed` call site specifically -
    /// reverting it back to an unconditional `scroll_to_me` left the whole
    /// suite green. Mirrors `panel_view.rs`'s own `drive_menu_lets_a_manual_
    /// wheel_scroll_stick_until_the_highlight_changes`, through the real
    /// app, with 40 bookmarks (so the list needs scrolling): a manual wheel
    /// scroll away from the highlighted (last) row must stick even once
    /// idled long enough for `scroll_to_me`'s animation to have completed
    /// had it fired every frame; moving the highlight (Up) must then scroll
    /// it back into view; and closing (Esc) then reopening (Ctrl+D) must
    /// re-scroll to the now-current highlighted row rather than leaving the
    /// scroll area wherever the manual scroll left it.
    #[test]
    fn manual_wheel_scroll_sticks_until_the_highlight_changes_and_reopen_rescrolls() {
        let l_dir = tempfile::tempdir().unwrap();
        let r_dir = tempfile::tempdir().unwrap();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.bookmarks.paths = (0..40).map(|i| format!(r"C:\bm{i:02}")).collect();
        let ctx = egui::Context::default();
        let mut time = 0.0_f64;

        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::D, egui::Modifiers::CTRL)],
            SIZE,
            time,
        );
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::End, egui::Modifiers::NONE)],
            SIZE,
            time,
        );
        for _ in 0..30 {
            time += 0.05;
            frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        assert_eq!(highlighted(&app), 39, "sanity: End highlights the last");
        let area = popup_area(&ctx, Side::Left);

        // Manually scroll away, with the highlight left unchanged throughout.
        for _ in 0..10 {
            time += 0.05;
            frame_timed(
                &ctx,
                &mut app,
                wheel_events(area.center(), 400.0),
                SIZE,
                time,
            );
        }

        // Idle, long enough for `ScrollAnimation::default()`'s own bounded
        // duration to fully resolve if `scroll_to_me` fired every one of
        // these frames (the bug) - it must not.
        let mut out = egui::FullOutput::default();
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        let last_visible = texts_named(&out.shapes, r"C:\bm39")
            .into_iter()
            .map(painted_rect)
            .next()
            .is_some_and(|r| area.intersects(r));
        assert!(
            !last_visible,
            "a manual mouse-wheel scroll, with the highlight unchanged, \
             should stick even after the wheel stops and the popup idles"
        );

        // Now actually move the highlight - the gating must not suppress
        // this genuine, intended scroll.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            SIZE,
            time,
        );
        assert_eq!(highlighted(&app), 38);
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        let row38 = texts_named(&out.shapes, r"C:\bm38")
            .into_iter()
            .map(painted_rect)
            .next()
            .expect("the newly highlighted row should be painted");
        assert!(
            area.intersects(row38),
            "moving the highlight should scroll it into view: area \
             {area:?}, row {row38:?}"
        );

        // Esc closes the popup, scrolled away from where it would land if
        // reopened.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
            time,
        );
        assert!(!popup_open(&app), "sanity: Esc closed the popup");

        // Reopening must re-scroll to the (now current) highlighted row -
        // index 0 again, since neither local tempdir is a bookmark - not
        // leave the scroll area wherever the manual scroll left it before
        // closing.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::D, egui::Modifiers::CTRL)],
            SIZE,
            time,
        );
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        assert_eq!(highlighted(&app), 0, "sanity: back to the first entry");
        let area = popup_area(&ctx, Side::Left);
        let row0 = texts_named(&out.shapes, r"C:\bm00")
            .into_iter()
            .map(painted_rect)
            .next()
            .expect("the first bookmark should be painted after reopening");
        assert!(
            area.intersects(row0),
            "reopening must re-scroll to the current highlighted row, not a \
             stale scroll position left over from before it closed: area \
             {area:?}, row {row0:?}"
        );
    }
}

/// T71 (F23.2): the editable path header, driven through the real
/// `CommanderApp::frame` - `handle_keyboard`'s new step, `AppState::
/// begin_path_edit`/`confirm_path_edit`/`cancel_path_edit`, and `ui/
/// panel_view.rs`'s field - the same "real frames, real input events"
/// approach `drive_menu_tests` above uses for its own popup. Only plain
/// local tempdirs are needed here: the UNC/share side of `confirm_path_edit`
/// (reusing `open_typed_path`'s own credentials flow) is already covered,
/// with the fake net backend, by `tests/app.rs`'s `confirm_path_edit_with_an_
/// unmounted_unc_share_opens_it_like_cd`; this module is only about the
/// click/keyboard wiring around it.
#[cfg(test)]
mod path_edit_tests {
    use super::*;
    use crate::app::{AppState, QuickSearch, SearchStatus, Side};
    use crate::panel::PanelState;

    const SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

    /// A `CommanderApp` with both panels on `dir` (plain local tempdirs).
    fn app_in(dir: &std::path::Path) -> CommanderApp {
        let left = PanelState::open(dir.to_path_buf()).unwrap();
        let right = PanelState::open(dir.to_path_buf()).unwrap();
        CommanderApp::new(AppState::new(left, right))
    }

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A primary-button press and release at `pos`, as one frame's events.
    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        [true, false]
            .into_iter()
            .map(|pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
    }

    /// One whole frame of `app` with `events`.
    fn frame(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// `passes` whole frames with no input, returning the last one's output.
    fn settle(ctx: &egui::Context, app: &mut CommanderApp, passes: usize) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..passes {
            last = Some(frame(ctx, app, Vec::new()));
        }
        last.expect("at least one pass")
    }

    /// The screen-space rect of the first `Shape::Text` shape (walking into
    /// `Shape::Vec` nesting) whose text is exactly `text`, or `None`.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Clicks `dir`'s left panel's path label (found by its own painted
    /// text), then settles one more frame so the field itself is actually
    /// built (`ui/panel_view.rs::path_header_shown`) for the first time.
    /// This click handler already primes the field's focus and selection
    /// one frame earlier, synchronously, the instant `AppState::
    /// begin_path_edit` opens the edit (`panel_view::prime_path_edit_focus`'s
    /// own doc comment - post-T71 review finding 2), so this one settle
    /// pass is already the field's first *focused* paint, not merely its
    /// first visible one - see `typing_on_the_fields_very_first_painted_
    /// frame_is_not_lost` below for the regression this fixed.
    fn open_left_path_edit(dir: &std::path::Path) -> (egui::Context, CommanderApp) {
        let ctx = egui::Context::default();
        let mut app = app_in(dir);
        let shown = app.state.display_path(&app.state.left.path);

        let out = settle(&ctx, &mut app, 1);
        let label_rect = text_rect(&out.shapes, &shown).expect("the path label should be painted");

        frame(&ctx, &mut app, click_events(label_rect.center()));
        assert_eq!(
            app.state.path_edit.as_ref().map(|edit| edit.side),
            Some(Side::Left),
            "sanity: the click should have opened the left path edit"
        );

        settle(&ctx, &mut app, 1);
        assert!(
            ctx.memory(|m| m.has_focus(panel_view::path_edit_id(Side::Left))),
            "sanity: the field should be focused by now"
        );
        (ctx, app)
    }

    /// Post-T71 review finding 2: a keystroke that arrives on the field's
    /// very first *painted* frame (the frame right after the click that
    /// opened it, since that click's own frame only computes `path_clicked`
    /// and runs `begin_path_edit` *after* drawing - the field isn't built
    /// until the next frame) must reach the field itself, not
    /// `handle_panel_keyboard`. Before the fix, `handle_keyboard` ran (and
    /// routed this frame's events) *before* `ui/panel_view.rs::
    /// path_header_shown` ever built the field and requested its focus, so
    /// this exact frame's keystroke fell through to the panel keymap
    /// instead and was lost to the field - `panel_view::
    /// prime_path_edit_focus`, called synchronously from the click handler
    /// itself (one frame earlier than the field is ever built), is what
    /// closes that gap. Deliberately does *not* go through
    /// `open_left_path_edit` (which already settles an extra frame before
    /// returning, past the exact frame this test needs to probe).
    #[test]
    fn typing_on_the_fields_very_first_painted_frame_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = app_in(dir.path());
        let shown = app.state.display_path(&app.state.left.path);

        let out = settle(&ctx, &mut app, 1);
        let label_rect = text_rect(&out.shapes, &shown).expect("the path label should be painted");

        // The click's own frame: opens the edit, but the field itself is
        // not drawn until the next frame.
        frame(&ctx, &mut app, click_events(label_rect.center()));
        assert_eq!(
            app.state.path_edit.as_ref().map(|edit| edit.side),
            Some(Side::Left),
            "sanity: the click should have opened the left path edit"
        );

        // The field's very first painted frame - with a keystroke in the
        // very same frame, not a separate one after it.
        frame(&ctx, &mut app, vec![egui::Event::Text("z".to_string())]);

        assert_eq!(
            app.state.path_edit.as_ref().map(|edit| edit.text.as_str()),
            Some("z"),
            "the keystroke on the field's first painted frame must reach \
             the field (replacing its select-all'd text), not the panel \
             keymap (which would have started a quick search instead)"
        );
        assert!(
            app.state.search.is_none(),
            "sanity: the keystroke must not have been misrouted into a \
             quick search"
        );

        // A second keystroke, on the very next frame, must *append* to the
        // first rather than replace it. This is what an earlier version of
        // this test missed: `ui/panel_view.rs::path_header_shown` used to
        // unconditionally re-run its own post-build `request_focus` +
        // select-all whenever `edit.focus_pending` was still set - which it
        // still was on this field's first painted frame above, since
        // nothing had cleared it yet - re-selecting all of `edit.text`
        // (by then already "z") right after this module's own priming had
        // already focused/selected the field a frame earlier. That left
        // "z" selected going into this second frame, so this keystroke
        // would have replaced it instead of appending to it.
        frame(&ctx, &mut app, vec![egui::Event::Text("y".to_string())]);

        assert_eq!(
            app.state.path_edit.as_ref().map(|edit| edit.text.as_str()),
            Some("zy"),
            "a keystroke on the frame after the field's first painted \
             frame must append to its text, not replace it - the field's \
             text must not still be (re-)selected by then"
        );
    }

    /// F23.2: a click on the header opens the field with all of its text
    /// selected and focused.
    #[test]
    fn clicking_the_header_opens_the_field_focused_and_all_selected() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, app) = open_left_path_edit(dir.path());

        let field_id = panel_view::path_edit_id(Side::Left);
        let shown = app.state.display_path(&app.state.left.path);
        let state = egui::text_edit::TextEditState::load(&ctx, field_id)
            .expect("the field's TextEditState should have been stored");
        let range = state
            .cursor
            .char_range()
            .expect("a cursor range should be set");
        let expected = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(shown.chars().count()),
        );
        assert_eq!(range, expected, "the whole text should be selected");
    }

    /// F23.2/F12.5: typing a relative subfolder and pressing Enter navigates
    /// there, exactly like `cd <subfolder>` - `AppState::confirm_path_edit`
    /// reusing `open_typed_path`.
    #[test]
    fn typing_a_relative_subfolder_and_enter_navigates() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        let (ctx, mut app) = open_left_path_edit(dir.path());

        // Typing and confirming are two separate frames: `handle_keyboard`
        // reacts to this frame's events *before* the `TextEdit` widget is
        // even built to apply them, so an Enter in the very same frame as
        // the typing would still see the field's *previous* text.
        frame(&ctx, &mut app, vec![egui::Event::Text("docs".to_string())]);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
        );

        assert_eq!(app.state.left.path, dir.path().join("docs"));
        assert!(app.state.path_edit.is_none());
    }

    /// F23.2: Esc cancels the edit with no navigation, reverting to the
    /// plain label.
    #[test]
    fn esc_restores_the_label_with_no_navigation() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, mut app) = open_left_path_edit(dir.path());
        let path_before = app.state.left.path.clone();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
        );

        assert!(app.state.path_edit.is_none());
        assert_eq!(app.state.left.path, path_before);
    }

    /// Post-T71 review finding 3: Esc must reach `handle_path_edit_
    /// keyboard`'s own dedicated arm (`cancel_path_edit`), not merely
    /// appear to cancel the field via `handle_keyboard`'s generic "lost
    /// focus" fallback check - which, before the fix, is all that ran:
    /// `TextEdit`'s default event filter doesn't capture Escape, so `egui`
    /// itself surrendered the field's focus in `Context::begin_pass`
    /// *before* `handle_keyboard` ever looked at `ctx.memory`'s
    /// `has_focus`, leaving the Escape key event itself still unconsumed
    /// and falling through to `handle_panel_keyboard`'s own, unrelated
    /// "Escape closes an open quick search" behaviour. Proven by forcing a
    /// quick search open *after* the field (bypassing `begin_path_edit`'s
    /// own F23.2 guard that would normally prevent this combination in
    /// real use) and checking it survives this Esc untouched -
    /// `cancel_path_edit` itself has no such side effect, only
    /// `begin_path_edit`'s own closing of an already-open search does
    /// (finding 1, covered separately in `tests/app.rs`).
    #[test]
    fn esc_cancels_through_its_own_handler_leaving_an_unrelated_search_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, mut app) = open_left_path_edit(dir.path());
        app.state.search = Some(QuickSearch {
            query: "z".to_string(),
            status: SearchStatus::Found,
        });

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
        );

        assert!(app.state.path_edit.is_none(), "Esc cancels the field");
        assert!(
            app.state.search.is_some(),
            "the Escape event must be consumed by handle_path_edit_keyboard \
             itself, not fall through to handle_panel_keyboard's own \
             Escape-closes-search behaviour"
        );
    }

    /// F23.2: Tab closes the field (no navigation) and still switches
    /// panels, the same "Tab still switches panels, even from inside a text
    /// field" exception the command line already has (F12.3).
    #[test]
    fn tab_closes_the_field_and_switches_panels() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, mut app) = open_left_path_edit(dir.path());
        assert_eq!(app.state.active, Side::Left);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Tab, egui::Modifiers::NONE)],
        );

        assert!(app.state.path_edit.is_none());
        assert_eq!(app.state.active, Side::Right);
    }

    /// F23.2 (5.9 "Path field"): a click on a row closes the field - egui's
    /// own default "a click elsewhere surrenders this widget's focus"
    /// behaviour loses the field's focus the same frame as the click, and
    /// `handle_keyboard`'s focus-loss check then runs `cancel_path_edit` on
    /// the very next frame.
    #[test]
    fn a_click_on_a_row_closes_the_field() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let (ctx, mut app) = open_left_path_edit(dir.path());

        let row_rect = {
            let out = settle(&ctx, &mut app, 1);
            // F1.7: the Name column shows the file's stem only ("a"), the
            // extension in its own Ext column - `row_name_text`'s own doc
            // comment.
            text_rect(&out.shapes, "a").expect("the row's Name cell should be painted")
        };
        frame(&ctx, &mut app, click_events(row_rect.center()));
        settle(&ctx, &mut app, 1);

        assert!(app.state.path_edit.is_none());
    }

    /// F23.2: while the field has focus, none of Space (F1.12's mark),
    /// Delete (F5), F7 (F2's MkDir), Alt+F1 (F20's drive menu) or a typed
    /// letter (F8/F12's "starts a search or the command line") reach the
    /// panels or the command line - "every other key and text event stays
    /// with the field and reaches nothing else" (5.9 "Path field").
    #[test]
    fn while_focused_space_delete_f7_alt_f1_and_a_letter_reach_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let (ctx, mut app) = open_left_path_edit(dir.path());
        let cursor = app.state.left.cursor;
        assert!(
            !app.state.left.is_marked(cursor),
            "sanity: nothing marked yet"
        );

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::Space, egui::Modifiers::NONE),
                egui::Event::Text(" ".to_string()),
            ],
        );
        assert!(
            !app.state.left.is_marked(cursor),
            "Space must not mark while the field has focus"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(
            app.state.dialog.is_none(),
            "Delete must not open a dialog while the field has focus"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F7, egui::Modifiers::NONE)],
        );
        assert!(
            app.state.dialog.is_none(),
            "F7 must not open a dialog while the field has focus"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
        );
        assert!(
            app.state.drive_menu.is_none(),
            "Alt+F1 must not open the drive menu while the field has focus"
        );

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::X, egui::Modifiers::NONE),
                egui::Event::Text("x".to_string()),
            ],
        );
        assert!(
            app.state.search.is_none(),
            "a typed letter must not start a quick search while the field \
             has focus"
        );
        assert!(
            app.state.command_line.is_empty(),
            "a typed letter must not start the command line while the \
             field has focus"
        );

        // Still open and focused throughout - none of the above closed it.
        assert!(app.state.path_edit.is_some());
        assert!(ctx.memory(|m| m.has_focus(panel_view::path_edit_id(Side::Left))));
    }

    /// Tester finding 5 (coverage gap): T71's own Tests list asks for "both
    /// table areas... identical with the field open and with the label",
    /// but every other F19.7 check in this module only compares the side
    /// the field is actually open on against itself. Drives two *real*
    /// side-by-side panels (unlike `panel_view.rs`'s own single-panel
    /// `path_edit_open_does_not_move_the_table_or_the_status_band`) and
    /// checks that opening the field on the left leaves the right panel's
    /// own table area exactly where it was.
    #[test]
    fn opening_the_field_on_one_side_does_not_move_the_other_sides_table() {
        fn list_background_rects(out: &egui::FullOutput, fill: egui::Color32) -> Vec<egui::Rect> {
            fn walk(shape: &egui::Shape, fill: egui::Color32, found: &mut Vec<egui::Rect>) {
                match shape {
                    egui::Shape::Rect(r) if r.fill == fill => found.push(r.rect),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, fill, found)),
                    _ => {}
                }
            }
            let mut found = Vec::new();
            for clipped in &out.shapes {
                walk(&clipped.shape, fill, &mut found);
            }
            found
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let ctx = egui::Context::default();
        let mut app = app_in(dir.path());
        let palette = palette::Palette::from(&app.state.current_theme());

        let before = settle(&ctx, &mut app, 1);
        let mut before_rects = list_background_rects(&before, palette.list_background);
        before_rects.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(
            before_rects.len(),
            2,
            "both panels' tables should be painted"
        );
        let right_table_before = before_rects[1];

        let shown = app.state.display_path(&app.state.left.path);
        let label_rect =
            text_rect(&before.shapes, &shown).expect("the left label should be painted");
        frame(&ctx, &mut app, click_events(label_rect.center()));
        assert_eq!(
            app.state.path_edit.as_ref().map(|edit| edit.side),
            Some(Side::Left),
            "sanity: the click should have opened the left path edit"
        );
        let after = settle(&ctx, &mut app, 1);
        let mut after_rects = list_background_rects(&after, palette.list_background);
        after_rects.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(
            after_rects.len(),
            2,
            "both panels' tables should still be painted"
        );
        let right_table_after = after_rects[1];

        assert_eq!(
            right_table_before, right_table_after,
            "the right panel's own table area must not move when the left \
             panel's path field opens"
        );
    }
}

/// F25.10's own worked examples, driven through a real, headless
/// `CommanderApp` (both panels, the menu bar, the command line and the
/// operations strip all render every pass, same as a real frame) - the
/// icon cache and the Name cell wiring this module/`ui/panel_view.rs` add
/// (T84), with the 5.12 "Test seam" fake provider (never the OS, F25.7).
#[cfg(test)]
mod icon_tests {
    use super::*;
    use crate::icons::{IconImage, IconKey};
    use crate::panel::PanelState;
    use crate::ui::icons::test_support::FakeIconProvider;
    use crate::ui::icons::ICON_SIZE;
    use std::collections::{HashMap, HashSet};
    use std::time::{Duration, Instant};

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        }
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// F25.10's own listing: both panels at a non-root tempdir `L` with
    /// `[sub]`, `a.TXT`, `b.txt`, `.gitignore`, `README` and `clip.mp4`.
    fn app_with_f25_10_listing() -> (tempfile::TempDir, CommanderApp) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        for name in ["a.TXT", "b.txt", ".gitignore", "README", "clip.mp4"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let left = PanelState::open(dir.path().to_path_buf()).expect("open");
        let right = PanelState::open(dir.path().to_path_buf()).expect("open");
        (dir, CommanderApp::new(AppState::new(left, right)))
    }

    /// F25.10's six keys (`[..]`, `[sub]`, the shared `txt` key for both
    /// `a.TXT` and `b.txt`, `gitignore`, the no-extension key for `README`
    /// and `mp4`), each given its own distinct solid colour.
    fn f25_10_images() -> HashMap<IconKey, IconImage> {
        let mut images = HashMap::new();
        images.insert(IconKey::Parent, FakeIconProvider::solid_color([10, 10, 10]));
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([20, 20, 20]));
        images.insert(
            IconKey::File("txt".to_string()),
            FakeIconProvider::solid_color([30, 30, 30]),
        );
        images.insert(
            IconKey::File("gitignore".to_string()),
            FakeIconProvider::solid_color([40, 40, 40]),
        );
        images.insert(
            IconKey::File(String::new()),
            FakeIconProvider::solid_color([50, 50, 50]),
        );
        images.insert(
            IconKey::File("mp4".to_string()),
            FakeIconProvider::solid_color([60, 60, 60]),
        );
        images
    }

    /// The colour of an [`IconImage`]'s first pixel, converted exactly as
    /// `IconCache::poll` converts it for `ColorImage::from_rgba_unmultiplied`.
    /// Every test image here is one solid colour at full alpha, so this is
    /// the colour the whole image (and so the painted texture) actually is.
    fn image_color(image: &IconImage) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(
            image.rgba[0],
            image.rgba[1],
            image.rgba[2],
            image.rgba[3],
        )
    }

    /// Every painted icon mesh (`Shape::Mesh`, walking into `Shape::Vec`
    /// nesting - what `ui.painter().image(..)` paints the icon slot with,
    /// 5.12 "Name cell") as `(vertical centre, texture id)` pairs.
    fn mesh_centers(shapes: &[egui::epaint::ClippedShape]) -> Vec<(f32, egui::TextureId)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(f32, egui::TextureId)>) {
            match shape {
                egui::Shape::Mesh(mesh) => {
                    out.push((mesh.calc_bounds().center().y, mesh.texture_id));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// The texture id of the icon mesh whose vertical centre is closest to
    /// `y` (a row's name text's own vertical centre - the icon slot and the
    /// name text share the same row, both centred the same way, F25.1), as
    /// long as it is within `max_dist` of it (so a row with no icon at all
    /// doesn't wrongly "borrow" a neighbouring row's mesh).
    fn nearest_mesh_texture_id(
        shapes: &[egui::epaint::ClippedShape],
        y: f32,
        max_dist: f32,
    ) -> Option<egui::TextureId> {
        mesh_centers(shapes)
            .into_iter()
            .min_by(|a, b| (a.0 - y).abs().total_cmp(&(b.0 - y).abs()))
            .filter(|(center_y, _)| (center_y - y).abs() <= max_dist)
            .map(|(_, id)| id)
    }

    /// Like [`mesh_centers`], but every icon mesh's full painted bounds
    /// (`Mesh::calc_bounds`, which for `ui.painter().image(..)`'s own mesh -
    /// `Shape::image`'s `add_rect_with_uv` - is exactly the rect `image` was
    /// called with) instead of just its vertical centre. What the pixel-
    /// snapping regression test below reads to check the painted rect's
    /// `min.y` landed on the pixel grid.
    fn mesh_bounds(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Mesh(mesh) => out.push(mesh.calc_bounds()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// The painted rect of the first `Shape::Text` shape (walking into
    /// `Shape::Vec` nesting) whose text is exactly `text`.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Runs whole `app.frame` passes (5.12 "Wiring": `poll` runs inside
    /// `frame` itself, once per frame, before the panels) until the icon
    /// cache has nothing left pending, or `deadline` elapses (5.12 "Test
    /// seam": "never sleep a fixed time") - collecting, along the way, the
    /// first pixel colour of every texture uploaded in any pass
    /// (`FullOutput::textures_delta.set`, which `egui::Context::
    /// load_texture` - called from `IconCache::poll` - feeds into exactly
    /// the pass it runs in). Returns the final (fully painted) pass's
    /// output and that colour map.
    fn settle_icons(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        deadline: Duration,
    ) -> (egui::FullOutput, HashMap<egui::TextureId, egui::Color32>) {
        let start = Instant::now();
        let mut colors = HashMap::new();
        let mut record = |out: &egui::FullOutput| {
            for (id, deltas) in &out.textures_delta.set {
                for delta in deltas {
                    let egui::epaint::ImageData::Color(image) = &delta.image;
                    if let Some(&pixel) = image.pixels.first() {
                        colors.insert(*id, pixel);
                    }
                }
            }
        };
        loop {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            record(&out);
            out.textures_delta.clear();
            if !app.icons.waiting() {
                // `frame` above already asked for every key this pass
                // needed, but `poll` (inside that same `frame` call) only
                // turns an *already-arrived* answer into a texture - a key
                // that arrived during this very pass's own wait is picked
                // up by the *next* `poll`, one pass later. One more empty
                // pass (no input events at all, matching F25.10's "without
                // further input events") guarantees it is fully painted.
                let mut final_out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
                record(&final_out);
                final_out.textures_delta.clear();
                return (final_out, colors);
            }
            if start.elapsed() > deadline {
                panic!("icon cache did not answer within {deadline:?}");
            }
            std::thread::yield_now();
        }
    }

    /// F25.10, first and second bullets: once every key has an answer, each
    /// row's slot shows its own key's colour (`[..]` the parent colour,
    /// `[sub]` the folder colour, `a.TXT`/`b.txt` the shared `txt` colour,
    /// `.gitignore` its own, `README` the no-extension colour and
    /// `clip.mp4` the `mp4` colour) - and the provider is called exactly
    /// six times, once per distinct key, still six after 50 more frames, a
    /// cursor move to the last row, and Tab.
    #[test]
    fn every_row_shows_its_keys_colour_and_the_provider_is_asked_once_per_key() {
        let (_dir, mut app) = app_with_f25_10_listing();
        let images = f25_10_images();
        let (provider, calls) = FakeIconProvider::with_images(images.clone());
        let ctx = egui::Context::default();
        app.set_icon_provider(Box::new(provider), &ctx);

        let (final_out, colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));

        let rows: [(&str, IconKey); 7] = [
            ("[..]", IconKey::Parent),
            ("[sub]", IconKey::Folder),
            ("a", IconKey::File("txt".to_string())),
            ("b", IconKey::File("txt".to_string())),
            (".gitignore", IconKey::File("gitignore".to_string())),
            ("README", IconKey::File(String::new())),
            ("clip", IconKey::File("mp4".to_string())),
        ];
        for (text, key) in rows {
            let text_rect = text_rect(&final_out.shapes, text)
                .unwrap_or_else(|| panic!("{text:?}'s name text should be painted"));
            let texture_id = nearest_mesh_texture_id(&final_out.shapes, text_rect.center().y, 8.0)
                .unwrap_or_else(|| panic!("{text:?}'s row should have a painted icon"));
            let actual = colors
                .get(&texture_id)
                .unwrap_or_else(|| panic!("{text:?}'s icon texture's colour was never recorded"));
            let expected = image_color(&images[&key]);
            assert_eq!(
                *actual, expected,
                "{text:?}'s icon should be {key:?}'s colour"
            );
        }

        assert_eq!(
            calls.lock().expect("calls").len(),
            6,
            "the provider should be asked exactly once per distinct key"
        );
        let distinct: HashSet<IconKey> = calls.lock().expect("calls").iter().cloned().collect();
        assert_eq!(
            distinct.len(),
            6,
            "every call should be for a different key"
        );

        for _ in 0..50 {
            let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
            out.textures_delta.clear();
        }
        // A real "End" key event, through a real `app.frame` pass - not
        // `app.state.left.cursor_end()` called directly - so this actually
        // exercises the same keyboard path a user's End key would.
        let cursor_before_end = app.state.left.cursor;
        let mut end_input = windowed_input();
        end_input.events.push(key_event(egui::Key::End));
        let mut out = ctx.run_ui(end_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        assert_ne!(
            app.state.left.cursor, cursor_before_end,
            "sanity: End should have actually moved the cursor"
        );
        let mut tab_input = windowed_input();
        tab_input.events.push(key_event(egui::Key::Tab));
        let mut out = ctx.run_ui(tab_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            calls.lock().expect("calls").len(),
            6,
            "50 more frames, a cursor move and Tab must not ask again"
        );
    }

    /// F25.10, third bullet: with a provider that has no answer for `mp4`,
    /// `clip.mp4`'s slot is empty, its name text starts at the same x as
    /// `b.txt`'s (the slot is still allocated, just never painted into,
    /// F25.5), and `mp4` was asked exactly once.
    #[test]
    fn a_missing_icon_leaves_an_empty_aligned_slot_and_is_asked_once() {
        let (_dir, mut app) = app_with_f25_10_listing();
        let mut images = f25_10_images();
        images.remove(&IconKey::File("mp4".to_string()));
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        app.set_icon_provider(Box::new(provider), &ctx);

        let (final_out, _colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));

        let clip_text = text_rect(&final_out.shapes, "clip").expect("clip's text painted");
        let b_text = text_rect(&final_out.shapes, "b").expect("b's text painted");
        assert!(
            (clip_text.left() - b_text.left()).abs() <= 0.5,
            "clip.mp4's name text ({}) should start at the same x as \
             b.txt's ({}), icon or none",
            clip_text.left(),
            b_text.left()
        );
        assert!(
            nearest_mesh_texture_id(&final_out.shapes, clip_text.center().y, 8.0).is_none(),
            "clip.mp4's slot should be empty"
        );

        let mp4_calls = calls
            .lock()
            .expect("calls")
            .iter()
            .filter(|k| **k == IconKey::File("mp4".to_string()))
            .count();
        assert_eq!(
            mp4_calls, 1,
            "mp4 should be asked exactly once, answer or not"
        );
    }

    /// Every painted rect other than the Name column's own text (walking
    /// into `Shape::Vec` nesting, as `mesh_centers`/`text_rect` above
    /// already do): each `Shape::Rect`'s rect, and each `Shape::Text`'s
    /// painted rect unless its text is one of `excluded_names` (the known
    /// Name-column text of every row in this fixture's listing, F25.1's
    /// "only the content of the Name cell changes"). This is what
    /// [`icons_off_paints_no_image_and_leaves_every_f19_7_rect_unchanged`]
    /// compares between icons off and icons genuinely on: a strict superset
    /// of F25.10's own list (both table areas, both path headers, the drive
    /// combo or buttons, the column header cells, and the Ext/Size/Date
    /// cells of row 0) - every row's Ext/Size/Date cells, not just row 0's.
    fn painted_rects_excluding(
        shapes: &[egui::epaint::ClippedShape],
        excluded_names: &HashSet<&str>,
    ) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, excluded_names: &HashSet<&str>, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push(rect_shape.rect),
                egui::Shape::Text(text_shape) => {
                    if !excluded_names.contains(text_shape.galley.job.text.as_str()) {
                        out.push(egui::Rect::from_min_size(
                            text_shape.pos,
                            text_shape.galley.size(),
                        ));
                    }
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|s| walk(s, excluded_names, out))
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, excluded_names, &mut out);
        }
        out
    }

    /// F25.10, fourth bullet: with icons off (`CommanderApp::new`'s
    /// default, F25.7), no icon mesh is ever painted, each name's text
    /// starts at the Name cell's own left edge, and every rect F19.7 cares
    /// about (both table areas, both path headers, the drive combo or
    /// buttons, the column header cells and the Ext/Size/Date cells of row
    /// 0 - `painted_rects_excluding` above actually checks every row's,
    /// a strict superset) is identical between icons off and icons
    /// *genuinely* on.
    ///
    /// "Genuinely on" is the point this test used to get wrong: the old
    /// "after" pass installed a provider whose own `shows_icons()` is
    /// `false`, which `IconCache::new` turns into exactly `disabled()` again
    /// (5.12 "Cache and thread") - so it compared one icons-off state
    /// against another, and could never fail no matter what the real
    /// Name-cell code did. Here the second pass installs a real
    /// [`FakeIconProvider`] with a valid image for every key in this
    /// listing and runs it through [`settle_icons`] until the icons have
    /// actually arrived and been painted, so a regression that, say, moved
    /// the table area when icons are on would actually be caught.
    #[test]
    fn icons_off_paints_no_image_and_leaves_every_f19_7_rect_unchanged() {
        let (_dir, mut app) = app_with_f25_10_listing();
        let ctx = egui::Context::default();

        // Pass 1: icons off, `CommanderApp::new`'s own default.
        let (off_out, _off_colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));
        assert!(
            mesh_centers(&off_out.shapes).is_empty(),
            "no icon mesh should be painted with icons off"
        );

        // F25.10's "each name's text starts at the Name cell's left edge,
        // as before F25": the column header's own "Name" label shares the
        // exact same `Layout::left_to_right` cell layout as every row's
        // name text, with nothing else in front of it either - so its own
        // left edge, in painted-shape terms, *is* "the Name cell's left
        // edge".
        let name_cell_left = text_rect(&off_out.shapes, "Name")
            .expect("the Name column header should be painted")
            .left();
        let parent_name_left = text_rect(&off_out.shapes, "[..]")
            .expect("[..]'s name text should be painted")
            .left();
        assert!(
            (parent_name_left - name_cell_left).abs() <= 0.5,
            "with icons off, the name text ({parent_name_left}) should start \
             at the Name cell's own left edge ({name_cell_left})"
        );

        // Pass 2: icons genuinely on - a real fake provider that actually
        // answers every key in this listing, settled until every icon has
        // arrived and been painted.
        let images = f25_10_images();
        let (provider, _calls) = FakeIconProvider::with_images(images);
        app.set_icon_provider(Box::new(provider), &ctx);
        let (on_out, _on_colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));
        assert!(
            !mesh_centers(&on_out.shapes).is_empty(),
            "icons should actually be painted once a real provider has \
             answered every key - otherwise this test could never fail"
        );

        // The invariant itself: nothing but the Name column's own text may
        // differ between the two passes.
        let excluded_names: HashSet<&str> =
            ["[..]", "[sub]", "a", "b", ".gitignore", "README", "clip"]
                .into_iter()
                .collect();
        let off_rects = painted_rects_excluding(&off_out.shapes, &excluded_names);
        let on_rects = painted_rects_excluding(&on_out.shapes, &excluded_names);
        assert_eq!(
            off_rects, on_rects,
            "every rect other than the Name column's own text (both table \
             areas, both path headers, the drive combo or buttons, the \
             column header cells and the Ext/Size/Date cells of every row, \
             including row 0) must be identical with icons off and \
             genuinely on"
        );
    }

    /// F25.10, fifth bullet: while a provider is blocked, the rows are
    /// still drawn (with empty slots) and the cursor still moves; once
    /// released, the icons appear with no further input events (just more
    /// `frame` passes, `settle_icons`'s own loop).
    #[test]
    fn a_blocking_provider_keeps_the_ui_responsive_and_icons_appear_once_released() {
        let (_dir, mut app) = app_with_f25_10_listing();
        let images = f25_10_images();
        let (provider, _calls, release) = FakeIconProvider::blocking(images);
        let ctx = egui::Context::default();
        app.set_icon_provider(Box::new(provider), &ctx);

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.icons.waiting(),
            "requests should be pending while the provider is blocked"
        );
        assert!(
            mesh_centers(&out.shapes).is_empty(),
            "no icon should be painted while every answer is still blocked"
        );
        assert!(
            text_rect(&out.shapes, "b").is_some(),
            "F25.4's \"the row is otherwise drawn normally\": b.txt's own \
             name text should still be painted while its icon is blocked"
        );

        // The row still responds normally while icons are pending - a real
        // "ArrowDown" key event, through a real `app.frame` pass, not
        // `app.state.left.move_cursor(1)` called directly, so this actually
        // demonstrates the UI stays responsive to real input while the icon
        // provider is still blocked.
        let before_cursor = app.state.left.cursor;
        let mut down_input = windowed_input();
        down_input.events.push(key_event(egui::Key::ArrowDown));
        let mut out2 = ctx.run_ui(down_input, |ui| app.frame(ui));
        out2.textures_delta.clear();
        assert_ne!(
            app.state.left.cursor, before_cursor,
            "sanity: ArrowDown should have actually moved the cursor while \
             the provider was still blocked"
        );
        assert!(
            mesh_centers(&out2.shapes).is_empty(),
            "still no icon painted while blocked, even after the cursor moved"
        );

        release.send(()).expect("release");
        let (final_out, _colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));
        assert!(
            !mesh_centers(&final_out.shapes).is_empty(),
            "icons should appear once the provider is released, with no \
             further input events (`settle_icons` only ever sends an empty \
             `windowed_input`)"
        );
    }

    /// ux-review (T84 follow-up): the icon slot's rect comes from
    /// `allocate_exact_size`, which the Name cell's `Align::Center` layout
    /// centres vertically inside `row_height` - a value derived from the
    /// font's own metrics (`ui.text_style_height(&TextStyle::Body) +
    /// ROW_PADDING`) that is essentially never an integer number of pixels,
    /// so across F25.10's seven rows the slot's top edge lands on a
    /// different fractional pixel `y` row to row. Painted straight into
    /// that rect under `TextureOptions::LINEAR` filtering, a crisp 16x16
    /// icon gets smeared across two pixel rows - confirmed on screen as a
    /// 50% black/colour blend where a solid-black icon border should be.
    /// `panel_view.rs`'s Name-cell icon painting snaps just the painted
    /// rect's top-left corner with `GuiRounding::round_to_pixels` before
    /// calling `ui.painter().image(..)`; this checks every painted icon
    /// mesh's bounds (`mesh_bounds`, exactly the rect `image` was called
    /// with, since `Shape::image`'s mesh vertices are that rect's corners)
    /// actually landed on the pixel grid, for every row in the listing (not
    /// just one, since the whole point is that the fractional offset
    /// differs row to row).
    #[test]
    fn icon_image_rect_is_snapped_to_the_pixel_grid() {
        use egui::emath::GuiRounding as _;

        let (_dir, mut app) = app_with_f25_10_listing();
        let images = f25_10_images();
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        app.set_icon_provider(Box::new(provider), &ctx);

        let (final_out, _colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));

        let pixels_per_point = ctx.pixels_per_point();
        let bounds = mesh_bounds(&final_out.shapes);
        assert!(
            bounds.len() >= 6,
            "sanity: every one of F25.10's six distinct keys should have a \
             painted icon mesh to check ({} found)",
            bounds.len()
        );
        for rect in bounds {
            let snapped_y = rect.min.y.round_to_pixels(pixels_per_point);
            assert!(
                (rect.min.y - snapped_y).abs() <= 1e-3,
                "icon rect's top-left y ({}) should already be snapped to \
                 the pixel grid ({snapped_y}, pixels_per_point = \
                 {pixels_per_point}) - otherwise `TextureOptions::LINEAR` \
                 smears it across two pixel rows",
                rect.min.y
            );
            assert!(
                (rect.height() - ICON_SIZE).abs() <= 0.01,
                "snapping the painted rect's position must not change the \
                 icon's own size away from {ICON_SIZE} ({})",
                rect.height()
            );
        }
    }

    /// Same regression as [`icon_image_rect_is_snapped_to_the_pixel_grid`],
    /// but at a fractional `pixels_per_point` (125%, one of the UX
    /// reviewer's own manually-checked DPI scales, 5.12's "Windows
    /// provider" / Q121) rather than the default `1.0`. At `1.0`,
    /// `round_to_pixels` snaps to whole logical points, which almost every
    /// layout value already lands on anyway (egui's own spacing defaults are
    /// integers) - so that test alone could stay green even if the snap
    /// were silently dropped. At `1.25`, the physical pixel size is `0.8`
    /// logical points, so an *unsnapped* centred rect (row heights derived
    /// from font metrics are essentially never a whole number of those 0.8
    /// units) would almost certainly land off-grid, making this a
    /// meaningfully stronger check that the fix in `panel_view.rs`'s Name
    /// cell (`rect.min.round_to_pixels(ui.pixels_per_point())`) actually
    /// runs, and runs with the right `pixels_per_point`, rather than
    /// happening to pass at `1.0` by coincidence.
    #[test]
    fn icon_image_rect_is_snapped_to_the_pixel_grid_at_a_fractional_dpi_scale() {
        use egui::emath::GuiRounding as _;

        let (_dir, mut app) = app_with_f25_10_listing();
        let images = f25_10_images();
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        app.set_icon_provider(Box::new(provider), &ctx);

        // `set_pixels_per_point` only "becomes active at the start of the
        // next pass" (egui's own doc comment) - spend one throwaway pass
        // before relying on it, so every pass `settle_icons` itself runs
        // already sees `pixels_per_point() == 1.25`.
        ctx.set_pixels_per_point(1.25);
        let mut warmup = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        warmup.textures_delta.clear();
        assert_eq!(
            ctx.pixels_per_point(),
            1.25,
            "sanity: the fractional scale should actually be in effect \
             before the real passes below run"
        );

        let (final_out, _colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));

        let pixels_per_point = ctx.pixels_per_point();
        assert_eq!(pixels_per_point, 1.25, "sanity: scale held across passes");
        let bounds = mesh_bounds(&final_out.shapes);
        assert!(
            bounds.len() >= 6,
            "sanity: every one of F25.10's six distinct keys should have a \
             painted icon mesh to check ({} found)",
            bounds.len()
        );
        for rect in bounds {
            let snapped_y = rect.min.y.round_to_pixels(pixels_per_point);
            assert!(
                (rect.min.y - snapped_y).abs() <= 1e-3,
                "at pixels_per_point = {pixels_per_point}, icon rect's \
                 top-left y ({}) should already be snapped to the physical \
                 pixel grid ({snapped_y}) - otherwise \
                 `TextureOptions::LINEAR` smears it across two pixel rows",
                rect.min.y
            );
            assert!(
                (rect.height() - ICON_SIZE).abs() <= 0.01,
                "snapping the painted rect's position must not change the \
                 icon's own size away from {ICON_SIZE} ({})",
                rect.height()
            );
        }
    }

    /// ux-review follow-up (not part of T84's own test list, but exercising
    /// a concern raised while re-reviewing it): opening and closing the
    /// Settings window, and resizing the main window, must not reset
    /// `CommanderApp.icons` - its populated textures or its still-pending
    /// requests - since `AppState::settings_window` is a field on
    /// `AppState`, entirely separate from `CommanderApp.icons`, and nothing
    /// in `frame` ever replaces `self.icons` outside `set_icon_provider`
    /// (5.12 "Wiring": "the old textures and thread are dropped" only on an
    /// explicit, later call to that method, which neither Settings nor a
    /// resize ever makes).
    ///
    /// Uses `FakeIconProvider::blocking` (every one of F25.10's six keys
    /// scripted, but the whole single-threaded worker blocks on its very
    /// first request) so a request is still genuinely pending - not just
    /// "answered so fast nothing is left to observe" - across the whole
    /// Settings-open, Settings-close and resize sequence below; only after
    /// that sequence is the provider released and let settle, to prove the
    /// cache's background thread is still the very same, live one (not a
    /// freshly spawned replacement that happened to reach the same count).
    #[test]
    fn opening_settings_and_resizing_the_window_does_not_disturb_the_icon_cache() {
        let (_dir, mut app) = app_with_f25_10_listing();
        let images = f25_10_images();
        let (provider, calls, release) = FakeIconProvider::blocking(images);
        let ctx = egui::Context::default();
        app.set_icon_provider(Box::new(provider), &ctx);

        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
        assert!(
            app.icons.waiting(),
            "sanity: every request should still be pending, the provider \
             being blocked"
        );
        assert!(
            mesh_centers(&out.shapes).is_empty(),
            "sanity: nothing should be painted yet, the provider being \
             blocked"
        );

        // Open Settings through the real dispatch path (F6.1/F10.1), then
        // run a frame with it open.
        app.state.dispatch(Command::OpenSettings);
        assert!(app.state.settings_window.is_some(), "Settings should open");
        let mut out_settings_open = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out_settings_open.textures_delta.clear();
        assert!(
            app.icons.waiting(),
            "the still-blocked requests must still be pending while \
             Settings is open - opening it must not drop them"
        );

        // Close it again (directly, the same way `cancel_settings`/Esc's own
        // target would leave it - driving the real Esc key through
        // `handle_keyboard` is already covered by the Settings-window tests
        // elsewhere in this module; this test is only about the icon
        // cache's own survival).
        app.state.settings_window = None;
        let mut out_settings_closed = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out_settings_closed.textures_delta.clear();
        assert!(
            app.icons.waiting(),
            "the still-blocked requests must still be pending after \
             Settings closes"
        );

        // A window resize: a later pass with a different `screen_rect`.
        let mut resized_input = windowed_input();
        resized_input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0, 350.0),
        ));
        let mut out_resized = ctx.run_ui(resized_input, |ui| app.frame(ui));
        out_resized.textures_delta.clear();
        assert!(
            app.icons.waiting(),
            "the still-blocked requests must still be pending after a \
             resize"
        );
        assert!(
            calls.lock().expect("calls").is_empty(),
            "the provider must still never have been asked anything - still \
             blocked on its very first call - after Settings and a resize"
        );

        // Release the very same provider/thread installed before any of the
        // above, and let it settle: if Settings or the resize had silently
        // replaced `self.icons` (e.g. reset to `IconCache::disabled()`),
        // `waiting()` would already be stuck `false` with nothing painted,
        // or this release would reach a now-disconnected channel and the
        // icons would never appear.
        release.send(()).expect("release");
        let (final_out, _colors) = settle_icons(&ctx, &mut app, Duration::from_secs(5));
        assert!(
            !app.icons.waiting(),
            "every request should be answered once released"
        );
        assert_eq!(
            mesh_centers(&final_out.shapes).len(),
            14,
            "both panels (`frame` draws both, both pointed at the same \
             listing) should now each paint all seven of F25.10's rows' \
             icons (`[..]`, `[sub]`, `a`, `b`, `.gitignore`, `README`, \
             `clip`) - proving the cache that opening Settings and \
             resizing left alone is the same one that, once released, \
             actually delivers icons"
        );
        assert_eq!(
            calls.lock().expect("calls").len(),
            6,
            "exactly one call per key, despite every frame run above \
             (including while Settings was open and after the resize) - \
             Settings/resize must not have caused any extra, duplicate \
             requests either"
        );
    }
}

/// T91 (F26.5): `CommanderApp::frame`'s "retain trigger 2" (5.13 "Retain
/// triggers", 2) - right after `self.icons.poll(&ctx)`, a changed
/// `state.drives` forgets any answered `Drive` key that fell out of it, and
/// an unchanged list forgets nothing. T92 hasn't wired any rendering that
/// would call `icons.get` for a `Drive` key yet, so this module calls
/// `app.icons.get` directly - the same seam a future `panel_view.rs` would
/// use - after driving the drive-list refresh and the retain trigger through
/// real `frame` passes. Uses the same thread-local fake `list_drives_fn`
/// approach as `drive_menu_tests` (F18/F20's existing test infrastructure).
#[cfg(test)]
mod drive_icon_retain_tests {
    use super::*;
    use crate::icons::{IconImage, IconKey};
    use crate::panel::PanelState;
    use crate::ui::icons::test_support::{FakeDriveFactory, FakeIconProvider};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    thread_local! {
        static FAKE_DRIVES: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    fn fake_list_drives() -> Vec<PathBuf> {
        FAKE_DRIVES.with(|drives| drives.borrow().clone())
    }

    fn set_fake_drives(list: Vec<PathBuf>) {
        FAKE_DRIVES.with(|drives| *drives.borrow_mut() = list);
    }

    fn drive(letter: char) -> PathBuf {
        PathBuf::from(format!("{letter}:\\"))
    }

    fn drive_key(letter: char) -> IconKey {
        IconKey::Drive(format!("{letter}:\\"))
    }

    /// One distinct solid-colour image per letter in `letters`, so a test
    /// can tell which drive's icon it got back (not that any test here
    /// actually needs to - only whether the factory was asked again).
    fn drive_images(letters: &[char]) -> HashMap<IconKey, IconImage> {
        let mut images = HashMap::new();
        for (i, &letter) in letters.iter().enumerate() {
            let shade = 50 + (i as u8) * 50;
            images.insert(
                drive_key(letter),
                FakeIconProvider::solid_color([shade, shade, shade]),
            );
        }
        images
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        }
    }

    /// One whole frame with no input, discarding its texture delta (as
    /// every other `frame`-driven test in this file does).
    fn run_frame(ctx: &egui::Context, app: &mut CommanderApp) {
        let mut out = ctx.run_ui(windowed_input(), |ui| app.frame(ui));
        out.textures_delta.clear();
    }

    fn wait_until_ready(app: &mut CommanderApp, ctx: &egui::Context, deadline: Duration) {
        let start = Instant::now();
        while app.icons.waiting() {
            if start.elapsed() > deadline {
                panic!("icon cache did not answer within {deadline:?}");
            }
            app.icons.poll(ctx);
            std::thread::yield_now();
        }
    }

    /// `drive_menu_tests`' own `key_press` helper, copied here so this module
    /// can drive Alt+F1/Esc through the very same real key events, rather
    /// than mutating `state` directly.
    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// One whole frame of `app` with `events`, discarding its texture delta
    /// (as `run_frame` does) - `drive_menu_tests`' own `frame` helper, copied
    /// here for the same reason as `key_press` above.
    fn frame_with_events(ctx: &egui::Context, app: &mut CommanderApp, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            events,
            ..windowed_input()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
    }

    /// An app with the fake `list_drives_fn` wired in, and file icons on
    /// (a `FakeIconProvider` with no scripted images - this module never
    /// looks up a file key, only drive keys).
    ///
    /// Runs one throwaway frame before returning (T92 review finding): a
    /// brand new `ThemeSync::applied` is `None`, so literally *any* app's
    /// very first `frame` pass differs from its own theme and discards
    /// itself (`ThemeSync::begin_pass`/`palette.rs`'s own doc comment) -
    /// `egui`'s multi-pass machinery then re-runs the whole frame closure a
    /// second time, within that same external `run_frame`/`frame_with_events`
    /// call, before returning. Since T92 wires real drive-icon lookups into
    /// rendering (the closed combo's current-drive slot, the drive buttons,
    /// the drive menu), a lookup started in that first, discarded pass can
    /// (with this module's fast, ungated fakes) already have answered by the
    /// time the second pass's own `self.icons.poll` runs moments later - so
    /// this module's own tests, which assert a key is still unanswered
    /// immediately after one `run_frame`/`frame_with_events` call, would
    /// otherwise race against that. Burning through the one-time double pass
    /// here, before any drive provider is installed (so nothing drive-shaped
    /// is ever requested by it), keeps every later frame in these tests
    /// single-pass, exactly as it was before T92.
    fn app_with_fake_drives() -> (tempfile::TempDir, CommanderApp, egui::Context) {
        let dir = tempfile::tempdir().expect("tempdir");
        let left = PanelState::open(dir.path().to_path_buf()).expect("open");
        let right = PanelState::open(dir.path().to_path_buf()).expect("open");
        let mut state = AppState::new(left, right);
        state.list_drives_fn = fake_list_drives;
        let ctx = egui::Context::default();
        let mut app = CommanderApp::new(state);

        let (file_provider, _file_calls) = FakeIconProvider::empty();
        app.set_icon_provider(Box::new(file_provider), &ctx);
        run_frame(&ctx, &mut app);

        (dir, app, ctx)
    }

    #[test]
    fn a_drive_list_change_forgets_a_now_missing_drive_and_leaves_the_rest() {
        let (_dir, mut app, ctx) = app_with_fake_drives();

        let (make, _calls, factory_calls, _gate) =
            FakeDriveFactory::build(drive_images(&['C', 'D', 'E']), None);
        app.set_drive_icon_provider(make);
        assert!(app.icons.shows_drive_icons(), "sanity: drive icons are on");
        // `set_drive_provider` itself already made one (one-off probe) call.
        let after_probe = factory_calls.load(Ordering::SeqCst);

        // The drive menu opens with C:, D: and E: - "freshly read" trigger 2
        // fires on the very next frame (`drives_seen` starts empty).
        set_fake_drives(vec![drive('C'), drive('D'), drive('E')]);
        app.state.refresh_drives();
        run_frame(&ctx, &mut app);

        // Ask for, and let answer, all three.
        for letter in ['C', 'D', 'E'] {
            assert_eq!(app.icons.get(&drive_key(letter)), None);
        }
        wait_until_ready(&mut app, &ctx, Duration::from_secs(5));
        for letter in ['C', 'D', 'E'] {
            assert!(app.icons.get(&drive_key(letter)).is_some());
        }
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 3);

        // The drive menu opens again, this time without D: (unplugged).
        set_fake_drives(vec![drive('C'), drive('E')]);
        app.state.refresh_drives();
        run_frame(&ctx, &mut app);

        // D: was forgotten: asking again starts a fresh lookup.
        assert_eq!(app.icons.get(&drive_key('D')), None);
        wait_until_ready(&mut app, &ctx, Duration::from_secs(5));
        assert!(app.icons.get(&drive_key('D')).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 4,
            "D: should have been asked again, once, after being forgotten"
        );

        // C: and E: were never forgotten - no further calls for them.
        assert!(app.icons.get(&drive_key('C')).is_some());
        assert!(app.icons.get(&drive_key('E')).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 4,
            "C: and E: must still be cached, not re-asked"
        );
    }

    #[test]
    fn a_real_alt_f1_drive_menu_refresh_forgets_a_now_missing_drive() {
        // Unlike the test above (which calls `state.refresh_drives()`
        // directly), this drives the whole chain through the real UI path:
        // Alt+F1 opens the drive menu (`open_drive_menu` ->
        // `refresh_drives()`), Esc closes it, and the next frame's retain
        // step (`CommanderApp::frame`, "retain trigger 2" of 5.13) is what
        // must notice `state.drives` changed and forget the missing drive -
        // proving the end-to-end chain, not just the retain step in
        // isolation.
        let (_dir, mut app, ctx) = app_with_fake_drives();

        let (make, _calls, factory_calls, _gate) =
            FakeDriveFactory::build(drive_images(&['C', 'D', 'E']), None);
        app.set_drive_icon_provider(make);
        assert!(app.icons.shows_drive_icons(), "sanity: drive icons are on");
        // `set_drive_provider` itself already made one (one-off probe) call.
        let after_probe = factory_calls.load(Ordering::SeqCst);

        // Alt+F1 opens the menu with C:, D: and E: - a real `refresh_drives`
        // call, not a direct one - so `state.drives` changes and "freshly
        // read" trigger 2 fires on this very frame (`drives_seen` starts
        // empty).
        set_fake_drives(vec![drive('C'), drive('D'), drive('E')]);
        frame_with_events(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
        );
        assert!(app.state.drive_menu.is_some(), "sanity: Alt+F1 opened it");

        // Ask for, and let answer, all three.
        for letter in ['C', 'D', 'E'] {
            assert_eq!(app.icons.get(&drive_key(letter)), None);
        }
        wait_until_ready(&mut app, &ctx, Duration::from_secs(5));
        for letter in ['C', 'D', 'E'] {
            assert!(app.icons.get(&drive_key(letter)).is_some());
        }
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 3);

        // Esc closes the menu, the real way.
        frame_with_events(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.state.drive_menu.is_none(), "sanity: Esc closed it");

        // Alt+F1 re-opens the menu, this time without D: (unplugged) - again
        // a real `refresh_drives` call, through the real key event.
        set_fake_drives(vec![drive('C'), drive('E')]);
        frame_with_events(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
        );
        assert!(app.state.drive_menu.is_some(), "sanity: Alt+F1 reopened it");

        // D: was forgotten: asking again starts a fresh lookup.
        assert_eq!(app.icons.get(&drive_key('D')), None);
        wait_until_ready(&mut app, &ctx, Duration::from_secs(5));
        assert!(app.icons.get(&drive_key('D')).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 4,
            "D: should have been asked again, once, after being forgotten \
             via the real Alt+F1 path"
        );

        // C: and E: were never forgotten - no further calls for them.
        assert!(app.icons.get(&drive_key('C')).is_some());
        assert!(app.icons.get(&drive_key('E')).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 4,
            "C: and E: must still be cached, not re-asked"
        );
    }

    #[test]
    fn a_frame_with_an_unchanged_drive_list_forgets_nothing() {
        let (_dir, mut app, ctx) = app_with_fake_drives();

        let (make, _calls, factory_calls, _gate) =
            FakeDriveFactory::build(drive_images(&['C', 'D']), None);
        app.set_drive_icon_provider(make);
        // `set_drive_provider` itself already made one (one-off probe) call.
        let after_probe = factory_calls.load(Ordering::SeqCst);

        set_fake_drives(vec![drive('C'), drive('D')]);
        app.state.refresh_drives();
        run_frame(&ctx, &mut app);

        for letter in ['C', 'D'] {
            assert_eq!(app.icons.get(&drive_key(letter)), None);
        }
        wait_until_ready(&mut app, &ctx, Duration::from_secs(5));
        for letter in ['C', 'D'] {
            assert!(app.icons.get(&drive_key(letter)).is_some());
        }
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 2);

        // No drive-list change at all: plain frames must not forget
        // anything.
        run_frame(&ctx, &mut app);
        run_frame(&ctx, &mut app);
        for letter in ['C', 'D'] {
            assert!(app.icons.get(&drive_key(letter)).is_some());
        }
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 2,
            "no change in state.drives must not re-ask anything"
        );
    }

    /// Gap found during T91 review: 5.13 notes that `set_drive_icon_provider`
    /// must be called *after* `set_icon_provider`, "which replaces the whole
    /// cache (and so drops a drive provider set before it)" - but says
    /// nothing about a drive lookup that is still in flight under the *old*
    /// cache at the moment `set_icon_provider` is called again later (not
    /// just once at startup). That old cache (and so its result channel's
    /// receiving end) is dropped while the lookup's thread is still running;
    /// when it finishes, its send fails. This must fail gracefully (no
    /// panic, no corruption of the brand new cache's own, independent,
    /// in-flight lookup for the very same drive key) rather than hang or
    /// crash the app - the hang-safety property this task is about, at the
    /// `CommanderApp` level rather than bare `IconCache` (see also
    /// `icons::tests::a_drive_threads_failed_send_after_its_cache_is_dropped_does_not_panic_or_hang`).
    #[test]
    fn replacing_the_icon_provider_mid_run_leaves_an_old_in_flight_drive_lookup_harmless() {
        let (_dir, mut app, ctx) = app_with_fake_drives();

        let key = drive_key('C');
        let mut old_images = HashMap::new();
        old_images.insert(key.clone(), FakeIconProvider::solid_color([9, 0, 0]));
        let (old_make, old_calls, _old_factory_calls, old_gate) =
            FakeDriveFactory::build(old_images, Some(key.clone()));
        app.set_drive_icon_provider(old_make);
        assert!(app.icons.shows_drive_icons());

        // Starts a lookup under the *old* cache; it blocks on `old_gate`, so
        // it is still in flight when the cache is replaced below.
        assert_eq!(app.icons.get(&key), None);

        // `set_icon_provider` replaces `self.icons` with a brand new,
        // disabled-for-drives cache (5.13: drops the old drive provider too)
        // - the old cache (and its `result_rx`) is dropped right here, with
        // the gated lookup above still outstanding.
        let (new_file_provider, _new_file_calls) = FakeIconProvider::empty();
        app.set_icon_provider(Box::new(new_file_provider), &ctx);
        assert!(
            !app.icons.shows_drive_icons(),
            "a fresh cache has no drive provider until set_drive_icon_provider is called again"
        );

        // The new cache gets its own, independent drive provider for the
        // very same key.
        let mut new_images = HashMap::new();
        new_images.insert(key.clone(), FakeIconProvider::solid_color([0, 9, 0]));
        let (new_make, new_calls, _new_factory_calls, _new_gate) =
            FakeDriveFactory::build(new_images, None);
        app.set_drive_icon_provider(new_make);
        assert!(app.icons.shows_drive_icons());

        assert_eq!(app.icons.get(&key), None);
        wait_until_ready(&mut app, &ctx, Duration::from_secs(5));
        assert!(
            app.icons.get(&key).is_some(),
            "the new cache's own lookup for the same key must still complete normally"
        );
        assert_eq!(
            new_calls.lock().expect("calls").as_slice(),
            [key.clone()].as_slice(),
            "the new cache's factory answered its own lookup exactly once"
        );

        // Only now let the *old* (orphaned) lookup's gate open, well after
        // the new cache has already answered - if its doomed send were ever
        // going to panic or corrupt anything, it would have had every chance
        // to by now.
        FakeDriveFactory::open_gate(&old_gate);
        let deadline = Instant::now() + Duration::from_secs(5);
        while old_calls.lock().expect("calls").is_empty() {
            if Instant::now() > deadline {
                panic!("the orphaned lookup's icon() call never happened");
            }
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(50));

        // The new cache's answer must still be exactly what its own factory
        // gave it - the old, orphaned thread's answer (for the same key)
        // must not have leaked into it.
        assert!(app.icons.get(&key).is_some());
        assert_eq!(new_calls.lock().expect("calls").as_slice(), [key]);
    }
}

/// F30 (T102): the history popup drawn by `CommanderApp::frame` and its
/// keyboard/mouse routing, driven through the real frame the same way
/// `bookmark_menu_tests`/`drive_menu_tests` already do for the other two
/// popups.
#[cfg(test)]
mod history_menu_tests {
    use super::*;
    use crate::app::{AppState, Dialog, Side};
    use crate::launch::{LaunchRequest, Launcher};
    use crate::panel::PanelState;
    use crate::settings::{DriveSelector, SettingsLocation};
    use std::cell::RefCell;
    use std::rc::Rc;

    const SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

    /// [`HISTORY_HINT`](command_line)/[`NO_HISTORY_TEXT`](command_line)/
    /// [`NO_HISTORY_MATCH_TEXT`](command_line)'s own literals
    /// (`ui/command_line.rs`'s private constants), duplicated here the same
    /// way `bookmark_menu_tests` duplicates `BOOKMARK_HINT`/`NO_BOOKMARKS`.
    const HINT: &str = "Up/Down: move · Enter: put in command line · Esc: close · Type to filter";
    const NO_HISTORY: &str = "No commands yet.";
    const NO_MATCH: &str = "No matching commands.";

    /// DESIGN.md's F30 "example history", oldest to newest: `cd D:\Projects`,
    /// `git status`, `dir /b`, `git log --oneline`, `notepad todo.txt`.
    fn example_history() -> Vec<String> {
        vec![
            "cd D:\\Projects".to_string(),
            "git status".to_string(),
            "dir /b".to_string(),
            "git log --oneline".to_string(),
            "notepad todo.txt".to_string(),
        ]
    }

    /// The real Windows modifier combination a Ctrl+key event carries
    /// (egui-winit mirrors ctrl into command on non-macOS platforms), the
    /// same form `command_line_keyboard_tests::ctrl` pins.
    fn ctrl() -> egui::Modifiers {
        egui::Modifiers::CTRL | egui::Modifiers::COMMAND
    }

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn text_event(text: &str) -> egui::Event {
        egui::Event::Text(text.to_string())
    }

    fn press_event(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn release_event(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// A primary-button press and release at `pos`, as one frame's events.
    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![press_event(pos), release_event(pos)]
    }

    /// One whole frame of `app` with `events`, at `size`.
    fn frame(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// `passes` whole frames with no input, returning the last one's output.
    fn settle(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        size: egui::Vec2,
        passes: usize,
    ) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..passes {
            last = Some(frame(ctx, app, Vec::new(), size));
        }
        last.expect("at least one pass")
    }

    /// Like [`frame`], but with `RawInput::time` set explicitly to `time`
    /// instead of left for egui to derive from the real wall clock (`frame`/
    /// `settle` above never set it at all). Needed so a `scroll_to_me`
    /// animation (`ScrollAnimation::default()`'s own bounded duration)
    /// reliably runs - and, just as importantly, reliably *fails to
    /// complete* when it must not - within a fixed, known number of test
    /// passes, the same reason `panel_view.rs`'s own `drive_menu_lets_a_
    /// manual_wheel_scroll_stick_until_the_highlight_changes` advances
    /// simulated time explicitly rather than relying on however much real
    /// time a test happens to take to run.
    fn frame_timed(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        events: Vec<egui::Event>,
        size: egui::Vec2,
        time: f64,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out
    }

    /// A vertical mouse-wheel scroll of `delta_y`, with the pointer at `pos`
    /// (a wheel event only scrolls whatever is under the pointer), as one
    /// frame's events - mirrors `panel_view.rs`'s own drive-menu scroll test.
    fn wheel_events(pos: egui::Pos2, delta_y: f32) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, delta_y),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// A `CommanderApp` with the left panel (active) in `l_dir` and the
    /// right in `r_dir`, a fixed `[C:\, D:\]` drive list, `settings_location`
    /// in a fresh tempdir, and `settings.command_history.commands` set to
    /// the F30 example history.
    fn app_in(
        l_dir: &std::path::Path,
        r_dir: &std::path::Path,
        mode: DriveSelector,
    ) -> (tempfile::TempDir, SettingsLocation, CommanderApp) {
        let settings_dir = tempfile::tempdir().unwrap();
        let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
        let left = PanelState::open(l_dir.to_path_buf()).unwrap();
        let right = PanelState::open(r_dir.to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings_location = Some(loc.clone());
        state.settings.panels.drive_selector = mode;
        state.active = Side::Left;
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        state.settings.command_history.commands = example_history();
        (settings_dir, loc, CommanderApp::new(state))
    }

    fn tmp_pair() -> (tempfile::TempDir, tempfile::TempDir) {
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
    }

    fn popup_open(app: &CommanderApp) -> bool {
        app.state.history_menu.is_some()
    }

    fn highlighted(app: &CommanderApp) -> Option<usize> {
        app.state
            .history_menu
            .as_ref()
            .expect("the history popup should be open")
            .highlighted
    }

    fn has_command_line_focus(ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(command_line::command_line_id()))
    }

    fn field_rect(ctx: &egui::Context) -> egui::Rect {
        ctx.read_response(command_line::command_line_id())
            .expect("the command-line field should have been painted")
            .rect
    }

    fn cursor_at_end(ctx: &egui::Context, text: &str) -> bool {
        let state = egui::text_edit::TextEditState::load(ctx, command_line::command_line_id())
            .expect("the field's TextEditState should have been stored");
        let expected = egui::text::CCursor::new(text.chars().count());
        state
            .cursor
            .char_range()
            .is_some_and(|range| range.primary == expected && range.secondary == expected)
    }

    /// The painted `Area` rect of the history popup.
    fn popup_area(ctx: &egui::Context) -> egui::Rect {
        ctx.memory(|m| m.area_rect(egui::Id::new("history_menu")))
            .expect("the history popup should have been drawn")
    }

    fn collect_text_shapes<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text_shape) => out.push(text_shape),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect_text_shapes(s, out)),
            _ => {}
        }
    }

    /// Every painted text shape, in paint order.
    fn text_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::epaint::TextShape> {
        let mut out = Vec::new();
        for clipped in shapes {
            collect_text_shapes(&clipped.shape, &mut out);
        }
        out
    }

    fn painted_rect(text: &egui::epaint::TextShape) -> egui::Rect {
        egui::Rect::from_min_size(text.pos, text.galley.size())
    }

    /// The painted text shapes whose text is exactly `name`, in paint order.
    fn texts_named<'a>(
        shapes: &'a [egui::epaint::ClippedShape],
        name: &str,
    ) -> Vec<&'a egui::epaint::TextShape> {
        text_shapes(shapes)
            .into_iter()
            .filter(|t| t.galley.job.text == name)
            .collect()
    }

    /// The painted rect of the first text shape whose text is exactly `name`.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], name: &str) -> Option<egui::Rect> {
        texts_named(shapes, name)
            .into_iter()
            .map(painted_rect)
            .next()
    }

    /// The smallest painted `Shape::Rect` containing `inner`, with its fill -
    /// mirrors `bookmark_menu_tests::tightest_rect_containing`.
    fn tightest_rect_containing(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<(egui::Rect, egui::Color32)> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            best: &mut Option<(egui::Rect, egui::Color32)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.contains_rect(inner)
                        && best.is_none_or(|(b, _)| candidate.area() < b.area())
                    {
                        *best = Some((candidate, rect_shape.fill));
                    }
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, inner, best)),
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    /// `side`'s own table area rect: the `list_background`-filled rect with
    /// the table area's own `CONTAINER_RADIUS` (mirrors `command_line_
    /// visibility_tests::table_area_rect`, parameterized on `fill` so it
    /// works for any theme, not just `test_palette()`'s fixed one).
    fn table_area_rect(
        shapes: &[egui::epaint::ClippedShape],
        fill: egui::Color32,
        side: Side,
    ) -> egui::Rect {
        fn walk(shape: &egui::Shape, fill: egui::Color32, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape)
                    if rect_shape.fill == fill
                        && rect_shape.corner_radius
                            == egui::CornerRadius::same(palette::CONTAINER_RADIUS) =>
                {
                    out.push(rect_shape.rect);
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, fill, out)),
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, fill, &mut rects);
        }
        rects.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(
            rects.len(),
            2,
            "both panels' table areas should be painted, got {rects:?}"
        );
        match side {
            Side::Left => rects[0],
            Side::Right => rects[1],
        }
    }

    fn assert_close(actual: egui::Pos2, expected: egui::Pos2, what: &str) {
        assert!(
            (actual.x - expected.x).abs() <= 1.0 && (actual.y - expected.y).abs() <= 1.0,
            "{what}: expected about {expected:?} (within 1px), got {actual:?}"
        );
    }

    struct RecordingLauncher {
        requests: Rc<RefCell<Vec<LaunchRequest>>>,
    }
    impl Launcher for RecordingLauncher {
        fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
            self.requests.borrow_mut().push(request.clone());
            Ok(())
        }
    }

    /// Opens the popup directly through the model (`Command::HistoryMenu`),
    /// the same shortcut `tests/app.rs`'s own T101 tests use - the keyboard
    /// tests below drive the real key event instead; these are for the
    /// mouse/rendering tests, which aren't about the opening key itself.
    fn open_popup_directly(app: &mut CommanderApp) {
        app.state.dispatch(Command::HistoryMenu);
    }

    // ---- F30.9 examples ----

    /// F30.9's main, continued example: Ctrl+Up from the panels opens the
    /// popup (row shown, field focused, all five listed, newest highlighted);
    /// Up, Up highlights `dir /b`; Ctrl+Down highlights `git log --oneline`;
    /// Enter puts it in the field (nothing launched); a second Enter launches
    /// it, clears the field and hides the row, and records the history in
    /// its new order.
    #[test]
    fn main_flow_ctrl_up_through_second_enter_launches_and_records() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let requests = Rc::new(RefCell::new(Vec::new()));
        app.state.launcher = Box::new(RecordingLauncher {
            requests: Rc::clone(&requests),
        });
        let ctx = egui::Context::default();
        settle(&ctx, &mut app, SIZE, 1);
        assert!(app.command_line_panel_rect.is_none(), "sanity: row hidden");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 2);

        assert!(
            app.command_line_panel_rect.is_some(),
            "the row should appear"
        );
        assert!(has_command_line_focus(&ctx), "the field should have focus");
        assert!(popup_open(&app));
        assert_eq!(app.state.command_line, "");
        assert_eq!(highlighted(&app), Some(4), "notepad todo.txt is newest");
        assert!(app.state.search.is_none());

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(highlighted(&app), Some(2), "dir /b");
        assert_eq!(
            app.state.command_line, "",
            "moving the highlight never edits the field"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, ctrl())],
            SIZE,
        );
        assert_eq!(highlighted(&app), Some(3), "git log --oneline");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "git log --oneline");
        assert!(has_command_line_focus(&ctx));
        assert!(cursor_at_end(&ctx, "git log --oneline"));
        assert!(requests.borrow().is_empty(), "nothing launched by choosing");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(requests.borrow().len(), 1, "the second Enter launches it");
        assert_eq!(app.state.command_line, "");
        assert!(app.command_line_panel_rect.is_none(), "the row hides again");
        assert_eq!(
            app.state.settings.command_history.commands,
            vec![
                "cd D:\\Projects",
                "git status",
                "dir /b",
                "notepad todo.txt",
                "git log --oneline",
            ]
        );
        match crate::settings::load_from(&loc.file()) {
            crate::settings::LoadOutcome::Loaded(loaded) => assert_eq!(
                loaded.command_history.commands,
                app.state.settings.command_history.commands
            ),
            other => panic!("expected the settings file to load back, got {other:?}"),
        }
    }

    /// F30.9: typing `git` then Ctrl+Up filters to the two `git` entries with
    /// the newest highlighted; typing ` s` narrows to `git status`; two
    /// Backspaces widen back to both, with `git log --oneline` highlighted
    /// again; typing `X` gives no match (Enter does nothing); Esc closes the
    /// popup and the field holds `gitX` with focus.
    #[test]
    fn typing_filters_then_esc_closes_keeping_the_typed_text() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![text_event("g"), text_event("i"), text_event("t")],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(app.state.command_line, "git");
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        assert!(popup_open(&app));
        assert_eq!(highlighted(&app), Some(3), "git log --oneline is newest");

        frame(&ctx, &mut app, vec![text_event(" "), text_event("s")], SIZE);
        assert_eq!(app.state.command_line, "git s");
        assert_eq!(highlighted(&app), Some(1), "only git status matches");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Backspace, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Backspace, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(app.state.command_line, "git");
        assert_eq!(highlighted(&app), Some(3));

        frame(&ctx, &mut app, vec![text_event("X")], SIZE);
        assert_eq!(app.state.command_line, "gitX");
        assert_eq!(highlighted(&app), None);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(
            popup_open(&app),
            "Enter with nothing highlighted does nothing"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "gitX");
        assert!(
            has_command_line_focus(&ctx),
            "Esc on a non-empty field keeps focus"
        );
    }

    /// F30.9: typing `dir` then Ctrl+Down opens the popup with the single
    /// match (`dir /b`) highlighted, and a click on that row fills the field.
    #[test]
    fn typing_dir_ctrl_down_then_click_the_only_match() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![text_event("d"), text_event("i"), text_event("r")],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, ctrl())],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert_eq!(highlighted(&app), Some(2));

        let row = text_rect(&out.shapes, "dir /b").expect("the only match should be painted");
        frame(&ctx, &mut app, click_events(row.center()), SIZE);

        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "dir /b");
    }

    /// F30.9: with the popup open, a click on a panel row closes it, moves
    /// the cursor, and takes the field's focus away.
    #[test]
    fn click_on_a_panel_row_closes_the_popup_and_moves_the_cursor() {
        let (l_dir, r_dir) = tmp_pair();
        std::fs::File::create(l_dir.path().join("zzz_target.txt")).unwrap();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert!(popup_open(&app));

        let row = text_rect(&out.shapes, "zzz_target").expect("the file's row should be painted");
        // The row's own Name-cell text is only a few pixels wide ("zzz_
        // target" stem) - click further right within the same row, as
        // `drive_menu_tests`' own equivalent click does, so the press lands
        // inside the row's clickable area rather than right at its text's
        // own tight edge.
        let click_pos = row.center() + egui::vec2(200.0, 0.0);
        frame(&ctx, &mut app, click_events(click_pos), SIZE);

        assert!(!popup_open(&app));
        assert!(!has_command_line_focus(&ctx));
        assert_eq!(
            app.state.left.entries[app.state.left.cursor].name,
            "zzz_target.txt"
        );
    }

    /// F30.9: with the popup open, Tab, Ctrl+D and Alt+F1 change nothing and
    /// the popup stays open.
    #[test]
    fn tab_ctrl_d_and_alt_f1_change_nothing_while_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        settle(&ctx, &mut app, SIZE, 1);
        let active_before = app.state.active;

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Tab, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(&ctx, &mut app, vec![key_press(egui::Key::D, ctrl())], SIZE);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
            SIZE,
        );

        assert!(popup_open(&app));
        assert_eq!(app.state.active, active_before, "Tab did not switch panels");
        assert!(app.state.bookmark_menu.is_none(), "Ctrl+D opened nothing");
        assert!(app.state.drive_menu.is_none(), "Alt+F1 opened nothing");
    }

    /// F30.9: with a quick search open, Ctrl+Up closes the search and opens
    /// the popup.
    #[test]
    fn quick_search_open_ctrl_up_closes_search_and_opens_popup() {
        let (l_dir, r_dir) = tmp_pair();
        std::fs::File::create(l_dir.path().join("a.txt")).unwrap();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.dispatch(Command::QuickSearchType('a'));
        assert!(app.state.search.is_some(), "sanity: search is open");
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );

        assert!(app.state.search.is_none());
        assert!(popup_open(&app));
    }

    /// F30.9: with the bookmark popup open, Ctrl+Up moves the highlighted
    /// bookmark and does not open the history popup; with the drive menu
    /// open, Ctrl+Up does nothing.
    #[test]
    fn ctrl_up_with_bookmark_popup_or_drive_menu_open_does_not_open_history() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state
            .settings
            .bookmarks
            .paths
            .push(l_dir.path().display().to_string());
        app.state
            .settings
            .bookmarks
            .paths
            .push(r_dir.path().display().to_string());
        app.state.dispatch(Command::BookmarkMenu);
        assert!(app.state.bookmark_menu.is_some());
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        assert!(app.state.history_menu.is_none());
        assert!(app.state.bookmark_menu.is_some());

        app.state.close_bookmark_menu();
        app.state.dispatch(Command::DriveMenu(Side::Left));
        assert!(app.state.drive_menu.is_some());
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        assert!(app.state.history_menu.is_none());
    }

    /// F30.9: with a modal dialog open (F7's MkDir), Ctrl+Up does nothing.
    #[test]
    fn ctrl_up_does_nothing_with_a_dialog_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.dispatch(Command::MkDir);
        assert!(matches!(app.state.dialog, Some(Dialog::MkDir { .. })));
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );

        assert!(app.state.history_menu.is_none());
        assert!(matches!(app.state.dialog, Some(Dialog::MkDir { .. })));
    }

    /// F30.9: with the path field focused, Ctrl+Up opens nothing.
    #[test]
    fn ctrl_up_with_the_path_field_focused_opens_nothing() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.begin_path_edit(Side::Left);
        let ctx = egui::Context::default();
        settle(&ctx, &mut app, SIZE, 1);
        ctx.memory_mut(|m| m.request_focus(panel_view::path_edit_id(Side::Left)));
        settle(&ctx, &mut app, SIZE, 1);

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );

        assert!(app.state.history_menu.is_none());
    }

    /// F30.9: with an empty history, Ctrl+Up shows "No commands yet.", and
    /// Enter, Up and Down do nothing.
    #[test]
    fn empty_history_shows_no_commands_yet_and_keys_do_nothing() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.command_history.commands.clear();
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert!(popup_open(&app));
        assert_eq!(highlighted(&app), None);
        assert!(texts_named(&out.shapes, NO_HISTORY)
            .into_iter()
            .any(|t| popup_area(&ctx).contains_rect(painted_rect(t))));

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(
            popup_open(&app),
            "none of these should close or choose anything"
        );
    }

    // ---- keys ----

    #[test]
    fn ctrl_up_from_the_panels_opens_shows_focuses_and_search_stays_none() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        settle(&ctx, &mut app, SIZE, 1);
        assert!(app.command_line_panel_rect.is_none());

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );

        assert!(app.command_line_panel_rect.is_some());
        assert!(has_command_line_focus(&ctx));
        assert!(popup_open(&app));
        assert!(app.state.search.is_none());
    }

    #[test]
    fn ctrl_up_then_text_g_in_the_same_batch_opens_and_fills_the_field() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl()), text_event("g")],
            SIZE,
        );

        assert!(popup_open(&app));
        assert_eq!(app.state.command_line, "g");
    }

    /// 5.17 "Keyboard (F30)" step 7's own mid-batch check
    /// (`handle_panel_keyboard`: "if `state.history_menu.is_some()`, return
    /// `history_menu_event`"), covered directly: Ctrl+Up opens the popup,
    /// and the plain ArrowUp right after it in the very same batch must
    /// already reach the just-opened popup (moving the highlight) instead
    /// of being dropped or misrouted to the panels (a mutation removing
    /// this check still passes every other test, since `Text("g")` reaches
    /// the field through the ordinary F12.2 typing path regardless).
    #[test]
    fn ctrl_up_then_arrow_up_in_the_same_batch_moves_the_highlight_into_the_just_opened_popup() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        settle(&ctx, &mut app, SIZE, 1);
        let cursor_before = app.state.active_panel().cursor;

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::ArrowUp, ctrl()),
                key_press(egui::Key::ArrowUp, egui::Modifiers::NONE),
            ],
            SIZE,
        );

        assert!(popup_open(&app));
        assert_eq!(
            highlighted(&app),
            Some(3),
            "one step back from the newest (index 4) - the later ArrowUp \
             must have already reached the popup this same batch"
        );
        assert_eq!(
            app.state.active_panel().cursor,
            cursor_before,
            "the panel's own cursor must stay put"
        );
    }

    /// Same mid-batch check, from the other direction it must guard against
    /// (the "Alt-arming-drop-condition", M2): an Alt+letter key with no
    /// following text event arms a quick search; Ctrl+Up right after it in
    /// the same batch must still open the history popup, and the armed key
    /// must be dropped rather than falling back to starting a quick search
    /// once the batch ends (mirrors `alt_c_then_alt_f1_in_one_frame_opens_
    /// the_menu_and_no_quick_search` in the drive-menu tests).
    #[test]
    fn alt_c_then_ctrl_up_in_one_batch_drops_the_armed_key_and_opens_the_popup() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();

        frame(
            &ctx,
            &mut app,
            vec![
                key_press(egui::Key::C, egui::Modifiers::ALT),
                key_press(egui::Key::ArrowUp, ctrl()),
            ],
            SIZE,
        );

        assert!(popup_open(&app), "Ctrl+Up still opens the popup");
        assert!(
            app.state.search.is_none(),
            "the armed Alt+C must not fall back to a quick search once the \
             history popup has opened"
        );
    }

    /// F30.3: with the field already focused and holding `abc` (cursor at
    /// 1), Ctrl+Up keeps the text and moves the cursor to the end.
    #[test]
    fn ctrl_up_with_the_field_focused_moves_the_cursor_to_the_end() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        frame(
            &ctx,
            &mut app,
            vec![text_event("a"), text_event("b"), text_event("c")],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(app.state.command_line, "abc");
        let mut state =
            egui::text_edit::TextEditState::load(&ctx, command_line::command_line_id()).unwrap();
        let one = egui::text::CCursor::new(1);
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(one)));
        state.store(&ctx, command_line::command_line_id());

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );

        assert_eq!(app.state.command_line, "abc");
        assert!(cursor_at_end(&ctx, "abc"));
    }

    /// F30.6: while open, Up/Down move the highlight and touch neither the
    /// field nor the active panel's cursor; Space and typed text go into the
    /// field; Backspace edits the field (not `GoUp`); Delete does not delete
    /// files; F7 opens no dialog; Tab/Ctrl+PageUp/Ctrl+D/Ctrl+F3/Alt+F1
    /// change nothing.
    #[test]
    fn editing_keys_reach_the_field_and_navigation_keys_do_nothing_while_open() {
        let (l_dir, r_dir) = tmp_pair();
        std::fs::File::create(l_dir.path().join("a.txt")).unwrap();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        settle(&ctx, &mut app, SIZE, 1);
        let cursor_before = app.state.left.cursor;

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(app.state.command_line, "");
        assert_eq!(app.state.left.cursor, cursor_before);

        frame(
            &ctx,
            &mut app,
            vec![text_event("x"), text_event(" "), text_event("y")],
            SIZE,
        );
        assert_eq!(app.state.command_line, "x y");

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Backspace, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(app.state.command_line, "x ");
        assert_eq!(
            app.state.left.path,
            l_dir.path().to_path_buf(),
            "Backspace must not go up"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Delete, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(l_dir.path().join("a.txt").exists());

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F7, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(app.state.dialog.is_none());

        let active_before = app.state.active;
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Tab, egui::Modifiers::NONE)],
            SIZE,
        );
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::PageUp, ctrl())],
            SIZE,
        );
        frame(&ctx, &mut app, vec![key_press(egui::Key::D, ctrl())], SIZE);
        frame(&ctx, &mut app, vec![key_press(egui::Key::F3, ctrl())], SIZE);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::F1, egui::Modifiers::ALT)],
            SIZE,
        );

        assert!(popup_open(&app));
        assert_eq!(app.state.active, active_before);
        assert_eq!(app.state.left.path, l_dir.path().to_path_buf());
        assert!(app.state.bookmark_menu.is_none());
        assert!(app.state.drive_menu.is_none());
    }

    /// F30.6/F12.4: Esc on a non-empty field only closes the popup, keeping
    /// the field's text and focus; a second Esc then clears the field (F12.4)
    /// and hides the row.
    #[test]
    fn esc_on_a_non_empty_field_closes_popup_then_second_esc_clears_it() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        frame(&ctx, &mut app, vec![text_event("x")], SIZE);
        settle(&ctx, &mut app, SIZE, 1);
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        assert!(popup_open(&app));

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "x");
        assert!(
            has_command_line_focus(&ctx),
            "F30.6: the field keeps its focus"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(app.state.command_line, "", "F12.4: a second Esc clears it");
        assert!(app.command_line_panel_rect.is_none(), "the row hides again");
    }

    /// Finding 18/T104 (deliberate deviation): Esc on an *empty* field while
    /// the popup is open closes the popup *and* gives focus back to the
    /// panels in the same keystroke, so an accidental Ctrl+Up (e.g. a
    /// missing Fn key turning Ctrl+PageUp into Ctrl+Up) only needs one Esc,
    /// not two, to fully recover.
    #[test]
    fn esc_on_an_empty_field_closes_popup_and_releases_focus_in_one_step() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        settle(&ctx, &mut app, SIZE, 1);
        assert!(
            app.command_line_panel_rect.is_none(),
            "sanity: row hidden, field empty"
        );

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        assert!(popup_open(&app));
        assert!(has_command_line_focus(&ctx));
        assert_eq!(app.state.command_line, "");

        // MAJOR 3 (code review of T102): a settle pass here, before Esc, is
        // load-bearing, not cosmetic - egui's own `TextEdit::event_filter`
        // escape handling (`set_focus_lock_filter`) only applies once the
        // field `had_focus_last_frame`, which needs one whole frame where
        // the field is already focused to register. Sending Esc on the very
        // same frame right after Ctrl+Up (with no settle in between) would
        // let egui's own default Escape handling drop the field's focus on
        // its own, passing this test even with Finding 18's own fix
        // disabled (the reviewer confirmed this concretely).
        settle(&ctx, &mut app, SIZE, 2);
        assert!(popup_open(&app), "sanity: settling alone changes nothing");
        assert!(has_command_line_focus(&ctx));

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);

        assert!(!popup_open(&app));
        assert!(
            !has_command_line_focus(&ctx),
            "one Esc on an empty field should give focus back to the panels"
        );
        assert!(
            app.command_line_panel_rect.is_none(),
            "the row hides again, in one step"
        );
    }

    /// F30.7: Enter on the highlighted entry fills the field (cursor at the
    /// end), closes the popup and launches nothing; a second Enter launches
    /// it.
    #[test]
    fn enter_chooses_then_a_second_enter_launches() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let requests = Rc::new(RefCell::new(Vec::new()));
        app.state.launcher = Box::new(RecordingLauncher {
            requests: Rc::clone(&requests),
        });
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(highlighted(&app), Some(4));

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "notepad todo.txt");
        assert!(cursor_at_end(&ctx, "notepad todo.txt"));
        assert!(requests.borrow().is_empty());

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        assert_eq!(requests.borrow().len(), 1);
    }

    // ---- rendering ----

    /// F30.4: the popup's bottom-left corner is the field's top-left corner,
    /// and its width matches the field's, for every built-in theme.
    #[test]
    fn popup_bottom_left_and_width_match_the_field() {
        for (name, _colors) in crate::theme::BUILTIN_THEMES {
            let (l_dir, r_dir) = tmp_pair();
            let (_settings_dir, _loc, mut app) =
                app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
            app.state.settings.theme.active = name.to_string();
            let theme = name;
            let ctx = egui::Context::default();
            open_popup_directly(&mut app);
            settle(&ctx, &mut app, SIZE, 2);

            let field = field_rect(&ctx);
            let area = popup_area(&ctx);
            assert_close(
                area.left_bottom(),
                field.left_top(),
                "popup bottom-left vs field top-left",
            );
            assert!(
                (area.width() - field.width()).abs() <= 1.0,
                "popup width {} vs field width {} for {theme:?}",
                area.width(),
                field.width()
            );
        }
    }

    /// F30.4/Q148: rows are listed oldest at the top, newest at the bottom,
    /// and the hint line is visible.
    #[test]
    fn rows_are_in_history_order_and_the_hint_is_visible() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);

        let mut ys = Vec::new();
        for text in example_history() {
            let rect = text_rect(&out.shapes, &text)
                .unwrap_or_else(|| panic!("row {text:?} should be painted"));
            ys.push(rect.top());
        }
        let mut sorted = ys.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(ys, sorted, "rows should be oldest-at-top, newest-at-bottom");
        assert!(
            text_rect(&out.shapes, HINT).is_some(),
            "the hint line should be visible"
        );
    }

    /// F30.4 (5.7): the highlighted row is filled `accent` with `on_accent`
    /// text. `egui`'s own "selected" colour fades in over several frames
    /// once a widget is first painted (the same transition `bookmark_menu_
    /// tests::the_highlighted_entry_is_on_accent_over_accent` settles 30
    /// passes for), so this settles well past that before reading colours.
    #[test]
    fn the_highlighted_row_is_on_accent_over_accent() {
        for (name, _colors) in crate::theme::BUILTIN_THEMES {
            let (l_dir, r_dir) = tmp_pair();
            let (_settings_dir, _loc, mut app) =
                app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
            app.state.settings.theme.active = name.to_string();
            let ctx = egui::Context::default();
            open_popup_directly(&mut app);
            let out = settle(&ctx, &mut app, SIZE, 30);
            let palette = palette::Palette::from(&app.state.current_theme());

            let text = texts_named(&out.shapes, "notepad todo.txt")
                .into_iter()
                .next()
                .unwrap_or_else(|| {
                    panic!("the highlighted (newest) row should be painted for {name:?}")
                });
            let color = text.override_text_color.unwrap_or(text.fallback_color);
            assert_eq!(color, palette.on_accent, "for theme {name:?}");
            let (_, fill) = tightest_rect_containing(&out.shapes, painted_rect(text))
                .unwrap_or_else(|| {
                    panic!("the highlighted row's fill should be painted for {name:?}")
                });
            assert_eq!(fill, palette.accent, "for theme {name:?}");
        }
    }

    /// F30.4: with an empty history, "No commands yet."; with entries but no
    /// match, "No matching commands.".
    #[test]
    fn empty_states_show_their_own_text() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.command_history.commands.clear();
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert!(text_rect(&out.shapes, NO_HISTORY).is_some());

        app.state.settings.command_history.commands = example_history();
        app.state.command_line = "zz".to_string();
        app.state.history_menu.as_mut().unwrap().query = "not yet synced".to_string();
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert!(text_rect(&out.shapes, NO_MATCH).is_some());
    }

    /// 5.17 "Keeping the bottom edge on the field": the popup's *painted*
    /// content (not `ctx.memory`'s own `area_rect`, which `Prepared::end`
    /// always re-centers on the pivot using the frame's just-measured size
    /// by construction, whatever was actually painted - the reviewer's
    /// MAJOR 1 finding) must already be at its final, correct position on
    /// the very frame the row count changes, not just on a later, settled
    /// frame. Checked via the hint line's own painted `text_rect`: capture
    /// it on the frame the row count actually changes, then again after one
    /// more, otherwise-idle settle pass (same row count, so that pass's own
    /// placement is necessarily correct) - without T102's fix, the changing
    /// frame paints the hint at the *previous* frame's (stale) position,
    /// which differs from the settled one by several row heights; with the
    /// fix, both already agree, within 1px. Checked in both directions:
    /// shrinking (5 matches -> 2, typing `git`) and growing (2 -> 5, three
    /// Backspaces back to an empty field).
    #[test]
    fn popup_bottom_stays_on_the_field_top_when_the_row_count_changes() {
        // Shrinking: 5 matches -> 2. `max_passes` is pinned to 1 (the MAJOR
        // fix, fix round 3): with the row-count-tracking `request_discard`
        // fallback removed, the up-front geometry block plus `.constrain
        // (false)` must already keep the popup correctly placed on the very
        // frame the row count changes with *no* extra discard pass
        // available at all - not just "within the one pass `request_discard`
        // could still buy", simulating a frame where something else already
        // spent the budget `Context::run`'s own default of 2 would
        // otherwise leave.
        {
            let (l_dir, r_dir) = tmp_pair();
            let (_settings_dir, _loc, mut app) =
                app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
            let ctx = egui::Context::default();
            ctx.options_mut(|o| o.max_passes = 1.try_into().unwrap());
            open_popup_directly(&mut app);
            settle(&ctx, &mut app, SIZE, 2);
            assert_eq!(highlighted(&app), Some(4));

            let changed = frame(
                &ctx,
                &mut app,
                vec![text_event("g"), text_event("i"), text_event("t")],
                SIZE,
            );
            assert_eq!(app.state.command_line, "git");
            assert_eq!(highlighted(&app), Some(3), "2 matches now (shrinking)");
            let hint_changed = text_rect(&changed.shapes, HINT)
                .expect("the hint should already be painted on the changing frame");

            let settled = settle(&ctx, &mut app, SIZE, 1);
            let hint_settled = text_rect(&settled.shapes, HINT)
                .expect("the hint should be painted on the settled frame");

            assert!(
                (hint_changed.top() - hint_settled.top()).abs() <= 1.0
                    && (hint_changed.bottom() - hint_settled.bottom()).abs() <= 1.0,
                "shrinking: hint painted at {hint_changed:?} on the changing \
                 frame, but the (correct) settled position is \
                 {hint_settled:?} - the changing frame must already match it"
            );
        }

        // Growing: 2 matches -> 5.
        {
            let (l_dir, r_dir) = tmp_pair();
            let (_settings_dir, _loc, mut app) =
                app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
            let ctx = egui::Context::default();
            app.state.command_line = "git".to_string();
            open_popup_directly(&mut app);
            settle(&ctx, &mut app, SIZE, 2);
            assert_eq!(highlighted(&app), Some(3), "2 matches to start (git)");

            let changed = frame(
                &ctx,
                &mut app,
                vec![
                    key_press(egui::Key::Backspace, egui::Modifiers::NONE),
                    key_press(egui::Key::Backspace, egui::Modifiers::NONE),
                    key_press(egui::Key::Backspace, egui::Modifiers::NONE),
                ],
                SIZE,
            );
            assert_eq!(app.state.command_line, "");
            assert_eq!(highlighted(&app), Some(4), "all 5 match now (growing)");
            let hint_changed = text_rect(&changed.shapes, HINT)
                .expect("the hint should already be painted on the changing frame");

            let settled = settle(&ctx, &mut app, SIZE, 1);
            let hint_settled = text_rect(&settled.shapes, HINT)
                .expect("the hint should be painted on the settled frame");

            assert!(
                (hint_changed.top() - hint_settled.top()).abs() <= 1.0
                    && (hint_changed.bottom() - hint_settled.bottom()).abs() <= 1.0,
                "growing: hint painted at {hint_changed:?} on the changing \
                 frame, but the (correct) settled position is \
                 {hint_settled:?} - the changing frame must already match it"
            );
        }

        // Growing: 0 matches ("No matching commands.") -> 5 (the ux-
        // reviewer's bug 2: the empty-state case, not just a shrink between
        // two non-empty row counts).
        {
            let (l_dir, r_dir) = tmp_pair();
            let (_settings_dir, _loc, mut app) =
                app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
            let ctx = egui::Context::default();
            app.state.command_line = "zz".to_string();
            open_popup_directly(&mut app);
            let out = settle(&ctx, &mut app, SIZE, 2);
            assert_eq!(highlighted(&app), None, "nothing matches `zz`");
            assert!(
                text_rect(&out.shapes, NO_MATCH).is_some(),
                "sanity: starts on the empty-match state"
            );

            let changed = frame(
                &ctx,
                &mut app,
                vec![
                    key_press(egui::Key::Backspace, egui::Modifiers::NONE),
                    key_press(egui::Key::Backspace, egui::Modifiers::NONE),
                ],
                SIZE,
            );
            assert_eq!(app.state.command_line, "");
            assert_eq!(
                highlighted(&app),
                Some(4),
                "all 5 match now (growing from 0)"
            );
            assert!(
                text_rect(&changed.shapes, "notepad todo.txt").is_some(),
                "the newest row should already be painted on the very frame \
                 the list goes from empty to full"
            );
            let hint_changed = text_rect(&changed.shapes, HINT)
                .expect("the hint should already be painted on the changing frame");

            let settled = settle(&ctx, &mut app, SIZE, 1);
            let hint_settled = text_rect(&settled.shapes, HINT)
                .expect("the hint should be painted on the settled frame");

            assert!(
                (hint_changed.top() - hint_settled.top()).abs() <= 1.0
                    && (hint_changed.bottom() - hint_settled.bottom()).abs() <= 1.0,
                "growing from 0: hint painted at {hint_changed:?} on the \
                 changing frame, but the (correct) settled position is \
                 {hint_settled:?} - the changing frame must already match it"
            );
        }
    }

    /// F30.4: a command longer than the popup is cut with `…`, starting with
    /// its own first characters, and its tooltip would show the full text
    /// (checked here via the painted row's reconstructed, elided text -
    /// manual hover verification is noted in the task report).
    #[test]
    fn a_long_command_is_truncated_with_an_ellipsis() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let long = "notepad ".to_string() + &"very-long-segment-".repeat(30) + "todo.txt";
        app.state.settings.command_history.commands = vec![long.clone()];
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);

        let painted = text_shapes(&out.shapes)
            .into_iter()
            .find(|t| t.galley.job.text == long)
            .expect("the row's full (un-elided job) text should still be findable");
        let row_text = painted.galley.rows[0].text();
        assert!(
            row_text.ends_with('…'),
            "expected an ellipsis, got {row_text:?}"
        );
        assert!(
            long.starts_with(row_text.trim_end_matches('…')),
            "the visible prefix should match the command's own start"
        );
    }

    /// F30.4: with 40 entries, at most 12 rows are visible at once, the
    /// newest is visible when the popup opens, and the oldest is visible
    /// after moving the highlight all the way up.
    #[test]
    fn forty_entries_scroll_at_most_12_rows_visible() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let commands: Vec<String> = (0..40).map(|i| format!("cmd {i:02}")).collect();
        app.state.settings.command_history.commands = commands.clone();
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        // `ScrollArea`'s own smooth-scroll animation needs several settled
        // frames, like the colour fade `the_highlighted_row_is_on_accent_
        // over_accent` settles 30 passes for.
        let out = settle(&ctx, &mut app, SIZE, 30);
        assert_eq!(highlighted(&app), Some(39));
        assert!(
            text_rect(&out.shapes, "cmd 39").is_some(),
            "the newest should be visible when it opens"
        );

        let visible_rows = commands
            .iter()
            .filter(|c| text_rect(&out.shapes, c).is_some())
            .count();
        assert!(visible_rows <= 12, "got {visible_rows} visible rows");

        for _ in 0..39 {
            frame(
                &ctx,
                &mut app,
                vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
                SIZE,
            );
        }
        let out = settle(&ctx, &mut app, SIZE, 30);
        assert_eq!(highlighted(&app), Some(0));
        assert!(
            text_rect(&out.shapes, "cmd 00").is_some(),
            "the oldest should be visible after 39 Ups"
        );
    }

    /// F30.4: in a short window, the popup's top stays inside the window's
    /// content area and the hint stays visible. MINOR 3 (code review, fix
    /// round 3): with only 5 history entries and a ~300px window, the room
    /// clamp never actually engages (there is enough room anyway), so this
    /// used to pass even if `.min(room)` were deleted from the geometry
    /// computation. 40 entries and a ~260px window (confirmed by the
    /// reviewer to fail without the clamp) actually exercise it, and the
    /// assertions now also check the popup's bottom stays glued to the
    /// field's top (F30.4), not just that its top is in-bounds.
    #[test]
    fn short_window_clamps_the_popup_and_keeps_the_hint_visible() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let commands: Vec<String> = (0..40).map(|i| format!("cmd {i:02}")).collect();
        app.state.settings.command_history.commands = commands;
        let short: egui::Vec2 = egui::vec2(900.0, 260.0);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, short, 2);

        let area = popup_area(&ctx);
        let content_top = ctx.content_rect().top();
        assert!(
            area.top() >= content_top,
            "the popup's top should stay inside the window's content area \
             (>= {content_top}), got {area:?}"
        );
        let field = field_rect(&ctx);
        assert!(
            (area.bottom() - field.top()).abs() <= 1.0,
            "the popup's bottom should stay glued to the field's top \
             ({}), got {area:?}",
            field.top()
        );
        assert!(
            text_rect(&out.shapes, HINT).is_some(),
            "the hint should stay visible"
        );
    }

    // ---- mouse ----

    /// A click on a row chooses it, closes the popup, keeps the field
    /// focused, and launches nothing.
    #[test]
    fn click_on_a_row_chooses_it() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let requests = Rc::new(RefCell::new(Vec::new()));
        app.state.launcher = Box::new(RecordingLauncher {
            requests: Rc::clone(&requests),
        });
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let row = text_rect(&out.shapes, "git status").expect("the row should be painted");

        frame(&ctx, &mut app, click_events(row.center()), SIZE);

        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "git status");
        assert!(has_command_line_focus(&ctx));
        assert!(requests.borrow().is_empty());
    }

    /// F30.8's press-inside rule: a press on a row, then its release on a
    /// later frame, still chooses the row, and the popup stays open between
    /// the two frames.
    #[test]
    fn press_then_a_later_release_still_chooses_the_row() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let row = text_rect(&out.shapes, "git status").expect("the row should be painted");

        frame(&ctx, &mut app, vec![press_event(row.center())], SIZE);
        assert!(
            popup_open(&app),
            "the popup should still be open between press and release"
        );

        frame(&ctx, &mut app, vec![release_event(row.center())], SIZE);

        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "git status");
    }

    /// A click on the hint line keeps the popup open and the field focused -
    /// the ux-reviewer's bug 1 (real click timing): the press and the
    /// release are sent on *separate* frames, as a real click's always are
    /// (unlike `click_events`' single-frame synthetic pair, which happens to
    /// dodge the bug this guards against - see [`HistoryPopupOutput::
    /// pressed_inside`]'s doc comment). The popup must stay open and the
    /// field must keep its focus on *both* frames, including the release
    /// one - that is exactly the frame egui's `TextEdit` would otherwise
    /// have surrendered the field's focus on, via its default `SurrenderFocusOn::Clicks`.
    #[test]
    fn press_then_a_later_release_on_the_hint_keeps_the_popup_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let hint = text_rect(&out.shapes, HINT).expect("the hint should be painted");

        frame(&ctx, &mut app, vec![press_event(hint.center())], SIZE);
        assert!(
            popup_open(&app),
            "the popup should still be open right after the press"
        );
        assert!(
            has_command_line_focus(&ctx),
            "and the field should still have focus right after the press"
        );

        frame(&ctx, &mut app, vec![release_event(hint.center())], SIZE);

        assert!(
            popup_open(&app),
            "a press on the hint, released on a later frame, must not close \
             the popup"
        );
        assert!(
            has_command_line_focus(&ctx),
            "nor take the field's focus away"
        );
    }

    /// Same as above, but for the empty-state text ("No commands yet.") -
    /// also real-timed (press and release on separate frames).
    #[test]
    fn press_then_a_later_release_on_the_empty_state_text_keeps_the_popup_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.command_history.commands.clear();
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let empty_text =
            text_rect(&out.shapes, NO_HISTORY).expect("the empty-state text should be painted");

        frame(&ctx, &mut app, vec![press_event(empty_text.center())], SIZE);
        assert!(
            popup_open(&app),
            "the popup should still be open right after the press"
        );
        assert!(has_command_line_focus(&ctx));

        frame(
            &ctx,
            &mut app,
            vec![release_event(empty_text.center())],
            SIZE,
        );

        assert!(
            popup_open(&app),
            "a press on the empty-state text, released on a later frame, \
             must not close the popup"
        );
        assert!(
            has_command_line_focus(&ctx),
            "nor take the field's focus away"
        );
    }

    /// Same as above, but for the scroll bar's own track: a point inside the
    /// popup's painted area that is neither a row (rows stop short of the
    /// frame's own right margin) nor the hint line, in the margin strip
    /// along the popup's right edge where a vertical scroll bar paints (40
    /// entries, so the list actually scrolls).
    #[test]
    fn press_then_a_later_release_on_the_scroll_bar_track_keeps_the_popup_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let commands: Vec<String> = (0..40).map(|i| format!("cmd {i:02}")).collect();
        app.state.settings.command_history.commands = commands;
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 30);
        let row = text_rect(&out.shapes, "cmd 39").expect("the newest row should be painted");
        let area = popup_area(&ctx);
        let track_pos = egui::pos2(area.right() - 2.0, row.center().y);
        assert!(
            !row.contains(track_pos),
            "sanity: the chosen point must not be on the row itself, got \
             row {row:?} and point {track_pos:?}"
        );

        frame(&ctx, &mut app, vec![press_event(track_pos)], SIZE);
        assert!(
            popup_open(&app),
            "the popup should still be open right after the press"
        );
        assert!(has_command_line_focus(&ctx));

        frame(&ctx, &mut app, vec![release_event(track_pos)], SIZE);

        assert!(
            popup_open(&app),
            "a press on the scroll bar's track, released on a later frame, \
             must not close the popup"
        );
        assert!(
            has_command_line_focus(&ctx),
            "nor take the field's focus away"
        );
    }

    /// A click inside the field itself keeps the popup open.
    #[test]
    fn click_inside_the_field_keeps_the_popup_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        settle(&ctx, &mut app, SIZE, 2);
        let field = field_rect(&ctx);

        frame(&ctx, &mut app, click_events(field.center()), SIZE);

        assert!(popup_open(&app));
    }

    /// MINOR 1 (both re-reviews, fix round 3): a stale press latch must not
    /// leak from one opening of the popup into the next. Repro: press and
    /// hold inside the popup (on the hint), then Enter (while still held)
    /// chooses the highlighted entry and closes the popup (F30.7) -
    /// `history_popup` is gated on `history_menu.is_some()`, so it never
    /// runs again to see the eventual release while the popup stays closed,
    /// and the pre-fix latch (keyed off the exact release *event*, not "is a
    /// button currently down") was left `true`. Release the button, reopen
    /// the popup (Ctrl+Up), then click a panel row: without the fix, the
    /// stale latch makes `ui/mod.rs` re-request the field's focus on that
    /// click's frame (right after the `TextEdit` itself had already
    /// surrendered it, since the click lands outside the popup), so the
    /// popup incorrectly stays open and the field incorrectly keeps focus.
    /// Enter/`HistoryChoose`, not Esc, is the closing action here: unlike
    /// Esc, it isn't one of `egui::Memory::begin_pass`'s own specially
    /// handled keys, so it can't be confounded by that separate, unrelated
    /// timing wrinkle around a focused widget's `EventFilter` (see
    /// `esc_on_an_empty_field_closes_popup_and_releases_focus_in_one_step`'s
    /// own "MAJOR 3" comment) - this test is about the press latch only.
    #[test]
    fn a_stale_press_latch_does_not_leak_into_the_next_time_the_popup_opens() {
        let (l_dir, r_dir) = tmp_pair();
        std::fs::File::create(l_dir.path().join("zzz_target.txt")).unwrap();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let hint = text_rect(&out.shapes, HINT).expect("the hint should be painted");
        assert_eq!(
            highlighted(&app),
            Some(4),
            "sanity: notepad todo.txt (newest) is highlighted"
        );

        // Press inside the popup (on the hint) and hold.
        frame(&ctx, &mut app, vec![press_event(hint.center())], SIZE);
        assert!(popup_open(&app), "sanity: still open right after the press");
        assert!(has_command_line_focus(&ctx));

        // Enter, while still held, chooses the highlighted entry and closes
        // the popup (F30.7) - the press's eventual release will have
        // nowhere left to be seen by `history_popup`.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        assert!(
            !popup_open(&app),
            "sanity: Enter chose and closed the popup"
        );
        assert_eq!(app.state.command_line, "notepad todo.txt");
        assert!(
            has_command_line_focus(&ctx),
            "sanity: choosing keeps the field's focus (F30.7)"
        );

        // The button is released with the popup already closed.
        frame(&ctx, &mut app, vec![release_event(hint.center())], SIZE);

        // Reopen the popup.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        assert!(popup_open(&app), "sanity: reopened");
        let out = settle(&ctx, &mut app, SIZE, 2);

        // The first genuinely-outside click must behave normally - closing
        // the popup and moving the cursor, not stickily staying open.
        let row = text_rect(&out.shapes, "zzz_target").expect("the file's row should be painted");
        let click_pos = row.center() + egui::vec2(200.0, 0.0);
        frame(&ctx, &mut app, click_events(click_pos), SIZE);

        assert!(
            !popup_open(&app),
            "a stale press latch from the popup's previous, now-closed \
             session must not keep the reopened popup stuck open"
        );
        assert!(!has_command_line_focus(&ctx), "nor keep the field focused");
        assert_eq!(
            app.state.left.entries[app.state.left.cursor].name, "zzz_target.txt",
            "the click should still move the cursor, as any outside click \
             normally does"
        );
    }

    /// MINOR 2 (code review, fix round 3): `TextEdit` surrenders focus on
    /// *any* click (`any_click()`), not just a primary-button one, and
    /// F30.8's "a press inside the popup ... does not close it" has no
    /// button qualifier - so a right-click landing on the hint while the
    /// popup is open must latch (and so keep the popup open and the field
    /// focused) exactly as a primary-button press does in
    /// `press_then_a_later_release_on_the_hint_keeps_the_popup_open`.
    #[test]
    fn a_right_click_on_the_hint_keeps_the_popup_open() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let hint = text_rect(&out.shapes, HINT).expect("the hint should be painted");

        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: hint.center(),
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            SIZE,
        );
        assert!(
            popup_open(&app),
            "the popup should still be open right after the right-click press"
        );
        assert!(
            has_command_line_focus(&ctx),
            "and the field should still have focus right after the press"
        );

        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: hint.center(),
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            SIZE,
        );

        assert!(
            popup_open(&app),
            "a right-click on the hint, released on a later frame, must \
             not close the popup"
        );
        assert!(
            has_command_line_focus(&ctx),
            "nor take the field's focus away"
        );
    }

    /// Finding 21/T107 (found during T102's final review, fixed in the same
    /// round rather than deferred, since the one-line fix was already
    /// verified against the full suite): while a press that started inside
    /// the popup is still held, the field's focus is only re-requested when
    /// it has actually been lost - re-requesting unconditionally would
    /// install a fresh, unlocked `EventFilter` on every held frame,
    /// clobbering the locked filter `TextEdit` sets while focused and
    /// letting a held-down Esc fall through to egui's own default
    /// "Escape clears focus" handling, even for a non-empty field (F30.6
    /// says a non-empty field keeps its text *and* its focus when the popup
    /// closes).
    #[test]
    fn esc_while_a_press_is_held_inside_the_popup_keeps_the_fields_focus() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.command_line = "x".to_string();
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);
        let hint = text_rect(&out.shapes, HINT).expect("the hint should be painted");

        frame(&ctx, &mut app, vec![press_event(hint.center())], SIZE);
        assert!(popup_open(&app));
        assert!(has_command_line_focus(&ctx));

        // A few idle frames while the button stays held, mimicking eframe's
        // own automatic repaints - each one used to re-clobber the field's
        // locked `EventFilter` before this fix.
        settle(&ctx, &mut app, SIZE, 3);
        assert!(popup_open(&app), "sanity: still held, still open");
        assert!(has_command_line_focus(&ctx));

        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );

        assert!(
            !popup_open(&app),
            "Esc should still close the popup while the press is held"
        );
        assert!(
            has_command_line_focus(&ctx),
            "but the field, which holds text, must keep its focus (F30.6) - \
             not fall through to egui's own default Escape handling"
        );
        assert_eq!(app.state.command_line, "x", "and its text is unchanged");
    }

    // ---- closing ----

    /// F17.3: a close request with the popup open opens the close
    /// confirmation dialog and leaves `history_menu` `None`.
    #[test]
    fn a_close_request_opens_the_confirm_exit_dialog_and_closes_the_popup() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        open_popup_directly(&mut app);
        settle(&ctx, &mut app, SIZE, 1);
        assert!(popup_open(&app));

        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            ..Default::default()
        };
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        let mut out = ctx.run_ui(input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert!(matches!(app.state.dialog, Some(Dialog::ConfirmExit { .. })));
        assert!(app.state.history_menu.is_none());
    }

    // ---- F19.7 ----

    /// F19.7: with the popup open and closed (the field focused and holding
    /// `x` both times), the table areas, the path headers and the
    /// command-line field all keep the same rects.
    #[test]
    fn popup_open_or_closed_does_not_move_any_other_rect() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        let ctx = egui::Context::default();
        app.state.command_line = "x".to_string();
        settle(&ctx, &mut app, SIZE, 1);
        ctx.memory_mut(|m| m.request_focus(command_line::command_line_id()));
        let closed = settle(&ctx, &mut app, SIZE, 1);
        let palette = palette::Palette::from(&app.state.current_theme());
        let left_table_closed =
            table_area_rect(&closed.shapes, palette.list_background, Side::Left);
        let right_table_closed =
            table_area_rect(&closed.shapes, palette.list_background, Side::Right);
        let left_header_closed = text_rect(
            &closed.shapes,
            &app.state.display_path(&app.state.left.path),
        );
        let right_header_closed = text_rect(
            &closed.shapes,
            &app.state.display_path(&app.state.right.path),
        );
        let field_closed = field_rect(&ctx);

        open_popup_directly(&mut app);
        let opened = settle(&ctx, &mut app, SIZE, 2);
        assert!(popup_open(&app));
        let left_table_open = table_area_rect(&opened.shapes, palette.list_background, Side::Left);
        let right_table_open =
            table_area_rect(&opened.shapes, palette.list_background, Side::Right);
        let left_header_open = text_rect(
            &opened.shapes,
            &app.state.display_path(&app.state.left.path),
        );
        let right_header_open = text_rect(
            &opened.shapes,
            &app.state.display_path(&app.state.right.path),
        );
        let field_open = field_rect(&ctx);

        assert_eq!(left_table_closed, left_table_open, "left table area");
        assert_eq!(right_table_closed, right_table_open, "right table area");
        assert_eq!(left_header_closed, left_header_open, "left path header");
        assert_eq!(right_header_closed, right_header_open, "right path header");
        assert_eq!(field_closed, field_open, "command-line field");
    }

    // ---- full-chain integration (T99+T100+T101+T102 together) ----

    /// Full T99+T100+T101+T102 chain, through real UI frames, starting from
    /// a genuinely *cold* app with no history at all - every other test in
    /// this module pre-seeds `settings.command_history` with the F30
    /// example history via `app_in`, which exercises each task's own
    /// behaviour but never the hand-off between T100's recording and
    /// T101/T102's popup starting from nothing. This confirms the whole
    /// feature chain works together: Ctrl+Up on an empty, hidden row reveals
    /// it, focuses the field and opens the popup showing "No commands yet."
    /// in one action (F30.3's "it opens even when the history is empty");
    /// three different commands are then typed and run one at a time, each
    /// recorded in turn; Ctrl+Up again shows all three, oldest at the top
    /// with the newest highlighted; a click chooses one; it is edited; and
    /// running the edited text records it as a new, separate entry - with
    /// the settings file matching at every step.
    #[test]
    fn cold_start_builds_history_then_chooses_edits_and_reruns_end_to_end() {
        fn type_and_run(ctx: &egui::Context, app: &mut CommanderApp, text: &str) {
            let events = text.chars().map(|c| text_event(&c.to_string())).collect();
            frame(ctx, app, events, SIZE);
            settle(ctx, app, SIZE, 1);
            frame(
                ctx,
                app,
                vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
                SIZE,
            );
            settle(ctx, app, SIZE, 1);
        }

        let (l_dir, r_dir) = tmp_pair();
        std::fs::create_dir(l_dir.path().join("sub")).unwrap();
        let (_settings_dir, loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.command_history.commands.clear();
        let requests = Rc::new(RefCell::new(Vec::new()));
        app.state.launcher = Box::new(RecordingLauncher {
            requests: Rc::clone(&requests),
        });
        let ctx = egui::Context::default();
        settle(&ctx, &mut app, SIZE, 1);
        assert!(
            app.command_line_panel_rect.is_none(),
            "sanity: a cold app with no history starts with the row hidden"
        );

        // Ctrl+Up from the panels: reveals the row, focuses the field and
        // opens the popup, showing the empty-history text, all in one
        // action (F30.3).
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert!(
            app.command_line_panel_rect.is_some(),
            "the row should appear"
        );
        assert!(has_command_line_focus(&ctx), "the field should have focus");
        assert!(popup_open(&app));
        assert_eq!(highlighted(&app), None);
        assert!(
            texts_named(&out.shapes, NO_HISTORY)
                .into_iter()
                .any(|t| popup_area(&ctx).contains_rect(painted_rect(t))),
            "a cold, empty history should show 'No commands yet.'"
        );

        // Esc closes the popup without disturbing the (still empty) field.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert!(!popup_open(&app));

        // Type and run three different commands, built from nothing this
        // session: a successful `cd`, and two terminal commands (F21).
        type_and_run(&ctx, &mut app, "cd sub");
        assert_eq!(app.state.left.path, l_dir.path().join("sub"));
        assert_eq!(app.state.command_line, "");
        assert_eq!(app.state.settings.command_history.commands, vec!["cd sub"]);

        type_and_run(&ctx, &mut app, "dir /b");
        assert_eq!(
            requests.borrow().len(),
            1,
            "the terminal should have launched"
        );
        assert_eq!(
            app.state.settings.command_history.commands,
            vec!["cd sub", "dir /b"]
        );

        type_and_run(&ctx, &mut app, "git status");
        assert_eq!(requests.borrow().len(), 2);
        assert_eq!(
            app.state.settings.command_history.commands,
            vec!["cd sub", "dir /b", "git status"]
        );

        // Ctrl+Up again: the popup now shows all three, built from nothing
        // this session, oldest at the top with the newest highlighted.
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
        );
        let out = settle(&ctx, &mut app, SIZE, 2);
        assert!(popup_open(&app));
        assert_eq!(highlighted(&app), Some(2), "git status is newest");
        let mut ys = Vec::new();
        for text in ["cd sub", "dir /b", "git status"] {
            let rect = text_rect(&out.shapes, text)
                .unwrap_or_else(|| panic!("row {text:?} should be painted"));
            ys.push(rect.top());
        }
        let mut sorted = ys.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(ys, sorted, "oldest at top, newest at bottom");

        // Choose the middle entry (`dir /b`) with a click.
        let row = text_rect(&out.shapes, "dir /b").expect("the row should be painted");
        frame(&ctx, &mut app, click_events(row.center()), SIZE);
        assert!(!popup_open(&app));
        assert_eq!(app.state.command_line, "dir /b");
        assert!(has_command_line_focus(&ctx));
        assert!(cursor_at_end(&ctx, "dir /b"));

        // Edit the chosen text, then run it - F30.7: "Nothing runs: the
        // user can edit the text, and Enter then submits it as usual".
        frame(
            &ctx,
            &mut app,
            vec![text_event(" "), text_event("-"), text_event("s")],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);
        assert_eq!(app.state.command_line, "dir /b -s");
        frame(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)],
            SIZE,
        );
        settle(&ctx, &mut app, SIZE, 1);

        assert_eq!(requests.borrow().len(), 3, "the edited text should launch");
        assert_eq!(app.state.command_line, "");
        // The edited text is a new, distinct entry (not a duplicate of
        // `dir /b`), appended as the newest - the original `dir /b` stays
        // in place (F30.1's exact-text comparison).
        assert_eq!(
            app.state.settings.command_history.commands,
            vec!["cd sub", "dir /b", "git status", "dir /b -s"]
        );
        match crate::settings::load_from(&loc.file()) {
            crate::settings::LoadOutcome::Loaded(loaded) => assert_eq!(
                loaded.command_history.commands,
                app.state.settings.command_history.commands
            ),
            other => panic!("expected the settings file to load back, got {other:?}"),
        }
    }

    /// A settings-file round trip specifically for the *popup's own
    /// rendering*, not just the storage layer (`settings.rs`/
    /// `tests/settings.rs` already cover `load_from` giving back the same
    /// history T100's own way, and `cold_start_builds_history_then_...`
    /// above already checks the *save* side through `load_from`). Writes a
    /// real `settings.toml` holding the F30 example history to disk first,
    /// then builds a brand new `AppState`/`CommanderApp` the way a real
    /// restart would - loading that file back with `settings::load_from`
    /// rather than assigning `command_history` directly in memory, unlike
    /// every other test in this module (`app_in`'s own shortcut) - and
    /// confirms the popup painted from that freshly-loaded state shows the
    /// loaded commands, in history order, with the newest one highlighted.
    #[test]
    fn popup_shows_history_loaded_from_a_real_settings_file_after_a_simulated_restart() {
        let (l_dir, r_dir) = tmp_pair();
        let settings_dir = tempfile::tempdir().unwrap();
        let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());

        // A previous session's save (T100): a real settings.toml on disk
        // holding the example history.
        let mut saved = crate::settings::Settings::default();
        saved.command_history.commands = example_history();
        crate::settings::save_to(&loc.file(), &saved).expect("save should succeed");

        // A real app restart: load the file back from disk exactly as
        // `main.rs` would at startup (F6.6).
        let loaded = match crate::settings::load_from(&loc.file()) {
            crate::settings::LoadOutcome::Loaded(settings) => settings,
            other => panic!("expected the settings file to load back, got {other:?}"),
        };
        assert_eq!(
            loaded.command_history.commands,
            example_history(),
            "sanity: the file round-trips at the storage layer"
        );

        let left = PanelState::open(l_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(r_dir.path().to_path_buf()).unwrap();
        let mut state = AppState::new(left, right);
        state.settings = loaded;
        state.settings_location = Some(loc);
        state.drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        let mut app = CommanderApp::new(state);
        let ctx = egui::Context::default();

        open_popup_directly(&mut app);
        let out = settle(&ctx, &mut app, SIZE, 2);

        assert!(popup_open(&app));
        assert_eq!(
            highlighted(&app),
            Some(4),
            "the newest loaded entry (notepad todo.txt) should be highlighted"
        );
        let mut ys = Vec::new();
        for text in example_history() {
            let rect = text_rect(&out.shapes, &text).unwrap_or_else(|| {
                panic!("row {text:?} (loaded from the settings file) should be painted")
            });
            ys.push(rect.top());
        }
        let mut sorted = ys.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(
            ys, sorted,
            "rows should be oldest-at-top, newest-at-bottom even when the \
             history came from a freshly-loaded settings file, not set in \
             memory by a test helper"
        );
    }

    // ---- T106 (Finding 20) round-4 regression tests ----

    /// MAJOR (both reviewers, round 4): `AppState::sync_history_filter`
    /// re-highlights the *newest* match whenever the typed filter text
    /// changes, which is often the same index as before (the newest command
    /// still matches whatever was typed) - so gating `scroll_to_me` on the
    /// highlighted *index* alone misses a filter change that grows or
    /// shrinks the visible row set without moving the highlight. Forty
    /// `cmd NN` commands (so the list needs scrolling, newest `cmd 39` at
    /// the bottom); typing `9` shrinks the matches to the four containing it
    /// (`09`/`19`/`29`/`39` - still including the newest), then Backspace
    /// restores the full forty. The newest stays highlighted (`Some(39)`)
    /// throughout, but the visible row set changes size twice - the newest
    /// must still end up scrolled into view after the Backspace, not left
    /// wherever the four-row list's scroll offset happened to land.
    #[test]
    fn typing_a_filter_then_backspacing_rescrolls_to_the_still_highlighted_newest() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.command_history.commands =
            (0..40).map(|i| format!("cmd {i:02}")).collect();
        let ctx = egui::Context::default();
        let mut time = 0.0_f64;

        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
            time,
        );
        let mut out = egui::FullOutput::default();
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        assert_eq!(
            highlighted(&app),
            Some(39),
            "sanity: the newest should be highlighted on open"
        );
        let area = popup_area(&ctx);
        let row39 = text_rect(&out.shapes, "cmd 39")
            .expect("sanity: the newest row should be painted right after opening");
        assert!(
            area.intersects(row39),
            "sanity: the newest row should already be scrolled into view \
             right after opening: area {area:?}, row {row39:?}"
        );

        // Type "9": shrinks the matches to the four containing it, still
        // including the newest (same highlighted index as before).
        time += 0.05;
        frame_timed(&ctx, &mut app, vec![text_event("9")], SIZE, time);
        assert_eq!(
            highlighted(&app),
            Some(39),
            "sanity: cmd 39 still matches \"9\""
        );
        for _ in 0..15 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }

        // Backspace restores the full forty - same highlighted index (39),
        // but the visible row set grows back from 4 to 40.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Backspace, egui::Modifiers::NONE)],
            SIZE,
            time,
        );
        assert_eq!(
            highlighted(&app),
            Some(39),
            "sanity: still the same highlighted index after the Backspace"
        );
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }

        let area = popup_area(&ctx);
        let row39 = text_rect(&out.shapes, "cmd 39")
            .expect("the newest row should still be painted after the Backspace");
        assert!(
            area.intersects(row39),
            "the still-highlighted newest row must be scrolled back into \
             view once the filter is cleared, even though its own index \
             never changed: area {area:?}, row {row39:?}"
        );
    }

    /// MAJOR (code reviewer, round 4): no end-to-end test exercised the
    /// history popup's own `highlight_changed` call site specifically -
    /// reverting it back to an unconditional `scroll_to_me` left the whole
    /// suite green. Mirrors `panel_view.rs`'s own `drive_menu_lets_a_manual_
    /// wheel_scroll_stick_until_the_highlight_changes`, through the real
    /// app: with 40 commands (so the list needs scrolling), a manual wheel
    /// scroll away from the highlighted (newest) row must stick even once
    /// idled long enough for `scroll_to_me`'s animation to have completed
    /// had it fired every frame; moving the highlight (Up) must then scroll
    /// it back into view; and closing (Esc) then reopening (Ctrl+Up) must
    /// re-scroll to the now-current highlighted row rather than leaving the
    /// scroll area wherever the manual scroll left it.
    #[test]
    fn manual_wheel_scroll_sticks_until_the_highlight_changes_and_reopen_rescrolls() {
        let (l_dir, r_dir) = tmp_pair();
        let (_settings_dir, _loc, mut app) =
            app_in(l_dir.path(), r_dir.path(), DriveSelector::Combo);
        app.state.settings.command_history.commands =
            (0..40).map(|i| format!("cmd {i:02}")).collect();
        let ctx = egui::Context::default();
        let mut time = 0.0_f64;

        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
            time,
        );
        for _ in 0..30 {
            time += 0.05;
            frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        assert_eq!(highlighted(&app), Some(39), "sanity: newest highlighted");
        let area = popup_area(&ctx);

        // Manually scroll away, with the highlight left unchanged throughout.
        for _ in 0..10 {
            time += 0.05;
            frame_timed(
                &ctx,
                &mut app,
                wheel_events(area.center(), 400.0),
                SIZE,
                time,
            );
        }

        // Idle, long enough for `ScrollAnimation::default()`'s own bounded
        // duration to fully resolve if `scroll_to_me` fired every one of
        // these frames (the bug) - it must not.
        let mut out = egui::FullOutput::default();
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        let newest_visible = text_rect(&out.shapes, "cmd 39").is_some_and(|r| area.intersects(r));
        assert!(
            !newest_visible,
            "a manual mouse-wheel scroll, with the highlight unchanged, \
             should stick even after the wheel stops and the popup idles"
        );

        // Now actually move the highlight - the gating must not suppress
        // this genuine, intended scroll.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            SIZE,
            time,
        );
        assert_eq!(highlighted(&app), Some(38));
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        let row38 =
            text_rect(&out.shapes, "cmd 38").expect("the newly highlighted row should be painted");
        assert!(
            area.intersects(row38),
            "moving the highlight should scroll it into view: area \
             {area:?}, row {row38:?}"
        );

        // Esc closes the popup, scrolled away from where it would land if
        // reopened with the newest (now un-filtered) entry highlighted again.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            SIZE,
            time,
        );
        assert!(!popup_open(&app), "sanity: Esc closed the popup");

        // Reopening must re-scroll to the (now current) highlighted row -
        // the newest again, since the query is unchanged - not leave the
        // scroll area wherever the manual scroll left it before closing.
        time += 0.05;
        frame_timed(
            &ctx,
            &mut app,
            vec![key_press(egui::Key::ArrowUp, ctrl())],
            SIZE,
            time,
        );
        for _ in 0..30 {
            time += 0.05;
            out = frame_timed(&ctx, &mut app, Vec::new(), SIZE, time);
        }
        assert_eq!(highlighted(&app), Some(39), "sanity: newest again");
        let area = popup_area(&ctx);
        let row39 = text_rect(&out.shapes, "cmd 39")
            .expect("the newest row should be painted after reopening");
        assert!(
            area.intersects(row39),
            "reopening must re-scroll to the current highlighted row, not a \
             stale scroll position left over from before it closed: area \
             {area:?}, row {row39:?}"
        );
    }
}

// ---- T110 (F33): GeometryTracker wiring - frame/on_exit --------------------

#[cfg(test)]
mod window_geometry_wiring_tests {
    use super::*;
    use crate::app::AppState;
    use crate::panel::PanelState;
    use crate::settings::{self, SettingsLocation, WindowSettings};

    const SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            ..Default::default()
        }
    }

    /// One frame of `app`, with `info` fed as the ROOT viewport's own
    /// `ViewportInfo` (5.18 "Test seam": `raw_input.viewports.insert(egui::
    /// ViewportId::ROOT, info)`).
    fn frame_with_viewport_info(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        info: egui::ViewportInfo,
    ) {
        let mut raw_input = windowed_input();
        raw_input.viewports.insert(egui::ViewportId::ROOT, info);
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
    }

    /// A "normal" (not maximized/minimized/fullscreen) `ViewportInfo` with
    /// `outer`/`inner` rects (in points) and `native_pixels_per_point`.
    fn normal_info(outer: egui::Rect, inner: egui::Rect, native_ppp: f32) -> egui::ViewportInfo {
        egui::ViewportInfo {
            outer_rect: Some(outer),
            inner_rect: Some(inner),
            native_pixels_per_point: Some(native_ppp),
            maximized: Some(false),
            minimized: Some(false),
            fullscreen: Some(false),
            ..Default::default()
        }
    }

    /// A `CommanderApp` with two single-entry panels and a real
    /// `settings_location` pointing at a fresh tempdir, so `on_exit` can
    /// actually write (or not write) a file this test can inspect. The
    /// returned `TempDir`s must outlive the `CommanderApp`/assertions.
    fn app_with_location() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        tempfile::TempDir,
        SettingsLocation,
        CommanderApp,
    ) {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let settings_dir = tempfile::tempdir().unwrap();
        let loc = SettingsLocation::in_app_dir(settings_dir.path().to_path_buf());
        let mut state = AppState::new(left, right);
        state.settings_location = Some(loc.clone());
        (
            left_dir,
            right_dir,
            settings_dir,
            loc,
            CommanderApp::new(state),
        )
    }

    /// F33.9 example 1: frame top-left (1000, 100) points, content 1264 x
    /// 800 points, scale 1.0, zoom 1.0 -> `x=1000, y=100, width=1264,
    /// height=800, dpi=96, maximized=false`.
    #[test]
    fn on_exit_saves_f33_9_example_1() {
        let (_l, _r, _s, loc, mut app) = app_with_location();
        app.set_window_tracker(WindowSettings::default());
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        eframe::App::on_exit(&mut app);

        match settings::load_from(&loc.file()) {
            settings::LoadOutcome::Loaded(loaded) => assert_eq!(
                loaded.window,
                WindowSettings {
                    x: Some(1000),
                    y: Some(100),
                    width: Some(1264),
                    height: Some(800),
                    dpi: Some(96),
                    maximized: false,
                }
            ),
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    /// F33.9 example 2: scale 1.5, frame top-left (800, 80) points, content
    /// 853.3 x 533.3 points -> `x=1200, y=120, width=853, height=533,
    /// dpi=144`.
    #[test]
    fn on_exit_saves_f33_9_example_2_scale_1_5() {
        let (_l, _r, _s, loc, mut app) = app_with_location();
        app.set_window_tracker(WindowSettings::default());
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(853.3, 533.3));
        let inner = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(853.3, 533.3));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.5));

        eframe::App::on_exit(&mut app);

        match settings::load_from(&loc.file()) {
            settings::LoadOutcome::Loaded(loaded) => {
                assert_eq!(loaded.window.x, Some(1200));
                assert_eq!(loaded.window.y, Some(120));
                assert_eq!(loaded.window.width, Some(853));
                assert_eq!(loaded.window.height, Some(533));
                assert_eq!(loaded.window.dpi, Some(144));
                assert!(!loaded.window.maximized);
            }
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    /// F33.9 example 3: zoom 1.25, scale 1.0, frame top-left (800, 80)
    /// points, content 1024 x 640 points -> `x=1000, y=100, width=1280,
    /// height=800, dpi=96`.
    #[test]
    fn on_exit_saves_f33_9_example_3_zoom_1_25() {
        let (_l, _r, _s, loc, mut app) = app_with_location();
        app.set_window_tracker(WindowSettings::default());
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(1.25);

        let outer = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(1024.0, 672.0));
        let inner = egui::Rect::from_min_size(egui::pos2(800.0, 80.0), egui::vec2(1024.0, 640.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        eframe::App::on_exit(&mut app);

        match settings::load_from(&loc.file()) {
            settings::LoadOutcome::Loaded(loaded) => assert_eq!(
                loaded.window,
                WindowSettings {
                    x: Some(1000),
                    y: Some(100),
                    width: Some(1280),
                    height: Some(800),
                    dpi: Some(96),
                    maximized: false,
                }
            ),
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    /// F33.9 example 4: normal as in example 1, then maximized on a later
    /// frame - the exit writes the first example's placement with
    /// `maximized = true`.
    #[test]
    fn on_exit_saves_f33_9_example_4_normal_then_maximized() {
        let (_l, _r, _s, loc, mut app) = app_with_location();
        app.set_window_tracker(WindowSettings::default());
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        let max_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1040.0));
        let mut maximized_info = normal_info(max_rect, max_rect, 1.0);
        maximized_info.maximized = Some(true);
        frame_with_viewport_info(&ctx, &mut app, maximized_info);

        eframe::App::on_exit(&mut app);

        match settings::load_from(&loc.file()) {
            settings::LoadOutcome::Loaded(loaded) => assert_eq!(
                loaded.window,
                WindowSettings {
                    x: Some(1000),
                    y: Some(100),
                    width: Some(1264),
                    height: Some(800),
                    dpi: Some(96),
                    maximized: true,
                }
            ),
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    /// F33.9 example 5: normal, then a frame reported minimized with no
    /// rects - the exit writes the state from before, unchanged.
    #[test]
    fn on_exit_saves_f33_9_example_5_minimized_keeps_previous_state() {
        let (_l, _r, _s, loc, mut app) = app_with_location();
        app.set_window_tracker(WindowSettings::default());
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        let minimized_info = egui::ViewportInfo {
            minimized: Some(true),
            ..Default::default()
        };
        frame_with_viewport_info(&ctx, &mut app, minimized_info);

        eframe::App::on_exit(&mut app);

        match settings::load_from(&loc.file()) {
            settings::LoadOutcome::Loaded(loaded) => assert_eq!(
                loaded.window,
                WindowSettings {
                    x: Some(1000),
                    y: Some(100),
                    width: Some(1264),
                    height: Some(800),
                    dpi: Some(96),
                    maximized: false,
                }
            ),
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    /// F33.9's own "reported exactly as loaded at startup: nothing is
    /// written" example.
    #[test]
    fn on_exit_writes_nothing_when_reported_exactly_as_loaded() {
        let loaded = WindowSettings {
            x: Some(1000),
            y: Some(100),
            width: Some(1264),
            height: Some(800),
            dpi: Some(96),
            maximized: false,
        };
        let (_l, _r, _s, loc, mut app) = app_with_location();
        app.state.settings.window = loaded;
        app.set_window_tracker(loaded);
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        eframe::App::on_exit(&mut app);

        assert!(
            !loc.file().exists(),
            "an unchanged [window] value must not write a settings file"
        );
    }

    /// 5.18 "Test seam": with no tracker installed (no call to
    /// `set_window_tracker`), `on_exit` writes nothing at all, even after a
    /// frame that reports a wildly different geometry.
    #[test]
    fn on_exit_without_a_tracker_writes_nothing() {
        let (_l, _r, _s, loc, mut app) = app_with_location();
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        eframe::App::on_exit(&mut app);

        assert!(
            !loc.file().exists(),
            "on_exit must write nothing with no tracker installed"
        );
        assert_eq!(app.state.settings.window, WindowSettings::default());
    }

    /// F33.2/F17.7/Q151, exercised through the real `eframe::App::on_exit`
    /// entry point (not just `AppState::save_window_settings` directly): a
    /// changed placement whose save genuinely fails - here, because the
    /// settings folder path is taken by a plain file, so `save_to`'s
    /// `create_dir_all` errors - still exits cleanly. No panic, and no
    /// dialog is raised for the user to see (F33.2's "A failure is silent,
    /// and the app still exits").
    #[test]
    fn on_exit_with_a_write_failure_is_silent_and_does_not_panic() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let container = tempfile::tempdir().unwrap();
        let blocked_folder = container.path().join("settings_folder");
        std::fs::write(&blocked_folder, b"not a directory")
            .expect("create a file at the folder path");
        let mut state = AppState::new(left, right);
        state.settings_location = Some(settings::SettingsLocation {
            app_dir: blocked_folder.clone(),
            folder: blocked_folder,
        });
        let mut app = CommanderApp::new(state);
        app.set_window_tracker(WindowSettings::default());
        let ctx = egui::Context::default();

        let outer = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 832.0));
        let inner = egui::Rect::from_min_size(egui::pos2(1000.0, 100.0), egui::vec2(1264.0, 800.0));
        frame_with_viewport_info(&ctx, &mut app, normal_info(outer, inner, 1.0));

        eframe::App::on_exit(&mut app); // must not panic

        assert!(
            app.state.dialog.is_none(),
            "a save failure during on_exit must not raise a dialog"
        );
        assert_eq!(
            app.state.settings.window.x,
            Some(1000),
            "the new placement still applies for this session even though the save failed"
        );
    }

    // ---- T111 (F33): startup-fix wiring - frame ---------------------------

    /// `set_startup_fix`'s own `on_screen` argument must be a plain `fn`, not
    /// a closure - this always answers "yes" for every test below, which
    /// only cares about the fix's own position/size math, not F33.7's
    /// title-bar-strip check (`window_geometry.rs`'s own unit tests cover
    /// that separately).
    fn always_on_screen(_: window_geometry::PxRect) -> bool {
        true
    }

    /// One frame of `app` with `info` fed as the root viewport's
    /// `ViewportInfo`, returning the `ViewportCommand`s that frame's output
    /// carries for the root viewport (5.18 "Test seam": `output.
    /// viewport_output[&egui::ViewportId::ROOT].commands`) - minus any
    /// `SetTheme`, which `egui::Context` itself sends on its own (unrelated
    /// to F33/`startup_fix`) whenever `Memory::theme_preference` differs
    /// from the last value it sent one for, which happens on an otherwise
    /// plain first frame too.
    fn commands_from_frame(
        ctx: &egui::Context,
        app: &mut CommanderApp,
        info: egui::ViewportInfo,
    ) -> Vec<egui::ViewportCommand> {
        let mut raw_input = windowed_input();
        raw_input.viewports.insert(egui::ViewportId::ROOT, info);
        let mut out = ctx.run_ui(raw_input, |ui| app.frame(ui));
        out.textures_delta.clear();
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| {
                v.commands
                    .iter()
                    .filter(|c| !matches!(c, egui::ViewportCommand::SetTheme(_)))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A fix installed with a mismatching `ViewportInfo` on the first frame
    /// produces the expected command on that very frame, and none at all on
    /// a second frame - even one that is still mismatching - since the fix
    /// has already been taken (5.18 "The fix runs once").
    #[test]
    fn startup_fix_fires_once_on_the_first_mismatching_frame_only() {
        let (_l, _r, _s, _loc, mut app) = app_with_location();
        let saved = WindowSettings {
            x: Some(3000),
            y: Some(200),
            width: Some(1200),
            height: Some(800),
            dpi: Some(96),
            maximized: false,
        };
        app.set_startup_fix(saved, always_on_screen);
        let ctx = egui::Context::default();

        let mismatched =
            egui::Rect::from_min_size(egui::pos2(2000.0, 200.0), egui::vec2(800.0, 600.0));
        let first = commands_from_frame(&ctx, &mut app, normal_info(mismatched, mismatched, 1.0));
        assert_eq!(
            first,
            vec![egui::ViewportCommand::OuterPosition(egui::pos2(
                3000.0, 200.0
            ))]
        );

        let second = commands_from_frame(&ctx, &mut app, normal_info(mismatched, mismatched, 1.0));
        assert!(
            second.is_empty(),
            "the fix must not retry on a later frame, even a still-mismatching one"
        );
    }

    /// A fix installed with a matching `ViewportInfo` on the first frame
    /// produces no command.
    #[test]
    fn startup_fix_matching_info_produces_no_command() {
        let (_l, _r, _s, _loc, mut app) = app_with_location();
        let saved = WindowSettings {
            x: Some(3000),
            y: Some(200),
            width: Some(1200),
            height: Some(800),
            dpi: Some(96),
            maximized: false,
        };
        app.set_startup_fix(saved, always_on_screen);
        let ctx = egui::Context::default();

        let matching =
            egui::Rect::from_min_size(egui::pos2(3000.0, 200.0), egui::vec2(800.0, 600.0));
        let commands = commands_from_frame(&ctx, &mut app, normal_info(matching, matching, 1.0));
        assert!(commands.is_empty());
    }

    /// With no fix installed (`CommanderApp::new`'s own default, every test
    /// and every non-Windows build unless `set_startup_fix` is called), no
    /// command is ever produced, even on the first frame with a wildly
    /// mismatching `ViewportInfo`.
    #[test]
    fn startup_fix_with_no_fix_installed_produces_no_command() {
        let (_l, _r, _s, _loc, mut app) = app_with_location();
        let ctx = egui::Context::default();

        let mismatched =
            egui::Rect::from_min_size(egui::pos2(2000.0, 200.0), egui::vec2(800.0, 600.0));
        let commands =
            commands_from_frame(&ctx, &mut app, normal_info(mismatched, mismatched, 1.0));
        assert!(commands.is_empty());
    }
}

// ---- T59 (F2, UX review finding 12): narrow-window modal width ------------

/// T59: every modal in `ui/dialogs.rs` is capped to the main window's own
/// width minus 32px (`dialogs::MODAL_WIDTH_MARGIN`), and a long, unbroken
/// prompt/message (a path has no spaces to wrap at) wraps instead of
/// pushing the dialog - and so its OK/Cancel row - wider than the window.
/// Verified end-to-end through `CommanderApp::frame` (not `dialogs::show`
/// directly), the same way a real user's window resize would exercise it.
///
/// Before writing the fix, this finding was checked against the live code
/// (not assumed stale the way T44-T48/T53 turned out to be, in this same
/// UX-review backlog): a fresh `Dialog::MkDir` open directly at a 440px
/// window already wrapped and fit correctly (`egui::Area`'s own first-ever
/// "sizing pass" for a given id already clamps its initial size to the live
/// window, independent of this file's own fix) - the bug only reproduced
/// once a dialog had already been shown at a *wider* window and then that
/// window narrowed while it (or, on a later open, its cached `AreaState`)
/// stuck around, exactly Finding 13/T86's own "stale width" reproduction
/// for the Error dialog. `mkdir_dialog_opened_wide_shrinks_back_once_the_
/// window_narrows` below reproduces that for `Dialog::MkDir` instead, and
/// was confirmed failing before `dialogs.rs`'s `modal_needs_resize`/`modal`
/// helpers existed - and, after a reviewer found that test's own
/// originally-chosen path length measured out already narrower than its own
/// narrow window even without the fix (so it had gone vacuous), confirmed
/// failing again by mutation-testing `modal_needs_resize` back to always
/// `false` once that test's path length was corrected. That test's own
/// precondition `assert!` (checked before the window ever narrows) now
/// guards against it silently going vacuous like that again.
#[cfg(test)]
mod modal_width_tests {
    use super::*;
    use crate::app::{AppState, Dialog, Side};
    use crate::net::UncTarget;
    use crate::ops::OpKind;
    use crate::panel::PanelState;
    use crate::ui::dialogs::{self, DialogButton};

    const NARROW: egui::Vec2 = egui::vec2(440.0, 420.0);
    const WIDE: egui::Vec2 = egui::vec2(2000.0, 900.0);

    fn input_at(size: egui::Vec2) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        }
    }

    fn app_with_dialog(dialog: Dialog) -> CommanderApp {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let left = PanelState::open(left_dir.path().to_path_buf()).unwrap();
        let right = PanelState::open(right_dir.path().to_path_buf()).unwrap();
        let mut app = CommanderApp::new(AppState::new(left, right));
        app.state.dialog = Some(dialog);
        app
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (walking into `Shape::Vec` nesting), mirroring every other
    /// test module in this file's own `text_rect` helper.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The galley of the first `Shape::Text` whose full text is exactly
    /// `text` (walking into `Shape::Vec` nesting, same as [`text_rect`]) -
    /// unlike `text_rect`, this returns the whole `Arc<egui::epaint::Galley>`
    /// so a test can inspect how its `rows` were actually broken, not just
    /// its overall painted rect.
    fn find_message_galley(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Option<std::sync::Arc<egui::epaint::Galley>> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<std::sync::Arc<egui::epaint::Galley>> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    Some(text_shape.galley.clone())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting) that
    /// fully contains `inner`, once expanded by up to 2px - the dialog's own
    /// popup-frame background, found from a text rect known to be painted
    /// inside it (mirrors other test modules' own `tightest_containing_rect`
    /// helper elsewhere in this file).
    fn tightest_containing_rect(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, inner: egui::Rect, best: &mut Option<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.expand(2.0).contains_rect(inner) {
                        let better = match best {
                            Some(b) => candidate.area() < b.area(),
                            None => true,
                        };
                        if better {
                            *best = Some(candidate);
                        }
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, inner, best);
                    }
                }
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    /// Asserts, for the dialog last rendered into `out` at [`NARROW`] (a
    /// 440px-wide window): its own popup frame (the smallest `Shape::Rect`
    /// containing `heading`'s painted text) is no wider than `440 - 32`
    /// (T59's own margin), and every button named in `buttons` is painted
    /// fully on screen (`0 <= rect.left()` and `rect.right() <= 440`, each
    /// with half a point of slack for rounding). The dialog's own width
    /// check gets a slightly larger, 4px slack - `modal_frame`'s own
    /// `egui::Frame::popup` paints a window-style border stroke outside its
    /// fill rect, which `tightest_containing_rect` picks up as part of the
    /// dialog's painted bounds; 32px is a deliberately generous safety
    /// margin, not a budget this border's few stray pixels should ever be
    /// able to blow.
    fn assert_fits_narrow_window(out: &egui::FullOutput, heading: &str, buttons: &[&str]) {
        let heading_rect =
            text_rect(&out.shapes, heading).unwrap_or_else(|| panic!("{heading:?} not painted"));
        let dialog_rect = tightest_containing_rect(&out.shapes, heading_rect)
            .expect("the dialog's own popup frame should be painted");
        assert!(
            dialog_rect.width() <= NARROW.x - 32.0 + 4.0,
            "{heading:?}'s dialog ({dialog_rect:?}) is wider than the \
             440px window minus T59's own 32px margin"
        );
        for button in buttons {
            let rect = text_rect(&out.shapes, button)
                .unwrap_or_else(|| panic!("{button:?} button not painted"));
            assert!(
                rect.left() >= -0.5 && rect.right() <= NARROW.x + 0.5,
                "{button:?} ({rect:?}) is not fully on screen in a {}px window",
                NARROW.x
            );
        }
    }

    /// A long, single, unbroken run of characters - no spaces, dashes or
    /// other punctuation - the finding's own reproduction shape for a path
    /// with no word-wrap opportunities.
    fn unbroken(len: usize) -> String {
        "x".repeat(len)
    }

    #[test]
    fn mkdir_dialog_opened_fresh_at_a_narrow_window_fits_and_keeps_ok_cancel_on_screen() {
        let mut app = app_with_dialog(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        app.state.left.path = PathBuf::from(format!("C:\\{}", unbroken(250)));
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Create directory", &["OK", "Cancel"]);
    }

    /// T59/T86 (Findings 12/13): the same mechanism, reached the way a real
    /// user would hit it - the dialog is opened once while the main window
    /// is wide (so `egui::Area` caches a wide measured size for it), then
    /// the window narrows while the dialog stays open. The frame the window
    /// actually narrows on is `dialogs::modal_needs_resize`'s own forced,
    /// invisible sizing pass (mirroring a brand-new dialog's first-ever
    /// open, per `dialogs.rs`'s module doc comment on `just_opened`) - the
    /// *next* frame is the first one that's actually visible again, and is
    /// the one this asserts against.
    #[test]
    fn mkdir_dialog_opened_wide_shrinks_back_once_the_window_narrows() {
        let mut app = app_with_dialog(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        // ~120 characters: long enough that the resulting dialog (~948px,
        // per the reviewer's own calculation) stays wider than NARROW's own
        // 440px even after narrowing - a shorter, 40-character run used to
        // sit here, but measured out narrower than NARROW.x on its own even
        // *without* the fix below, so that version of this test would have
        // passed either way and never actually exercised
        // `dialogs::modal_needs_resize`'s forced-resize mechanism at all.
        // Still short enough to lay out as one unwrapped line at the wide
        // window: `dialogs::set_modal_width_bounds` raises the sizing
        // pass's own max width to the *window's* width (minus margins),
        // well past egui's unrelated 600px default area size, specifically
        // so a prompt this long has no need to wrap there.
        app.state.left.path = PathBuf::from(format!("C:\\{}", unbroken(120)));
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        let wide_prompt_rect = text_rect(
            &wide_out.shapes,
            &format!("New directory in C:\\{}:", unbroken(120)),
        )
        .expect("sanity: the prompt is painted unwrapped, on one line, at the wide window");
        let wide_heading_rect = text_rect(&wide_out.shapes, "Create directory")
            .expect("sanity: the dialog's heading is painted at the wide window");
        let wide_dialog_rect = tightest_containing_rect(&wide_out.shapes, wide_heading_rect)
            .expect("the dialog's own popup frame should be painted");
        // Precondition: without this, the test below could ever again
        // silently stop exercising the forced-resize mechanism it exists to
        // cover (see the long comment above) - if the path above is ever
        // shortened again without checking this, this assert, not a
        // falsely-passing test, is what will catch it.
        assert!(
            wide_dialog_rect.width() > NARROW.x,
            "precondition: the wide-open dialog ({wide_dialog_rect:?}, prompt painted at \
             {wide_prompt_rect:?}) must already be wider than the narrow window's own {}px \
             for this test to actually exercise `dialogs::modal_needs_resize`'s forced-resize \
             mechanism at all",
            NARROW.x
        );

        // The window narrows (`dialogs::modal_needs_resize`'s own forced,
        // invisible resize pass)...
        let mut resize_pass = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        resize_pass.textures_delta.clear();
        // ...then the first actually-visible frame at the new size.
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Create directory", &["OK", "Cancel"]);
    }

    /// T59 MAJOR 1 (reviewer-found regression, after T59's first round):
    /// narrowing the window while `Dialog::MkDir`'s field is focused must
    /// not permanently drop that focus. `dialogs::modal_needs_resize`'s own
    /// forced sizing pass builds its content `egui::Ui` disabled
    /// (`Ui::set_invisible` implies `disable()`), and `egui::Context::
    /// create_widget` surrenders focus from any widget it finds disabled
    /// that frame - without `dialogs::restore_focus_lost_to_forced_resize`
    /// explicitly re-requesting it afterward, the field (or whichever
    /// button had focus) would stay unfocused for good from that frame on,
    /// and a user's subsequent typing would never reach it again. Checks
    /// both that `ctx.memory(|m| m.focused())` still reports the field *and*
    /// that a character typed after the resize actually lands in its text -
    /// the flag alone cannot tell a genuine fix apart from one that merely
    /// re-reports stale focus without the field actually being able to
    /// consume input again.
    #[test]
    fn mkdir_field_keeps_focus_and_keeps_working_after_the_window_narrows() {
        let mut app = app_with_dialog(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        let ctx = egui::Context::default();
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(field_id),
            "sanity: the field should already be focused at the wide window"
        );

        // The window narrows (`dialogs::modal_needs_resize`'s own forced,
        // invisible resize pass)...
        let mut resize_pass = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        resize_pass.textures_delta.clear();
        // ...then the first actually-visible frame at the new size.
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(field_id),
            "the field must still be focused after the window narrows while \
             the dialog stays open"
        );

        // Typing must actually reach the field, not just the flag.
        let mut typed_input = input_at(NARROW);
        typed_input.events.push(egui::Event::Text("z".to_string()));
        let mut typed_out = ctx.run_ui(typed_input, |ui| app.frame(ui));
        typed_out.textures_delta.clear();

        match &app.state.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                assert_eq!(
                    text, "z",
                    "a character typed right after the resize must reach \
                     the field's text, proving focus was genuinely restored \
                     end-to-end - not merely reported by \
                     `ctx.memory(|m| m.focused())` while the field itself \
                     stays unable to consume input"
                );
            }
            other => panic!("expected Dialog::MkDir, got {other:?}"),
        }
    }

    #[test]
    fn copy_dialog_opened_fresh_at_a_narrow_window_fits_and_keeps_ok_cancel_on_screen() {
        let long_name = unbroken(250);
        let mut app = app_with_dialog(Dialog::Transfer {
            kind: OpKind::Copy,
            sources: vec![PathBuf::from(&long_name)],
            text: String::new(),
            error: None,
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Copy", &["OK", "Cancel"]);
    }

    #[test]
    fn error_dialog_opened_fresh_at_a_narrow_window_fits_and_keeps_ok_on_screen() {
        let mut app = app_with_dialog(Dialog::Error {
            message: unbroken(250),
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Error", &["OK"]);
    }

    /// Finding 13/T86's own reproduction (`docs/UX_REVIEW.md`), closed out
    /// now that T59's fix (shared by every modal, not just `Dialog::MkDir`)
    /// covers it too: an Error dialog is shown once at a wide window with a
    /// long message, closed, the window narrows while nothing is open, and
    /// then a *new*, different long Error message is shown - before this
    /// fix, the new dialog kept the first one's stale, wide `AreaState`
    /// (`"error_dialog"` is always the same `egui::Id`, reused across every
    /// open) instead of re-measuring against the now-narrow window, so it
    /// extended past both window edges, hiding its own title and OK button.
    /// Closing the first dialog and opening a second, rather than reusing
    /// the same `Dialog::Error` instance across the resize, matters: it is
    /// specifically a *reopen* of the dialog id that Finding 13 reported,
    /// distinct from `mkdir_dialog_opened_wide_shrinks_back_once_the_
    /// window_narrows` above, which covers the same stale-`AreaState`
    /// mechanism for a dialog that stays open across the resize instead.
    #[test]
    fn error_dialog_reopened_with_a_new_message_fits_after_the_window_narrows() {
        let mut app = app_with_dialog(Dialog::Error {
            message: unbroken(250),
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        text_rect(&wide_out.shapes, &unbroken(250))
            .expect("sanity: the first Error dialog's message is painted at the wide window");

        // Closed, and the window narrows while nothing is open.
        app.state.dialog = None;
        let mut closed = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        closed.textures_delta.clear();

        // A *new*, different long Error message is shown.
        let second_message = unbroken(260);
        app.state.dialog = Some(Dialog::Error {
            message: second_message.clone(),
        });
        let mut warm_up2 = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up2.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Error", &["OK"]);
        text_rect(&out.shapes, &second_message)
            .expect("the second, different Error message should still be painted");
    }

    #[test]
    fn confirm_delete_dialog_opened_fresh_at_a_narrow_window_fits_and_keeps_buttons_on_screen() {
        let mut app = app_with_dialog(Dialog::ConfirmDelete {
            sources: vec![PathBuf::from("x")],
            message: unbroken(250),
            permanent: false,
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Delete", &["Yes", "No", "Cancel"]);
    }

    #[test]
    fn close_dialog_fits_a_narrow_window_and_keeps_buttons_on_screen() {
        let mut app = app_with_dialog(Dialog::ConfirmExit {
            in_progress: false,
            dont_ask: false,
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Close", &["Yes", "No"]);
    }

    #[test]
    fn credentials_dialog_opened_fresh_at_a_narrow_window_fits_and_keeps_ok_cancel_on_screen() {
        let mut app = app_with_dialog(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Server(unbroken(250)),
            user: String::new(),
            password: String::new(),
            error: None,
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_fits_narrow_window(&out, "Connect to server", &["OK", "Cancel"]);
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Reviewer mutation-testing finding (MINOR 2, after T59's live ux-review
    /// round): `mkdir_field_keeps_focus_and_keeps_working_after_the_window_
    /// narrows` above is the only committed test that actually exercises
    /// `dialogs::restore_focus_lost_to_forced_resize` end to end - removing
    /// the Credentials Password field's id from that function's own
    /// `extra_ids` list survived the rest of this suite undetected. This is
    /// the same shape of test for the Credentials dialog's Password field:
    /// opened with `user` already non-empty so F23.5's own focus rule
    /// ("otherwise in `Password:`") starts focus there instead of User
    /// name:, then narrowed while open, then a character is typed to prove
    /// the field can still actually consume input afterward - not merely
    /// that `ctx.memory(|m| m.focused())` still reports it.
    #[test]
    fn credentials_password_field_keeps_focus_and_keeps_working_after_the_window_narrows() {
        let mut app = app_with_dialog(Dialog::Credentials {
            side: Side::Left,
            target: UncTarget::Server("server".to_string()),
            user: "someuser".to_string(),
            password: String::new(),
            error: None,
        });
        let ctx = egui::Context::default();
        let password_field_id = egui::Id::new("credentials_dialog").with("password");

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(password_field_id),
            "sanity: the password field should already be focused at the \
             wide window (F23.5: focus starts in Password: when User name: \
             is non-empty)"
        );

        // The window narrows (`dialogs::modal_needs_resize`'s own forced,
        // invisible resize pass)...
        let mut resize_pass = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        resize_pass.textures_delta.clear();
        // ...then the first actually-visible frame at the new size.
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(password_field_id),
            "the password field must still be focused after the window \
             narrows while the dialog stays open"
        );

        // Typing must actually reach the field, not just the flag.
        let mut typed_input = input_at(NARROW);
        typed_input.events.push(egui::Event::Text("z".to_string()));
        let mut typed_out = ctx.run_ui(typed_input, |ui| app.frame(ui));
        typed_out.textures_delta.clear();

        match &app.state.dialog {
            Some(Dialog::Credentials { password, .. }) => {
                assert_eq!(
                    password, "z",
                    "a character typed right after the resize must reach \
                     the password field's text, proving focus was \
                     genuinely restored end-to-end - not merely reported \
                     by `ctx.memory(|m| m.focused())` while the field \
                     itself stays unable to consume input"
                );
            }
            other => panic!("expected Dialog::Credentials, got {other:?}"),
        }
    }

    /// Same reviewer finding as above, for `Dialog::ConfirmDelete`'s *non-
    /// default* `No` button: removing the `DialogButtons` ownership check
    /// from `restore_focus_lost_to_forced_resize` entirely (so it would
    /// restore whatever had focus, not just a widget known to belong to this
    /// dialog) also survived the rest of this suite undetected - this
    /// specifically needs a *button*, not the field
    /// `mkdir_field_keeps_focus_and_keeps_working_after_the_window_narrows`
    /// already covers, and specifically the non-default one, reached by a
    /// real Tab press (F32.2), rather than the default `Yes` a fresh open
    /// would focus anyway regardless of whether restoring focus actually
    /// works.
    #[test]
    fn confirm_delete_no_button_keeps_focus_after_the_window_narrows() {
        let mut app = app_with_dialog(Dialog::ConfirmDelete {
            sources: vec![PathBuf::from("x")],
            message: "Delete x?".to_string(),
            permanent: false,
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(DialogButton::Yes),
            "sanity: Yes should be focused when Delete opens"
        );

        // Tab moves focus from Yes to No (F32.2).
        let mut tab_input = input_at(WIDE);
        tab_input
            .events
            .push(key_event(egui::Key::Tab, egui::Modifiers::NONE));
        let mut tab_out = ctx.run_ui(tab_input, |ui| app.frame(ui));
        tab_out.textures_delta.clear();
        let mut settled = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        settled.textures_delta.clear();
        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(DialogButton::No),
            "sanity: Tab from Yes should focus No"
        );

        // The window narrows (`dialogs::modal_needs_resize`'s own forced,
        // invisible resize pass)...
        let mut resize_pass = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        resize_pass.textures_delta.clear();
        // ...then the first actually-visible frame at the new size.
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(DialogButton::No),
            "No must still be focused after the window narrows while the \
             dialog stays open"
        );
    }

    /// Same reviewer finding again, for `Dialog::ConfirmExit`'s "Don't ask
    /// again" checkbox - the one widget in this file with no `DialogButton`
    /// role at all (so it must be covered by `extra_ids`, not
    /// `DialogButtons`), reached the same way a user would (Shift+Tab from
    /// the default-focused `Yes`, F32.2).
    #[test]
    fn confirm_exit_checkbox_keeps_focus_after_the_window_narrows() {
        let mut app = app_with_dialog(Dialog::ConfirmExit {
            in_progress: false,
            dont_ask: false,
        });
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        assert_eq!(
            dialogs::focused_button(&ctx, dialogs::main_dialog_scope()),
            Some(DialogButton::Yes),
            "sanity: Yes should be focused with nothing running"
        );
        let yes = ctx
            .memory(|m| m.focused())
            .expect("sanity: Yes should be focused");

        // Shift+Tab moves focus from Yes to the checkbox (F32.2).
        let mut tab_input = input_at(WIDE);
        tab_input
            .events
            .push(key_event(egui::Key::Tab, egui::Modifiers::SHIFT));
        let mut tab_out = ctx.run_ui(tab_input, |ui| app.frame(ui));
        tab_out.textures_delta.clear();
        let mut settled = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        settled.textures_delta.clear();
        let checkbox = ctx
            .memory(|m| m.focused())
            .expect("sanity: Shift+Tab from Yes should focus the checkbox");
        assert_ne!(checkbox, yes, "sanity: the checkbox is not Yes itself");

        // The window narrows (`dialogs::modal_needs_resize`'s own forced,
        // invisible resize pass)...
        let mut resize_pass = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        resize_pass.textures_delta.clear();
        // ...then the first actually-visible frame at the new size.
        let mut out = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(checkbox),
            "the \"Don't ask again\" checkbox must still be focused after \
             the window narrows while the dialog stays open"
        );
    }

    /// MAJOR (live ux-review, after T59's first round): confirms T59's width
    /// cap works with egui's own *default* word wrapping, not the
    /// `break_anywhere = true` override `dialogs::wrapping_label` used to
    /// force unconditionally. That override made egui prefer splitting
    /// *anywhere* - including mid-word - over the ordinary word-boundary
    /// break candidates it would otherwise have found
    /// (`RowBreakCandidates::get`, `epaint::text::text_layout`), so *every*
    /// multi-line dialog message broke mid-word at *every* window size, not
    /// just narrow ones - reproduced live at the default 800x600 window,
    /// e.g. "...viewer progr" / "am in Settings...". It was never actually
    /// needed: a long, unbroken run with no spaces (a path) already falls
    /// back to epaint's own any-character candidate
    /// (`RowBreakCandidates::get`'s `.or(self.any)`) even with plain default
    /// wrapping - this file's own narrow-window `unbroken(..)` tests above
    /// (`mkdir_dialog_opened_fresh_at_a_narrow_window_fits_and_keeps_ok_
    /// cancel_on_screen` and friends) keep passing without the override,
    /// proving that directly rather than assuming it.
    ///
    /// This uses a window around the live ux-review's own repro width
    /// (533pt, close to 800px at a 1.5x scale) with an ordinary, multi-word
    /// Error dialog message wider than the dialog's own capped width, and
    /// checks every wrapped row's painted text: it must end at a space (the
    /// word boundary epaint broke at), never partway through a word -
    /// except the final row, which naturally ends at the message's own end
    /// instead.
    #[test]
    fn error_dialog_message_wraps_at_word_boundaries_not_mid_word() {
        let message = "This dialog message contains several ordinary words \
                        separated by plain spaces so that word wrap \
                        boundaries are easy to verify without any hyphens \
                        splitting anything unexpectedly here today"
            .to_string();
        let mut app = app_with_dialog(Dialog::Error {
            message: message.clone(),
        });
        let ctx = egui::Context::default();
        let window = egui::vec2(533.0, 400.0);

        let mut warm_up = ctx.run_ui(input_at(window), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut out = ctx.run_ui(input_at(window), |ui| app.frame(ui));
        out.textures_delta.clear();

        let galley = find_message_galley(&out.shapes, &message)
            .expect("the Error dialog's message should be painted");
        assert!(
            galley.rows.len() > 1,
            "sanity: the message must actually wrap onto more than one row \
             at a {}pt-wide window for this test to exercise word wrap at \
             all, got {} row(s)",
            window.x,
            galley.rows.len()
        );
        let last_row = galley.rows.len() - 1;
        for (i, row) in galley.rows.iter().enumerate() {
            if i == last_row {
                continue; // naturally ends at the message's own end instead.
            }
            let text = row.text();
            assert!(
                text.ends_with(char::is_whitespace),
                "row {i} ({text:?}) does not end at a space - it was split \
                 mid-word, which only happens with `break_anywhere = true` \
                 (never needed for T59's width cap to work - see this \
                 test's own doc comment)"
            );
        }
    }

    /// T59/T86 independent re-verification (tester round, not a reviewer
    /// finding): confirms a dialog that closes via Escape *on the exact
    /// frame* that would otherwise be `dialogs::modal_needs_resize`'s
    /// forced, invisible resize pass closes cleanly, with nothing left for
    /// `dialogs::restore_focus_lost_to_forced_resize` to mistakenly restore
    /// focus onto. `ui/mod.rs::CommanderApp::frame` calls `handle_keyboard`
    /// (which owns Escape, via `ctx.input_mut`'s `consume_key`) before the
    /// `dialogs::show` call that owns the forced-resize mechanism, every
    /// frame - so pressing Escape and narrowing the window on the same frame
    /// makes `state.dialog` `None` *before* `modal_needs_resize`/
    /// `restore_focus_lost_to_forced_resize` would even run for it this
    /// frame. Exercised end to end through `CommanderApp::frame` (not either
    /// function directly), since it is specifically the call order between
    /// the two that makes this safe, not anything internal to either
    /// function.
    #[test]
    fn escape_closes_dialog_on_the_same_frame_the_window_would_force_a_resize() {
        let mut app = app_with_dialog(Dialog::MkDir {
            text: String::new(),
            error: None,
        });
        app.state.left.path = PathBuf::from(format!("C:\\{}", unbroken(120)));
        let ctx = egui::Context::default();

        let mut warm_up = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        warm_up.textures_delta.clear();
        let mut wide_out = ctx.run_ui(input_at(WIDE), |ui| app.frame(ui));
        wide_out.textures_delta.clear();
        assert!(
            matches!(app.state.dialog, Some(Dialog::MkDir { .. })),
            "sanity: the dialog should still be open before the combined \
             resize+Escape frame"
        );

        // The window narrows (what would otherwise be `dialogs::
        // modal_needs_resize`'s own forced, invisible resize pass) *and*
        // Escape is pressed, on the very same frame.
        let mut combined_input = input_at(NARROW);
        combined_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(combined_input, |ui| app.frame(ui));
        out.textures_delta.clear();

        assert_eq!(
            app.state.dialog, None,
            "Escape must close the dialog on this frame even though the \
             window also narrowed on it"
        );

        // One more frame, with nothing open, must not panic and must not
        // leave anything from the closed dialog still reported as focused.
        let mut after = ctx.run_ui(input_at(NARROW), |ui| app.frame(ui));
        after.textures_delta.clear();
        let field_id = egui::Id::new("mkdir_dialog").with("text_field");
        assert_ne!(
            ctx.memory(|m| m.focused()),
            Some(field_id),
            "the closed dialog's own field must not be left dangling as \
             focused"
        );
    }
}
