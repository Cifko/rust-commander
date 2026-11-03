//! Renders every open viewer window (F36, T131): the built-in file viewer,
//! a separate OS window per [`crate::viewer::Viewer`] (`AppState::viewers`),
//! opened by F3 when the `Viewer` setting is empty (F36.1,
//! `AppState::open_internal_viewer` in `app.rs`). The content area painted
//! here stays empty (besides F36.11's status bar) until `viewer/text.rs`/
//! `viewer/hex.rs` (T132/T133) give it something to show.
//!
//! [`show_windows`] follows `ui/queue_view.rs::show_window`'s exact shape
//! (DESIGN.md section 5.4 "Windows") once per currently open viewer id: an
//! egui immediate viewport (`ctx.show_viewport_immediate`) keyed on
//! `ViewportId::from_hash_of(("viewer_window", id))`, with the title
//! `<path> - Viewer`, an initial inner size of 900x640 and a minimum of
//! 480x320 (F36.4); its own `ThemeSync::begin_pass`/`end_pass` pair around
//! its content (F10.5/F13, 5.4 "Theme sync"); the native close button read
//! only on `Immediate`/`Deferred` (`settings_view::show_window`'s own doc
//! comment has why that, and `CentralPanel`, must not run on the
//! `EmbeddedWindow` fallback); and its content wrapped in
//! `egui::CentralPanel`, except on that fallback.
//!
//! Unlike Settings/Queue, there is no single flag gating whether this runs
//! at all (F36.4: "Any number of viewers can be open at once, several on
//! the same file included") - instead, `CommanderApp::frame` always calls
//! [`show_windows`] unconditionally, which snapshots every open id up front
//! (so closing one mid-loop can never skip or misindex another) and shows
//! one viewport per id. Not calling `show_viewport_immediate` for a given id
//! on a later frame is what closes that one native window
//! (`AppState::close_viewer`, applied by [`show_windows`] right after
//! [`show_one`]'s own callback returns, never from inside it - dropping the
//! `Viewer` this way drops its `FileSource`'s open file handle).
//!
//! Keys (F36.5) are read from this viewport's own input (so a viewer never
//! reacts to the main window's key events, and vice versa, F36.4) through
//! [`viewer_key_actions`]/`ui/keys.rs::map_viewer_key`, guarded to
//! `ctx.current_pass_index() == 0` (DESIGN.md 5.4 "Repeat passes (F13.4)").
//! That guard matters more here than it does for Queue's plain Esc:
//! `ToggleMode` is not idempotent (it flips `mode`), so re-applying it on a
//! theme-change repeat pass would silently flip the mode straight back,
//! masking the very theme change that triggered the repeat pass.

use eframe::egui;

use crate::app::AppState;
use crate::format::format_size;
use crate::ui::keys::map_viewer_key;
use crate::ui::palette::{Palette, ThemeSync};
use crate::viewer::{ViewMode, ViewerAction};

/// DESIGN.md section 5.4 "Windows": shows one viewport per currently open
/// viewer (F36.4), following `ui/queue_view.rs::show_window`'s pattern (see
/// this module's own doc comment for exactly how, and for why - unlike
/// Settings/Queue - there is no single flag to gate the whole call on).
/// Called unconditionally, every frame, from `ui/mod.rs::CommanderApp::frame`,
/// right after `queue_view::show_window`.
pub fn show_windows(ctx: &egui::Context, state: &mut AppState, theme_sync: &mut ThemeSync) {
    // Snapshotted up front: `show_one` below may remove the very `Viewer`
    // this loop is iterating over (closing one viewer this frame must never
    // skip or misindex another still-open one that comes after it).
    let ids: Vec<u64> = state.viewers.iter().map(|viewer| viewer.id).collect();
    for id in ids {
        if show_one(ctx, state, theme_sync, id) {
            state.close_viewer(id);
        }
    }
}

/// Shows the one viewer window with this `id`, returning whether it should
/// now close (Esc/`ViewerAction::Close`, or the native close button on
/// `Immediate`/`Deferred` - F36.4). [`show_windows`] applies that by calling
/// `AppState::close_viewer` itself, *outside* this function's own
/// `show_viewport_immediate` callback.
fn show_one(
    ctx: &egui::Context,
    state: &mut AppState,
    theme_sync: &mut ThemeSync,
    id: u64,
) -> bool {
    let Some(viewer) = state.viewers.iter().find(|viewer| viewer.id == id) else {
        return false;
    };
    let title = format!("{} - Viewer", viewer.path.display());
    let viewport_id = egui::ViewportId::from_hash_of(("viewer_window", id));
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([900.0, 640.0])
        .with_min_inner_size([480.0, 320.0]);

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);

        let Some(viewer) = state.viewers.iter_mut().find(|viewer| viewer.id == id) else {
            // The viewer vanished while this very pass was running (not
            // reachable today - only `show_windows`, right after this
            // callback returns, ever removes one - but asking for it to
            // close is the safe response if that ever changes).
            return true;
        };

        // F36.4: "It gets keyboard focus when it opens" - the one-shot flag
        // `settings_focus_request`/`queue_focus_request` already use the
        // shape of, cleared the moment it's acted on. `child_ctx` is already
        // scoped to this viewport, so a plain `send_viewport_cmd` (no
        // explicit target) reaches it.
        if viewer.focus_pending {
            child_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            viewer.focus_pending = false;
        }

        let mut key_requests_close = false;
        for action in viewer_key_actions(&child_ctx) {
            if action == ViewerAction::Close {
                key_requests_close = true;
                break;
            }
            viewer.apply(action);
        }

        // See `settings_view::show_window`'s doc comment for exactly why
        // this is only read on `Immediate`/`Deferred`, never on the
        // `EmbeddedWindow` fallback (where it would misread the *root*
        // viewport's own close request).
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        let should_close = key_requests_close || close_clicked;

        let mode = viewer.mode;
        let len = viewer.source.len();

        let draw_content = |ui: &mut egui::Ui| show_content(ui, id, mode, len, &palette);
        if class == egui::ViewportClass::EmbeddedWindow {
            draw_content(ui);
        } else {
            egui::CentralPanel::default().show(ui, draw_content);
        }

        // Only while the window is still open - see `settings_view::
        // show_window`'s doc comment on its own matching `end_pass` call for
        // why running this after the window has just closed would paint one
        // stray empty frame into a viewport egui is about to drop anyway.
        if !should_close {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }

        should_close
    })
}

/// Reads this viewport's own input for every [`ViewerAction`] that
/// `ui/keys.rs::map_viewer_key` maps a key-press event in it to, in the order
/// the events occurred - consuming each matched event (so nothing else in
/// this pass could also react to it), the same way `ui/mod.rs`'s own
/// `input.events.retain` key-handling loop and `consume_key` calls do for the
/// main window - and guarded to `ctx.current_pass_index() == 0` (DESIGN.md
/// 5.4 "Repeat passes (F13.4)"; this module's own doc comment has why that
/// matters more here than it does for Queue's plain Esc). The caller applies
/// the returned actions in order, stopping at the first `Close` (see its own
/// comment) rather than this function stopping early, so that every mapped
/// key event in the batch is consumed here regardless of where `Close` falls
/// among them.
fn viewer_key_actions(ctx: &egui::Context) -> Vec<ViewerAction> {
    if ctx.current_pass_index() != 0 {
        return Vec::new();
    }
    ctx.input_mut(|input| {
        let mut actions = Vec::new();
        input.events.retain(|event| {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if let Some(mapped) = map_viewer_key(*key, *modifiers) {
                    actions.push(mapped);
                    return false;
                }
            }
            true
        });
        actions
    })
}

/// The viewer window's whole content: for now, just F36.11's status bar
/// along the bottom, over an otherwise empty central area - the Text/Hex
/// rendering itself is T132/T133's job. `id` keys the bottom panel's own
/// `egui::Id` so two viewer windows open at once never share one (both
/// windows' content lives under the same `egui::Context`/`Memory`, under the
/// embedded-viewport fallback - DESIGN.md section 3).
// `egui::Panel::bottom` is this egui version's bottom-docked panel (the
// renamed `TopBottomPanel::bottom` of earlier egui versions).
fn show_content(ui: &mut egui::Ui, id: u64, mode: ViewMode, len: u64, palette: &Palette) {
    egui::Panel::bottom(egui::Id::new(("viewer_status_bar", id))).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(match mode {
                ViewMode::Text => "Text",
                ViewMode::Hex => "Hex",
            });
            ui.label(format!("{} bytes", format_size(len)));
            // F36.11: "100 when the end of the file is visible or the file
            // is empty" - fixed at 100% until T132/T133 give this window any
            // scroll position of its own to compute it from.
            ui.label("100%");
            ui.colored_label(
                palette.muted_text,
                match mode {
                    ViewMode::Text => "F2 Hex",
                    ViewMode::Hex => "F2 Text",
                },
            );
            ui.colored_label(palette.muted_text, "Esc Close");
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::PanelState;
    use crate::viewer::Viewer;
    use std::io::Cursor;
    use std::path::PathBuf;

    fn state_with_no_viewers() -> AppState {
        let dir = std::env::temp_dir();
        let left = PanelState::open(dir.clone()).expect("open");
        let right = PanelState::open(dir).expect("open");
        AppState::new(left, right)
    }

    fn viewer_over(id: u64, bytes: &[u8]) -> Viewer {
        let len = bytes.len() as u64;
        let source = crate::viewer::FileSource::new(Box::new(Cursor::new(bytes.to_vec())), len);
        Viewer::from_source(id, PathBuf::from(r"D:\x\a.txt"), source)
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 640.0),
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

    fn render(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        input: egui::RawInput,
    ) -> Vec<String> {
        let mut out = ctx.run_ui(input, |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        out.textures_delta.clear();
        collect_texts(&out.shapes)
    }

    /// F36.11/T131: one viewer window shows its mode (`Text`, to start,
    /// F36.1) and `<n> bytes` in its status bar.
    #[test]
    fn one_viewer_shows_text_mode_and_byte_count() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        assert!(texts.iter().any(|t| t == "Text"), "got {texts:?}");
        assert!(texts.iter().any(|t| t == "5 bytes"), "got {texts:?}");
        assert!(
            !texts.iter().any(|t| t == "Hex"),
            "must start in Text mode, got {texts:?}"
        );
    }

    /// F36.5/T131: an F2 key event switches that viewer to Hex mode.
    #[test]
    fn f2_event_switches_to_hex_mode() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // First frame: establish the window (and consume the one-shot focus
        // request) before the key event that matters.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(texts.iter().any(|t| t == "Hex"), "got {texts:?}");
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);
    }

    /// `viewer_key_actions` must not drop any mapped key event beyond the
    /// first one found in a frame's input batch: two F2 events queued in the
    /// same frame toggle the mode twice (Text -> Hex -> Text), not once.
    #[test]
    fn two_f2_events_in_one_frame_both_toggle_the_mode() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers[0].mode, ViewMode::Text);
    }

    /// F36.4: a `Close` action stops processing the rest of that frame's
    /// mapped key events for the viewer that produced it - Esc queued before
    /// F2 closes the first viewer and, because both key events are consumed
    /// by it regardless, never lets the F2 leak through to toggle the second
    /// (surviving) viewer's mode either.
    #[test]
    fn esc_before_f2_closes_without_toggling_mode() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        state.viewers.push(viewer_over(2, b"world"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers.len(), 1, "exactly one viewer must close");
        assert_eq!(state.viewers[0].id, 2, "the second viewer must survive");
        assert_eq!(
            state.viewers[0].mode,
            ViewMode::Text,
            "F2 must not reach the surviving viewer either"
        );
    }

    /// F36.4/T131: Esc closes exactly the one viewer window that consumed
    /// it, leaving a second open viewer untouched - under the headless
    /// `ViewportClass::EmbeddedWindow` fallback both windows share one
    /// `RawInput`, so the first one shown each frame (`AppState::viewers`'
    /// own order) consumes the key before the second ever sees it.
    #[test]
    fn esc_removes_one_viewer_and_leaves_a_second_one() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        state.viewers.push(viewer_over(2, b"world"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers.len(), 1, "exactly one viewer must close");
        assert_eq!(state.viewers[0].id, 2, "the second viewer must survive");
    }

    /// F36.11: the muted hint text names the key that actually does
    /// something in the mode currently shown.
    #[test]
    fn hint_text_names_the_mode_specific_toggle_key() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(texts.iter().any(|t| t == "F2 Hex"), "got {texts:?}");
        assert!(texts.iter().any(|t| t == "Esc Close"), "got {texts:?}");
    }
}
