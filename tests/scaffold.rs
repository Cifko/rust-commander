//! T1 smoke tests.
//!
//! T1 is pure scaffolding (see docs/DESIGN.md section 6): a crate with an
//! (intentionally empty for now) library, a binary that opens a window
//! titled "Commander" with two empty side-by-side panels and an empty
//! bottom strip, and a fixed set of dependencies. `cargo build` already
//! proves the crate compiles as both a lib and a bin, so these tests only
//! check the things `cargo build`/`cargo test` do *not* already guarantee:
//! that the required dependencies are actually declared, and that the
//! window title required by T1 is the literal `main.rs` uses. Real,
//! GUI-free unit-testable logic (fs listing, formatting, panel state, ...)
//! starts in T2 per docs/DESIGN.md; there is nothing else meaningful to
//! unit-test at this stage, and GUI rendering/windowing is intentionally
//! not exercised here per the task instructions.

use std::fs;
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_manifest() -> String {
    fs::read_to_string(manifest_dir().join("Cargo.toml")).expect("Cargo.toml should be readable")
}

fn read_main_rs() -> String {
    fs::read_to_string(manifest_dir().join("src").join("main.rs"))
        .expect("src/main.rs should be readable")
}

/// Split a Cargo.toml into (section_name, section_body) pairs so we can
/// check that a dependency is declared under the right table, not just
/// that the crate name appears somewhere in the file.
fn section<'a>(manifest: &'a str, header: &str) -> &'a str {
    let start = manifest
        .find(header)
        .unwrap_or_else(|| panic!("Cargo.toml is missing a `{header}` section"));
    let after_header = &manifest[start + header.len()..];
    let end = after_header.find("\n[").unwrap_or(after_header.len());
    &after_header[..end]
}

#[test]
fn crate_is_edition_2021() {
    let manifest = read_manifest();
    let package = section(&manifest, "[package]");
    assert!(
        package.contains("edition = \"2021\""),
        "Cargo.toml [package] should pin edition 2021, got:\n{package}"
    );
}

#[test]
fn crate_declares_a_lib_and_a_bin_named_commander() {
    let manifest = read_manifest();

    let lib = section(&manifest, "[lib]");
    assert!(
        lib.contains("name = \"commander\""),
        "[lib] should be named `commander`, got:\n{lib}"
    );
    assert!(
        lib.contains("src/lib.rs"),
        "[lib] should point at src/lib.rs, got:\n{lib}"
    );

    let bin = section(&manifest, "[[bin]]");
    assert!(
        bin.contains("name = \"commander\""),
        "[[bin]] should be named `commander`, got:\n{bin}"
    );
    assert!(
        bin.contains("src/main.rs"),
        "[[bin]] should point at src/main.rs, got:\n{bin}"
    );
}

#[test]
fn required_runtime_dependencies_are_declared() {
    let manifest = read_manifest();
    let deps = section(&manifest, "[dependencies]");

    for crate_name in [
        "eframe",
        "egui",
        "egui_extras",
        "chrono",
        "trash",
        "thiserror",
        "anyhow",
    ] {
        assert!(
            deps.contains(&format!("{crate_name} =")),
            "[dependencies] should declare `{crate_name}` (required by T1 / docs/DESIGN.md section 3), got:\n{deps}"
        );
    }
}

#[test]
fn required_dev_dependency_is_declared() {
    let manifest = read_manifest();
    let dev_deps = section(&manifest, "[dev-dependencies]");

    assert!(
        dev_deps.contains("tempfile ="),
        "[dev-dependencies] should declare `tempfile` (used for temp directory trees in later tests), got:\n{dev_deps}"
    );
}

#[test]
fn eframe_egui_egui_extras_share_one_version() {
    // docs/DESIGN.md section 3: "Use the same version for `eframe`, `egui`
    // and `egui_extras`".
    let manifest = read_manifest();
    let deps = section(&manifest, "[dependencies]");

    let version_of = |crate_name: &str| -> String {
        deps.lines()
            .find(|line| line.trim_start().starts_with(&format!("{crate_name} =")))
            .and_then(|line| line.split('"').nth(1))
            .unwrap_or_else(|| panic!("could not find a version for `{crate_name}` in:\n{deps}"))
            .to_string()
    };

    let eframe = version_of("eframe");
    let egui = version_of("egui");
    let egui_extras = version_of("egui_extras");

    assert_eq!(
        eframe, egui,
        "eframe and egui should be pinned to the same version"
    );
    assert_eq!(
        eframe, egui_extras,
        "eframe and egui_extras should be pinned to the same version"
    );
}

/// T116 review (code reviewer, optional suggestion): closes the remaining
/// small gap no unit test in `window_geometry.rs` can reach - that
/// `startup_size`'s result actually reaches
/// `native_options.viewport.inner_size`, and does so *before* `run_native`
/// is called, not merely somewhere in the file. `window_geometry.rs`'s own
/// tests can only check `startup_size`'s return value in isolation; this
/// textual check is the only thing that would catch that upfront assignment
/// being silently removed from `main.rs` (which would leave eframe's own
/// "clamp to the largest connected monitor" pass nothing to clamp, per
/// `startup_size`'s doc comment). T121 (UX review Finding 30) switched
/// the assigned expression from `startup_size_raw` directly to
/// `startup_size` (which falls back to `FIRST_RUN_DEFAULT_SIZE` on a first
/// run instead of leaving this unset) - the ordering guarantee this test
/// checks still applies to it either way.
#[test]
fn main_rs_assigns_startup_size_before_run_native() {
    let main_rs = read_main_rs();
    let assign_pos = main_rs
        .find("native_options.viewport.inner_size = Some(window_geometry::startup_size(&saved))")
        .unwrap_or_else(|| {
            panic!(
                "src/main.rs should assign startup_size's result to \
                 native_options.viewport.inner_size, got:\n{main_rs}"
            )
        });
    let run_native_pos = main_rs
        .find("eframe::run_native(")
        .unwrap_or_else(|| panic!("src/main.rs should call eframe::run_native, got:\n{main_rs}"));
    assert!(
        assign_pos < run_native_pos,
        "src/main.rs should assign native_options.viewport.inner_size before calling \
         eframe::run_native, got:\n{main_rs}"
    );
}

/// T121 (UX review Finding 30) mutation-testing gap (tester): `startup_
/// position`/`first_run_position` and `fallback_size_clamp`/
/// `first_run_size_clamp` are mutually exclusive by construction (each pair
/// requires the opposite "does `saved` have a usable placement" condition),
/// but `main.rs`'s own `.or_else(...)` wiring that chains the first-run
/// fallback onto the saved-placement one lives entirely inside the
/// `window_builder` closure - nothing in `window_geometry.rs`'s own unit
/// tests, which only call each function directly, can see whether `main.rs`
/// actually chains them together. Confirmed live: deleting the `.or_else(||
/// window_geometry::first_run_size_clamp(..))` tail (so a true first run got
/// no size cap at all, the exact regression Finding 30 was filed about) left
/// `cargo test` fully green with no code change here. This textual check
/// closes that gap the same way `main_rs_assigns_startup_size_before_run_
/// native` above already closes the inner_size-assignment one: it cannot
/// prove the *runtime* effect (no event loop in this crate's own tests), but
/// it does prove the wiring is still there, so an edit that silently drops
/// either `or_else` fallback fails this test.
#[test]
fn main_rs_chains_first_run_fallbacks_onto_the_saved_placement_ones() {
    let main_rs = read_main_rs();

    let pos_start = main_rs
        .find("window_geometry::startup_position(")
        .unwrap_or_else(|| {
            panic!("src/main.rs should call window_geometry::startup_position, got:\n{main_rs}")
        });
    let pos_end = main_rs[pos_start..]
        .find("Some(p) => b.with_position(p),")
        .unwrap_or_else(|| {
            panic!("could not find the end of the startup_position match block in:\n{main_rs}")
        });
    let pos_block = &main_rs[pos_start..pos_start + pos_end];
    assert!(
        pos_block.contains(".or_else("),
        "src/main.rs should chain first_run_position onto startup_position via \
         .or_else(..), got:\n{pos_block}"
    );
    assert!(
        pos_block.contains("window_geometry::first_run_position("),
        "src/main.rs should fall back to first_run_position when startup_position \
         returns None (T121, a true first run), got:\n{pos_block}"
    );

    let cap_start = main_rs
        .find("window_geometry::fallback_size_clamp(")
        .unwrap_or_else(|| {
            panic!("src/main.rs should call window_geometry::fallback_size_clamp, got:\n{main_rs}")
        });
    let cap_end = main_rs[cap_start..]
        .find("narrow_inner_size(")
        .unwrap_or_else(|| {
            panic!("could not find the end of the fallback_size_clamp cap block in:\n{main_rs}")
        });
    let cap_block = &main_rs[cap_start..cap_start + cap_end];
    assert!(
        cap_block.contains(".or_else("),
        "src/main.rs should chain first_run_size_clamp onto fallback_size_clamp via \
         .or_else(..), got:\n{cap_block}"
    );
    assert!(
        cap_block.contains("window_geometry::first_run_size_clamp("),
        "src/main.rs should fall back to first_run_size_clamp when fallback_size_clamp \
         returns None (T121, a true first run) - without it, FIRST_RUN_DEFAULT_SIZE would \
         reach narrow_inner_size with no cap at all, got:\n{cap_block}"
    );
}

/// T129 (UX review Finding 36) mutation-testing gap (tester): `ui::
/// install_main_window_fonts`'s own unit tests (`src/ui/mod.rs`) only ever
/// call it directly - none of them can see whether `main.rs`'s creation
/// closure actually calls it at startup. Confirmed live: deleting the
/// `install_main_window_fonts(&cc.egui_ctx);` line from `main.rs` leaves
/// `cargo test` fully green with no code change here, the same gap
/// `main_rs_assigns_startup_size_before_run_native` above closes for
/// `startup_size`. This textual check additionally requires the call to
/// come before `CommanderApp::new(state)`, matching both the design note's
/// "before `CommanderApp`... is even constructed" and this file's own
/// comment immediately above the call.
#[test]
fn main_rs_installs_main_window_fonts_before_constructing_commander_app() {
    let main_rs = read_main_rs();

    let install_pos = main_rs
        .find("install_main_window_fonts(&cc.egui_ctx)")
        .unwrap_or_else(|| {
            panic!(
                "src/main.rs should call install_main_window_fonts(&cc.egui_ctx) \
                 at startup (T129, UX review Finding 36), got:\n{main_rs}"
            )
        });
    let construct_pos = main_rs.find("CommanderApp::new(state)").unwrap_or_else(|| {
        panic!("src/main.rs should construct CommanderApp::new(state), got:\n{main_rs}")
    });
    assert!(
        install_pos < construct_pos,
        "src/main.rs should call install_main_window_fonts before constructing \
         CommanderApp, so even the first real frame has the fallback fonts \
         installed, got:\n{main_rs}"
    );

    assert!(
        main_rs.contains("use commander::ui::{install_main_window_fonts,")
            || main_rs.contains("use commander::ui::install_main_window_fonts;"),
        "src/main.rs should import install_main_window_fonts from commander::ui, \
         got:\n{main_rs}"
    );
}

#[test]
fn main_rs_sets_the_required_window_title() {
    // T1: `main.rs` opens a window titled "Commander" (not the reference
    // app's branding, per the non-goals in docs/DESIGN.md section 1).
    let main_rs = read_main_rs();
    assert!(
        main_rs.contains("run_native(\n        \"Commander\",")
            || main_rs.contains("run_native(\"Commander\","),
        "src/main.rs should call eframe::run_native with the title \"Commander\", got:\n{main_rs}"
    );
    assert!(
        !main_rs.to_lowercase().contains("total commander"),
        "src/main.rs must not use the reference app's branded name"
    );
}
