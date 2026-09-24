//! Binary entry point: opens the `Commander` window.

use commander::app::AppState;
use commander::panel::PanelState;
use commander::ui::CommanderApp;

fn main() -> anyhow::Result<()> {
    // Both panels start at the process's current working directory (F1.1,
    // Q17).
    let cwd = std::env::current_dir()
        .map_err(|e| anyhow::anyhow!("failed to get the current directory: {e}"))?;
    let left = PanelState::open(cwd.clone())
        .map_err(|e| anyhow::anyhow!("failed to open \"{}\": {e}", cwd.display()))?;
    let right = PanelState::open(cwd.clone())
        .map_err(|e| anyhow::anyhow!("failed to open \"{}\": {e}", cwd.display()))?;

    let native_options = eframe::NativeOptions::default();
    eframe::run_native(
        "Commander",
        native_options,
        Box::new(|cc| {
            // The `JobQueue`'s worker thread calls this after every event it
            // sends (T12's `jobs.rs`), so an otherwise-idle `egui::Context`
            // wakes up promptly and the next frame picks the event up via
            // `AppState::on_job_events` - wired in from the start via
            // `AppState::new_with_repaint`, rather than starting with a
            // no-op callback and swapping in a real one later.
            let ctx = cc.egui_ctx.clone();
            let mut state =
                AppState::new_with_repaint(left, right, Box::new(move || ctx.request_repaint()));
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
            Ok(Box::new(CommanderApp::new(state)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("failed to run commander: {e}"))
}
