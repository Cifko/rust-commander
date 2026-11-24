//! Binary entry point: opens the `Commander` window.

use commander::app::{
    combine_startup_errors, location_load_error_message, missing_custom_settings_message,
    settings_load_error_message, AppState, Dialog,
};
use commander::panel::PanelState;
use commander::settings::{
    default_app_dir, load_from, read_location_file, LoadOutcome, LocationOutcome, Settings,
    SettingsLocation,
};
use commander::ui::{install_main_window_fonts, min_inner_size_floor, CommanderApp};
#[cfg(windows)]
use commander::window_geometry;
use std::sync::Arc;

/// F39.1-F39.5/T175 (5.19 "`WinPointerProbe` (Windows)"): the main window's
/// raw HWND, as an `isize`, read once here via
/// `window_geometry::win32_hwnd` - the same `raw_window_handle::
/// HasWindowHandle`/`RawWindowHandle::Win32` extraction
/// `window_geometry::set_window_cloaked` already does on `cc` just below,
/// factored into one place (code review round 2/T175 MINOR 6) rather than
/// copied twice. `WinPointerProbe::client_pos` needs it on every later
/// frame to find the OS pointer position during a drag in (Q195). `None`
/// when `cc`'s handle isn't a Win32 one (not a Win32 backend, or
/// temporarily unavailable) - `ui/mod.rs` then falls back to the active
/// panel, the same as a `None` from `WinPointerProbe` itself.
#[cfg(windows)]
fn main_window_hwnd(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    window_geometry::win32_hwnd(cc)
}

fn main() -> anyhow::Result<()> {
    // T231 (diagnostics, no F-number): installed first, before anything
    // else, so even a panic very early in startup still lands in
    // `crash.log` - a release build has no console
    // (`windows_subsystem = "windows"` above) for a panic's message and
    // backtrace to go to otherwise. Run exactly once, outside the retry
    // below (T263) - never inside `run_ui_once`, which would stack a new
    // hook on top of the previous one on every retry.
    commander::crash_log::install();

    // T263 (diagnostics, no F-number): runs `run_ui_once` under
    // `panic_retry`'s policy instead of calling it directly, so a panic that
    // escapes `eframe::run_native` (e.g. the egui-wgpu shared-staging-buffer
    // race T263 documents in DESIGN.md) restarts the UI instead of ending
    // the process - the one thing the user ruled out after a real crash in
    // everyday use. `cleanup_session` below still runs exactly once, after
    // the whole retry loop, whatever its outcome.
    let result = commander::panic_retry::run_with_panic_retry(
        commander::panic_retry::DEFAULT_POLICY,
        run_ui_once,
    );

    // T186 (F40.8, Q208, 5.20 "Temporary files"): best-effort removal of
    // this process's whole F40.8 temp-file session, after the event loop
    // has fully exited - whether it ran cleanly or returned an error below.
    // A file still locked by another program, or a leftover from a crashed
    // session, is an explicit non-goal; `cleanup_session` itself swallows
    // its own errors.
    commander::archive::temp::cleanup_session();

    result
}

/// Everything from reading the startup cwd through `eframe::run_native`
/// returning, moved out of `main` (T263) so `run_with_panic_retry` can call
/// it again from scratch - a fresh window, `AppState` and `CommanderApp`,
/// and freshly reloaded settings - after a panic escapes `run_native`.
/// Nothing from a failed attempt can be reused anyway: `run_native`'s
/// creation closure below is a one-shot that consumes what it captures.
fn run_ui_once() -> anyhow::Result<()> {
    // Both panels start at the process's current working directory (F1.1,
    // Q17).
    let cwd = std::env::current_dir()
        .map_err(|e| anyhow::anyhow!("failed to get the current directory: {e}"))?;
    let left = PanelState::open(cwd.clone())
        .map_err(|e| anyhow::anyhow!("failed to open \"{}\": {e}", cwd.display()))?;
    let right = PanelState::open(cwd.clone())
        .map_err(|e| anyhow::anyhow!("failed to open \"{}\": {e}", cwd.display()))?;

    // F6.6/F6.9 startup load: `main.rs` is the only place that builds a real
    // `SettingsLocation` and calls `settings::read_location_file`/
    // `settings::load_from` (DESIGN.md section 5.2 "Settings file").
    // `default_app_dir` returning `None` (F6.9, `APPDATA` unset) leaves
    // `settings_location` at `None` - "no location file is read and nothing
    // is loaded (defaults are used silently)".
    let app_dir = default_app_dir();
    let mut startup_errors: Vec<String> = Vec::new();
    let settings_location = app_dir.clone().map(|app_dir| {
        // The location file is read first, to find the settings folder,
        // before `settings.toml` is loaded from it (F6.6).
        match read_location_file(&app_dir) {
            LocationOutcome::Default => SettingsLocation::in_app_dir(app_dir),
            LocationOutcome::Custom(folder) => SettingsLocation { app_dir, folder },
            LocationOutcome::Invalid { reason } => {
                startup_errors.push(location_load_error_message(
                    &app_dir.join(commander::settings::LOCATION_FILE_NAME),
                    &reason,
                ));
                SettingsLocation::in_app_dir(app_dir)
            }
        }
    });
    let mut settings = Settings::default();
    if let Some(loc) = &settings_location {
        match load_from(&loc.file()) {
            LoadOutcome::Loaded(loaded) => settings = loaded,
            // F6.6: "Settings file missing in the app folder: defaults are
            // used silently" - but a *custom* settings folder's missing file
            // (Q40) gets an Error dialog instead (`loc.is_default()` tells
            // the two apart).
            LoadOutcome::Missing => {
                if !loc.is_default() {
                    startup_errors.push(missing_custom_settings_message(&loc.file()));
                }
            }
            LoadOutcome::Invalid { reason } => {
                startup_errors.push(settings_load_error_message(&loc.file(), &reason));
            }
        }
    }
    // F41.4/F41.18/T206 (5.21 "The real connector"): `known_hosts` always
    // lives in the fixed app folder (`default_app_dir`), never the -
    // possibly moved (F6.15) - settings folder (`remote::known_hosts`'s own
    // module doc: "never the settings folder"). `app_dir` is `None` only
    // when `APPDATA` is unset (F6.9, the same case `settings_location`
    // above leaves at `None`); `KnownHosts::load(None)` already handles
    // that silently (in-memory only, nothing trusted persists).
    let known_hosts_path = app_dir.map(|dir| dir.join("known_hosts"));
    let (known_hosts, known_hosts_error) =
        commander::remote::KnownHosts::load(known_hosts_path.clone());
    if let Some(reason) = known_hosts_error {
        // `load` only ever reports an error when it was given a path to try
        // (its `None` branch never does), so `known_hosts_path` is always
        // `Some` here - F6.6's single startup Error dialog collects it
        // alongside the settings/location errors above.
        if let Some(path) = &known_hosts_path {
            startup_errors.push(commander::app::known_hosts_load_error_message(
                path, &reason,
            ));
        }
    }

    // F6.6: "If more than one of these errors happens, a single Error dialog
    // shows all the messages, one paragraph each."
    let startup_error = combine_startup_errors(&startup_errors);

    // F33.4-F33.7/T111 (5.18 "Restoring"): `saved` is `settings.window` as
    // loaded above, read out here (before `settings` is moved into `state`
    // in the creation closure below) since `NativeOptions.window_builder`
    // must be set on `native_options` before `run_native` is even called -
    // earlier than that closure runs. `WindowSettings` is `Copy`, so reading
    // it out like this does not disturb `settings` itself. Windows only
    // (F33.8).
    #[cfg(windows)]
    let saved = settings.window;

    // MINOR 3 (code reviewer): mutated only inside the `#[cfg(windows)]`
    // block below - a macOS/Linux build would otherwise get an
    // `unused_mut` clippy warning, failing this project's `-D warnings`.
    // NEVER set `viewport.with_drag_and_drop(false)` here or on any
    // `ViewportBuilder` built from `native_options`: F39 drag in/out depend
    // on winit's own drop target plus `OleInitialize` (5.19 "OLE and
    // winit") - turning it off would silently break both directions of
    // drag-and-drop.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut native_options = eframe::NativeOptions::default();
    // T263: explicit, even though it is eframe's own default today, because
    // `run_with_panic_retry` depends on it - eframe keeps winit's
    // `EventLoop` in a `thread_local` and only reuses it across repeated
    // `run_native` calls in the same process when `run_and_return` is
    // `true` (`native/run.rs`); winit refuses to create a second one
    // otherwise, so a retry after a panic would itself fail to open a
    // window. Not folded into the `default()` call above (clippy's
    // `field_reassign_with_default` default suggestion) so this stays a
    // single, clearly-commented line rather than restating every other
    // `NativeOptions` default alongside it.
    #[allow(clippy::field_reassign_with_default)]
    {
        native_options.run_and_return = true;
    }
    // F1/T118 (UX review finding 27): the main window has no floor below
    // which it gets narrow enough that `ui/panel_view.rs::show`'s table can
    // end up wider than its own panel again - the Date-column overflow
    // Finding 11/T58 narrowed the window of, but never closed (the
    // scrollbar gets pushed out of the panel or disappears, and the Date
    // text is hard-clipped with no ellipsis). `min_inner_size_floor`
    // measures the real floor from a throwaway headless `egui::Context`
    // (nothing earlier in startup has a live panel `Ui` to measure from)
    // rather than a hand-picked literal, so this tracks the exact same
    // per-column floors `show` renders both panels with, padded by a small
    // safety margin against point-to-pixel rounding (MINOR, ux-reviewer) -
    // see that function's own doc comment for exactly what it adds up. The
    // height, unlike the width, is not what Finding 27 is about, so a plain,
    // conservative floor is used there instead of something derived this
    // precisely. MAJOR (code reviewer, re-review of T118): this is only the
    // *initial* value - `egui-winit` converts it to the physical-pixel size
    // the OS enforces using the zoom factor in effect right now (1.0, this
    // early in startup), and never redoes that conversion later on its own
    // when the user changes zoom with Ctrl+Plus/Minus/0 - `CommanderApp::
    // logic` is what resends it whenever that changes.
    native_options.viewport.min_inner_size = Some(min_inner_size_floor(&egui::Context::default()));
    #[cfg(windows)]
    {
        // F33.4/T116 MAJOR 1 (code reviewer, re-review of T116): the
        // requested content size is set directly on
        // `native_options.viewport.inner_size` here, before `run_native` is
        // even called - not from inside the `window_builder` hook below -
        // so that eframe's own built-in "clamp to the largest connected
        // monitor" pass (which runs on this value before `window_builder` is
        // even called) still applies in the ordinary (on-screen) case.
        // Computing the raw saved size needs no Win32 monitor call, so,
        // unlike the hook below, this is safe to do before the event loop
        // exists.
        //
        // T121 (UX review Finding 30): `startup_size` (not `startup_size_raw`
        // directly) so a first run - no usable saved placement at all, F33.3
        // - requests `window_geometry::FIRST_RUN_DEFAULT_SIZE` instead of
        // leaving this unset. Left unset, winit's own default (800x600
        // *physical* pixels) applies instead, which at 125%/150% scaling is
        // too small for `ui/panel_view.rs` to show a file's name or the Date
        // column at all - every row's name collapses to `…` from the very
        // first frame a new user sees.
        native_options.viewport.inner_size = Some(window_geometry::startup_size(&saved));
        // T125 (F33, Finding 34, UX review): deliberately NOT requesting
        // `maximized` here any more for the ordinary case (an earlier
        // version of this code did, right here, unconditionally whenever
        // `saved.maximized` was true). Requesting it up front made winit's
        // own window-creation code - egui-winit's
        // `apply_viewport_builder_to_window` calling `set_maximized(true)` on
        // the still-hidden window, then winit's own `apply_diff` reacting to
        // it - call Win32 `ShowWindow(SW_MAXIMIZE)`/`ShowWindow(SW_RESTORE)`
        // (both of which show the window) before `SW_HIDE` hid it again, all
        // before the GPU device for this window even exists: a blank window
        // visibly flashed on screen (confirmed live, screen-captured at high
        // frame rate) on *every* launch with a saved maximized window, not
        // just the off-screen one T117/Finding 26 already covered. Whenever
        // there IS a usable saved placement (`saved.normal()` is `Some`),
        // the window is instead always created non-maximized, at that saved
        // normal rect (`inner_size` just above, `window_builder`'s position
        // below - the same request a saved *non*-maximized window gets);
        // creation itself therefore never shows or hides it.
        // `window_geometry::startup_fix` does the actual maximizing instead,
        // with a first-frame `Maximized(true)` `ViewportCommand`, while this
        // closure's `should_cloak_at_creation`/`set_window_cloaked` call
        // below (unconditionally now, not just for the off-screen case) DWM-
        // cloaks the window first so that command's own `ShowWindow` call
        // stays invisible too.
        //
        // MAJOR (review round 2, T125): when there is NO usable saved
        // placement at all (`saved.normal()` is `None` - a settings file
        // whose `maximized` is `true` but whose `x`/`y`/`width`/`height`/
        // `dpi` are missing or out of range), the cloak-and-defer mechanism
        // above has nothing to work from - `startup_fix`/
        // `should_cloak_at_creation` both require a usable `saved.normal()`
        // placement before they do anything at all (5.18 "The fix runs
        // once"'s first check), so without this `maximized` is silently
        // dropped and the window opens at the plain default size, never
        // maximized: a real regression from the previous (pre-T125)
        // behavior (F33.3: "`maximized` is used on its own either way").
        // The up-front request is kept, specifically for this one case, not
        // because it can't flash - it still goes through the very same
        // winit window-creation `set_maximized(true)`/Win32 `SW_MAXIMIZE`/
        // `SW_RESTORE` sequence described above, and (via
        // `first_run_position`, chained into `window_builder`'s position
        // below) this case still gets a position from somewhere, just not a
        // *saved* one. The up-front request is kept because there is no
        // saved position for the cloak-and-defer mechanism above to place
        // the window at non-maximized first and maximize in place
        // afterwards - this one rare case (a settings file with
        // `maximized: true` but broken or missing position/size fields) is
        // an accepted, unfixed leftover flash.
        // `should_request_maximized_at_creation` is the pure decision,
        // unit-tested in `window_geometry.rs` (this inline `if` has no test
        // of its own - `main.rs` is a binary entry point with no test
        // harness of its own, same reason `should_cloak_at_creation`'s own
        // call just below is only verified live).
        if window_geometry::should_request_maximized_at_creation(&saved) {
            native_options.viewport.maximized = Some(true);
        }
        // F33.4/F33.7/T116: the position, and the off-screen-fallback size
        // *cap* (T116 MAJOR 1/2), both requested from inside this hook
        // rather than directly on `native_options.viewport` - both need
        // Win32 monitor calls (`rect_on_any_monitor`/
        // `primary_monitor_work_area`) that are only safe once the event
        // loop exists, so the process is per-monitor DPI aware (2.31).
        // `fallback_size_clamp` only ever returns `Some` in the F33.7
        // off-screen fallback case, where a monitor's work area is also
        // known - so `window_geometry::narrow_inner_size` NARROWS whatever
        // eframe's own upfront pass already put in `b.inner_size` only
        // there; in the ordinary on-screen case `fallback_size_clamp`
        // returns `None` and that narrowing is a true no-op, leaving
        // eframe's own upfront clamp (above) as the only one that ran.
        //
        // T121 (code reviewer, CHANGES_REQUESTED, MAJOR): a true first run
        // (`saved.normal()` is `None`) hits neither `startup_position` nor
        // `fallback_size_clamp` (both require a usable saved placement), so
        // without `first_run_position`/`first_run_size_clamp` chained in
        // here, `FIRST_RUN_DEFAULT_SIZE` was left to eframe's own upfront
        // clamp - which only caps to the largest connected monitor's *full*
        // size, taskbar included - and to winit's own default placement,
        // with nothing narrowing either to the work area. `startup_position`/
        // `first_run_position` are mutually exclusive (one requires a usable
        // saved placement, the other requires none), and so are
        // `fallback_size_clamp`/`first_run_size_clamp` - `or_else` picks
        // whichever of each pair actually applies.
        native_options.window_builder = Some(Box::new(move |b| {
            let b = match window_geometry::startup_position(
                &saved,
                &window_geometry::rect_on_any_monitor,
                &window_geometry::primary_monitor_work_area,
            )
            .or_else(|| {
                window_geometry::first_run_position(
                    &saved,
                    &window_geometry::primary_monitor_work_area,
                )
            }) {
                Some(p) => b.with_position(p),
                None => b,
            };
            let cap = window_geometry::fallback_size_clamp(
                &saved,
                &window_geometry::rect_on_any_monitor,
                &window_geometry::primary_monitor_work_area,
            )
            .or_else(|| {
                window_geometry::first_run_size_clamp(
                    &saved,
                    &window_geometry::primary_monitor_work_area,
                )
            });
            match window_geometry::narrow_inner_size(b.inner_size, cap) {
                Some(size) => b.with_inner_size(size),
                None => b,
            }
        }));
    }

    let result = eframe::run_native(
        "Commander",
        native_options,
        Box::new(|cc| {
            // This is a file manager, not a text viewer or editor, so no
            // label anywhere (panel rows, the status line, path headers,
            // dialogs) should ever show an I-beam cursor or support
            // drag-to-select; left on, a selectable label's own click/drag
            // sense also competes with - and can silently steal - a panel
            // row's own `Sense::CLICK` (`ui/panel_view.rs`'s
            // `TableBuilder::sense(Sense::CLICK)`) for the exact same
            // pointer-down/drag, since egui hit-tests the more specific
            // (later-added, innermost) widget first: that's what made
            // clicking a row's *text* unreliable while clicking elsewhere in
            // the row (a gap with no selectable label under it) worked fine.
            // Applied here, before `CommanderApp` is even constructed
            // (rather than inside `CommanderApp::ui` on the first frame, as
            // the post-T20 bug-fix round originally had it), so even frame 1
            // never has selectable labels - `cc.egui_ctx` is the only place
            // this style can be reached before eframe builds the root `Ui`
            // for that first frame.
            cc.egui_ctx
                .all_styles_mut(|s| s.interaction.selectable_labels = false);

            // T129 (UX review Finding 36): install the system's own
            // fallback fonts into *both* egui's Proportional and Monospace
            // families *now*, before `CommanderApp` (and so the first real
            // frame) exists, so file and folder names - and, through the
            // Monospace family, the F37 compare view's text - in scripts
            // egui's bundled fonts lack (CJK, Hebrew, Arabic, Thai,
            // Devanagari, ...) never render as boxes, not even on frame 1 -
            // unlike the built-in viewer's own, lazily-installed Monospace
            // fallbacks (T134), the main window's panel listing is this
            // app's primary content and is on screen essentially always, so
            // there is no later "first frame it's needed" to defer this to.
            // See `ui::install_main_window_fonts`'s own doc comment for how
            // this reuses, and deliberately departs from, T134's own
            // mechanism and file list - and for why installing into
            // Monospace here, too, matters even before any viewer window
            // exists.
            install_main_window_fonts(&cc.egui_ctx);

            // The `JobQueue`'s worker thread calls this after every event it
            // sends (T12's `jobs.rs`), so an otherwise-idle `egui::Context`
            // wakes up promptly and the next frame picks the event up via
            // `AppState::on_job_events` - wired in from the start via
            // `AppState::new_with_repaint`, rather than starting with a
            // no-op callback and swapping in a real one later.
            let ctx = cc.egui_ctx.clone();
            let mut state =
                AppState::new_with_repaint(left, right, Arc::new(move || ctx.request_repaint()));
            state.settings = settings;
            state.settings_location = settings_location;
            state.known_hosts = known_hosts;
            if let Some(message) = startup_error {
                state.dialog = Some(Dialog::Error { message });
            }
            // F5.3/T20: the real app always recycles through the Windows
            // Recycle Bin, never a fake. `AppState::new_with_repaint`
            // deliberately does *not* default `trasher_factory` to
            // `SystemTrash` (it defaults to a refusing `NoTrasher` instead,
            // so a test that forgets to override it fails loudly rather than
            // touching the real Recycle Bin - see `AppState`'s
            // `trasher_factory` field doc) - this is the one call site that
            // must set it, per DESIGN.md's "Delete" rule ("`SystemTrash` is
            // only used by `main.rs`").
            state.trasher_factory = Box::new(|| Box::new(commander::ops::delete::SystemTrash));
            // F21/F22 (5.8 "Launching"): the only place that installs the real
            // launcher. `AppState`'s default is a refusing `NoLauncher`, so
            // tests never start a program.
            state.launcher = Box::new(commander::launch::SystemLauncher);
            // F23.11 (5.9 "Backends"): the only place that installs the real
            // network backend. `AppState`'s default is a refusing
            // `NoNetBackend`, so no test can touch a real share. Windows
            // (T72, Q81) and Linux (T75) are built; macOS stays on the
            // default `NoNetBackend` until T74 lands, so a UNC path there
            // still gives F23.12's error.
            #[cfg(windows)]
            {
                state.net_backend = Arc::new(commander::net::windows::SystemNetBackend);
            }
            // The Linux sibling of the Windows block just above - GVfs's
            // `gio` command, not a Win32 API, so it needs no icon or
            // secret-store wiring of its own.
            #[cfg(target_os = "linux")]
            {
                state.net_backend = Arc::new(commander::net::linux::SystemNetBackend);
            }
            // F41 (5.21 "The real connector", T206): the only place that
            // installs the real remote connector. `AppState`'s default is a
            // refusing `NoRemoteConnector`, so no test can ever open a real
            // network connection to an SFTP/SCP/FTPS server. Not Windows-only
            // (unlike the SMB backend just above): `SystemRemoteConnector`
            // builds its own `tokio` runtime on first use and has no Win32
            // dependency of its own.
            state.remote_connector = Arc::new(commander::remote::ssh::SystemRemoteConnector::new());
            // F41.17/F41.18 (Q229, task T208): the only place that installs
            // the real saved-password store, Windows only (F41.22) - every
            // test uses `MemorySecretStore` instead, and every other build
            // keeps the refusing `NoSecretStore` default. The cache is
            // seeded right away from whatever an earlier run already saved,
            // the same "read once at startup" pattern `known_hosts` above
            // already follows.
            #[cfg(windows)]
            {
                state.secrets = Arc::new(commander::remote::secrets::WindowsCredentialStore::new());
                state.refresh_saved_password_keys();
            }
            // F42 (5.22 "The real host", task T214): the only place that
            // installs the real embedded-external-viewer host, Windows only
            // (Q240) - `AppState`'s default is a refusing `NoAppHost`, so
            // every test and every non-Windows build keeps embedding off
            // (`supported()` stays `false`, F42.2 never starts a session).
            #[cfg(windows)]
            {
                state.app_host = Arc::new(commander::viewer::embed_windows::Win32AppHost);
            }
            // MINOR 3 (code reviewer): mutated only inside the
            // `#[cfg(windows)]` blocks below.
            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut app = CommanderApp::new(state);
            // F25.7/F25.9 (5.12 "Wiring", T85): the only place that installs
            // the real icon provider. `CommanderApp::new` defaults to
            // `IconCache::disabled()`, so every test and every non-Windows
            // build keeps icons off; this pass builds the Windows provider
            // only (T85), same as the network backend above.
            #[cfg(windows)]
            {
                app.set_icon_provider(
                    Box::new(commander::icons::windows::SystemIconProvider::default()),
                    &cc.egui_ctx,
                );
                // F26.2/F26.9 (5.13 "Windows provider", T93): the only place
                // that installs the real drive-icon factory. Must come after
                // `set_icon_provider` above, which replaces the whole cache
                // (and so would drop a drive provider set before it).
                app.set_drive_icon_provider(std::sync::Arc::new(|| {
                    Box::new(commander::icons::windows::SystemIconProvider::default())
                        as Box<dyn commander::icons::IconProvider>
                }));
                // F31 (5.18 "Wiring", T108): the only place that installs the
                // real volume-label lookup. `AppState`'s default is a
                // disabled `VolumeLabels`, so every test and every
                // non-Windows build reads no label.
                app.state
                    .set_volume_label_lookup(std::sync::Arc::new(|root: &std::path::Path| {
                        commander::fs::volume::system_volume_label(root)
                    }));
                // F33/T110 (5.18 "Window geometry"): the only place that
                // installs the real `GeometryTracker`, started from the
                // `[window]` values loaded at startup (`app.state.settings.
                // window`, read back here since `settings` was moved into
                // `state` above). `CommanderApp::new` defaults to no
                // tracker, so every test and every non-Windows build tracks
                // nothing and `on_exit` saves nothing (F33.8: "Windows only
                // in this pass").
                app.set_window_tracker(app.state.settings.window);
                // F33.6/T111 (5.18 "The fix runs once"): the only place that
                // installs the once-only first-frame correction, with the
                // same `saved` `WindowSettings` the `NativeOptions` above
                // were built from and `rect_on_any_monitor` as its
                // `on_screen` check. `CommanderApp::new` defaults to no fix
                // installed, so every test and every non-Windows build sends
                // no startup-fix command (F33.8).
                app.set_startup_fix(saved, window_geometry::rect_on_any_monitor);
                // T117/T125 (F33, Findings 26 and 34): cloaks the real
                // window right now, before it can ever be shown, whenever
                // `startup_fix` is about to run its cloak-and-maximize cycle
                // for it (`should_cloak_at_creation` makes the exact same
                // check `startup_fix` itself will, on the first frame) -
                // every saved-maximized launch now, on-screen or off (T125,
                // Finding 34), not just the off-screen one this was first
                // built for (T117, Finding 26). `set_cloaked_at_creation`
                // then tells `app` so its `logic` knows to uncloak it again,
                // one frame later, once that cycle has actually reached the
                // real window. See `window_geometry::set_window_cloaked`'s
                // own doc comment for why a DWM cloak, not a
                // `ViewportCommand::Visible` bracket (the earlier version of
                // the T117 fix), is what keeps that cycle invisible without
                // handing window-manager activation to whatever window was
                // previously in the foreground. `cc` (an
                // `eframe::CreationContext`) is the only place in this
                // closure with a window handle to cloak through -
                // `HasWindowHandle::window_handle`, via the real Win32
                // `HWND` winit has already created the window with by the
                // time this closure runs.
                //
                // T117 MINOR 2 (code reviewer, review round 2): `app.
                // set_cloaked_at_creation()` only runs when the cloak call
                // itself reports success - if it reports `false` (either a
                // failed `DwmSetWindowAttribute` call, or no Win32 window
                // handle at all), nothing was actually cloaked, so telling
                // `app` to expect an uncloak later would otherwise leave
                // `CloakState` waiting forever for a cloak that never
                // happened. Falling back to "never cloaked" here is exactly
                // the pre-T117 behaviour (the window might show the old
                // cosmetic re-maximize flash), strictly better than ending up
                // stuck. This branch depends on a real Win32 call's actual
                // success/failure, which cannot be driven from this crate's
                // test suite - verified live only.
                if window_geometry::should_cloak_at_creation(&saved)
                    && window_geometry::set_window_cloaked(cc, true)
                {
                    app.set_cloaked_at_creation();
                }
                // F39.1-F39.5/T175 (5.19 "Drag in"): the only place that
                // installs the real pointer probe and the main window's
                // HWND. `CommanderApp::new` defaults to `NoPointerProbe` and
                // `None`, so every test and every non-Windows build falls
                // back to the active panel for every drop (F39.12).
                app.set_main_hwnd(main_window_hwnd(cc));
                app.set_pointer_probe(Box::new(commander::dnd::windows::WinPointerProbe));
                // F39.6-F39.9/T177 (5.19 "Drag out"): the only place that
                // installs the real drag source. `CommanderApp::new`
                // defaults to `NoDragSource`, so every test and every
                // non-Windows build's drag-start gesture touches nothing
                // real (F39.12).
                app.set_drag_source(Box::new(commander::dnd::windows::ShellDragSource));
                // F46.1-F46.11/T243 (5.25): the only place that installs the
                // real shell context menu. `CommanderApp::new` defaults to
                // `NoShellMenu`, so every test and every non-Windows build's
                // right-click gesture touches nothing real (F46.13).
                app.set_shell_menu(Box::new(commander::shellmenu::windows::ShellContextMenu));
            }
            Ok(Box::new(app))
        }),
    );

    result.map_err(|e| anyhow::anyhow!("failed to run commander: {e}"))
}
