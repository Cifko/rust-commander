//! Binary entry point: opens the `Commander` window.

use eframe::egui;

fn main() -> anyhow::Result<()> {
    let native_options = eframe::NativeOptions::default();
    eframe::run_native(
        "Commander",
        native_options,
        Box::new(|_cc| Ok(Box::new(CommanderApp))),
    )
    .map_err(|e| anyhow::anyhow!("failed to run commander: {e}"))
}

/// Top-level `eframe::App`. For T1 this only lays out the placeholder
/// panels and operations strip; real content is added in later tasks.
struct CommanderApp;

impl eframe::App for CommanderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Placeholder for the future operations strip (T15).
        egui::Panel::bottom("ops_strip").show(ui, |_ui| {});

        // Placeholder for the left panel (T7).
        egui::Panel::left("left_panel")
            .resizable(true)
            .show(ui, |_ui| {});

        // Placeholder for the right panel (T7).
        egui::CentralPanel::default().show(ui, |_ui| {});
    }
}
