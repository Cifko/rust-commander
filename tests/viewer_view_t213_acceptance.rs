//! Independent acceptance tests for T213 (F42), the embedded-mode viewer UI
//! in `src/ui/viewer_view.rs` (host-window discovery, the embedded body, the
//! status bar, key filtering, and `AppState::poll_embeds`/`release_all_embeds`
//! as driven by that UI) plus the `Cancelled`/`Failed` split added to
//! `src/viewer/embed.rs` during this task's own review round.
//!
//! These deliberately live in a separate integration-test crate, driven
//! entirely through public API (`AppState::dispatch(Command::View)`,
//! `embed_host_window`, `poll_embeds`, `close_viewer`, `release_all_embeds`,
//! and the real `ui::viewer_view::show_windows` entry point - never
//! `viewer_view.rs`'s own private `discover_embed_host_window`/
//! `show_embedded_body` helpers, and never a literal `EmbedState`
//! construction), with an independently-written fake `ExternalAppHost` - per
//! this project's tester convention (see `tests/viewer_embed_t212_
//! acceptance.rs`'s own module doc comment).
//!
//! `src/ui/viewer_view.rs`'s own `#[cfg(test)] mod tests` already has
//! extensive direct coverage of `discover_embed_host_window` as a pure
//! function, of `place_example_scales_by_pixels_per_point_one_point_five`,
//! and of `embedded_messages_render_in_the_right_colours` (built from
//! `EmbedSession`'s own public API directly, not a real launch thread). This
//! file is deliberately *not* about re-running any of that; every test below
//! is new ground:
//! - host-window discovery's full state space, including a focus *flicker*
//!   (focused+rejected, then unfocused, then focused+accepted) driven
//!   through the real `show_windows`/`show_one` path, not `discover_embed_
//!   host_window` called directly;
//! - `Cancelled` vs `Failed`, each reached through a real background launch
//!   thread (`AppState::embed_host_window`), rendered through the real UI,
//!   and each confirmed to never call `release()` on close;
//! - the justification fix's own motivating case (the `Fallback` message
//!   wrapping at the viewer's own minimum width) checked geometrically for
//!   centering, not just that *a* message renders in *some* colour;
//! - one long, realistic walk through the *entire* `Command::View` ->
//!   `WaitingForHost` -> `Launching` -> `Searching` -> `Embedded` -> (two
//!   resizes) -> `Closed` -> Esc sequence in one continuous session, with an
//!   exact running count of `place()` calls throughout, not just within the
//!   already-`Embedded` portion;
//! - `release_all_embeds` across `Cancelled`/`Failed`/`Fallback`/`Closed`
//!   together with one genuinely `Embedded` viewer in the same call;
//! - F2/the movement keys confirmed inert specifically while `Cancelled`
//!   (previously only ever checked while `Embedded`), with Esc still
//!   closing.
//!
//! Sources: docs/DESIGN.md F42.4, F42.6, F42.7, F42.8, F42.12, Q235, Q236,
//! 5.22 ("The UI", the `Cancelled`/`Failed` split), and T213's own task
//! bullet list.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use commander::app::AppState;
use commander::command::Command;
use commander::panel::PanelState;
use commander::ui::palette::{Palette, ThemeSync};
use commander::ui::viewer_view::show_windows;
use commander::viewer::embed::{
    EmbedHandle, EmbedState, ExternalAppHost, ForeignWindow, HostError, HostWindow, LaunchedApp,
    PhysRect, EMBED_ALIVE_POLL_INTERVAL,
};

// ---- Shared test plumbing ------------------------------------------------

fn two_panel_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("placeholder.txt"), b"x").expect("write placeholder");
    std::fs::write(right_dir.path().join("placeholder.txt"), b"x").expect("write placeholder");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let state = AppState::new(left, right);
    (left_dir, right_dir, state)
}

/// Writes `name` into the left panel's own directory, re-lists the panel so
/// it is actually shown, and puts the cursor on it - the shared setup every
/// `Command::View` dispatch below starts from.
fn put_file_and_set_cursor(dir: &Path, state: &mut AppState, name: &str, contents: &[u8]) {
    std::fs::write(dir.join(name), contents).expect("write file");
    state.left = PanelState::open(dir.to_path_buf()).expect("reopen left");
    let pos = state
        .left
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} must be listed"));
    state.left.cursor = pos;
}

fn embed_state(state: &AppState, id: u64) -> EmbedState2<'_> {
    EmbedState2(
        &state
            .viewers
            .iter()
            .find(|v| v.id == id)
            .expect("viewer must still be open")
            .embed
            .as_ref()
            .expect("viewer must still be embedding")
            .state,
    )
}

/// A thin newtype so `matches!(embed_state(&state, id), ...)` below reads
/// exactly like every other test in this project's own T212/T211 files -
/// `matches!` needs a place expression, and returning `&EmbedState` directly
/// from a function whose borrow of `state` would otherwise outlive the
/// temporary involved reads awkwardly; this just derefs straight through.
struct EmbedState2<'a>(&'a EmbedState);
impl<'a> std::ops::Deref for EmbedState2<'a> {
    type Target = EmbedState;
    fn deref(&self) -> &EmbedState {
        self.0
    }
}

/// Spins real wall-clock polling until viewer `id`'s embed session has left
/// `Launching` - i.e. until the real background `host.launch` thread's
/// result has actually landed through `poll_embeds`.
fn wait_until_left_launching(state: &mut AppState, id: u64, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        state.poll_embeds(Instant::now());
        if !matches!(*embed_state(state, id), EmbedState::Launching) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for viewer {id}'s background launch thread to finish"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn key_event(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

// ---- A small, independently-written fake host ----------------------------
//
// Deliberately not reusing `tests/viewer_embed_t212_acceptance.rs`'s own
// `Fake` (it hardcodes `own_foreground_window` to `None`, which the focus-
// flicker test below needs to control) - a fresh, separately-written fake
// per this project's tester convention.

struct Fake {
    own_foreground: Mutex<Option<HostWindow>>,
    own_titled: Mutex<Vec<HostWindow>>,
    next_pid: Mutex<u32>,
    result_overrides: Mutex<HashMap<String, HostError>>,
    pid_overrides: Mutex<HashMap<String, Option<u32>>>,
    window_ready: Mutex<HashSet<u32>>,
    is_alive: Mutex<bool>,
    place_calls: Mutex<Vec<PhysRect>>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            own_foreground: Mutex::new(None),
            own_titled: Mutex::new(Vec::new()),
            next_pid: Mutex::new(5000),
            result_overrides: Mutex::new(HashMap::new()),
            pid_overrides: Mutex::new(HashMap::new()),
            window_ready: Mutex::new(HashSet::new()),
            is_alive: Mutex::new(true),
            place_calls: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    fn place_calls(&self) -> Vec<PhysRect> {
        self.place_calls.lock().unwrap().clone()
    }

    fn set_own_foreground(&self, w: Option<HostWindow>) {
        *self.own_foreground.lock().unwrap() = w;
    }

    /// `launch()` for a file named exactly `name` returns `Err(e)` instead
    /// of a normal `Ok`. Consumed once.
    fn set_error_for_file(&self, name: &str, e: HostError) {
        self.result_overrides
            .lock()
            .unwrap()
            .insert(name.to_string(), e);
    }

    /// `launch()` for a file named exactly `name` returns `Ok(LaunchedApp::
    /// new(pid))` with this exact `pid` (which may be `None`, Q235's "no
    /// process to track" case) instead of an auto-incrementing one.
    /// Consumed once.
    fn set_pid_for_file(&self, name: &str, pid: Option<u32>) {
        self.pid_overrides
            .lock()
            .unwrap()
            .insert(name.to_string(), pid);
    }

    /// From now on, `find_window` reports a window for `pid`.
    fn set_window_ready(&self, pid: u32) {
        self.window_ready.lock().unwrap().insert(pid);
    }

    fn set_is_alive(&self, v: bool) {
        *self.is_alive.lock().unwrap() = v;
    }
}

impl ExternalAppHost for Fake {
    fn supported(&self) -> bool {
        true
    }

    fn launch(&self, file: &Path, _cwd: &Path) -> Result<LaunchedApp, HostError> {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.calls.lock().unwrap().push(format!("launch({name})"));
        if let Some(e) = self.result_overrides.lock().unwrap().remove(&name) {
            return Err(e);
        }
        if let Some(pid) = self.pid_overrides.lock().unwrap().remove(&name) {
            return Ok(LaunchedApp::new(pid));
        }
        let mut next = self.next_pid.lock().unwrap();
        let pid = *next;
        *next += 1;
        Ok(LaunchedApp::new(Some(pid)))
    }

    fn handler_is_packaged(&self, _file: &Path) -> bool {
        false
    }

    fn own_foreground_window(&self, _title: &str) -> Option<HostWindow> {
        *self.own_foreground.lock().unwrap()
    }

    fn own_windows_titled(&self, _title: &str) -> Vec<HostWindow> {
        self.own_titled.lock().unwrap().clone()
    }

    fn find_window(&self, app: &LaunchedApp) -> Option<ForeignWindow> {
        let pid = app.pid?;
        let found = self.window_ready.lock().unwrap().contains(&pid);
        found.then_some(ForeignWindow(pid as isize))
    }

    fn has_exited(&self, _app: &LaunchedApp) -> bool {
        false
    }

    fn embed(&self, child: ForeignWindow, _parent: HostWindow) -> Result<EmbedHandle, HostError> {
        Ok(EmbedHandle::new(child))
    }

    fn place(&self, _h: &EmbedHandle, rect: PhysRect) {
        self.place_calls.lock().unwrap().push(rect);
    }

    fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
        *self.is_alive.lock().unwrap()
    }

    fn release(&self, h: EmbedHandle) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("release({:?})", h.window));
    }
}

// ---- The real immediate-viewport renderer, with per-frame config --------

#[derive(Clone, Copy)]
struct ViewportConfig {
    screen: egui::Vec2,
    focused: bool,
    pixels_per_point: f32,
}

/// Installs the real immediate-viewport renderer (mirroring `viewer_view.
/// rs`'s own `install_real_child_viewport_renderer`, independently rebuilt
/// here since that one is private to that module): reports `focused`/
/// `pixels_per_point` from `config`, feeds `pending_events` (drained once
/// per call, so an injected key only ever applies to the very next frame)
/// as that frame's own events, and stashes the child viewport's own
/// painted shapes into `captured_shapes` - a *real*, separately-run-and-
/// tessellated immediate viewport is its own pass with its own `FullOutput`
/// (unlike the `EmbeddedWindow` fallback, whose content is painted as an
/// `Area` inside the *root* pass, so the root's own `FullOutput.shapes`
/// already has it) - so a test that wants to inspect what the viewer
/// painted has to read it from here, not from the root `ctx.run_ui` call's
/// own return value.
fn install_renderer(
    config: Rc<RefCell<ViewportConfig>>,
    pending_events: Rc<RefCell<Vec<egui::Event>>>,
    captured_shapes: Rc<RefCell<Vec<egui::epaint::ClippedShape>>>,
) {
    egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
        let egui::ImmediateViewport {
            ids,
            builder: _,
            mut viewport_ui_cb,
        } = immediate_viewport;
        let cfg = *config.borrow();
        let events = std::mem::take(&mut *pending_events.borrow_mut());
        let mut input = egui::RawInput {
            viewport_id: ids.this,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, cfg.screen)),
            focused: cfg.focused,
            events,
            ..Default::default()
        };
        input.viewports.insert(
            ids.this,
            egui::ViewportInfo {
                focused: Some(cfg.focused),
                native_pixels_per_point: Some(cfg.pixels_per_point),
                ..Default::default()
            },
        );
        let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
        out.textures_delta.clear();
        *captured_shapes.borrow_mut() = out.shapes;
    });
}

fn root_frame(
    ctx: &egui::Context,
    state: &mut AppState,
    theme_sync: &mut ThemeSync,
) -> egui::FullOutput {
    root_frame_with_events(ctx, state, theme_sync, Vec::new())
}

/// A root-level frame with `events` pushed onto the *root* viewport's own
/// `RawInput` - used only by the plain-`egui::Context::default()` tests
/// below (no custom renderer installed), where the `EmbeddedWindow`
/// fallback shares the root pass's own input (see `viewer_view.rs`'s own
/// test module for why that is true there), so this is where a key event
/// actually needs to go for those tests.
fn root_frame_with_events(
    ctx: &egui::Context,
    state: &mut AppState,
    theme_sync: &mut ThemeSync,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1000.0, 700.0),
        )),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |_ui| {
        show_windows(ctx, state, theme_sync);
    });
    out.textures_delta.clear();
    out
}

fn collect_colored_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Color32)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Color32)>) {
        match shape {
            egui::Shape::Text(text_shape) => {
                if let Some(section) = text_shape.galley.job.sections.first() {
                    out.push((text_shape.galley.job.text.clone(), section.format.color));
                }
            }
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

fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    collect_colored_texts(shapes)
        .into_iter()
        .map(|(t, _)| t)
        .collect()
}

/// The exact text whose own painted rows (plural - one per wrapped line) are
/// wanted, each translated into absolute on-screen coordinates - used by the
/// justification-fix centering test below, which needs per-*line* geometry,
/// not just the whole label's own bounding rect.
fn text_row_rects(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<Vec<egui::Rect>> {
    fn walk(shape: &egui::Shape, text: &str, out: &mut Option<Vec<egui::Rect>>) {
        if out.is_some() {
            return;
        }
        match shape {
            egui::Shape::Text(text_shape) => {
                if text_shape.galley.job.text == text {
                    let rows = text_shape
                        .galley
                        .rows
                        .iter()
                        .map(|row| {
                            row.rect_without_leading_space()
                                .translate(text_shape.pos.to_vec2())
                        })
                        .collect();
                    *out = Some(rows);
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
            _ => {}
        }
    }
    let mut out = None;
    for clipped in shapes {
        walk(&clipped.shape, text, &mut out);
        if out.is_some() {
            break;
        }
    }
    out
}

// ---- 1. Host-window discovery survives a focus flicker, through the real
// show_one/show_windows path --------------------------------------------

/// Q236/5.22 "The UI": a rejected foreground-window report before the
/// 2-second wait expires must not be forwarded as a final answer (the
/// MAJOR fixed in this task's own review round) - exercised here across a
/// realistic multi-frame sequence (focused+rejected, then not focused, then
/// focused+accepted) driven through the *real* `show_windows`/`show_one`
/// pipeline, not `discover_embed_host_window` called directly. Confirms the
/// session actually ends up `Searching` (having started the launch with the
/// frame-3 window), not stuck in `WaitingForHost` and not a false
/// `Fallback`.
#[test]
fn host_discovery_survives_a_focus_flicker_through_the_real_ui_path() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(left_dir.path(), &mut state, "flicker.jpg", b"x");
    state.dispatch(Command::View);
    let id = state.viewers.last().expect("viewer opened").id;
    assert!(matches!(
        *embed_state(&state, id),
        EmbedState::WaitingForHost { .. }
    ));

    let config = Rc::new(RefCell::new(ViewportConfig {
        screen: egui::vec2(900.0, 640.0),
        focused: true,
        pixels_per_point: 1.0,
    }));
    let pending_events = Rc::new(RefCell::new(Vec::new()));
    let captured_shapes = Rc::new(RefCell::new(Vec::new()));
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    install_renderer(Rc::clone(&config), pending_events, captured_shapes);
    let mut theme_sync = ThemeSync::new();

    // Frame 1: focused, but the host rejects the foreground report (a real
    // case: a title mismatch, or focus already moved on again before this
    // frame). Must not be forwarded as "no window at all".
    host.set_own_foreground(None);
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert!(
        matches!(*embed_state(&state, id), EmbedState::WaitingForHost { .. }),
        "a rejected foreground report must keep waiting, not fall through to Fallback"
    );
    assert_eq!(
        state
            .viewers
            .iter()
            .find(|v| v.id == id)
            .unwrap()
            .embed
            .as_ref()
            .unwrap()
            .host_window,
        None
    );

    // Frame 2: focus lost entirely (a real case: the user clicked away
    // before the application ever got a chance to steal it, Q236's own
    // closing guarantee that this runs before the launch).
    config.borrow_mut().focused = false;
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert!(matches!(
        *embed_state(&state, id),
        EmbedState::WaitingForHost { .. }
    ));

    // Frame 3: focused again, and this time the host accepts it - well
    // before HOST_WINDOW_TIMEOUT (2s; this whole sequence runs in
    // microseconds), so this must be rule 2's own early acceptance, not
    // rule 3's "give up and ask own_windows_titled" fallback.
    config.borrow_mut().focused = true;
    host.set_own_foreground(Some(HostWindow(77)));
    root_frame(&ctx, &mut state, &mut theme_sync);

    wait_until_left_launching(&mut state, id, Duration::from_secs(5));
    assert_eq!(
        state
            .viewers
            .iter()
            .find(|v| v.id == id)
            .unwrap()
            .embed
            .as_ref()
            .unwrap()
            .host_window,
        Some(HostWindow(77)),
        "the frame-3 accepted report must be the one actually used to launch"
    );
    assert!(
        matches!(*embed_state(&state, id), EmbedState::Searching { .. }),
        "must have started the launch and now be looking for the application's own window - \
         not stuck, and not a false Fallback"
    );
}

// ---- 2. Cancelled vs Failed, through a real launch thread, rendered with
// the right colour, never released on close -----------------------------

/// Q235/5.22 (the `Cancelled`/`Failed` split added during this task's own
/// review round): `HostError::Cancelled` and `HostError::Launch` each
/// reached through `AppState::embed_host_window`'s real background launch
/// thread (not a synthetic `on_launched` call), each rendered through the
/// real UI in the right colour (`muted_text`/`error_text`), and each
/// confirmed to never call `host.release` on close - the user's own
/// cancellation is no more "something to release" than a genuine failure
/// is, since neither ever actually embedded anything.
#[test]
fn cancelled_and_failed_through_the_real_launch_thread_render_correctly_and_never_release() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(left_dir.path(), &mut state, "cancel.jpg", b"x");
    state.dispatch(Command::View);
    let id_cancel = state.viewers.last().expect("viewer opened").id;
    host.set_error_for_file("cancel.jpg", HostError::Cancelled);
    state.embed_host_window(id_cancel, Some(HostWindow(1)), Instant::now());
    wait_until_left_launching(&mut state, id_cancel, Duration::from_secs(5));
    assert!(matches!(
        *embed_state(&state, id_cancel),
        EmbedState::Cancelled(_)
    ));

    put_file_and_set_cursor(left_dir.path(), &mut state, "fail.jpg", b"y");
    state.dispatch(Command::View);
    let id_fail = state.viewers.last().expect("second viewer opened").id;
    host.set_error_for_file("fail.jpg", HostError::Launch("boom".to_string()));
    state.embed_host_window(id_fail, Some(HostWindow(2)), Instant::now());
    wait_until_left_launching(&mut state, id_fail, Duration::from_secs(5));
    assert!(matches!(
        *embed_state(&state, id_fail),
        EmbedState::Failed(_)
    ));

    let cancel_message = state
        .viewers
        .iter()
        .find(|v| v.id == id_cancel)
        .unwrap()
        .embed
        .as_ref()
        .unwrap()
        .message()
        .expect("Cancelled has a message");
    let fail_message = state
        .viewers
        .iter()
        .find(|v| v.id == id_fail)
        .unwrap()
        .embed
        .as_ref()
        .unwrap()
        .message()
        .expect("Failed has a message");
    assert_eq!(
        cancel_message,
        "No application was chosen to open cancel.jpg."
    );
    assert_eq!(
        fail_message,
        "Cannot open fail.jpg with its default application: boom"
    );

    let palette = Palette::from(&state.current_theme());
    let ctx = egui::Context::default();
    let mut theme_sync = ThemeSync::new();
    let out = root_frame(&ctx, &mut state, &mut theme_sync);
    let painted = collect_colored_texts(&out.shapes);

    let (_, cancel_color) = painted
        .iter()
        .find(|(t, _)| *t == cancel_message)
        .unwrap_or_else(|| panic!("cancelled message not painted, got {painted:?}"));
    assert_eq!(
        *cancel_color, palette.muted_text,
        "Cancelled (the user's own choice) must render in muted_text, not error_text"
    );

    let (_, fail_color) = painted
        .iter()
        .find(|(t, _)| *t == fail_message)
        .unwrap_or_else(|| panic!("failed message not painted, got {painted:?}"));
    assert_eq!(
        *fail_color, palette.error_text,
        "Failed (a genuine launch error) must render in error_text"
    );
    assert_ne!(
        *cancel_color, *fail_color,
        "sanity: the whole point of the split is that these two differ"
    );

    host.clear_calls();
    state.close_viewer(id_cancel);
    state.close_viewer(id_fail);
    assert!(
        host.calls().iter().all(|c| !c.starts_with("release(")),
        "neither Cancelled nor Failed ever embedded anything, so closing either must never \
         call release(): {:?}",
        host.calls()
    );
}

// ---- 3. The justification fix's own motivating case: a 2-line wrap whose
// second line is a single short word stays centred, not stretched --------

/// *The justification fix (ux review follow-up to T213):* `show_embedded_
/// body` used to paint with a plain `centered_and_justified` layout, whose
/// `cross_justify: true` stretches word/letter spacing on every line but the
/// last whenever a message wraps - `viewer_view.rs`'s own doc comment on
/// `show_embedded_body` records that the `Fallback` message already wraps
/// "below about 485pt of width, just above this viewer's own 480pt
/// minimum". This test renders that exact message at that exact minimum
/// width through the real UI and checks the painted *geometry*: each
/// wrapped row's own horizontal centre must line up with every other row's
/// (true centring), and the short last row must be nowhere near the
/// content area's full width (ruling out the old stretch-to-fill
/// behaviour).
#[test]
fn fallback_message_at_minimum_width_wraps_and_stays_centred_not_stretched() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(left_dir.path(), &mut state, "photo.jpg", b"x");
    state.dispatch(Command::View);
    let id = state.viewers.last().expect("viewer opened").id;
    // `pid: None` short-circuits straight to `Fallback` (Q235's "nothing to
    // track" case) - the fastest real path to the exact message this test
    // is about.
    host.set_pid_for_file("photo.jpg", None);
    state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
    wait_until_left_launching(&mut state, id, Duration::from_secs(5));
    assert!(matches!(*embed_state(&state, id), EmbedState::Fallback));

    let message = state
        .viewers
        .iter()
        .find(|v| v.id == id)
        .unwrap()
        .embed
        .as_ref()
        .unwrap()
        .message()
        .expect("Fallback has a message");
    assert_eq!(
        message,
        "photo.jpg could not be shown inside this window, so it opened in its own window."
    );

    let config = Rc::new(RefCell::new(ViewportConfig {
        // The viewer's own minimum inner size (480x560, `VIEWER_MIN_INNER_
        // SIZE`) - just above the width `viewer_view.rs`'s own doc comment
        // says this exact message wraps below.
        screen: egui::vec2(480.0, 560.0),
        focused: true,
        pixels_per_point: 1.0,
    }));
    let pending_events = Rc::new(RefCell::new(Vec::new()));
    let captured_shapes = Rc::new(RefCell::new(Vec::new()));
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    install_renderer(
        Rc::clone(&config),
        pending_events,
        Rc::clone(&captured_shapes),
    );
    let mut theme_sync = ThemeSync::new();

    root_frame(&ctx, &mut state, &mut theme_sync);
    let shapes = captured_shapes.borrow();
    let rows = text_row_rects(&shapes, &message).unwrap_or_else(|| {
        panic!(
            "fallback message not painted; texts were {:?}",
            collect_texts(&shapes)
        )
    });

    assert_eq!(
        rows.len(),
        2,
        "at this width the message must wrap into exactly 2 lines, with the second a single \
         short word (the task's own motivating case for the justification fix) - got {rows:?}"
    );
    let last = *rows.last().unwrap();
    let longest_width = rows.iter().map(|r| r.width()).fold(0.0_f32, f32::max);
    assert!(
        last.width() < longest_width * 0.8,
        "the last row must be meaningfully shorter than the longest row (a real wrap \
         happened), got last={:?} longest={longest_width}",
        last
    );
    assert!(
        last.width() < longest_width - 20.0,
        "the short last row must not have been stretched out to match the longer rows' \
         own width (the old cross_justify(true) bug) - last={:?} longest={longest_width}",
        last
    );

    // Centring: every row's own horizontal centre must line up with every
    // other row's, within rounding - true centring, not left-alignment
    // (which would instead line up every row's own *left* edge, and would
    // only coincide with this check if every row happened to have the same
    // width, which the wrap above already rules out).
    let first_center = (rows[0].min.x + rows[0].max.x) / 2.0;
    for (i, row) in rows.iter().enumerate() {
        let center = (row.min.x + row.max.x) / 2.0;
        assert!(
            (center - first_center).abs() < 1.0,
            "row {i}'s own centre ({center}) must line up with row 0's ({first_center}) - \
             got rows {rows:?}"
        );
    }
    // And not flush-left either: the shorter row's own left edge must
    // actually differ from the longest row's.
    let longest = rows
        .iter()
        .copied()
        .max_by(|a, b| a.width().partial_cmp(&b.width()).unwrap())
        .unwrap();
    assert!(
        (last.min.x - longest.min.x).abs() > 1.0 || rows.len() == 1,
        "the short row must not be flush-left with the longest row - got last={last:?} \
         longest={longest:?}"
    );
}

// ---- 4. One continuous, realistic walk through the entire real app wiring,
// with an exact running place() count throughout -------------------------

/// The full real path: `Command::View` on an embeddable file opens a
/// `WaitingForHost` session; the real `show_one` host-window discovery
/// finds our own viewer window and starts the launch (`Launching`); the
/// real background thread resolves to `Searching`; the fake reports the
/// application's own window and this moves to `Embedded`; the window is
/// resized twice (each an actual `place()` call, and a same-size re-render
/// in between that must *not* call `place()` again, per F42.12's own
/// rule); the fake then reports the process exited (`Closed`); and Esc
/// closes the viewer. Every status-bar/message/colour transition is
/// checked at each stage, and `place()`'s own running count is checked
/// after every single step of the walk, not just within the already-
/// `Embedded` portion.
#[test]
fn full_walk_from_command_view_through_embedding_two_resizes_closing_and_esc() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    let config = Rc::new(RefCell::new(ViewportConfig {
        screen: egui::vec2(900.0, 640.0),
        focused: true,
        pixels_per_point: 1.0,
    }));
    let pending_events = Rc::new(RefCell::new(Vec::new()));
    let captured_shapes = Rc::new(RefCell::new(Vec::new()));
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    install_renderer(
        Rc::clone(&config),
        Rc::clone(&pending_events),
        Rc::clone(&captured_shapes),
    );
    let mut theme_sync = ThemeSync::new();

    // Step 1: Command::View opens the viewer in embedded mode.
    put_file_and_set_cursor(left_dir.path(), &mut state, "walk.jpg", b"hello");
    state.dispatch(Command::View);
    let id = state.viewers.last().expect("viewer opened").id;
    assert!(
        state.viewers.last().unwrap().embed.is_some(),
        "an embeddable extension with the setting on must start an embed session"
    );
    assert!(matches!(
        *embed_state(&state, id),
        EmbedState::WaitingForHost { .. }
    ));

    // Step 2: the real show_one/discover_embed_host_window path finds our
    // own viewer window and starts the launch.
    host.set_own_foreground(Some(HostWindow(9)));
    host.set_pid_for_file("walk.jpg", Some(42));
    root_frame(&ctx, &mut state, &mut theme_sync);
    wait_until_left_launching(&mut state, id, Duration::from_secs(5));
    assert!(
        matches!(*embed_state(&state, id), EmbedState::Searching { .. }),
        "host window found and a pid to track -> Searching"
    );
    assert_eq!(host.place_calls().len(), 0, "nothing embedded yet");

    // Step 3: the fake reports the application's own window; the next poll
    // embeds it.
    host.set_window_ready(42);
    state.poll_embeds(Instant::now());
    assert!(matches!(
        *embed_state(&state, id),
        EmbedState::Embedded { .. }
    ));
    assert!(
        state
            .viewers
            .iter()
            .find(|v| v.id == id)
            .unwrap()
            .embed
            .as_ref()
            .unwrap()
            .message()
            .is_none(),
        "F42.4: Embedded shows no message at all"
    );

    // Step 4: the first Embedded render always places once (`last_rect` was
    // None).
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert_eq!(
        host.place_calls().len(),
        1,
        "the first Embedded render must place the window"
    );
    let texts = collect_texts(&captured_shapes.borrow());
    assert!(
        texts.iter().any(|t| t == "Embedded"),
        "status bar must show Embedded, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Esc: close"),
        "status bar must show the Esc: close hint, got {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains('%')),
        "no % while embedded, got {texts:?}"
    );

    // A no-op re-render at the very same size must not call place() again.
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert_eq!(
        host.place_calls().len(),
        1,
        "an unchanged size must not place() again"
    );

    // Step 5: first actual resize - exactly one more place() call.
    config.borrow_mut().screen = egui::vec2(950.0, 700.0);
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert_eq!(
        host.place_calls().len(),
        2,
        "the first resize must place() exactly once more"
    );

    // Another no-op re-render at that new size.
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert_eq!(
        host.place_calls().len(),
        2,
        "re-rendering the resized size again must not place() a third time"
    );

    // Step 6: second actual resize - exactly one more place() call.
    config.borrow_mut().screen = egui::vec2(1024.0, 768.0);
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert_eq!(
        host.place_calls().len(),
        3,
        "the second resize must place() exactly once more"
    );

    // Step 7: the fake reports the process exited (the aliveness check is
    // gated to EMBED_ALIVE_POLL_INTERVAL, so this advances the clock past
    // it directly rather than sleeping for real).
    host.set_is_alive(false);
    state.poll_embeds(Instant::now() + EMBED_ALIVE_POLL_INTERVAL);
    assert!(matches!(*embed_state(&state, id), EmbedState::Closed));
    assert_eq!(
        host.place_calls().len(),
        3,
        "moving to Closed must never itself call place() again"
    );

    let palette = Palette::from(&state.current_theme());
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert_eq!(
        host.place_calls().len(),
        3,
        "rendering the Closed message must not call place() either"
    );
    let painted = collect_colored_texts(&captured_shapes.borrow());
    let (_, closed_color) = painted
        .iter()
        .find(|(t, _)| t == "The application showing walk.jpg was closed.")
        .unwrap_or_else(|| panic!("closed message not painted, got {painted:?}"));
    assert_eq!(*closed_color, palette.muted_text);
    let texts: Vec<_> = painted.iter().map(|(t, _)| t.clone()).collect();
    assert!(
        texts.iter().any(|t| t == "Embedded"),
        "status bar must still show Embedded while Closed, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Esc: close"),
        "status bar must still show Esc: close, got {texts:?}"
    );

    // Step 8: Esc closes the viewer - release() must never be called
    // (Closed already dropped its handle without one).
    host.clear_calls();
    pending_events
        .borrow_mut()
        .push(key_event(egui::Key::Escape));
    root_frame(&ctx, &mut state, &mut theme_sync);
    assert!(
        !state.viewers.iter().any(|v| v.id == id),
        "Esc must close the viewer"
    );
    assert!(
        host.calls().iter().all(|c| !c.starts_with("release(")),
        "closing an already-Closed viewer must never call release(): {:?}",
        host.calls()
    );
    assert_eq!(
        host.place_calls().len(),
        3,
        "closing must never call place() again either"
    );
}

// ---- 5. release_all_embeds across Cancelled/Failed/Fallback/Closed plus one
// genuinely Embedded viewer, in a single call -----------------------------

/// F42.8 (5.22 "Exit"): closing the main window releases every genuinely
/// `Embedded` viewer and leaves every other embed state - `Cancelled`
/// included, the new state this task's own review round added - cleanly
/// dropped with no `release()` call, exactly like `Failed`/`Fallback`/
/// `Closed`. All five viewers share one `release_all_embeds()` call, so a
/// bug that let one state's handling leak into another's would show up as
/// either a missing or an extra `release(...)` in the one list below.
#[test]
fn release_all_embeds_only_releases_the_genuinely_embedded_one_among_five() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    // Cancelled.
    put_file_and_set_cursor(left_dir.path(), &mut state, "cancel.jpg", b"a");
    state.dispatch(Command::View);
    let id_cancel = state.viewers.last().unwrap().id;
    host.set_error_for_file("cancel.jpg", HostError::Cancelled);
    state.embed_host_window(id_cancel, Some(HostWindow(1)), Instant::now());
    wait_until_left_launching(&mut state, id_cancel, Duration::from_secs(5));
    assert!(matches!(
        *embed_state(&state, id_cancel),
        EmbedState::Cancelled(_)
    ));

    // Failed.
    put_file_and_set_cursor(left_dir.path(), &mut state, "fail.jpg", b"b");
    state.dispatch(Command::View);
    let id_fail = state.viewers.last().unwrap().id;
    host.set_error_for_file("fail.jpg", HostError::Launch("boom".to_string()));
    state.embed_host_window(id_fail, Some(HostWindow(2)), Instant::now());
    wait_until_left_launching(&mut state, id_fail, Duration::from_secs(5));
    assert!(matches!(
        *embed_state(&state, id_fail),
        EmbedState::Failed(_)
    ));

    // Fallback (no pid to track).
    put_file_and_set_cursor(left_dir.path(), &mut state, "nopid.jpg", b"c");
    state.dispatch(Command::View);
    let id_fallback = state.viewers.last().unwrap().id;
    host.set_pid_for_file("nopid.jpg", None);
    state.embed_host_window(id_fallback, Some(HostWindow(3)), Instant::now());
    wait_until_left_launching(&mut state, id_fallback, Duration::from_secs(5));
    assert!(matches!(
        *embed_state(&state, id_fallback),
        EmbedState::Fallback
    ));

    // Closed (embedded, then the process exits).
    put_file_and_set_cursor(left_dir.path(), &mut state, "closed.jpg", b"d");
    state.dispatch(Command::View);
    let id_closed = state.viewers.last().unwrap().id;
    host.set_pid_for_file("closed.jpg", Some(900));
    state.embed_host_window(id_closed, Some(HostWindow(4)), Instant::now());
    wait_until_left_launching(&mut state, id_closed, Duration::from_secs(5));
    host.set_window_ready(900);
    state.poll_embeds(Instant::now());
    assert!(matches!(
        *embed_state(&state, id_closed),
        EmbedState::Embedded { .. }
    ));
    host.set_is_alive(false);
    state.poll_embeds(Instant::now() + EMBED_ALIVE_POLL_INTERVAL);
    assert!(matches!(
        *embed_state(&state, id_closed),
        EmbedState::Closed
    ));

    // Back to alive for the final, genuinely Embedded viewer.
    host.set_is_alive(true);
    put_file_and_set_cursor(left_dir.path(), &mut state, "embedded.jpg", b"e");
    state.dispatch(Command::View);
    let id_embedded = state.viewers.last().unwrap().id;
    host.set_pid_for_file("embedded.jpg", Some(901));
    state.embed_host_window(id_embedded, Some(HostWindow(5)), Instant::now());
    wait_until_left_launching(&mut state, id_embedded, Duration::from_secs(5));
    host.set_window_ready(901);
    state.poll_embeds(Instant::now());
    assert!(matches!(
        *embed_state(&state, id_embedded),
        EmbedState::Embedded { .. }
    ));

    host.clear_calls();
    state.release_all_embeds();

    let releases: Vec<_> = host
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("release("))
        .collect();
    assert_eq!(
        releases.len(),
        1,
        "only the one genuinely Embedded viewer must ever be released: {releases:?}"
    );

    for id in [id_cancel, id_fail, id_fallback, id_closed, id_embedded] {
        assert!(
            state.viewers.iter().any(|v| v.id == id),
            "release_all_embeds must not close any viewer itself"
        );
        assert!(
            state
                .viewers
                .iter()
                .find(|v| v.id == id)
                .unwrap()
                .embed
                .is_none(),
            "release_all_embeds must take every embed session it finds, state {id} included"
        );
    }
}

// ---- 6. F2/the movement keys are inert while Cancelled, not just Embedded,
// with Esc still closing ---------------------------------------------------

/// F42.6's key filtering (`viewer.embed.is_some()`, regardless of which
/// `EmbedState` it actually holds) is only ever exercised by the existing
/// suite while genuinely `Embedded`. This drives the exact same filtering
/// through the real UI while `Cancelled` instead - a state that, unlike
/// `Embedded`, was never a real OS window to reparent in the first place,
/// so there is nothing for a stray F2/PageDown to accidentally reach either
/// way, but the viewer's own `Viewer::mode`/`top` must still never move
/// in response to them, and Esc must still close it.
#[test]
fn f2_and_movement_keys_are_inert_while_cancelled_but_esc_still_closes() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(
        left_dir.path(),
        &mut state,
        "cancel.jpg",
        b"line one\nline two\nline three\n",
    );
    state.dispatch(Command::View);
    let id = state.viewers.last().unwrap().id;
    host.set_error_for_file("cancel.jpg", HostError::Cancelled);
    state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
    wait_until_left_launching(&mut state, id, Duration::from_secs(5));
    assert!(matches!(*embed_state(&state, id), EmbedState::Cancelled(_)));

    let original_mode = state.viewers.iter().find(|v| v.id == id).unwrap().mode;
    let original_top = state.viewers.iter().find(|v| v.id == id).unwrap().top;

    let ctx = egui::Context::default();
    let mut theme_sync = ThemeSync::new();

    root_frame_with_events(
        &ctx,
        &mut state,
        &mut theme_sync,
        vec![key_event(egui::Key::F2), key_event(egui::Key::PageDown)],
    );

    assert_eq!(
        state.viewers.len(),
        1,
        "F2/PageDown must not close a Cancelled viewer"
    );
    let v = state.viewers.iter().find(|v| v.id == id).unwrap();
    assert_eq!(
        v.mode, original_mode,
        "F2 must do nothing while Cancelled (Q241: no Text/Hex here)"
    );
    assert_eq!(
        v.top, original_top,
        "the movement keys must do nothing while Cancelled"
    );

    root_frame_with_events(
        &ctx,
        &mut state,
        &mut theme_sync,
        vec![key_event(egui::Key::Escape)],
    );
    assert!(
        !state.viewers.iter().any(|v| v.id == id),
        "Esc must still close a Cancelled viewer"
    );
    assert!(
        host.calls().iter().all(|c| !c.starts_with("release(")),
        "closing a Cancelled viewer must never call release(): {:?}",
        host.calls()
    );
}
