//! Renders the Settings window (F6.2, F10): in order, a row of four tabs
//! (`General`, `Panels`, `Theme`, `Programs`, F14.1), the selected tab's content, an
//! error line (hidden when empty) and OK/Cancel. T46 (F14.1, UX review
//! finding 3) pins the error line and OK/Cancel at the bottom of the window
//! so the selected tab's own `egui::ScrollArea` fills exactly whatever
//! height is left rather than a smaller fixed/clipped height - only the
//! selected tab's content sits inside that `ScrollArea`, so OK/Cancel stay
//! reachable (and never move) even once the theme editor makes the tab's
//! content taller than fits (F6.2: "When the dialog is taller than the
//! window, its content scrolls and the OK/Cancel buttons stay visible");
//! the tab row, the error line and OK/Cancel are drawn outside it and so are
//! identical on every tab (F14.1).
//!
//! A post-T46 review round found two bugs in that pinning, fixed together in
//! [`show_content`] (see its own doc comment for the structural fix): an
//! `egui::Panel::bottom` built *before* the tab content, as T46 originally
//! had it, creates OK/Cancel's widgets before the content's, so keyboard Tab
//! (which egui moves in *widget creation order*) reached OK/Cancel before
//! ever reaching the tab's own controls (MAJOR #1, a WCAG 2.4.3 regression);
//! and `egui::Panel` itself sizes its rect from *last* frame's stored
//! height, not this frame's, so the one frame `draft.error` appears or
//! disappears painted the bar at a stale position (MAJOR #2). Neither
//! `egui::Panel` nor "bottom bar created first" survived the fix - see
//! [`show_content`].
//!
//! T36 (F14) split what was one, always-visible column of sections into
//! three tabs: `General` gets the `On close` group (F17.6, T37) above the
//! `Settings file` section (F6.12, T31); `Panels` gets the `Drive selector`
//! group (F18.1, T37) above the `Quick search` radio buttons (F8.12, T23);
//! `Theme` gets the F9.3-F9.7 theme editor (T28-T30). T65 appends `Programs` after `Theme`
//! (F21.7, F22.7), holding the `Terminal`, `Viewer (F3)` and `Editor (F4)`
//! program groups. `draft.tab`
//! (`SettingsDraft::tab`, `app.rs`) is the only thing [`show_content`] reads
//! to decide which one to draw - switching tabs is nothing more than
//! changing that field, so edits made on any tab stay in the (still single)
//! `draft.settings` regardless of which tab is currently shown (F14.3).
//!
//! [`show_content`] mutates the live `SettingsDraft` in place (F6.3: "edits
//! a draft copy") - the radio buttons bind straight to
//! `draft.settings.quick_search.mode`, live, as egui's own `radio_value`
//! already does, and the Theme section's combo/name field/colour buttons
//! bind straight to `draft.settings.theme`/`draft.selected` the same way
//! (F9.3's live preview: `AppState::current_theme` reads `draft.selected`
//! back every frame while the window is open, so a change here is visible
//! on the very same frame it's made, with no separate "apply" step) - and
//! reports OK/Cancel back as a `DialogOutcome` for [`show_window`] to apply.
//! `AppState::confirm_settings`'s OK sequence (`src/app.rs`, T22/T28/T34/
//! T36) is still the only place that copies the draft into
//! `AppState::settings` and saves it, and (F14.4) the only place that ever
//! changes `draft.tab` on its own (when OK fails, to the tab that holds the
//! problem) - clicking a tab here never does anything but change what is
//! shown (F14.3).
//!
//! T34 (F10) moved the Settings window's *state* out of `Dialog` into
//! `AppState::settings_window`, non-modal, but still rendered it as a
//! floating `egui::Window` inside the main window (F10.9's fallback shape)
//! for lack of real separate-window support yet. T35 (this module's
//! [`show_window`]) gives it that real window: an egui immediate viewport
//! (DESIGN.md section 5.4 "Windows"), with its own title bar, its own
//! Enter/Esc/close-button handling read from its own input (F10.2, F6.4,
//! F10.4), and its own `ThemeSync::begin_pass`/`end_pass` pair around its
//! content (F10.5/F13) - see [`show_window`]'s own doc comment for the
//! details. `show_content` (this module's former `show`, minus the window
//! chrome `show_window` now supplies) is what the `theme_wiring_tests` below
//! still drive directly, through a plain `egui::Window` of their own, to
//! check the painted content without the viewport machinery.

use std::path::PathBuf;

use eframe::egui;

use crate::app::{AppState, SettingsDraft, SettingsTab};
use crate::settings::{self, DriveSelector, MatchMode, SettingsLocation};
use crate::theme::{OsTheme, Rgb, ThemeColors, ThemeSel, BUILTIN_THEMES, SYSTEM_THEME_NAME};
use crate::ui::dialogs::{
    dialog_button_row, focused_button, DialogButton, DialogButtons, DialogOutcome,
};
use crate::ui::keys::{consume_key_help_key, map_settings_key, SettingsKeyAction};
use crate::ui::palette::{
    set_list_selection, set_text_field_selection, Palette, ThemeSync, CONTROL_RADIUS,
};

/// DESIGN.md section 5.4 "Windows": shows the Settings window as an egui
/// immediate viewport (`ctx.show_viewport_immediate`) - a real, separate OS
/// window on a backend that supports one (F10.1: title `Settings`, initial
/// inner size 560x640, minimum 420x360, no window level - an ordinary
/// top-level window, not always-on-top), or the `ViewportClass::
/// EmbeddedWindow` fallback egui itself uses when it can't (F10.9, also what
/// a headless `egui::Context::default()` in tests always hits, since its
/// `embed_viewports()` is `true`).
///
/// Only ever called while `state.settings_window` is `Some`
/// (`ui/mod.rs::CommanderApp::frame`); *not* calling it on a frame is what
/// closes the native window (`show_viewport_immediate`'s own contract).
///
/// Runs `theme_sync`'s own `begin_pass`/`end_pass` pair around this
/// viewport's content, exactly mirroring what `CommanderApp::frame` does for
/// the root viewport (F10.5/F13, DESIGN.md 5.4 "Theme sync (F13)") - a live
/// theme edit made in this very window therefore paints correctly *in this
/// window* on the very same frame, and `end_pass` catches a change made
/// during this pass itself (e.g. Cancel/Esc/the close button reverting a
/// live preview, `ui/mod.rs::theme_frame_tests::settings_dialog_cancel_
/// restores_the_old_theme_atomically`) even though `begin_pass` above
/// already resolved the pass from the old theme.
///
/// Reads Enter/Esc from this viewport's own input (`ctx.input_mut`, scoped
/// to whichever viewport is current while this callback runs - DESIGN.md
/// section 3 "Separate native windows": "keyboard separation between
/// windows comes for free"), with F6.4's popup exception (an open colour
/// picker or the theme combo list swallows Enter/Esc, so only the popup
/// closes and the window stays open) checked against this viewport's own
/// `egui::Popup::is_any_open` (also viewport-scoped, via `egui::Memory`'s
/// own `viewport_id`). On a real, separate OS window (`ViewportClass::
/// Immediate`/`Deferred`), the native close button
/// (`ctx.input(|i| i.viewport().close_requested())`) acts exactly like
/// Cancel regardless of any open popup (F10.4: it's a one-shot viewport
/// event, not a key, so F6.4's exception doesn't apply to it). On the
/// `ViewportClass::EmbeddedWindow` fallback (F10.9) there is no such event to
/// read: the `Ui` given to this callback then sits *inside the root
/// viewport's own `egui::Window`*, not a separate one, so
/// `close_requested()` there would read the ROOT window's own close request,
/// misreading a close of the main window as a click on Settings' own close
/// button (which the fallback doesn't even draw) and silently discarding the
/// draft. This callback therefore only reads `close_requested()` for
/// `Immediate`/`Deferred`, and wraps the content in `egui::CentralPanel` only
/// then too; `EmbeddedWindow` draws just the content, matching DESIGN.md
/// 5.4's "Windows" ("In the `ViewportClass::EmbeddedWindow` fallback the `Ui`
/// is already inside an `egui::Window`, so only the content is drawn").
///
/// Unlike `ui/dialogs.rs`'s modal `show`, there is no `DialogOutcome` for
/// `ui/mod.rs` to apply afterwards: `state.confirm_settings()`/
/// `cancel_settings()` are called directly from here, since this window
/// handles its own input end to end (F10.2).
pub fn show_window(ctx: &egui::Context, state: &mut AppState, theme_sync: &mut ThemeSync) {
    let viewport_id = egui::ViewportId::from_hash_of("settings_window");

    // F10.3: bring the existing window to the front and clear the request -
    // this is the one and only place that clears it, so a request never
    // leaks into a later frame once handled.
    if state.settings_focus_request {
        ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
        state.settings_focus_request = false;
    }

    let builder = egui::ViewportBuilder::default()
        .with_title("Settings")
        .with_inner_size([560.0, 640.0])
        .with_min_inner_size([420.0, 360.0]);

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);

        // F44.2 (T220): plain F1 opens (or focuses) the Keyboard shortcuts
        // window, checked and consumed before this window's own Enter/Esc/
        // Tab/Shift+Tab reading below ever sees the event. Called directly,
        // not through `Command::ShowKeyHelp`'s normal dispatch, so a modal
        // dialog open in the main window does not block it; the draft
        // (`state.settings_window`) is not read or changed either way.
        if consume_key_help_key(&child_ctx) {
            state.open_key_help();
        }

        // F6.4: while a popup that belongs to this window (a colour picker
        // or the theme combo list) is open, Enter/Esc are left for egui -
        // reflecting popups left open from the last frame this window was
        // drawn, exactly the way `ui/dialogs.rs`'s pre-T34 handling of
        // `Dialog::Settings` checked this before any of this frame's own
        // widgets are built.
        let popup_open = egui::Popup::is_any_open(&child_ctx);

        // 3rd T109 fix round (F32.7), mirroring Finding 21/T112's fix for
        // the main dialogs (`ui/mod.rs::handle_keyboard`'s own `enter_
        // follows_focus_move`): whether this frame's event list already has
        // a Tab/Shift+Tab before a plain Enter, in that one `RawInput`
        // batch - egui only applies that focus move once this frame's own
        // widgets are built below, so resolving an Enter that follows one
        // right now would still read `settings_focus` (below) from the
        // *previous*, stale focus. Read-only (like `handle_keyboard`'s own
        // check), so it does not stop egui's own `begin_pass` from seeing
        // the Tab. Unlike the main dialogs (F32.8), the Settings window has
        // no arrow-key focus-move exception, so only Tab/Shift+Tab are
        // checked here. Left `false` while a popup is open, same as `enter`/
        // `esc` below - F6.4 already leaves Enter for egui there, so there
        // is nothing of this window's own to defer.
        let enter_follows_focus_move = !popup_open
            && child_ctx.input(|input| {
                for event in &input.events {
                    let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                    else {
                        continue;
                    };
                    match key {
                        egui::Key::Tab if !modifiers.any() || modifiers.shift_only() => {
                            return true
                        }
                        egui::Key::Enter if !modifiers.any() => return false,
                        _ => {}
                    }
                }
                false
            });

        // T221 (F44 deferred follow-up): which key this is comes from
        // `map_settings_key`, listed as a checked row in the `Settings
        // window` section of `ui/key_help.rs::KEY_HELP` (F44) - change both
        // together; its coverage test fails otherwise. The actual consuming
        // below still matches `map_settings_key`'s own `Modifiers::
        // matches_logically` semantics exactly (removing every matching
        // event, not just the first), the same as the two `consume_key`
        // calls this replaced.
        let (enter, esc) = if popup_open {
            (false, false)
        } else {
            child_ctx.input_mut(|input| {
                let mut enter = false;
                let mut esc = false;
                input.events.retain(|event| {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                    {
                        match map_settings_key(*key, *modifiers) {
                            Some(SettingsKeyAction::Enter) => {
                                enter = true;
                                return false;
                            }
                            Some(SettingsKeyAction::Escape) => {
                                esc = true;
                                return false;
                            }
                            None => {}
                        }
                    }
                    true
                });
                (enter, esc)
            })
        };

        // F32.7/5.18 "Dialog focus": while OK or Cancel has keyboard focus,
        // Enter does what a click on it does rather than always meaning OK -
        // looked up here, before this frame's own widgets (and so this
        // frame's own Tab handling) are built below, against the buttons
        // `show_content_with_ids` registered on the *previous* frame (via
        // `settings_buttons_scope`, the Settings window's own equivalent of
        // `dialogs::main_dialog_scope`) - exactly mirroring
        // `ui/mod.rs::handle_keyboard`'s own dialog-open branch, which reads
        // `dialogs::focused_button` before that frame's own `dialogs::show`
        // call too. With neither focused (a text field, the tab row, a
        // colour button or nothing at all), Enter still means OK, as before.
        let settings_focus = focused_button(&child_ctx, settings_buttons_scope());

        // 3rd T109 fix round: resolve an Enter deferred by *this same
        // function*, on an earlier frame, because that frame's own Tab was
        // seen (above) right before its Enter in the same batch - mirroring
        // `ui/mod.rs::handle_keyboard`'s own `pending_dialog_enter`/
        // `resolve_dialog_enter`. By now (the next frame to reach here at
        // all) egui has applied that move while building last frame's
        // widgets, so `settings_focus` just above already reflects the
        // real, settled focus rather than the stale one from before the
        // move. Resolved here, before this frame's own content is even
        // built below - there is no real click to compete with yet, since
        // `draw_content` (and so `button_outcome`) only runs further down.
        if state.settings_pending_enter {
            state.settings_pending_enter = false;
            if settings_focus == Some(DialogButton::Cancel) {
                state.cancel_settings();
            } else {
                state.confirm_settings();
            }
        }

        // The `EmbeddedWindow` fallback (F10.9 - also what a headless
        // `egui::Context::default()` always hits, since `embed_viewports()`
        // defaults to `true`) never actually pushes a separate viewport:
        // `ui` here sits inside the *root* window's own `egui::Window`, so
        // `ctx.input(|i| i.viewport().close_requested())` would read the
        // ROOT viewport's `ViewportInfo`, not a Settings-specific one -
        // there is none, since the embedded fallback draws no close button
        // of its own. Reading it in this branch would misread the main
        // window's own close request as a click on Settings' close button
        // (silently dropping the draft via `cancel_settings()`). Only ask
        // for it on `Immediate`/`Deferred`, where it genuinely is this
        // viewport's own close event (DESIGN.md 5.4 "Windows").
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        let os_theme = state.os_theme;
        let settings_location = state.settings_location.clone();
        let mut draw_content = |ui: &mut egui::Ui| {
            state.settings_window.as_deref_mut().and_then(|draft| {
                show_content(ui, draft, os_theme, settings_location.as_ref(), &palette)
            })
        };
        // DESIGN.md 5.4: "The callback wraps its content in
        // `egui::CentralPanel`. In the `ViewportClass::EmbeddedWindow`
        // fallback the `Ui` is already inside an `egui::Window`, so only
        // the content is drawn" - wrapping it in another `CentralPanel`
        // there would nest a redundant frame/fill/margin inside the
        // embedding `egui::Window`.
        let button_outcome = if class == egui::ViewportClass::EmbeddedWindow {
            draw_content(ui)
        } else {
            egui::CentralPanel::default().show(ui, draw_content).inner
        };

        let outcome = button_outcome.or({
            if enter {
                if enter_follows_focus_move {
                    // 3rd T109 fix round: do not resolve this Enter against
                    // `settings_focus` now - the Tab/Shift+Tab seen earlier
                    // in this very batch has not been applied yet (egui
                    // only applies it once this frame's widgets, built
                    // above, are actually visited), so the answer would
                    // still be the button focused *before* it. Consumed
                    // (so egui's own "fake primary click" on whatever
                    // currently has focus never also fires), deferred to
                    // the top of the next frame's call instead (`state.
                    // settings_pending_enter` above), with a repaint
                    // requested so that frame isn't held up waiting on more
                    // input.
                    state.settings_pending_enter = true;
                    child_ctx.request_repaint();
                    None
                } else if settings_focus == Some(DialogButton::Cancel) {
                    Some(DialogOutcome::Cancel)
                } else {
                    Some(DialogOutcome::Confirm)
                }
            } else if esc || close_clicked {
                Some(DialogOutcome::Cancel)
            } else {
                None
            }
        });
        match outcome {
            Some(DialogOutcome::Confirm) => state.confirm_settings(),
            Some(DialogOutcome::Cancel) => state.cancel_settings(),
            None => {}
        }

        // The very last statement of this viewport's pass, after everything
        // above (including `confirm_settings`/`cancel_settings`, which -
        // like OK applying a theme change or Cancel reverting a live
        // preview - can itself have just changed the theme being shown) -
        // see `ThemeSync::end_pass`'s own doc comment for why. Only while
        // the window is still open: once OK/Cancel/Esc/the close button has
        // just cleared `state.settings_window`, calling `end_pass` on a
        // theme change would make egui repeat this viewport's pass with
        // `settings_window` already `None`, painting one empty
        // `CentralPanel` frame into the Settings window right before egui
        // drops the viewport next frame (the root's own `end_pass` still
        // applies the new theme correctly either way).
        if state.settings_window.is_some() {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }
    });
}

/// The Settings window's content (F6.2/F14.1): the F14.1 tab row, the
/// selected tab's content (F14.2), the error line (hidden when empty) and
/// OK/Cancel. Thin wrapper over [`show_content_with_ids`], discarding the
/// `egui::Id`s that only `layout_tests` needs. `settings_location` mirrors
/// `AppState::settings_location` (F6.9's disabled state, and F6.12's live
/// `File:` line, both need `loc.app_dir`).
fn show_content(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    os_theme: OsTheme,
    settings_location: Option<&SettingsLocation>,
    palette: &Palette,
) -> Option<DialogOutcome> {
    show_content_with_ids(ui, draft, os_theme, settings_location, palette).0
}

/// Same as [`show_content`], but also returns OK's `egui::Id` and, only
/// while `draft.tab` is `General`, that tab's own `On close` checkbox's
/// `egui::Id` (`General`'s first focusable control, and - with no settings
/// location set - its only one) - captured
/// from their own `Response`s, the same `_with_ids` convention
/// `ui/dialogs.rs`'s `confirm_modal_with_yes_id`/`show_confirm_exit_with_ids`
/// already use (and, like those, a plain tuple rather than a named struct,
/// so a plain `cargo build` without `layout_tests` compiled in doesn't warn
/// about "fields never read"). `layout_tests` below uses both to assert a
/// real `egui::Key::Tab` press moves focus the right way (T46 fixup, MAJOR
/// #1), rather than merely "something is focused".
///
/// T46 (F14.1, UX review finding 3) pins the error line and OK/Cancel at the
/// bottom of the window so the selected tab's own `egui::ScrollArea` fills
/// whatever height is actually left, rather than a smaller fixed/clipped
/// height. A later review round found that doing this with an
/// `egui::Panel::bottom` built *before* the tab content - T46's original
/// approach - fixes that, but breaks two other things at once:
///
/// - **MAJOR #1 (keyboard Tab order):** egui moves Tab focus in *widget
///   creation order* (`egui::Memory`'s `interested_in_focus`, called once
///   per focusable widget as it's built). Building the bottom bar's
///   widgets (OK/Cancel) before the tab content's means Tab reaches
///   OK/Cancel before ever reaching the tab's own controls - on-screen,
///   `Panels` went `Theme` tab -> OK -> Cancel -> "Drop-down list"; a WCAG
///   2.4.3 regression (focus order no longer matches the on-screen
///   top-to-bottom order), since before T46, OK/Cancel were built last.
/// - **MAJOR #2 (one-frame flicker):** `egui::Panel` positions itself from
///   *last* frame's stored content height, not this frame's - so the one
///   frame `draft.error` appears or disappears (e.g. the very frame OK is
///   released and fails validation, F14.4), the bar is laid out for the
///   *previous* height, painting OK/Cancel at the wrong position (or not at
///   all) for that one visible frame.
///
/// Fixing #1 needs the tab content's widgets built *before* the bottom
/// bar's, which rules out leaning on `egui::Panel::bottom`'s own "reserve
/// space after measuring" trick the way T46 did - the content needs to know
/// the bar's height *before* it's built, to size its own `ScrollArea`
/// correctly, and the real bar is only built afterwards. Reusing a height
/// *remembered* from a previous frame (and `ctx.request_discard`-ing on a
/// mismatch, `ThemeSync`'s own technique, `palette.rs`) was the first
/// approach tried here, but it reintroduces a version of MAJOR #2 on the
/// very first frame the window is ever opened in a given `egui::Context`
/// (nothing remembered yet, so the first-ever frame always mismatches and
/// discards) - a real extra pass `theme_frame_tests::settings_dialog_
/// combo_change_and_ok_in_the_same_frame_is_atomic`'s sanity check (opening
/// Settings takes exactly one pass) caught. Instead, [`bar_contents`] (the
/// error line and the button row - the bar's actual content) is built
/// *twice* within this one pass: first into an invisible, non-interactive
/// `sizing_pass` child `Ui` (`UiBuilder::sizing_pass().invisible()`) purely
/// to measure *this exact frame's* real height - disabled widgets never
/// register interest in keyboard focus (`egui::Context::create_widget`'s
/// own `w.enabled && w.sense.is_focusable()` check), so this measurement
/// pass cannot affect Tab order either - and then for real, visibly and
/// interactively, into the rect that measurement reserves. Every frame is
/// thus sized correctly from its own content, with no stale frame possible
/// and no discard (or persisted `ctx.data`) needed at all.
fn show_content_with_ids(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    os_theme: OsTheme,
    settings_location: Option<&SettingsLocation>,
    palette: &Palette,
) -> (
    Option<DialogOutcome>,
    egui::Id,
    Option<egui::Id>,
    Option<egui::Id>,
) {
    ui.set_min_width(360.0);

    show_tab_row(ui, draft, palette);
    ui.add_space(4.0);

    let available = ui.available_rect_before_wrap();

    // This exact frame's real bar height - see this function's own doc
    // comment for why a fresh measurement, rather than a remembered one,
    // avoids MAJOR #2 without needing a `ctx.request_discard`.
    let bar_height = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(available)
                .sizing_pass()
                .invisible(),
            |ui| bar_contents(ui, draft, palette),
        )
        .response
        .rect
        .height();

    let content_rect = egui::Rect::from_min_max(
        available.min,
        egui::pos2(available.max.x, available.max.y - bar_height),
    );
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(available.min.x, content_rect.max.y),
        available.max,
    );

    let mut general_checkbox_id = None;
    let mut programs_embed_checkbox_id = None;

    // F14.1: only the selected tab's content scrolls, in whatever height is
    // actually left between the tab row above and the bottom bar below -
    // `auto_shrink([false, false])` keeps the `ScrollArea` filling all of
    // it rather than shrinking to its content's own (possibly smaller)
    // height, so a short tab (e.g. `Panels`) doesn't pull OK/Cancel up
    // after it. Built into `content_rect` (reserved above `bar_rect`) via a
    // child `Ui` of its own - and so, built, and Tab-focusable, before the
    // bottom bar below (MAJOR #1).
    ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match draft.tab {
                SettingsTab::General => {
                    general_checkbox_id = Some(show_close_confirmation_section(ui, draft).id);
                    ui.add_space(8.0);
                    show_settings_file_section(ui, draft, settings_location, palette)
                }
                SettingsTab::Panels => {
                    show_drive_selector_section(ui, draft);
                    ui.add_space(8.0);
                    show_quick_search_section(ui, draft)
                }
                SettingsTab::Theme => show_theme_section(ui, draft, os_theme, palette),
                SettingsTab::Programs => {
                    programs_embed_checkbox_id = Some(show_programs_section(ui, draft, palette).id);
                }
            });
    });

    // The bottom bar, for real this time: built into `bar_rect`, reserved
    // above from this very frame's own measurement - its widgets
    // (OK/Cancel) are built last, so Tab reaches them only after
    // everything above (MAJOR #1).
    let (ok_response, cancel_response) = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
            bar_contents(ui, draft, palette)
        })
        .inner;
    let outcome = if ok_response.clicked() {
        Some(DialogOutcome::Confirm)
    } else if cancel_response.clicked() {
        Some(DialogOutcome::Cancel)
    } else {
        None
    };

    // F32.7/5.18 "Dialog focus": registered only here, against the real,
    // interactive build's own `Response`s - never from the invisible
    // `sizing_pass` build above that only measures `bar_height` (its own
    // `Response`s are discarded there, and its widgets are disabled, so they
    // could never hold focus anyway). `settings_view::show_window` reads
    // this on the *next* frame, before that frame's own call here
    // re-registers it.
    let mut buttons = DialogButtons::default();
    buttons.push(&ok_response, DialogButton::Ok);
    buttons.push(&cancel_response, DialogButton::Cancel);
    buttons.store(ui.ctx(), settings_buttons_scope());

    (
        outcome,
        ok_response.id,
        general_checkbox_id,
        programs_embed_checkbox_id,
    )
}

/// F32 (5.18 "Dialog focus"): the `egui::Id` [`DialogButtons`] (`ui/
/// dialogs.rs`) is stored/loaded under for the Settings window's own OK and
/// Cancel - a separate scope from `dialogs::main_dialog_scope`, since the
/// Settings window is its own window, not one of the six main-window
/// dialogs.
pub(crate) fn settings_buttons_scope() -> egui::Id {
    egui::Id::new("settings_buttons")
}

/// The bottom bar's actual content (F6.2's error line, hidden when empty,
/// and the OK/Cancel button row) - [`show_content_with_ids`] builds this
/// twice each frame, first invisibly to measure this frame's real height,
/// then for real into the rect that measurement reserves (see that
/// function's own doc comment). Returns OK's and Cancel's own `Response`s
/// so the real build can check which (if either) was clicked and report
/// OK's `egui::Id`; the measurement build just discards both.
fn bar_contents(
    ui: &mut egui::Ui,
    draft: &SettingsDraft,
    palette: &Palette,
) -> (egui::Response, egui::Response) {
    // F6.2: "an error line (hidden when empty)" - the same on every tab
    // (F14.1), e.g. it stays visible on `Panels` even though nothing on
    // that tab itself can produce an error.
    if let Some(message) = &draft.error {
        ui.add_space(4.0);
        ui.colored_label(palette.error_text, message);
    }

    // Same row as every dialog (`dialog_button_row`); a 4px trailing space plus
    // the window's 8px margin keeps about 15px between the buttons and the bottom edge.
    let buttons = dialog_button_row(ui, |ui| (ui.button("OK"), ui.button("Cancel")));
    ui.add_space(4.0);
    buttons
}

/// F14.1's tab row: `General`, `Panels`, `Theme`, `Programs` (T65, Q76), with the selected one
/// highlighted (`selectable_label`'s own selected styling), its label
/// painted in `palette.on_accent` (T47/F14.1, 5.5 "Text on an `accent`
/// fill") rather than egui's low-contrast default - set on this row's own
/// child `Ui` only, not app-wide. Clicking a tab only changes `draft.tab`
/// (F14.3: "Clicking a tab only changes what is shown") - it never touches
/// `draft.settings` or anything else, so edits made on any tab are kept
/// while switching tabs, exactly as if `draft.tab` were just another draft
/// field.
///
/// T113 (F14/F32, UX review finding 22): a selected tab's own fill is
/// `selection.bg_fill` (`accent`, egui's selected-widget styling), and a
/// *focused* widget is painted with `visuals.widgets.active`, whose
/// `bg_stroke` `visuals_for` also sets to `accent` (5.2 "Colours (F9)") -
/// so egui's own focus ring on the selected tab is `accent` drawn on top
/// of an `accent` fill, invisible in all three built-in themes. Every
/// other Tab stop in the window has a fill that differs from `accent`
/// while focused, so this is the only widget where the ring collides with
/// its own fill. Painted an extra ring, in `accent`, 2px outside the pill
/// (`response.rect.expand(2.0)`, `StrokeKind::Outside`), whenever the tab
/// is both selected and focused. Outside the pill the fill has already
/// ended (`egui::Frame`'s own zero outer margin/expansion means the fill
/// stops exactly at `response.rect`), so this ring lands on the window's
/// own background - `palette.background` in the native window's
/// `CentralPanel`, `palette.dialog_background` in the `EmbeddedWindow`
/// fallback's own `egui::Window` (`show_window`'s doc comment) - not on
/// the `accent` fill. `accent` reads clearly against both (review-
/// measured, Light/Dark/Warm Paper) and matches the focus ring every
/// OTHER Tab stop in this window already shows (`widgets.active.bg_stroke
/// = accent` above), so this keeps focus rings visually consistent
/// instead of introducing a second ring colour.
///
/// (T113's first attempt instead kept this ring in `on_accent` - the role
/// this row uses for the selected label's own text, just above, since
/// `on_accent` is chosen to contrast against `accent`. That doesn't apply
/// here: `on_accent` contrasts against `accent`, but outside the pill the
/// ring sits on the window *background*, not on `accent` - and `on_accent`
/// happens to read close to the background in every built-in theme too
/// (it's `list_background` or `text`, picked only for contrast against
/// `accent`), so the ring was still effectively invisible. Fixed in
/// review.)
fn show_tab_row(ui: &mut egui::Ui, draft: &mut SettingsDraft, palette: &Palette) {
    ui.horizontal(|ui| {
        // T47/F14.1/5.5 "Mechanism": scoped to this row's own child `Ui`
        // only (not app-wide - see `palette::visuals_for`'s own doc comment
        // on why `selection.stroke` is left alone there).
        ui.visuals_mut().selection.stroke.color = palette.on_accent;
        for (tab, label) in [
            (SettingsTab::General, "General"),
            (SettingsTab::Panels, "Panels"),
            (SettingsTab::Theme, "Theme"),
            (SettingsTab::Programs, "Programs"),
        ] {
            let selected = draft.tab == tab;
            let response = ui.selectable_label(selected, label);
            if response.clicked() {
                draft.tab = tab;
            }
            // T113: only the selected-and-focused combination collides;
            // an unfocused selected tab keeps today's look, and a focused
            // unselected tab already gets a visible ring (its fill is not
            // `accent`).
            if selected && response.has_focus() {
                ui.painter().rect_stroke(
                    response.rect.expand(2.0),
                    egui::CornerRadius::same(CONTROL_RADIUS),
                    egui::Stroke::new(1.5, palette.accent),
                    egui::StrokeKind::Outside,
                );
            }
        }
    });
}

/// The `Panels` tab's `Drive selector` group (F18.1, F14.2): two radio
/// buttons choosing `DriveSelector::Combo`/`Buttons`, bound directly to the
/// draft the same way the `Quick search` radios below are - live, with no
/// separate "apply" step (F6.3). F18.1 says this "takes effect on OK, with no
/// live preview" - that is true of the *drive buttons themselves* (T38 draws
/// those; nothing in this window renders a live drive-button preview to begin
/// with), not of the draft: like every other Settings control, the radio here
/// still writes straight into `draft.settings.panels.drive_selector` as soon
/// as it's clicked, exactly as `AppState::confirm_settings`'s OK sequence
/// expects to find it.
fn show_drive_selector_section(ui: &mut egui::Ui, draft: &mut SettingsDraft) {
    ui.strong("Drive selector");
    ui.horizontal(|ui| {
        ui.radio_value(
            &mut draft.settings.panels.drive_selector,
            DriveSelector::Combo,
            "Drop-down list",
        );
        ui.radio_value(
            &mut draft.settings.panels.drive_selector,
            DriveSelector::Buttons,
            "Buttons",
        );
    });
}

/// The `Panels` tab's `Quick search` section (F8.12, F14.2): three radio
/// buttons for the match mode, bound directly to the draft (live, no
/// separate "apply" step needed - that's what a draft already is, F6.3).
fn show_quick_search_section(ui: &mut egui::Ui, draft: &mut SettingsDraft) {
    ui.strong("Quick search");
    ui.horizontal(|ui| {
        ui.radio_value(
            &mut draft.settings.quick_search.mode,
            MatchMode::Prefix,
            "Prefix",
        );
        ui.radio_value(
            &mut draft.settings.quick_search.mode,
            MatchMode::Substring,
            "Substring",
        );
        ui.radio_value(
            &mut draft.settings.quick_search.mode,
            MatchMode::Regex,
            "Regular expression",
        );
    });
}

/// The `Theme` tab's whole content (F14.2): F9.3-F9.7's theme editor - a
/// combo box (`System`, then every [`BUILTIN_THEMES`] entry - `Light`,
/// `Dark`, `Warm Paper`, F19 - then the custom themes in creation order,
/// F9.3), `New`/`Delete` buttons, a name field and the 14 role rows.
///
/// `New` and `Delete` change `draft.settings.theme` through
/// `ThemeSettings::duplicate`/`delete` and follow their returned selection
/// into `draft.selected` (F9.4/F9.7) - the exact same methods and rule
/// `AppState::confirm_dialog`'s OK sequence already trusts to keep
/// `draft.selected` valid for `draft.settings.theme` (`app.rs`, T28).
/// `duplicate` is given `os_theme` so `New` on `System` duplicates the
/// built-in it currently shows (F9.4's "With Windows in dark mode, New on
/// `System` gives `Dark copy` with the `Dark` values").
///
/// For `System` and every built-in (i.e. `draft.selected` is anything but
/// `ThemeSel::Custom`), the name field, every colour button and `Delete` are
/// disabled and the F9.5 hint is shown; the rows display - but can't edit -
/// `draft.settings.theme.colors(draft.selected, os_theme)`, which for
/// `System` is exactly F9.5's "the rows show the colours of the built-in it
/// currently shows" (`ThemeSettings::colors`'s own `System` case resolves
/// through `os_builtin(os)`, DESIGN.md section 5.1).
fn show_theme_section(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    os_theme: OsTheme,
    palette: &Palette,
) {
    ui.strong("Theme");

    ui.horizontal(|ui| {
        ui.label("Theme:");
        let selected_text = draft.settings.theme.name(draft.selected).to_string();
        egui::ComboBox::from_id_salt("settings_theme_combo")
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                // T54 (5.7, Q59 revised): the first statement, before
                // anything else in the closure - so the highlighted
                // current item reads like the F18.2 drive buttons/F14 tab
                // row (`palette.on_accent`) instead of egui's low-contrast
                // base pair, scoped to this list's own `Ui` only.
                set_list_selection(ui.visuals_mut(), palette);
                if ui
                    .selectable_label(
                        matches!(draft.selected, ThemeSel::System),
                        SYSTEM_THEME_NAME,
                    )
                    .clicked()
                {
                    draft.selected = ThemeSel::System;
                }
                for (idx, (name, _)) in BUILTIN_THEMES.iter().enumerate() {
                    let is_selected = matches!(draft.selected, ThemeSel::Builtin(i) if i == idx);
                    if ui.selectable_label(is_selected, *name).clicked() {
                        draft.selected = ThemeSel::Builtin(idx);
                    }
                }
                for idx in 0..draft.settings.theme.custom.len() {
                    let is_selected = matches!(draft.selected, ThemeSel::Custom(i) if i == idx);
                    let name = draft.settings.theme.custom[idx].name.clone();
                    if ui.selectable_label(is_selected, name).clicked() {
                        draft.selected = ThemeSel::Custom(idx);
                    }
                }
            });

        // F9.4: `New` always succeeds (there's no invalid starting
        // selection), so its click is unconditional, unlike `Delete` below.
        if ui.button("New").clicked() {
            draft.selected = draft.settings.theme.duplicate(draft.selected, os_theme);
        }

        // F9.7: disabled for `System` and every built-in (F19: `Light`,
        // `Dark`, `Warm Paper`) - only a custom theme can be deleted.
        let can_delete = matches!(draft.selected, ThemeSel::Custom(_));
        if ui
            .add_enabled(can_delete, egui::Button::new("Delete"))
            .clicked()
        {
            draft.selected = draft.settings.theme.delete(draft.selected);
        }
    });

    let editable = matches!(draft.selected, ThemeSel::Custom(_));

    ui.horizontal(|ui| {
        ui.label("Name:");
        match draft.selected {
            ThemeSel::Custom(idx) => {
                // T54 (5.7, Q59 revised): scoped to this field alone - see
                // `set_text_field_selection`'s own doc comment. The disabled
                // built-in-name field in the other arm below is unaffected
                // (5.7 "The two disabled fields ... do not change").
                ui.scope(|ui| {
                    set_text_field_selection(ui.visuals_mut(), palette);
                    ui.text_edit_singleline(&mut draft.settings.theme.custom[idx].name);
                });
            }
            _ => {
                // F9.5: the name field is shown but disabled for a built-in
                // theme, displaying its own (uneditable) name.
                let mut name = draft.settings.theme.name(draft.selected).to_string();
                ui.add_enabled(false, egui::TextEdit::singleline(&mut name));
            }
        }
    });

    if !editable {
        // F9.5: "Built-in themes are read-only - use New to customize."
        ui.colored_label(
            palette.muted_text,
            "Built-in themes are read-only - use New to customize.",
        );
    }

    match draft.selected {
        ThemeSel::Custom(idx) => {
            theme_rows(ui, &mut draft.settings.theme.custom[idx].colors, true);
        }
        other => {
            let mut colors = draft.settings.theme.colors(other, os_theme);
            theme_rows(ui, &mut colors, false);
        }
    }
}

/// The `Programs` tab's content (F21.7, F22.7, T65, T103, T105, Q76): a
/// `Terminal` group (`Program:`, empty by default with the F21.7 hint;
/// `Arguments:`, disabled while `Program:` is empty; and the `{command}`
/// line, which also points at the hidden command line per T103/Finding 17
/// and at Ctrl+Up/Ctrl+Down per T105/Finding 19), then a `Viewer (F3)` and an
/// `Editor (F4)` group, each with one `Program:` field. `Editor (F4)` keeps
/// the F22.7 file-type hint; `Viewer (F3)`'s hint is F36.12's `Built-in
/// viewer` (T131) instead, since F3 now opens the built-in viewer rather
/// than a file association when this field is left empty. Right below the
/// `Viewer (F3)` `Program:` field is T210/F42.1's checkbox, bound live to
/// `draft.settings.programs.embed_external_viewers`, with its own
/// `muted_text` hint below it, indented to start under the checkbox's own
/// label rather than under its box (UX review round 2, MINOR 1 - every
/// other hint in this tab is *not* tied to a checkbox, so only this one
/// needs the indent to read as a note about the checkbox rather than a
/// tab-wide one); it is always enabled (also while `Program:`
/// holds text - F42.1: "It just has no effect then"), and sits right after
/// `Program:` in Tab order simply because it is built right after it.
/// Settings are bound live to `draft.settings.programs`, the same way the
/// other tabs bind (F6.3); nothing is checked here or on OK (F21.8/F22.7,
/// F42.1).
///
/// Each enabled field is wrapped in its own `ui.scope` with
/// `set_text_field_selection` (5.7, T54). The disabled `Arguments:` field is
/// not wrapped, since a disabled field never takes focus or a selection.
/// Every field has an explicit `egui::Id` so tests can read its `Response`.
/// Returns the `embed_external_viewers` checkbox's own `Response` - a
/// `ui.checkbox` has no explicit `egui::Id` to give it (its id comes from
/// `ui.next_auto_id()`, not from its label), so [`show_content_with_ids`]
/// captures it here the same way it already does for the `General` tab's
/// checkbox, for the Tab-order test below.
fn show_programs_section(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    palette: &Palette,
) -> egui::Response {
    ui.strong("Terminal");
    program_field(
        ui,
        &mut draft.settings.programs.terminal,
        "settings_programs_terminal",
        "System default (cmd.exe in the Windows default terminal)",
        palette,
    );
    ui.horizontal(|ui| {
        ui.label("Arguments:");
        let id = egui::Id::new("settings_programs_terminal_arguments");
        if draft.settings.programs.terminal.is_empty() {
            // Disabled while the default terminal is in use (F21.7): shows the
            // stored arguments greyed out, and cannot be edited.
            let mut text = draft.settings.programs.terminal_arguments.clone();
            ui.add_enabled(false, egui::TextEdit::singleline(&mut text).id(id));
        } else {
            ui.scope(|ui| {
                set_text_field_selection(ui.visuals_mut(), palette);
                ui.add(
                    egui::TextEdit::singleline(&mut draft.settings.programs.terminal_arguments)
                        .id(id),
                );
            });
        }
    });
    ui.colored_label(
        palette.muted_text,
        "{command} is replaced by the text typed in the command line. When no quick search or \
         dialog is open, start typing in a file panel to open the hidden command line. Ctrl+Up \
         or Ctrl+Down opens it too, showing its command history.",
    );

    ui.add_space(8.0);
    ui.strong("Viewer (F3)");
    program_field(
        ui,
        &mut draft.settings.programs.viewer,
        "settings_programs_viewer",
        "Built-in viewer",
        palette,
    );
    let embed_response = ui.checkbox(
        &mut draft.settings.programs.embed_external_viewers,
        "Show images, video, audio, PDF and Office files inside the viewer, using their \
         default application",
    );
    // UX review (T210 round 2, MINOR 1): unlike every other hint in this
    // tab (none of which is tied to a checkbox), this one belongs to the
    // checkbox right above it, so it is indented to start under the
    // checkbox's own *label* rather than under its box - lining up with
    // the text it is a note about, not reading as a tab-wide note. The
    // indent is `icon_width + icon_spacing` (egui's own checkbox layout: a
    // zero-margin frame holding the box atom, then a gap, then the label -
    // `egui::Checkbox`'s `checkbox_size: icon_width` and `AtomLayout`'s
    // default inter-atom gap, `icon_spacing`), not a hard-coded pixel
    // count, so this stays aligned with the checkbox's own label even if
    // the theme's spacing ever changes. Built as a child `Ui` with its
    // `max_rect` narrowed on the left only (rather than `ui.horizontal`,
    // whose non-wrapping layout defaults `egui::Ui::wrap_mode` to `Extend`
    // - the hint would then stop wrapping and run off past the window's
    // right edge instead) - narrowing only the left edge keeps this a
    // vertical layout, so `wrap_mode` still resolves to `Wrap`, exactly as
    // it did before this indent.
    let indent = ui.spacing().icon_width + ui.spacing().icon_spacing;
    let hint_rect = {
        let available = ui.available_rect_before_wrap();
        egui::Rect::from_min_max(
            egui::pos2(available.min.x + indent, available.min.y),
            available.max,
        )
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(hint_rect), |ui| {
        ui.colored_label(
            palette.muted_text,
            "Only when Program is empty. If a program cannot be shown inside the viewer, it \
             opens in its own window.",
        );
    });

    // UX review (T210 round 2, MINOR 2): 6px rather than every other
    // between-group gap's 8px - the checkbox+hint rows above made the tab
    // about 2px taller than before, just enough to clip the Editor group's
    // `Program:` field by that much at the Settings window's minimum size
    // (420x360); trimmed back out of this one gap alone; it is small
    // enough that the Viewer/Editor groups still read as visually
    // separate.
    ui.add_space(6.0);
    ui.strong("Editor (F4)");
    program_field(
        ui,
        &mut draft.settings.programs.editor,
        "settings_programs_editor",
        "Default application for the file type",
        palette,
    );

    embed_response
}

/// One `Program:` row of the `Programs` tab (F21.7, F22.7): a label, then an
/// enabled text field with the given `egui::Id` and grey `hint` shown while
/// it is empty (`TextEdit::hint_text`). The field is wrapped in its own
/// `ui.scope` with `set_text_field_selection` (5.7).
fn program_field(
    ui: &mut egui::Ui,
    program: &mut String,
    id_salt: &str,
    hint: &str,
    palette: &Palette,
) {
    ui.horizontal(|ui| {
        ui.label("Program:");
        ui.scope(|ui| {
            set_text_field_selection(ui.visuals_mut(), palette);
            ui.add(
                egui::TextEdit::singleline(program)
                    .id(egui::Id::new(id_salt))
                    .hint_text(hint),
            );
        });
    });
}

/// The `General` tab's `On close` group (F17.6, F14.2): a single checkbox,
/// bound live to `draft.settings.general.confirm_exit`, the same way the
/// `Drive selector`/`Quick search` radios bind to their own draft fields
/// (F6.3: no separate "apply" step). T41's close-confirmation dialog is the
/// only thing that reads `AppState::settings.general.confirm_exit`
/// afterwards; this function only ever writes the draft copy. Returns the
/// checkbox's own `Response` - `General`'s first focusable control (and,
/// with no settings location set, its only one), which
/// [`show_content_with_ids`] reports (as its third returned
/// value, `Option<egui::Id>`) for the T46-fixup Tab-order test below.
fn show_close_confirmation_section(ui: &mut egui::Ui, draft: &mut SettingsDraft) -> egui::Response {
    ui.strong("On close");
    ui.checkbox(
        &mut draft.settings.general.confirm_exit,
        "Ask for confirmation before closing when no operation is running",
    )
}

/// The `General` tab's content (F14.2): F6.12's `Settings file` section - a
/// `Folder:` text field bound live to
/// `draft.folder_text`, and below it a read-only `File:` line that updates as
/// the user types (F6.12: "which updates as the user types") - the text
/// itself is never validated here (F6.15 step 1's absolute-path-with-a-drive
/// check only ever runs on OK, in `AppState::confirm_dialog`); whatever
/// doesn't currently parse is echoed back verbatim so the line still tracks
/// every keystroke. F6.4's "Enter in the field means OK" needs no code here:
/// `ui/mod.rs::handle_keyboard` already treats Enter as OK/Cancel for the
/// whole dialog regardless of which field has focus (T22), and this field
/// opens no popup of its own for F6.4's "while a popup is open" exception to
/// apply to.
///
/// With no `settings_location` at all (F6.9: `APPDATA` unset, so there is no
/// app folder and so no settings location), the whole section collapses to a
/// single disabled field showing the F6.9 explanation instead - there is no
/// app folder for `Folder:`/`File:` to be relative to. F14.2's `On close`
/// group (F17.6, [`show_close_confirmation_section`]) sits above this
/// section on `General`.
fn show_settings_file_section(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    settings_location: Option<&SettingsLocation>,
    palette: &Palette,
) {
    ui.strong("Settings file");
    match settings_location {
        Some(loc) => {
            ui.horizontal(|ui| {
                ui.label("Folder:");
                // T54 (5.7, Q59 revised): scoped to this field alone - see
                // `set_text_field_selection`'s own doc comment.
                ui.scope(|ui| {
                    set_text_field_selection(ui.visuals_mut(), palette);
                    ui.text_edit_singleline(&mut draft.folder_text);
                });
            });
            let folder = settings::parse_folder_text(&draft.folder_text, &loc.app_dir)
                .unwrap_or_else(|_| PathBuf::from(draft.folder_text.trim()));
            let file = folder.join(settings::SETTINGS_FILE_NAME);
            ui.colored_label(palette.muted_text, format!("File: {}", file.display()));
        }
        None => {
            ui.horizontal(|ui| {
                ui.label("Folder:");
                let mut text = "Not available: APPDATA is not set".to_string();
                ui.add_enabled(false, egui::TextEdit::singleline(&mut text));
            });
        }
    }
}

/// F9.5's 14 role rows, in the F9 role-table order (matching `ThemeColors`'s
/// own field order): role label, `color_edit_button_srgb` and the `#RRGGBB`
/// hex value. `editable: false` (a built-in theme, `colors` a throwaway local
/// copy - see `show_theme_section`) disables the colour button via
/// `add_enabled_ui`, so egui renders it greyed out and inert regardless of
/// mouse input; `editable: true` (a custom theme's own `colors`, borrowed
/// straight from the draft) writes any change straight back into `colors`,
/// which is what gives F9.3's live preview - `AppState::current_theme`
/// re-reads `draft.settings.theme` every frame, so there is no separate
/// "apply" step.
fn theme_rows(ui: &mut egui::Ui, colors: &mut ThemeColors, editable: bool) {
    macro_rules! row {
        ($label:literal, $field:ident) => {
            theme_role_row(ui, $label, &mut colors.$field, editable);
        };
    }
    row!("Background", background);
    row!("Text", text);
    row!("Muted text", muted_text);
    row!("Active header", active_header);
    row!("List background", list_background);
    row!("List stripe", list_stripe);
    row!("Cursor background", cursor_background);
    row!("Cursor text", cursor_text);
    row!("Marked text", marked_text);
    row!("Accent", accent);
    row!("Widget background", widget_background);
    row!("Dialog background", dialog_background);
    row!("Border", border);
    row!("Error text", error_text);
}

/// One role row: `label`, an opaque RGB colour button
/// (`egui::Ui::color_edit_button_srgb`, F9.5) and the resulting `#RRGGBB`
/// hex text. Disabled (via `add_enabled_ui`) when `editable` is false, so a
/// built-in theme's rows can be shown without letting the user change them;
/// a change while `editable` is true is written straight back into `*color`.
fn theme_role_row(ui: &mut egui::Ui, label: &str, color: &mut Rgb, editable: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([140.0, 0.0], egui::Label::new(label));
        let mut rgb = [color.r, color.g, color.b];
        let changed = ui
            .add_enabled_ui(editable, |ui| ui.color_edit_button_srgb(&mut rgb))
            .inner
            .changed();
        if changed && editable {
            *color = Rgb::new(rgb[0], rgb[1], rgb[2]);
        }
        ui.monospace(color.to_hex());
    });
}

/// T29/F9.1: `settings_view` is the exact module the post-T29-review
/// fix-up round found wired to no `&Palette` parameter at all (so its error
/// line - `draft.error`, F6.9's location-move-failure text among others -
/// couldn't have used anything but a hard-coded colour). A code-reading
/// review can miss a whole missing parameter; only actually running
/// `show_content` through a headless `egui::Context` and inspecting the
/// painted output proves the fix, both that the wiring exists at all and
/// that it tracks the given `Palette` rather than some other fixed colour.
/// Checked against two different palettes (`LIGHT`/`DARK`, whose
/// `error_text` values genuinely differ) so a colour hard-coded to one of
/// them by coincidence still fails the other.
#[cfg(test)]
mod theme_wiring_tests {
    use super::*;
    use crate::settings::Settings;
    use crate::theme::{CustomTheme, ThemeColors, ThemeSel, DARK, LIGHT, WARM_PAPER};
    use crate::ui::palette::Palette;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// T35: these tests want to drive [`show_content`] directly (the
    /// content-only rendering, with no `AppState`/viewport machinery
    /// involved) through a real, headless `egui::Context`, the same way they
    /// did through the pre-T35 `show` (which opened its own `egui::Window`).
    /// A plain `egui::Window` of the test's own stands in for the real
    /// `egui::Window`/native viewport [`show_window`] now supplies - close
    /// enough for these tests' purposes (painted colours/text), since
    /// `show_content` itself never knew about either.
    fn show_in_window(
        ctx: &egui::Context,
        draft: &mut SettingsDraft,
        os_theme: OsTheme,
        settings_location: Option<&SettingsLocation>,
        palette: &Palette,
    ) -> Option<DialogOutcome> {
        let mut outcome = None;
        egui::Window::new("Settings")
            .id(egui::Id::new("settings_view_test_window"))
            .collapsible(false)
            .resizable(true)
            .default_size([420.0, 480.0])
            .show(ctx, |ui| {
                outcome = show_content(ui, draft, os_theme, settings_location, palette);
            });
        outcome
    }

    fn painted_text_color(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Option<egui::Color32> {
        shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => text_shape
                .galley
                .job
                .sections
                .first()
                .map(|s| s.format.color),
            _ => None,
        })
    }

    /// The colour a plain, unstyled widget's text (e.g. a `Button`'s label)
    /// is actually painted in. Unlike [`painted_text_color`]'s
    /// `galley.job.sections[0].format.color` - which such a widget leaves as
    /// `egui::Color32::PLACEHOLDER`, resolved only at paint time - this
    /// reads [`egui::epaint::TextShape::fallback_color`], the field egui
    /// substitutes for that placeholder (and the one `Ui::disable`'s opacity
    /// fade actually mutates, `epaint::shape_transform::adjust_colors`).
    fn painted_text_fallback_color(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Option<egui::Color32> {
        shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                Some(text_shape.fallback_color)
            }
            _ => None,
        })
    }

    /// Counts the painted text shapes whose text is exactly `text` - unlike
    /// [`painted_text_color`]/`painted`'s "is it painted anywhere at all",
    /// this tells apart "painted once" (e.g. only by the theme combo box's
    /// own selected-value text) from "painted twice" (also by some other
    /// widget showing the same string, such as the disabled name field for a
    /// built-in theme whose name matches the combo's).
    fn painted_text_count(shapes: &[egui::epaint::ClippedShape], text: &str) -> usize {
        shapes
            .iter()
            .filter(|clipped| {
                matches!(&clipped.shape, egui::Shape::Text(text_shape) if text_shape.galley.job.text == text)
            })
            .count()
    }

    #[test]
    fn settings_dialog_error_line_uses_palette_error_text() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            let mut draft = SettingsDraft {
                settings: Settings::default(),
                selected: ThemeSel::System,
                folder_text: String::new(),
                error: Some("A theme named \"Dark\" already exists".to_string()),
                // F14.4: a theme-name error switches to `Theme`.
                tab: SettingsTab::Theme,
            };
            // A brand-new `egui::Modal` id's very first frame is egui's own
            // disabled "sizing pass" (see `ui/dialogs.rs::text_input_modal`'s
            // doc comment) - nothing meaningful is painted to inspect a
            // colour from until the second, now-visible pass.
            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            warm_up.textures_delta.clear();

            let mut output = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            output.textures_delta.clear();

            assert_eq!(
                painted_text_color(&output.shapes, "A theme named \"Dark\" already exists"),
                Some(palette.error_text),
                "the Settings window's error line should be painted in \
                 palette.error_text for theme {theme:?}, not a hard-coded colour"
            );
        }
    }

    /// With no error, the error line must not be painted at all (F6.2:
    /// "hidden when empty") - the counterpart to the check above, so a
    /// regression that always shows *some* line (even an empty-string one)
    /// regardless of `draft.error` would still be caught.
    #[test]
    fn settings_dialog_with_no_error_paints_no_error_line() {
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut draft = SettingsDraft {
            settings: Settings::default(),
            selected: ThemeSel::System,
            folder_text: String::new(),
            error: None,
            tab: SettingsTab::Theme,
        };
        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        let has_error_colored_text = output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) => text_shape
                .galley
                .job
                .sections
                .iter()
                .any(|s| s.format.color == palette.error_text),
            _ => false,
        });
        output.textures_delta.clear();

        assert!(
            !has_error_colored_text,
            "no text should be painted in palette.error_text while draft.error is None"
        );
    }

    /// F9.5: "For `System`, the rows show the colours of the built-in it
    /// currently shows." Renders the Theme section with `draft.selected ==
    /// ThemeSel::System` under both `OsTheme::Light` and `OsTheme::Dark`,
    /// and checks that the `Background` row's hex text (painted by
    /// `theme_role_row`'s `ui.monospace(color.to_hex())`) is the matching
    /// built-in's own value, not the other one's - a regression that lost
    /// the `os_theme` wiring into `show_theme_section` (e.g. always showing
    /// `LIGHT`, or not reacting to `os_theme` at all) would be caught here,
    /// even though it can't be caught by a real OS switch in an automated
    /// test.
    #[test]
    fn theme_section_for_system_selection_shows_the_os_resolved_background_hex() {
        let palette = Palette::from(&LIGHT);
        for (os, expected, other) in [
            (
                OsTheme::Light,
                LIGHT.background.to_hex(),
                DARK.background.to_hex(),
            ),
            (
                OsTheme::Dark,
                DARK.background.to_hex(),
                LIGHT.background.to_hex(),
            ),
        ] {
            let ctx = egui::Context::default();
            let mut draft = SettingsDraft {
                settings: Settings::default(),
                selected: ThemeSel::System,
                folder_text: String::new(),
                error: None,
                tab: SettingsTab::Theme,
            };
            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show_in_window(&ctx, &mut draft, os, None, &palette);
            });
            warm_up.textures_delta.clear();

            let mut output = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show_in_window(&ctx, &mut draft, os, None, &palette);
            });
            output.textures_delta.clear();

            assert!(
                painted_text_color(&output.shapes, &expected).is_some(),
                "System's Background row should show {expected} for {os:?}"
            );
            assert!(
                painted_text_color(&output.shapes, &other).is_none(),
                "System's Background row should not show {other} (the other \
                 built-in's value) for {os:?}"
            );
        }
    }

    /// F9.5: the read-only hint ("Built-in themes are read-only - use New to
    /// customize.") is shown for a built-in selection and not for a custom
    /// one - the exact condition `show_theme_section` uses to disable the
    /// name field and colour buttons too, so this doubles as a check that
    /// `editable`/the hint agree with `draft.selected`.
    #[test]
    fn theme_section_shows_the_readonly_hint_only_for_a_builtin_selection() {
        let hint = "Built-in themes are read-only - use New to customize.";
        let palette = Palette::from(&LIGHT);

        let ctx = egui::Context::default();
        let mut builtin_draft = SettingsDraft {
            settings: Settings::default(),
            selected: ThemeSel::Builtin(0), // "Light"
            folder_text: String::new(),
            error: None,
            tab: SettingsTab::Theme,
        };
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut builtin_draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut builtin_output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut builtin_draft, OsTheme::Unknown, None, &palette);
        });
        builtin_output.textures_delta.clear();
        assert!(
            painted_text_color(&builtin_output.shapes, hint).is_some(),
            "the read-only hint should be shown while a built-in theme is selected"
        );

        let ctx = egui::Context::default();
        let mut custom_settings = Settings::default();
        custom_settings.theme.custom.push(CustomTheme {
            name: "Mine".to_string(),
            colors: ThemeColors::default(),
        });
        let mut custom_draft = SettingsDraft {
            settings: custom_settings,
            selected: ThemeSel::Custom(0),
            folder_text: String::new(),
            error: None,
            tab: SettingsTab::Theme,
        };
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut custom_draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut custom_output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut custom_draft, OsTheme::Unknown, None, &palette);
        });
        custom_output.textures_delta.clear();
        assert!(
            painted_text_color(&custom_output.shapes, hint).is_none(),
            "the read-only hint should not be shown while a custom theme is selected"
        );
    }

    /// F19.3/T49: `Warm Paper` (`Builtin(2)`) behaves exactly like `Light`/
    /// `Dark` - the F9.5 hint is shown, the disabled name field shows its own
    /// name (checked by counting, not merely finding, the painted "Warm
    /// Paper" text - the combo box's own selected-value text already paints
    /// one copy regardless of the name field, so only a count of 2 proves
    /// the name field itself is populated), and `Delete` is painted in
    /// `egui`'s own disabled (faded) colour, unlike the enabled colour it's
    /// painted in for a custom theme (F9.7: `Delete` is disabled for every
    /// built-in).
    #[test]
    fn theme_section_for_warm_paper_selection_is_read_only_and_shows_its_name() {
        let hint = "Built-in themes are read-only - use New to customize.";
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut draft = SettingsDraft {
            settings: Settings::default(),
            selected: ThemeSel::Builtin(2), // "Warm Paper"
            folder_text: String::new(),
            error: None,
            tab: SettingsTab::Theme,
        };

        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut layout = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        layout.textures_delta.clear();

        assert!(
            painted_text_color(&layout.shapes, hint).is_some(),
            "the read-only hint should be shown while Warm Paper is selected"
        );
        assert_eq!(
            painted_text_count(&layout.shapes, "Warm Paper"),
            2,
            "Warm Paper should be painted twice - once by the theme combo \
             box's own selected-value text, and once by the disabled name \
             field showing its own (uneditable) name - a regression that \
             left the name field blank or wrong would still leave the \
             combo's own copy, so only this count (not a mere \"was Warm \
             Paper painted anywhere\" check) can catch it"
        );

        let delete_color_disabled = painted_text_fallback_color(&layout.shapes, "Delete")
            .expect("Delete's own text shape should be painted while Warm Paper is selected");

        // Render the same `Delete` button with a custom theme selected,
        // where F9.7 leaves it enabled, as the comparison point: `egui`
        // fades a disabled widget's painted colours by `Visuals::
        // disabled_alpha()` (`ui.add_enabled`'s own mechanism), so Warm
        // Paper's `Delete` should come out exactly that much fainter than
        // this enabled rendering's - not merely "some other colour".
        let custom_ctx = egui::Context::default();
        let mut custom_settings = Settings::default();
        custom_settings.theme.custom.push(CustomTheme {
            name: "Mine".to_string(),
            colors: ThemeColors::default(),
        });
        let mut custom_draft = SettingsDraft {
            settings: custom_settings,
            selected: ThemeSel::Custom(0),
            folder_text: String::new(),
            error: None,
            tab: SettingsTab::Theme,
        };
        let mut custom_warm_up = custom_ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(
                &custom_ctx,
                &mut custom_draft,
                OsTheme::Unknown,
                None,
                &palette,
            );
        });
        custom_warm_up.textures_delta.clear();
        let mut custom_output = custom_ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(
                &custom_ctx,
                &mut custom_draft,
                OsTheme::Unknown,
                None,
                &palette,
            );
        });
        custom_output.textures_delta.clear();
        let delete_color_enabled = painted_text_fallback_color(&custom_output.shapes, "Delete")
            .expect("Delete's own text shape should be painted while a custom theme is selected");

        assert_ne!(
            delete_color_disabled, delete_color_enabled,
            "Delete should be painted in a visibly faded colour while Warm \
             Paper is selected, unlike its enabled colour while a custom \
             theme is selected"
        );
        assert_eq!(
            delete_color_disabled,
            delete_color_enabled.gamma_multiply(egui::Style::default().visuals.disabled_alpha()),
            "Delete's colour while Warm Paper is selected should be \
             exactly egui's own disabled_alpha() fade of its enabled \
             colour - the fade ui.add_enabled(false, ..) applies - not a \
             coincidental difference"
        );
    }

    // T36 (F14): before the tabs, a headless render-based test of
    // `show_settings_file_section` (F6.9's disabled message, F6.12's live
    // `File:` line) was attempted and dropped, because that section used to
    // sit below `show_content`'s `ScrollArea::vertical().max_height(400.0)`
    // once the always-present 14-row Theme table was above it, and egui's
    // widgets skip painting text outside the current clip rect - so nothing
    // from that section ever appeared in `ctx.run_ui`'s output shapes in a
    // headless test. T36 removes the obstacle: each tab now draws only its
    // own content, so `General`'s `Folder:` label is the very first thing in
    // its `ScrollArea` and needs no scrolling into view. See the three tests
    // below.

    fn draft_with_tab(tab: SettingsTab) -> SettingsDraft {
        SettingsDraft {
            settings: Settings::default(),
            selected: ThemeSel::System,
            folder_text: String::new(),
            error: None,
            tab,
        }
    }

    fn painted(shapes: &[egui::epaint::ClippedShape], text: &str) -> bool {
        painted_text_color(shapes, text).is_some()
    }

    /// F14.2: `General`'s content is the `Settings file` section (F6.12,
    /// whose `Folder:` label is painted regardless of `settings_location`,
    /// T31) and nothing from `Theme` (F9.3's `Theme:` combo label).
    #[test]
    fn general_tab_shows_folder_label_and_not_theme_label() {
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::General);

        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        output.textures_delta.clear();

        assert!(
            painted(&output.shapes, "Folder:"),
            "General should show the Settings file section's Folder: label"
        );
        assert!(
            !painted(&output.shapes, "Theme:"),
            "General should not show the Theme tab's Theme: label"
        );
    }

    /// F14.2: `Theme`'s content is the theme editor (F9.3's `Theme:` combo
    /// label) and nothing from `General`'s `Settings file` section (F6.12's
    /// `Folder:` label).
    #[test]
    fn theme_tab_shows_theme_label_and_not_folder_label() {
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Theme);

        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        output.textures_delta.clear();

        assert!(
            painted(&output.shapes, "Theme:"),
            "Theme should show the theme editor's Theme: label"
        );
        assert!(
            !painted(&output.shapes, "Folder:"),
            "Theme should not show the General tab's Folder: label"
        );
    }

    /// F14.1: "The error line ... [is] the same on every tab" - it stays
    /// visible/painted even while `Panels` is selected, although nothing on
    /// `Panels` itself (the `Quick search` radio buttons) can produce an
    /// error.
    #[test]
    fn error_line_stays_visible_while_panels_tab_is_selected() {
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut draft = SettingsDraft {
            error: Some("Settings could not be saved: example".to_string()),
            ..draft_with_tab(SettingsTab::Panels)
        };

        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        output.textures_delta.clear();

        assert_eq!(
            painted_text_color(&output.shapes, "Settings could not be saved: example"),
            Some(palette.error_text),
            "the error line should stay visible, in palette.error_text, \
             while Panels is selected"
        );
    }

    /// Finds the on-screen rect of the first shape that painted `text`
    /// exactly (the same lookup `painted`/`painted_text_color` use above),
    /// so a test can click on it.
    fn painted_text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> egui::Rect {
        shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size()),
                ),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{text:?} should have painted somewhere"))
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

    /// The T36 review's noted gap: the tests above all drive tab switching
    /// by setting `draft.tab` directly, never by clicking `show_tab_row`'s
    /// own `selectable_label`s. This drives a real synthetic click instead,
    /// following the same two-pass pattern
    /// `ui/mod.rs::row_click_through_label_tests` documents (egui hit-tests
    /// a pass's pointer events against the *previous* pass's rects, `egui::
    /// Context::read_response`'s own contract): a layout pass records where
    /// the "Panels" label painted on `General`, then a synthetic
    /// press-and-release lands squarely on it.
    ///
    /// Also checks F14.3's "Clicking a tab only changes what is shown": an
    /// edit already made to `draft.settings` (on `Panels`, before ever
    /// switching away from it) is still there after the click, confirming a
    /// real click - not just a direct `draft.tab` assignment - leaves
    /// `draft.settings` alone.
    #[test]
    fn clicking_the_panels_tab_label_switches_to_it_and_keeps_its_edit() {
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::General);
        // An edit made on Panels before this test ever switches away from
        // it - the click below must leave it alone.
        draft.settings.quick_search.mode = MatchMode::Regex;

        // Two settling passes, as the other tests in this module use, then
        // a third, layout-only pass whose rects the click is hit-tested
        // against.
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        warm_up.textures_delta.clear();
        let mut warm_up_2 = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        warm_up_2.textures_delta.clear();
        let mut layout = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        layout.textures_delta.clear();

        let panels_rect = painted_text_rect(&layout.shapes, "Panels");
        assert_eq!(
            draft.tab,
            SettingsTab::General,
            "sanity: still on General right before the click"
        );

        let mut clicked = ctx.run_ui(click_input(panels_rect.center()), |_ui| {
            let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
        });
        clicked.textures_delta.clear();

        assert_eq!(
            draft.tab,
            SettingsTab::Panels,
            "a real click landing on the Panels tab label must switch \
             draft.tab to Panels"
        );
        assert_eq!(
            draft.settings.quick_search.mode,
            MatchMode::Regex,
            "F14.3: clicking a tab must not touch draft.settings - the \
             edit made on Panels before the click must survive it"
        );
    }

    /// T54 (5.7, Q59 revised): the theme combo's highlighted current item
    /// (`settings_theme_combo`, F9.3) must read like the drive buttons/tab
    /// row - `palette.on_accent` on the unchanged `accent` fill - via
    /// `set_list_selection`, scoped to the popup list's own `Ui` only. Opens
    /// the popup with a real synthetic click on the combo button (the same
    /// `click_input`/`painted_text_rect` technique
    /// `clicking_the_panels_tab_label_switches_to_it_and_keeps_its_edit`
    /// above uses), then renders past both the popup's own first-ever-open
    /// sizing pass and `egui::Area`'s fade-in (0.36.2's `containers/
    /// area.rs`, see `ui/dialogs.rs`'s `render_dialog_three_times_past_the_
    /// fade_in` for the same mechanism and why it matters for a colour
    /// check like this one). `draft.selected` stays `Builtin(2)` ("Warm
    /// Paper") throughout; only the *applied* `palette` passed in varies
    /// between `Warm Paper`'s own and `Dark`'s, proving the list follows
    /// whichever `Palette` `show_content`'s caller actually hands it rather
    /// than a colour tied to the selection itself.
    #[test]
    fn settings_theme_combo_highlighted_item_uses_on_accent_in_warm_paper_and_dark() {
        for applied_theme in [&WARM_PAPER, &DARK] {
            let palette = Palette::from(applied_theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, applied_theme);
            let mut draft = SettingsDraft {
                settings: Settings::default(),
                selected: ThemeSel::Builtin(2), // "Warm Paper"
                folder_text: String::new(),
                error: None,
                tab: SettingsTab::Theme,
            };

            let mut input = windowed_input();
            input.time = Some(0.0);

            let mut warm_up = ctx.run_ui(input.clone(), |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            warm_up.textures_delta.clear();
            let mut layout = ctx.run_ui(input.clone(), |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            layout.textures_delta.clear();

            let combo_rect = painted_text_rect(&layout.shapes, "Warm Paper");
            let mut click = click_input(combo_rect.center());
            click.time = Some(0.0);
            let mut opened = ctx.run_ui(click, |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            opened.textures_delta.clear();

            // The popup's own `Area` first-ever appearance is a sizing
            // pass (mirroring `egui::Modal`'s - `ui/dialogs.rs`'s
            // `text_input_modal`'s own doc comment), so the list is only
            // actually visible from the *next* frame onward.
            let mut first_visible = ctx.run_ui(input, |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            first_visible.textures_delta.clear();

            let mut later = windowed_input();
            later.time = Some(1.0);
            let mut output = ctx.run_ui(later, |_ui| {
                let _ = show_in_window(&ctx, &mut draft, OsTheme::Unknown, None, &palette);
            });
            output.textures_delta.clear();

            // `selectable_label`'s own colour is laid out with a
            // placeholder-coloured section and only resolved at paint
            // time, via `override_text_color`/`fallback_color` - the same
            // precedence `selected_tab_label_is_painted_in_on_accent_once_
            // the_theme_is_applied` (`layout_tests`, below) uses.
            let mut texts: Vec<(String, egui::Color32, f32)> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text_shape) => Some((
                        text_shape.galley.job.text.clone(),
                        text_shape
                            .override_text_color
                            .unwrap_or(text_shape.fallback_color),
                        text_shape.pos.y,
                    )),
                    _ => None,
                })
                .collect();
            texts.sort_by(|a, b| a.2.total_cmp(&b.2));

            for other in ["System", "Light", "Dark"] {
                let color = texts
                    .iter()
                    .find(|(t, ..)| t == other)
                    .map(|(_, c, _)| *c)
                    .unwrap_or_else(|| panic!("expected {other:?} among the painted list items"));
                assert_eq!(
                    color, palette.text,
                    "the unselected list item {other:?} should be painted \
                     in text, got {color:?}"
                );
            }

            // "Warm Paper" is painted three times, top to bottom (`texts`
            // is sorted by `pos.y`): the combo button's own label (`text`),
            // the disabled built-in-name field below it (F9.5, faded via
            // `disabled_alpha` - not part of what this task changes, so
            // not asserted here beyond being in between), and the list's
            // highlighted current item, below both (`on_accent`).
            let warm_paper_occurrences: Vec<&(String, egui::Color32, f32)> =
                texts.iter().filter(|(t, ..)| t == "Warm Paper").collect();
            assert_eq!(
                warm_paper_occurrences.len(),
                3,
                "expected \"Warm Paper\" painted exactly three times (the \
                 combo button's own label, the disabled name field, and \
                 the list's highlighted item), got {warm_paper_occurrences:?}"
            );
            let button_color = warm_paper_occurrences[0].1;
            let list_item_color = warm_paper_occurrences[2].1;
            assert_eq!(
                button_color, palette.text,
                "the combo button's own label should stay text, got {button_color:?}"
            );
            assert_eq!(
                list_item_color, palette.on_accent,
                "the list's highlighted \"Warm Paper\" item should be \
                 on_accent, got {list_item_color:?}"
            );
        }
    }
}

/// T46 (F14.1, UX review finding 3): the error line and OK/Cancel are pinned
/// at the bottom of the window, and the selected tab's own `ScrollArea`
/// fills whatever height that leaves, instead of a smaller fixed/clipped
/// height. Unlike `theme_wiring_tests` above (which
/// drives [`show_content`] through a resizable, auto-growing `egui::Window`
/// that can't prove anything about a *specific* window size), these tests
/// drive it directly against a root `Ui` sized to the real F10.1 window
/// sizes, the same `ctx.run_ui(input, |ui| show_content(ui, ...))` pattern
/// `ui/queue_view.rs::realistic_windowed_input`/`ui/ops_strip.rs`'s own
/// realistic-window-size tests use.
#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::settings::Settings;
    use crate::theme::{CustomTheme, ThemeColors, ThemeSel, DARK, LIGHT, WARM_PAPER};
    use crate::ui::palette::Palette;

    /// The most OK/Cancel can sit above the content's bottom: 8px CentralPanel
    /// margin, 4px trailing space, 3px item spacing and about 3px of label inset
    /// inside the button.
    const BOTTOM_TOLERANCE: f32 = 18.0;

    /// F10.1's default Settings window size (560x640).
    fn default_sized_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 640.0),
            )),
            ..Default::default()
        }
    }

    /// F10.1's minimum Settings window size (420x360).
    fn minimum_sized_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(420.0, 360.0),
            )),
            ..Default::default()
        }
    }

    /// A draft with one custom theme, selected, on the given tab.
    fn custom_theme_draft(tab: SettingsTab) -> SettingsDraft {
        let mut settings = Settings::default();
        settings.theme.custom.push(CustomTheme {
            name: "Mine".to_string(),
            colors: ThemeColors::default(),
        });
        SettingsDraft {
            settings,
            selected: ThemeSel::Custom(0),
            folder_text: String::new(),
            error: None,
            tab,
        }
    }

    fn draft_with_tab(tab: SettingsTab) -> SettingsDraft {
        SettingsDraft {
            settings: Settings::default(),
            selected: ThemeSel::System,
            folder_text: String::new(),
            error: None,
            tab,
        }
    }

    fn render(
        ctx: &egui::Context,
        draft: &mut SettingsDraft,
        input: egui::RawInput,
    ) -> egui::FullOutput {
        let palette = Palette::from(&LIGHT);
        let mut output = ctx.run_ui(input, |ui| {
            let _ = show_content(ui, draft, OsTheme::Unknown, None, &palette);
        });
        output.textures_delta.clear();
        output
    }

    /// The F9 role-table order [`theme_rows`] draws, matching `ThemeColors`'s
    /// own field order (the same 14 labels `theme_rows`' macro invocations
    /// use).
    const ROLE_LABELS: [&str; 14] = [
        "Background",
        "Text",
        "Muted text",
        "Active header",
        "List background",
        "List stripe",
        "Cursor background",
        "Cursor text",
        "Marked text",
        "Accent",
        "Widget background",
        "Dialog background",
        "Border",
        "Error text",
    ];

    fn painted_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size()),
            ),
            _ => None,
        })
    }

    fn painted(shapes: &[egui::epaint::ClippedShape], text: &str) -> bool {
        painted_rect(shapes, text).is_some()
    }

    /// Scroll-wheel events moving the content down by about `total_points`,
    /// chunked into steps under `egui::ScrollArea`'s own 8-point
    /// immediate-apply threshold - the same `scroll_down_events` helper
    /// `ui/queue_view.rs`'s realistic-window-size scrolling test uses.
    fn scroll_down_events(total_points: f32) -> Vec<egui::Event> {
        const STEP: f32 = 7.9;
        let count = (total_points / STEP).ceil() as usize;
        (0..count)
            .map(|_| egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -STEP),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
    }

    /// 560x640 (F10.1's default), `Theme` tab, with a custom theme selected:
    /// all 14 role rows are visible without scrolling, including the last
    /// two (`Border` and `Error text`), and OK/Cancel's bottom edges sit
    /// within `BOTTOM_TOLERANCE` of the content's own bottom edge.
    #[test]
    fn theme_tab_at_default_size_shows_all_rows_and_pins_buttons_near_the_bottom() {
        let ctx = egui::Context::default();
        let mut draft = custom_theme_draft(SettingsTab::Theme);

        // A warm-up frame, then the one actually inspected - the same
        // two-pass pattern `theme_wiring_tests` above uses.
        let _ = render(&ctx, &mut draft, default_sized_input());
        let output = render(&ctx, &mut draft, default_sized_input());

        for label in ROLE_LABELS {
            assert!(
                painted(&output.shapes, label),
                "role row {label:?} should be visible without scrolling at \
                 560x640 with all 14 rows"
            );
        }

        let ok_rect = painted_rect(&output.shapes, "OK").expect("OK should be painted");
        let cancel_rect = painted_rect(&output.shapes, "Cancel").expect("Cancel should be painted");

        assert!(
            (640.0 - ok_rect.bottom()).abs() <= BOTTOM_TOLERANCE,
            "OK's bottom edge ({}) should be within {BOTTOM_TOLERANCE}px of the content's \
             bottom edge (640)",
            ok_rect.bottom()
        );
        assert!(
            (640.0 - cancel_rect.bottom()).abs() <= BOTTOM_TOLERANCE,
            "Cancel's bottom edge ({}) should be within {BOTTOM_TOLERANCE}px of the \
             content's bottom edge (640)",
            cancel_rect.bottom()
        );
    }

    /// F19/T49's own T46 regression check: with `Warm Paper` (`Builtin(2)`)
    /// selected instead of a custom theme, all 14 role rows are still
    /// visible without scrolling at 560x640 - the third built-in's read-only
    /// rows take no more vertical space than a custom theme's editable ones.
    #[test]
    fn theme_tab_at_default_size_shows_all_rows_for_warm_paper() {
        let ctx = egui::Context::default();
        let mut draft = SettingsDraft {
            settings: Settings::default(),
            selected: ThemeSel::Builtin(2), // "Warm Paper"
            folder_text: String::new(),
            error: None,
            tab: SettingsTab::Theme,
        };

        let _ = render(&ctx, &mut draft, default_sized_input());
        let output = render(&ctx, &mut draft, default_sized_input());

        for label in ROLE_LABELS {
            assert!(
                painted(&output.shapes, label),
                "role row {label:?} should be visible without scrolling at \
                 560x640 with Warm Paper selected"
            );
        }
    }

    /// F14.1 ("the same on every tab"): at 560x640, OK's rect is identical
    /// on `General`, `Panels`, `Theme` and `Programs` - the bottom bar's height depends
    /// only on its own content (the error line, when shown, and the button
    /// row), never on the selected tab's.
    #[test]
    fn ok_rect_is_the_same_on_every_tab_at_default_size() {
        let mut rects = Vec::new();
        for tab in [
            SettingsTab::General,
            SettingsTab::Panels,
            SettingsTab::Theme,
            SettingsTab::Programs,
        ] {
            let ctx = egui::Context::default();
            let mut draft = draft_with_tab(tab);
            let _ = render(&ctx, &mut draft, default_sized_input());
            let output = render(&ctx, &mut draft, default_sized_input());
            rects.push(painted_rect(&output.shapes, "OK").expect("OK should be painted"));
        }

        for rect in &rects[1..] {
            assert!(
                (rect.min - rects[0].min).length() < 0.5
                    && (rect.max - rects[0].max).length() < 0.5,
                "OK's rect should be identical on every tab at 560x640: \
                 {:?} vs {:?}",
                rects[0],
                rect
            );
        }
    }

    /// T65 (F21.7, F22.7, F10.1): at 560x640, the `Programs` tab with a
    /// terminal `Program:` set (so `Arguments:` is enabled) shows the three
    /// `Program:` fields, `Arguments:`, the `{command}` line (now three
    /// sentences long, T103/T105) and the `Terminal`, `Viewer (F3)` and
    /// `Editor (F4)` groups without scrolling - every one of them sits above
    /// OK's top edge.
    #[test]
    fn programs_tab_at_default_size_shows_all_fields_above_ok_cancel() {
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);
        draft.settings.programs.terminal = "pwsh.exe".to_string();

        let _ = render(&ctx, &mut draft, default_sized_input());
        let output = render(&ctx, &mut draft, default_sized_input());

        let ok_rect = painted_rect(&output.shapes, "OK").expect("OK should be painted");

        for id_salt in [
            "settings_programs_terminal",
            "settings_programs_terminal_arguments",
            "settings_programs_viewer",
            "settings_programs_editor",
        ] {
            let response = ctx
                .read_response(egui::Id::new(id_salt))
                .unwrap_or_else(|| panic!("{id_salt} should be laid out"));
            assert!(response.enabled(), "{id_salt} should be enabled");
            assert!(
                response.rect.bottom() <= ok_rect.top(),
                "{id_salt} should sit above OK without scrolling: field {:?}, OK {ok_rect:?}",
                response.rect
            );
        }

        for text in [
            "Terminal",
            "Viewer (F3)",
            "Editor (F4)",
            "{command} is replaced by the text typed in the command line. When no quick search \
             or dialog is open, start typing in a file panel to open the hidden command line. \
             Ctrl+Up or Ctrl+Down opens it too, showing its command history.",
            "Show images, video, audio, PDF and Office files inside the viewer, using their \
             default application",
            "Only when Program is empty. If a program cannot be shown inside the viewer, it \
             opens in its own window.",
        ] {
            let rect = painted_rect(&output.shapes, text)
                .unwrap_or_else(|| panic!("{text:?} should be painted"));
            assert!(
                rect.bottom() <= ok_rect.top(),
                "{text:?} should sit above OK without scrolling: text {rect:?}, OK {ok_rect:?}"
            );
        }
    }

    /// UX review (T210 round 2, MINOR 2): at the Settings window's minimum
    /// size (420x360), the `Programs` tab's content - including the new
    /// `embed_external_viewers` checkbox and its hint - must still fit
    /// above OK/Cancel without needing to scroll, the same way
    /// [`programs_tab_at_default_size_shows_all_fields_above_ok_cancel`]
    /// checks at the default size. Catches a regression where the
    /// checkbox+hint rows' own height pushes the `Editor (F4)` group's
    /// `Program:` field below the scroll area's visible bottom.
    #[test]
    fn programs_tab_at_minimum_size_shows_the_editor_field_without_clipping() {
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);
        draft.settings.programs.terminal = "pwsh.exe".to_string();

        let _ = render(&ctx, &mut draft, minimum_sized_input());
        let output = render(&ctx, &mut draft, minimum_sized_input());

        let ok_rect = painted_rect(&output.shapes, "OK").expect("OK should be painted");
        let editor_response = ctx
            .read_response(egui::Id::new("settings_programs_editor"))
            .expect("the Editor (F4) Program: field should be laid out");
        assert!(
            editor_response.rect.bottom() <= ok_rect.top(),
            "the Editor (F4) Program: field should sit above OK without \
             scrolling at the Settings window's minimum size (420x360): \
             field {:?}, OK {ok_rect:?}",
            editor_response.rect
        );
    }

    /// UX review (T210 round 2, MINOR 1): the `embed_external_viewers`
    /// hint must start at the same x-offset as the checkbox's own label
    /// text, not under the checkbox's box (every other hint in this tab is
    /// not tied to a checkbox and stays flush with the box, but this one
    /// is tied to the checkbox right above it).
    #[test]
    fn embed_external_viewers_hint_starts_under_the_checkbox_label() {
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);

        let _ = render(&ctx, &mut draft, default_sized_input());
        let output = render(&ctx, &mut draft, default_sized_input());

        let label_rect = painted_rect(
            &output.shapes,
            "Show images, video, audio, PDF and Office files inside the viewer, using their \
             default application",
        )
        .expect("the checkbox's label should be painted");
        let hint_rect = painted_rect(
            &output.shapes,
            "Only when Program is empty. If a program cannot be shown inside the viewer, it \
             opens in its own window.",
        )
        .expect("the hint should be painted");

        assert!(
            (hint_rect.min.x - label_rect.min.x).abs() < 0.5,
            "the hint should start at the same x-offset as the checkbox's \
             own label: hint {hint_rect:?}, label {label_rect:?}"
        );
    }

    /// 420x360 (F10.1's minimum), `Theme` tab: the content overflows, so the
    /// last role row (`Error text`) starts out scrolled out of view; after a
    /// scroll event over the tab content, OK's and Cancel's rects are
    /// unchanged and still visible, and the last role row is now visible.
    #[test]
    fn scrolling_at_minimum_size_reveals_the_last_role_row_without_moving_the_buttons() {
        let ctx = egui::Context::default();
        let mut draft = custom_theme_draft(SettingsTab::Theme);

        let _ = render(&ctx, &mut draft, minimum_sized_input());
        let before = render(&ctx, &mut draft, minimum_sized_input());

        assert!(
            !painted(&before.shapes, "Error text"),
            "the content should overflow at 420x360, scrolling the last \
             role row (Error text) out of view before any scrolling"
        );
        let ok_before = painted_rect(&before.shapes, "OK").expect("OK should be painted");
        let cancel_before =
            painted_rect(&before.shapes, "Cancel").expect("Cancel should be painted");

        // A couple of frames of scroll-wheel input over the tab content,
        // the way a real wheel backend delivers it.
        let pointer_pos = egui::pos2(20.0, 150.0);
        for _ in 0..2 {
            let mut input = minimum_sized_input();
            input.events.push(egui::Event::PointerMoved(pointer_pos));
            input.events.extend(scroll_down_events(2000.0));
            let _ = render(&ctx, &mut draft, input);
        }
        // One more settle frame with no new input, to observe the offset
        // accumulated above.
        let after = render(&ctx, &mut draft, minimum_sized_input());

        assert!(
            painted(&after.shapes, "Error text"),
            "the last role row (Error text) should be visible after \
             scrolling down at 420x360"
        );
        let ok_after = painted_rect(&after.shapes, "OK").expect("OK should be painted");
        let cancel_after = painted_rect(&after.shapes, "Cancel").expect("Cancel should be painted");

        assert_eq!(
            ok_before, ok_after,
            "OK's rect must not move when the tab content scrolls"
        );
        assert_eq!(
            cancel_before, cancel_after,
            "Cancel's rect must not move when the tab content scrolls"
        );
    }

    /// With `draft.error` set, the error line is visible directly above
    /// OK/Cancel on every tab (`General`, `Panels`, `Theme` and `Programs`),
    /// at the default window size.
    #[test]
    fn error_line_is_visible_directly_above_ok_cancel_on_every_tab() {
        for tab in [
            SettingsTab::General,
            SettingsTab::Panels,
            SettingsTab::Theme,
            SettingsTab::Programs,
        ] {
            let ctx = egui::Context::default();
            let mut draft = SettingsDraft {
                error: Some("Settings could not be saved: example".to_string()),
                ..draft_with_tab(tab)
            };
            let _ = render(&ctx, &mut draft, default_sized_input());
            let output = render(&ctx, &mut draft, default_sized_input());

            let error_rect = painted_rect(&output.shapes, "Settings could not be saved: example")
                .unwrap_or_else(|| panic!("the error line should be visible on {tab:?}"));
            let ok_rect = painted_rect(&output.shapes, "OK").expect("OK should be painted");

            assert!(
                error_rect.bottom() <= ok_rect.top(),
                "the error line should sit directly above OK on {tab:?}: \
                 error {error_rect:?}, OK {ok_rect:?}"
            );
        }
    }

    /// The error line's rect does not move when the Theme tab's content
    /// scrolls, at the minimum window size (420x360), where that content
    /// actually overflows. Also checks (the code review's minor finding)
    /// that the scroll itself actually happened - without this, the test
    /// would still pass even if scroll input had stopped working
    /// altogether, the same `Error text` role-row-visibility check
    /// [`scrolling_at_minimum_size_reveals_the_last_role_row_without_moving_the_buttons`]
    /// above already uses to prove *its* scroll happened.
    #[test]
    fn error_line_rect_does_not_move_when_the_content_scrolls() {
        let ctx = egui::Context::default();
        let mut draft = SettingsDraft {
            error: Some("Settings could not be saved: example".to_string()),
            ..custom_theme_draft(SettingsTab::Theme)
        };

        let _ = render(&ctx, &mut draft, minimum_sized_input());
        let before = render(&ctx, &mut draft, minimum_sized_input());
        let error_before = painted_rect(&before.shapes, "Settings could not be saved: example")
            .expect("the error line should be visible before scrolling");
        assert!(
            !painted(&before.shapes, "Error text"),
            "the content should overflow at 420x360, scrolling the last \
             role row (Error text) out of view before any scrolling"
        );

        let pointer_pos = egui::pos2(20.0, 150.0);
        for _ in 0..2 {
            let mut input = minimum_sized_input();
            input.events.push(egui::Event::PointerMoved(pointer_pos));
            input.events.extend(scroll_down_events(2000.0));
            let _ = render(&ctx, &mut draft, input);
        }
        let after = render(&ctx, &mut draft, minimum_sized_input());
        let error_after = painted_rect(&after.shapes, "Settings could not be saved: example")
            .expect("the error line should be visible after scrolling");

        assert!(
            painted(&after.shapes, "Error text"),
            "the last role row (Error text) should be visible after \
             scrolling down at 420x360 - proof the scroll input above \
             actually had an effect"
        );
        assert_eq!(
            error_before, error_after,
            "the error line's rect must not move when the tab content scrolls"
        );
    }

    /// T46 fixup, MAJOR #1 (keyboard Tab order regression): with the
    /// `General` tab selected and its own `On close` checkbox already
    /// focused, pressing Tab must move focus to OK, not the other way
    /// around - the on-screen top-to-bottom order (checkbox, then OK, then
    /// Cancel), matching the pre-T46 behaviour and WCAG 2.4.3. Before the
    /// fixup, `egui::Panel::bottom` built OK/Cancel's widgets *before* the
    /// tab content's, so Tab reached OK/Cancel first instead.
    #[test]
    fn tab_from_the_general_checkbox_moves_focus_to_ok() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&LIGHT);
        let mut draft = draft_with_tab(SettingsTab::General);

        let render_with_ids = |ctx: &egui::Context,
                               draft: &mut SettingsDraft,
                               input: egui::RawInput|
         -> (egui::FullOutput, egui::Id, Option<egui::Id>) {
            let mut ids = None;
            let mut output = ctx.run_ui(input, |ui| {
                let (_, ok_id, general_checkbox_id, _) =
                    show_content_with_ids(ui, draft, OsTheme::Unknown, None, &palette);
                ids = Some((ok_id, general_checkbox_id));
            });
            output.textures_delta.clear();
            let (ok_id, general_checkbox_id) =
                ids.expect("show_content_with_ids always returns ids");
            (output, ok_id, general_checkbox_id)
        };

        // Settle, then focus the checkbox explicitly (as if the user had
        // already tabbed/clicked their way there) and let that take effect.
        let (_, _, general_checkbox_id) = render_with_ids(&ctx, &mut draft, default_sized_input());
        let checkbox_id = general_checkbox_id
            .expect("General's checkbox id should be captured while General is selected");
        ctx.memory_mut(|m| m.request_focus(checkbox_id));
        let _ = render_with_ids(&ctx, &mut draft, default_sized_input());
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(checkbox_id),
            "sanity: the checkbox should actually be focused before Tab is pressed"
        );

        // A single Tab key press.
        let mut tab_input = default_sized_input();
        tab_input.events.push(egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let (_, ok_id_after_tab, _) = render_with_ids(&ctx, &mut draft, tab_input);

        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(ok_id_after_tab),
            "Tab from the General tab's own (and only) checkbox should move \
             focus to OK, matching the on-screen top-to-bottom order"
        );
    }

    /// T210/F42.1: clicking the `Viewer (F3)` group's
    /// `embed_external_viewers` checkbox (or its label - the same one
    /// `ui.checkbox` widget) toggles `draft.settings.programs.
    /// embed_external_viewers`, the same two-pass synthetic-click pattern
    /// `theme_wiring_tests::clicking_the_panels_tab_label_switches_to_it_
    /// and_keeps_its_edit` uses: a layout pass records where the checkbox's
    /// label painted, then a synthetic press-and-release lands on it.
    #[test]
    fn clicking_the_embed_external_viewers_checkbox_toggles_the_draft() {
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);
        assert!(
            !draft.settings.programs.embed_external_viewers,
            "starts unchecked by default (F42.1)"
        );

        let _ = render(&ctx, &mut draft, default_sized_input());
        let settled = render(&ctx, &mut draft, default_sized_input());
        let label_rect = painted_rect(
            &settled.shapes,
            "Show images, video, audio, PDF and Office files inside the viewer, using their \
             default application",
        )
        .expect("the checkbox's label should be painted");

        let mut click = default_sized_input();
        let pos = label_rect.center();
        click.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        click.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut draft, click);

        assert!(
            draft.settings.programs.embed_external_viewers,
            "clicking the checkbox should toggle the draft's \
             embed_external_viewers"
        );
    }

    /// T210/F42.1 (code review, optional MINOR, round 2): the checkbox
    /// must stay enabled and keep toggling even while the `Viewer`
    /// `Program:` field is non-empty - F42.1: "The checkbox is always
    /// enabled, also when `Program:` is not empty. It just has no effect
    /// then." Guards against a future accidental `add_enabled` regression
    /// that would only show up once a viewer program is actually set, the
    /// one case [`clicking_the_embed_external_viewers_checkbox_toggles_the_draft`]
    /// above (an empty `Program:` field) doesn't cover.
    #[test]
    fn clicking_the_embed_external_viewers_checkbox_toggles_the_draft_with_a_viewer_program_set() {
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);
        draft.settings.programs.viewer = "x".into();
        assert!(
            !draft.settings.programs.embed_external_viewers,
            "starts unchecked by default (F42.1)"
        );

        let _ = render(&ctx, &mut draft, default_sized_input());
        let settled = render(&ctx, &mut draft, default_sized_input());
        let label_rect = painted_rect(
            &settled.shapes,
            "Show images, video, audio, PDF and Office files inside the viewer, using their \
             default application",
        )
        .expect("the checkbox's label should be painted");

        let mut click = default_sized_input();
        let pos = label_rect.center();
        click.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        click.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut draft, click);

        assert!(
            draft.settings.programs.embed_external_viewers,
            "clicking the checkbox should toggle the draft's embed_external_viewers \
             even while the Viewer Program: field holds text"
        );
    }

    /// T210/F42.1: "F32's Tab order includes it, after `Program:`." With the
    /// `Viewer (F3)` group's `Program:` field focused, pressing Tab must move
    /// focus to the `embed_external_viewers` checkbox next, the same
    /// widget-creation-order mechanism `tab_from_the_general_checkbox_
    /// moves_focus_to_ok` above checks for `General`.
    #[test]
    fn tab_from_viewer_program_field_reaches_embed_external_viewers_checkbox_next() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&LIGHT);
        let mut draft = draft_with_tab(SettingsTab::Programs);

        let render_with_ids = |ctx: &egui::Context,
                               draft: &mut SettingsDraft,
                               input: egui::RawInput|
         -> Option<egui::Id> {
            let mut checkbox_id = None;
            let mut output = ctx.run_ui(input, |ui| {
                let (_, _, _, programs_checkbox_id) =
                    show_content_with_ids(ui, draft, OsTheme::Unknown, None, &palette);
                checkbox_id = programs_checkbox_id;
            });
            output.textures_delta.clear();
            checkbox_id
        };

        // Settle, then focus the viewer Program: field explicitly (as if the
        // user had already tabbed/clicked their way there).
        let _ = render_with_ids(&ctx, &mut draft, default_sized_input());
        let viewer_field_id = egui::Id::new("settings_programs_viewer");
        ctx.memory_mut(|m| m.request_focus(viewer_field_id));
        let _ = render_with_ids(&ctx, &mut draft, default_sized_input());
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(viewer_field_id),
            "sanity: the viewer Program: field should actually be focused \
             before Tab is pressed"
        );

        // A single Tab key press.
        let mut tab_input = default_sized_input();
        tab_input.events.push(egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let checkbox_id = render_with_ids(&ctx, &mut draft, tab_input).expect(
            "Programs' embed_external_viewers checkbox id should be \
             captured while Programs is selected",
        );

        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(checkbox_id),
            "Tab from the viewer Program: field should move focus to the \
             embed_external_viewers checkbox next (F42.1)"
        );
    }

    /// Tester independent check (T210/F42.1): the same Tab-order rule as
    /// [`tab_from_viewer_program_field_reaches_embed_external_viewers_checkbox_next`],
    /// but with the `Viewer (F3)` `Program:` field holding a non-empty
    /// value (`"mpv.exe --fs"`, a different literal from every other test
    /// in this file). F42.1 says the checkbox "is always enabled, also
    /// when `Program:` is not empty" and that Tab order "includes it,
    /// after `Program:`" - this guards against a regression where a
    /// non-empty `Program:` field would disable (and so skip in Tab order)
    /// the checkbox right after it, a case the empty-field test above does
    /// not exercise.
    #[test]
    fn tab_from_viewer_program_field_reaches_embed_external_viewers_checkbox_next_with_a_viewer_program_set(
    ) {
        let ctx = egui::Context::default();
        let palette = Palette::from(&LIGHT);
        let mut draft = draft_with_tab(SettingsTab::Programs);
        draft.settings.programs.viewer = "mpv.exe --fs".to_string();

        let render_with_ids = |ctx: &egui::Context,
                               draft: &mut SettingsDraft,
                               input: egui::RawInput|
         -> Option<egui::Id> {
            let mut checkbox_id = None;
            let mut output = ctx.run_ui(input, |ui| {
                let (_, _, _, programs_checkbox_id) =
                    show_content_with_ids(ui, draft, OsTheme::Unknown, None, &palette);
                checkbox_id = programs_checkbox_id;
            });
            output.textures_delta.clear();
            checkbox_id
        };

        let _ = render_with_ids(&ctx, &mut draft, default_sized_input());
        let viewer_field_id = egui::Id::new("settings_programs_viewer");
        ctx.memory_mut(|m| m.request_focus(viewer_field_id));
        let _ = render_with_ids(&ctx, &mut draft, default_sized_input());
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(viewer_field_id),
            "sanity: the viewer Program: field should actually be focused \
             before Tab is pressed, even while it holds text"
        );

        let mut tab_input = default_sized_input();
        tab_input.events.push(egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let checkbox_id = render_with_ids(&ctx, &mut draft, tab_input).expect(
            "Programs' embed_external_viewers checkbox id should be \
             captured while Programs is selected",
        );

        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(checkbox_id),
            "Tab from a non-empty viewer Program: field should still move \
             focus to the embed_external_viewers checkbox next, proof it \
             was not skipped as disabled (F42.1)"
        );
        assert_eq!(
            draft.settings.programs.viewer, "mpv.exe --fs",
            "sanity: focus movement must not have altered the Program: \
             field's own text"
        );
    }

    /// T46 fixup, MAJOR #2 (one-frame flicker): the code review's own
    /// repro - two settled frames with no error, then exactly one more
    /// frame (deliberately with no extra warm-up after `draft.error` is
    /// set, unlike every other test above, since a warm-up frame is exactly
    /// what would hide this bug) - must already paint OK/Cancel at the
    /// correct, stable position, directly below the now-visible error line.
    /// Checked against a reference window that settled several frames
    /// *with* the error already present from the start, so this isn't just
    /// "OK/Cancel are painted somewhere" but "already at the one true
    /// settled position", ruling out the stale (error-less) position
    /// `egui::Panel`'s own last-frame-height-based sizing would have used.
    #[test]
    fn ok_and_cancel_stay_correct_on_the_very_first_frame_the_error_appears() {
        let error_text = "Settings could not be saved: example";
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::General);

        // Two settled frames with no error - the code review's own repro.
        for _ in 0..2 {
            let _ = render(&ctx, &mut draft, default_sized_input());
        }

        draft.error = Some(error_text.to_string());
        // Exactly one more frame: no extra warm-up after the error appears.
        let output = render(&ctx, &mut draft, default_sized_input());

        let ok_rect =
            painted_rect(&output.shapes, "OK").expect("OK must be painted the first frame");
        let cancel_rect =
            painted_rect(&output.shapes, "Cancel").expect("Cancel must be painted the first frame");
        let error_rect = painted_rect(&output.shapes, error_text)
            .expect("the error line must be painted the first frame it appears");
        assert!(
            error_rect.bottom() <= ok_rect.top(),
            "the error line should sit directly above OK on the very first \
             frame it appears: error {error_rect:?}, OK {ok_rect:?}"
        );

        // The reference: a separate window that settled several frames with
        // the error present from the very start - what the frame above
        // should already match, not a stale error-less geometry.
        let ref_ctx = egui::Context::default();
        let mut ref_draft = SettingsDraft {
            error: Some(error_text.to_string()),
            ..draft_with_tab(SettingsTab::General)
        };
        for _ in 0..2 {
            let _ = render(&ref_ctx, &mut ref_draft, default_sized_input());
        }
        let ref_output = render(&ref_ctx, &mut ref_draft, default_sized_input());
        let ref_ok_rect =
            painted_rect(&ref_output.shapes, "OK").expect("OK should be painted in the reference");
        let ref_cancel_rect = painted_rect(&ref_output.shapes, "Cancel")
            .expect("Cancel should be painted in the reference");

        assert!(
            (ok_rect.min - ref_ok_rect.min).length() < 0.5
                && (ok_rect.max - ref_ok_rect.max).length() < 0.5,
            "OK's rect on the very first frame the error appears ({ok_rect:?}) \
             must already match its fully-settled-with-error position \
             ({ref_ok_rect:?}), not a stale error-less one"
        );
        assert!(
            (cancel_rect.min - ref_cancel_rect.min).length() < 0.5
                && (cancel_rect.max - ref_cancel_rect.max).length() < 0.5,
            "Cancel's rect on the very first frame the error appears \
             ({cancel_rect:?}) must already match its fully-settled-with-error \
             position ({ref_cancel_rect:?}), not a stale error-less one"
        );
    }

    /// The symmetric case: two settled frames *with* an error, then exactly
    /// one more frame with `draft.error` cleared back to `None` - OK/Cancel
    /// must already be back at the shorter, error-less bar's position, not
    /// left one frame too low (the stale height working the other way).
    #[test]
    fn ok_and_cancel_stay_correct_on_the_very_first_frame_the_error_clears() {
        let error_text = "Settings could not be saved: example";
        let ctx = egui::Context::default();
        let mut draft = SettingsDraft {
            error: Some(error_text.to_string()),
            ..draft_with_tab(SettingsTab::General)
        };

        for _ in 0..2 {
            let _ = render(&ctx, &mut draft, default_sized_input());
        }

        draft.error = None;
        // Exactly one more frame: no extra warm-up after the error clears.
        let output = render(&ctx, &mut draft, default_sized_input());

        assert!(
            !painted(&output.shapes, error_text),
            "the error line must already be gone the first frame it clears"
        );
        let ok_rect =
            painted_rect(&output.shapes, "OK").expect("OK must be painted the first frame");
        let cancel_rect =
            painted_rect(&output.shapes, "Cancel").expect("Cancel must be painted the first frame");

        let ref_ctx = egui::Context::default();
        let mut ref_draft = draft_with_tab(SettingsTab::General);
        for _ in 0..2 {
            let _ = render(&ref_ctx, &mut ref_draft, default_sized_input());
        }
        let ref_output = render(&ref_ctx, &mut ref_draft, default_sized_input());
        let ref_ok_rect =
            painted_rect(&ref_output.shapes, "OK").expect("OK should be painted in the reference");
        let ref_cancel_rect = painted_rect(&ref_output.shapes, "Cancel")
            .expect("Cancel should be painted in the reference");

        assert!(
            (ok_rect.min - ref_ok_rect.min).length() < 0.5
                && (ok_rect.max - ref_ok_rect.max).length() < 0.5,
            "OK's rect on the very first frame the error clears ({ok_rect:?}) \
             must already match its fully-settled-error-less position \
             ({ref_ok_rect:?}), not a stale, too-low one"
        );
        assert!(
            (cancel_rect.min - ref_cancel_rect.min).length() < 0.5
                && (cancel_rect.max - ref_cancel_rect.max).length() < 0.5,
            "Cancel's rect on the very first frame the error clears \
             ({cancel_rect:?}) must already match its fully-settled-error-less \
             position ({ref_cancel_rect:?}), not a stale, too-low one"
        );
    }

    /// T47/F14.1 (Q56, confirmed with the user): `show_tab_row` sets
    /// `selection.stroke.color` to `palette.on_accent` on its own row's
    /// child `Ui` (5.5 "Text on an `accent` fill", "Mechanism"), fixing the
    /// selected Settings tab label's contrast the same way
    /// `panel_view::drive_buttons_row` fixes the drive buttons' (F18) -
    /// once the theme's real visuals are actually applied, the way
    /// `ui/mod.rs::CommanderApp::frame` always does every pass via
    /// `ThemeSync`/`apply_theme`. This is not exercised by `render` above,
    /// which runs on a bare `egui::Context::default()` with no theme
    /// applied.
    #[test]
    fn selected_tab_label_is_painted_in_on_accent_once_the_theme_is_applied() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);

            let mut draft = draft_with_tab(SettingsTab::General);
            let mut output = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });

            // Same `override_text_color`/`fallback_color` precedence as
            // `ui::panel_view::tests::
            // buttons_mode_paints_the_selected_buttons_label_in_on_accent` -
            // `selectable_label`'s text is laid out with placeholder-colour
            // sections and only coloured at paint time.
            let colors: Vec<(String, egui::Color32)> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text_shape) => Some((
                        text_shape.galley.job.text.clone(),
                        text_shape
                            .override_text_color
                            .unwrap_or(text_shape.fallback_color),
                    )),
                    _ => None,
                })
                .collect();
            output.textures_delta.clear();

            let rgb_color32 = |rgb: crate::theme::Rgb| egui::Color32::from_rgb(rgb.r, rgb.g, rgb.b);

            let general_color = colors.iter().find(|(t, _)| t == "General").map(|(_, c)| *c);
            assert_eq!(
                general_color,
                Some(rgb_color32(theme.on_accent())),
                "the selected 'General' tab label should use on_accent for \
                 {theme:?}, got {colors:?}"
            );

            let panels_color = colors.iter().find(|(t, _)| t == "Panels").map(|(_, c)| *c);
            assert_eq!(
                panels_color,
                Some(rgb_color32(theme.text)),
                "the unselected 'Panels' tab label should stay text for \
                 {theme:?}, got {colors:?}"
            );

            let theme_tab_color = colors.iter().find(|(t, _)| t == "Theme").map(|(_, c)| *c);
            assert_eq!(
                theme_tab_color,
                Some(rgb_color32(theme.text)),
                "the unselected 'Theme' tab label should stay text for \
                 {theme:?}, got {colors:?}"
            );
        }
    }

    /// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting) that
    /// fully contains `inner`, together with its fill and corner radius -
    /// mirrors `ui/panel_view.rs`'s own `tightest_containing_rect` test
    /// helper (used there to find a drive button's own painted frame from
    /// its label's rect); used below for the Settings tab row's selected
    /// tab the same way.
    fn tightest_containing_rect(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<(egui::Rect, egui::Color32, egui::CornerRadius)> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            best: &mut Option<(egui::Rect, egui::Color32, egui::CornerRadius)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.contains_rect(inner) {
                        let better = match best {
                            Some((b, ..)) => candidate.area() < b.area(),
                            None => true,
                        };
                        if better {
                            *best = Some((candidate, rect_shape.fill, rect_shape.corner_radius));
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

    /// F19.5/T50: with the `Theme` tab selected, its own row's `accent`
    /// fill (T47/F14.1's own highlight, unaffected by this task) has the
    /// control radius - and the T47 label-colour test above still passes
    /// (both exercised through the same `apply_theme`d, real-rendering
    /// path).
    #[test]
    fn selected_theme_tab_accent_fill_has_the_control_radius() {
        use crate::ui::palette::{apply_theme, CONTROL_RADIUS};

        for theme in [&LIGHT, &DARK, &crate::theme::WARM_PAPER] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);

            let mut draft = draft_with_tab(SettingsTab::Theme);
            let mut output = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            output.textures_delta.clear();

            let theme_text_rect = painted_rect(&output.shapes, "Theme")
                .expect("the Theme tab's own label should be painted");
            let (_, fill, radius) = tightest_containing_rect(&output.shapes, theme_text_rect)
                .expect("the Theme tab's own row frame should be painted");

            assert_eq!(
                fill, palette.accent,
                "sanity: the selected Theme tab's row should be filled with \
                 accent for {theme:?}, got {fill:?}"
            );
            assert_eq!(
                radius,
                egui::CornerRadius::same(CONTROL_RADIUS),
                "the selected Theme tab's accent fill should have the \
                 control radius for {theme:?}"
            );
        }
    }

    /// Tester-added companion to
    /// `selected_tab_label_is_painted_in_on_accent_once_the_theme_is_applied`:
    /// that test only exercises the two built-ins, whose `on_accent` happens
    /// to be plain white/near-black - which could pass even if the row's
    /// code painted a hardcoded colour instead of genuinely reading
    /// `palette.on_accent`. A custom theme (Light's values with
    /// `accent = #FFFF00`) picks `text` (`#2B2824`), not `list_background`
    /// (`#FFFFFF`) - a value distinct from both built-ins' `on_accent` - so
    /// this rules out that failure mode.
    #[test]
    fn selected_tab_label_is_painted_in_on_accent_for_a_custom_theme() {
        let theme = ThemeColors {
            accent: crate::theme::Rgb::new(0xFF, 0xFF, 0x00),
            ..LIGHT
        };
        assert_eq!(
            theme.on_accent(),
            theme.text,
            "sanity: this custom theme's on_accent should be text, not list_background"
        );
        let palette = Palette::from(&theme);
        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &theme);

        let mut draft = draft_with_tab(SettingsTab::General);
        let mut output = ctx.run_ui(default_sized_input(), |ui| {
            let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
        });

        let colors: Vec<(String, egui::Color32)> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) => Some((
                    text_shape.galley.job.text.clone(),
                    text_shape
                        .override_text_color
                        .unwrap_or(text_shape.fallback_color),
                )),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();

        let rgb_color32 = |rgb: crate::theme::Rgb| egui::Color32::from_rgb(rgb.r, rgb.g, rgb.b);

        let general_color = colors.iter().find(|(t, _)| t == "General").map(|(_, c)| *c);
        assert_eq!(
            general_color,
            Some(rgb_color32(theme.on_accent())),
            "the selected 'General' tab label should use this custom theme's \
             on_accent, got {colors:?}"
        );

        let panels_color = colors.iter().find(|(t, _)| t == "Panels").map(|(_, c)| *c);
        assert_eq!(
            panels_color,
            Some(rgb_color32(theme.text)),
            "the unselected 'Panels' tab label should stay text, got {colors:?}"
        );
    }

    /// T47/F14.1's "Not global" rule (5.5): `show_tab_row`'s `on_accent`
    /// override is scoped to that row's own child `Ui` (`ui.horizontal`'s
    /// closure), so it must not leak out - after `show_content` returns,
    /// both the calling `Ui`'s own `visuals().selection.stroke.color` and
    /// `ctx.style().visuals.selection.stroke.color` must still be the base,
    /// unmodified `visuals_for(theme).selection.stroke.color`, not
    /// `on_accent`. The same regression guard as `ui::panel_view::tests::
    /// buttons_mode_does_not_leak_the_on_accent_override_out_of_its_row`.
    #[test]
    fn show_content_does_not_leak_the_on_accent_override_out_of_the_tab_row() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = crate::ui::palette::visuals_for(theme)
                .selection
                .stroke
                .color;

            let mut draft = draft_with_tab(SettingsTab::General);
            let mut calling_ui_color = None;
            let mut output = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
                calling_ui_color = Some(ui.visuals().selection.stroke.color);
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_color,
                Some(expected),
                "the calling Ui's selection.stroke.color should not be \
                 changed by show_tab_row's scoped override, for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.selection.stroke.color,
                    expected,
                    "ctx.style_of({ui_theme:?})'s selection.stroke.color should \
                     not be changed by show_tab_row's scoped override, \
                     for {theme:?}"
                );
            }
        }
    }

    /// T113 (F14/F32, UX review finding 22): without this fix, egui paints
    /// a focused widget using `visuals.widgets.active`, whose `bg_stroke`
    /// `visuals_for` sets to `accent` (5.2 "Colours (F9)") - the same
    /// colour `show_tab_row`'s own `selection.bg_fill` override paints the
    /// selected tab's fill in, so the focus ring egui draws on a focused,
    /// *selected* tab is invisible. `show_tab_row` now paints an extra ring
    /// in `accent`, just outside the pill, whenever `response.has_focus()
    /// && selected` - see `show_tab_row`'s own doc comment for why `accent`
    /// (not `on_accent`, T113's first, review-rejected attempt) is the
    /// right colour for this geometry. Checked with a real `egui::Key::Tab`
    /// press: on a totally fresh `egui::Context` nothing is focused yet, so
    /// `General` (the window's first focusable control - `show_tab_row` is
    /// the first thing `show_content` builds) is exactly the widget egui's
    /// own "nothing focused, Tab pressed - give focus to the first widget
    /// that wants it" rule focuses - see `memory::Focus::
    /// interested_in_focus` - with no need to depend on any particular
    /// `egui::Id`.
    #[test]
    fn selected_general_tab_gets_a_visible_ring_once_it_has_keyboard_focus() {
        fn has_ring(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> bool {
            shapes.iter().any(|clipped| {
                matches!(
                    &clipped.shape,
                    egui::Shape::Rect(rect)
                        if rect.fill == egui::Color32::TRANSPARENT
                            && rect.stroke.color == color
                )
            })
        }

        // Each theme's own `Palette` (not the shared `render` helper above,
        // which hard-codes `Palette::from(&LIGHT)` regardless of the theme
        // `apply_theme` applies - the same reason `selected_tab_label_is_
        // painted_in_on_accent_once_the_theme_is_applied` above builds its
        // own `ctx.run_ui` call instead of using it).
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let mut draft = draft_with_tab(SettingsTab::General);

            // Settle first, with nothing focused: no extra ring yet.
            let mut before = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            before.textures_delta.clear();
            assert!(
                !has_ring(&before.shapes, palette.accent),
                "{theme:?}: no extra accent ring should be painted before \
                 General has keyboard focus"
            );
            assert_eq!(
                ctx.memory(|m| m.focused()),
                None,
                "{theme:?}: sanity - nothing should be focused yet"
            );

            // A single Tab key press: nothing was focused, so egui gives
            // focus to the first widget that wants it - General's own tab
            // label.
            let mut tab_input = default_sized_input();
            tab_input.events.push(egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let mut after = ctx.run_ui(tab_input, |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            after.textures_delta.clear();

            assert!(
                has_ring(&after.shapes, palette.accent),
                "{theme:?}: expected an accent-coloured extra ring around \
                 the now-focused, selected General tab, got {:?}",
                after.shapes
            );
        }
    }

    /// T113 (second, review-fixed attempt; replaces a first version that
    /// checked the `(on_accent, accent)` pair - a pair that never actually
    /// touches on screen given this ring's geometry, so it couldn't catch
    /// the bug it was meant to guard). `show_tab_row` paints its extra ring
    /// 2px *outside* the selected tab's own pill (`response.rect.
    /// expand(2.0)`, `StrokeKind::Outside`) - `egui::Frame`'s own zero outer
    /// margin/expansion means the pill's `accent` fill ends exactly at
    /// `response.rect`, so that ring lands on the window's own background,
    /// not on `accent`. This test exercises the real painted geometry (not
    /// just the abstract colour-math claim) to confirm that premise, then
    /// checks the ring's actual colour (`accent`) against the two roles it
    /// can actually land on: `background` (the native window's
    /// `CentralPanel`) and `dialog_background` (the `EmbeddedWindow`
    /// fallback's own `egui::Window` - `show_window`'s own doc comment).
    #[test]
    fn focus_ring_colour_reads_clearly_against_the_window_background_it_sits_on() {
        // The last `Shape::Rect` with a transparent fill and the given
        // stroke colour - only one such shape is ever painted per frame in
        // this test, so "last" and "only" coincide; this doesn't compare
        // areas the way `tightest_containing_rect` does for the pill.
        fn ring_shape(
            shapes: &[egui::epaint::ClippedShape],
            color: egui::Color32,
        ) -> Option<(egui::Rect, egui::StrokeKind)> {
            fn walk(
                shape: &egui::Shape,
                color: egui::Color32,
                best: &mut Option<(egui::Rect, egui::StrokeKind)>,
            ) {
                match shape {
                    egui::Shape::Rect(rect_shape) => {
                        if rect_shape.fill == egui::Color32::TRANSPARENT
                            && rect_shape.stroke.color == color
                        {
                            *best = Some((rect_shape.rect, rect_shape.stroke_kind));
                        }
                    }
                    egui::Shape::Vec(shapes) => {
                        for s in shapes {
                            walk(s, color, best);
                        }
                    }
                    _ => {}
                }
            }
            let mut best = None;
            for clipped in shapes {
                walk(&clipped.shape, color, &mut best);
            }
            best
        }

        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let mut draft = draft_with_tab(SettingsTab::General);

            let mut before = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            before.textures_delta.clear();
            let mut tab_input = default_sized_input();
            tab_input.events.push(egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let mut after = ctx.run_ui(tab_input, |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            after.textures_delta.clear();

            let general_rect = painted_rect(&after.shapes, "General")
                .unwrap_or_else(|| panic!("{theme:?}: General's own label should be painted"));
            let (pill_rect, pill_fill, _) = tightest_containing_rect(&after.shapes, general_rect)
                .unwrap_or_else(|| {
                    panic!("{theme:?}: the selected General pill should be painted")
                });
            assert_eq!(
                pill_fill, palette.accent,
                "sanity: {theme:?}'s selected General pill should still be \
                 filled with accent"
            );

            let (ring_rect, stroke_kind) = ring_shape(&after.shapes, palette.accent)
                .unwrap_or_else(|| {
                    panic!(
                        "{theme:?}: expected an accent-coloured focus ring \
                         around the now-focused, selected General tab, got \
                         {:?}",
                        after.shapes
                    )
                });

            // The ring's own rect must be strictly outside the pill's fill
            // on every side (not merely a superset touching it), and drawn
            // with `StrokeKind::Outside` - i.e. genuinely painted past where
            // the `accent` fill ends, on the window background, not on top
            // of the fill.
            assert_eq!(
                stroke_kind,
                egui::StrokeKind::Outside,
                "{theme:?}: the ring should be painted outside the pill's \
                 own rect"
            );
            assert!(
                ring_rect.min.x < pill_rect.min.x
                    && ring_rect.min.y < pill_rect.min.y
                    && ring_rect.max.x > pill_rect.max.x
                    && ring_rect.max.y > pill_rect.max.y,
                "{theme:?}: the ring's rect {ring_rect:?} should strictly \
                 contain the pill's own fill rect {pill_rect:?} (i.e. sit \
                 outside it, on the window background), not overlap or sit \
                 inside it"
            );

            // The two roles this ring can actually land on in the real app
            // (`show_window`'s own doc comment): the native window's
            // `CentralPanel` (`background`) and the `EmbeddedWindow`
            // fallback's own `egui::Window` (`dialog_background`).
            for (role_name, role) in [
                ("background", theme.background),
                ("dialog_background", theme.dialog_background),
            ] {
                let ratio = crate::theme::contrast_ratio(theme.accent, role);
                assert!(
                    ratio >= 3.0,
                    "{theme:?}: the accent focus ring should read at least \
                     3:1 (the WCAG non-text UI guideline) against \
                     {role_name}, the colour it is actually painted on top \
                     of, got {ratio}"
                );
            }
        }
    }

    /// T54 (5.7)'s "Blast radius" rule (the T47/T48 lesson): neither
    /// `set_text_field_selection` (the custom theme's name field) nor
    /// `set_list_selection` (the theme combo's popup list, opened here with
    /// a real synthetic click, the same `click_input` technique
    /// `theme_wiring_tests` uses) may leak out of their own child `Ui`s -
    /// after `show_content` returns, both the calling `Ui`'s own
    /// `visuals().selection`/`text_cursor` and `ctx.style_of(..)`'s (both
    /// slots) must still be the base, unmodified `visuals_for(theme)`
    /// values.
    #[test]
    fn show_content_does_not_leak_the_text_field_or_list_selection_overrides() {
        fn click_input(pos: egui::Pos2) -> egui::RawInput {
            let mut input = default_sized_input();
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

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = crate::ui::palette::visuals_for(theme);

            let mut draft = custom_theme_draft(SettingsTab::Theme);

            let mut warm_up = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            warm_up.textures_delta.clear();
            let mut layout = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            layout.textures_delta.clear();

            // "Mine" is `custom_theme_draft`'s own theme name - both the
            // combo button's own label and the (now editable) name field
            // show it, but only the first (smallest `pos.y`, the combo
            // button above the name field) is needed to open the popup.
            let combo_rect = painted_rect(&layout.shapes, "Mine")
                .expect("the combo button's own label \"Mine\" should be painted");

            let mut calling_ui_selection = None;
            let mut calling_ui_text_cursor = None;
            let mut output = ctx.run_ui(click_input(combo_rect.center()), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
                calling_ui_selection = Some(ui.visuals().selection);
                calling_ui_text_cursor = Some(ui.visuals().text_cursor.clone());
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_selection,
                Some(expected.selection),
                "the calling Ui's selection should not be changed by \
                 show_content's scoped overrides, for {theme:?}"
            );
            assert_eq!(
                calling_ui_text_cursor,
                Some(expected.text_cursor.clone()),
                "the calling Ui's text_cursor should not be changed by \
                 show_content's scoped overrides, for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.selection,
                    expected.selection,
                    "ctx.style_of({ui_theme:?})'s selection should not be \
                     changed by show_content's scoped overrides, for {theme:?}"
                );
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.text_cursor,
                    expected.text_cursor,
                    "ctx.style_of({ui_theme:?})'s text_cursor should not be \
                     changed by show_content's scoped overrides, for {theme:?}"
                );
            }
        }
    }

    /// T65 (F14.1, F19.7, Q76): `Programs` is the fourth label, appended after
    /// `Theme`. The first three labels keep their rects whichever tab is
    /// selected (only the highlight changes), and `Programs` sits to the right
    /// of `Theme` on the same row.
    #[test]
    fn tab_row_shows_programs_after_theme_and_keeps_the_first_three_rects() {
        let rects_on = |tab: SettingsTab| {
            let ctx = egui::Context::default();
            let mut draft = draft_with_tab(tab);
            let _ = render(&ctx, &mut draft, default_sized_input());
            let output = render(&ctx, &mut draft, default_sized_input());
            ["General", "Panels", "Theme", "Programs"]
                .map(|label| painted_rect(&output.shapes, label).expect("tab label painted"))
        };
        let on_general = rects_on(SettingsTab::General);
        let on_programs = rects_on(SettingsTab::Programs);

        for i in 0..3 {
            assert!(
                (on_general[i].min - on_programs[i].min).length() < 0.5
                    && (on_general[i].max - on_programs[i].max).length() < 0.5,
                "the tab label #{i} should keep its rect whichever tab is selected: \
                 {:?} vs {:?}",
                on_general[i],
                on_programs[i]
            );
        }
        let theme = on_programs[2];
        let programs = on_programs[3];
        assert!(
            programs.min.x > theme.max.x,
            "Programs should be appended after Theme: Theme {theme:?}, Programs {programs:?}"
        );
        assert!(
            (programs.center().y - theme.center().y).abs() < 0.5,
            "Programs should sit on the same tab row as Theme"
        );
    }

    /// T65 (F21.7, F22.7): with empty program settings the `Programs` tab
    /// shows its three groups in order, each `Program:` field's grey hint
    /// (`hint_text`, painted while the field is empty), the `Arguments:`
    /// default `/K {command}` and the `{command}` line, whose second
    /// sentence (T103, Finding 17) points at the hidden command line
    /// (F29.1) and whose third sentence (T105, Finding 19) points at
    /// Ctrl+Up/Ctrl+Down (F29.2, F30.3).
    #[test]
    fn programs_tab_shows_its_groups_and_hints_when_empty() {
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);
        let _ = render(&ctx, &mut draft, default_sized_input());
        let output = render(&ctx, &mut draft, default_sized_input());

        let terminal = painted_rect(&output.shapes, "Terminal").expect("Terminal group");
        let viewer = painted_rect(&output.shapes, "Viewer (F3)").expect("Viewer (F3) group");
        let editor = painted_rect(&output.shapes, "Editor (F4)").expect("Editor (F4) group");
        assert!(
            terminal.min.y < viewer.min.y && viewer.min.y < editor.min.y,
            "the groups should be in the order Terminal, Viewer (F3), Editor (F4)"
        );
        assert!(painted(&output.shapes, "Arguments:"));
        assert!(painted(
            &output.shapes,
            "{command} is replaced by the text typed in the command line. When no quick search \
             or dialog is open, start typing in a file panel to open the hidden command line. \
             Ctrl+Up or Ctrl+Down opens it too, showing its command history."
        ));
        assert!(
            painted(&output.shapes, "/K {command}"),
            "the Arguments field should show the default /K {{command}}"
        );
        assert!(
            painted(
                &output.shapes,
                "System default (cmd.exe in the Windows default terminal)"
            ),
            "the terminal Program: field should show its grey hint while empty"
        );
        // F36.12 (T131): the Viewer field's hint is now `Built-in viewer`,
        // not the file-type hint it shared with Editor before - only the
        // Editor field still shows that one.
        assert!(
            painted(&output.shapes, "Built-in viewer"),
            "the Viewer Program: field should show the F36.12 built-in-viewer hint"
        );
        let editor_hints = output
            .shapes
            .iter()
            .filter(|clipped| {
                matches!(&clipped.shape, egui::Shape::Text(t)
                    if t.galley.job.text == "Default application for the file type")
            })
            .count();
        assert_eq!(
            editor_hints, 1,
            "only the Editor Program: field should show the file-type hint now"
        );
    }

    /// T65 (F21.7): `Arguments:` is disabled while the terminal `Program:` is
    /// empty and enabled once a program is set. Read through the field's own
    /// `Response`, looked up by the id `show_programs_section` gives it.
    #[test]
    fn arguments_is_disabled_while_terminal_program_is_empty_and_enabled_when_set() {
        let args_id = egui::Id::new("settings_programs_terminal_arguments");
        let ctx = egui::Context::default();
        let mut draft = draft_with_tab(SettingsTab::Programs);

        let _ = render(&ctx, &mut draft, default_sized_input());
        let _ = render(&ctx, &mut draft, default_sized_input());
        let empty = ctx
            .read_response(args_id)
            .expect("the Arguments field should be laid out");
        assert!(
            !empty.enabled(),
            "Arguments should be disabled while Program is empty"
        );

        draft.settings.programs.terminal = "pwsh.exe".to_string();
        let _ = render(&ctx, &mut draft, default_sized_input());
        let _ = render(&ctx, &mut draft, default_sized_input());
        let set = ctx
            .read_response(args_id)
            .expect("the Arguments field should be laid out");
        assert!(
            set.enabled(),
            "Arguments should be enabled once Program is set to pwsh.exe"
        );
    }

    /// T65 (5.7, T54): the enabled `Program:` fields are wrapped in
    /// `set_text_field_selection`, so a focused one draws its border in
    /// `palette.cursor_text`, not in the base `selection.stroke` colour.
    #[test]
    fn focused_program_field_border_uses_cursor_text() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let field_id = egui::Id::new("settings_programs_viewer");
            ctx.memory_mut(|m| m.request_focus(field_id));

            let mut draft = draft_with_tab(SettingsTab::Programs);
            let mut warm_up = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            warm_up.textures_delta.clear();
            let mut output = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            output.textures_delta.clear();

            let field_rect = ctx
                .read_response(field_id)
                .expect("the viewer Program: field should be laid out")
                .rect;
            let border = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) => Some((r.rect, r.stroke)),
                    _ => None,
                })
                .find(|(rect, stroke)| {
                    stroke.width > 0.0 && rect.expand(1.0).contains_rect(field_rect)
                })
                .unwrap_or_else(|| panic!("expected a stroked border around {field_rect:?}"));

            assert_eq!(
                border.1.color, palette.cursor_text,
                "the focused Program: field's border should be cursor_text for {theme:?}"
            );
            assert_ne!(
                border.1.color,
                crate::ui::palette::visuals_for(theme)
                    .selection
                    .stroke
                    .color,
                "the focused Program: field must not keep the base selection.stroke colour \
                 for {theme:?}"
            );
        }
    }

    /// T65 (5.7 "Blast radius"): the `Programs` tab's text-field override does
    /// not leak out of its own scopes - the calling `Ui` and both `ctx`
    /// style slots keep the base visuals.
    #[test]
    fn programs_tab_does_not_leak_the_text_field_selection_override() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = crate::ui::palette::visuals_for(theme);

            let mut draft = draft_with_tab(SettingsTab::Programs);
            let mut calling_ui_selection = None;
            let mut output = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
                calling_ui_selection = Some(ui.visuals().selection);
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_selection,
                Some(expected.selection),
                "the calling Ui's selection should not be changed by the Programs tab, \
                 for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.selection,
                    expected.selection,
                    "ctx.style_of({ui_theme:?})'s selection should not be changed by the \
                     Programs tab, for {theme:?}"
                );
            }
        }
    }

    /// T65 (T47, F14.1): the selected `Programs` label is painted in
    /// `on_accent`, the same as the other selected tab labels.
    #[test]
    fn selected_programs_label_is_painted_in_on_accent() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);

            let mut draft = draft_with_tab(SettingsTab::Programs);
            let mut output = ctx.run_ui(default_sized_input(), |ui| {
                let _ = show_content(ui, &mut draft, OsTheme::Unknown, None, &palette);
            });
            output.textures_delta.clear();

            let programs_color = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "Programs" => {
                        Some(t.override_text_color.unwrap_or(t.fallback_color))
                    }
                    _ => None,
                });
            assert_eq!(
                programs_color,
                Some(egui::Color32::from_rgb(
                    theme.on_accent().r,
                    theme.on_accent().g,
                    theme.on_accent().b,
                )),
                "the selected Programs tab label should be painted in on_accent for {theme:?}"
            );
        }
    }
}
