//! `commander` library crate.
//!
//! This crate holds all of the GUI-free logic for the dual-panel file manager
//! (filesystem listing, formatting, panel state, operations, job queue,
//! commands and app state) plus the `egui`-based UI built on top of it, so
//! that everything except `main.rs` can be exercised without opening a
//! window.
//!
//! Modules are added task by task as the design in `docs/DESIGN.md` section 5
//! is implemented; this file is intentionally close to empty until then.

pub mod app;
pub mod archive;
pub mod cmdline;
pub mod command;
pub mod compare;
pub mod connecting;
pub mod crash_log;
pub mod dirsize;
pub mod dnd;
pub mod findfiles;
pub mod format;
pub mod fs;
pub mod icons;
pub mod jobs;
pub mod launch;
pub mod mask;
pub mod net;
pub mod ops;
pub mod panel;
pub mod panic_retry;
pub mod remote;
pub mod search;
pub mod settings;
pub mod shellmenu;
pub mod teardown;
pub mod textenc;
pub mod theme;
pub mod ui;
pub mod viewer;
pub mod window_geometry;
