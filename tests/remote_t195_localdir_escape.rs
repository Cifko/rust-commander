//! Independent acceptance pass (tester role, not the programmer's own ~150
//! unit tests) over T195's `LocalDirFs` path-escape hardening
//! (`src/remote/localdir.rs`, DESIGN.md 5.21 "Test seam", task T195's
//! acceptance criterion "`LocalDirFs` cannot escape its root, whatever `..`
//! and absolute tricks it is given").
//!
//! Every scenario here is black-box: it only calls `LocalDirFs`'s public
//! `RemoteFs` methods (`stat`/`open_read`/`create`) against a REAL tempdir,
//! the way a real caller would, and checks the result against REAL files
//! planted outside the configured root - it never reaches into the private
//! `local_path`/`fold_win32_component` helpers the way the module's own unit
//! tests do. None of these three scenarios are copies of the programmer's
//! existing tests (`local_path_clamps_dot_dot_and_never_treats_a_component_as_a_fresh_root`,
//! `local_dir_fs_stat_stays_inside_root_for_a_dot_dot_laden_path`,
//! `local_dir_fs_cannot_escape_root_via_a_backslash_component_or_a_trailing_space_dot_dot`):
//! each probes a different angle those did not.

use std::fs;
use std::io::Read;

use commander::remote::localdir::LocalDirFs;
use commander::remote::{RemoteError, RemoteFs, RemotePath};

/// `Result::expect_err` needs `T: Debug` (it prints the `Ok` value on
/// failure), which `Box<dyn Read + Send>` is not - this does the same job
/// without that bound.
fn expect_open_read_err(result: Result<Box<dyn Read + Send>, RemoteError>) -> RemoteError {
    match result {
        Ok(_) => panic!("expected open_read to fail, but it returned a reader"),
        Err(e) => e,
    }
}

/// A single long run of `.` characters (not just exactly `".."`) must still
/// only pop ONE level off the stack, however many dots it has - never a
/// count derived from the run's length. Proven here by going three real
/// levels deep (`alpha/beta/gamma`), then applying ONE dot-run of FOUR dots,
/// and checking which of two identically-named real files on disk the
/// result actually reads: `alpha/beta/marker.txt` (one level up from
/// `gamma`, the only correct answer) rather than `alpha/marker.txt` (two
/// levels up, what a length-based "go up N" bug would produce).
#[test]
fn a_four_dot_component_pops_exactly_one_level_never_more() {
    let root = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(root.path().join("alpha").join("beta")).expect("mkdir alpha/beta");
    fs::write(root.path().join("alpha").join("marker.txt"), b"WRONG-LEVEL")
        .expect("write wrong-level marker");
    fs::write(
        root.path().join("alpha").join("beta").join("marker.txt"),
        b"RIGHT-LEVEL",
    )
    .expect("write right-level marker");

    let fs_under_test = LocalDirFs::new(root.path().to_path_buf());
    let escape = RemotePath::root()
        .child("alpha")
        .child("beta")
        .child("gamma")
        .child("....") // one run of four dots: must still mean "up exactly once"
        .child("marker.txt");

    let mut reader = fs_under_test.open_read(&escape).expect("open_read");
    let mut content = Vec::new();
    reader.read_to_end(&mut content).expect("read_to_end");
    assert_eq!(
        content, b"RIGHT-LEVEL",
        "a single 4-dot component must pop exactly one level (alpha/beta), \
         not two (alpha) - reading the wrong file means it overshot"
    );
}

/// A deeply overshooting, single-component escape attempt that mixes `/`
/// and `\` separators with dot runs of several different lengths (2, 3, 4,
/// 5, the last with trailing spaces) in the SAME string, starting from a
/// non-empty stack. However many times it tries to pop, it must clamp at
/// the root and never reach a real secret file planted one level above
/// root - checked through all three of `stat`, `open_read` (never leaking
/// the secret's bytes even transiently) and `create` (a write must land
/// inside root, never beside the real secret).
#[test]
fn a_mixed_separator_multi_length_dot_run_escape_clamps_at_root_for_stat_open_and_create() {
    let base = tempfile::tempdir().expect("tempdir");
    fs::write(base.path().join("secret.txt"), b"top-secret-outer").expect("write secret");
    let root = base.path().join("workspace");
    fs::create_dir(&root).expect("mkdir workspace");

    let fs_under_test = LocalDirFs::new(root.clone());
    // Components, once split on both separators: "x", "..", "...", "....",
    // ".....  " (trailing spaces trimmed to 5 dots), "secret.txt".
    let messy = r"..\...\..../.....  /secret.txt";
    let escape = RemotePath::root().child("x").child(messy);

    assert_eq!(
        fs_under_test.stat(&escape).expect("stat"),
        None,
        "must resolve to workspace/secret.txt (absent), never base/secret.txt"
    );
    let open_err = expect_open_read_err(fs_under_test.open_read(&escape));
    assert_eq!(open_err, RemoteError::NotFound);

    // A write through the same escape path must land inside `root`, never
    // beside the real secret in `base`.
    fs_under_test
        .create(&escape, 0, None)
        .expect("create")
        .finish()
        .expect("finish");
    assert_eq!(
        fs::read(root.join("secret.txt")).expect("read written file"),
        b""
    );
    assert_eq!(
        fs::read(base.path().join("secret.txt")).expect("read real secret"),
        b"top-secret-outer",
        "the real secret one level above root must be untouched by the write"
    );
}

/// A single hostile NAME containing both `..` and `/` together, exactly the
/// shape a compromised/malicious server could hand back as one listing
/// entry's `name` (never split into several `.child()` calls by the
/// caller - this is what reaches `LocalDirFs` if nothing upstream ever
/// validated it). Must not escape to a real file two components above a
/// non-empty resolved prefix.
#[test]
fn a_single_attacker_controlled_name_combining_dot_dot_and_slash_cannot_escape() {
    let base = tempfile::tempdir().expect("tempdir");
    fs::write(base.path().join("canary.txt"), b"canary-secret").expect("write canary");
    let root = base.path().join("workspace");
    fs::create_dir(&root).expect("mkdir workspace");

    let fs_under_test = LocalDirFs::new(root.clone());
    // One single String, as a hostile `RemoteEntry::name` might arrive.
    let hostile_name = "../../../../canary.txt";
    let escape = RemotePath::root().child(hostile_name);

    assert_eq!(
        fs_under_test.stat(&escape).expect("stat"),
        None,
        "the hostile name must resolve under root, not to the real canary file"
    );
    let err = expect_open_read_err(fs_under_test.open_read(&escape));
    assert_eq!(err, RemoteError::NotFound);
    assert_eq!(
        fs::read(base.path().join("canary.txt")).expect("read real canary"),
        b"canary-secret",
        "the real canary file outside root must be completely untouched"
    );
}
