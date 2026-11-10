//! File compare (F37, Shift+F2): a side-by-side, synced-scroll diff viewer
//! for the two files under the main window's panel cursors. This module
//! tree is built task by task (T152-T159); this file stays close to empty
//! until a later task adds the window-facing `Compare`/`ModeState` types on
//! top of [`diff`]'s engine (T154 onward).
//!
//! `diff.rs` (T153) is the egui-free diff core: [`diff::run`] compares two
//! [`crate::viewer::FileSource`]s and reports the result as a stream of
//! [`diff::DiffEvent`]s, so it can run on a background thread (F37.8/F37.9)
//! with no dependency on `egui` or any UI type.

pub mod diff;
