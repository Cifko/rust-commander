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
/// `startup_size_raw`'s result actually reaches
/// `native_options.viewport.inner_size`, and does so *before* `run_native`
/// is called, not merely somewhere in the file. `window_geometry.rs`'s own
/// tests can only check `startup_size_raw`'s return value in isolation; this
/// textual check is the only thing that would catch that upfront assignment
/// being silently removed from `main.rs` (which would leave eframe's own
/// "clamp to the largest connected monitor" pass nothing to clamp, per
/// `startup_size_raw`'s doc comment).
#[test]
fn main_rs_assigns_startup_size_raw_before_run_native() {
    let main_rs = read_main_rs();
    let assign_pos = main_rs
        .find("native_options.viewport.inner_size = Some(size)")
        .unwrap_or_else(|| {
            panic!(
                "src/main.rs should assign startup_size_raw's result to \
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
