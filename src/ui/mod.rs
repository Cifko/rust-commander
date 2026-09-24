//! `egui`-facing glue: turning key events into [`crate::command::Command`]s
//! (`keys.rs`) and, from T7 onward, rendering [`crate::app::AppState`].
//!
//! `impl eframe::App for CommanderApp` still lives in `main.rs` as a
//! placeholder (T1) until T7 moves real panel rendering here.

pub mod keys;
