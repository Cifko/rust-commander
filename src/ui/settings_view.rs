//! Renders the Settings window's content (F6.2, F10): in order, a
//! `Quick search` section (F8.12's radio buttons, T23), the F9.3-F9.7
//! `Theme` section (T30), an error line (hidden when empty) and OK/Cancel.
//! The `Settings file` section (F6.12) is added by T31. Everything above the
//! error line/buttons sits inside an `egui::ScrollArea` so OK/Cancel stay
//! reachable even once the theme editor makes the window taller than fits
//! (F6.2: "When the dialog is taller than the window, its content scrolls
//! and the OK/Cancel buttons stay visible").
//!
//! Like `ui/dialogs.rs`'s other `show_*` functions, this mutates the live
//! `SettingsDraft` in place (F6.3: "edits a draft copy") - the radio buttons
//! bind straight to `draft.settings.quick_search.mode`, live, as egui's own
//! `radio_value` already does, and the Theme section's combo/name field/
//! colour buttons bind straight to `draft.settings.theme`/`draft.selected`
//! the same way (F9.3's live preview: `AppState::current_theme` reads
//! `draft.selected` back every frame while the window is open, so a change
//! here is visible on the very same frame it's made, with no separate
//! "apply" step) - and reports OK/Cancel back as a `DialogOutcome` rather
//! than applying anything itself. `AppState::confirm_settings`'s OK sequence
//! (`src/app.rs`, T22/T28/T34) is still the only place that copies the draft
//! into `AppState::settings` and saves it; this module never touches
//! `AppState` at all.
//!
//! T34 (F10): the Settings window moved out of `Dialog` into
//! `AppState::settings_window`, and is no longer modal. Until T35 gives it a
//! real separate OS window, [`show`] draws it as a non-modal `egui::Window`
//! floating inside the main window (F10.9) rather than `ui/dialogs.rs`'s
//! `egui::Modal` - see [`show`]'s own doc comment. F6.4's popup exception
//! (Enter/Esc going to egui instead of OK/Cancel while a colour-picker/theme-
//! combo popup is open) no longer applies here: with no modal blocking the
//! rest of the app, `ui/mod.rs::handle_keyboard`'s dialog-open branch never
//! runs while this window is open in the first place (T35 gives the window
//! its own Enter/Esc handling instead, from its own input).

use std::path::PathBuf;

use eframe::egui;

use crate::app::SettingsDraft;
use crate::settings::{self, MatchMode, SettingsLocation};
use crate::theme::{OsTheme, Rgb, ThemeColors, ThemeSel, BUILTIN_THEMES, SYSTEM_THEME_NAME};
use crate::ui::dialogs::DialogOutcome;
use crate::ui::palette::Palette;

/// Renders `draft` (`AppState::settings_window`) as a non-modal `egui::Window`
/// floating inside the main window (F10.2/F10.9 - see this module's doc
/// comment), returning what the user did with it this frame (if anything) -
/// mirrors `ui/dialogs.rs`'s other `show_*` functions' shape (`ctx`, the live
/// draft state, then `just_opened`, `palette`, and - from T31 -
/// `settings_location`). `just_opened` is still unused: unlike
/// `Dialog::MkDir`/`Dialog::Transfer`'s field (F2.1/F3.1), F6.12 names no
/// focus/select-all rule for the `Folder:` field, so it behaves like any
/// other plain `egui::TextEdit` (the same as the Theme section's `Name:`
/// field, T30) instead of the `text_input_modal`/focus-snapshot machinery
/// those two dialogs use. `settings_location` mirrors
/// `AppState::settings_location` (F6.9's disabled state, and F6.12's live
/// `File:` line, both need `loc.app_dir`); `ui/mod.rs` passes
/// `state.settings_location.as_ref()`.
///
/// Unlike `ui/dialogs.rs`'s modals, the window itself supplies the `Settings`
/// title (its own title bar), so the content here starts directly with the
/// `Quick search` section rather than repeating a heading.
pub fn show(
    ctx: &egui::Context,
    draft: &mut SettingsDraft,
    _just_opened: bool,
    os_theme: OsTheme,
    settings_location: Option<&SettingsLocation>,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let mut outcome = None;
    egui::Window::new("Settings")
        .id(egui::Id::new("settings_window"))
        .collapsible(false)
        .resizable(true)
        .default_size([420.0, 480.0])
        .show(ctx, |ui| {
            ui.set_min_width(360.0);

            egui::ScrollArea::vertical()
                .max_height(400.0)
                .show(ui, |ui| {
                    // F8.12: the quick-search match mode, chosen with three radio
                    // buttons bound directly to the draft (live, no separate
                    // "apply" step needed - that's what a draft already is, F6.3).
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

                    ui.add_space(8.0);
                    show_theme_section(ui, draft, os_theme, palette);

                    ui.add_space(8.0);
                    show_settings_file_section(ui, draft, settings_location, palette);
                });

            // F6.2: "an error line (hidden when empty)". Drawn outside the
            // scroll area (like the OK/Cancel buttons below) so a long error
            // message is never scrolled out of view along with the sections
            // above it.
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
        });
    outcome
}

/// F9.3-F9.7: the `Theme` section - a combo box (`System`, `Light`, `Dark`,
/// then the custom themes in creation order, F9.3), `New`/`Delete` buttons,
/// a name field and the 14 role rows.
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

/// F6.12's `Settings file` section: a `Folder:` text field bound live to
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
/// app folder for `Folder:`/`File:` to be relative to.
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
/// review can miss a whole missing parameter; only actually running `show`
/// through a headless `egui::Context` and inspecting the painted output
/// proves the fix, both that the wiring exists at all and that it tracks
/// the given `Palette` rather than some other fixed colour. Checked against
/// two different palettes (`LIGHT`/`DARK`, whose `error_text` values
/// genuinely differ) so a colour hard-coded to one of them by coincidence
/// still fails the other.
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
            };
            // A brand-new `egui::Modal` id's very first frame is egui's own
            // disabled "sizing pass" (see `ui/dialogs.rs::text_input_modal`'s
            // doc comment) - nothing meaningful is painted to inspect a
            // colour from until the second, now-visible pass.
            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(&ctx, &mut draft, true, OsTheme::Unknown, None, &palette);
            });
            warm_up.textures_delta.clear();

            let mut output = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(&ctx, &mut draft, true, OsTheme::Unknown, None, &palette);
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
        };
        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut draft, true, OsTheme::Unknown, None, &palette);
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
            };
            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(&ctx, &mut draft, true, os, None, &palette);
            });
            warm_up.textures_delta.clear();

            let mut output = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(&ctx, &mut draft, true, os, None, &palette);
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
        };
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(
                &ctx,
                &mut builtin_draft,
                true,
                OsTheme::Unknown,
                None,
                &palette,
            );
        });
        warm_up.textures_delta.clear();
        let mut builtin_output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(
                &ctx,
                &mut builtin_draft,
                true,
                OsTheme::Unknown,
                None,
                &palette,
            );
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
        };
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(
                &ctx,
                &mut custom_draft,
                true,
                OsTheme::Unknown,
                None,
                &palette,
            );
        });
        warm_up.textures_delta.clear();
        let mut custom_output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(
                &ctx,
                &mut custom_draft,
                true,
                OsTheme::Unknown,
                None,
                &palette,
            );
        });
        custom_output.textures_delta.clear();
        assert!(
            painted_text_color(&custom_output.shapes, hint).is_none(),
            "the read-only hint should not be shown while a custom theme is selected"
        );
    }

    // A headless render-based test of `show_settings_file_section` (F6.9's
    // disabled message, F6.12's live `File:` line) was attempted here but
    // dropped: that section sits below `show`'s `ScrollArea::vertical()
    // .max_height(400.0)` once the always-present 14-row Theme table is
    // above it, and egui's widgets skip painting text outside the current
    // clip rect - so nothing from that section ever appears in
    // `ctx.run_ui`'s output shapes in a headless test, regardless of
    // `draft`/`settings_location`. Scrolling it into view from a test would
    // need either an unpredictable auto-generated `ScrollArea` id (egui
    // 0.36's `Modal`/`Frame::show` nest content in an auto-id'd child `Ui`,
    // not a fixed one derivable from `Id::new("settings_dialog")`) or a
    // production-code seam (e.g. a `vertical_scroll_offset` call, or
    // extracting the folder/file text computation into a pure, egui-free
    // function) - both out of a tester's "tests only" remit. See this task's
    // report for the resulting coverage gap and suggested follow-up.
}
