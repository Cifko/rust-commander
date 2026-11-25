//! Independent acceptance pass (tester role) for task T198 ("Render the two
//! dialogs in `ui/dialogs.rs`"), on top of the programmer's own ~8 headless
//! UI tests (`src/ui/mod.rs::t198_host_key_and_remote_credentials_tests`)
//! and the reviewer/ux-reviewer's APPROVEs. This file covers one acceptance
//! criterion that needs a real, app-level `FakeConnector` flow rather than
//! rendering a `Dialog` value set up by hand: F41.4's own explicit rule -
//! "The key the user accepted is compared again on the reconnect. If the
//! server offers yet another key by then, the changed-key dialog opens
//! again, comparing against the key just stored" - exercised through two
//! *consecutive* rotations of the same host key, within what a user would
//! experience as one session, to prove the second `Changed` dialog compares
//! against the key the first `Replace` just stored, not the server's
//! original key.
//!
//! Driven the same way `tests/remote.rs` (task T197) already drives F41
//! flows: `FakeConnector` over `LocalDirFs` (the "Test seam", `remote/
//! localdir.rs`), `AppState::open_typed_path`/`dispatch`/`confirm_dialog`/
//! `cancel_dialog`, and `poll_net`, with no `egui` anywhere - this scenario
//! is a pure app/state-level security property, not a rendering one, so a
//! headless-UI pass through `CommanderApp` would only add noise without
//! checking anything more. The click-simulation and typed-field acceptance
//! criteria that *do* need `egui` instead live in
//! `src/ui/mod.rs::t198_tester_acceptance_tests`, next to the programmer's
//! own T198 tests, because they need crate-internal access
//! (`ui::dialogs::DialogButtons`/`main_dialog_scope`, both `pub(crate)`) that
//! an external integration test such as this file cannot reach.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use commander::app::{AppState, Dialog, HostKeyPrompt, Side};
use commander::command::Command;
use commander::net::Credentials;
use commander::panel::PanelState;
use commander::remote::localdir::{Call, FakeConnector, LocalDirFs};
use commander::remote::{Endpoint, HostKeyInfo, RemotePath, Scheme};

fn srv() -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: "srv".to_string(),
        port: 22,
    }
}

/// A distinct `key_base64` per fingerprint, matching `remote/localdir.rs`'s
/// own tests and `tests/remote.rs`'s `host_key` helper: `KnownHosts::check`
/// compares key material (`key_base64`), not a caller's own fingerprint
/// text, so each rotation needs its own.
fn host_key(fingerprint: &str) -> HostKeyInfo {
    HostKeyInfo {
        key_type: "ED25519".to_string(),
        key_base64: format!("KEY-{fingerprint}"),
        fingerprint: fingerprint.to_string(),
    }
}

fn bob_pw() -> Credentials {
    Credentials {
        user: "bob".to_string(),
        password: "pw".to_string(),
    }
}

/// Mirrors `tests/remote.rs`'s own `Rig`/`rig()`, trimmed to just what this
/// file's one scenario needs: a `home/bob` folder two levels deep (so
/// `GoUp`, then `Enter` back into `bob`, each trigger their own `List` call
/// that a test can target with `LocalDirFs::fail`), one required-credentials
/// server, and host key `K1` already offered.
struct Rig {
    state: AppState,
    connector: Arc<FakeConnector>,
    srv_fs: Arc<LocalDirFs>,
    _dirs: Vec<tempfile::TempDir>,
}

/// A fresh `home/bob/notes.txt` folder tree plus the `LocalDirFs` over it -
/// factored out so a test can swap in a brand-new, never-scripted-to-fail
/// `LocalDirFs` for the same `Endpoint` once a `ConnectionLost` test seam
/// (`LocalDirFs::fail`, which has no "unfail" - it scripts that `Call`
/// forever on that one instance) has done its job, exactly like
/// `tests/remote.rs::connection_lost_drops_the_session_and_the_next_
/// navigation_reconnects`'s own `fresh_fs`/`fresh_root`.
fn fresh_server_fs() -> (tempfile::TempDir, Arc<LocalDirFs>) {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("home").join("bob")).expect("mkdir -p home/bob");
    std::fs::write(
        root.path().join("home").join("bob").join("notes.txt"),
        b"hi",
    )
    .expect("write notes.txt");
    let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
    (root, fs)
}

fn rig() -> Rig {
    let (root, local_fs) = fresh_server_fs();

    let connector = Arc::new(FakeConnector::new());
    connector.add_server(
        srv(),
        local_fs.clone(),
        RemotePath::root().child("home").child("bob"),
    );
    connector.set_host_key(&srv(), Some(host_key("SHA256:AAAA1111")));
    connector.require_credentials(&srv(), bob_pw());

    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");

    let mut state = AppState::new_with_repaint(left, right, Arc::new(|| {}));
    state.remote_connector = connector.clone();

    Rig {
        state,
        connector,
        srv_fs: local_fs,
        _dirs: vec![root, left_dir, right_dir],
    }
}

/// Waits (with a 10s deadline, never a fixed sleep) until `rig.state` has
/// actually popped and applied `count` background results in total
/// (`AppState::results_applied`), calling `poll_net` on every spin so a
/// result sitting in a channel is picked up as soon as it arrives.
///
/// F51.3 note (why this isn't a plain repaint-counter wait): a connecting
/// job's `ConnectReporter::line` also calls repaint for every connect log
/// line it sends (there can be several per connect, all before its own
/// final result), so a plain repaint count can no longer tell "one more
/// log line" apart from "the request's own final result" the way it could
/// when every worker called repaint exactly once. `results_applied` only
/// counts an actual applied background result, so waiting on it has none
/// of that ambiguity.
fn await_result(rig: &mut Rig, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.state.results_applied() < count as u64 {
        assert!(
            Instant::now() < deadline,
            "the worker did not send result {count}"
        );
        rig.state.poll_net(Instant::now());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// F41.4's own worked-example rule, taken to its second step: "The key the
/// user accepted is compared again on the reconnect. If the server offers
/// yet another key by then, the changed-key dialog opens again, comparing
/// against the key just stored."
///
/// `tests/remote.rs::f41_24_host_key_changed_enter_cancels_and_the_store_
/// still_holds_k1` already covers a *single* rotation (K1 trusted, K2
/// offered, Cancel leaves K1 trusted). This test is the scenario that bullet
/// describes but nothing existing covers: K1 trusted, K2 offered and
/// *accepted* (Replace), and then - modelling "the server immediately
/// offers yet another key on the very next connection attempt" - K3 offered
/// before the user ever does anything else. The bug this guards against:
/// comparing the second rotation against the *original* K1 (stale) rather
/// than K2 (the key `Replace` just stored) would either wrongly show K1 as
/// "trusted" in the dialog (a real security-relevant lie: K1 is no longer
/// what this app trusts) or, worse, wrongly accept K3 as already-known if a
/// stale comparison happened to consider it unchanged.
#[test]
fn a_second_host_key_rotation_right_after_replacing_the_first_compares_against_the_just_stored_key()
{
    let mut rig = rig();

    // Initial connect: `Unknown server` (no key trusted yet), Trust and
    // connect, F41.5's credentials dialog typed in, then the listing - the
    // ordinary F41.24 open flow (`tests/remote.rs`'s own first test), just
    // using the URL's embedded `user:password` so this file doesn't also
    // need to drive `Dialog::RemoteCredentials` by hand.
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("a URL always succeeds synchronously");
    await_result(&mut rig, 1);
    assert!(
        matches!(
            rig.state.dialog,
            Some(Dialog::HostKey {
                kind: HostKeyPrompt::New(_),
                ..
            })
        ),
        "sanity: expected the Unknown server dialog, got {:?}",
        rig.state.dialog
    );
    rig.state.confirm_dialog(); // Trust and connect.
    await_result(&mut rig, 2);
    assert_eq!(rig.state.dialog, None, "sanity: the folder should open");
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        rig.connector.connects().len(),
        2,
        "F41.4: the first attempt hits HostKeyUnknown, Trust starts a second \
         (this time successful) attempt \"from the beginning\""
    );

    // ---- First rotation: K1 -> K2, Replace --------------------------------
    rig.connector
        .set_host_key(&srv(), Some(host_key("SHA256:BBBB2222")));
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        commander::remote::RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 3);
    assert!(
        matches!(rig.state.dialog, Some(Dialog::Error { .. })),
        "sanity: the dropped session should surface as an error first, got {:?}",
        rig.state.dialog
    );
    rig.state.cancel_dialog();

    // `LocalDirFs::fail` has no "unfail": swap in a brand-new, never-scripted
    // `LocalDirFs` for the reconnect that is about to succeed (mirroring
    // `tests/remote.rs`'s own `fresh_fs`/`fresh_root` for the identical
    // problem) - this only replaces the *data* backend `FakeConnector` hands
    // back once `connect` succeeds; the host-key check itself is
    // `FakeConnector`'s own and is untouched by this swap.
    // `add_server` re-registers the endpoint from scratch (no host key, no
    // required credentials), so both must be re-applied right after it -
    // otherwise this swap would itself silently undo the rotation and the
    // credentials requirement this test is trying to exercise.
    let (fresh_root_1, fresh_fs_1) = fresh_server_fs();
    rig.connector.add_server(
        srv(),
        fresh_fs_1.clone(),
        RemotePath::root().child("home").child("bob"),
    );
    rig.connector
        .set_host_key(&srv(), Some(host_key("SHA256:BBBB2222")));
    rig.connector.require_credentials(&srv(), bob_pw());
    rig.srv_fs = fresh_fs_1;
    rig._dirs.push(fresh_root_1);

    // The dropped session forces the next navigation to reconnect
    // (`remote/worker.rs`'s `drop_session`), which is where the first
    // rotation's `Changed` dialog appears.
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 4);
    let k1 = host_key("SHA256:AAAA1111");
    let k2 = host_key("SHA256:BBBB2222");
    match &rig.state.dialog {
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::Changed { trusted, offered },
            ..
        }) => {
            assert_eq!(
                trusted.key_base64, k1.key_base64,
                "first rotation: trusted should still be K1 going in"
            );
            assert_eq!(*offered, k2, "first rotation: offered should be K2");
        }
        other => panic!("expected Dialog::HostKey(Changed) for the first rotation, got {other:?}"),
    }
    rig.state.confirm_dialog(); // Replace the key and connect.
    await_result(&mut rig, 5);
    assert_eq!(
        rig.state.dialog, None,
        "sanity: Replace should reconnect straight through (remembered bob/pw) \
         with no further dialog"
    );
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/home"));
    assert_eq!(
        rig.state
            .known_hosts
            .check("srv", 22, &k2.key_type, &k2.key_base64,),
        commander::remote::Trust::Known,
        "K2 should now be the trusted key"
    );

    // ---- Second rotation, right after the first: K2 -> K3, on the very ---
    // ---- next connection attempt -------------------------------------
    // The cursor landed on `bob` after `GoUp` (F41.7); entering it again
    // issues a fresh `List(home/bob)`, which this fails the same way, to
    // force one more reconnect - and so one more `connect()` call - right
    // on the heels of the first replace. Note: the K3 rotation itself is
    // scripted further down, *after* the `add_server` swap below - `add_
    // server` resets any host key already scripted for this endpoint back
    // to "none" (see the matching comment by the first rotation's own
    // swap), so scripting it here, before that reset, would just be undone.
    let cursor_name = rig.state.left.entries[rig.state.left.cursor].name.clone();
    assert_eq!(cursor_name, "bob", "sanity: cursor should be back on bob");
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home").child("bob")),
        commander::remote::RemoteError::ConnectionLost("gone again".to_string()),
    );
    rig.state.dispatch(Command::Enter);
    await_result(&mut rig, 6);
    assert!(
        matches!(rig.state.dialog, Some(Dialog::Error { .. })),
        "sanity: the second dropped session should also surface as an error \
         first, got {:?}",
        rig.state.dialog
    );
    rig.state.cancel_dialog();

    // Same "no unfail" workaround as the first rotation, for the reconnect
    // that is about to succeed - and the same re-apply-after-swap ordering.
    let (fresh_root_2, fresh_fs_2) = fresh_server_fs();
    rig.connector.add_server(
        srv(),
        fresh_fs_2.clone(),
        RemotePath::root().child("home").child("bob"),
    );
    rig.connector
        .set_host_key(&srv(), Some(host_key("SHA256:CCCC3333")));
    rig.connector.require_credentials(&srv(), bob_pw());
    rig.srv_fs = fresh_fs_2;
    rig._dirs.push(fresh_root_2);

    let connects_before_second_reconnect = rig.connector.connects().len();
    rig.state.dispatch(Command::Enter);
    await_result(&mut rig, 7);
    let k3 = host_key("SHA256:CCCC3333");
    match &rig.state.dialog {
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::Changed { trusted, offered },
            ..
        }) => {
            // The whole point of this test: `trusted` must be K2 (the key
            // the first Replace just stored), never K1 (the server's
            // original key, long since superseded) - and `offered` is the
            // brand-new K3.
            assert_eq!(
                trusted.key_base64, k2.key_base64,
                "the second Changed dialog must compare against K2 (just \
                 stored by the first Replace), not K1 (the original key) - \
                 got trusted = {trusted:?}"
            );
            assert_ne!(
                trusted.key_base64, k1.key_base64,
                "the second Changed dialog must not still be comparing \
                 against the stale original K1"
            );
            assert_eq!(*offered, k3, "second rotation: offered should be K3");
        }
        other => panic!("expected Dialog::HostKey(Changed) for the second rotation, got {other:?}"),
    }
    assert_eq!(
        rig.connector.connects().len(),
        connects_before_second_reconnect + 1,
        "the second rotation must have been a genuine new connect() call, \
         not a cached/stale comparison"
    );

    // Replace again: K3 becomes trusted, K2 and K1 are both superseded.
    rig.state.confirm_dialog();
    await_result(&mut rig, 8);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        rig.state
            .known_hosts
            .check("srv", 22, &k3.key_type, &k3.key_base64),
        commander::remote::Trust::Known,
        "K3 should now be the trusted key"
    );
    assert_ne!(
        rig.state
            .known_hosts
            .check("srv", 22, &k1.key_type, &k1.key_base64),
        commander::remote::Trust::Known,
        "K1 must no longer read as trusted"
    );
}
