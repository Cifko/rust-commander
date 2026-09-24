//! Renders whatever [`Dialog`] `AppState.dialog` currently holds, as a modal
//! overlay that blocks input to the panels behind it. Like `panel_view.rs`,
//! this module tries not to mutate [`crate::app::AppState`] itself: clicks
//! are reported back as a [`DialogOutcome`] and applied by `ui/mod.rs`
//! (calling `AppState::confirm_dialog`/`cancel_dialog`), the same
//! reporting pattern `panel_view::show`'s `PanelOutput` already uses.
//!
//! The one place that pattern doesn't fit is a dialog's text field: egui's
//! `TextEdit` fundamentally needs a live `&mut String` to type into, and
//! that string lives inside `Dialog::MkDir { text, .. }`, inside
//! `AppState.dialog`. Rather than plumb the whole `&mut AppState` down here
//! (which would let this module reach into panels/jobs it has no business
//! touching), [`show`] takes `&mut Dialog` - just enough access for the
//! text field to edit itself in place - and still reports OK/Cancel back as
//! a `DialogOutcome` rather than closing the dialog itself, so
//! `AppState::confirm_dialog`/`cancel_dialog` stay the single place that
//! decides what confirming/cancelling *does*: `AppState::dispatch`'s
//! `Command::MkDir` arm prefills the text field, and
//! `AppState::confirm_dialog` calls `ops::mkdir::create_directory` and
//! refreshes the panels (both in `src/app.rs`, T11).
//!
//! Two reusable pieces back every dialog: [`text_input_modal`] (a titled
//! modal with a prompt, a focused/select-all-on-open text field, an inline
//! error line, and OK/Cancel - F2.1/F2.4/F2.6, and F3.1/F4.1's
//! `Dialog::Transfer`) and [`confirm_modal`] (a titled Yes/No/Cancel modal -
//! F5.1's `Dialog::ConfirmDelete`, T20). `Dialog::MkDir` (T11) and
//! `Dialog::Transfer` (T16) are both wired to the former; `Dialog::ConfirmDelete`
//! (T20) is wired to the latter.

use std::path::PathBuf;

use eframe::egui;

use crate::app::{mkdir_ok_enabled, transfer_ok_enabled, transfer_prompt, transfer_title, Dialog};
use crate::ops::OpKind;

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
///
/// `active_path` is the active panel's current path, used only by
/// `Dialog::MkDir`'s prompt (F2.1: `New directory in <active panel path>:`);
/// `ui/mod.rs` passes `state.active_panel().path` since `Dialog::MkDir`
/// itself carries no path of its own (see `app.rs`'s `Dialog` definition).
///
/// `just_opened` is true only on the first frame this dialog instance is
/// being shown (`ui/mod.rs` tracks whether a dialog was already open last
/// frame to compute it - see `CommanderApp::dialog_was_open`). On that frame
/// a text-input dialog's field is focused and its contents fully selected
/// (F2.1/F3.1); on every later frame while the same dialog stays open, the
/// field is left alone so the user can freely move the cursor/selection
/// inside it.
pub fn show(
    ctx: &egui::Context,
    dialog: &mut Dialog,
    active_path: &std::path::Path,
    just_opened: bool,
) -> Option<DialogOutcome> {
    match dialog {
        Dialog::Error { message } => show_error(ctx, message),
        Dialog::MkDir { text, error } => {
            show_mkdir(ctx, text, error.as_deref(), active_path, just_opened)
        }
        Dialog::Transfer {
            kind,
            sources,
            text,
            error,
        } => show_transfer(ctx, *kind, sources, text, error.as_deref(), just_opened),
        Dialog::ConfirmDelete { message, .. } => show_confirm_delete(ctx, message, just_opened),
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

/// The F2 create-directory dialog: title "Create directory", prompt
/// `New directory in <active_path>:` (F2.1), `text` bound live to the field,
/// OK disabled while [`mkdir_ok_enabled`] says the name is empty/whitespace
/// (F2.4), and `error` shown inline when set, with the dialog staying open
/// (F2.6). This function only renders the dialog; F2.1's prefill rule lives
/// in `AppState::dispatch`'s `Command::MkDir` arm, and actually calling
/// `ops::mkdir::create_directory` plus F2.2/F2.5/F2.7's refresh live in
/// `AppState::confirm_dialog` (both `src/app.rs`, T11).
fn show_mkdir(
    ctx: &egui::Context,
    text: &mut String,
    error: Option<&str>,
    active_path: &std::path::Path,
    just_opened: bool,
) -> Option<DialogOutcome> {
    let ok_enabled = mkdir_ok_enabled(text);
    let prompt = format!("New directory in {}:", active_path.display());
    text_input_modal(
        ctx,
        TextModalParams {
            id: egui::Id::new("mkdir_dialog"),
            title: "Create directory",
            prompt: &prompt,
            ok_enabled,
            just_opened,
        },
        text,
        error,
    )
}

/// The F3/F4 copy/move confirm dialog (T16): title and prompt from
/// [`transfer_title`]/[`transfer_prompt`] (F3.1/F4.1), `text` bound live to
/// the target field, OK disabled while [`transfer_ok_enabled`] says the
/// field is empty/whitespace, and `error` shown inline when set, with the
/// dialog staying open (F3.4/F4.2). This function only renders the dialog;
/// F3.1's prefill rule lives in `AppState::dispatch`'s `Command::Copy` arm,
/// and `resolve_destination`/`validate`/`submit_job` live in
/// `AppState::confirm_dialog` (both `src/app.rs`, T16).
fn show_transfer(
    ctx: &egui::Context,
    kind: OpKind,
    sources: &[PathBuf],
    text: &mut String,
    error: Option<&str>,
    just_opened: bool,
) -> Option<DialogOutcome> {
    let ok_enabled = transfer_ok_enabled(text);
    let prompt = transfer_prompt(kind, sources);
    text_input_modal(
        ctx,
        TextModalParams {
            id: egui::Id::new("transfer_dialog"),
            title: transfer_title(kind),
            prompt: &prompt,
            ok_enabled,
            just_opened,
        },
        text,
        error,
    )
}

/// The fixed, per-dialog-instance parameters [`text_input_modal`] needs,
/// grouped into one struct so the function itself stays under clippy's
/// `too_many_arguments` limit while still taking `text`/`error` as their own
/// parameters (they change every frame the field is typed into, unlike
/// `title`/`prompt`/`ok_enabled`/`just_opened`, which a caller computes once
/// per call).
struct TextModalParams<'a> {
    id: egui::Id,
    title: &'a str,
    prompt: &'a str,
    ok_enabled: bool,
    just_opened: bool,
}

/// A reusable OK/Cancel text-input modal: `title`, an optional one-line
/// `prompt` (skipped when empty), a single-line text field bound to `text`,
/// an inline error line under the field when `error` is `Some` (F2.6:
/// "shown in the dialog, which stays open"), and OK/Cancel buttons. OK is
/// greyed out (and clicking it does nothing) whenever `ok_enabled` is
/// false - F2.4's rule; the same rule for Enter is applied by the caller
/// (`AppState::confirm_dialog`), since Enter is consumed in `ui/mod.rs`
/// before this function ever runs, not read from here.
///
/// On the frame `just_opened` is true, the field is focused and its whole
/// contents are selected (F2.1/F3.1: "prefilled ... and all of it
/// selected" / "fully selected and focused"), by requesting focus and
/// writing a select-all `egui::text_edit::TextEditState` *before*
/// `TextEdit::show` runs, so that same first frame already renders the
/// field focused and selected rather than the default (unfocused, nothing
/// selected) for one frame before catching up. This one function is what
/// lets any future text-input dialog (F3.1/F4.1's `Dialog::Transfer`,
/// T16/T18) reuse the same modal/field/error/select-all mechanics without
/// rebuilding them.
fn text_input_modal(
    ctx: &egui::Context,
    params: TextModalParams,
    text: &mut String,
    error: Option<&str>,
) -> Option<DialogOutcome> {
    let TextModalParams {
        id,
        title,
        prompt,
        ok_enabled,
        just_opened,
    } = params;
    let mut outcome = None;
    egui::Modal::new(id).show(ctx, |ui| {
        ui.set_min_width(320.0);
        ui.heading(title);
        ui.separator();
        if !prompt.is_empty() {
            ui.label(prompt);
        }

        let field_id = id.with("text_field");
        if just_opened {
            // Set up focus and the select-all cursor range *before*
            // `TextEdit::show` runs below, so the very first frame this
            // dialog is open already renders the field focused with its
            // contents selected - `TextEdit::show` reads both the focus
            // request and the stored `TextEditState` (keyed by `field_id`,
            // the same id passed to `.id()` below) while building that
            // frame's output, so setting them afterwards (via the returned
            // `TextEditOutput`) would only take effect starting the frame
            // after this one.
            ctx.memory_mut(|memory| memory.request_focus(field_id));
            let mut state = egui::text_edit::TextEditState::load(ctx, field_id).unwrap_or_default();
            let select_all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            state.cursor.set_char_range(Some(select_all));
            state.store(ctx, field_id);
        }
        egui::TextEdit::singleline(text).id(field_id).show(ui);

        if let Some(message) = error {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::RED, message);
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ok_enabled, egui::Button::new("OK"))
                .clicked()
            {
                outcome = Some(DialogOutcome::Confirm);
            }
            if ui.button("Cancel").clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    outcome
}

/// The F5 delete confirm dialog (T20): title "Delete", `message` (already
/// computed once by `AppState::dispatch`'s `Command::Delete` arm from the
/// cursor/marked entry's `EntryKind` - see `Dialog::ConfirmDelete`'s doc
/// comment - never recomputed from the filesystem here), and
/// [`confirm_modal`]'s Yes/No/Cancel buttons - Yes submits the delete job
/// (`AppState::confirm_dialog`'s `Dialog::ConfirmDelete` arm), No/Cancel/Esc
/// close the dialog with nothing deleted (F5.2, via
/// `AppState::cancel_dialog`, which `ui/mod.rs` calls for any
/// [`DialogOutcome::Cancel`], the same as every other dialog). Yes being the
/// default button with Enter = Yes (F5.1) is enforced two ways: structurally,
/// `ui/mod.rs::handle_keyboard` consumes Enter for *any* open dialog and
/// calls `AppState::confirm_dialog` directly, without reading which widget
/// has egui focus; and visually/functionally, [`confirm_modal`] focuses Yes
/// the frame this dialog opens and keeps Tab from moving focus off it for as
/// long as it stays open, so a user can never Tab onto "No" and have Enter
/// still mean "Yes" behind their back.
fn show_confirm_delete(
    ctx: &egui::Context,
    message: &str,
    just_opened: bool,
) -> Option<DialogOutcome> {
    confirm_modal(
        ctx,
        egui::Id::new("confirm_delete_dialog"),
        "Delete",
        message,
        just_opened,
    )
}

/// A reusable Yes/No/Cancel confirmation modal: `title`, a `message`, and
/// three buttons - Yes reports [`DialogOutcome::Confirm`], No and Cancel
/// both report [`DialogOutcome::Cancel`] (Q10: "No and Cancel act the
/// same"; `AppState::cancel_dialog` is where that equivalence is actually
/// decided, this function just doesn't give the caller a way to tell them
/// apart). Used by [`show_confirm_delete`] above (F5.1's
/// `Dialog::ConfirmDelete`, T20).
///
/// Yes is the default button (F5.1): on the frame `just_opened` is true, it
/// is given keyboard focus (the same `request_focus`-before-the-widget-runs
/// approach [`text_input_modal`] uses for its own field, so the very first
/// frame already renders it focused, with a focus ring, instead of one
/// unfocused frame first) and, on every frame this modal is shown, Tab is
/// blocked from moving focus elsewhere (`egui::Context::begin_pass` decides
/// whether Tab should move focus before this function ever runs, so, as in
/// `ui/mod.rs::handle_keyboard`, that pending move has to be explicitly
/// cleared here rather than merely not acted on). This is what stops a user
/// tabbing onto "No" and having Enter - which `ui/mod.rs::handle_keyboard`
/// always maps to "confirm" - proceed with the delete anyway: focus simply
/// never leaves Yes while this dialog is open.
pub fn confirm_modal(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    message: &str,
    just_opened: bool,
) -> Option<DialogOutcome> {
    // Cancels whatever focus-move `begin_pass` decided from this frame's Tab
    // key event, before any of this modal's widgets are built below - see
    // this function's doc comment and `ui/mod.rs::handle_keyboard`'s own use
    // of the same call for the panels.
    ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));

    let mut outcome = None;
    egui::Modal::new(id).show(ctx, |ui| {
        ui.set_min_width(320.0);
        ui.heading(title);
        ui.separator();
        ui.label(message);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if just_opened {
                // `Button` has no explicit `.id()` setter, but its id is
                // always `ui.next_auto_id()` at the point it's added (see
                // `egui`'s own `Button::atom_ui`) - deterministic here since
                // Yes is always the first widget built in this `horizontal`,
                // in the same order, every frame. Requesting focus for that
                // id *before* the button is added, exactly as
                // `text_input_modal` does for its field, makes this same
                // first frame already render it focused.
                let yes_id = ui.next_auto_id();
                ctx.memory_mut(|memory| memory.request_focus(yes_id));
            }
            if ui.button("Yes").clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
            if ui.button("No").clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
            if ui.button("Cancel").clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    outcome
}
