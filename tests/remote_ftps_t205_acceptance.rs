//! Independent acceptance pass (tester role) over T205's build-level/
//! security checklist items from Q224 and this task's own fix history,
//! re-confirmed from scratch rather than trusting `src/remote/ftps.rs`'s own
//! doc comments or its single-file `ftps_has_no_dangerous_calls` unit test:
//!
//! - Q224: the dependency tree stays `ring`-only, with no `aws-lc-sys` and
//!   no `cmake` pulled in by anything (the fallback this task would need to
//!   report if it ever happened).
//! - the `no-log` feature (suppaftp's own `log/max_level_off`, which
//!   compiles its trace logging out entirely rather than merely disabling it
//!   at runtime - the only way a reviewer-found "password in logs" class of
//!   bug can be closed for good) is actually present on the real `suppaftp`
//!   dependency line in `Cargo.toml`, not just mentioned in a doc comment.
//! - no file anywhere under `src/` (not just `ftps.rs` itself) calls
//!   rustls's certificate-verification escape hatch, `dangerous(...)` -
//!   widening `ftps.rs`'s own single-file `ftps_has_no_dangerous_calls` test
//!   to the whole tree, independently of it.
//!
//! These read `Cargo.toml`/`Cargo.lock`/`src/**/*.rs` as plain text relative
//! to `CARGO_MANIFEST_DIR` - no network access, no `cargo` subprocess, so
//! they run offline exactly like every other `cargo test`.

use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_to_string(rel: &str) -> String {
    let path = manifest_dir().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()))
}

/// Every `.rs` file under `src/`, found by walking the directory tree by
/// hand (no extra dev-dependency needed for a one-off directory walk).
fn all_src_rs_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&manifest_dir().join("src"), &mut out);
    out
}

#[test]
fn src_tree_never_calls_the_rustls_certificate_bypass_escape_hatch() {
    // Built from two pieces, exactly like `ftps.rs`'s own
    // `ftps_has_no_dangerous_calls`, so this file's own source text never
    // contains the forbidden substring either.
    let forbidden = format!("{}{}", "dangerous", "(");
    let files = all_src_rs_files();
    assert!(
        files.len() > 5,
        "the src/ walk found suspiciously few .rs files ({}); it likely picked the wrong directory",
        files.len()
    );
    let mut offenders = Vec::new();
    for path in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if text.contains(&forbidden) {
            offenders.push(path.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "found rustls's certificate-bypass escape hatch outside ftps.rs's own check: {offenders:?}"
    );
}

#[test]
fn cargo_lock_has_no_aws_lc_sys_or_cmake_package_anywhere_in_the_tree() {
    // Q224: T205 must confirm the dependency tree stays `ring`-only. If
    // either of these ever appears, T205's own fallback
    // (`rustls-platform-verifier` -> `webpki-roots`, reported in its own
    // task notes) was supposed to have been taken and recorded - this test
    // exists so a later, unrelated dependency bump can never silently
    // reintroduce either without `cargo test` noticing.
    let lock = read_to_string("Cargo.lock");
    for forbidden_pkg in ["aws-lc-sys", "aws-lc-rs", "cmake"] {
        let needle = format!("name = \"{forbidden_pkg}\"");
        assert!(
            !lock.contains(&needle),
            "Cargo.lock now pulls in `{forbidden_pkg}`, which breaks Q224's \
             ring-only/pure-Rust requirement for ftps.rs - see T205's own \
             doc comment in src/remote/ftps.rs for the required fallback"
        );
    }
}

#[test]
fn cargo_toml_suppaftp_dependency_enables_the_no_log_and_ring_features() {
    // MINOR fix (password-in-logs via suppaftp's own trace logging):
    // confirms the feature is wired on the real dependency line, not merely
    // asserted in a doc comment - `no-log` maps to suppaftp's own
    // `log/max_level_off`, which compiles the logging calls out entirely.
    let cargo_toml = read_to_string("Cargo.toml");
    let suppaftp_line = cargo_toml
        .lines()
        .find(|line| line.trim_start().starts_with("suppaftp"))
        .unwrap_or_else(|| panic!("Cargo.toml has no `suppaftp` dependency line at all"));
    assert!(
        suppaftp_line.contains("no-log"),
        "the suppaftp dependency line does not enable the `no-log` feature: {suppaftp_line}"
    );
    assert!(
        suppaftp_line.contains("tokio-rustls-ring"),
        "the suppaftp dependency line does not enable the `tokio-rustls-ring` feature \
         (Q224's confirmed tokio+rustls(ring) combination): {suppaftp_line}"
    );
    // default-features must actually be turned off, or suppaftp's own
    // default feature set (which does not disable logging) would still
    // apply alongside the explicit list above.
    assert!(
        suppaftp_line.contains("default-features = false"),
        "the suppaftp dependency line must disable default features, or `no-log` alone \
         is not enough: {suppaftp_line}"
    );
}
