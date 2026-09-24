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
    let state = AppState::new(left, right);

    let native_options = eframe::NativeOptions::default();
    eframe::run_native(
        "Commander",
        native_options,
        Box::new(|_cc| Ok(Box::new(CommanderApp::new(state)))),
    )
    .map_err(|e| anyhow::anyhow!("failed to run commander: {e}"))
}
