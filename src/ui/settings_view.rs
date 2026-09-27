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

/// Renders `Dialog::Settings`'s `draft` as a modal overlay, returning what
/// the user did with it this frame (if anything) - mirrors `ui/dialogs.rs`'s
/// other `show_*` functions' shape (`ctx`, the live dialog state, then
/// `just_opened`). `just_opened` is unused for now: there is no text field
/// to focus/select-all until T31 adds the `Settings file` folder field, the
/// same way `show_confirm_delete` takes a `just_opened` it only needs for
/// its Yes button, not for anything this dialog has yet.
pub fn show(
    ctx: &egui::Context,
    draft: &mut SettingsDraft,
    _just_opened: bool,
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
            ui.colored_label(egui::Color32::RED, message);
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
