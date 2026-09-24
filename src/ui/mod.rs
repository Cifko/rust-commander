//! `egui`-facing glue: turning key events into [`crate::command::Command`]s
//! (`keys.rs`), rendering each panel (`panel_view.rs`), and
//! `impl eframe::App for CommanderApp`, which ties both to
//! [`crate::app::AppState`] every frame (T7).

pub mod dialogs;
pub mod keys;
pub mod ops_strip;
pub mod panel_view;

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;

use crate::app::{AppState, Side};
use crate::command::Command;

/// Top-level `eframe::App`: owns the egui-free [`AppState`] and renders it
/// every frame.
pub struct CommanderApp {
    pub state: AppState,
    /// The `(path, cursor)` each panel had the last time a frame was
    /// rendered, so `ui/panel_view.rs` only scrolls the cursor row into
    /// view when it (or the panel's directory) actually changed, rather
    /// than every frame - which would otherwise undo the user manually
    /// scrolling the table with the mouse wheel.
    left_scroll_key: Option<(PathBuf, usize)>,
    right_scroll_key: Option<(PathBuf, usize)>,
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
        }
    }
}

impl eframe::App for CommanderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if self.startup_frames > 0 {
            self.startup_frames -= 1;
            ctx.request_repaint();
        }

        handle_keyboard(&ctx, &mut self.state);

        // Drain whatever job events arrived since the last frame (T15) and
        // fold them into `state.ops`/the panels (F3.6/F3.8/F3.10/F3.11)
        // before anything below renders this frame, the same "consume input,
        // then build widgets" ordering `handle_keyboard` already uses.
        let job_events = self.state.jobs.poll();
        if !job_events.is_empty() {
            self.state.on_job_events(job_events);
        }

        // The operations strip (F3.6: "hidden when no jobs exist"). Shown
        // first (when visible), so it reserves its space (by shrinking the
        // root `Ui`'s cursor) before the `CentralPanel` below measures what's
        // left - unlike the T7-era placeholder this replaces, it now takes no
        // space at all while hidden.
        let now = Instant::now();
        if self.state.ops.is_visible(now) {
            let mut ops_action = None;
            egui::Panel::bottom("ops_strip").show(ui, |ui| {
                ops_action = ops_strip::show(ui, &self.state.ops, now);
            });
            match ops_action {
                Some(ops_strip::OpsStripAction::Cancel(id)) => self.state.cancel_job(id),
                Some(ops_strip::OpsStripAction::AnswerConflict(id, choice)) => {
                    self.state.answer_conflict(id, choice)
                }
                Some(ops_strip::OpsStripAction::DismissFinished) => {
                    self.state.dismiss_finished_summary()
                }
                None => {}
            }
        } else if self.state.ops.finished.is_some() {
            // A clean finish summary that has auto-hidden (F3.10) but is
            // still sitting in `state.ops` - drop it now that it's no longer
            // shown, so a later event doesn't make it flash back into view.
            self.state.dismiss_finished_summary();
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

        let left_active = self.state.active == Side::Left;
        let right_active = self.state.active == Side::Right;

        let left_key = (self.state.left.path.clone(), self.state.left.cursor);
        let left_scroll = self.left_scroll_key.as_ref() != Some(&left_key);
        self.left_scroll_key = Some(left_key);

        let right_key = (self.state.right.path.clone(), self.state.right.cursor);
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

                ui.columns(2, |columns| {
                    let left_out = panel_view::show(
                        &mut columns[0],
                        &self.state.left,
                        Side::Left,
                        left_active,
                        left_scroll,
                    );
                    let right_out = panel_view::show(
                        &mut columns[1],
                        &self.state.right,
                        Side::Right,
                        right_active,
                        right_scroll,
                    );
                    (left_out, right_out)
                })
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

        apply_click(&mut self.state, Side::Left, left_out.click);
        apply_click(&mut self.state, Side::Right, right_out.click);
        if let Some(drive) = left_out.drive_selected {
            self.state.select_drive(Side::Left, drive);
        }
        if let Some(drive) = right_out.drive_selected {
            self.state.select_drive(Side::Right, drive);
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
        let active_path = self.state.active_panel().path.clone();
        let dialog_outcome = self
            .state
            .dialog
            .as_mut()
            .and_then(|dialog| dialogs::show(&ctx, dialog, &active_path, just_opened));
        match dialog_outcome {
            Some(dialogs::DialogOutcome::Confirm) => self.state.confirm_dialog(),
            Some(dialogs::DialogOutcome::Cancel) => self.state.cancel_dialog(),
            None => {}
        }
        // Computed after the outcome above is applied, so it reflects
        // whether a dialog is open going into the *next* frame rather than
        // a stale pre-outcome snapshot: without this ordering, a dialog
        // closed this frame by OK/Cancel would still count as "was open"
        // for `just_opened`'s purposes, so reopening the same dialog type on
        // the very next frame would wrongly skip its focus/select-all.
        self.dialog_was_open = self.state.dialog.is_some();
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
fn handle_keyboard(ctx: &egui::Context, state: &mut AppState) {
    if state.dialog.is_none() {
        let commands: Vec<Command> = ctx.input_mut(|input| {
            let mut commands = Vec::new();
            input.events.retain(|event| {
                let Some((key, modifiers)) = pressed_key(event) else {
                    return true;
                };
                if !modifiers.is_none() {
                    return true;
                }
                match keys::map_key(key, egui::Modifiers::NONE) {
                    Some(cmd) => {
                        commands.push(cmd);
                        false
                    }
                    None => true,
                }
            });
            commands
        });
        for cmd in commands {
            state.dispatch(cmd);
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
        // widget.)
        ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    } else {
        let (enter, esc) = ctx.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            )
        });
        if enter {
            state.confirm_dialog();
        } else if esc {
            state.cancel_dialog();
        }
    }
}

/// The `(key, modifiers)` of a pressed-key event, or `None` for any other
/// event (key releases, pointer/scroll events, text input, ...).
fn pressed_key(event: &egui::Event) -> Option<(egui::Key, egui::Modifiers)> {
    match event {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => Some((*key, *modifiers)),
        _ => None,
    }
}
