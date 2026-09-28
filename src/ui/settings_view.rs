//! Renders `Dialog::Settings` (F6.2): a modal titled `Settings` with, in
//! order, a `Quick search` section (F8.12's radio buttons, this task), an
//! empty `Theme` section placeholder (T30 fills it in), an error line
//! (hidden when empty) and OK/Cancel. The `Settings file` section (F6.12)
//! is added by T31. Everything above the error line/buttons sits inside an
//! `egui::ScrollArea` so OK/Cancel stay reachable even once T30's theme
//! editor makes the dialog taller than the window (F6.2: "When the dialog
//! is taller than the window, its content scrolls and the OK/Cancel buttons
//! stay visible").
//!
//! Like `ui/dialogs.rs`'s other `show_*` functions, this mutates the live
//! `SettingsDraft` in place (F6.3: "edits a draft copy") - the radio buttons
//! bind straight to `draft.settings.quick_search.mode`, live, as egui's own
//! `radio_value` already does - and reports OK/Cancel back as a
//! `DialogOutcome` rather than applying anything itself.
//! `AppState::confirm_dialog`'s Settings OK sequence (`src/app.rs`, T22) is
//! still the only place that copies the draft into `AppState::settings` and
//! saves it; this module never touches `AppState` at all.
//!
//! F6.4's exception (Enter/Esc going to egui instead of OK/Cancel while a
//! popup inside this dialog is open) is decided in `ui/mod.rs::handle_keyboard`,
//! not here - there's no popup-producing widget in this dialog until T30's
//! theme combo/colour pickers, so nothing here needs to know about it yet.

use eframe::egui;

use crate::app::SettingsDraft;
use crate::settings::MatchMode;
use crate::ui::dialogs::DialogOutcome;
use crate::ui::palette::Palette;

/// Renders `Dialog::Settings`'s `draft` as a modal overlay, returning what
/// the user did with it this frame (if anything) - mirrors `ui/dialogs.rs`'s
/// other `show_*` functions' shape (`ctx`, the live dialog state, then
/// `just_opened`, `palette`). `just_opened` is unused for now: there is no
/// text field to focus/select-all until T31 adds the `Settings file` folder
/// field, the same way `show_confirm_delete` takes a `just_opened` it only
/// needs for its Yes button, not for anything this dialog has yet.
pub fn show(
    ctx: &egui::Context,
    draft: &mut SettingsDraft,
    _just_opened: bool,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let mut outcome = None;
    egui::Modal::new(egui::Id::new("settings_dialog")).show(ctx, |ui| {
        ui.set_min_width(360.0);
        ui.heading("Settings");
        ui.separator();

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
                // F9.3-F9.7's theme combo, New/Delete, name field and 14
                // colour rows all land here in T30. F6.2 only asks for an
                // empty section placeholder until then.
                ui.strong("Theme");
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
    use crate::theme::{ThemeSel, DARK, LIGHT};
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
                error: Some("A theme named \"Dark\" already exists".to_string()),
            };
            // A brand-new `egui::Modal` id's very first frame is egui's own
            // disabled "sizing pass" (see `ui/dialogs.rs::text_input_modal`'s
            // doc comment) - nothing meaningful is painted to inspect a
            // colour from until the second, now-visible pass.
            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(&ctx, &mut draft, true, &palette);
            });
            warm_up.textures_delta.clear();

            let mut output = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(&ctx, &mut draft, true, &palette);
            });
            output.textures_delta.clear();

            assert_eq!(
                painted_text_color(&output.shapes, "A theme named \"Dark\" already exists"),
                Some(palette.error_text),
                "Dialog::Settings's error line should be painted in \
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
            error: None,
        };
        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut draft, true, &palette);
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
}
