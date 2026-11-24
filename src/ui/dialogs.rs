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

use crate::app::{
    confirm_exit_message, credentials_message, credentials_ok_enabled, host_key_changed_error_text,
    host_key_fingerprint_value, host_key_unknown_message_parts, mkdir_ok_enabled,
    remote_credentials_message, transfer_ok_enabled, transfer_prompt, transfer_title, Dialog,
    HostKeyPrompt,
};
use crate::mask::NameMask;
use crate::ops::pack::{level_label, pack_ok_enabled, MAX_PACK_LEVEL};
use crate::ops::OpKind;
use crate::remote::{HostKeyInfo, ServerKey};
use crate::ui::palette::{set_list_selection, set_text_field_selection, Palette};
use crate::ui::panel_view;

/// The space, in points, kept above every dialog's button row, so the row sits
/// clear of the text above it. The space below comes from the modal frame's
/// inner margin (the "cramped buttons" fix). Shared by every dialog's button
/// row (see [`dialog_button_row`]), and used above the Settings window's own
/// OK/Cancel bar.
pub(crate) const DIALOG_BUTTON_ROW_MARGIN: f32 = 12.0;

/// The gap, in points, between adjacent buttons in a dialog's button row
/// (egui's default `item_spacing.x` is 8.0, which read as cramped next to the
/// row margin above). Applied by [`dialog_button_row`].
pub(crate) const DIALOG_BUTTON_GAP: f32 = 10.0;

/// Lays out a dialog's button row: [`DIALOG_BUTTON_ROW_MARGIN`] of space, then
/// `add_buttons` in a single left-to-right row spaced [`DIALOG_BUTTON_GAP`]
/// apart, left-aligned in the dialog (the same rule as the Settings window's
/// bottom bar). The row is a plain `ui.horizontal`, so it takes only the width
/// its buttons need and the modal does not widen to fill the screen. The
/// bottom margin comes from the modal's own frame inner margin
/// ([`DIALOG_BUTTON_ROW_MARGIN`], see each `egui::Modal` in this file), so it
/// is not added here. Every modal's button row goes through here so the
/// alignment and margins stay identical across dialogs.
pub(crate) fn dialog_button_row<R>(
    ui: &mut egui::Ui,
    add_buttons: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.add_space(DIALOG_BUTTON_ROW_MARGIN);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = DIALOG_BUTTON_GAP;
        add_buttons(ui)
    })
    .inner
}

/// The frame every modal dialog paints: egui's popup frame with the
/// [`DIALOG_BUTTON_ROW_MARGIN`] inner margin on all four sides, so the space
/// left and right of the button row matches the space below it.
fn modal_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.global_style()).inner_margin(DIALOG_BUTTON_ROW_MARGIN)
}

/// T59 (F2, UX review finding 12): every modal's width is capped to the main
/// window's own width minus this many points, so a long, unbroken prompt (a
/// path has no spaces to wrap at) can never push its OK/Cancel row off the
/// edge of a narrow window.
const MODAL_WIDTH_MARGIN: f32 = 32.0;

/// A floor under [`MODAL_WIDTH_MARGIN`]'s own cap, so a pathologically tiny
/// window (narrower than `MODAL_WIDTH_MARGIN` itself) never leaves a modal
/// with a zero or negative width to lay out in.
const MODAL_MIN_WIDTH_FLOOR: f32 = 120.0;

/// The widest a modal may lay out at this frame: the current window's own
/// width (`ctx.content_rect()`, the same rect `egui::Area`'s own
/// `constrain_rect` defaults to) minus [`MODAL_WIDTH_MARGIN`], never less
/// than [`MODAL_MIN_WIDTH_FLOOR`].
fn modal_max_width(ctx: &egui::Context) -> f32 {
    (ctx.content_rect().width() - MODAL_WIDTH_MARGIN).max(MODAL_MIN_WIDTH_FLOOR)
}

/// T59/T86 (F2/F10, UX review findings 12 and 13): whether `id`'s modal must
/// redo its `egui::Area`'s one-off "sizing pass" this frame, so its content
/// (and so its measured size) is laid out against the *current*
/// `modal_max_width` rather than whatever an earlier frame's `AreaState`
/// already has cached.
///
/// `egui::Area` only ever measures a given id's content once, the first
/// time that id is ever shown (see `egui::containers::area::Prepared::begin`;
/// every later frame reuses that one measurement as `Ui::max_rect`, skipping
/// layout from scratch). That measurement is exactly where this file's
/// modals keep their own `heading`/prompt label/button row within
/// [`modal_max_width`] (via [`set_modal_width_bounds`] below), so a modal
/// that was last shown while the main window was wider keeps that wider
/// cached size forever after, even once the window narrows around it
/// (Finding 13's own reproduction, for the Error dialog
/// specifically; Finding 12's narrow-window repro turns out to be the same
/// mechanism, just reached by opening a dialog once before the window was
/// resized down, rather than by reopening one afterwards).
///
/// This compares the live `modal_max_width` against the value this same
/// `id` was last shown with (tracked under `id`'s own
/// `"t59_last_max_width"` child, via `egui::Context::data`, the same
/// `insert_temp`/`get_temp` pattern [`DialogButtons::store`]/[`DialogButtons::
/// load`] already use for per-dialog bookkeeping) - `true` on the one frame
/// it differs (including this `id`'s very first-ever frame, when there is
/// nothing stored yet, which intentionally also answers `true`: `egui`
/// would have done its own natural sizing pass then regardless, so this
/// never disagrees with it).
///
/// A tempting-looking refinement, tried and then reverted while fixing this
/// function's own focus-loss bug (see
/// [`restore_focus_lost_to_forced_resize`]): force a resize only when the
/// *cached* `AreaState` rect (`egui::Context::memory`/`Memory::area_rect`)
/// is actually wider than the live cap, rather than on every cap change at
/// all - a window getting *wider* never needs one, since content that
/// already fit a narrower cap fits a wider one too. That measures the wrong
/// thing to compare against a hard cap: a sizing pass's own measured width
/// can come back a hair over the cap it was just asked to respect (a few
/// tenths of a point, from ordinary sub-pixel text-layout rounding - text
/// wrapping tries to keep each row at or under the cap but isn't
/// pixel-exact, and ordinary content such as a button row that is simply
/// wider than [`MODAL_MIN_WIDTH_FLOOR`] can overshoot it by far more than
/// that), and "cached width is still over the cap" is also exactly
/// `modal_needs_resize`'s own condition for forcing *another* sizing pass -
/// which would then also come back a hair over, forever. Reproduced: a
/// ~948px-wide `Dialog::MkDir` narrowed to 440px never became visible again
/// at all, on any later frame - every single one kept forcing a new
/// sizing pass (and so stayed invisible) because each one's own measured
/// width stayed a fraction of a point over the narrower cap. Comparing
/// against "did the cap itself change" instead has no such failure mode:
/// it depends only on `modal_max_width`'s own input (the window's width),
/// never on a derived measurement that might not quite settle - at the
/// cost of also forcing one needless invisible frame on a window getting
/// *wider*, and on every frame of a live resize drag, neither of which
/// this function tries to avoid.
///
/// Forcing a sizing pass makes that one frame invisible (the same "sizing
/// pass" behaviour every modal's first-ever open already goes through, per
/// this file's own module doc comment on `just_opened`) - imperceptible in
/// practice, since `egui` immediately requests a repaint to get past it,
/// *except* for one bug: see [`restore_focus_lost_to_forced_resize`] for why
/// a forced-resize frame can otherwise permanently drop keyboard focus, and
/// how this file works around it.
fn modal_needs_resize(ctx: &egui::Context, id: egui::Id) -> bool {
    let key = id.with("t59_last_max_width");
    let max_width = modal_max_width(ctx);
    let last = ctx.data_mut(|d| d.get_temp::<f32>(key));
    ctx.data_mut(|d| d.insert_temp(key, max_width));
    last != Some(max_width)
}

/// Builds the `egui::Modal` every dialog-drawing function below shows:
/// [`modal_frame`]'s frame, on an `egui::Area` that forces a fresh sizing
/// pass exactly when `forced_resize` is true ([`modal_needs_resize`], T59/
/// T86) - every other `egui::Modal`/`Area` default stays untouched.
/// `forced_resize` is a parameter, computed by the caller via exactly one
/// [`modal_needs_resize`] call per frame (that function's own bookkeeping
/// assumes it is called no more than once per `id` per frame), and reused
/// both to build this `egui::Modal` and, afterwards, to decide whether
/// [`restore_focus_lost_to_forced_resize`] has anything to do.
fn modal(id: egui::Id, ctx: &egui::Context, forced_resize: bool) -> egui::Modal {
    let area = egui::Modal::default_area(id).sizing_pass(forced_resize);
    egui::Modal::new(id).area(area).frame(modal_frame(ctx))
}

/// T59 (reviewer-found regression, after T59's first round): restores
/// whatever had keyboard focus right before a forced-resize frame
/// ([`modal_needs_resize`]/[`modal`]) ran, if and only if it was lost to
/// that frame specifically and it belongs to *this* dialog.
///
/// A forced-resize frame builds its content `egui::Ui` as a "sizing pass",
/// which egui makes both invisible and disabled (`Ui::set_invisible`'s own
/// doc comment: "The widgets will not be interactive (`set_invisible()`
/// implies `disable()`)"). `egui::Context::create_widget` treats a disabled
/// widget as unable to hold focus and immediately calls
/// `Memory::surrender_focus` on it as part of its normal bookkeeping - so
/// every widget this dialog rebuilds on that one frame (its field, or
/// whichever button had focus) silently surrenders it. Unlike a dialog's
/// `just_opened` frame (which deliberately re-requests focus for its
/// default field/button right after building it), a forced-resize frame
/// isn't "just opened" - nothing else in this file ever re-requests focus
/// afterward, so without this, resizing the window while a dialog is open
/// would drop its focus for good: a user's subsequent typing, or an Enter
/// meant for a focused button, would never reach anything again.
///
/// Call this once, right after `modal(..., forced_resize).show(...)` and
/// `buttons.store(...)` both return, passing:
/// - `forced_resize`/`focused_before`: computed and captured respectively
///   *before* `modal(...).show(...)` is even called (so `focused_before`
///   reflects whatever had focus going into this call, before any of this
///   function's own `just_opened` logic could have changed it) - `None`
///   whenever `forced_resize` is `false`, since nothing is lost to restore
///   then.
/// - `buttons`: this frame's own [`DialogButtons`], already populated by
///   every [`DialogButtons::push`] call this dialog made while being built -
///   covers every button, auto id and all.
/// - `extra_ids`: any other widget ids this dialog itself builds with a
///   known, stable id *before* its content closure runs (a text dialog's
///   field, [`show_confirm_exit_with_ids`]'s "Don't ask again" checkbox) -
///   empty for a dialog with only buttons.
///
/// Restoring is gated on `focused_before` being one of `extra_ids`/`buttons`
/// specifically - never "whatever was focused, no matter whose" - because a
/// dialog's very first-ever open can itself be a forced-resize frame
/// (`modal_needs_resize` also answers `true` on this id's very first-ever
/// frame, same as any other open after the window's width changed since it
/// was last shown). On that frame, whatever had focus a moment earlier belonged
/// to whatever was open *before* this dialog (another dialog's button, a
/// panel field, or nothing) - not to this one - and must be left alone
/// rather than reinstated.
fn restore_focus_lost_to_forced_resize(
    ctx: &egui::Context,
    forced_resize: bool,
    focused_before: Option<egui::Id>,
    buttons: &DialogButtons,
    extra_ids: &[egui::Id],
) {
    if !forced_resize {
        return;
    }
    let Some(focused_before) = focused_before else {
        return;
    };
    if ctx.memory(|m| m.focused()) == Some(focused_before) {
        // Never actually lost (e.g. nothing was focused to begin with, or
        // something outside this dialog had focus and correctly stayed
        // surrendered).
        return;
    }
    let belongs_to_this_dialog = extra_ids.contains(&focused_before)
        || buttons
            .0
            .iter()
            .any(|(button_id, _)| *button_id == focused_before);
    if belongs_to_this_dialog {
        ctx.memory_mut(|m| m.request_focus(focused_before));
    }
}

/// Applies [`modal_max_width`] to `ui`, in place of the plain
/// `ui.set_min_width(..)` every modal used before T59. `preferred_min_width`
/// is that dialog's own previous fixed minimum (280 for the Error dialog,
/// 320 for every other one) - kept as the minimum while the window is wide
/// enough to afford it, but itself capped to the same `max_width` once the
/// window is too narrow for even that, so the two bounds can never conflict
/// (`set_min_width` panics in debug builds if called with a width above an
/// already-set max).
///
/// `ui` here is already *inside* [`modal_frame`]'s `inner_margin` (this is
/// called from within `egui::Frame::show`'s own content closure, same as
/// every call site below), so `max_width` is reduced by that margin on both
/// sides first - otherwise the frame's painted width would be `max_width`
/// plus the margin on each side, overshooting [`modal_max_width`]'s own
/// cap by `2 * DIALOG_BUTTON_ROW_MARGIN`.
///
/// The `max_width` half is only ever applied via `ui.set_max_width` while
/// `ui.is_sizing_pass()` is true (a real "no cached `AreaState` yet" first
/// open, or one [`modal_needs_resize`]/[`modal`] just forced): outside a
/// sizing pass, `egui::Widgets::Separator::ui`'s own "fill the available
/// width, unless this is a sizing pass" rule (`egui::widgets::separator`)
/// means raising `ui`'s max width on a frame that *isn't* a sizing pass
/// would make this dialog's own `ui.separator()` immediately grow to fill
/// that raised ceiling - permanently widening what gets measured and cached
/// for every later frame, even when nothing about this dialog's actual
/// content needed the extra room. A sizing pass doesn't have that problem
/// (`Separator::ui` hard-codes its own width to `0.0` on one, regardless of
/// `ui`'s max width). It is specifically this `ui.is_sizing_pass()` gate -
/// not the forced-sizing-pass mechanism in general - that makes calling
/// this function unconditionally every frame safe: a future edit that
/// removed the gate (so `set_max_width` ran on every frame, sizing pass or
/// not) would reintroduce exactly the permanent-widening bug above, even
/// with [`modal_needs_resize`]/[`modal`] left untouched.
fn set_modal_width_bounds(ui: &mut egui::Ui, preferred_min_width: f32) {
    set_modal_width_bounds_with_cap(ui, preferred_min_width, f32::INFINITY);
}

/// Same as [`set_modal_width_bounds`], but additionally caps the modal's own
/// width at `reading_width_cap` (T198, ux-review round 1 MINOR):
/// `set_modal_width_bounds`'s own "whatever fits the window" width let the
/// host-key dialogs' one-sentence/fingerprint lines stretch across almost
/// the whole window at a wide size (a ~195-character row at 1200px) -
/// `show_host_key` calls this with `480.0` for both of its dialogs instead,
/// capping them at a comfortable reading width. Every other dialog still
/// goes through [`set_modal_width_bounds`] above, which passes
/// `f32::INFINITY` here so `reading_width_cap` never actually binds for
/// them.
///
/// Reuses [`set_modal_width_bounds`]'s own `ui.is_sizing_pass()` gate
/// unchanged (see its doc comment for why `ui.set_max_width` may only ever
/// raise the ceiling outside a sizing pass, never lower it, without
/// permanently widening what gets measured and cached): folding
/// `reading_width_cap` into `max_width` itself, via a plain `.min(..)`
/// *before* that gate runs, can only ever make the value this function was
/// already about to use smaller, never larger - so it can never trigger that
/// bug, including at a window narrow enough that the ordinary `max_width`
/// (ignoring the cap) is itself already narrower than `reading_width_cap`.
fn set_modal_width_bounds_with_cap(
    ui: &mut egui::Ui,
    preferred_min_width: f32,
    reading_width_cap: f32,
) {
    let max_width = (modal_max_width(ui.ctx()) - 2.0 * DIALOG_BUTTON_ROW_MARGIN)
        .max(MODAL_MIN_WIDTH_FLOOR)
        .min(reading_width_cap);
    if ui.is_sizing_pass() {
        ui.set_max_width(max_width);
    }
    ui.set_min_width(preferred_min_width.min(max_width));
}

/// What the user did with the dialog this frame, or `None` if nothing
/// happened yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogOutcome {
    /// OK / Yes: `ui/mod.rs` calls `AppState::confirm_dialog`.
    Confirm,
    /// Cancel / No: `ui/mod.rs` calls `AppState::cancel_dialog`.
    Cancel,
}

/// F32 (5.18 "Dialog focus"): the role a dialog's button plays, so Enter can
/// be mapped to whichever one actually has keyboard focus rather than always
/// to the dialog's own default. Every dialog-drawing function below
/// registers each button it builds (via [`DialogButtons::push`]) under one
/// of these four roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogButton {
    Ok,
    Yes,
    No,
    Cancel,
}

impl DialogButton {
    /// F32.4: OK and Yes confirm, No and Cancel cancel - the same mapping
    /// [`DialogOutcome`] already gives each button's *click*, just reachable
    /// from a button's *role* alone (so `ui/mod.rs::handle_keyboard` can
    /// apply it to whichever button Enter finds focused, without rebuilding
    /// the dialog to see which one was clicked).
    pub fn outcome(self) -> DialogOutcome {
        match self {
            DialogButton::Ok | DialogButton::Yes => DialogOutcome::Confirm,
            DialogButton::No | DialogButton::Cancel => DialogOutcome::Cancel,
        }
    }
}

/// The buttons one dialog (or the Settings window) built on one frame, in
/// build order - F32.1's Tab order for a dialog's buttons specifically (a
/// text field or checkbox built alongside them, e.g. `text_input_modal`'s
/// field, is a Tab stop too, but has no [`DialogButton`] role to register).
/// Stored every frame under a fixed `egui::Id` ([`main_dialog_scope`] or
/// `settings_view::settings_buttons_scope`) so [`focused_button`] can look
/// the *previous* frame's focused widget up by id on the frame after -
/// `ui/mod.rs::handle_keyboard`'s dialog-open branch runs before this frame's
/// own `dialogs::show`/`settings_view::show_window` call ever rebuilds the
/// list, so "previous frame" is exactly what it sees (5.18 "Dialog focus").
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DialogButtons(pub(crate) Vec<(egui::Id, DialogButton)>);

impl DialogButtons {
    /// Records `response`'s id under `button`'s role, in the order this is
    /// called - called once per button, right after it is built, by every
    /// dialog-drawing function below.
    pub(crate) fn push(&mut self, response: &egui::Response, button: DialogButton) {
        self.0.push((response.id, button));
    }

    /// Stores `self` under `scope`, replacing whatever was stored there on
    /// the previous frame - called once, at the end of every dialog-drawing
    /// function, every frame (not only when something changed).
    pub(crate) fn store(self, ctx: &egui::Context, scope: egui::Id) {
        ctx.data_mut(|d| d.insert_temp(scope, self));
    }

    /// The list stored under `scope`, or an empty one if nothing was ever
    /// stored there (e.g. no dialog has opened yet this run).
    pub(crate) fn load(ctx: &egui::Context, scope: egui::Id) -> Self {
        ctx.data(|d| d.get_temp(scope)).unwrap_or_default()
    }
}

/// The `egui::Id` [`DialogButtons`] is stored/loaded under for the six
/// main-window dialogs (`ui/dialogs.rs`). The Settings window uses its own
/// `settings_view::settings_buttons_scope` instead, since it is a separate
/// window with its own OK/Cancel (5.18 "Dialog focus").
pub(crate) fn main_dialog_scope() -> egui::Id {
    egui::Id::new("dialog_buttons")
}

/// F32.4: the stored button of `scope` that has keyboard focus right now, if
/// any - `None` either because nothing is focused or because whatever is
/// focused isn't one of `scope`'s registered buttons (a text field, a
/// checkbox, or nothing at all). `ctx.memory(|m| m.focused())` reflects the
/// end of the *previous* frame's pass at the point this is called (egui
/// resolves a pending Tab move as widgets are built, not before). `scope`'s
/// stored list was also written on that previous frame, so it can still
/// answer correctly: a widget not rebuilt since can't hold focus either, so
/// a stale id in the list could never actually match.
pub(crate) fn focused_button(ctx: &egui::Context, scope: egui::Id) -> Option<DialogButton> {
    let focused = ctx.memory(|m| m.focused())?;
    DialogButtons::load(ctx, scope)
        .0
        .into_iter()
        .find(|(id, _)| *id == focused)
        .map(|(_, button)| button)
}

/// T124 redesign (F32.8): whether `id` is one of `dialog`'s own *live* text
/// fields - the ones `egui::TextEdit`'s default singleline `event_filter`
/// (egui 0.36.2, `widgets/text_edit/builder.rs`: `horizontal_arrows: true,
/// vertical_arrows: true, tab: false`) claims both arrow axes for (cursor
/// movement), rather than letting them fall through to `egui::Memory::
/// Focus::begin_pass`'s own cardinal-direction match (F32.8's own dialog
/// focus-moving arrow keys). `ui/mod.rs::CommanderApp::raw_input_hook` is
/// the only caller - it already knows which `Dialog` is open and what
/// `ctx.memory(|m| m.focused())` currently is, and needs exactly this one
/// question to decide whether an arrow key in this frame's own input will
/// move the text cursor (left alone) or dialog focus (held back for the
/// next frame, same as a Tab/Shift+Tab) - matching the ids [`text_input_
/// modal_with_focus_snapshot`]/[`credentials_with_focus_snapshot`] build
/// their own fields under exactly, field by field, rather than guessing at
/// a shared naming convention, so the two can never drift apart.
///
/// Deliberately an exhaustive `match`, with no wildcard arm, the same
/// discipline `ui/mod.rs::handle_keyboard`'s own `has_live_text_field` check
/// already uses: a future `Dialog` variant with a text field of its own must
/// make a deliberate choice here instead of silently defaulting to "not a
/// text field", which would make this function wrongly treat one of its own
/// arrow keys as a focus-mover.
pub(crate) fn is_live_text_field(dialog: &Dialog, id: egui::Id) -> bool {
    match dialog {
        Dialog::MkDir { .. } => id == egui::Id::new("mkdir_dialog").with("text_field"),
        Dialog::Transfer { .. } => id == egui::Id::new("transfer_dialog").with("text_field"),
        Dialog::Credentials { .. } => {
            let base = egui::Id::new("credentials_dialog");
            id == base.with("user") || id == base.with("password")
        }
        // T198: `RemoteCredentials` reuses `show_credentials`'s own shape
        // (F41.5), under its own `"remote_credentials_dialog"` id so the two
        // dialogs' fields can never be mistaken for one another.
        Dialog::RemoteCredentials { .. } => {
            let base = egui::Id::new("remote_credentials_dialog");
            id == base.with("user") || id == base.with("password")
        }
        // `HostKey` (T198) has only buttons, no text field.
        Dialog::HostKey { .. } => false,
        // F45.3/5.24: `show_pack`'s own field id (T236).
        Dialog::Pack { .. } => id == egui::Id::new("pack_dialog").with("name_field"),
        // F49.3/5.26: `show_mark_group`'s own field id (T250).
        Dialog::MarkGroup { .. } => id == egui::Id::new("mark_group_dialog").with("text_field"),
        Dialog::Error { .. } | Dialog::ConfirmDelete { .. } | Dialog::ConfirmExit { .. } => false,
    }
}

/// Finding 9/T112, shared by `ui/mod.rs::handle_keyboard`'s own `should_
/// defer_enter` check and `CommanderApp::raw_input_hook`'s own `apply_
/// dialog_focus_move_hook`: whether `dialog` is a variant with at least one
/// live text field at all (`AppState::confirm_dialog` reads it directly -
/// see that function's own `Dialog::MkDir`/`Dialog::Transfer`/`Dialog::
/// Credentials` arms) - unlike [`is_live_text_field`], this does not care
/// *which* field, or whether one currently has focus, only whether this
/// `Dialog` variant has one for text to ever misapply to in the first
/// place. `ConfirmDelete`'s/`ConfirmExit`'s own live state (a message/
/// checkbox) and `Error`'s (a message) are never the target of a text-field
/// edit, so neither caller has anything to protect there.
///
/// Deliberately an exhaustive `match`, with no wildcard arm, the same
/// discipline [`is_live_text_field`] already uses: a future `Dialog`
/// variant with a text field of its own must make a deliberate choice here
/// too, rather than silently defaulting to "no live field".
pub(crate) fn has_live_text_field(dialog: &Dialog) -> bool {
    match dialog {
        Dialog::MkDir { .. }
        | Dialog::Transfer { .. }
        | Dialog::Credentials { .. }
        | Dialog::RemoteCredentials { .. }
        | Dialog::Pack { .. }
        | Dialog::MarkGroup { .. } => true,
        // `HostKey` (T198) has only buttons, no text field - see
        // `is_live_text_field`'s matching arm above.
        Dialog::HostKey { .. } => false,
        Dialog::Error { .. } | Dialog::ConfirmDelete { .. } | Dialog::ConfirmExit { .. } => false,
    }
}

/// T109 (F32.4): `DialogButton::outcome` for all four roles.
#[cfg(test)]
mod dialog_button_tests {
    use super::*;

    #[test]
    fn outcome_maps_ok_and_yes_to_confirm_no_and_cancel_to_cancel() {
        assert_eq!(DialogButton::Ok.outcome(), DialogOutcome::Confirm);
        assert_eq!(DialogButton::Yes.outcome(), DialogOutcome::Confirm);
        assert_eq!(DialogButton::No.outcome(), DialogOutcome::Cancel);
        assert_eq!(DialogButton::Cancel.outcome(), DialogOutcome::Cancel);
    }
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
    palette: &Palette,
) -> Option<DialogOutcome> {
    match dialog {
        Dialog::Error { message } => show_error(ctx, message, palette),
        Dialog::MkDir { text, error } => show_mkdir(
            ctx,
            text,
            error.as_deref(),
            active_path,
            just_opened,
            palette,
        ),
        Dialog::Transfer {
            kind,
            sources,
            text,
            error,
            checking,
            ..
        } => show_transfer(
            ctx,
            TransferDialogParams {
                kind: *kind,
                sources,
                error: error.as_deref(),
                checking: checking.is_some(),
                just_opened,
            },
            text,
            palette,
        ),
        Dialog::ConfirmDelete { message, .. } => show_confirm_delete(ctx, message, just_opened),
        Dialog::ConfirmExit {
            in_progress,
            dont_ask,
        } => show_confirm_exit(ctx, *in_progress, dont_ask, just_opened),
        Dialog::Credentials {
            target,
            user,
            password,
            error,
            ..
        } => {
            let message = credentials_message(target);
            show_credentials(
                ctx,
                CredentialsParams {
                    id_base: "credentials_dialog",
                    message: &message,
                },
                user,
                password,
                error.as_deref(),
                just_opened,
                palette,
            )
        }
        // F41.5's "Connect to server" dialog, reusing `show_credentials`'s
        // own shape under its own id, per this task's own bullet.
        Dialog::RemoteCredentials {
            server_addr,
            user,
            password,
            error,
            ..
        } => {
            let message = remote_credentials_message(server_addr);
            show_credentials(
                ctx,
                CredentialsParams {
                    id_base: "remote_credentials_dialog",
                    message: &message,
                },
                user,
                password,
                error.as_deref(),
                just_opened,
                palette,
            )
        }
        // F41.4's two host-key dialogs (new UI work, T198).
        Dialog::HostKey { server, kind, .. } => {
            show_host_key(ctx, server, kind, just_opened, palette)
        }
        // F45.3/F45.4 (T236): replaces T235's interim `None` arm now that
        // Alt+F5 (`ui/keys.rs::map_key`) can actually reach this dialog.
        Dialog::Pack {
            sources,
            folder_shown,
            name,
            level,
            error,
            ..
        } => show_pack(
            ctx,
            PackDialogParams {
                sources,
                folder_shown,
                error: error.as_deref(),
                just_opened,
            },
            name,
            level,
            palette,
        ),
        // F49.3/F49.4 (T250): replaces T249's interim `None` arm now that
        // Num+/Num- (`ui/keys.rs::map_key`) can actually reach this dialog.
        Dialog::MarkGroup { mark, text } => show_mark_group(ctx, *mark, text, just_opened, palette),
    }
}

/// [`HostKeyPrompt::New`]'s one-sentence message, as a `LayoutJob` whose
/// fingerprint substring is painted in a monospace font (T198, ux-review
/// round 1 MAJOR - see [`show_host_key`]'s own doc comment for why) while
/// the rest stays in the dialog's ordinary body font. The three pieces come
/// from `crate::app::host_key_unknown_message_parts`, so concatenating them
/// (which is exactly what happens here, just in a `LayoutJob`'s shared
/// `text` buffer instead of a `String`) gives the same text
/// `host_key_unknown_message`'s own plain-`String` version returns - a
/// headless test can still find the whole sentence as one painted
/// `Shape::Text` (`galley.job.text`), unaffected by the per-section font
/// change. Every section's `color` is `Color32::PLACEHOLDER`, the same
/// sentinel a plain `ui.label(&str)` resolves under the hood
/// (`egui::WidgetText::into_layout_job`'s `Text` arm) - so this paints in
/// exactly the same colour an unstyled label would, in every theme.
fn host_key_unknown_job(
    ui: &egui::Ui,
    server: &ServerKey,
    info: &HostKeyInfo,
) -> egui::text::LayoutJob {
    let (prefix, fingerprint, suffix) = host_key_unknown_message_parts(server, info);
    let body_font = egui::TextStyle::Body.resolve(ui.style());
    let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &prefix,
        0.0,
        egui::TextFormat {
            font_id: body_font.clone(),
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job.append(
        &fingerprint,
        0.0,
        egui::TextFormat {
            font_id: mono_font,
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job.append(
        &suffix,
        0.0,
        egui::TextFormat {
            font_id: body_font,
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job
}

/// One row of [`HostKeyPrompt::Changed`]'s `Trusted key:`/`Key now offered:`
/// pair (T198, ux-review round 2 MAJOR - both the ux-reviewer and the code
/// reviewer independently found the same root cause): `label` at a fixed
/// `label_width` (the wider of the two labels' own measured widths, passed
/// in by the caller so both rows share one value, rather than each row
/// measuring only its own label - that is exactly what kept the two values'
/// left edges aligned with the round 1 `egui::Grid` this replaces), then the
/// `ED25519 SHA256:...`-shaped `value` in a monospace
/// [`egui::Label::wrap`]ping label that takes whatever width is left in the
/// row.
///
/// The `egui::Grid` this replaces sized its value column to fit its
/// longest cell, with no wrapping at all and no respect for
/// `set_modal_width_bounds_with_cap`'s own 480pt reading-width cap, because
/// a `Grid` column's width comes from its cells' own intrinsic desired
/// width, not from the `Ui`'s `max_width`. A long `key_type` (SSH key types
/// are not a fixed-width enum - `known_hosts.rs`'s own on-disk format uses
/// OpenSSH's own names verbatim, e.g. `ecdsa-sha2-nistp256`) could then make
/// the whole dialog wider than the window at the app's real minimum size
/// (626x322, `min_inner_size_floor`), cutting off the very fingerprint text
/// and buttons this security dialog exists to let the user check. A plain
/// `ui.horizontal` row has no such column-sizing step - the value label's
/// own wrap width is simply `ui.available_width()` at the point it is
/// built, which already reflects the modal's real (possibly capped) width,
/// so it wraps instead of overflowing.
fn host_key_fingerprint_row(
    ui: &mut egui::Ui,
    label: &str,
    info: &HostKeyInfo,
    label_width: f32,
    row_height: f32,
) {
    ui.horizontal(|ui| {
        // `add_sized` centres its content, which would leave the shorter
        // label indented relative to the longer one; painting it directly
        // into an exact-size, left-aligned allocation keeps both labels'
        // text starting at the same left edge regardless of their own
        // width, while still reserving exactly `label_width` so the value
        // column after it stays aligned between the two rows.
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(label_width, row_height), egui::Sense::hover());
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
        );
        ui.add(
            egui::Label::new(egui::RichText::new(host_key_fingerprint_value(info)).monospace())
                .wrap(),
        );
    });
}

/// F41.4's two host-key dialogs (`Dialog::HostKey`, T198): `kind` picks
/// between `Unknown server` (a server never seen before,
/// [`HostKeyPrompt::New`]) and `Warning: server key changed` (a known host
/// offering a different key, [`HostKeyPrompt::Changed`]) - different title,
/// body and buttons, but the same modal id/mechanics (forced-resize focus
/// recovery, [`DialogButtons`] registration under [`main_dialog_scope`])
/// every other dialog in this file shares, so Tab/Shift+Tab move focus
/// between the two buttons and `ui/mod.rs::handle_keyboard` maps Enter to
/// whichever one is actually focused (F32).
///
/// Each variant's *default* (focused-on-open) button is given focus the same
/// before-and-after-build way [`confirm_modal_with_yes_id`]/
/// [`show_confirm_exit_with_ids`] already do for Yes/No: `New`'s is `Trust
/// and connect` (F41.4: "default; Enter"), built first; `Changed`'s is
/// `Cancel` (F41.4: "the default: Enter and Esc both cancel"), also built
/// first, so Tab from it lands on `Replace the key and connect` (F41.4/T198:
/// "Tab reaches the replace button"). `ui/mod.rs::resolve_dialog_enter`'s own
/// unconditional "nothing focused -> cancel" fallback for `Changed` stays in
/// place as a second line of defence (e.g. a forced-resize frame that
/// couldn't restore focus), but with Cancel actually focused from the first
/// visible frame on, that fallback is no longer the only thing making Enter
/// cancel here.
///
/// Both "Trust and connect" and "Replace the key and connect" are registered
/// as [`DialogButton::Ok`] (the single affirmative action, same "OK-shaped"
/// role `ui/mod.rs::resolve_dialog_enter`'s own doc comment already uses to
/// describe this dialog's non-`Changed` default) rather than `Yes`; either
/// maps to [`DialogOutcome::Confirm`] (`DialogButton::outcome`), so nothing
/// behavioural depends on the choice.
///
/// ux-review fixes:
/// - **MAJOR (fingerprint legibility, round 1).** A proportional font at two
///   different horizontal offsets (the `Trusted key:`/`Key now offered:`
///   labels have different widths) made the two fingerprints hard to
///   compare character-by-character, and a proportional font also renders
///   lowercase `l` and capital `I` almost identically - both matter here
///   because a misread could mean accepting a MITM'd key. `Changed` now
///   lays each row out as a label at a shared fixed width (the wider of the
///   two labels', so both values still start at a common left edge) followed
///   by the `ED25519 SHA256:...` value in a monospace font
///   ([`host_key_fingerprint_row`]/[`host_key_fingerprint_value`]). `New`'s
///   own sentence gets the matching treatment for its one fingerprint, via
///   a manually-built `egui::text::LayoutJob` with just that substring in a
///   monospace section ([`crate::app::host_key_unknown_message_parts`]) -
///   the sentence's own text is unchanged, only its fingerprint's font.
/// - **MAJOR (value wrapping, round 2 - both reviewers independently found
///   the same root cause).** Round 1's fix used an `egui::Grid` for
///   `Changed`'s two rows, which sized its value column to fit its longest
///   cell with no wrapping at all, ignoring
///   [`set_modal_width_bounds_with_cap`]'s own reading-width cap below (a
///   `Grid` column's width is driven by its cells' intrinsic desired width,
///   not the `Ui`'s `max_width`). A long `key_type` (SSH key types are not a
///   fixed-width enum - e.g. `ecdsa-sha2-nistp256`) could then make the
///   whole dialog wider than the window at the app's real minimum size,
///   cutting off the very fingerprint text and buttons this security dialog
///   exists to let the user check. [`host_key_fingerprint_row`] replaces the
///   `Grid` with a plain `ui.horizontal` row per key instead, whose value
///   label wraps ([`egui::Label::wrap`]) to whatever width
///   `ui.available_width()` actually leaves after the fixed-width label -
///   which already reflects the modal's real, possibly-capped width, so it
///   wraps instead of overflowing. (Round 1 also made the offered row's
///   value `.strong()`; dropped in round 2 - a MINOR finding that it had no
///   visible effect in this app's `LIGHT` theme, where `strong` and body
///   text share one colour, and the monospace/alignment change already does
///   the actual distinguishing work.)
/// - **MINOR (reading width).** [`set_modal_width_bounds_with_cap`] caps
///   both dialogs at 480 points, rather than [`set_modal_width_bounds`]'s
///   ordinary "whatever fits the window" rule, which let a one-sentence/
///   fingerprint row stretch across almost the whole window at a wide size.
/// - **MINOR (which button is "safe").** Every other two-button dialog in
///   this app (including `New` above) keeps Cancel rightmost, but `Changed`
///   keeps Cancel *first* (so Tab from it reaches Replace, per F41.4's own
///   Tab-order text) - risky for a mouse user who habitually clicks the
///   rightmost button to dismiss. Rather than reorder the buttons (which
///   would contradict that same F41.4 text), `Replace the key and connect`'s
///   own label is painted in `palette.error_text`, so it visually reads as
///   the dangerous action rather than a neutral dismiss; an extra
///   [`DIALOG_BUTTON_GAP`] of space before it also sets it further apart
///   from Cancel than the row's own uniform button spacing would.
fn show_host_key(
    ctx: &egui::Context,
    server: &ServerKey,
    kind: &HostKeyPrompt,
    just_opened: bool,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let id = egui::Id::new("host_key_dialog");
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let mut outcome = None;
    let mut buttons = DialogButtons::default();
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds_with_cap(ui, 320.0, 480.0);
        match kind {
            HostKeyPrompt::New(info) => {
                ui.heading("Unknown server");
                ui.separator();
                ui.label(host_key_unknown_job(ui, server, info));
                dialog_button_row(ui, |ui| {
                    if just_opened {
                        let peeked_trust_id = ui.next_auto_id();
                        ctx.memory_mut(|m| m.request_focus(peeked_trust_id));
                    }
                    let trust_response = ui.button("Trust and connect");
                    if just_opened {
                        trust_response.request_focus();
                    }
                    buttons.push(&trust_response, DialogButton::Ok);
                    if trust_response.clicked() {
                        outcome = Some(DialogOutcome::Confirm);
                    }
                    let cancel_response = ui.button("Cancel");
                    buttons.push(&cancel_response, DialogButton::Cancel);
                    if cancel_response.clicked() {
                        outcome = Some(DialogOutcome::Cancel);
                    }
                });
            }
            HostKeyPrompt::Changed { trusted, offered } => {
                ui.heading("Warning: server key changed");
                ui.separator();
                ui.colored_label(palette.error_text, host_key_changed_error_text(server));
                ui.add_space(4.0);
                const TRUSTED_LABEL: &str = "Trusted key:";
                const OFFERED_LABEL: &str = "Key now offered:";
                let body_font = egui::TextStyle::Body.resolve(ui.style());
                let label_width =
                    crate::ui::panel_view::measure_text(ui, TRUSTED_LABEL, body_font.clone()).max(
                        crate::ui::panel_view::measure_text(ui, OFFERED_LABEL, body_font),
                    );
                let row_height = ui.text_style_height(&egui::TextStyle::Body);
                host_key_fingerprint_row(ui, TRUSTED_LABEL, trusted, label_width, row_height);
                ui.add_space(4.0);
                host_key_fingerprint_row(ui, OFFERED_LABEL, offered, label_width, row_height);
                dialog_button_row(ui, |ui| {
                    if just_opened {
                        let peeked_cancel_id = ui.next_auto_id();
                        ctx.memory_mut(|m| m.request_focus(peeked_cancel_id));
                    }
                    let cancel_response = ui.button("Cancel");
                    if just_opened {
                        cancel_response.request_focus();
                    }
                    buttons.push(&cancel_response, DialogButton::Cancel);
                    if cancel_response.clicked() {
                        outcome = Some(DialogOutcome::Cancel);
                    }
                    ui.add_space(DIALOG_BUTTON_GAP);
                    let replace_response = ui.button(
                        egui::RichText::new("Replace the key and connect")
                            .color(palette.error_text),
                    );
                    buttons.push(&replace_response, DialogButton::Ok);
                    if replace_response.clicked() {
                        outcome = Some(DialogOutcome::Confirm);
                    }
                });
            }
        }
    });
    restore_focus_lost_to_forced_resize(ctx, forced_resize, focused_before, &buttons, &[]);
    buttons.store(ctx, main_dialog_scope());
    outcome
}

/// The F1.11 error dialog: a centered, blocking modal with the message text
/// (in `palette.error_text`, F9.1) and a single OK button that closes it.
fn show_error(ctx: &egui::Context, message: &str, palette: &Palette) -> Option<DialogOutcome> {
    let id = egui::Id::new("error_dialog");
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let mut outcome = None;
    let mut buttons = DialogButtons::default();
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds(ui, 280.0);
        ui.heading("Error");
        ui.separator();
        ui.colored_label(palette.error_text, message);
        dialog_button_row(ui, |ui| {
            let ok_response = ui.button("OK");
            buttons.push(&ok_response, DialogButton::Ok);
            if ok_response.clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
        });
    });
    restore_focus_lost_to_forced_resize(ctx, forced_resize, focused_before, &buttons, &[]);
    buttons.store(ctx, main_dialog_scope());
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
    palette: &Palette,
) -> Option<DialogOutcome> {
    mkdir_with_focus_snapshot(ctx, text, error, active_path, just_opened, palette).0
}

/// Same as [`show_mkdir`], but also returns the field's build-time focus
/// snapshot from [`text_input_modal_with_focus_snapshot`] - see that
/// function's doc comment. `pub(crate)` only so `ui/mod.rs`'s
/// `f7_mkdir_dialog_focuses_immediately_on_a_repeat_open` regression test
/// can call it directly (mirroring `show_mkdir`'s own parameters exactly, so
/// it builds the same widget tree `dialogs::show` would have); `show_mkdir`
/// itself just discards the bool.
pub(crate) fn mkdir_with_focus_snapshot(
    ctx: &egui::Context,
    text: &mut String,
    error: Option<&str>,
    active_path: &std::path::Path,
    just_opened: bool,
    palette: &Palette,
) -> (Option<DialogOutcome>, bool) {
    let prompt = format!("New directory in {}:", active_path.display());
    text_input_modal_with_focus_snapshot(
        ctx,
        TextModalParams {
            id: egui::Id::new("mkdir_dialog"),
            title: "Create directory",
            prompt: &prompt,
            ok_enabled: mkdir_ok_enabled,
            checking: false,
            just_opened,
        },
        text,
        error,
        palette,
    )
}

/// F49.3's Mark/Unmark dialog (`Dialog::MarkGroup`, T250), built on
/// [`text_input_modal`] exactly as [`show_mkdir`] is: `mark` (`true` for
/// Num+, `false` for Num-) picks the title (`Mark files`/`Unmark files`) and
/// the prompt's verb (F49.3). OK is disabled while `text` has no mask left
/// after `NameMask::parse` (F49.4) - the same check `AppState::confirm_dialog`
/// makes on its own `Dialog::MarkGroup` arm, duplicated here only as a
/// `fn(&str) -> bool` predicate (T250's design comment: `ok_enabled = |t|
/// NameMask::parse(t).is_some()`) rather than shared code, since neither side
/// needs the parsed `NameMask` itself. There is no error line (F49.3: "the
/// only invalid input is an empty one, which disables OK").
fn show_mark_group(
    ctx: &egui::Context,
    mark: bool,
    text: &mut String,
    just_opened: bool,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let title = if mark { "Mark files" } else { "Unmark files" };
    let verb = if mark { "Mark" } else { "Unmark" };
    let prompt = format!("{verb} the files whose names match (for example *.jpg;*.png):");
    text_input_modal(
        ctx,
        TextModalParams {
            id: egui::Id::new("mark_group_dialog"),
            title,
            prompt: &prompt,
            ok_enabled: |t| NameMask::parse(t).is_some(),
            checking: false,
            just_opened,
        },
        text,
        None,
        palette,
    )
}

/// [`show_transfer`]'s fixed-per-call parameters, grouped the same way
/// [`TextModalParams`] is (clippy's `too_many_arguments`, with `text` kept
/// as `show_transfer`'s own separate `&mut` parameter since it changes
/// every frame the field is typed into).
struct TransferDialogParams<'a> {
    kind: OpKind,
    sources: &'a [PathBuf],
    error: Option<&'a str>,
    checking: bool,
    just_opened: bool,
}

/// The F3/F4 copy/move confirm dialog (T16): title and prompt from
/// [`transfer_title`]/[`transfer_prompt`] (F3.1/F4.1), `text` bound live to
/// the target field, OK disabled while [`transfer_ok_enabled`] says the
/// field is empty/whitespace, and `error` shown inline when set, with the
/// dialog staying open (F3.4/F4.2). This function only renders the dialog;
/// F3.1's prefill rule lives in `AppState::dispatch`'s `Command::Copy` arm,
/// and `resolve_destination`/`validate`/`submit_job` live in
/// `AppState::confirm_dialog` (both `src/app.rs`, T16).
///
/// `checking` (F41.9, T200) is `Dialog::Transfer`'s own flag for a
/// background `RemoteJob::CheckTarget` in flight: while it's set, a
/// `Checking the target...` line appears under the field in
/// `palette.muted_text` (the same style the panel's own `Reading .../
/// Connecting ...` status lines use), OK is disabled regardless of what
/// [`transfer_ok_enabled`] says, and the text field itself is disabled too -
/// so the checked target can never go stale under the user's own typing
/// while the check is still resolving it. The field regains keyboard focus
/// the moment `checking` goes back to `false` with nothing else focused
/// (review ux MAJOR 1) - `text_input_modal_with_focus_snapshot`'s own doc
/// comment covers that in detail.
fn show_transfer(
    ctx: &egui::Context,
    params: TransferDialogParams,
    text: &mut String,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let TransferDialogParams {
        kind,
        sources,
        error,
        checking,
        just_opened,
    } = params;
    let prompt = transfer_prompt(kind, sources);
    text_input_modal(
        ctx,
        TextModalParams {
            id: egui::Id::new("transfer_dialog"),
            title: transfer_title(kind),
            prompt: &prompt,
            ok_enabled: transfer_ok_enabled,
            checking,
            just_opened,
        },
        text,
        error,
        palette,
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
    /// Computed from the field's own text, but only *after*
    /// `TextEdit::show` has applied this frame's edits to it (T150, Finding
    /// 49) - see [`text_input_modal_with_focus_snapshot`]'s call site below.
    /// Taking a plain `fn(&str) -> bool` rather than a pre-computed `bool`
    /// is what makes that ordering possible: the caller no longer reads
    /// `text` itself before handing it off.
    ok_enabled: fn(&str) -> bool,
    /// F41.9/T200: `Dialog::Transfer`'s own "a background check is in
    /// flight" flag - `false` for every other text-input dialog
    /// (`Dialog::MkDir`), which has no such state. While `true`, this
    /// overrides `ok_enabled` (OK is disabled regardless of what it would
    /// otherwise say) and disables the text field itself, and a `Checking
    /// the target...` line appears under the field in `palette.muted_text`.
    checking: bool,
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
/// writing a select-all `egui::text_edit::TextEditState` **both before and
/// after** `TextEdit::show` runs below.
///
/// A single request either only-before or only-after each covers one of two
/// cases but regresses the other - this function does both so both are
/// covered at once:
///
/// - **First-ever open** of a given dialog id: `egui` always shows a
///   brand-new `egui::Area`/`egui::Modal` id's very first frame as a
///   disabled, invisible "sizing pass" (see `egui::containers::area`'s
///   `Prepared::sizing_pass`/`begin()` - `AreaState::load` finds nothing for
///   this modal's id the first time it's ever shown, so `sizing_pass = true`
///   and the content `Ui` is built with `enabled = false`), so egui can
///   learn its size before ever showing/positioning it for real. If focus is
///   requested *before* the field is built, `egui::Context::create_widget`
///   (called by `TextEdit::show` while registering the field) sees
///   `w.enabled == false` this frame and immediately surrenders whatever
///   focus was just requested, as part of its normal "a disabled/
///   non-interactive widget can't hold focus" bookkeeping - so a pre-build
///   request alone never actually sticks on a first-ever open. The
///   post-build request (via the returned `Response`, after
///   `TextEdit::show` has already registered the field) sidesteps this:
///   nothing else touches this field's focus for the rest of this pass, so
///   it survives into the *next* frame - the first frame the modal is
///   actually enabled and visible (egui requests a repaint to get past a
///   sizing pass promptly, so this is imperceptible) - already focused.
/// - **Repeat open** of a dialog id `egui` has already shown once before:
///   its size is cached (`AreaState`), so this open's very first frame
///   skips the sizing pass and is enabled/visible immediately - there is no
///   second, "actually visible" frame for a post-build-only request to have
///   already taken effect by; the field would render this one visible frame
///   unfocused (and the selection unset), correcting itself only on frame 2.
///   A pre-build request (issued before the field is built, while the frame
///   is not disabled) sticks immediately and renders focused/selected from
///   this first visible frame onward.
///
/// Both together mean: on a first-ever open, the pre-build request is
/// surrendered as above but the post-build one still lands and survives to
/// the next (first visible) frame; on a repeat open, the pre-build request
/// sticks immediately and the post-build one re-confirms the same state a
/// moment later - so every open of every dialog ends up focused and
/// selected no later than its first actually-visible frame. This one
/// function is what lets any future text-input dialog (F3.1/F4.1's
/// `Dialog::Transfer`, T16/T18) reuse the same modal/field/error/select-all
/// mechanics without rebuilding them.
fn text_input_modal(
    ctx: &egui::Context,
    params: TextModalParams,
    text: &mut String,
    error: Option<&str>,
    palette: &Palette,
) -> Option<DialogOutcome> {
    text_input_modal_with_focus_snapshot(ctx, params, text, error, palette).0
}

/// Same as [`text_input_modal`], but also returns whether the field's own
/// `Response` already reported `has_focus()` at the moment `TextEdit::show`
/// built it - i.e. *before* the post-build `request_focus` call below runs.
/// This is what the field's own rendering this frame (cursor/selection
/// highlight) was actually based on, unlike `ctx.memory(|m|
/// m.has_focus(field_id))` checked once the whole frame is done, which is
/// `true` either way by then and so can't tell a fixed repeat-open apart
/// from a regressed one. `pub(crate)` only so `ui/mod.rs`'s
/// `f7_mkdir_dialog_focuses_immediately_on_a_repeat_open` regression test
/// can assert against it (via [`mkdir_with_focus_snapshot`], which doesn't
/// need to expose the private [`TextModalParams`] this function takes);
/// `text_input_modal` itself just discards the bool.
fn text_input_modal_with_focus_snapshot(
    ctx: &egui::Context,
    params: TextModalParams,
    text: &mut String,
    error: Option<&str>,
    palette: &Palette,
) -> (Option<DialogOutcome>, bool) {
    let TextModalParams {
        id,
        title,
        prompt,
        ok_enabled,
        checking,
        just_opened,
    } = params;
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let mut outcome = None;
    let mut focused_at_build = false;
    let mut buttons = DialogButtons::default();
    let field_id = id.with("text_field");
    // Review ux MAJOR 1: `checking` (F41.9/T200) disables this field via
    // `add_enabled_ui` below, and egui clears focus from a disabled widget
    // - so once a failed check re-enables it, nothing gives the field
    // focus back on its own, leaving a keyboard user stuck needing to Tab
    // or click back in (worse than this same dialog's own local-error
    // path, which never loses focus at all). Detected here, from the
    // *previous* frame's own `checking` value (persisted in `ctx.data`,
    // keyed on `field_id` so it can never collide with another dialog's),
    // rather than from `Dialog::Transfer` itself, which has no "previous
    // frame" of its own to compare against.
    let was_checking = ctx.data_mut(|d| {
        let key = field_id.with("was_checking");
        let was = d.get_temp::<bool>(key).unwrap_or(false);
        d.insert_temp(key, checking);
        was
    });
    let checking_just_ended = was_checking && !checking;
    if just_opened {
        // See this function's doc comment for why this (also) happens
        // *before* `TextEdit::show` builds the field, not only after -
        // this is the repeat-open half of that fix.
        ctx.memory_mut(|m| m.request_focus(field_id));
        store_select_all(ctx, field_id, text);
    }
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds(ui, 320.0);
        ui.heading(title);
        ui.separator();
        if !prompt.is_empty() {
            ui.label(prompt);
        }

        // T54 (5.7, Q59 revised): scoped to this field alone, so its
        // pre-selected text (F2.1/F3.1's "fully selected") reads like the
        // panel's own cursor row instead of egui's low-contrast base pair -
        // not app-wide (`set_text_field_selection`'s own doc comment). The
        // scope's return value becomes `response` below, unchanged.
        let response = ui
            .add_enabled_ui(!checking, |ui| {
                ui.scope(|ui| {
                    set_text_field_selection(ui.visuals_mut(), palette);
                    egui::TextEdit::singleline(text).id(field_id).show(ui)
                })
                .inner
            })
            .inner;
        focused_at_build = response.response.has_focus();
        if just_opened {
            // See this function's doc comment for why this (also) happens
            // *after* `TextEdit::show` - this is the first-ever-open half
            // of that fix.
            response.response.request_focus();
            store_select_all(ctx, field_id, text);
        } else if checking_just_ended && ctx.memory(|m| m.focused()).is_none() {
            // Review ux MAJOR 1: only when nothing is currently focused -
            // a user who deliberately tabbed to Cancel while the check was
            // running stays right there, exactly as if they had tabbed
            // away from any other dialog's field.
            response.response.request_focus();
            store_select_all(ctx, field_id, text);
        }

        // F41.9/T200: `Dialog::Transfer`'s own background-check status,
        // shown in the same `muted_text` style the panel's "Reading .../
        // Connecting ..." status lines already use, and `error` (F2.6/
        // F3.4/F4.2), share one slot (review ux MINOR 1) reserved to at
        // least one line tall (`set_min_height`, never clipped - a longer,
        // wrapped `error` message still grows it) - so OK/Cancel never
        // jump down the moment `checking` starts (or a `Dialog::MkDir`'s
        // own `error` first appears), which could otherwise land a second,
        // unintended click meant for the button's old position onto
        // whatever now sits there instead. `checking` is always `false`
        // for `Dialog::MkDir`, so this is a no-op shift there.
        ui.add_space(4.0);
        let line_height = ui.text_style_height(&egui::TextStyle::Body);
        ui.scope(|ui| {
            ui.set_min_height(line_height);
            if checking {
                ui.colored_label(palette.muted_text, "Checking the target...");
            } else if let Some(message) = error {
                ui.colored_label(palette.error_text, message);
            }
        });

        // T150 (F32, Finding 49): read *after* `TextEdit::show` above has
        // already applied this frame's edits to `text`, not before - so a
        // same-batch `[name, Tab, Enter]` on a till-now-empty field builds
        // OK already enabled, and egui's own Tab traversal (which only
        // visits enabled widgets) can land on it instead of skipping
        // straight to Cancel.
        //
        // F41.9/T200: `checking` overrides `ok_enabled` regardless of what
        // it says - OK stays disabled for the whole time the background
        // check is in flight.
        let ok_enabled = ok_enabled(text) && !checking;
        dialog_button_row(ui, |ui| {
            let ok_response = ui.add_enabled(ok_enabled, egui::Button::new("OK"));
            buttons.push(&ok_response, DialogButton::Ok);
            if ok_response.clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
            let cancel_response = ui.button("Cancel");
            buttons.push(&cancel_response, DialogButton::Cancel);
            if cancel_response.clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    restore_focus_lost_to_forced_resize(ctx, forced_resize, focused_before, &buttons, &[field_id]);
    buttons.store(ctx, main_dialog_scope());
    (outcome, focused_at_build)
}

/// Writes a select-all `egui::text_edit::TextEditState` for the field
/// `field_id`, covering the whole of `text` (F2.1/F3.1: "fully selected").
/// Shared by both the pre-build and post-build calls in
/// [`text_input_modal`] (see its doc comment for why both exist) so the
/// select-all range is only computed in one place. `pub(crate)` so
/// `ui/find_view.rs::show_content` (F50.3's "the mask field has the
/// keyboard focus with its whole text selected") can reuse the exact same
/// technique instead of duplicating it.
pub(crate) fn store_select_all(ctx: &egui::Context, field_id: egui::Id, text: &str) {
    let mut state = egui::text_edit::TextEditState::load(ctx, field_id).unwrap_or_default();
    let select_all = egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(text.chars().count()),
    );
    state.cursor.set_char_range(Some(select_all));
    state.store(ctx, field_id);
}

/// The F5 delete confirm dialog (T20): title "Delete", `message` (already
/// computed once by `AppState::dispatch`'s `Command::Delete` arm from the
/// cursor/marked entry's `EntryKind` - see `Dialog::ConfirmDelete`'s doc
/// comment - never recomputed from the filesystem here), and
/// [`confirm_modal`]'s Yes/No/Cancel buttons - Yes submits the delete job
/// (`AppState::confirm_dialog`'s `Dialog::ConfirmDelete` arm), No/Cancel/Esc
/// close the dialog with nothing deleted (F5.2, via
/// `AppState::cancel_dialog`, which `ui/mod.rs` calls for any
/// [`DialogOutcome::Cancel`], the same as every other dialog). Yes is still
/// the button focused when the dialog opens (F32.3, unchanged from before
/// F32), but - unlike before F32 - Tab and Shift+Tab can now move that focus
/// to No or Cancel and back (`confirm_modal`'s own doc comment), and Enter
/// then follows wherever focus actually is: `ui/mod.rs::handle_keyboard`
/// reads the focused button's own role (via `dialogs::focused_button`) and
/// maps Enter to *that* button's outcome, not unconditionally to "confirm" -
/// so Tab to "No", Enter now correctly keeps the file (F32.4, F32.9).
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
/// is given keyboard focus *both before and after* it is built - the same
/// before-and-after `request_focus` approach [`text_input_modal`] uses for
/// its own field (see that function's doc comment for the full explanation
/// of why either one alone isn't enough). In short: a brand-new modal id's
/// first-ever-open frame is an egui-internal disabled "sizing pass", and a
/// `request_focus` issued *before* the widget registers itself is silently
/// reverted by egui that same frame - so the post-build request (via Yes's
/// own `Response`) is what makes a first-ever open end up focused, by the
/// very next frame (the first one the modal is actually shown on), before
/// the user can see it. But a *repeat* open of the same modal id skips that
/// sizing pass (`egui` has already cached its size) and is visible
/// immediately on this very frame - with only a post-build request, that
/// first visible frame would render Yes unfocused, correcting itself only
/// on the frame after. The pre-build request (via `ui.next_auto_id()`,
/// peeking the id Yes's own `id = ui.next_auto_id()` will use, before it's
/// built) covers exactly that case, since a frame that isn't disabled has
/// nothing left to revert it.
///
/// **F32 (dialog focus):** once opened focused on Yes, Tab and Shift+Tab can
/// now move that focus to No, Cancel and back - this function no longer
/// cancels egui's own Tab traversal the way it used to (there is nothing
/// left here that blocks it; see `ui/dialogs.rs`'s module-level 5.18 "Dialog
/// focus" notes and `main_dialog_scope`/`focused_button`). Enter follows
/// focus rather than always meaning "confirm": every button built above is
/// registered (via [`DialogButtons::push`]) and stored under
/// [`main_dialog_scope`], and `ui/mod.rs::handle_keyboard` reads whichever
/// one is actually focused to decide what Enter does, falling back to "Yes"
/// only while nothing registered here has focus (e.g. a frame before this
/// dialog has ever been focused at all). So Tab onto "No", Enter now
/// correctly does not delete (F32.4, F32.9) - unlike before F32, when Enter
/// always meant "confirm" regardless of where Tab had been blocked from
/// reaching.
pub fn confirm_modal(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    message: &str,
    just_opened: bool,
) -> Option<DialogOutcome> {
    confirm_modal_with_yes_id(ctx, id, title, message, just_opened).0
}

/// Same as [`confirm_modal`], but also returns the Yes button's `egui::Id`
/// (captured from its own `Response`, the same way `outcome` is already
/// captured via a `let mut` set inside the modal's closure) and whether that
/// `Response` already reported `has_focus()` at the moment it was built -
/// i.e. *before* the post-build `request_focus` call below runs, which is
/// what Yes's own rendering (its focus ring) this frame was actually based
/// on, unlike `ctx.memory(|m| m.has_focus(yes_id))` checked once the whole
/// frame is done (see [`text_input_modal_with_focus_snapshot`]'s doc comment
/// for why that distinction matters for a repeat open specifically).
/// `confirm_modal` itself just discards both; this is `pub(crate)` only so
/// `ui/mod.rs`'s dialog focus regression tests can assert against them
/// directly - `has_focus(yes_id)` so focus is checked against Yes
/// specifically rather than merely "something is focused" (which would
/// also, wrongly, pass if focus landed on No or Cancel by mistake), and the
/// build-time snapshot for the repeat-open case.
pub(crate) fn confirm_modal_with_yes_id(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    message: &str,
    just_opened: bool,
) -> (Option<DialogOutcome>, egui::Id, bool) {
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let mut outcome = None;
    let mut yes_id = id;
    let mut focused_at_build = false;
    let mut buttons = DialogButtons::default();
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds(ui, 320.0);
        ui.heading(title);
        ui.separator();
        ui.label(message);
        dialog_button_row(ui, |ui| {
            if just_opened {
                // See this function's doc comment for why this (also)
                // happens *before* the button is built - this is the
                // repeat-open half of that fix. `ui.next_auto_id()` only
                // peeks the id the *next* widget built in this `Ui` will get
                // (`egui::widgets::Button`'s own `id = ui.next_auto_id()`),
                // without consuming it, so this is exactly the id "Yes"
                // gets a few lines down.
                let peeked_yes_id = ui.next_auto_id();
                ctx.memory_mut(|m| m.request_focus(peeked_yes_id));
            }
            let yes_response = ui.button("Yes");
            yes_id = yes_response.id;
            focused_at_build = yes_response.has_focus();
            if just_opened {
                // See this function's doc comment for why this (also)
                // happens *after* the button is built - this is the
                // first-ever-open half of that fix.
                yes_response.request_focus();
            }
            buttons.push(&yes_response, DialogButton::Yes);
            if yes_response.clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
            let no_response = ui.button("No");
            buttons.push(&no_response, DialogButton::No);
            if no_response.clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
            let cancel_response = ui.button("Cancel");
            buttons.push(&cancel_response, DialogButton::Cancel);
            if cancel_response.clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    restore_focus_lost_to_forced_resize(ctx, forced_resize, focused_before, &buttons, &[]);
    buttons.store(ctx, main_dialog_scope());
    (outcome, yes_id, focused_at_build)
}

/// F17.2/F17.3's close confirmation (T41): title `Close`, the message from
/// [`confirm_exit_message`], a `Don't ask again` checkbox (F17.6) shown only
/// while `in_progress` is `false` - F17.2's dialog "has no don't ask again
/// option" - bound live to `dont_ask` the same way `Dialog::MkDir`'s text
/// field binds live to `text` (`AppState::confirm_dialog`'s `ConfirmExit` arm
/// is what actually reads it, on Yes), and Yes/No buttons. Unlike
/// [`confirm_modal`], there is no Cancel button (F17.2/F17.3 both only ever
/// show Yes and No) and the default/focused button depends on `in_progress`
/// (F17.5) rather than always being Yes: No while an operation is in
/// progress, Yes otherwise - given keyboard focus with the same
/// before-and-after `request_focus` technique [`confirm_modal_with_yes_id`]
/// uses for Yes, applied to whichever button is this dialog's own default.
///
/// **F32 (dialog focus):** that focus is only where it starts, not where
/// Tab/Shift+Tab must keep it - both can now move it to the other button and
/// back (`confirm_modal`'s own doc comment explains why in full for the
/// sibling Yes/No/Cancel modal; the same reasoning applies here). Enter
/// follows whichever button is actually focused: both are registered (via
/// [`DialogButtons::push`]) and stored under [`main_dialog_scope`], and
/// `ui/mod.rs::handle_keyboard` reads that to decide what Enter does, only
/// falling back to `in_progress`'s own default (`AppState::cancel_dialog`
/// for `in_progress: true`, `confirm_dialog` otherwise) while nothing
/// registered here has focus. `AppState::confirm_dialog`/`cancel_dialog`
/// (not this function) decide what Yes/No actually do (5.4 "Close handling"
/// step 3).
fn show_confirm_exit(
    ctx: &egui::Context,
    in_progress: bool,
    dont_ask: &mut bool,
    just_opened: bool,
) -> Option<DialogOutcome> {
    show_confirm_exit_with_ids(ctx, in_progress, dont_ask, just_opened).0
}

/// Same as [`show_confirm_exit`], but also returns the Yes and No buttons'
/// `egui::Id`s (captured from their own `Response`s, the same way `outcome`
/// is already captured via a `let mut` set inside the modal's closure) -
/// `pub(crate)` only so `ui/mod.rs`'s close-confirmation focus regression
/// tests can assert `ctx.memory(|m| m.focused())` against the specific
/// button F17.5 says should be focused (Yes when nothing is in progress, No
/// when it is), rather than merely "something is focused". `show_confirm_exit`
/// itself just discards both ids.
pub(crate) fn show_confirm_exit_with_ids(
    ctx: &egui::Context,
    in_progress: bool,
    dont_ask: &mut bool,
    just_opened: bool,
) -> (Option<DialogOutcome>, egui::Id, egui::Id) {
    let id = egui::Id::new("confirm_exit_dialog");
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let message = confirm_exit_message(in_progress);
    let mut outcome = None;
    let mut yes_id = id.with("yes");
    let mut no_id = id.with("no");
    // The checkbox below has no explicit `.id()` (an auto id, like Yes/No),
    // so unlike `field_id` in `text_input_modal_with_focus_snapshot`, its id
    // is only known once built - captured here for
    // `restore_focus_lost_to_forced_resize`'s own `extra_ids`, the same way
    // `yes_id`/`no_id` are captured from their own `Response`s below.
    let mut checkbox_id = None;
    let mut buttons = DialogButtons::default();
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds(ui, 320.0);
        ui.heading("Close");
        ui.separator();
        ui.label(message);
        // F17.2: "It has no 'don't ask again' option" - only F17.3's dialog
        // (nothing in progress) offers it.
        if !in_progress {
            ui.add_space(4.0);
            let checkbox_response = ui.checkbox(dont_ask, "Don't ask again");
            checkbox_id = Some(checkbox_response.id);
        }
        dialog_button_row(ui, |ui| {
            // F17.5: the default/focused button is No while an operation is
            // in progress, Yes otherwise. `ui.next_auto_id()` only peeks the
            // id the *next* widget built in this `Ui` will get (see
            // `confirm_modal_with_yes_id`'s doc comment), so each pre-build
            // peek below has to happen immediately before the button it's
            // actually for is built, not both up front - Yes is built first,
            // so its own peek comes first; No's peek then comes right before
            // No, after Yes already exists.
            if just_opened && !in_progress {
                let peeked_yes_id = ui.next_auto_id();
                ctx.memory_mut(|m| m.request_focus(peeked_yes_id));
            }
            let yes_response = ui.button("Yes");
            yes_id = yes_response.id;
            if just_opened && !in_progress {
                // See this function's doc comment for why this (also)
                // happens *after* the button is built - the first-ever-open
                // half of the fix `confirm_modal_with_yes_id` documents in
                // full.
                yes_response.request_focus();
            }
            buttons.push(&yes_response, DialogButton::Yes);
            if yes_response.clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
            if just_opened && in_progress {
                let peeked_no_id = ui.next_auto_id();
                ctx.memory_mut(|m| m.request_focus(peeked_no_id));
            }
            let no_response = ui.button("No");
            no_id = no_response.id;
            if just_opened && in_progress {
                no_response.request_focus();
            }
            buttons.push(&no_response, DialogButton::No);
            if no_response.clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    let extra_ids: Vec<egui::Id> = checkbox_id.into_iter().collect();
    restore_focus_lost_to_forced_resize(ctx, forced_resize, focused_before, &buttons, &extra_ids);
    buttons.store(ctx, main_dialog_scope());
    (outcome, yes_id, no_id)
}

/// F23.5's "Connect to server" dialog: title, `message` (the share/server
/// text a caller already built - [`credentials_message`] for
/// `Dialog::Credentials`, `remote_credentials_message` for
/// `Dialog::RemoteCredentials`, F41.5), a `User name:` field, a `Password:`
/// field (`egui::TextEdit::password`, F23.5's "shows each character as a
/// bullet"), an inline error line in `palette.error_text` when `error` is
/// `Some` (F23.5's "The user name or password was not accepted..." line),
/// and OK (disabled while the user name is blank,
/// [`credentials_ok_enabled`])/Cancel.
///
/// T198 (F41.5): `Dialog::RemoteCredentials` "reuses `show_credentials` with
/// F41.5's text" verbatim (its own task bullet) - `id_base` is what makes
/// that reuse safe despite the two dialogs never sharing one `egui::Id`
/// scope: `Dialog::Credentials` passes `"credentials_dialog"` (unchanged from
/// before this parameter existed) and `Dialog::RemoteCredentials` passes
/// `"remote_credentials_dialog"`, so a `RemoteCredentials` dialog opening
/// right after a `Credentials` one closed (or vice versa) starts with no
/// cached `AreaState`/focus of its own to confuse with the other's.
///
/// T70 brings this up to the same standard as [`text_input_modal`]'s own
/// field, in three ways (all deferred by T68's own doc comment, which this
/// replaces):
///
/// - **Focus on first open.** F23.5: "Focus starts in `User name:` when it
///   is empty, and otherwise in `Password:`" - `target_field_id` picks which
///   one. Like [`text_input_modal_with_focus_snapshot`], that field is given
///   focus **both before and after** it is built, on the frame `just_opened`
///   is true: a pre-build request (before either field exists this frame)
///   is what makes a *repeat* open of this dialog's always-reused
///   `"credentials_dialog"` modal id - which skips egui's disabled "sizing
///   pass" - focused on its first visible frame; a post-build request
///   (via the target field's own `Response`) is what survives into the
///   *next* frame on this dialog's first-ever open, which egui shows as a
///   disabled sizing pass that silently drops any focus requested before the
///   field was ever registered. See that function's doc comment for the
///   full mechanism; both halves are needed for either case to always end up
///   focused by its first actually-visible frame.
/// - **Password focus after a failed retry.** Giving `Password:` its own
///   stable `.id()` (`password_field_id`, alongside the existing
///   `user_field_id`) is what lets `target_field_id` point at it at all when
///   `user` is already filled in (a retry, F23.5's "Refused again: the
///   dialog opens again with the user name kept, an empty password") -
///   without one, a field built with no explicit id can't be the target of
///   a `request_focus` issued before it exists.
/// - **Selection colours.** Both fields are now built inside their own
///   `ui.scope`/`set_text_field_selection` (T54, 5.7, Q59 revised), the same
///   scoped-to-just-this-field pattern every other dialog's text field
///   already uses, so a selection made in either reads with the theme's
///   `cursor_text`/`cursor_background` instead of egui's low-contrast base
///   pair.
fn show_credentials(
    ctx: &egui::Context,
    params: CredentialsParams,
    user: &mut String,
    password: &mut String,
    error: Option<&str>,
    just_opened: bool,
    palette: &Palette,
) -> Option<DialogOutcome> {
    credentials_with_focus_snapshot(ctx, params, user, password, error, just_opened, palette).0
}

/// The fixed, per-call-site parameters [`show_credentials`]/[`credentials_
/// with_focus_snapshot`] need, grouped into one struct so the function
/// itself stays under clippy's `too_many_arguments` limit while still
/// taking `user`/`password`/`error` as their own parameters (they are
/// live-bound to the dialog's own fields, unlike `id_base`/`message`, which
/// a caller computes once per call) - the same split [`TextModalParams`]
/// already uses for [`text_input_modal`]. `id_base` is what lets
/// `Dialog::Credentials` and `Dialog::RemoteCredentials` (T198, F41.5) share
/// this one rendering function without sharing one `egui::Id` scope (see
/// [`show_credentials`]'s own doc comment); `message` is each dialog's own
/// already-built text (`credentials_message`/`remote_credentials_message`).
pub(crate) struct CredentialsParams<'a> {
    id_base: &'a str,
    message: &'a str,
}

/// Same as [`show_credentials`], but also returns whether the User name and
/// Password fields' own `Response`s already reported `has_focus()` at the
/// moment [`egui::TextEdit::show`] built each of them - i.e. *before* the
/// post-build `request_focus` call below runs - the same build-time
/// "what was this field's own rendering actually based on" snapshot
/// [`text_input_modal_with_focus_snapshot`] returns for its one field, here
/// for both. `pub(crate)` only so `ui/mod.rs`'s credentials focus regression
/// tests can assert against it (checking memory *after* the whole frame
/// completes can't tell a fixed repeat-open apart from a regressed one: a
/// post-build-only request still leaves memory reporting focused by the end
/// of that same frame either way - see
/// [`text_input_modal_with_focus_snapshot`]'s own doc comment); `show_credentials`
/// itself just discards both.
pub(crate) fn credentials_with_focus_snapshot(
    ctx: &egui::Context,
    params: CredentialsParams,
    user: &mut String,
    password: &mut String,
    error: Option<&str>,
    just_opened: bool,
    palette: &Palette,
) -> (Option<DialogOutcome>, bool, bool) {
    let CredentialsParams { id_base, message } = params;
    let id = egui::Id::new(id_base);
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let user_field_id = id.with("user");
    let password_field_id = id.with("password");
    // F23.5: "Focus starts in `User name:` when it is empty, and otherwise
    // in `Password:`".
    let target_field_id = if user.is_empty() {
        user_field_id
    } else {
        password_field_id
    };
    if just_opened {
        // Repeat-open half of the fix - see this function's own doc comment.
        ctx.memory_mut(|m| m.request_focus(target_field_id));
    }
    let mut outcome = None;
    let mut user_focused_at_build = false;
    let mut password_focused_at_build = false;
    let mut buttons = DialogButtons::default();
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds(ui, 320.0);
        ui.heading("Connect to server");
        ui.separator();
        ui.label(message);
        ui.add_space(4.0);
        ui.label("User name:");
        let user_response = ui
            .scope(|ui| {
                set_text_field_selection(ui.visuals_mut(), palette);
                ui.add(egui::TextEdit::singleline(user).id(user_field_id))
            })
            .inner;
        user_focused_at_build = user_response.has_focus();
        if just_opened && target_field_id == user_field_id {
            // First-ever-open half of the fix - see this function's own
            // doc comment.
            user_response.request_focus();
        }
        // T150 (F32, Finding 49): read `user` only after the field above has
        // already applied this frame's edits to it, not before - see
        // `text_input_modal_with_focus_snapshot`'s matching fix for why
        // (reading it any earlier builds OK stale-disabled, so egui's own
        // Tab traversal skips it even on a batch that fills the field in).
        let ok_enabled = credentials_ok_enabled(user);
        ui.add_space(4.0);
        ui.label("Password:");
        let password_response = ui
            .scope(|ui| {
                set_text_field_selection(ui.visuals_mut(), palette);
                ui.add(
                    egui::TextEdit::singleline(password)
                        .id(password_field_id)
                        .password(true),
                )
            })
            .inner;
        password_focused_at_build = password_response.has_focus();
        if just_opened && target_field_id == password_field_id {
            // First-ever-open half of the fix - see this function's own
            // doc comment.
            password_response.request_focus();
        }
        if let Some(message) = error {
            ui.add_space(4.0);
            ui.colored_label(palette.error_text, message);
        }
        dialog_button_row(ui, |ui| {
            let ok_response = ui.add_enabled(ok_enabled, egui::Button::new("OK"));
            buttons.push(&ok_response, DialogButton::Ok);
            if ok_response.clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
            let cancel_response = ui.button("Cancel");
            buttons.push(&cancel_response, DialogButton::Cancel);
            if cancel_response.clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    restore_focus_lost_to_forced_resize(
        ctx,
        forced_resize,
        focused_before,
        &buttons,
        &[user_field_id, password_field_id],
    );
    buttons.store(ctx, main_dialog_scope());
    (outcome, user_focused_at_build, password_focused_at_build)
}

/// F45.3/5.24: the `egui::ComboBox::from_id_salt` salt `show_pack`'s own
/// compression-level combo is built with - *not* the id that widget ends up
/// actually registered under (`egui::ComboBox` combines a salt with the
/// enclosing `Ui`'s own id via `Ui::make_persistent_id`, so the real widget
/// id depends on exactly where in the tree it is built and isn't knowable
/// from outside without rebuilding the dialog). Also reused, unchanged, as
/// the `ctx.data` key [`pack_level_combo_widget_id`] stores that real id
/// under every frame (a different storage map than widget ids themselves, so
/// there is no collision in reusing one `egui::Id` value for both).
pub(crate) fn pack_level_combo_id() -> egui::Id {
    egui::Id::new("pack_dialog").with("level_combo")
}

/// F45.4/5.24: the level combo's own real widget id, as stored by
/// [`show_pack`] (via [`pack_level_combo_id`]'s own value as the storage
/// key) on the previous frame it was built - `None` before `Dialog::Pack`
/// has ever been shown once. `CommanderApp::raw_input_hook`'s own
/// `apply_dialog_focus_move_hook` and `ui/mod.rs`'s dialog step both need
/// this (alongside `egui::ComboBox::is_open`, which takes exactly this kind
/// of id) to tell whether the combo currently has focus and whether its own
/// popup is open, without rebuilding `show_pack` themselves - the same
/// previous-frame-lookup idiom [`DialogButtons::store`]/[`DialogButtons::
/// load`] already use for OK/Cancel focus.
pub(crate) fn pack_level_combo_widget_id(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.data(|d| d.get_temp(pack_level_combo_id()))
}

/// F45.3's prompt: `Pack "<name>" into a zip file in <other panel shown
/// path>:` for one target, or `Pack <N> item(s) into a zip file in <other
/// panel shown path>:` for several. `<name>` is the target's full file name,
/// with its extension (unlike the Name column's own split, F1.4) - a plain
/// `Path::file_name` is enough here, unlike `app.rs`'s own URL-aware
/// `display_file_name` that `transfer_prompt` needs: `Dialog::Pack`'s
/// `sources` are always local paths, since `Command::Pack`'s dispatch arm
/// (F45.2 step 4) already refuses a remote active panel before this dialog
/// ever opens.
fn pack_prompt(sources: &[PathBuf], folder_shown: &str) -> String {
    match sources {
        [only] => {
            let name = only
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("Pack \"{name}\" into a zip file in {folder_shown}:")
        }
        many => format!(
            "Pack {} item(s) into a zip file in {folder_shown}:",
            many.len()
        ),
    }
}

/// [`show_pack`]'s fixed, per-call parameters, grouped the same way
/// [`TextModalParams`] is (clippy's `too_many_arguments`) - `name`/`level`
/// are kept as `show_pack`'s own separate `&mut` parameters, since they are
/// live-bound to the field/combo and change every frame either is edited.
struct PackDialogParams<'a> {
    sources: &'a [PathBuf],
    folder_shown: &'a str,
    error: Option<&'a str>,
    just_opened: bool,
}

/// F45.3/F45.4 (T236): the Pack dialog, built like [`show_mkdir`]/[`text_
/// input_modal`] - the shared modal frame, the title "Pack", the prompt
/// ([`pack_prompt`]), a name field prefilled/focused/fully-selected on
/// `just_opened` ([`store_select_all`], as F3.1), the inline error line
/// (`palette.error_text`, F2.6, F45.5), and OK/Cancel ([`DialogButton::Ok`]/
/// [`DialogButton::Cancel`] in [`DialogButtons`]). OK is enabled iff
/// [`pack_ok_enabled`] says `name` isn't blank.
///
/// Not built on top of [`text_input_modal`] itself: that function has no way
/// for a caller to insert a row of its own between the field and the error
/// line, so this duplicates its field/focus/error/button mechanics instead -
/// the same "standalone, same shape" choice [`show_credentials`] already
/// makes for its own two-field layout, rather than bending `text_input_
/// modal`'s own signature to a second, unrelated use.
///
/// The one extra row (F45.3) sits between the field and the error line: the
/// label `Compression level:`, then an `egui::ComboBox` (salted with
/// [`pack_level_combo_id`]) listing the ten levels top to bottom via
/// [`level_label`], `set_list_selection` applied first inside its own
/// `show_ui` closure (the same palette combo-popup helper `settings_view.
/// rs`'s theme combo already uses). The combo's *real* widget id (see
/// [`pack_level_combo_id`]'s own doc comment for why that differs from the
/// salt) is stored via `ctx.data` every frame, so `ui/mod.rs`'s dialog step
/// and `CommanderApp::raw_input_hook` can read it back the next frame
/// ([`pack_level_combo_widget_id`]).
fn show_pack(
    ctx: &egui::Context,
    params: PackDialogParams,
    name: &mut String,
    level: &mut u8,
    palette: &Palette,
) -> Option<DialogOutcome> {
    let PackDialogParams {
        sources,
        folder_shown,
        error,
        just_opened,
    } = params;
    let id = egui::Id::new("pack_dialog");
    let field_id = id.with("name_field");
    let forced_resize = modal_needs_resize(ctx, id);
    let focused_before = forced_resize.then(|| ctx.memory(|m| m.focused())).flatten();
    let prompt = pack_prompt(sources, folder_shown);
    let mut outcome = None;
    let mut buttons = DialogButtons::default();
    // Set inside the `ui.horizontal` closure below, to the combo's own
    // *real* widget id (`pack_level_combo_id`'s own doc comment on why that
    // differs from the salt) - `restore_focus_lost_to_forced_resize` needs
    // it alongside `field_id` in `extra_ids`, the same way every other
    // dialog's own non-button focusable widgets are listed there, so a
    // forced-resize frame that catches the combo focused doesn't drop that
    // focus for good (its own doc comment's exact failure mode).
    let mut combo_id = None;
    if just_opened {
        // Repeat-open half of the fix - see `text_input_modal_with_focus_
        // snapshot`'s doc comment for why both halves are needed.
        ctx.memory_mut(|m| m.request_focus(field_id));
        store_select_all(ctx, field_id, name);
    }
    modal(id, ctx, forced_resize).show(ctx, |ui| {
        set_modal_width_bounds(ui, 320.0);
        ui.heading("Pack");
        ui.separator();
        ui.label(&prompt);

        let response = ui
            .scope(|ui| {
                set_text_field_selection(ui.visuals_mut(), palette);
                egui::TextEdit::singleline(name).id(field_id).show(ui)
            })
            .inner;
        if just_opened {
            // First-ever-open half of the fix - see this function's own doc
            // comment.
            response.response.request_focus();
            store_select_all(ctx, field_id, name);
        }

        // F45.3: the compression level row, between the field and the error
        // line.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Compression level:");

            // UX review Finding 7: a fixed width, sized to the widest of the
            // ten labels (`level_label(0)`, `"0 (no compression)"`, longer
            // than every other entry), so the button's own width stays
            // stable as `level` changes - without this, `egui::ComboBox`'s
            // own default sizing (no `.width()` set) tracks the *current*
            // label's own galley width exactly (`actual_width = galley.
            // size().x + icon_spacing + icon_size.x`, egui 0.36.2's
            // `containers/combo_box.rs`), visibly resizing the row while
            // stepping with Up/Down. `panel_view::measure_text` is the same
            // `Fonts::layout_no_wrap` measurement `ui/command_line.rs` and
            // `ui/panel_view.rs` itself already reuse it for. Matching
            // `combo_box_dyn`'s own formula (`width` lowers `minimum_width`
            // by `2 * button_padding.x`, and `actual_width` adds back
            // `icon_spacing + icon_width` on top of the galley) is what
            // keeps every shorter label's own `actual_width` pinned to this
            // same `minimum_width` floor instead of shrinking back down.
            let spacing = ui.spacing().clone();
            let longest_label_width = panel_view::measure_text(
                ui,
                &level_label(0),
                egui::TextStyle::Button.resolve(ui.style()),
            );
            let combo_width = longest_label_width
                + spacing.icon_spacing
                + spacing.icon_width
                + 2.0 * spacing.button_padding.x
                + 2.0; // a small safety margin against rounding.

            // Computed ourselves (rather than read back from `combo.
            // response.id` only after the call below) via the exact same
            // two-step `Ui::make_persistent_id` call `egui::ComboBox` makes
            // internally on this same `ui`, at this same position, before
            // either builds anything - so this is already guaranteed equal
            // to the real button id, and is what Finding 5/6's own fixes
            // below need *while* the list is being built, not only after.
            // The explicit `egui::IdSalt::new` wrap matters: `ComboBox::
            // from_id_salt` stores its own salt pre-wrapped the same way
            // (`IdSalt::new(id_salt)`, egui 0.36.2 `containers/combo_box.
            // rs`), and `Id::with` (which `make_persistent_id` calls) wraps
            // whatever it is given in a *further* `IdSalt::new` of its own
            // regardless - passing the raw, un-wrapped `pack_level_combo_
            // id()` here instead would only wrap it once, landing on a
            // different (if equally stable) id than the real button.
            let button_id = ui.make_persistent_id(egui::IdSalt::new(pack_level_combo_id()));
            // Matches `egui::Popup::default_response_id`'s own public
            // `response.id.with("popup")` formula (the same suffix
            // `ComboBox`'s own private `widget_to_popup_id` uses) - a
            // stable, documented convention, not a guessed-at private
            // implementation detail.
            let popup_id = button_id.with("popup");
            let list_open_key = button_id.with("list_open");
            let was_list_open = ctx
                .data(|d| d.get_temp::<bool>(list_open_key))
                .unwrap_or(false);

            let mut entries: Vec<(u8, egui::Response)> = Vec::new();
            egui::ComboBox::from_id_salt(pack_level_combo_id())
                .selected_text(level_label(*level))
                // UX review Finding 4: the default list height (`Spacing::
                // combo_height`, 200pt) clips the last of the ten entries
                // mid-glyph, at every window size, in both themes -
                // `f32::INFINITY` lets the list's own `ScrollArea` grow to
                // fit every row instead of capping and scrolling.
                .height(f32::INFINITY)
                .width(combo_width)
                .show_ui(ui, |ui| {
                    // T54 (5.7, Q59 revised): the same first-statement
                    // palette hook `settings_view.rs`'s theme combo already
                    // uses, scoped to this list's own `Ui` only.
                    set_list_selection(ui.visuals_mut(), palette);
                    for n in 0..=MAX_PACK_LEVEL {
                        let response = ui.selectable_value(level, n, level_label(n));
                        if response.clicked() {
                            // F45.4/UX review Finding 5: egui's own `Popup`
                            // close-on-click only reacts to a genuine
                            // pointer click (`InputState::pointer.
                            // any_click()`, egui 0.36.2 `containers/
                            // popup.rs`), not this `clicked()` (which also
                            // covers a focused entry's own Space/Enter
                            // "fake primary click", `Response::
                            // FAKE_PRIMARY_CLICKED`) - closed explicitly
                            // here instead, with focus handed back to the
                            // combo button, matching F45.4's "a click on an
                            // entry picks that level and closes the list".
                            egui::Popup::close_id(ctx, popup_id);
                            ctx.memory_mut(|m| m.request_focus(button_id));
                        }
                        entries.push((n, response));
                    }
                });
            // Not `combo.inner.is_some()`: `egui::Popup::show`'s own
            // Escape/click-outside close check runs *after* it has already
            // called our content closure for this frame (it only decides
            // to close, updating memory, once that closure returns) - so
            // `combo.inner` reflects whether the list was open *going into*
            // this call, not whether it is still open once it returns. This
            // fresh, post-call `egui::ComboBox::is_open` read is what
            // actually reflects any close that just happened during this
            // very call (Finding 5/6 both need to react on that same
            // frame, not one frame later).
            let list_open_now = egui::ComboBox::is_open(ctx, button_id);
            if list_open_now && !was_list_open {
                // F45.4/UX review Finding 5: the list just opened this
                // frame (via Space, F45.4) - anchor keyboard navigation on
                // the already-selected level, rather than leaving it to
                // egui's own default of nothing focused inside the list at
                // all (so the first Up/Down has no anchor to search
                // relative to, Finding 5's own "Space+Down+Down+Enter from
                // level 6 sets 1, not 8" repro). Post-build only: the one
                // exception left is this app's very first-ever Space-open
                // of the whole session, where the popup's own brand-new
                // `egui::Area` id is itself a disabled sizing pass (the
                // same one-time limitation every other dialog's
                // first-ever-open mechanics in this file already carry) -
                // self-corrects the very next frame, which egui already
                // requests a repaint for.
                if let Some((_, response)) = entries.iter().find(|(n, _)| *n == *level) {
                    response.request_focus();
                }
            } else if !list_open_now && was_list_open && ctx.memory(|m| m.focused()).is_none() {
                // UX review Finding 6 (F6.4's own exception): a plain Esc
                // here is left for egui untouched on purpose, so it closes
                // only the list, not the dialog - but egui's own `Memory::
                // Focus::begin_pass` treats a plain Escape as "clear all
                // focus", unconditionally, the same way it would for any
                // other widget anywhere (egui 0.36.2 `memory/mod.rs`),
                // independent of the list closing at all. Restored onto the
                // combo button itself, so the focus ring, Up/Down
                // level-stepping and the next Tab's own starting point all
                // continue from there, exactly as if only the list itself
                // had closed.
                ctx.memory_mut(|m| m.request_focus(button_id));
            }
            ctx.data_mut(|d| d.insert_temp(list_open_key, list_open_now));
            // F45.4/5.24: this frame's real widget id, for `ui/mod.rs`'s
            // dialog step and `CommanderApp::raw_input_hook` to read back
            // next frame via `pack_level_combo_widget_id` - see
            // `pack_level_combo_id`'s own doc comment.
            ctx.data_mut(|d| d.insert_temp(pack_level_combo_id(), button_id));
            combo_id = Some(button_id);
        });

        // F45.5: shown inline, with the dialog staying open, as F2.6.
        ui.add_space(4.0);
        let line_height = ui.text_style_height(&egui::TextStyle::Body);
        ui.scope(|ui| {
            ui.set_min_height(line_height);
            if let Some(message) = error {
                ui.colored_label(palette.error_text, message);
            }
        });

        // T150 (F32, Finding 49): read after the field above has already
        // applied this frame's edits to `name` - see `text_input_modal_
        // with_focus_snapshot`'s matching comment for why.
        let ok_enabled = pack_ok_enabled(name);
        dialog_button_row(ui, |ui| {
            let ok_response = ui.add_enabled(ok_enabled, egui::Button::new("OK"));
            buttons.push(&ok_response, DialogButton::Ok);
            if ok_response.clicked() {
                outcome = Some(DialogOutcome::Confirm);
            }
            let cancel_response = ui.button("Cancel");
            buttons.push(&cancel_response, DialogButton::Cancel);
            if cancel_response.clicked() {
                outcome = Some(DialogOutcome::Cancel);
            }
        });
    });
    let mut extra_ids = vec![field_id];
    extra_ids.extend(combo_id);
    restore_focus_lost_to_forced_resize(ctx, forced_resize, focused_before, &buttons, &extra_ids);
    buttons.store(ctx, main_dialog_scope());
    outcome
}

/// T29/F9.1: real-rendering checks that every dialog's error text is
/// actually painted from [`Palette::error_text`] rather than a hard-coded
/// colour. This is the exact class of bug the post-T29-review fix-up round
/// found for `settings_view` (which wasn't wired to a `&Palette` parameter
/// at all originally, so its error line couldn't have used anything but a
/// literal colour) - a code-reading review can miss that; only actually
/// running `show`/`show_error`/`text_input_modal` through a headless
/// `egui::Context` and inspecting the painted output can confirm it. Each
/// check below uses two different palettes (`LIGHT`/`DARK`, whose
/// `error_text` values genuinely differ - see the F9 table in DESIGN.md
/// section 4) rather than just one, so a colour that happens to be
/// hard-coded to one of them by coincidence still fails the other.
#[cfg(test)]
mod theme_wiring_tests {
    use super::*;
    use crate::theme::{DARK, LIGHT, WARM_PAPER};
    use crate::ui::palette::visuals_for;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    /// Scans this frame's painted output for a text shape whose full text
    /// equals `text`, returning its first section's colour - the same
    /// `output.shapes`/`Shape::Text`/`galley.job` inspection
    /// `ui/panel_view.rs`'s own F8.6 colour test already uses.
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

    /// Renders `dialog` through `show` twice on the same `egui::Context` and
    /// returns the *second* pass's painted shapes: a brand-new
    /// `egui::Modal`/`egui::Area` id's very first frame is egui's own
    /// disabled "sizing pass" (used to learn the modal's size before ever
    /// positioning/showing it for real - see `text_input_modal`'s own doc
    /// comment for the full explanation, and `ui/mod.rs`'s
    /// `dialog_focus_tests` module for the same two-pass need for focus), so
    /// nothing meaningful is painted on the first pass to inspect a colour
    /// from - only the second, now-visible pass reflects what a real user
    /// would actually see on screen.
    fn render_dialog_twice(dialog: &mut Dialog, palette: &Palette) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, palette);
        });
        warm_up.textures_delta.clear();

        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, palette);
        });
        output.textures_delta.clear();
        output
    }

    #[test]
    fn error_dialog_message_uses_palette_error_text() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let mut dialog = Dialog::Error {
                message: "boom".to_string(),
            };
            let output = render_dialog_twice(&mut dialog, &palette);

            assert_eq!(
                painted_text_color(&output.shapes, "boom"),
                Some(palette.error_text),
                "Dialog::Error's message should be painted in palette.error_text \
                 for theme {theme:?}, not a hard-coded colour"
            );
        }
    }

    #[test]
    fn mkdir_dialog_inline_error_uses_palette_error_text() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let mut dialog = Dialog::MkDir {
                text: "new".to_string(),
                error: Some("already exists".to_string()),
            };
            let output = render_dialog_twice(&mut dialog, &palette);

            assert_eq!(
                painted_text_color(&output.shapes, "already exists"),
                Some(palette.error_text),
                "Dialog::MkDir's inline error should be painted in palette.error_text \
                 for theme {theme:?}"
            );
        }
    }

    #[test]
    fn transfer_dialog_inline_error_uses_palette_error_text() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let mut dialog = Dialog::Transfer {
                kind: OpKind::Copy,
                sources: vec![PathBuf::from("a.txt")],
                text: "dest".to_string(),
                error: Some("bad target".to_string()),
                checking: None,
                source_remote: None,
            };
            let output = render_dialog_twice(&mut dialog, &palette);

            assert_eq!(
                painted_text_color(&output.shapes, "bad target"),
                Some(palette.error_text),
                "Dialog::Transfer's inline error should be painted in palette.error_text \
                 for theme {theme:?}"
            );
        }
    }

    /// F45.5 (T236): `show_pack`'s own inline error line, same as every
    /// other text-input dialog's above.
    #[test]
    fn pack_dialog_inline_error_uses_palette_error_text() {
        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let mut dialog = Dialog::Pack {
                sources: vec![PathBuf::from(r"C:\t\a.txt")],
                folder: PathBuf::from(r"C:\u"),
                folder_shown: r"C:\u".to_string(),
                name: "sub\\backup".to_string(),
                level: 6,
                error: Some("bad name".to_string()),
            };
            let output = render_dialog_twice(&mut dialog, &palette);

            assert_eq!(
                painted_text_color(&output.shapes, "bad name"),
                Some(palette.error_text),
                "Dialog::Pack's inline error should be painted in palette.error_text \
                 for theme {theme:?}"
            );
        }
    }

    /// The painted `Shape::Text`'s own `Galley`, for the shape whose full
    /// text equals `text` - unlike [`painted_text_color`] (which only reads
    /// the galley's *job* section colour, `Color32::PLACEHOLDER` for a plain
    /// `TextEdit`), this hands back the galley itself so a caller can walk
    /// into `galley.rows[..].row.visuals.mesh.vertices` for the selection
    /// rectangle/glyph vertex colours `text_selection::visuals::
    /// paint_text_selection` (egui 0.36.2) bakes directly into the row mesh.
    fn text_shape_galley(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Option<std::sync::Arc<egui::epaint::Galley>> {
        shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                Some(text_shape.galley.clone())
            }
            _ => None,
        })
    }

    /// Like [`render_dialog_twice`], but runs a *third* pass at a much
    /// later `RawInput::time` and returns that one instead: `egui::Area`
    /// (which `egui::Modal` builds on, 0.36.2's `containers/area.rs`) fades
    /// a newly-visible area in by `ui.multiply_opacity` over `Style::
    /// animation_time` (0.2s default) - real enough to matter here, since
    /// `multiply_opacity` (`epaint::shape_transform::adjust_colors`) bakes
    /// straight into the returned shapes' own `TextShape` galley row mesh
    /// *vertex* colours (unlike a plain `galley.job.sections[..].format.
    /// color`, which every other dialog test above reads instead and which
    /// opacity never touches) - so a vertex-colour check like the one below
    /// needs the fade settled first, or it would see a part-faded blend of
    /// the real colour instead of the real colour itself.
    fn render_dialog_three_times_past_the_fade_in(
        dialog: &mut Dialog,
        palette: &Palette,
    ) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut input = windowed_input();
        input.time = Some(0.0);
        let mut warm_up = ctx.run_ui(input.clone(), |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, palette);
        });
        warm_up.textures_delta.clear();

        let mut first_visible = ctx.run_ui(input, |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, palette);
        });
        first_visible.textures_delta.clear();

        let mut later_input = windowed_input();
        later_input.time = Some(1.0);
        let mut output = ctx.run_ui(later_input, |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, palette);
        });
        output.textures_delta.clear();
        output
    }

    /// T54 (5.7, Q59 revised)'s reported reproduction: the Copy dialog
    /// (`Dialog::Transfer`, F3.1) pre-selects the whole destination path on
    /// the frame it opens. The selected text's own `Shape::Text` galley must
    /// have a selection-rectangle vertex in `palette.cursor_background` and
    /// glyph vertices in `palette.cursor_text`, and no vertex at all in
    /// `palette.accent` or in the unmodified base `selection.stroke.color`
    /// (the pair Q59 found unreadable - 1.17:1 in `Warm Paper`).
    #[test]
    fn transfer_dialog_preselected_destination_uses_cursor_colours_not_accent() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let mut dialog = Dialog::Transfer {
                kind: OpKind::Copy,
                sources: vec![PathBuf::from("a.txt")],
                text: "dest".to_string(),
                error: None,
                checking: None,
                source_remote: None,
            };
            let output = render_dialog_three_times_past_the_fade_in(&mut dialog, &palette);

            let galley = text_shape_galley(&output.shapes, "dest")
                .expect("the prefilled, fully-selected destination text should be painted");

            let base_selection_stroke = visuals_for(theme).selection.stroke.color;

            let mut saw_background = false;
            let mut saw_glyph = false;
            for placed_row in &galley.rows {
                for vertex in &placed_row.row.visuals.mesh.vertices {
                    if vertex.color == palette.cursor_background {
                        saw_background = true;
                    }
                    if vertex.color == palette.cursor_text {
                        saw_glyph = true;
                    }
                    assert_ne!(
                        vertex.color, palette.accent,
                        "no vertex of the selected destination text should \
                         be accent for {theme:?}, got {:?}",
                        vertex.color
                    );
                    assert_ne!(
                        vertex.color, base_selection_stroke,
                        "no vertex of the selected destination text should \
                         be the unmodified base selection.stroke colour for \
                         {theme:?} either, got {:?}",
                        vertex.color
                    );
                }
            }
            assert!(
                saw_background,
                "expected a cursor_background selection-rectangle vertex for {theme:?}"
            );
            assert!(
                saw_glyph,
                "expected a cursor_text glyph vertex for {theme:?}"
            );
        }
    }

    /// T54 (5.7)'s "Blast radius" rule (the T47/T48 lesson): `text_input_
    /// modal_with_focus_snapshot`'s `set_text_field_selection` override is
    /// scoped to the `ui.scope` wrapping just its `TextEdit`, so it must not
    /// leak out - after the dialog frame returns, both the calling `Ui`'s
    /// own `visuals().selection`/`text_cursor` and `ctx.style_of(..)`'s
    /// (both slots) must still be the base, unmodified `visuals_for(theme)`
    /// values.
    #[test]
    fn transfer_dialog_does_not_leak_the_text_field_selection_override() {
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = visuals_for(theme);
            let mut dialog = Dialog::Transfer {
                kind: OpKind::Copy,
                sources: vec![PathBuf::from("a.txt")],
                text: "dest".to_string(),
                error: None,
                checking: None,
                source_remote: None,
            };

            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let _ = show(
                    &ctx,
                    &mut dialog,
                    std::path::Path::new(r"C:\"),
                    true,
                    &palette,
                );
            });
            warm_up.textures_delta.clear();

            let mut calling_ui_selection = None;
            let mut calling_ui_text_cursor = None;
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = show(
                    &ctx,
                    &mut dialog,
                    std::path::Path::new(r"C:\"),
                    true,
                    &palette,
                );
                calling_ui_selection = Some(ui.visuals().selection);
                calling_ui_text_cursor = Some(ui.visuals().text_cursor.clone());
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_selection,
                Some(expected.selection),
                "the calling Ui's selection should not be changed by the \
                 dialog's scoped override, for {theme:?}"
            );
            assert_eq!(
                calling_ui_text_cursor,
                Some(expected.text_cursor.clone()),
                "the calling Ui's text_cursor should not be changed by the \
                 dialog's scoped override, for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.selection,
                    expected.selection,
                    "ctx.style_of({ui_theme:?})'s selection should not be \
                     changed by the dialog's scoped override, for {theme:?}"
                );
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.text_cursor,
                    expected.text_cursor,
                    "ctx.style_of({ui_theme:?})'s text_cursor should not be \
                     changed by the dialog's scoped override, for {theme:?}"
                );
            }
        }
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` (same walk as [`painted_text_color`], but the position/size
    /// rather than the colour) - used below to locate a widget whose frame
    /// shape should be checked for its corner radius.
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

    /// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting, same as
    /// `ui/panel_view.rs`'s own `tightest_containing_rect` test helper) that
    /// fully contains `inner`, together with its corner radius - used below
    /// to find a button's or a text field's own painted frame from its
    /// text's rect.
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
                    if candidate.contains_rect(inner) {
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

    /// The first `Shape::Rect` (walking into `Shape::Vec` nesting) filled
    /// with exactly `fill`, together with its corner radius - used below to
    /// find the modal's own frame (`egui::Frame::popup`, filled with
    /// `window_fill`/`palette.dialog_background`).
    fn rect_with_fill(
        shapes: &[egui::epaint::ClippedShape],
        fill: egui::Color32,
    ) -> Option<(egui::Rect, egui::CornerRadius)> {
        fn walk(
            shape: &egui::Shape,
            fill: egui::Color32,
        ) -> Option<(egui::Rect, egui::CornerRadius)> {
            match shape {
                egui::Shape::Rect(rect_shape) if rect_shape.fill == fill => {
                    Some((rect_shape.rect, rect_shape.corner_radius))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, fill)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, fill))
    }

    /// F19.5/T50: with `Dialog::MkDir` open, the modal's own frame (filled
    /// with `palette.dialog_background`) has the container radius, and both
    /// its OK button and its text field have the control radius - for every
    /// built-in theme, so the radii are not accidentally tied to one base
    /// `egui::Visuals::light()`/`::dark()` palette. Renders three times,
    /// advancing `RawInput::time` on the last pass, the same way
    /// `render_dialog_three_times_past_the_fade_in` does (its own doc
    /// comment): a modal's `Area` fades its fill in over time, and a
    /// still-fading-in fill's alpha would not equal
    /// `palette.dialog_background`'s even though the corner radius this test
    /// cares about is unaffected either way. Built inline rather than via
    /// that helper because it also needs [`apply_theme`] called on the same
    /// `ctx` the dialog is rendered on, which the helper's own fresh
    /// `egui::Context::default()` does not have.
    #[test]
    fn mkdir_dialog_has_the_container_and_control_radii() {
        use crate::ui::palette::{apply_theme, CONTAINER_RADIUS, CONTROL_RADIUS};

        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            let mut dialog = Dialog::MkDir {
                text: "newfolder".to_string(),
                error: None,
            };
            let ctx = egui::Context::default();
            apply_theme(&ctx, theme);

            let mut input = windowed_input();
            input.time = Some(0.0);
            let mut warm_up = ctx.run_ui(input.clone(), |_ui| {
                let _ = show(
                    &ctx,
                    &mut dialog,
                    std::path::Path::new(r"C:\"),
                    true,
                    &palette,
                );
            });
            warm_up.textures_delta.clear();
            let mut first_visible = ctx.run_ui(input, |_ui| {
                let _ = show(
                    &ctx,
                    &mut dialog,
                    std::path::Path::new(r"C:\"),
                    true,
                    &palette,
                );
            });
            first_visible.textures_delta.clear();
            let mut later_input = windowed_input();
            later_input.time = Some(1.0);
            let mut output = ctx.run_ui(later_input, |_ui| {
                let _ = show(
                    &ctx,
                    &mut dialog,
                    std::path::Path::new(r"C:\"),
                    true,
                    &palette,
                );
            });
            output.textures_delta.clear();

            let (_, modal_radius) = rect_with_fill(&output.shapes, palette.dialog_background)
                .unwrap_or_else(|| panic!("the modal's own frame should be painted for {theme:?}"));
            assert_eq!(
                modal_radius,
                egui::CornerRadius::same(CONTAINER_RADIUS),
                "the modal's frame should have the container radius for {theme:?}"
            );

            let ok_text_rect = text_rect(&output.shapes, "OK").expect("OK should be painted");
            let (_, ok_radius) = tightest_containing_rect(&output.shapes, ok_text_rect)
                .expect("the OK button's frame should be painted");
            assert_eq!(
                ok_radius,
                egui::CornerRadius::same(CONTROL_RADIUS),
                "the OK button should have the control radius for {theme:?}"
            );

            let field_text_rect = text_rect(&output.shapes, "newfolder")
                .expect("the text field's contents should be painted");
            let (_, field_radius) = tightest_containing_rect(&output.shapes, field_text_rect)
                .expect("the text field's frame should be painted");
            assert_eq!(
                field_radius,
                egui::CornerRadius::same(CONTROL_RADIUS),
                "the text field should have the control radius for {theme:?}"
            );
        }
    }

    /// Renders `dialog` on a fresh context themed with `theme` (so the
    /// modal's own fill is `palette.dialog_background`, see
    /// [`mkdir_dialog_has_the_container_and_control_radii`]), three passes
    /// with `RawInput::time` advanced on the last one so the modal's fade-in
    /// has settled, and returns the last pass's painted output.
    fn render_themed_dialog_settled(
        dialog: &mut Dialog,
        theme: &crate::theme::ThemeColors,
    ) -> egui::FullOutput {
        let palette = Palette::from(theme);
        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, theme);
        let mut input = windowed_input();
        input.time = Some(0.0);
        let mut warm_up = ctx.run_ui(input.clone(), |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, &palette);
        });
        warm_up.textures_delta.clear();
        let mut first_visible = ctx.run_ui(input, |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, &palette);
        });
        first_visible.textures_delta.clear();
        let mut later_input = windowed_input();
        later_input.time = Some(1.0);
        let mut output = ctx.run_ui(later_input, |_ui| {
            let _ = show(&ctx, dialog, std::path::Path::new(r"C:\"), true, &palette);
        });
        output.textures_delta.clear();
        output
    }

    /// The "cramped buttons" fix: every dialog's button
    /// row keeps at least [`DIALOG_BUTTON_ROW_MARGIN`] between its buttons and
    /// the modal frame's bottom inner edge, and at least
    /// [`DIALOG_BUTTON_GAP`] between adjacent buttons - for the Error, MkDir,
    /// Delete and Close dialogs, in every built-in theme, so they cannot drift
    /// apart. The Delete dialog also keeps [`DIALOG_BUTTON_ROW_MARGIN`] between
    /// its message and its button row. Measured on the painted output: each
    /// button's frame is the smallest rect around its label, the modal's frame
    /// is the `dialog_background`-filled rect. With the old spacing (a
    /// `add_space(8.0)` above the row, nothing below it, and egui's default
    /// `item_spacing.x` of 8.0 between buttons) the bottom gap measured 7.0
    /// (the frame's own 6.0 `menu_margin` plus 1px of stroke), the adjacent
    /// gap 8.0, and the message-to-row gap 11.0 - so the bottom and adjacent
    /// assertions fail on the old values.
    #[test]
    fn dialog_button_rows_keep_the_shared_margins() {
        let cases: Vec<(&str, Dialog, &str, Vec<&str>)> = vec![
            (
                "Error",
                Dialog::Error {
                    message: "boom".to_string(),
                },
                "Error",
                vec!["OK"],
            ),
            (
                "MkDir",
                Dialog::MkDir {
                    text: "new".to_string(),
                    error: None,
                },
                "Create directory",
                vec!["OK", "Cancel"],
            ),
            (
                "ConfirmDelete",
                Dialog::ConfirmDelete {
                    sources: vec![PathBuf::from("a.txt")],
                    message: "Delete a.txt?".to_string(),
                    permanent: false,
                },
                "Delete",
                vec!["Yes", "No", "Cancel"],
            ),
            (
                "ConfirmExit",
                Dialog::ConfirmExit {
                    in_progress: false,
                    dont_ask: false,
                },
                "Close",
                vec!["Yes", "No"],
            ),
        ];
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            for (name, dialog, heading, buttons) in &cases {
                let mut dialog = dialog.clone();
                let output = render_themed_dialog_settled(&mut dialog, theme);
                let modal = rect_with_fill(&output.shapes, palette.dialog_background)
                    .unwrap_or_else(|| panic!("{name}'s frame should be painted for {theme:?}"))
                    .0;
                // The left inset: from the frame's left edge to the heading,
                // which sits at the frame's left inner margin.
                let heading_rect = text_rect(&output.shapes, heading)
                    .unwrap_or_else(|| panic!("{name}'s heading should be painted"));
                let left_inset = heading_rect.min.x - modal.min.x;
                assert!(
                    left_inset >= DIALOG_BUTTON_ROW_MARGIN,
                    "{name}: the left inset should be at least {DIALOG_BUTTON_ROW_MARGIN}, \
                     got {left_inset} for {theme:?}"
                );
                let rects: Vec<egui::Rect> = buttons
                    .iter()
                    .map(|label| {
                        let text = text_rect(&output.shapes, label)
                            .unwrap_or_else(|| panic!("{name}'s {label} should be painted"));
                        tightest_containing_rect(&output.shapes, text)
                            .unwrap_or_else(|| panic!("{name}'s {label} frame should be painted"))
                            .0
                    })
                    .collect();

                let bottom_gap = modal.max.y - rects[0].max.y;
                assert!(
                    bottom_gap >= DIALOG_BUTTON_ROW_MARGIN,
                    "{name}: the button row should keep at least \
                     {DIALOG_BUTTON_ROW_MARGIN} above the frame's bottom edge, \
                     got {bottom_gap} for {theme:?}"
                );
                assert!(
                    bottom_gap - left_inset <= 4.0,
                    "{name}: the bottom gap ({bottom_gap}) should be at most 4px more \
                     than the left inset ({left_inset}) for {theme:?}"
                );
                for pair in rects.windows(2) {
                    let gap = pair[1].min.x - pair[0].max.x;
                    assert!(
                        gap >= DIALOG_BUTTON_GAP,
                        "{name}: adjacent buttons should be at least \
                         {DIALOG_BUTTON_GAP} apart, got {gap} for {theme:?}"
                    );
                }
            }

            // The Delete dialog's message sits above its button row; the row
            // must keep the shared margin from it too.
            let mut delete = Dialog::ConfirmDelete {
                sources: vec![PathBuf::from("a.txt")],
                message: "Delete a.txt?".to_string(),
                permanent: false,
            };
            let output = render_themed_dialog_settled(&mut delete, theme);
            let message = text_rect(&output.shapes, "Delete a.txt?")
                .expect("the delete message should be painted");
            let yes = tightest_containing_rect(
                &output.shapes,
                text_rect(&output.shapes, "Yes").expect("Yes should be painted"),
            )
            .expect("Yes's frame should be painted")
            .0;
            let message_gap = yes.min.y - message.max.y;
            assert!(
                message_gap >= DIALOG_BUTTON_ROW_MARGIN,
                "the delete message should keep at least {DIALOG_BUTTON_ROW_MARGIN} \
                 above its button row, got {message_gap} for {theme:?}"
            );
        }
    }

    /// The button row is a plain left-aligned row, so a dialog with short
    /// content stays at its own `set_min_width` plus the frame's inner margin
    /// on both sides, and its first button starts at the left inner edge. A
    /// full-width (right-to-left) row would instead stretch the modal across
    /// the whole 1200px test window and push the buttons to the right edge.
    /// Error (`set_min_width(280.0)`) and Delete (`set_min_width(320.0)`) have
    /// different min widths, so each is checked against its own.
    #[test]
    fn dialog_button_rows_are_left_aligned_and_do_not_widen_the_modal() {
        const WIDTH_TOLERANCE: f32 = 4.0;
        let cases: Vec<(&str, Dialog, f32, &str)> = vec![
            (
                "Error",
                Dialog::Error {
                    message: "boom".to_string(),
                },
                280.0,
                "OK",
            ),
            (
                "ConfirmDelete",
                Dialog::ConfirmDelete {
                    sources: vec![PathBuf::from("a.txt")],
                    message: "Delete a.txt?".to_string(),
                    permanent: false,
                },
                320.0,
                "Yes",
            ),
        ];
        for theme in [&LIGHT, &DARK, &WARM_PAPER] {
            let palette = Palette::from(theme);
            for (name, dialog, min_width, first_button) in &cases {
                let mut dialog = dialog.clone();
                let output = render_themed_dialog_settled(&mut dialog, theme);
                let modal = rect_with_fill(&output.shapes, palette.dialog_background)
                    .unwrap_or_else(|| panic!("{name}'s frame should be painted for {theme:?}"))
                    .0;

                let expected_width = min_width + 2.0 * DIALOG_BUTTON_ROW_MARGIN;
                let width = modal.width();
                assert!(
                    (width - expected_width).abs() <= WIDTH_TOLERANCE,
                    "{name}: the modal should stay at its min width plus the frame \
                     margins ({expected_width}) for short content, got {width} for {theme:?}"
                );

                let button_text = text_rect(&output.shapes, first_button)
                    .unwrap_or_else(|| panic!("{name}'s {first_button} should be painted"));
                let button = tightest_containing_rect(&output.shapes, button_text)
                    .unwrap_or_else(|| panic!("{name}'s {first_button} frame should be painted"))
                    .0;
                let left_edge_offset = button.min.x - modal.min.x;
                assert!(
                    (left_edge_offset - DIALOG_BUTTON_ROW_MARGIN).abs() <= WIDTH_TOLERANCE,
                    "{name}: the first button should start at the modal's left inner edge \
                     ({DIALOG_BUTTON_ROW_MARGIN} from the frame edge), got {left_edge_offset} \
                     for {theme:?}"
                );
            }
        }
    }
}

/// T70 (F23, "Screens for shares"): the three polish items T68's own
/// `show_credentials` doc comment deferred to this task - focus on first
/// open, Password's focus after a failed retry, and the T54 selection
/// colours - each checked against a real, headless `egui::Context`, the
/// same way `theme_wiring_tests` above checks every other dialog.
#[cfg(test)]
mod credentials_screen_tests {
    use super::*;
    use crate::app::Side;
    use crate::net::{parse_unc, UncTarget};
    use crate::theme::LIGHT;
    use std::path::Path;

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        }
    }

    fn srv_share_target() -> UncTarget {
        UncTarget::Path(parse_unc(r"\\srv\share").expect(r"\\srv\share should parse"))
    }

    /// A fresh, never-yet-shown `Dialog::Credentials`: `user`/`password`
    /// empty, no error - the shape `poll_net` hands `AppState::dialog` the
    /// very first time a share refuses access (F23.5).
    fn fresh_dialog() -> Dialog {
        Dialog::Credentials {
            side: Side::Left,
            target: srv_share_target(),
            user: String::new(),
            password: String::new(),
            error: None,
        }
    }

    /// Every `Shape::Rect`'s rect and stroke, walking into `Shape::Vec`
    /// nesting - mirrors `ui/command_line.rs`'s own `rect_shapes` test
    /// helper, used here for the focused field's own border.
    fn rect_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, egui::Stroke)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Stroke)>) {
            match shape {
                egui::Shape::Rect(rect_shape) => out.push((rect_shape.rect, rect_shape.stroke)),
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

    /// T68 finding 1 (deferred to T70): a brand-new `"credentials_dialog"`
    /// modal id's very first open is egui's own disabled "sizing pass" (see
    /// `text_input_modal`'s doc comment for the full mechanism) - a
    /// `request_focus` issued only *before* the field is built is silently
    /// reverted that frame, so (pre-T70) the field never ended up focused at
    /// all, not even one frame later. Two frames: the first is the sizing
    /// pass, the second is the dialog's first actually-visible frame, which
    /// must already show `User name:` focused (F23.5: "Focus starts in
    /// `User name:` when it is empty").
    #[test]
    fn user_name_field_focuses_by_the_first_visible_frame_on_a_first_ever_open() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&LIGHT);
        let mut dialog = fresh_dialog();
        let user_field_id = egui::Id::new("credentials_dialog").with("user");

        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut dialog, Path::new(r"C:\"), true, &palette);
        });
        warm_up.textures_delta.clear();

        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut dialog, Path::new(r"C:\"), false, &palette);
        });
        output.textures_delta.clear();

        assert!(
            ctx.memory(|m| m.has_focus(user_field_id)),
            "the credentials dialog's User name field should be focused by \
             the frame it first becomes visible (T70)"
        );
    }

    /// T68 finding 2 (deferred to T70): after a failed retry the user name
    /// is kept and the dialog reopens with `error: Some(..)` (F23.5:
    /// "Refused again: the dialog opens again with the user name kept, an
    /// empty password") - focus must start in `Password:` then, not `User
    /// name:`. Reproduced as a genuine *repeat* open of the same
    /// `"credentials_dialog"` modal id, not an open/close/reopen cycle: no
    /// frame here ever renders the dialog closed (a retry is a direct
    /// `Dialog::Credentials { .. }` -> `Dialog::Credentials { .. }` state
    /// transition in `AppState::confirm_dialog`/`poll_net`, never an
    /// intervening `None`). Two warm-up frames render a throwaway
    /// `fresh_dialog()` instance first, so `egui`'s own cached `AreaState`
    /// for that id is primed exactly as it would be after a dialog that was
    /// already shown once, skipping the sizing pass entirely on the frame
    /// that follows; the retry's own fields (user kept, password empty, an
    /// error set) are then built directly and handed to
    /// [`credentials_with_focus_snapshot`] - there is no second frame to
    /// "catch up" on this time, so only its build-time snapshot (not
    /// `ctx.memory` checked after the frame, which a post-build-only
    /// request would also satisfy by the end of the very same frame) can
    /// tell a genuine fix from a regression.
    #[test]
    fn password_field_focuses_immediately_on_a_retry_reopen() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&LIGHT);

        // First open/close cycle: warms up "credentials_dialog"'s cached
        // `AreaState`, same two-frames-then-cancel shape
        // `f7_mkdir_dialog_focuses_immediately_on_a_repeat_open` uses.
        let mut warm_up_dialog = fresh_dialog();
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut warm_up_dialog, Path::new(r"C:\"), true, &palette);
        });
        warm_up.textures_delta.clear();
        let mut warm_up2 = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(
                &ctx,
                &mut warm_up_dialog,
                Path::new(r"C:\"),
                false,
                &palette,
            );
        });
        warm_up2.textures_delta.clear();

        // The retry reopen: user kept, password empty, an error set.
        let mut user = "bob".to_string();
        let mut password = String::new();
        let error = "The user name or password was not accepted: access denied".to_string();
        let mut user_focused = true;
        let mut password_focused = false;
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            let message = credentials_message(&srv_share_target());
            let (_, u, p) = credentials_with_focus_snapshot(
                &ctx,
                CredentialsParams {
                    id_base: "credentials_dialog",
                    message: &message,
                },
                &mut user,
                &mut password,
                Some(&error),
                true,
                &palette,
            );
            user_focused = u;
            password_focused = p;
        });
        out.textures_delta.clear();

        assert!(
            !user_focused,
            "User name should not be the one focused after a failed retry"
        );
        assert!(
            password_focused,
            "Password should already be focused, at build time, on the very \
             frame a retried credentials dialog reopens (T70) - not one \
             frame later"
        );
    }

    /// T68 finding 3 (deferred to T70): both fields are built inside their
    /// own `set_text_field_selection` scope (T54, 5.7), so a focused field's
    /// border reads `cursor_text` - not egui's unmodified base
    /// `selection.stroke`, and not `on_accent` - the same check `ui/
    /// command_line.rs`'s own `focused_field_border_and_caret_use_cursor_
    /// text_not_on_accent_or_the_base_selection_stroke` runs for the command
    /// line's field. Checked for both fields (User name empty - so it is the
    /// one focused - and User name filled in - so Password is).
    #[test]
    fn both_fields_use_the_focused_border_colour_from_set_text_field_selection() {
        for user_is_empty in [true, false] {
            let ctx = egui::Context::default();
            let palette = Palette::from(&LIGHT);
            let base_selection_stroke = crate::ui::palette::visuals_for(&LIGHT)
                .selection
                .stroke
                .color;
            let mut user = if user_is_empty {
                String::new()
            } else {
                "bob".to_string()
            };
            let mut password = String::new();
            let field_id = egui::Id::new("credentials_dialog").with(if user_is_empty {
                "user"
            } else {
                "password"
            });

            let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
                let message = credentials_message(&srv_share_target());
                let _ = credentials_with_focus_snapshot(
                    &ctx,
                    CredentialsParams {
                        id_base: "credentials_dialog",
                        message: &message,
                    },
                    &mut user,
                    &mut password,
                    None,
                    true,
                    &palette,
                );
            });
            warm_up.textures_delta.clear();

            let mut visible = ctx.run_ui(windowed_input(), |_ui| {
                let message = credentials_message(&srv_share_target());
                let _ = credentials_with_focus_snapshot(
                    &ctx,
                    CredentialsParams {
                        id_base: "credentials_dialog",
                        message: &message,
                    },
                    &mut user,
                    &mut password,
                    None,
                    false,
                    &palette,
                );
            });
            visible.textures_delta.clear();

            // One more frame, with time advanced well past the modal's own
            // fade-in animation (`egui::Modal`/`Area` ease in their opacity
            // over `Style::animation_time`, which would otherwise multiply
            // every colour painted inside it - including the focused
            // field's border - by a partial, in-between-frames opacity
            // factor here, same "let the animation settle first" fix the
            // tooltip tests elsewhere in this crate already apply for their
            // own delayed-by-design egui animations) - no new pointer/key
            // events, so nothing else about the dialog's own state changes.
            let settled_input = egui::RawInput {
                time: Some(1.0),
                ..windowed_input()
            };
            let mut output = ctx.run_ui(settled_input, |_ui| {
                let message = credentials_message(&srv_share_target());
                let _ = credentials_with_focus_snapshot(
                    &ctx,
                    CredentialsParams {
                        id_base: "credentials_dialog",
                        message: &message,
                    },
                    &mut user,
                    &mut password,
                    None,
                    false,
                    &palette,
                );
            });
            output.textures_delta.clear();

            let field_rect = ctx
                .read_response(field_id)
                .expect("the focused field's response should have been recorded this pass")
                .rect;
            // The *tightest* stroked rect containing `field_rect`, not just
            // the first one found - the dialog's own outer popup frame
            // (`modal_frame`) also strokes a rect that contains every
            // field, and would otherwise shadow the field's own, much
            // smaller frame (mirrors `theme_wiring_tests::
            // tightest_containing_rect`'s own "smallest area wins" rule).
            let border = rect_shapes(&output.shapes)
                .into_iter()
                .filter(|(rect, stroke)| {
                    stroke.width > 0.0 && rect.expand(1.0).contains_rect(field_rect)
                })
                .min_by(|(a, _), (b, _)| a.area().partial_cmp(&b.area()).unwrap())
                .unwrap_or_else(|| {
                    panic!("expected a stroked rect around the focused field's rect {field_rect:?}")
                });

            assert_eq!(
                border.1.color, palette.cursor_text,
                "the focused field's border should be cursor_text (user_is_empty={user_is_empty})"
            );
            assert_ne!(
                border.1.color, palette.on_accent,
                "the focused field's border must not be on_accent (user_is_empty={user_is_empty})"
            );
            assert_ne!(
                border.1.color, base_selection_stroke,
                "the focused field's border must not be the unmodified base \
                 selection.stroke colour (user_is_empty={user_is_empty})"
            );
        }
    }

    /// The painted rect of the first `Shape::Text` whose text is exactly
    /// `text` - the same walk as `theme_wiring_tests::text_rect`, copied here
    /// since that one is private to its own sibling module.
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

    /// F23.14 (T81): the "Connect to server" dialog shows
    /// [`credentials_message`]'s `UncTarget::Server` text (`"The server
    /// \"\\srv\" refused to list its shares. ..."`), not the `UncTarget::Path`
    /// one - reached through the exact same `show`/`show_credentials` path a
    /// share's own Credentials dialog uses, only with a different `target`.
    #[test]
    fn credentials_dialog_shows_the_server_text_for_a_share_list() {
        let ctx = egui::Context::default();
        let palette = Palette::from(&LIGHT);
        let target = UncTarget::Server("srv".to_string());
        let mut dialog = Dialog::Credentials {
            side: Side::Left,
            target: target.clone(),
            user: String::new(),
            password: String::new(),
            error: None,
        };

        // The first frame of a brand-new `"credentials_dialog"` modal id is
        // egui's own disabled sizing pass (see `show_credentials`'s doc
        // comment) - the message is only actually painted on the frame
        // after.
        let mut warm_up = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut dialog, Path::new(r"C:\"), true, &palette);
        });
        warm_up.textures_delta.clear();

        let mut output = ctx.run_ui(windowed_input(), |_ui| {
            let _ = show(&ctx, &mut dialog, Path::new(r"C:\"), false, &palette);
        });
        output.textures_delta.clear();

        let message = credentials_message(&target);
        assert!(
            text_rect(&output.shapes, &message).is_some(),
            "expected {message:?} to be painted"
        );
    }
}
