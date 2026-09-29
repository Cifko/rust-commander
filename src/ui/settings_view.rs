//! Renders the Settings window (F6.2, F10): in order, a row of three tabs
//! (`General`, `Panels`, `Theme`, F14.1), the selected tab's content, an
//! error line (hidden when empty) and OK/Cancel. Only the selected tab's
//! content sits inside the `egui::ScrollArea`, so OK/Cancel stay reachable
//! even once the theme editor makes the window taller than fits (F6.2:
//! "When the dialog is taller than the window, its content scrolls and the
//! OK/Cancel buttons stay visible"); the tab row, the error line and
//! OK/Cancel are drawn outside it and so are identical on every tab (F14.1).
//!
//! T36 (F14) split what was one, always-visible column of sections into
//! three tabs: `General` gets the `On close` group (F17.6, T37) above the
//! `Settings file` section (F6.12, T31); `Panels` gets the `Drive selector`
//! group (F18.1, T37) above the `Quick search` radio buttons (F8.12, T23);
//! `Theme` gets the F9.3-F9.7 theme editor (T28-T30). `draft.tab`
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
use crate::ui::dialogs::DialogOutcome;
use crate::ui::palette::{Palette, ThemeSync};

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

        // F6.4: while a popup that belongs to this window (a colour picker
        // or the theme combo list) is open, Enter/Esc are left for egui -
        // reflecting popups left open from the last frame this window was
        // drawn, exactly the way `ui/dialogs.rs`'s pre-T34 handling of
        // `Dialog::Settings` checked this before any of this frame's own
        // widgets are built.
        let popup_open = egui::Popup::is_any_open(&child_ctx);
        let (enter, esc) = if popup_open {
            (false, false)
        } else {
            child_ctx.input_mut(|input| {
                (
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                )
            })
        };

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
                Some(DialogOutcome::Confirm)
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

/// The Settings window's content (F6.2/F14.1), unchanged in overall shape
/// since before T35 other than losing the outer `egui::Window`/`ctx` that
/// [`show_window`] now supplies (its own OS-provided title bar and
/// viewport, rather than a nested `egui::Window` of this function's own):
/// the F14.1 tab row, the selected tab's content (F14.2), the error line
/// (hidden when empty) and OK/Cancel, returned as a `DialogOutcome` for the
/// caller to apply rather than applied here. `settings_location` mirrors
/// `AppState::settings_location` (F6.9's disabled state, and F6.12's live
/// `File:` line, both need `loc.app_dir`).
fn show_content(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    os_theme: OsTheme,
    settings_location: Option<&SettingsLocation>,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let mut outcome = None;
    ui.set_min_width(360.0);

    show_tab_row(ui, draft);
    ui.add_space(4.0);

    // F14.1: only the selected tab's content scrolls; the tab row above and
    // the error line/OK/Cancel below are outside the `ScrollArea` and so
    // look the same regardless of which tab is selected.
    egui::ScrollArea::vertical()
        .max_height(400.0)
        .show(ui, |ui| match draft.tab {
            SettingsTab::General => {
                show_close_confirmation_section(ui, draft);
                ui.add_space(8.0);
                show_settings_file_section(ui, draft, settings_location, palette)
            }
            SettingsTab::Panels => {
                show_drive_selector_section(ui, draft);
                ui.add_space(8.0);
                show_quick_search_section(ui, draft)
            }
            SettingsTab::Theme => show_theme_section(ui, draft, os_theme, palette),
        });

    // F6.2: "an error line (hidden when empty)". Drawn outside the scroll
    // area (like the OK/Cancel buttons below) so a long error message is
    // never scrolled out of view along with the tab's own content, and is
    // the same on every tab (F14.1) - e.g. it stays visible on `Panels`
    // even though nothing on that tab itself can produce an error.
    if let Some(message) = &draft.error {
        ui.add_space(4.0);
        ui.colored_label(palette.error_text, message);
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("OK").clicked() {
            outcome = Some(DialogOutcome::Confirm);
        }
        if ui.button("Cancel").clicked() {
            outcome = Some(DialogOutcome::Cancel);
        }
    });
    outcome
}

/// F14.1's tab row: `General`, `Panels`, `Theme`, with the selected one
/// highlighted (`selectable_label`'s own selected styling). Clicking a tab
/// only changes `draft.tab` (F14.3: "Clicking a tab only changes what is
/// shown") - it never touches `draft.settings` or anything else, so edits
/// made on any tab are kept while switching tabs, exactly as if `draft.tab`
/// were just another draft field.
fn show_tab_row(ui: &mut egui::Ui, draft: &mut SettingsDraft) {
    ui.horizontal(|ui| {
        for (tab, label) in [
            (SettingsTab::General, "General"),
            (SettingsTab::Panels, "Panels"),
            (SettingsTab::Theme, "Theme"),
        ] {
            if ui.selectable_label(draft.tab == tab, label).clicked() {
                draft.tab = tab;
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
/// combo box (`System`, `Light`, `Dark`, then the custom themes in creation
/// order, F9.3), `New`/`Delete` buttons, a name field and the 14 role rows.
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
/// For `System`, `Light` and `Dark` (i.e. `draft.selected` is anything but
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

        // F9.7: disabled for `System`/`Light`/`Dark` - only a custom theme
        // can be deleted.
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
                ui.text_edit_singleline(&mut draft.settings.theme.custom[idx].name);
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

/// The `General` tab's `On close` group (F17.6, F14.2): a single checkbox,
/// bound live to `draft.settings.general.confirm_exit`, the same way the
/// `Drive selector`/`Quick search` radios bind to their own draft fields
/// (F6.3: no separate "apply" step). T41's close-confirmation dialog is the
/// only thing that reads `AppState::settings.general.confirm_exit`
/// afterwards; this function only ever writes the draft copy.
fn show_close_confirmation_section(ui: &mut egui::Ui, draft: &mut SettingsDraft) {
    ui.strong("On close");
    ui.checkbox(
        &mut draft.settings.general.confirm_exit,
        "Ask for confirmation before closing when no operation is running",
    );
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
                ui.text_edit_singleline(&mut draft.folder_text);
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
    use crate::theme::{CustomTheme, ThemeColors, ThemeSel, DARK, LIGHT};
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
}
