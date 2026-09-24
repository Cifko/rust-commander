//! Renders whatever [`Dialog`] `AppState.dialog` currently holds, as a modal
//! overlay that blocks input to the panels behind it. Like `panel_view.rs`,
//! this module never mutates [`crate::app::AppState`] itself: [`show`] takes
//! a read-only `&Dialog` and returns a [`DialogOutcome`] describing what the
//! user did (OK/Yes or Cancel/No), and `ui/mod.rs` applies that by calling
//! `AppState::confirm_dialog`/`cancel_dialog`, the same reporting pattern
//! `panel_view::show`'s `PanelOutput` already uses for clicks.
//!
//! As of T8, only [`Dialog::Error`] (F1.11) has real UI: a centered modal
//! with the message and an OK button. `Dialog::MkDir`'s actual field-and-
//! buttons UI is T10/T11's job (the dialog framework task); until then this
//! module's `match` simply does nothing for it, so nothing is drawn but
//! `AppState::dispatch` already refuses input while `dialog.is_some()` (see
//! `app.rs`), so the app doesn't appear to hang.

use eframe::egui;

use crate::app::Dialog;

/// What the user did with the dialog this frame, or `None` if nothing
/// happened yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogOutcome {
    /// OK / Yes: `ui/mod.rs` calls `AppState::confirm_dialog`.
    Confirm,
    /// Cancel / No: `ui/mod.rs` calls `AppState::cancel_dialog`.
    Cancel,
}

/// Renders `dialog` as a modal overlay on `ctx`, returning what the user did
/// with it this frame (if anything). Called by `ui/mod.rs` after the panels,
/// so it paints on top of them; `egui::Modal`'s foreground ordering and
/// click/drag-sensing backdrop already block interaction with everything
/// behind it regardless of draw order.
pub fn show(ctx: &egui::Context, dialog: &Dialog) -> Option<DialogOutcome> {
    match dialog {
        Dialog::Error { message } => show_error(ctx, message),
        Dialog::MkDir { .. } => None,
    }
}

/// The F1.11 error dialog: a centered, blocking modal with the message text
/// and a single OK button that closes it.
fn show_error(ctx: &egui::Context, message: &str) -> Option<DialogOutcome> {
    let mut outcome = None;
    egui::Modal::new(egui::Id::new("error_dialog")).show(ctx, |ui| {
        ui.set_min_width(280.0);
        ui.heading("Error");
        ui.separator();
        ui.label(message);
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            if ui.button("OK").clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
        });
    });
    outcome
}
