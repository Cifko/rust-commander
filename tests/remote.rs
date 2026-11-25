//! App-level F41 flows (task T197, DESIGN.md 5.21): `FakeConnector` over
//! `LocalDirFs` (the "Test seam"), driving `AppState` exactly as the real
//! UI would - `dispatch`, `open_typed_path`/`run_command_line`,
//! `confirm_dialog`/`cancel_dialog` and `poll_net` - with no `egui` and no
//! real network anywhere. These follow F41.24's own worked example as far
//! as T197's own scope goes: opening, listing, navigating, the host-key and
//! credentials dialogs (asserted as `AppState::dialog` values, never
//! rendered), the F23.9 timeout and supersession rules, a lost session's
//! lazy reconnect, and F41.17's command-history redaction. F5-F8/F3/F4 (the
//! transfer/view/edit flows) are later tasks' own scope (T199-T201), so they
//! are not here. F41.16's exit-time session close (`AppState::
//! disconnect_all`'s own 5.21 "Exit" additions) is T206's own scope, at the
//! bottom of this file.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use commander::app::{confirm_permanent_delete_message, AppState, Dialog, HostKeyPrompt, Side};
use commander::archive::temp::TempFiles;
use commander::archive::{ArchiveFormat, ArchiveIndex, RawMember};
use commander::command::Command;
use commander::fs::{Entry, EntryKind};
use commander::jobs::ConflictChoice;
use commander::launch::{comspec, LaunchArgs, LaunchRequest, Launcher};
use commander::net::{timeout_message, Credentials};
use commander::ops::pack::{pack_into_remote_message, PACK_REMOTE_SOURCE_ERROR};
use commander::ops::OpKind;
use commander::panel::PanelState;
use commander::remote::localdir::{Call, FakeConnector, LocalDirFs};
use commander::remote::secrets::{MemorySecretStore, SecretStore, UNSUPPORTED_MESSAGE};
use commander::remote::{
    connect_error_message, not_open_message, parse_url, ConnectError, Endpoint, HostKeyInfo,
    KnownHosts, RemoteError, RemotePath, Scheme, ServerKey, Trust, COMPARE_REMOTE_ERROR,
};
use commander::shellmenu::ContextTarget;

/// `srv`'s `Endpoint` (SFTP, the default port 22) - F41.24's own example
/// server.
fn srv() -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: "srv".to_string(),
        port: 22,
    }
}

fn server_key(user: &str) -> ServerKey {
    ServerKey {
        scheme: Scheme::Sftp,
        user: user.to_string(),
        host: "srv".to_string(),
        host_shown: "srv".to_string(),
        port: 22,
    }
}

/// A distinct `key_base64` per fingerprint, exactly as `remote/localdir.rs`'s
/// own tests build one - `KnownHosts::check` compares key material, not the
/// caller's own fingerprint text.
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

/// A test rig: two local panels (left/right - neither is remote at the
/// start, as F41.24's own example has it), a `FakeConnector` already
/// installed as `state.remote_connector`, and a repaint counter so tests can
/// wait (with a deadline, never a fixed sleep) for a worker thread's result
/// without reaching into any private field. `srv_fs` is `srv`'s own
/// `LocalDirFs`, kept directly so a test can script one of its calls to
/// fail (`LocalDirFs::fail`) without needing a new accessor just for that.
/// `_dirs` keeps every temp directory this rig created alive for as long as
/// the rig itself lives.
struct Rig {
    state: AppState,
    repaints: Arc<AtomicUsize>,
    connector: Arc<FakeConnector>,
    srv_fs: Arc<LocalDirFs>,
    _dirs: Vec<tempfile::TempDir>,
}

/// Builds a `Rig` with `srv` registered as F41.24's own example server:
/// `/etc/motd`, `/home/bob/docs/a.txt`, `/home/bob/photo.jpg` and
/// `/home/bob/notes.txt`, home `/home/bob`, host key `K1`
/// (`SHA256:AAAA1111`), accepting only `bob`/`pw`.
fn rig() -> Rig {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("etc")).expect("mkdir etc");
    std::fs::write(root.path().join("etc").join("motd"), b"hello12bytes").expect("write motd");
    std::fs::create_dir_all(root.path().join("home").join("bob").join("docs"))
        .expect("mkdir -p home/bob/docs");
    std::fs::write(
        root.path()
            .join("home")
            .join("bob")
            .join("docs")
            .join("a.txt"),
        b"hello",
    )
    .expect("write a.txt");
    std::fs::write(
        root.path().join("home").join("bob").join("photo.jpg"),
        vec![0u8; 2000],
    )
    .expect("write photo.jpg");
    std::fs::write(
        root.path().join("home").join("bob").join("notes.txt"),
        vec![0u8; 100],
    )
    .expect("write notes.txt");
    let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));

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

    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    state.remote_connector = connector.clone();
    state.known_hosts = KnownHosts::default();

    Rig {
        state,
        repaints,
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
/// counts an actual `NetResult`/`ArchiveResult`/`RemoteResult` popped off
/// its channel, so waiting on it has none of that ambiguity. This always
/// drains unconditionally with `poll_net`, so it is never the right choice
/// for a test that deliberately wants to see a result sitting in its
/// channel, still unapplied, because a dialog is open (F23.9) - no test in
/// this file currently needs that.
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

fn names_of(state: &AppState, side: Side) -> Vec<String> {
    let panel = match side {
        Side::Left => &state.left,
        Side::Right => &state.right,
    };
    panel.entries.iter().map(|e| e.name.clone()).collect()
}

// ---- F41.24's own worked example, as far as T197's scope goes -------------

#[test]
fn f41_24_cd_sftp_srv_opens_the_unknown_server_dialog() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("a URL always succeeds synchronously (it only ever starts a job or a dialog)");
    // F41.2: "the status line shows `Connecting to sftp://srv...`" while
    // the request is still pending.
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Connecting to sftp://srv...")
    );
    await_result(&mut rig, 1);
    // MINOR m6 (code review round 1): once resolved (here, into a dialog),
    // the status clears.
    assert_eq!(rig.state.pending_status(Side::Left), None);

    match &rig.state.dialog {
        Some(Dialog::HostKey {
            side,
            kind: HostKeyPrompt::New(info),
            ..
        }) => {
            assert_eq!(*side, Side::Left);
            assert_eq!(info.fingerprint, "SHA256:AAAA1111");
            assert_eq!(info.key_type, "ED25519");
        }
        other => panic!("expected Dialog::HostKey(New), got {other:?}"),
    }
}

#[test]
fn f41_24_trust_and_connect_then_credentials_then_the_listing() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::New(_),
            ..
        })
    ));

    // "Trust and connect": the key is stored, and the connection starts
    // again "from the beginning" (F41.4) - a new request, which this time
    // gets past the host key but has no credentials at all yet.
    rig.state.confirm_dialog();
    await_result(&mut rig, 2);
    match &rig.state.dialog {
        Some(Dialog::RemoteCredentials {
            server_addr,
            user,
            error,
            ..
        }) => {
            assert_eq!(server_addr, "sftp://srv");
            assert_eq!(user, "");
            assert_eq!(*error, None);
        }
        other => panic!("expected Dialog::RemoteCredentials, got {other:?}"),
    }
    assert_eq!(
        rig.state.known_hosts.check(
            "srv",
            22,
            "ED25519",
            &host_key("SHA256:AAAA1111").key_base64
        ),
        Trust::Known
    );

    // OK with bob/bad: a job starts, fails `AuthFailed`, and the dialog
    // reopens with the user kept, the password cleared and the F41.5 error
    // line.
    if let Some(Dialog::RemoteCredentials { user, password, .. }) = &mut rig.state.dialog {
        *user = "bob".to_string();
        *password = "bad".to_string();
    }
    rig.state.confirm_dialog();
    await_result(&mut rig, 3);
    match &rig.state.dialog {
        Some(Dialog::RemoteCredentials {
            user,
            password,
            error,
            ..
        }) => {
            assert_eq!(user, "bob");
            assert_eq!(password, "");
            // MINOR m1 (code review round 1): the exact
            // `connect_error_message(&ConnectError::AuthFailed, ..)` text,
            // period included - not a hand-typed copy that can drift from
            // it.
            assert_eq!(
                error.as_deref(),
                Some(connect_error_message(&ConnectError::AuthFailed, &server_key("bob")).as_str())
            );
        }
        other => panic!("expected Dialog::RemoteCredentials with an error, got {other:?}"),
    }

    // OK with bob/pw: the folder opens.
    if let Some(Dialog::RemoteCredentials { password, .. }) = &mut rig.state.dialog {
        *password = "pw".to_string();
    }
    rig.state.confirm_dialog();
    await_result(&mut rig, 4);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        names_of(&rig.state, Side::Left),
        vec!["..", "docs", "notes.txt", "photo.jpg"]
    );
    assert_eq!(rig.state.left.cursor, 0);
    assert_eq!(
        rig.state.left.remote.as_ref().map(|loc| loc.shown()),
        Some("sftp://bob@srv/home/bob".to_string())
    );

    // Backspace (`Command::GoUp`): the parent, cursor on the folder just
    // left.
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 5);
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/home"));
    let cursor_name = rig.state.left.entries[rig.state.left.cursor].name.clone();
    assert_eq!(cursor_name, "bob");

    // Ctrl+\ (`Command::GoRoot`): the root, no `[..]` row.
    rig.state.dispatch(Command::GoRoot);
    await_result(&mut rig, 6);
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/"));
    assert_eq!(names_of(&rig.state, Side::Left), vec!["etc", "home"]);

    // `cd ~/docs` (step 0b's `Typed::Home`): home-relative, on the already
    // open session - no new host-key/credentials step, and no new
    // `connect` call either (the worker reuses the open session).
    rig.state.open_typed_path(Side::Left, "~/docs").expect("ok");
    await_result(&mut rig, 7);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob/docs")
    );
    assert_eq!(names_of(&rig.state, Side::Left), vec!["..", "a.txt"]);

    // The right panel: `cd sftp://srv/etc` reuses the open session and the
    // remembered credentials - no dialog at all.
    rig.state
        .open_typed_path(Side::Right, "sftp://srv/etc")
        .expect("ok");
    await_result(&mut rig, 8);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(rig.state.right.path, PathBuf::from("sftp://bob@srv/etc"));
    assert_eq!(names_of(&rig.state, Side::Right), vec!["..", "motd"]);

    assert_eq!(
        rig.connector.connects().len(),
        4,
        "once per Open attempt (the two List navigations and the home-relative \
         cd/right-panel cd all reuse the already-open session)"
    );
}

/// MAJOR M1 (code review round 1): trusting an unknown key must reconnect
/// with the *same* typed credentials (F41.4: "the connection starts again
/// from the beginning"; 5.21: "start `Open` again with the same `url`") -
/// not an empty user name, which would wrongly re-prompt even though
/// `bob`/`pw` was typed right there in the URL.
#[test]
fn trusting_an_unknown_key_reconnects_with_the_same_typed_credentials() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::New(_),
            ..
        })
    ));

    rig.state.confirm_dialog(); // Trust and connect.
    await_result(&mut rig, 2);
    assert_eq!(
        rig.state.dialog, None,
        "must reconnect with bob/pw, not re-prompt for credentials"
    );
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
}

/// MINOR m2 (code review round 1): F41.7's "`cd ..` at `/` does nothing".
#[test]
fn cd_dot_dot_at_remote_root_does_nothing() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    rig.state.dispatch(Command::GoRoot);
    await_result(&mut rig, 2);
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/"));

    rig.state.open_typed_path(Side::Left, "..").expect("ok");
    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "no request should ever have started"
    );
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/"));
}

// ---- BLOCKER B1: leaving a remote panel clears `PanelState::remote` -------

/// Per 5.21: "every listing the app applies sets [`remote`] ... to `None`
/// for every other kind" - a drive-letter `cd` out of a remote panel falls
/// through to `navigate`'s plain local branch (F41.7's own step 0b
/// explicitly excludes drive-letter text), which must clear `remote`
/// itself rather than leaving it pointing at the server the panel just
/// left.
#[test]
fn cd_to_a_local_folder_from_a_remote_panel_clears_remote() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert!(rig.state.left.remote.is_some());

    let local_dir = tempfile::tempdir().expect("tempdir");
    let text = local_dir.path().to_string_lossy().into_owned();
    rig.state.open_typed_path(Side::Left, &text).expect("ok");

    assert!(
        rig.state.left.remote.is_none(),
        "BLOCKER B1: PanelState::remote must be cleared on leaving the server"
    );
    assert_eq!(rig.state.left.path, local_dir.path());
    rig._dirs.push(local_dir);
}

/// BLOCKER B1's own regression shape: once back on a local folder,
/// `Command::GoUp` must take the ordinary local `plan_up` path, never
/// `navigate_remote` - which it would, wrongly, if `remote` had been left
/// `Some` by the `cd` that left the server.
#[test]
fn go_up_after_returning_to_local_stays_local() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);

    let local_dir = tempfile::tempdir().expect("tempdir");
    let sub = local_dir.path().join("sub");
    std::fs::create_dir(&sub).expect("mkdir sub");
    let text = sub.to_string_lossy().into_owned();
    rig.state.open_typed_path(Side::Left, &text).expect("ok");
    assert!(rig.state.left.remote.is_none());

    rig.state.dispatch(Command::GoUp);
    assert!(
        rig.state.left.remote.is_none(),
        "BLOCKER B1: GoUp after returning to local must stay local"
    );
    assert_eq!(rig.state.left.path, local_dir.path());
    rig._dirs.push(local_dir);
}

/// BLOCKER B1's share case: `cd \\\\fsrv\\share` to an already-open share
/// from a remote panel must clear `remote` too (the `PendingKind::List`/
/// `Open` arm `poll_net`'s plain `net_rx` loop applies).
#[test]
fn cd_to_an_open_share_from_a_remote_panel_clears_remote() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);

    let share_dir = tempfile::tempdir().expect("tempdir");
    rig.state.mounts.add(commander::net::Mount {
        share: commander::net::ShareName {
            server: "fsrv".to_string(),
            share: "share".to_string(),
        },
        local_root: share_dir.path().to_path_buf(),
        owned: false,
    });
    rig.state
        .open_typed_path(Side::Left, r"\\fsrv\share")
        .expect("ok");
    await_result(&mut rig, 2);

    assert!(
        rig.state.left.remote.is_none(),
        "BLOCKER B1: an already-open share must clear remote too"
    );
    rig._dirs.push(share_dir);
}

#[test]
fn a_known_user_with_no_password_anywhere_asks_before_contacting_the_server() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob@srv")
        .expect("ok");
    match &rig.state.dialog {
        Some(Dialog::RemoteCredentials {
            server_addr, user, ..
        }) => {
            assert_eq!(server_addr, "sftp://srv");
            assert_eq!(user, "bob");
        }
        other => panic!("expected Dialog::RemoteCredentials, got {other:?}"),
    }
    assert_eq!(
        rig.connector.connects().len(),
        0,
        "F41.5: nothing is sent to the server first"
    );
}

#[test]
fn f41_24_host_key_changed_enter_cancels_and_the_store_still_holds_k1() {
    let mut rig = rig();
    // A fresh store that already trusts K1 (as if a previous session had).
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust K1 in memory");
    rig.connector
        .set_host_key(&srv(), Some(host_key("SHA256:BBBB2222")));

    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("ok");
    await_result(&mut rig, 1);
    match &rig.state.dialog {
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::Changed { trusted, offered },
            ..
        }) => {
            // `trusted` comes back from `KnownHosts` itself, which
            // recomputes a real fingerprint from `key_base64` rather than
            // trusting the caller's own (here, fake) `fingerprint` text -
            // `key_type`/`key_base64` are what it actually stored.
            // `offered` is `FakeConnector`'s own scripted value verbatim
            // (the same as a brand-new, never-before-seen key would be).
            let k1 = host_key("SHA256:AAAA1111");
            assert_eq!(trusted.key_type, k1.key_type);
            assert_eq!(trusted.key_base64, k1.key_base64);
            assert_eq!(*offered, host_key("SHA256:BBBB2222"));
        }
        other => panic!("expected Dialog::HostKey(Changed), got {other:?}"),
    }

    // Enter/Cancel: nothing changes, nothing is stored.
    rig.state.cancel_dialog();
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.known_hosts.check(
            "srv",
            22,
            "ED25519",
            &host_key("SHA256:AAAA1111").key_base64
        ),
        Trust::Known,
        "K1 is still trusted"
    );
}

#[test]
fn f41_24_ftps_server_opens_and_shows_its_header() {
    let mut rig = rig();
    let ftp_root = tempfile::tempdir().expect("tempdir");
    std::fs::write(ftp_root.path().join("notes.txt"), b"x").expect("write");
    let ftp_fs = Arc::new(LocalDirFs::new(ftp_root.path().to_path_buf()));
    rig._dirs.push(ftp_root);
    let ftp_endpoint = Endpoint {
        scheme: Scheme::Ftps,
        host: "ftp.example".to_string(),
        port: 21,
    };
    rig.connector
        .add_server(ftp_endpoint.clone(), ftp_fs, RemotePath::root());
    rig.connector.require_credentials(
        &ftp_endpoint,
        Credentials {
            user: "alice".to_string(),
            password: "secret".to_string(),
        },
    );

    rig.state
        .open_typed_path(Side::Left, "ftps://ftp.example")
        .expect("ok");
    // FTPS has no host key, and no user/password is known yet - a job
    // starts (there is no known user to shortcut on), reaches `FEAT`-less
    // F41.5 credential checking and comes back `NeedsCredentials`.
    await_result(&mut rig, 1);
    match &rig.state.dialog {
        Some(Dialog::RemoteCredentials { server_addr, .. }) => {
            assert_eq!(server_addr, "ftps://ftp.example");
        }
        other => panic!("expected Dialog::RemoteCredentials, got {other:?}"),
    }
    if let Some(Dialog::RemoteCredentials { user, password, .. }) = &mut rig.state.dialog {
        *user = "alice".to_string();
        *password = "secret".to_string();
    }
    rig.state.confirm_dialog();
    await_result(&mut rig, 2);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("ftps://alice@ftp.example/")
    );
}

#[test]
fn cd_ftp_scheme_is_rejected_with_its_own_text_and_never_contacts_anything() {
    let mut rig = rig();
    let expected = parse_url("ftp://srv").expect_err("ftp:// is always rejected");
    let err = rig
        .state
        .open_typed_path(Side::Left, "ftp://srv")
        .expect_err("ftp:// must be rejected");
    assert_eq!(err, expected);
    assert_eq!(rig.connector.connects().len(), 0);
}

/// A generic `ConnectError` (F41.8/F41.19/F41.20's non-dialog connect
/// failures all share this one path) gives a plain Error dialog with
/// exactly `connect_error_message`'s own text - `ShellMissing` stands in
/// here for the whole family (`TlsRefused`/`Certificate`/`NoSftp`/...),
/// since they all go through the same `apply_remote_result` arm.
#[test]
fn a_generic_connect_error_gives_a_plain_error_dialog() {
    let mut rig = rig();
    rig.connector.script_error(
        &srv(),
        Some(ConnectError::ShellMissing("no posix shell".to_string())),
    );

    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);

    let expected = connect_error_message(
        &ConnectError::ShellMissing("no posix shell".to_string()),
        &server_key("bob"),
    );
    assert_eq!(rig.state.dialog, Some(Dialog::Error { message: expected }));
}

/// `start_remote_check` is the low-level primitive `AppState::
/// begin_transfer_check` (and, through it, `Dialog::Transfer`'s own
/// `confirm_dialog` step) is built on, kept `pub` so this test can drive it
/// directly with no dialog open at all - its own result then has nowhere to
/// go (`AppState::apply_transfer_check` is a no-op unless some
/// `Dialog::Transfer`'s `checking` names this exact check's id, T200): no
/// panel status while pending (unlike `Open`/`List`, `RemoteCheck` is
/// always silent) and nothing shown once it lands.
#[test]
fn start_remote_check_runs_the_job_and_is_silently_dropped_with_no_dialog_open() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    let loc = rig.state.left.remote.clone().expect("left panel is remote");

    rig.state.start_remote_check(Side::Left, loc);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "a RemoteCheck never shows a panel status"
    );
    await_result(&mut rig, 2);
    assert_eq!(
        rig.state.dialog, None,
        "no Dialog::Transfer was open to finish, so the result is dropped"
    );
}

// ---- F23.9 timeout and supersession ----------------------------------------

/// Builds a rig whose `srv` is already registered with a *gated*
/// `LocalDirFs` from the very start - every call blocks until the test
/// sends on the returned channel (or drops it), the same "hold the request
/// open" seam `net/worker.rs`'s own pending/timeout tests already use.
/// Exactly 3 tokens are sent up front, enough for the initial `Open`'s own
/// `home` + `stat` + `list` calls (F41.2) to go through unblocked and open
/// the session - `rig()`'s usual, un-gated `srv` registration is replaced
/// *before* that connect ever happens, so (unlike swapping the registration
/// out from under an already-open session, which `Sessions` would just
/// keep reusing regardless) the open session really is backed by this one
/// gated `LocalDirFs` throughout. Every test using this rig only ever
/// starts one more `List` afterwards (reusing that same session), which
/// then blocks on its own first call (`stat`), the gate's token supply
/// already spent.
fn rig_with_gate() -> (Rig, mpsc::Sender<()>) {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");

    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("home").join("bob")).expect("mkdir -p");
    std::fs::write(root.path().join("home").join("bob").join("a.txt"), b"a").expect("write a.txt");
    std::fs::write(root.path().join("home").join("bob").join("b.txt"), b"b").expect("write b.txt");
    let (tx, rx) = mpsc::channel();
    for _ in 0..3 {
        tx.send(()).expect("send");
    }
    let gated = Arc::new(LocalDirFs::new(root.path().to_path_buf()).with_gate(rx));
    rig.connector
        .add_server(srv(), gated, RemotePath::root().child("home").child("bob"));
    rig._dirs.push(root);

    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert_eq!(rig.state.dialog, None, "the session is open with no dialog");

    (rig, tx)
}

#[test]
fn a_timeout_shows_the_timeout_error_and_a_later_result_is_ignored() {
    let (mut rig, gate_tx) = rig_with_gate();
    rig.state.net_timeout = Duration::from_millis(50);

    rig.state.dispatch(Command::GoUp); // a `List` of `/home`, gated on its first call.
    assert_eq!(rig.state.dialog, None);

    // While it is pending, ordinary input still works (F41.21/Q227: the UI
    // thread never waits for the network).
    let cursor_before = rig.state.left.cursor;
    rig.state.dispatch(Command::CursorDown);
    assert_ne!(
        rig.state.left.cursor, cursor_before,
        "the UI thread is not blocked while a remote request is pending"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.state.dialog.is_none() {
        assert!(Instant::now() < deadline, "the timeout never fired");
        std::thread::sleep(Duration::from_millis(1));
        rig.state.poll_net(Instant::now());
    }
    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: commander::net::timeout_message("srv"),
        })
    );

    // The late result, once it does arrive, changes nothing: it is for a
    // pending slot that no longer matches its id.
    rig.state.cancel_dialog();
    drop(gate_tx);
    await_result(&mut rig, 2);
    assert_eq!(rig.state.dialog, None);
}

#[test]
fn a_new_navigation_supersedes_a_still_pending_one() {
    let (mut rig, gate_tx) = rig_with_gate();

    rig.state.dispatch(Command::GoUp); // pending: `List` of `/home` (gated).
    rig.state.dispatch(Command::GoRoot); // supersedes it; pending: `List` of `/` (also gated).

    drop(gate_tx);
    await_result(&mut rig, 3);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/"));
}

// ---- F41.16's reconnect -----------------------------------------------------

#[test]
fn connection_lost_drops_the_session_and_the_next_navigation_reconnects() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert_eq!(rig.connector.connects().len(), 1);

    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 2);
    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: "Cannot open \"sftp://bob@srv/home\": gone".to_string(),
        })
    );
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed navigation never applied"
    );

    // The server is reachable again - register a fresh, working session
    // for the same endpoint (`FakeConnector::add_server` overwrites the old
    // entry). The next navigation must reconnect rather than keep trying
    // the dropped session.
    let fresh_root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(fresh_root.path().join("home")).expect("mkdir home");
    let fresh_fs = Arc::new(LocalDirFs::new(fresh_root.path().to_path_buf()));
    rig.connector.add_server(
        srv(),
        fresh_fs,
        RemotePath::root().child("home").child("bob"),
    );
    rig._dirs.push(fresh_root);

    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 3);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/home"));
    assert_eq!(rig.connector.connects().len(), 2, "reconnected once");
}

/// MAJOR M2 (code review round 1): `cd ~`/`cd ~/x` must reconnect "using
/// the session credentials without asking" (F41.16) when the session has
/// been lost, exactly like `navigate_remote`/`refresh_side` already do -
/// not with no credentials at all, which would wrongly re-prompt even
/// though `remote_credentials` already has the right ones remembered from
/// the original, successful open.
#[test]
fn connection_lost_then_cd_home_reconnects_silently_with_remembered_credentials() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);

    rig.srv_fs
        .fail(Call::Home, RemoteError::ConnectionLost("gone".to_string()));
    rig.state.open_typed_path(Side::Left, "~").expect("ok");
    await_result(&mut rig, 2);
    assert!(
        matches!(rig.state.dialog, Some(Dialog::Error { .. })),
        "the first attempt still fails and drops the dead session"
    );
    rig.state.cancel_dialog();

    // The server is reachable again.
    let fresh_root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(fresh_root.path().join("home").join("bob")).expect("mkdir -p");
    let fresh_fs = Arc::new(LocalDirFs::new(fresh_root.path().to_path_buf()));
    rig.connector.add_server(
        srv(),
        fresh_fs,
        RemotePath::root().child("home").child("bob"),
    );
    rig._dirs.push(fresh_root);

    rig.state.open_typed_path(Side::Left, "~").expect("ok");
    await_result(&mut rig, 3);
    assert_eq!(
        rig.state.dialog, None,
        "must reconnect with the remembered bob/pw, not re-prompt"
    );
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
}

// ---- F41.17's history redaction --------------------------------------------

#[test]
fn history_redaction_cd_with_a_password_is_stored_redacted() {
    let mut rig = rig();
    // MINOR m6 (code review round 1): a real settings location, so
    // `run_command_line`'s own `save_history` actually writes to disk -
    // otherwise there would be no file to check for a leaked password at
    // all.
    let settings_dir = tempfile::tempdir().expect("tempdir");
    rig.state.settings_location = Some(commander::settings::SettingsLocation::in_app_dir(
        settings_dir.path().to_path_buf(),
    ));

    rig.state.command_line = "cd sftp://bob:pw@srv/x".to_string();
    rig.state.run_command_line(Side::Left);

    assert_eq!(
        rig.state.settings.command_history.commands.last(),
        Some(&"cd sftp://bob@srv/x".to_string())
    );

    for entry in walk_files(settings_dir.path()) {
        let text = std::fs::read_to_string(&entry).unwrap_or_default();
        assert!(
            !text.contains("pw"),
            "{} must never contain the typed password",
            entry.display()
        );
    }
}

/// Every regular file under `dir`, recursively - `history_redaction_...`'s
/// own "no file contains the password" check, kept this small rather than
/// adding a `walkdir`-style dependency just for one test.
fn walk_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return files;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk_files(&path));
        } else {
            files.push(path);
        }
    }
    files
}

// ---- F41.23's Debug redaction -----------------------------------------------

// ---- Independent acceptance pass (T197): interactions between fixes ------

/// Point 1 of the independent acceptance pass: a realistic multi-step
/// session chaining three of the review's fixed bugs together, which no
/// single existing test exercises end to end - `ConnectionLost` on a remote
/// panel, then `cd` to a *local* folder (B1: `PanelState::remote` must
/// clear, and nothing from the dead session must linger - no stray dialog,
/// no stray pending request), then `cd` straight back to the *same* server
/// (F41.16: a fresh reconnect, not any cached/stale state from before the
/// loss - a second real `connect`, using the remembered session
/// credentials with no dialog at all, per `remote_auth_for`'s fix).
#[test]
fn connection_lost_then_local_then_back_to_the_server_reconnects_fresh() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert_eq!(rig.connector.connects().len(), 1);
    assert_eq!(
        rig.state.left.remote.as_ref().map(|loc| loc.shown()),
        Some("sftp://bob@srv/home/bob".to_string())
    );

    // Step 1: `ConnectionLost` on a navigation. The failed navigation never
    // applies (F41.8: "the panel stays where it was"), so `remote` is still
    // `Some`, still pointing at the now-dead session.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 2);
    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: "Cannot open \"sftp://bob@srv/home\": gone".to_string(),
        })
    );
    rig.state.cancel_dialog();
    assert!(
        rig.state.left.remote.is_some(),
        "the panel stayed where it was, so `remote` is untouched by the loss itself"
    );

    // Step 2: `cd` to a *local* folder. BLOCKER B1's fix must clear
    // `remote` here too, and no leftover dialog/pending state from the lost
    // session must surface.
    let local_dir = tempfile::tempdir().expect("tempdir");
    let text = local_dir.path().to_string_lossy().into_owned();
    rig.state.open_typed_path(Side::Left, &text).expect("ok");
    assert!(
        rig.state.left.remote.is_none(),
        "B1: remote must be cleared on leaving the server for a local folder"
    );
    assert_eq!(rig.state.left.path, local_dir.path());
    assert_eq!(rig.state.dialog, None, "no leftover dialog from the loss");
    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "no leftover pending request from the loss"
    );

    // Step 3: `cd` straight back to the same server, with no credentials in
    // the typed text at all - F41.16's "the session credentials without
    // asking" must still be remembered (`remote_credentials`, keyed by
    // endpoint, independent of the dropped `Sessions` entry), so this
    // reconnects with no dialog, as a genuinely fresh `connect` (not stale
    // state: the dropped session is gone from `Sessions`, so this can only
    // succeed by actually reconnecting).
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("ok");
    await_result(&mut rig, 3);
    assert_eq!(
        rig.state.dialog, None,
        "must reconnect silently with the remembered bob/pw, not re-prompt"
    );
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        names_of(&rig.state, Side::Left),
        vec!["..", "docs", "notes.txt", "photo.jpg"]
    );
    assert_eq!(
        rig.state.left.remote.as_ref().map(|loc| loc.shown()),
        Some("sftp://bob@srv/home/bob".to_string())
    );
    assert_eq!(
        rig.connector.connects().len(),
        2,
        "a genuinely fresh second connect, not a reuse of any stale state"
    );
    rig._dirs.push(local_dir);
}

/// Point 4a of the independent acceptance pass: `Command::GoUp` (Backspace/
/// Ctrl+PageUp, not the typed-`cd ..` path `cd_dot_dot_at_remote_root_does_
/// nothing` already covers) at a remote filesystem root must be a true
/// no-op - no request starts, nothing is shown, and the connector is not
/// even asked to reconnect.
#[test]
fn go_up_dispatch_at_remote_root_is_a_true_no_op() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    rig.state.dispatch(Command::GoRoot);
    await_result(&mut rig, 2);
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/"));
    let connects_before = rig.connector.connects().len();

    rig.state.dispatch(Command::GoUp);

    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "no request should ever have started"
    );
    assert_eq!(rig.state.left.path, PathBuf::from("sftp://bob@srv/"));
    assert_eq!(
        rig.connector.connects().len(),
        connects_before,
        "not even a reconnect attempt"
    );
}

/// Point 4b of the independent acceptance pass: two remote panels open to
/// *different* servers at once, with one side losing its connection while
/// the other has a navigation genuinely in flight (gated, so it is still
/// pending when the first side's dialog opens and is cancelled) - they must
/// not interfere with each other through the state they *do* share
/// (`Sessions`, keyed by `ServerKey` so a different server is a different
/// entry; `net_pending`'s `[Side::Left, Side::Right]` array; and the single
/// `remote_rx` channel, dispatched by each result's own `side` field).
#[test]
fn two_remote_panels_on_different_servers_do_not_interfere() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);

    // A second, independent server, gated so its *next* call (after the
    // initial `Open`'s own home+stat+list) blocks until released.
    let srv2_root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(srv2_root.path().join("home").join("alice").join("docs"))
        .expect("mkdir -p");
    std::fs::write(
        srv2_root
            .path()
            .join("home")
            .join("alice")
            .join("docs")
            .join("c.txt"),
        b"c",
    )
    .expect("write c.txt");
    let (gate2_tx, gate2_rx) = mpsc::channel();
    for _ in 0..3 {
        gate2_tx.send(()).expect("send");
    }
    let srv2_fs = Arc::new(LocalDirFs::new(srv2_root.path().to_path_buf()).with_gate(gate2_rx));
    let srv2_endpoint = Endpoint {
        scheme: Scheme::Sftp,
        host: "srv2".to_string(),
        port: 22,
    };
    rig.connector.add_server(
        srv2_endpoint.clone(),
        srv2_fs,
        RemotePath::root().child("home").child("alice"),
    );
    rig.connector
        .set_host_key(&srv2_endpoint, Some(host_key("SHA256:CCCC3333")));
    rig.connector.require_credentials(
        &srv2_endpoint,
        Credentials {
            user: "alice".to_string(),
            password: "pw2".to_string(),
        },
    );
    rig.state
        .known_hosts
        .trust("srv2", 22, &host_key("SHA256:CCCC3333"))
        .expect("trust srv2");

    rig.state
        .open_typed_path(Side::Right, "sftp://alice:pw2@srv2")
        .expect("ok");
    await_result(&mut rig, 2); // exactly the 3 up-front tokens: home+stat+list.
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://alice@srv2/home/alice")
    );

    // Right navigates further - gated on its first call (stat), the gate's
    // token supply already spent - genuinely pending when left's own
    // failure below happens.
    rig.state.open_typed_path(Side::Right, "docs").expect("ok");
    assert_eq!(
        rig.state.pending_status(Side::Right),
        Some("Reading sftp://alice@srv2/home/alice/docs...")
    );

    // Left loses its connection and shows (then dismisses) an Error dialog -
    // none of this must touch the right panel's own still-pending request.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig, 3);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    assert_eq!(
        rig.state.pending_status(Side::Right),
        Some("Reading sftp://alice@srv2/home/alice/docs..."),
        "the right panel's own pending request is untouched by the left panel's dialog"
    );
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "left's failed navigation never applied"
    );

    // Releasing the gate lets the right panel's navigation finish normally,
    // unaffected by anything that happened on the left.
    drop(gate2_tx);
    await_result(&mut rig, 4);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://alice@srv2/home/alice/docs")
    );
    assert_eq!(names_of(&rig.state, Side::Right), vec!["..", "c.txt"]);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "left is still exactly where it was"
    );
    assert_eq!(
        rig.connector.connects().len(),
        2,
        "one connect per server - no cross-server contamination"
    );
    rig._dirs.push(srv2_root);
}

/// Point 3 of the independent acceptance pass: F41.24's own worked example
/// (host-key dialog -> trust -> credentials dialog -> enter user+pass ->
/// success -> listing), but driven through the *command line* (`cd` text +
/// `run_command_line`) rather than calling `open_typed_path` directly -
/// still real dispatch, exercising `cmdline::parse`'s `Cd` detection and the
/// F12.7 field-clearing on top of what the other F41.24 tests already cover.
#[test]
fn f41_24_worked_example_end_to_end_via_the_command_line() {
    let mut rig = rig();
    rig.state.command_line = "cd sftp://srv".to_string();
    rig.state.run_command_line(Side::Left);
    assert_eq!(
        rig.state.command_line, "",
        "F12.7: the field clears as soon as the request starts"
    );
    await_result(&mut rig, 1);
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::New(_),
            ..
        })
    ));

    rig.state.confirm_dialog(); // Trust and connect.
    await_result(&mut rig, 2);
    match &mut rig.state.dialog {
        Some(Dialog::RemoteCredentials { user, password, .. }) => {
            *user = "bob".to_string();
            *password = "pw".to_string();
        }
        other => panic!("expected Dialog::RemoteCredentials, got {other:?}"),
    }
    rig.state.confirm_dialog();
    await_result(&mut rig, 3);

    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        names_of(&rig.state, Side::Left),
        vec!["..", "docs", "notes.txt", "photo.jpg"]
    );
}

// ---- T200's own fix for the two T197/T199 caveats -------------------------

/// T200 fix: unlike the old shared-slot behaviour
/// (`AppState::start_remote_check`'s doc comment), starting a `RemoteCheck`
/// no longer touches `net_pending` at all - a navigation genuinely pending
/// on the very same side is left completely alone, and lands normally once
/// the gate is released.
#[test]
fn remote_check_no_longer_cancels_a_pending_navigation_on_the_same_side() {
    let (mut rig, gate_tx) = rig_with_gate();
    let loc = rig.state.left.remote.clone().expect("left panel is remote");

    // A `List` of `/home`, gated on its own first call (`stat`) - genuinely
    // pending.
    rig.state.dispatch(Command::GoUp);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Reading sftp://bob@srv/home...")
    );

    // Starting a `RemoteCheck` on the same side no longer disturbs it at
    // all - the pending `List`'s own status is still shown, unchanged.
    rig.state.start_remote_check(Side::Left, loc);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Reading sftp://bob@srv/home..."),
        "RemoteCheck lives in its own dedicated slot now (T200), so the \
         navigation already pending on this side is untouched"
    );

    // Releasing the gate lets both finish - the `List` applies normally
    // (it was never superseded), and the `Checked` result (silently
    // dropped: there is no `Dialog::Transfer` open to finish) changes
    // nothing else.
    drop(gate_tx);
    await_result(&mut rig, 3);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home"),
        "the List was never superseded, so it applied normally"
    );
    assert_eq!(rig.state.pending_status(Side::Left), None);
}

/// T200 fix: `poll_net` now drains (and can time out) the Transfer dialog's
/// own background check even while that very dialog is still open - the
/// check lives on its own dedicated `remote_check_tx`/`transfer_check`
/// channel/slot, so this no longer has to wait for "no dialog open" the way
/// every other kind of background read still does (F23.9). Uses the real
/// `Dialog::Transfer`/`confirm_dialog` path (not the lower-level
/// `start_remote_check`), so this is also the real in-dialog scenario the
/// fix is for, not just the primitive underneath it.
#[test]
fn poll_net_drains_and_times_out_the_transfer_check_even_while_its_own_dialog_is_open() {
    let (mut rig, gate_tx) = rig_with_gate();
    // The gate's 3 starting tokens are already spent on the initial `Open`,
    // so the check's own `stat` call blocks until `gate_tx` is dropped below
    // - the same "gated, genuinely pending" seam
    // `a_timeout_shows_the_timeout_error_and_a_later_result_is_ignored` uses
    // for a `List`.

    let idx = rig
        .state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("a.txt listed");
    rig.state.left.cursor = idx;
    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        // F41.7: relative text in a remote active panel resolves against
        // it - no URL needed to reach the gated `stat` call.
        *text = "b.txt".to_string();
    }
    rig.state.confirm_dialog();
    assert!(
        matches!(
            rig.state.dialog,
            Some(Dialog::Transfer {
                checking: Some(_),
                ..
            })
        ),
        "confirm_dialog starts the background check and sets checking"
    );

    rig.state.net_timeout = Duration::from_millis(1);
    std::thread::sleep(Duration::from_millis(20));
    rig.state.poll_net(Instant::now());

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            checking, error, ..
        }) => {
            assert_eq!(*checking, None, "the timeout clears checking");
            assert_eq!(error.as_deref(), Some(timeout_message("srv").as_str()));
        }
        other => panic!("expected Dialog::Transfer with a timeout error, got {other:?}"),
    }

    // The late `Checked` result, once it does arrive, changes nothing: it
    // is for a check that no longer matches `transfer_check`'s current one
    // (there isn't one at all anymore).
    drop(gate_tx);
    await_result(&mut rig, 2);
    assert!(
        matches!(
            rig.state.dialog,
            Some(Dialog::Transfer { checking: None, .. })
        ),
        "the late Checked result is silently dropped, not reapplied"
    );
}

/// Review BLOCKER B3: a check started from a `Dialog::Transfer` that is
/// then cancelled (Esc) must never land on some *different* `Dialog::
/// Transfer` opened afterwards, even though both are the same variant -
/// `cancel_dialog` clears `transfer_check` outright, and
/// `apply_transfer_check`/the timeout branch both also check the dialog's
/// own `checking` still names this exact check's id, as a second,
/// independent guard against the same class of bug.
#[test]
fn cancelling_during_a_check_then_reopening_a_different_dialog_ignores_the_late_result() {
    let (mut rig, gate_tx) = rig_with_gate();

    focus_row(&mut rig.state.left, "a.txt");
    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        // F41.7: relative text in a remote active panel - no URL needed to
        // reach the gated `stat` call (the gate's 3 starting tokens are
        // already spent on `rig_with_gate`'s own initial `Open`).
        *text = "b.txt".to_string();
    }
    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));

    // Esc: the dialog, and its still-in-flight (gated, genuinely blocked)
    // check, are both abandoned.
    rig.state.cancel_dialog();
    assert_eq!(rig.state.dialog, None);

    // F5 again, on a different source, with a target that resolves
    // synchronously (a local path - no background check of its own) -
    // this is the dialog the stale check from above must never reach.
    focus_row(&mut rig.state.left, "b.txt");
    rig.state.dispatch(Command::Copy);
    let other_local = tempfile::tempdir().expect("tempdir");
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = other_local.path().display().to_string();
    }
    let dialog_before = rig.state.dialog.clone();
    assert!(matches!(
        dialog_before,
        Some(Dialog::Transfer { checking: None, .. })
    ));

    // Release the gate: the abandoned check's own blocked `stat` call
    // finally returns, and its result lands.
    drop(gate_tx);
    await_next(&mut rig);

    assert_eq!(
        rig.state.dialog, dialog_before,
        "the stale check must never touch the new, unrelated dialog"
    );
    assert!(
        rig.state.jobs.poll().is_empty() && rig.state.ops.queued.is_empty(),
        "no job was ever submitted for the abandoned check"
    );
    drop(other_local);
}

/// Review BLOCKER B2, end to end: a drop onto a remote panel copies the
/// dropped *local* file's real bytes - not some same-named file already on
/// the server (there is none here) and not a wrong "Cannot copy a file
/// onto itself" refusal, which is exactly what the bug gave before the
/// fix, since the prefilled target (the same remote folder) and the
/// dropped file's name together looked identical to the active (remote)
/// panel's own `loc.path.child(name)`.
#[test]
fn a_dropped_local_file_is_actually_copied_to_the_server_not_treated_as_already_remote() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    let drop_dir = tempfile::tempdir().expect("tempdir");
    let dropped_path = drop_dir.path().join("dropped.txt");
    std::fs::write(&dropped_path, b"dropped-bytes").expect("write dropped file");
    rig._dirs.push(drop_dir);

    rig.state.drop_files(Side::Left, vec![dropped_path.clone()]);
    match &rig.state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            assert_eq!(text, "sftp://bob@srv/home/bob/")
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);
    assert_eq!(
        rig.state.dialog, None,
        "an existing-folder target with one source resolves to IntoDir - no refusal"
    );

    wait_for_job(&mut rig.state, Duration::from_secs(10));
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    let dest = rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("dropped.txt");
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        b"dropped-bytes",
        "the dropped local file's own bytes arrived on the server"
    );
}

#[test]
fn remote_credentials_dialog_debug_never_shows_the_password() {
    let dialog = Dialog::RemoteCredentials {
        side: Side::Left,
        url: parse_url("sftp://bob:verysecret@srv").expect("parses"),
        server_addr: "sftp://srv".to_string(),
        user: "bob".to_string(),
        password: "verysecret".to_string(),
        error: None,
    };
    let text = format!("{dialog:?}");
    assert!(!text.contains("verysecret"));
}

// ---- F41.9-F41.12: F5/F6/F7/F8 in a remote panel (task T200) --------------

/// Opens `side` straight to `srv`'s home folder (`sftp://bob@srv/home/bob`),
/// trusting the host key first - the shorter path other tests already use
/// (`trusting_an_unknown_key_reconnects_with_the_same_typed_credentials`),
/// skipping the host-key/credentials dialogs entirely since this section's
/// own tests are about F5-F8's wiring, not F41.2-F41.5's own connect flow
/// (T197's).
fn connected(rig: &mut Rig, side: Side) {
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");
    rig.state
        .open_typed_path(side, "sftp://bob:pw@srv")
        .expect("ok");
    await_next(rig);
}

/// Waits for the *next* applied background result, whatever `rig.state.
/// results_applied()` already is, then applies it (via `await_result`) -
/// the same wait, made relative so a test doesn't have to track an
/// absolute result count across `connected`/several background steps of
/// its own.
fn await_next(rig: &mut Rig) {
    let target = rig.state.results_applied() + 1;
    await_result(rig, target as usize);
}

/// Waits (10s deadline, default by the caller) until `rig.state.dialog` is
/// `Some(Dialog::Error { .. })`, draining `poll_net` along the way - the
/// condition-based alternative to `await_next` a dispatched navigation that
/// is expected to fail (e.g. a scripted `ConnectionLost` on `Command::GoUp`)
/// needs once *another* background repaint can land in the same window.
///
/// Found by chasing down an intermittent failure: `await_next`'s own "wait
/// for exactly one more repaint" only works while the repaint it is told to
/// wait for is the only one in flight - but `AppState::on_job_event`'s
/// `Finished` arm (F3.11) unconditionally kicks off a *silent* background
/// refresh of both panels the moment an earlier job (e.g. a previous
/// settled-save upload, right here in
/// `two_sequential_saves_while_the_session_stays_dropped_each_reconnect_and_upload_in_order`)
/// finishes - and that refresh's own worker thread calls the exact same
/// shared `repaint` callback `await_next`'s counter watches once ITS result
/// lands, whenever that happens to be. If it lands in the same window as a
/// `GoUp` this test dispatches right after, `await_next` can advance past
/// that unrelated repaint instead of the real one, leaving `cancel_dialog`
/// cancel nothing and the real (non-silent) `Failed` result - and the Error
/// dialog it opens - to surface later still, inside a subsequent
/// `wait_for_create_count`'s own `poll_net` drain, where nothing expects it.
/// Waiting on the dialog itself, rather than counting repaints, survives any
/// number of unrelated ones landing first.
fn wait_for_error_dialog(rig: &mut Rig, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        rig.state.poll_net(Instant::now());
        if matches!(rig.state.dialog, Some(Dialog::Error { .. })) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for an Error dialog, got {:?}",
            rig.state.dialog
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits (10s deadline) for `state.jobs`'s current job to report
/// `JobEvent::Finished`, applying every event via `state.on_job_events`
/// along the way - `tests/app.rs`'s own `wait_for_job_to_finish`, reused
/// here since `remote::transfer`'s jobs go through the exact same
/// `JobQueue::submit`/`poll` this task's `AppState::submit_job` already
/// uses for a local transfer.
fn wait_for_job(state: &mut AppState, timeout: Duration) {
    let start = Instant::now();
    loop {
        let events = state.jobs.poll();
        let had_events = !events.is_empty();
        state.on_job_events(events);
        if state.ops.finished.is_some() {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for the job to finish"
        );
        if !had_events {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Sets `name`'s row as `panel`'s cursor. Panics if `name` isn't listed.
fn focus_row(panel: &mut PanelState, name: &str) {
    let idx = panel
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} not listed"));
    panel.cursor = idx;
}

/// Toggles the mark on `name`'s row. Panics if `name` isn't listed.
fn mark_row(panel: &mut PanelState, name: &str) {
    let idx = panel
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} not listed"));
    panel.toggle_mark_at(idx);
}

/// F41.24: "F5 on `b.txt` (local, active) with the right panel at
/// `sftp://bob@srv/home/bob/docs`: the prefill is
/// `sftp://bob@srv/home/bob/docs/b.txt`. After the job, the fake's tempdir
/// holds `home/bob/docs/b.txt` with the same bytes."
#[test]
fn f41_24_f5_copies_a_local_file_to_a_remote_folder_with_the_url_prefill() {
    let mut rig = rig();
    connected(&mut rig, Side::Right);
    rig.state.open_typed_path(Side::Right, "docs").expect("ok");
    await_next(&mut rig);
    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob/docs")
    );

    let left_path = rig.state.left.path.clone();
    std::fs::write(left_path.join("b.txt"), b"hello-b").expect("write b.txt");
    rig.state.left = PanelState::open(left_path).expect("reopen left");
    focus_row(&mut rig.state.left, "b.txt");

    rig.state.dispatch(Command::Copy);
    match &rig.state.dialog {
        Some(Dialog::Transfer { kind, text, .. }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(text, "sftp://bob@srv/home/bob/docs/b.txt");
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    rig.state.confirm_dialog();
    assert!(
        matches!(
            rig.state.dialog,
            Some(Dialog::Transfer {
                checking: Some(_),
                ..
            })
        ),
        "a remote target starts the F41.9 background check"
    );
    await_next(&mut rig);
    assert_eq!(
        rig.state.dialog, None,
        "the target was missing, so this resolved to copy-as and the job was submitted"
    );

    wait_for_job(&mut rig.state, Duration::from_secs(10));
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    let dest = rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("docs")
        .join("b.txt");
    assert_eq!(std::fs::read(&dest).expect("read dest"), b"hello-b");
}

/// F41.24: "In the remote panel, F5 on `[docs]` to `L`: `L\docs\a.txt`
/// exists with the same bytes." (`L` is this test's own local tempdir, the
/// right panel's folder.)
#[test]
fn f41_24_f5_in_a_remote_panel_copies_a_folder_recursively_to_a_local_target() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::Copy);
    let local_target = rig.state.right.path.clone();
    match &rig.state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            assert_eq!(*text, format!("{}\\", local_target.display()));
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    rig.state.confirm_dialog();
    assert_eq!(
        rig.state.dialog, None,
        "a local target resolves synchronously - no background check"
    );

    wait_for_job(&mut rig.state, Duration::from_secs(10));
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    assert_eq!(
        std::fs::read(local_target.join("docs").join("a.txt")).expect("read copied a.txt"),
        b"hello"
    );
}

/// F41.24: "F6 on `notes.txt` with the target
/// `sftp://bob@srv/home/bob/docs/`: the fake records a `rename` and no read
/// or write."
#[test]
fn f41_24_f6_same_server_move_records_only_a_rename() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::Move);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "sftp://bob@srv/home/bob/docs/".to_string();
    }
    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);
    assert_eq!(rig.state.dialog, None);

    wait_for_job(&mut rig.state, Duration::from_secs(10));
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    let from = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");
    let to = RemotePath::root()
        .child("home")
        .child("bob")
        .child("docs")
        .child("notes.txt");
    let calls = rig.srv_fs.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Rename(f, t) if *f == from && *t == to)),
        "{calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::OpenRead(_) | Call::Create(_))),
        "a same-server move must never read or write the file's bytes: {calls:?}"
    );
}

/// F41.24: "F8 on `[docs]`: the permanent-delete text. Yes: the folder is
/// gone, and no trasher was called."
#[test]
fn f41_24_f8_permanently_deletes_a_remote_folder() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::Delete);
    match &rig.state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(
                permanent,
                "a remote panel has no Recycle Bin either (F23.7)"
            );
            assert_eq!(
                message,
                &confirm_permanent_delete_message(&[rig.state.left.child_path("docs")], true)
            );
            assert!(
                message.contains("Files in a network folder cannot be moved to the recycle bin.")
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }

    // Yes: no job-engine `Trasher` is even reachable from `remote_delete_job`
    // (`AppState::confirm_dialog`'s `Dialog::ConfirmDelete` arm never builds
    // one for a remote panel) - the folder is simply gone, permanently.
    rig.state.confirm_dialog();
    wait_for_job(&mut rig.state, Duration::from_secs(10));
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    assert!(!rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("docs")
        .exists());
}

/// Review MAJOR (round 3 regression, and its own fix): the permanent-delete
/// confirmation must name the remote *file* correctly - asserted against
/// the literal expected text, not by comparing against
/// `confirm_permanent_delete_message` under test (which the bug this
/// guards against would have made agree with itself: `PanelState::
/// child_path` building a remote child with `Path::join` instead of `/`
/// turned `notes.txt` into `bob\notes.txt` in both places at once).
#[test]
fn f8_permanent_delete_confirmation_names_the_remote_file_correctly() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::Delete);
    match &rig.state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(*permanent);
            assert_eq!(
                message,
                "Do you really want to permanently delete the selected file notes.txt? \
Files in a network folder cannot be moved to the recycle bin."
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
}

/// Review MAJOR (round 3 regression, and its own fix): F5's prefill for a
/// single remote *file* source must use its correct basename, not a
/// `Path::join`-mangled one (`bob\notes.txt` instead of `notes.txt`) -
/// asserted against the literal expected text.
#[test]
fn f5_prefill_from_a_remote_file_to_a_local_panel_uses_the_correct_basename() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::Copy);
    match &rig.state.dialog {
        Some(Dialog::Transfer { text, .. }) => {
            let expected = format!("{}\\notes.txt", rig.state.right.path.display());
            assert_eq!(text, &expected);
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

/// F41.24: "F7 `x/y`: the status shows `Creating ...`. Then the panel shows
/// `[x]` with the cursor on it, and `x/y` exists."
#[test]
fn f41_24_f7_creates_intermediate_folders_and_lands_on_the_first_level() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    rig.state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut rig.state.dialog {
        *text = "x/y".to_string();
    }
    rig.state.confirm_dialog();
    assert_eq!(
        rig.state.dialog, None,
        "a remote F7 closes the dialog at once"
    );
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Creating sftp://bob@srv/home/bob/x/y...")
    );

    await_next(&mut rig);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "F2.7: the same folder is read again"
    );
    let cursor_name = rig.state.left.entries[rig.state.left.cursor].name.clone();
    assert_eq!(cursor_name, "x");

    assert!(rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("x")
        .join("y")
        .is_dir());
}

/// Review BLOCKER B1: `RemoteJob::Mkdir`'s own connect/reconnect attempt
/// can fail just like any other - and must not panic. Before the fix,
/// `apply_remote_result`'s `OpenFailed` arm called `pending_remote_
/// identity`, which had no `RemoteMkdir` arm and hit `unreachable!()`,
/// crashing the whole (UI) thread. This drops the session first (F41.16,
/// the same `ConnectionLost` seam `connection_lost_drops_the_session_...`
/// above uses), then scripts the *next* connect attempt - the one F7's own
/// `RemoteJob::Mkdir` makes, since no session remains - to fail outright.
#[test]
fn f7_mkdir_after_a_connection_lost_reopens_a_dialog_instead_of_panicking() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed GoUp never applied"
    );

    // No session remains - the next connect attempt (F7's own) is scripted
    // to refuse outright.
    rig.connector
        .script_error(&srv(), Some(ConnectError::Other("refused".to_string())));
    rig.state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut rig.state.dialog {
        *text = "newdir".to_string();
    }
    rig.state.confirm_dialog();
    await_next(&mut rig);

    // The panicking path (review BLOCKER B1) would never even reach this
    // assertion - the thread would already be down.
    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: connect_error_message(
                &ConnectError::Other("refused".to_string()),
                &server_key("bob")
            ),
        })
    );
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the abandoned mkdir attempt leaves the panel exactly where it was"
    );
}

/// Review MAJOR M2: a successful `RemoteMkdir` also refreshes the *other*
/// panel when it shows the exact same remote folder (F2.7's own rule,
/// already followed by the local `Dialog::MkDir` arm).
#[test]
fn f7_mkdir_also_refreshes_the_other_panel_showing_the_same_folder() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state
        .open_typed_path(Side::Right, "sftp://bob:pw@srv")
        .expect("ok");
    await_next(&mut rig);
    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "both panels now show the same remote folder"
    );

    rig.state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut rig.state.dialog {
        *text = "x".to_string();
    }
    rig.state.confirm_dialog();
    await_next(&mut rig); // the issuing (left) side's own Listed result.
    assert!(
        names_of(&rig.state, Side::Left).contains(&"x".to_string()),
        "the issuing panel sees the new folder"
    );
    assert!(
        !names_of(&rig.state, Side::Right).contains(&"x".to_string()),
        "the other panel's own refresh is still pending"
    );

    await_next(&mut rig); // the other (right) side's own silent refresh.
    assert!(
        names_of(&rig.state, Side::Right).contains(&"x".to_string()),
        "the other panel is refreshed too, since it shows the same folder"
    );
}

/// F41.9's "the same server, same path" refusal (F3.4's parallel): the exact
/// same remote file as both source and target always gets the file wording,
/// even though the test could instead have asked for "into itself".
#[test]
fn f41_9_same_path_refusal_cannot_move_a_file_onto_itself() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::Move);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "sftp://bob@srv/home/bob/notes.txt".to_string();
    }
    rig.state.confirm_dialog();
    await_next(&mut rig);

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(*checking, None);
            assert_eq!(error.as_deref(), Some("Cannot move a file onto itself"));
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// F41.9's "same server" into-itself refusal: copying `docs` into its own
/// folder.
#[test]
fn f41_9_into_itself_refusal_cannot_copy_a_directory_into_itself() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "sftp://bob@srv/home/bob/docs".to_string();
    }
    rig.state.confirm_dialog();
    await_next(&mut rig);

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(*checking, None);
            assert_eq!(
                error.as_deref(),
                Some("Cannot copy a directory into itself")
            );
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// Review MAJOR (round 2 regression): F5 on a *local* folder with an
/// existing *remote file* as the target must still be refused (F3.3's
/// "a directory source against an existing-file target" rule, which F41.9
/// says applies here too) - not silently resolved to `RemoteDestKind::As`,
/// which would try to copy a folder onto a file.
#[test]
fn f41_9_a_local_folder_onto_an_existing_remote_file_still_gives_target_dir_missing() {
    let mut rig = rig();
    // Open the session via the *right* panel, so the left one (this
    // test's own source) stays a real local folder.
    connected(&mut rig, Side::Right);

    let left_path = rig.state.left.path.clone();
    std::fs::create_dir(left_path.join("localdir")).expect("mkdir localdir");
    rig.state.left = PanelState::open(left_path).expect("reopen left");
    focus_row(&mut rig.state.left, "localdir");

    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "sftp://bob@srv/home/bob/notes.txt".to_string();
    }
    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(*checking, None);
            assert_eq!(error.as_deref(), Some("Target directory does not exist"));
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// F41.9's "Target text resolution" step 1: URL text whose server has no
/// open session keeps the dialog open with the F23.6-style "is not open"
/// message, resolved synchronously (no background check, no network call
/// at all - there's no session to ask).
#[test]
fn f41_9_a_url_target_for_a_server_with_no_open_session_gives_the_not_open_message() {
    let mut rig = rig();
    let left_path = rig.state.left.path.clone();
    std::fs::write(left_path.join("x.txt"), b"x").expect("write x.txt");
    rig.state.left = PanelState::open(left_path).expect("reopen left");
    focus_row(&mut rig.state.left, "x.txt");

    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "sftp://bob@srv/home/bob".to_string();
    }
    rig.state.confirm_dialog();

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(
                *checking, None,
                "no session is open, so there is nothing to check in the background"
            );
            assert_eq!(
                error.as_deref(),
                Some(not_open_message(&server_key("bob")).as_str())
            );
        }
        other => panic!("expected Dialog::Transfer with the not-open message, got {other:?}"),
    }
}

/// F41.9's "Target text resolution" step 2 (F41.7): plain relative text
/// typed into the target field, with the active panel remote, resolves
/// against that panel's own remote folder - a same-server copy, here.
#[test]
fn f41_7_a_relative_target_typed_in_a_remote_panel_resolves_against_its_own_folder() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "docs".to_string();
    }
    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);
    assert_eq!(rig.state.dialog, None);

    wait_for_job(&mut rig.state, Duration::from_secs(10));
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    assert_eq!(
        std::fs::read(
            rig._dirs[0]
                .path()
                .join("home")
                .join("bob")
                .join("docs")
                .join("notes.txt")
        )
        .expect("read copied notes.txt"),
        vec![0u8; 100]
    );
}

/// F41.15: "a drop on a remote panel opens F41.9's Copy dialog, with the
/// drop's files as sources."
#[test]
fn a_drop_on_a_remote_panel_opens_the_copy_dialog_with_the_dropped_files_as_sources() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    let dropped = vec![PathBuf::from(r"C:\tmp\dropped.txt")];
    rig.state.drop_files(Side::Left, dropped.clone());

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            kind,
            sources,
            source_remote,
            text,
            error,
            checking,
        }) => {
            assert_eq!(*kind, OpKind::Copy);
            assert_eq!(sources, &dropped);
            // Review BLOCKER B2: the dropped files are real local paths,
            // never mistaken for already being on the server the drop
            // landed on, even though that server is exactly what `text`
            // (the target) resolves to below.
            assert_eq!(*source_remote, None);
            assert_eq!(text, "sftp://bob@srv/home/bob/");
            assert_eq!(*error, None);
            assert_eq!(*checking, None);
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
}

// ---- Independent tester pass (T200): probing the exact bug patterns ------
// ---- this task's own review cycle already found, harder and from a ------
// ---- different angle than the programmer's own tests above ---------------

fn file_entry(name: &str) -> Entry {
    Entry {
        name: name.to_string(),
        kind: EntryKind::File,
        size: 0,
        modified: None,
        hidden: false,
    }
}

fn parent_entry() -> Entry {
    Entry {
        name: "..".to_string(),
        kind: EntryKind::Parent,
        size: 0,
        modified: None,
        hidden: false,
    }
}

/// Like [`wait_for_job`], but auto-answers every F3.8 conflict prompt with
/// `choice` along the way, so a job that legitimately needs one (unlike
/// every other test in this file, which only ever hits an empty target
/// folder) can still run to completion instead of hanging forever waiting
/// for a prompt nothing ever answers.
fn wait_for_job_answering_conflicts(
    state: &mut AppState,
    choice: ConflictChoice,
    timeout: Duration,
) {
    let start = Instant::now();
    loop {
        let events = state.jobs.poll();
        let had_events = !events.is_empty();
        state.on_job_events(events);
        if let Some(conflict) = state.ops.conflict.clone() {
            state.answer_conflict(conflict.id, choice);
        }
        if state.ops.finished.is_some() {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for the job to finish"
        );
        if !had_events {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Review BLOCKER B4, probed independently and harder than this task's own
/// unit tests for `PanelState::target_names`/`app.rs::display_file_name`: a
/// remote item whose own name contains a literal backslash (legal on a
/// POSIX server, never a real separator there) must never be confused, end
/// to end through the real `dispatch`/`confirm_dialog` path, with a
/// *different*, unrelated entry that happens to share whatever a naive
/// `Path::file_name()`-based split of the tricky name would produce. If the
/// app ever fell back to that (the exact regression class this task's own
/// review found and fixed twice, for a different pair of call sites each
/// time), deleting/copying the cursor item here would silently act on the
/// wrong file.
#[test]
fn a_remote_name_with_a_literal_backslash_is_never_confused_with_a_different_entry() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    rig.state.left.entries = vec![parent_entry(), file_entry(r"x\y"), file_entry("y")];
    focus_row(&mut rig.state.left, r"x\y");

    // The permanent-delete confirmation names the exact tricky item.
    rig.state.dispatch(Command::Delete);
    match &rig.state.dialog {
        Some(Dialog::ConfirmDelete {
            message, permanent, ..
        }) => {
            assert!(*permanent);
            assert!(
                message.contains(r"x\y"),
                "expected the exact tricky name in {message:?}"
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
    rig.state.cancel_dialog();

    // F5's prefill - and so `Dialog::Transfer::sources`, what the job is
    // ultimately built from - also names the exact tricky item, never the
    // unrelated "y".
    rig.state.dispatch(Command::Copy);
    match &rig.state.dialog {
        Some(Dialog::Transfer { sources, .. }) => {
            assert_eq!(
                sources,
                &vec![PathBuf::from("sftp://bob@srv/home/bob/x\\y")],
                "F5's source must be the exact tricky item, not the \
                 unrelated entry literally named \"y\""
            );
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
    rig.state.cancel_dialog();

    // Marking *both* together and deleting must still look each one up by
    // its own exact path - never collapse them, never swap one for the
    // other.
    rig.state.left.toggle_mark_at(1); // "x\y"
    rig.state.left.toggle_mark_at(2); // "y"
    rig.state.dispatch(Command::Delete);
    rig.state.confirm_dialog();
    wait_for_job(&mut rig.state, Duration::from_secs(10));

    let calls = rig.srv_fs.calls();
    let expected_tricky = RemotePath::root().child("home").child("bob").child(r"x\y");
    let expected_plain = RemotePath::root().child("home").child("bob").child("y");
    assert!(
        calls.contains(&Call::Lstat(expected_tricky)),
        "the tricky item's own exact path must have been looked up, calls: {calls:?}"
    );
    assert!(
        calls.contains(&Call::Lstat(expected_plain)),
        "the plain \"y\" item must also have been looked up on its own \
         exact path, calls: {calls:?}"
    );
}

/// Review BLOCKER B4's other half: a name ending in `..` must come back
/// whole (`Path::file_name()` gives `None` for one), and in particular must
/// never silently fall back to an empty name - `RemotePath::child("")` on a
/// non-root parent resolves to the parent folder *itself*, which would make
/// a delete on this row silently target the whole containing folder.
#[test]
fn a_remote_name_ending_in_dotdot_is_shown_whole_and_never_collapses_to_the_parent_folder() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    rig.state.left.entries = vec![parent_entry(), file_entry(r"a\..")];
    focus_row(&mut rig.state.left, r"a\..");

    rig.state.dispatch(Command::Delete);
    match &rig.state.dialog {
        Some(Dialog::ConfirmDelete { message, .. }) => {
            assert!(
                message.contains(r"a\.."),
                "a name ending in `..` must still be shown whole, not \
                 dropped to an empty name the way Path::file_name() would \
                 give: {message:?}"
            );
        }
        other => panic!("expected Dialog::ConfirmDelete, got {other:?}"),
    }
    rig.state.confirm_dialog();
    wait_for_job(&mut rig.state, Duration::from_secs(10));

    let calls = rig.srv_fs.calls();
    let expected = RemotePath::root().child("home").child("bob").child(r"a\..");
    let parent_folder = RemotePath::root().child("home").child("bob");
    assert!(
        calls.contains(&Call::Lstat(expected)),
        "the delete must target the item's own real path, calls: {calls:?}"
    );
    assert!(
        !calls.contains(&Call::Lstat(parent_folder)),
        "the panel's own containing folder must never become an implicit \
         delete target, calls: {calls:?}"
    );
}

/// Review BLOCKER B2, pushed harder than
/// `a_dropped_local_file_is_actually_copied_to_the_server_not_treated_as_
/// already_remote` above: this time the server *already* has a same-named
/// file, so a wrong "onto itself" refusal (mistaking the drop's own local
/// source for an item already on the server it landed on) and a silent,
/// unprompted overwrite are both live risks, not just a thought experiment.
/// The genuine F3.8 conflict prompt is the only correct outcome, and only
/// the dropped file's own bytes may end up on the server afterwards.
#[test]
fn dropping_a_file_with_the_same_name_as_an_existing_remote_file_prompts_and_uploads_the_right_bytes(
) {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    let drop_dir = tempfile::tempdir().expect("tempdir");
    let dropped_path = drop_dir.path().join("notes.txt");
    std::fs::write(&dropped_path, b"DROPPED-NOT-THE-OLD-BYTES").expect("write dropped file");
    rig._dirs.push(drop_dir);

    rig.state.drop_files(Side::Left, vec![dropped_path.clone()]);
    match &rig.state.dialog {
        Some(Dialog::Transfer {
            source_remote,
            text,
            error,
            ..
        }) => {
            assert_eq!(
                *source_remote, None,
                "the dropped file is a real local path"
            );
            assert_eq!(text, "sftp://bob@srv/home/bob/");
            assert_eq!(*error, None, "not refused up front");
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }

    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);
    assert_eq!(
        rig.state.dialog, None,
        "an existing-folder target with one source resolves to IntoDir - no refusal"
    );

    wait_for_job_answering_conflicts(
        &mut rig.state,
        ConflictChoice::Overwrite,
        Duration::from_secs(10),
    );
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);

    let dest = rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("notes.txt");
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        b"DROPPED-NOT-THE-OLD-BYTES",
        "the dropped file's own bytes must win - not the original remote \
         notes.txt left untouched, and not some other file"
    );
}

/// F3.3's rule (F41.9's own cross-reference to it), for the "remote
/// source, local target" direction specifically -
/// `f41_9_a_local_folder_onto_an_existing_remote_file_still_gives_target_
/// dir_missing` above only covers the opposite direction.
#[test]
fn f41_9_a_remote_folder_onto_an_existing_local_file_still_gives_target_dir_missing() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    let right_path = rig.state.right.path.clone();
    std::fs::write(right_path.join("existing.txt"), b"x").expect("write existing.txt");

    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = right_path.join("existing.txt").display().to_string();
    }
    rig.state.confirm_dialog();

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(*checking, None, "a local target resolves synchronously");
            assert_eq!(error.as_deref(), Some("Target directory does not exist"));
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// The remote-to-remote direction: a folder source and an existing *file*
/// target, both on the same already-open server - exercises `apply_
/// transfer_check`/`resolve_remote_destination` rather than `confirm_
/// remote_source_local_target` (the previous test) or the plain local
/// `resolve_destination_with` (the existing suite's local-to-remote test).
#[test]
fn f41_9_a_remote_folder_onto_an_existing_remote_file_on_the_same_server_still_gives_target_dir_missing(
) {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "sftp://bob@srv/home/bob/notes.txt".to_string();
    }
    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(*checking, None);
            assert_eq!(
                error.as_deref(),
                Some("Target directory does not exist"),
                "a single *directory* source against an existing remote \
                 file must be refused, not silently resolved to overwrite it"
            );
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// The drop direction: a dropped *folder* (recognised only via a direct
/// `Path::is_dir()` call, review MAJOR round 2's own fallback - a drop's
/// source can never be found by a panel-listing lookup) against an
/// existing remote file must still be refused, exercising the one branch
/// of `apply_transfer_check`'s "is the single source a directory" logic
/// the panel-listing-based tests above never reach.
#[test]
fn f41_9_dropping_a_folder_onto_an_existing_remote_file_still_gives_target_dir_missing() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);

    let drop_dir = tempfile::tempdir().expect("tempdir");
    let dropped_folder = drop_dir.path().to_path_buf();
    rig._dirs.push(drop_dir);

    rig.state.drop_files(Side::Left, vec![dropped_folder]);
    match &mut rig.state.dialog {
        Some(Dialog::Transfer {
            text,
            source_remote,
            ..
        }) => {
            assert_eq!(
                *source_remote, None,
                "a drop's own sources are always real local paths"
            );
            *text = "sftp://bob@srv/home/bob/notes.txt".to_string();
        }
        other => panic!("expected Dialog::Transfer, got {other:?}"),
    }
    rig.state.confirm_dialog();
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::Transfer {
            checking: Some(_),
            ..
        })
    ));
    await_next(&mut rig);

    match &rig.state.dialog {
        Some(Dialog::Transfer {
            error, checking, ..
        }) => {
            assert_eq!(*checking, None);
            assert_eq!(
                error.as_deref(),
                Some("Target directory does not exist"),
                "a dropped folder against an existing remote file must \
                 still be refused"
            );
        }
        other => panic!("expected Dialog::Transfer with an error, got {other:?}"),
    }
}

/// F41.12/F41.16 end to end, combining two of this task's own review fixes
/// (B1 and M2) into the one flow a real user retrying after a connection
/// hiccup would actually hit, rather than only ever separately: a dropped
/// session right before F7 reaches the server must not panic and must show
/// a sensible dialog instead (B1) - *and*, once the user retries and the
/// server is reachable again, that retry must still succeed and refresh
/// BOTH panels, since they show the same folder (M2).
#[test]
fn f7_mkdir_recovers_after_a_reconnect_failure_and_still_refreshes_both_panels() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state
        .open_typed_path(Side::Right, "sftp://bob:pw@srv")
        .expect("ok");
    await_next(&mut rig);
    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "both panels now show the same remote folder"
    );

    // Drop the session right before F7 reaches the server (F41.16).
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed GoUp never applied"
    );

    // No session remains - F7's own reconnect attempt is scripted to fail
    // outright too.
    rig.connector
        .script_error(&srv(), Some(ConnectError::Other("refused".to_string())));
    rig.state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut rig.state.dialog {
        *text = "x".to_string();
    }
    rig.state.confirm_dialog();
    await_next(&mut rig);
    assert!(
        matches!(rig.state.dialog, Some(Dialog::Error { .. })),
        "the app does not panic, and shows a sensible error dialog instead"
    );
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the abandoned mkdir attempt leaves the panel exactly where it was"
    );

    // The user retries, now that the server is reachable again.
    rig.connector.script_error(&srv(), None);
    rig.state.dispatch(Command::MkDir);
    if let Some(Dialog::MkDir { text, .. }) = &mut rig.state.dialog {
        *text = "x".to_string();
    }
    rig.state.confirm_dialog();
    await_next(&mut rig); // the issuing (left) side's own Listed result.
    assert!(
        names_of(&rig.state, Side::Left).contains(&"x".to_string()),
        "the retried mkdir succeeds this time"
    );
    assert!(
        !names_of(&rig.state, Side::Right).contains(&"x".to_string()),
        "the other panel's own refresh is still pending"
    );

    await_next(&mut rig); // the other (right) side's own silent refresh.
    assert!(
        names_of(&rig.state, Side::Right).contains(&"x".to_string()),
        "both panels refresh, even after an earlier reconnect failure"
    );
}

/// Review BLOCKER B3, probed harder than
/// `cancelling_during_a_check_then_reopening_a_different_dialog_ignores_
/// the_late_result` above: the *second* dialog here has its own in-flight
/// background check too (not a target that resolves synchronously), so
/// the id-matching guard genuinely has to tell two real in-flight checks
/// apart, not just "one stale, one with nothing pending at all".
#[test]
fn a_stale_checks_late_result_never_touches_a_second_dialogs_own_still_running_check() {
    let (mut rig, gate_tx) = rig_with_gate();

    // Dialog A: F5 on `a.txt`, target `b.txt` (F41.7, resolves against the
    // active remote panel - no URL needed to reach the gated `stat`).
    focus_row(&mut rig.state.left, "a.txt");
    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "b.txt".to_string();
    }
    rig.state.confirm_dialog();
    let check_a_id = match &rig.state.dialog {
        Some(Dialog::Transfer {
            checking: Some(id), ..
        }) => *id,
        other => panic!("expected a checking Dialog::Transfer, got {other:?}"),
    };

    // Reviewer fix (round 2): the previous version of this test sent one
    // token *after* both A's and B's own `stat` calls were already blocked
    // on the very same gate mutex, assuming A's call - started first - was
    // "already first in line" to receive it. A plain `Mutex` makes no such
    // FIFO guarantee between contending threads, so B's call could win the
    // race instead, consuming the token meant for A and making B's own
    // check resolve immediately - exactly the `got None` flake the
    // reviewer reproduced (roughly 2 of 30 standalone runs). Fixed by never
    // letting two worker threads contend for the gate at the same time at
    // all: the token is sent (and A's own single `stat` call let through)
    // *before* dialog B's check ever starts, so there is nothing left to
    // race against. A's result is computed right away but deliberately
    // left undrained (no `poll_net` yet) until after B's own check has
    // started below, which is what makes it "late" relative to B.
    gate_tx.send(()).expect("send");
    let repaint_target = rig.repaints.load(Ordering::SeqCst) + 1;
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.repaints.load(Ordering::SeqCst) < repaint_target {
        assert!(
            Instant::now() < deadline,
            "A's own (now ungated) check never finished"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    // Esc: dialog A and its own already-finished (but still undrained)
    // check are both abandoned.
    rig.state.cancel_dialog();
    assert_eq!(rig.state.dialog, None);

    // Dialog B: F5 on `b.txt`, target `a.txt` - a different source and
    // target from A's, resolved the same F41.7 way, so it needs its own
    // background check too. The gate has no tokens left at all now, so
    // B's own `stat` call genuinely blocks - it is the only worker thread
    // contending for the gate at this point.
    focus_row(&mut rig.state.left, "b.txt");
    rig.state.dispatch(Command::Copy);
    if let Some(Dialog::Transfer { text, .. }) = &mut rig.state.dialog {
        *text = "a.txt".to_string();
    }
    rig.state.confirm_dialog();
    let check_b_id = match &rig.state.dialog {
        Some(Dialog::Transfer {
            checking: Some(id), ..
        }) => *id,
        other => panic!("expected a checking Dialog::Transfer, got {other:?}"),
    };
    assert_ne!(check_a_id, check_b_id);

    // Now drain: A's already-finished, late `Checked` result lands (B's
    // own is still gate-blocked, so only A's is actually in the channel) -
    // it must change nothing about dialog B, which is still checking.
    rig.state.poll_net(Instant::now());
    match &rig.state.dialog {
        Some(Dialog::Transfer {
            checking,
            error,
            text,
            ..
        }) => {
            assert_eq!(*checking, Some(check_b_id), "B's own check is untouched");
            assert_eq!(*error, None);
            assert_eq!(text, "a.txt");
        }
        other => panic!("expected dialog B unchanged, got {other:?}"),
    }
    assert!(
        rig.state.jobs.poll().is_empty() && rig.state.ops.queued.is_empty(),
        "no job was ever submitted for the abandoned check A"
    );

    // Dropping the gate lets B's own check finish normally *and* lets the
    // job it then submits run to completion afterwards - a job forks its
    // own session (`Call::Fork`), which would otherwise queue behind this
    // same gate too.
    drop(gate_tx);
    await_next(&mut rig);
    assert_eq!(
        rig.state.dialog, None,
        "B's own, still-current check resolves normally"
    );
    // `a.txt` already exists on the fake (`rig_with_gate`'s own fixture),
    // so copying `b.txt` onto it asks the ordinary F3.8 conflict question
    // first - this test's own concern is the stale check, not the
    // conflict prompt, so just answer it and move on.
    wait_for_job_answering_conflicts(
        &mut rig.state,
        ConflictChoice::Overwrite,
        Duration::from_secs(10),
    );
    let finished = rig.state.ops.finished.as_ref().expect("a finished summary");
    assert!(finished.outcome.errors.is_empty(), "{:?}", finished.outcome);
}

// ---- F3, F4 and Enter in remote panels (F41.13, F41.14, task T201) --------

/// Records every `LaunchRequest` it is given, succeeding (or not) as
/// scripted - `tests/app.rs`'s own `RecordingLauncher`, repeated here since
/// integration test binaries don't share code.
struct RecordingLauncher {
    requests: Rc<RefCell<Vec<LaunchRequest>>>,
    result: Result<(), String>,
}

impl Launcher for RecordingLauncher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        self.requests.borrow_mut().push(request.clone());
        self.result.clone()
    }
}

/// Installs a fresh tempdir `TempFiles` root on `rig.state` (T186/T201),
/// mirroring `tests/app.rs`'s own `install_test_temp_files` - the real
/// default (`archive::temp::session_dir()`) would otherwise write into the
/// real OS temp directory under `%TEMP%\Commander\<pid>`.
fn install_test_temp_files(rig: &mut Rig) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("tempdir");
    rig.state.temp_files = TempFiles::new(root.path().to_path_buf());
    root
}

/// The number of `Call::Create(path)` calls `rig.srv_fs` has recorded for
/// `path` so far - the edit watch's own upload, each one, since nothing
/// else ever calls `create` on `path` in these tests.
fn create_count(rig: &Rig, path: &RemotePath) -> usize {
    rig.srv_fs
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Create(p) if p == path))
        .count()
}

/// The number of `Call::List(path)` calls `rig.srv_fs` has recorded for
/// `path` so far - `list_count`'s own counterpart to `create_count`, for a
/// caller that needs to tell a *background* `List` (e.g. `AppState::
/// on_job_event`'s own F3.11 "both panels refresh" silent read, below) apart
/// from one it is about to deliberately trigger itself.
fn list_count(rig: &Rig, path: &RemotePath) -> usize {
    rig.srv_fs
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::List(p) if p == path))
        .count()
}

/// Waits (bounded by `timeout`) until `rig.srv_fs` has recorded more
/// `Call::List(path)` calls than `baseline`, draining `poll_net` along the
/// way.
///
/// Review MINOR, round N:
/// `two_sequential_saves_while_the_session_stays_dropped_each_reconnect_and_upload_in_order`
/// calls this, right after each save's own `wait_for_create_count`, to let
/// that very `Finished` event's own F3.11 silent refresh of the Left panel
/// (still showing `/home/bob`, the save's own folder, never the `/home` this
/// test scripts to fail - see `wait_for_create_count`'s doc comment for why
/// that refresh runs at all) actually land before the test moves on to
/// script a fresh failure and drop the session again for the next round.
/// Without this, that refresh's own `get_or_connect` can still be in flight
/// when the test's own next `Command::GoUp` drops the session out from under
/// it: if the refresh then finds the session already gone, it reconnects on
/// its own - substituting an accidental extra `connect()` (or, depending on
/// exactly how the two interleave, an entirely spurious one on top) for the
/// one `connects().len()` below expects to come only from that round's own
/// deliberate drop/reconnect.
fn wait_for_list_count(rig: &mut Rig, path: &RemotePath, baseline: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        rig.state.poll_net(Instant::now());
        if list_count(rig, path) > baseline {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a List({path:?}) call past baseline {baseline}, got {}",
            list_count(rig, path)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether any job is currently "in flight" from `AppState`'s own point of
/// view: submitted but not yet started (still sitting in `ops.queued`,
/// `AppState::submit_job`'s own bookkeeping, removed only once
/// `JobEvent::Started` is drained), or started but not yet finished
/// (`ops.running` is `Some`, cleared only once `JobEvent::Finished` is
/// drained). Shared by every "wait until an upload has not just recorded its
/// write but fully finished" loop - `wait_for_create_count` below and the
/// equivalent inline loop in
/// `two_queued_edit_uploads_never_interleave_even_when_the_first_is_still_running`
/// both call this, rather than each growing its own slightly-different
/// not-quite-right version of it (review MAJOR 1, round N: that inline loop
/// had exactly the same mid-write-read race `wait_for_create_count` did,
/// independently, before this was factored out).
fn job_in_flight(rig: &Rig) -> bool {
    !rig.state.ops.queued.is_empty() || rig.state.ops.running.is_some()
}

/// Waits (10s deadline by the caller) until `rig.srv_fs` has recorded at
/// least `count` `Call::Create(path)` calls AND [`job_in_flight`] is false,
/// draining `poll_net` and `jobs`/`on_job_events` along the way so the edit
/// watch's own settled-save event is picked up and its upload actually runs
/// (`JobQueue`'s worker thread does the real work independently of polling,
/// but `poll_net` is what submits the job in the first place).
///
/// The `job_in_flight` half matters just as much as the count: found by
/// chasing down an intermittent failure (one `cargo test` run in several)
/// `LocalDirFs::create` records its `Call::Create(path)` entry *before* it
/// ever opens the file, let alone before `upload_job`'s own `write`/`finish`
/// calls on the returned writer land the real bytes and let the job's
/// closure return - so a caller that moves on (reads the server file's
/// content, or starts another background request) the instant `create_count`
/// reaches `count` can still observe the file mid-write.
///
/// Round N (review MAJOR 2): an earlier version of this checked
/// `ops.running.is_none()` alone, reasoning that `JobEvent::Started` must
/// already have been drained (flipping `running` to `Some`) before its own
/// `Create` could be recorded, "same channel, same order" - which is wrong:
/// `Create` is never on the job-event channel at all, it goes straight into
/// `LocalDirFs`'s own call log from the worker thread, fully independent of
/// when this loop's own `jobs.poll()` call (earlier in the very same
/// iteration) happens to drain `Started`. The actual sequence that broke it:
/// `poll_net` submits the job (`AppState::submit_job` pushes onto
/// `ops.queued` right there, on this thread) -> this iteration's
/// `jobs.poll()` runs immediately after and finds nothing yet (the worker
/// hasn't even been scheduled) -> *then*, still within the same iteration,
/// the worker thread sends `Started` and records `Create` before the count
/// check below runs - so `create_count` was already satisfied while
/// `running` was still the OLD `None` left over from before this job was
/// even submitted. `ops.queued`, not `ops.running`, is what actually rules
/// that window out: `submit_job`'s push onto it happens synchronously on
/// this same thread, inside this same `poll_net` call, strictly before the
/// worker can possibly have done anything with the job at all - so it is
/// never empty during that exact gap, whatever the worker thread's own
/// timing turns out to be.
fn wait_for_create_count(rig: &mut Rig, path: &RemotePath, count: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        rig.state.poll_net(Instant::now());
        let events = rig.state.jobs.poll();
        rig.state.on_job_events(events);
        if create_count(rig, path) >= count && !job_in_flight(rig) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} Create call(s) on {path:?}, got {}",
            create_count(rig, path)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// F41.13: F3 downloads the cursor file to a temporary copy, then opens the
/// built-in viewer titled with the remote path - `shown_path` is the URL,
/// never the real temporary location, and the viewer's own bytes are
/// exactly what the server had.
#[test]
fn f3_on_a_remote_file_downloads_then_opens_the_builtin_viewer_with_the_url_as_shown_path() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::View);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Downloading notes.txt...")
    );
    await_next(&mut rig);

    assert_eq!(rig.state.viewers.len(), 1);
    let viewer = &rig.state.viewers[0];
    assert_eq!(
        viewer.shown_path,
        PathBuf::from("sftp://bob@srv/home/bob/notes.txt")
    );
    assert_eq!(
        std::fs::read(&viewer.path).expect("read the viewer's own temp file"),
        vec![0u8; 100],
        "the viewer holds the exact downloaded bytes"
    );
}

/// F41.13: Enter downloads the cursor file, then opens it with its Windows
/// file association (F38.1) - the recording launcher gets `Associated` for
/// the real temporary file, never the virtual remote path.
#[test]
fn enter_on_a_remote_file_downloads_then_opens_its_association() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Enter);
    await_next(&mut rig);

    let reqs = requests.borrow();
    assert_eq!(reqs.len(), 1);
    match &reqs[0] {
        LaunchRequest::Associated { file, .. } => {
            assert_eq!(
                std::fs::read(file).expect("read the temp file"),
                vec![0u8; 100]
            );
        }
        other => panic!("expected Associated, got {other:?}"),
    }
}

/// F41.14: F4 downloads the cursor file, then starts the `Editor` setting
/// with it (F22.4) - the recording launcher gets `Program` naming the
/// editor and the real temporary file as its one argument.
#[test]
fn f4_on_a_remote_file_downloads_then_gives_the_editor_request() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    rig.state.settings.programs.editor = "notepad.exe".to_string();
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Downloading notes.txt...")
    );
    await_next(&mut rig);

    let reqs = requests.borrow();
    assert_eq!(reqs.len(), 1);
    match &reqs[0] {
        LaunchRequest::Program { program, args, .. } => {
            assert_eq!(program, &PathBuf::from("notepad.exe"));
            match args {
                LaunchArgs::File(file) => {
                    assert_eq!(
                        std::fs::read(file).expect("read the temp file"),
                        vec![0u8; 100]
                    );
                }
                other => panic!("expected LaunchArgs::File, got {other:?}"),
            }
        }
        other => panic!("expected Program, got {other:?}"),
    }
}

/// F41.14: each settled save on the temporary file queues exactly one
/// upload back to the remote file - never zero (missed), never more than
/// one per save (double-fired) - and a second, later save queues a second,
/// independent one.
#[test]
fn editing_a_downloaded_remote_file_uploads_once_per_settled_save() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    rig.state.edit_poll = Duration::from_millis(15);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    await_next(&mut rig);

    let temp_file = {
        let reqs = requests.borrow();
        let LaunchRequest::Associated { file, .. } = &reqs[0] else {
            panic!("expected Associated (no Editor setting)");
        };
        file.clone()
    };
    let notes_path = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");
    let server_file = rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("notes.txt");

    // First save: settles into exactly one queued upload.
    std::fs::write(&temp_file, b"first edit").expect("write temp file");
    wait_for_create_count(&mut rig, &notes_path, 1, Duration::from_secs(10));
    assert_eq!(
        std::fs::read(&server_file).expect("read server file"),
        b"first edit"
    );
    // A settled save that is never repeated must never fire a second time.
    std::thread::sleep(Duration::from_millis(150));
    rig.state.poll_net(Instant::now());
    assert_eq!(
        create_count(&rig, &notes_path),
        1,
        "exactly one upload for one settled save"
    );

    // A second, later save queues a second, independent upload.
    std::fs::write(&temp_file, b"second edit, longer").expect("write temp file");
    wait_for_create_count(&mut rig, &notes_path, 2, Duration::from_secs(10));
    assert_eq!(
        std::fs::read(&server_file).expect("read server file"),
        b"second edit, longer"
    );
}

/// Review MAJOR 2 (round 2): a session dropped since the file was
/// downloaded for Edit (an idle timeout, F41.16) must not strand a later
/// save - the upload reconnects with the remembered session credentials,
/// never opening a dialog, exactly as F41.14 describes.
#[test]
fn editing_a_downloaded_remote_file_reconnects_a_dropped_session_to_upload() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });
    rig.state.edit_poll = Duration::from_millis(15);

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    await_next(&mut rig);

    let temp_file = {
        let reqs = requests.borrow();
        let LaunchRequest::Associated { file, .. } = &reqs[0] else {
            panic!("expected Associated (no Editor setting)");
        };
        file.clone()
    };

    // Drop the session the same way the other reconnect tests do: script a
    // `ConnectionLost` failure on an unrelated navigation and trigger it.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed navigation never applied"
    );

    let notes_path = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");
    std::fs::write(&temp_file, b"edited after reconnect").expect("write temp file");
    wait_for_create_count(&mut rig, &notes_path, 1, Duration::from_secs(10));

    assert_eq!(
        rig.state.dialog, None,
        "the upload's own reconnect never opens a dialog"
    );
    assert_eq!(
        std::fs::read(
            rig._dirs[0]
                .path()
                .join("home")
                .join("bob")
                .join("notes.txt")
        )
        .expect("read server file"),
        b"edited after reconnect"
    );
}

/// Review MINOR 2 (round 2): a launcher failure means the editor never
/// actually opened the file, so the edit watch `finish_remote_download`
/// just started is dropped again right away - a later write to the
/// temporary file (e.g. the user editing it some other way) must never
/// queue an upload for a watch that was never really live.
#[test]
fn a_failed_editor_launch_drops_the_edit_watch_so_a_later_write_never_uploads() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    rig.state.edit_poll = Duration::from_millis(15);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Err("boom".to_string()),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    await_next(&mut rig);

    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: "boom".to_string()
        })
    );
    let temp_file = {
        let reqs = requests.borrow();
        let LaunchRequest::Associated { file, .. } = &reqs[0] else {
            panic!("expected Associated");
        };
        file.clone()
    };
    rig.state.cancel_dialog();

    std::fs::write(&temp_file, b"should never upload").expect("write temp file");
    std::thread::sleep(Duration::from_millis(100));
    rig.state.poll_net(Instant::now());

    let notes_path = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");
    assert_eq!(
        create_count(&rig, &notes_path),
        0,
        "the watch was dropped when the launch failed, so no upload is ever queued"
    );
}

/// F41.13: a navigation (here, GoUp) started while a download is still
/// blocked (a gated `stat` call that never returns on its own) cancels it
/// at once and leaves no partial temporary file behind, however the
/// in-flight worker thread eventually unblocks.
#[test]
fn a_navigation_during_a_blocked_download_cancels_it_and_leaves_no_partial_file() {
    let mut rig = rig();
    rig.state
        .known_hosts
        .trust("srv", 22, &host_key("SHA256:AAAA1111"))
        .expect("trust");

    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("home").join("bob")).expect("mkdir -p");
    std::fs::write(
        root.path().join("home").join("bob").join("notes.txt"),
        vec![0u8; 100],
    )
    .expect("write notes.txt");
    let (gate_tx, gate_rx) = mpsc::channel();
    // 3 tokens: `home`/`stat`/`list`, for the initial `sftp://bob:pw@srv`
    // Open - the same count `rig_with_gate` already spends on its own
    // initial connect.
    for _ in 0..3 {
        gate_tx.send(()).expect("send");
    }
    let gated = Arc::new(LocalDirFs::new(root.path().to_path_buf()).with_gate(gate_rx));
    rig.connector
        .add_server(srv(), gated, RemotePath::root().child("home").child("bob"));
    rig._dirs.push(root);

    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert_eq!(rig.state.dialog, None, "the session is open with no dialog");

    let temp_root = tempfile::tempdir().expect("tempdir");
    rig.state.temp_files = TempFiles::new(temp_root.path().to_path_buf());

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::View);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Downloading notes.txt..."),
        "blocked on the gated `stat` call"
    );

    // A navigation cancels the still-blocked download (F41.13).
    rig.state.dispatch(Command::GoUp);

    // Release the gate: both the abandoned download's own blocked `stat`
    // call and GoUp's own newly-started (also gated) request finally go
    // through - the cancellation has already happened by now (it is set
    // synchronously, on this same thread, by the `dispatch(GoUp)` call
    // above), so the worker that notices it removes its own partial file
    // before ever sending a result back.
    drop(gate_tx);
    await_result(&mut rig, 3);

    let dest = temp_root.path().join("0").join("notes.txt");
    assert!(!dest.exists(), "no partial file is left behind");
}

/// F41.14/F22.3 (T201's own "Order of checks"): the program-file refusal
/// runs before any download even starts for F4 on a program file - no
/// status line, no dialog's-worth of network activity, and nothing ever
/// reaches the remote `RemoteFs` at all.
#[test]
fn f4_on_a_remote_program_file_refuses_before_any_download() {
    let mut rig = rig();
    std::fs::write(
        rig._dirs[0]
            .path()
            .join("home")
            .join("bob")
            .join("setup.exe"),
        b"MZ-fake-binary",
    )
    .expect("write setup.exe");
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);

    focus_row(&mut rig.state.left, "setup.exe");
    rig.state.dispatch(Command::Edit);

    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "F22.3's program check must refuse before any download starts"
    );
    match &rig.state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                "\"setup.exe\" is a program and F4 does not run programs. To edit it, set an editor program in Settings > Programs."
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(
        rig.srv_fs
            .calls()
            .iter()
            .all(|c| !matches!(c, Call::OpenRead(_) | Call::Create(_))),
        "no download or upload call ever reached the remote fs"
    );
}

/// Review MAJOR 1 (round 2): a session dropped since the panel's own
/// listing (an idle SSH session timing out, F41.16) must not strand F3 - it
/// reconnects with the remembered session credentials, exactly like
/// `GoUp`'s own reconnect already does, never opening a dialog of its own.
/// Mirrors `connection_lost_drops_the_session_and_the_next_navigation_reconnects`'s
/// own "script a `ConnectionLost` failure, then watch the *next* request
/// reconnect" technique, since `AppState::sessions` has no direct test
/// accessor (by design - every other F41 test drives this through real
/// requests too).
#[test]
fn f3_on_a_remote_file_reconnects_a_dropped_session_with_no_dialog() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    assert_eq!(rig.connector.connects().len(), 1);

    // Drop the session the same way the existing reconnect tests do: script
    // one call to fail with `ConnectionLost`, trigger it, then undo the
    // script before the real request this test cares about.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed navigation never applied - notes.txt is still listed"
    );
    // The scripted failure above was only ever for `Call::List(/home)` -
    // F3's own `stat`/`open_read` calls on `notes.txt` are a different
    // `Call` key, so nothing further needs undoing here.

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::View);
    await_next(&mut rig);

    assert_eq!(
        rig.state.dialog, None,
        "the reconnect uses the remembered session credentials, never a dialog"
    );
    assert_eq!(
        rig.connector.connects().len(),
        2,
        "F3 reconnected the dropped session itself"
    );
    assert_eq!(rig.state.viewers.len(), 1);
    assert_eq!(
        std::fs::read(&rig.state.viewers[0].path).expect("read the viewer's own temp file"),
        vec![0u8; 100]
    );
}

// ---- Independent acceptance pass (T201): interactions between fixes ------

/// Point 1 of the independent pass: unlike
/// `f3_on_a_remote_file_reconnects_a_dropped_session_with_no_dialog` (which
/// reconnects then re-views the very same file), this does one ordinary,
/// no-reconnect F3 first, THEN the session idles out mid-session, THEN a
/// second F3 on a DIFFERENT file in the same panel - the realistic
/// "connect once, work for a while, then one particular request happens to
/// hit the dropped session" sequencing, not just "the very first call after
/// the drop".
#[test]
fn f3_reconnects_mid_session_for_a_different_file_after_an_earlier_successful_view() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::View);
    await_next(&mut rig);
    assert_eq!(rig.state.viewers.len(), 1);
    assert_eq!(
        rig.connector.connects().len(),
        1,
        "no reconnect needed for the first, live-session F3"
    );

    // The session idles out mid-session (F41.16), scripted the same way
    // every other reconnect test in this file triggers it.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed navigation never applied - notes.txt is still listed"
    );

    // A second F3, on a DIFFERENT file in the same panel, after the drop:
    // it must reconnect silently, with the remembered session credentials,
    // never a dialog.
    focus_row(&mut rig.state.left, "photo.jpg");
    rig.state.dispatch(Command::View);
    await_next(&mut rig);

    assert_eq!(rig.state.dialog, None, "must reconnect silently, no dialog");
    assert_eq!(
        rig.connector.connects().len(),
        2,
        "the second file's own F3 is what reconnects the dropped session"
    );
    assert_eq!(rig.state.viewers.len(), 2);
    assert_eq!(
        std::fs::read(&rig.state.viewers[1].path).expect("read the viewer's own temp file"),
        vec![0u8; 2000],
        "photo.jpg's own bytes, downloaded after the reconnect"
    );
}

/// Point 5 of the independent pass: F22.3's program-file check must run
/// before any connect attempt at all - not merely "before the download" in
/// the easy case where a session is already open (that's
/// `f4_on_a_remote_program_file_refuses_before_any_download`'s own scope).
/// Here the session is dropped first, so a download would need to
/// reconnect - the check must still refuse before the worker is ever asked
/// to do that.
#[test]
fn f4_on_a_remote_program_file_refuses_before_any_reconnect_attempt() {
    let mut rig = rig();
    std::fs::write(
        rig._dirs[0]
            .path()
            .join("home")
            .join("bob")
            .join("setup.exe"),
        b"MZ-fake-binary",
    )
    .expect("write setup.exe");
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);

    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    let connects_before = rig.connector.connects().len();

    focus_row(&mut rig.state.left, "setup.exe");
    rig.state.dispatch(Command::Edit);

    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "F22.3's program check must refuse before any download (or reconnect) starts"
    );
    match &rig.state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(
                message,
                "\"setup.exe\" is a program and F4 does not run programs. To edit it, set an editor program in Settings > Programs."
            );
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert_eq!(
        rig.connector.connects().len(),
        connects_before,
        "not even a reconnect attempt is made - the check runs before get_or_connect"
    );
    assert!(
        rig.srv_fs
            .calls()
            .iter()
            .all(|c| !matches!(c, Call::OpenRead(_) | Call::Create(_))),
        "no download or upload call ever reached the remote fs"
    );
}

/// Point 4 of the independent pass: a download that needs to reconnect (no
/// session open) is cancelled by navigating away while it is still blocked
/// right after the reconnect, before any byte is transferred - no partial
/// file, no dialog for the (never shown) cancellation error, and the
/// freshly reconnected session is still kept for reuse, not wasted.
///
/// There is no way, with this fake, to block the fake connector's own
/// (synchronous) `connect` call itself - so this blocks the gated fs's
/// first real call instead (`stat`, inside `download_to_file`, before
/// `open_read` is ever reached): the earliest point observable here that
/// is still strictly before "the actual byte transfer starts".
#[test]
fn cancelling_a_download_while_its_reconnect_is_still_settling_leaves_no_partial_file_and_keeps_the_session(
) {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let temp_root = install_test_temp_files(&mut rig);

    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.connector.connects().len(),
        1,
        "still just the one, original connect - the drop alone never reconnects"
    );

    // The server is reachable again, but every call to it now blocks until
    // released.
    let fresh_root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(fresh_root.path().join("home").join("bob")).expect("mkdir -p");
    std::fs::write(
        fresh_root.path().join("home").join("bob").join("notes.txt"),
        vec![0u8; 100],
    )
    .expect("write notes.txt");
    let (gate_tx, gate_rx) = mpsc::channel();
    let gated = Arc::new(LocalDirFs::new(fresh_root.path().to_path_buf()).with_gate(gate_rx));
    rig.connector
        .add_server(srv(), gated, RemotePath::root().child("home").child("bob"));
    rig._dirs.push(fresh_root);

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::View);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Downloading notes.txt..."),
        "blocked right after the reconnect, before any byte is read"
    );

    // Cancel by navigating away to a local folder - never issuing a second
    // remote request of its own, so nothing else touches the gated fake
    // while this runs (F41.13: "a new navigation ... cancels the
    // download").
    let local_dir = tempfile::tempdir().expect("tempdir");
    let text = local_dir.path().to_string_lossy().into_owned();
    rig.state.open_typed_path(Side::Left, &text).expect("ok");
    assert!(
        rig.state.left.remote.is_none(),
        "left the server for a local folder"
    );

    // Release the gate for good: the abandoned download's own blocked
    // calls finally go through - the cancellation already happened
    // (set synchronously by the navigation above), so the worker's own
    // chunk loop sees it at its very first check and removes its partial
    // file before ever sending a result back.
    drop(gate_tx);
    await_next(&mut rig);

    let dest = temp_root.path().join("0").join("notes.txt");
    assert!(!dest.exists(), "no partial file is left behind");
    assert_eq!(
        rig.state.dialog, None,
        "a cancelled download's own error is never shown"
    );

    // The freshly reconnected session must not be wasted: reopening the
    // server now reuses it rather than reconnecting a third time.
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("ok");
    await_next(&mut rig);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        rig.connector.connects().len(),
        2,
        "one reconnect for the cancelled download, then reused - never a third connect"
    );
    rig._dirs.push(local_dir);
}

/// Point 2 of the independent pass: unlike
/// `editing_a_downloaded_remote_file_reconnects_a_dropped_session_to_upload`
/// (one dropped session, one save), this drops the session a SECOND time,
/// independently, and saves again - both saves must reconnect and upload,
/// never just the first, and the final content must be the second save's,
/// never the first's or some mix.
#[test]
fn two_sequential_saves_while_the_session_stays_dropped_each_reconnect_and_upload_in_order() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    rig.state.edit_poll = Duration::from_millis(15);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    await_next(&mut rig);
    let temp_file = {
        let reqs = requests.borrow();
        let LaunchRequest::Associated { file, .. } = &reqs[0] else {
            panic!("expected Associated (no Editor setting)");
        };
        file.clone()
    };
    let notes_path = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");
    let home_bob = RemotePath::root().child("home").child("bob");
    let server_file = rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("notes.txt");

    // Drop #1, save #1: reconnects and uploads.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    wait_for_error_dialog(&mut rig, Duration::from_secs(10));
    rig.state.cancel_dialog();

    // Captured before this save's own upload job even exists, let alone
    // finishes - see `wait_for_list_count`'s own doc comment for why this
    // must be taken this early (before the Left panel's own `/home/bob` can
    // possibly have been silently re-listed by a job's F3.11 refresh yet).
    let home_bob_listed_so_far = list_count(&rig, &home_bob);
    std::fs::write(&temp_file, b"first edit after drop").expect("write temp file");
    wait_for_create_count(&mut rig, &notes_path, 1, Duration::from_secs(10));
    assert_eq!(
        std::fs::read(&server_file).expect("read server file"),
        b"first edit after drop"
    );
    assert_eq!(
        rig.state.dialog, None,
        "the first reconnect never opened a dialog"
    );
    // Let the Finished event's own F3.11 silent refresh of `/home/bob`
    // actually land (review MINOR, round N) before scripting another
    // failure and dropping the session again - otherwise that refresh's own
    // reconnect can race the next round's `Command::GoUp`, see
    // `wait_for_list_count`'s own doc comment.
    wait_for_list_count(
        &mut rig,
        &home_bob,
        home_bob_listed_so_far,
        Duration::from_secs(10),
    );

    // Drop #2, save #2: must reconnect and upload too, not just the first.
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    wait_for_error_dialog(&mut rig, Duration::from_secs(10));
    rig.state.cancel_dialog();

    std::fs::write(&temp_file, b"second edit, after a second drop, much longer")
        .expect("write temp file");
    wait_for_create_count(&mut rig, &notes_path, 2, Duration::from_secs(10));
    assert_eq!(
        std::fs::read(&server_file).expect("read server file"),
        b"second edit, after a second drop, much longer",
        "the final content is the second save's, never the first's or a scrambled mix"
    );
    assert_eq!(
        rig.state.dialog, None,
        "the second reconnect never opened a dialog either"
    );
    assert_eq!(
        rig.connector.connects().len(),
        3,
        "one initial connect, then one reconnect per dropped save - both saves reconnected"
    );
}

/// `fresh`'s own `Call::Create(path)` count so far - `create_count`'s
/// generalization for a `LocalDirFs` that isn't `rig.srv_fs` itself (the
/// gate-based concurrency test below swaps in a fresh, gated one once the
/// session is dropped).
fn count_creates(fresh: &LocalDirFs, path: &RemotePath) -> usize {
    fresh
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Create(p) if p == path))
        .count()
}

/// Point 2 of the independent pass, the stronger shape: two saves queue two
/// upload jobs while the session stays dropped - `JobQueue`'s own FIFO,
/// one-worker-thread guarantee (`jobs.rs`) is what must keep them from
/// interleaving, even when the second is genuinely queued (not merely
/// "finished a moment ago") while the first is still stalled deep inside
/// its own reconnect-and-upload closure. A gate on the reconnect target's
/// own fs holds the first upload's own remote calls open on purpose, so the
/// second really is sitting in the queue while the first has not written a
/// single byte yet - proven directly via `AppState::ops`, not inferred from
/// timing.
#[test]
fn two_queued_edit_uploads_never_interleave_even_when_the_first_is_still_running() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    rig.state.edit_poll = Duration::from_millis(15);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    await_next(&mut rig);
    let temp_file = {
        let reqs = requests.borrow();
        let LaunchRequest::Associated { file, .. } = &reqs[0] else {
            panic!("expected Associated (no Editor setting)");
        };
        file.clone()
    };
    let notes_path = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");

    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    rig.state.cancel_dialog();

    let fresh_root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(fresh_root.path().join("home").join("bob")).expect("mkdir -p");
    let server_file = fresh_root.path().join("home").join("bob").join("notes.txt");
    let (gate_tx, gate_rx) = mpsc::channel();
    let gated_fs = Arc::new(LocalDirFs::new(fresh_root.path().to_path_buf()).with_gate(gate_rx));
    rig.connector.add_server(
        srv(),
        gated_fs.clone(),
        RemotePath::root().child("home").child("bob"),
    );
    rig._dirs.push(fresh_root);

    // First save: its settle event is drained, no session is cached, so the
    // queued job reconnects and immediately reaches the gated fs - which
    // stalls it right away, before a single remote call has gone through.
    std::fs::write(&temp_file, b"first edit").expect("write temp file");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        rig.state.poll_net(Instant::now());
        let events = rig.state.jobs.poll();
        rig.state.on_job_events(events);
        if rig.state.ops.running.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the first upload job never started running"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        count_creates(&gated_fs, &notes_path),
        0,
        "the first upload is stalled before it ever writes"
    );

    // Second save, while the first upload is still stalled: its own Changed
    // event is drained and a second job is queued right behind the first.
    std::fs::write(&temp_file, b"second edit, much longer than the first").expect("write");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        rig.state.poll_net(Instant::now());
        let events = rig.state.jobs.poll();
        rig.state.on_job_events(events);
        if !rig.state.ops.queued.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the second upload was never queued behind the first"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        count_creates(&gated_fs, &notes_path),
        0,
        "still stalled - the second save queued, but nothing written yet"
    );

    // `upload_job` reads the temp file's CURRENT bytes only once it
    // actually runs (there is no snapshot taken back when the watch first
    // noticed the change) - so now that the second save has already
    // overwritten it, whichever of the two jobs reads it first, both will
    // in fact upload the same, latest bytes. That is harmless (the final
    // server content is still exactly the latest save's, never stale), but
    // it does mean this test cannot tell the two jobs' own payloads apart
    // by content - what it CAN, and must, still prove is that their two
    // `create` calls never interleave: the server is never left holding a
    // half-first/half-second mix, only ever one complete, uncorrupted
    // write at a time. Release the gate for good and let both run; FIFO,
    // single-worker-thread `JobQueue` (`jobs.rs`) is what guarantees that,
    // not any pacing on this test's part.
    drop(gate_tx);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        rig.state.poll_net(Instant::now());
        let events = rig.state.jobs.poll();
        rig.state.on_job_events(events);
        // Review MAJOR 1, round N: also wait for `job_in_flight` to go
        // false, the same `wait_for_create_count` fix for the same
        // mid-write-read race (its own doc comment has the full story) -
        // `count_creates` alone reaching 2 only means the second job's own
        // `create` call was *recorded*, not that its `write`/`finish` (and
        // the content assertion right below, which reads the real file)
        // have actually landed yet.
        if count_creates(&gated_fs, &notes_path) >= 2 && !job_in_flight(&rig) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the two queued uploads never both finished"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        count_creates(&gated_fs, &notes_path),
        2,
        "exactly one create per save - no duplicate or retried write beyond that"
    );
    assert_eq!(
        std::fs::read(&server_file).expect("read"),
        b"second edit, much longer than the first",
        "a single, complete, uncorrupted write - never a mix of both payloads"
    );
}

/// A [`Launcher`] that rewrites the file it is handed the INSTANT `launch`
/// is called - standing in for an editor that normalizes line endings or
/// autosaves immediately on open. Used by the next test to prove the watch
/// watches from before that happens, not after.
struct WriteOnLaunchLauncher {
    bytes: Vec<u8>,
}

impl Launcher for WriteOnLaunchLauncher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        let LaunchRequest::Associated { file, .. } = request else {
            panic!("expected Associated (no Editor setting), got {request:?}");
        };
        std::fs::write(file, &self.bytes).expect("simulate the editor's own instant rewrite");
        Ok(())
    }
}

/// Point 3 of the independent pass: the watch-before-launch ordering fix
/// (review MINOR 2, round 2) - a save that happens the instant the editor
/// is considered "launched" (here, literally inside `Launcher::launch`
/// itself, before `finish_remote_download`'s call to it even returns) must
/// never be missed. This only passes because `start_edit_watch` runs before
/// `self.launcher.launch(&request)` in `finish_remote_download` - if the
/// order were reversed, the watch's own baseline would already include this
/// rewrite, and the very save this test writes would vanish into "no change
/// from the baseline" instead of queuing an upload.
#[test]
fn an_editor_that_rewrites_the_file_the_instant_it_launches_is_still_caught() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let _temp_root = install_test_temp_files(&mut rig);
    rig.state.edit_poll = Duration::from_millis(15);
    rig.state.launcher = Box::new(WriteOnLaunchLauncher {
        bytes: b"normalized by the editor on open".to_vec(),
    });

    focus_row(&mut rig.state.left, "notes.txt");
    rig.state.dispatch(Command::Edit);
    await_next(&mut rig);

    let notes_path = RemotePath::root()
        .child("home")
        .child("bob")
        .child("notes.txt");
    let server_file = rig._dirs[0]
        .path()
        .join("home")
        .join("bob")
        .join("notes.txt");

    wait_for_create_count(&mut rig, &notes_path, 1, Duration::from_secs(10));
    assert_eq!(
        std::fs::read(&server_file).expect("read server file"),
        b"normalized by the editor on open",
        "the editor's own instant rewrite is uploaded, never missed"
    );
}

// ---- F41.15's other commands and F41.17's Insert/duplicate rule (T202) ----

/// F41.15 "F37 compare": a cursor file in a remote panel on either side
/// (here, the left) is refused with the exact `COMPARE_REMOTE_ERROR` text,
/// next to the archive check, before any real-filesystem existence check
/// would misread the remote `shown()` text as a local path.
#[test]
fn f41_15_compare_refuses_a_remote_cursor_file_on_the_left() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("b.txt"), b"x").expect("write b.txt");
    rig.state.right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    focus_row(&mut rig.state.right, "b.txt");

    rig.state.dispatch(Command::Compare);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_REMOTE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(rig.state.compares.is_empty());
}

/// The same, with the remote cursor file on the right side instead - F41.15
/// says "on either side".
#[test]
fn f41_15_compare_refuses_a_remote_cursor_file_on_the_right() {
    let mut rig = rig();
    connected(&mut rig, Side::Right);
    focus_row(&mut rig.state.right, "notes.txt");
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("a.txt"), b"x").expect("write a.txt");
    rig.state.left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    focus_row(&mut rig.state.left, "a.txt");

    rig.state.dispatch(Command::Compare);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_REMOTE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(rig.state.compares.is_empty());
}

/// F43.2 step 2/F41.15: marked mode's own remote refusal - the *active*
/// panel being remote, with 2+ marked files, is refused the same way,
/// before the two marked paths are even looked at.
#[test]
fn f41_15_compare_marked_mode_refuses_a_remote_active_panel() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    mark_row(&mut rig.state.left, "notes.txt");
    mark_row(&mut rig.state.left, "photo.jpg");
    rig.state.active = Side::Left;

    rig.state.dispatch(Command::Compare);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_REMOTE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(rig.state.compares.is_empty());
}

// ---- F45.2: `Command::Pack`'s remote-panel refusals (task T235) -----------
//
// T235's own `tests/app.rs` fixture (`pack_remote_loc`) only tagged
// `panel.remote = Some(..)` onto a panel whose `path`/`entries` stayed a
// plain local tempdir - good enough to prove `AppState::dispatch` reads
// `PanelState::remote`, but never actually exercising a real `sftp://`
// shown path or real remote entries. These tests build the remote panel
// for real, through `rig()`/`connected()` (`open_typed_path` -> the worker
// thread -> `poll_net`, F41.1-F41.3), exactly like `f41_15_compare_refuses_
// a_remote_cursor_file_on_the_left` above - so the exact spec-shaped text
// (`sftp://bob@srv/home/bob`, not a local path) is what gets asserted.

/// F45.2 step 4: the active panel being a real, connected remote panel is
/// refused with `PACK_REMOTE_SOURCE_ERROR`'s exact text.
#[test]
fn f45_2_step4_active_panel_remote_shows_the_pack_remote_source_error() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::Pack);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, PACK_REMOTE_SOURCE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(rig.state.ops.queued.is_empty());
}

/// F45.2 step 7: the *inactive* panel being a real, connected remote panel
/// is refused with `pack_into_remote_message`'s exact text, built from the
/// real `sftp://bob@srv/home/bob` shown path `open_typed_path`/`poll_net`
/// actually land the panel on - not a placeholder or a local path.
#[test]
fn f45_2_step7_inactive_panel_remote_shows_the_pack_into_remote_message() {
    let mut rig = rig();
    connected(&mut rig, Side::Right);
    rig.state.active = Side::Left;
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("a.txt"), b"x").expect("write a.txt");
    rig.state.left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    focus_row(&mut rig.state.left, "a.txt");

    let expected_shown = rig.state.display_path(&rig.state.right.path);
    assert!(
        expected_shown.starts_with("sftp://bob@srv/"),
        "sanity: a real remote shown path, not a local one - got {expected_shown:?}"
    );

    rig.state.dispatch(Command::Pack);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => {
            assert_eq!(message, &pack_into_remote_message(&expected_shown))
        }
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(rig.state.ops.queued.is_empty());
}

/// F45.2's dispatch order, MINOR finding: step 3 (no target) must win over
/// step 4 (active panel remote) - a remote active panel with the cursor on
/// `[..]` and nothing marked still does nothing at all, not
/// `PACK_REMOTE_SOURCE_ERROR`. Proves the empty-target check genuinely runs
/// first, not just that it happens to agree with the remote check here.
#[test]
fn f45_2_step3_wins_over_step4_for_a_remote_panels_parent_row() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let parent_idx = rig
        .state
        .left
        .entries
        .iter()
        .position(|e| e.kind == EntryKind::Parent)
        .expect("the connected home folder has a parent row");
    rig.state.left.cursor = parent_idx;

    rig.state.dispatch(Command::Pack);

    assert_eq!(
        rig.state.dialog, None,
        "no target must win over the active-remote refusal"
    );
    assert!(rig.state.ops.queued.is_empty());
}

/// F45.2's dispatch order, MINOR finding: step 4 (active panel remote) must
/// win over step 6 (inactive panel inside an archive) - with both states
/// true at once, `PACK_REMOTE_SOURCE_ERROR` is shown, never the archive's
/// `copy_into_message`. Proves the active-remote check genuinely runs
/// before the inactive-panel checks, not just that it happens to be checked
/// at all.
#[test]
fn f45_2_step4_wins_over_step6_when_both_apply_at_once() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    // A minimal, in-memory one-file archive index (never written to disk,
    // never read by this test) on the *inactive* (right) panel - only
    // `PanelState::archive.is_some()` is read by `Command::Pack`'s dispatch
    // arm, so there is nothing else to build here.
    let index = ArchiveIndex::from_members(
        PathBuf::from("pack.zip"),
        ArchiveFormat::Zip,
        vec![RawMember {
            index: 0,
            name: "readme.txt".to_string(),
            is_dir: false,
            size: 4,
            modified: None,
            encrypted: false,
            skip: false,
        }],
    );
    rig.state.right.archive = Some(Arc::new(index));

    rig.state.dispatch(Command::Pack);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, PACK_REMOTE_SOURCE_ERROR),
        other => panic!(
            "expected the active-remote refusal to win over the inactive archive one, got {other:?}"
        ),
    }
    assert!(rig.state.ops.queued.is_empty());
}

/// F41.15 "F21 command line": a command typed while the active panel is
/// remote starts in the Windows folder (the F23.14 share-list rule), never
/// in the remote panel's own display-only URL text.
#[test]
fn f41_15_terminal_folder_is_the_windows_folder_for_a_remote_panel() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    rig.state.command_line = "dir".to_string();
    rig.state.run_command_line(Side::Left);

    let expected_cwd = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir".to_string()),
            cwd: expected_cwd,
        }],
        "F41.15: a remote panel's own display-only URL must never be used as cwd"
    );
    assert_eq!(
        rig.state.command_line, "",
        "a successful start clears the field"
    );
}

/// F41.15 "F34" (review MAJOR 2, T202 round 1): `Command::CopyCurrentPath`
/// (Ctrl+Shift+Enter) on a remote panel's file row copies its shown URL -
/// this is also the regression test for the bug this task's own
/// `CopyCurrentPath` fix closed (see the next two tests for the actual
/// regression case, `[..]` at a remote panel's root).
#[test]
fn f41_15_copy_current_path_on_a_remote_file_row() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::CopyCurrentPath);

    assert_eq!(
        rig.state.pending_clipboard_text,
        Some("sftp://bob@srv/home/bob/notes.txt".to_string())
    );
}

/// The same, on a directory row - the shown URL of the child folder, not
/// the file.
#[test]
fn f41_15_copy_current_path_on_a_remote_directory_row() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::CopyCurrentPath);

    assert_eq!(
        rig.state.pending_clipboard_text,
        Some("sftp://bob@srv/home/bob/docs".to_string())
    );
}

/// Review MAJOR 2 (T202 round 1)'s own regression test: `[..]` one level
/// below a remote panel's root resolves through `remote_parent` to the
/// correct parent URL - `sftp://bob@srv/home`, not whatever
/// `PanelState::plan_up`'s generic `Path::parent()` would have produced
/// before this task's fix.
#[test]
fn f41_15_copy_current_path_on_dotdot_one_level_below_remote_root() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "..");

    rig.state.dispatch(Command::CopyCurrentPath);

    assert_eq!(
        rig.state.pending_clipboard_text,
        Some("sftp://bob@srv/home".to_string())
    );
}

/// The actual bug this task fixed: `[..]` one level *above* that, so its
/// own parent is the remote root itself - `sftp://bob@srv/`, WITH the
/// trailing `/` `RemoteLoc::shown` always gives the root (F41.3). The old,
/// buggy `plan_up`-based code path (`PanelState::plan_up`'s generic
/// `Path::parent()`, which has no concept of a remote URL's own authority/
/// root boundary) would have produced something else entirely - never this
/// exact, correctly-rooted text.
#[test]
fn f41_15_copy_current_path_on_dotdot_at_the_remote_root_keeps_the_trailing_slash() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home"),
        "sanity"
    );
    focus_row(&mut rig.state.left, "..");

    rig.state.dispatch(Command::CopyCurrentPath);

    assert_eq!(
        rig.state.pending_clipboard_text,
        Some("sftp://bob@srv/".to_string())
    );
}

/// F41.15 "F35": with the remote source panel active and the cursor on a
/// subfolder, `Command::SyncPanelPath` sends the other panel to that
/// subfolder's own shown URL, through `open_typed_path` - never `navigate`,
/// which could not read a display-only URL as a real path.
#[test]
fn f41_15_sync_panel_path_sends_a_remote_sources_subfolder() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.active = Side::Left;
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::SyncPanelPath(Side::Right));
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob/docs")
    );
    assert_eq!(
        rig.state.right.remote.as_ref().map(|loc| loc.shown()),
        Some("sftp://bob@srv/home/bob/docs".to_string())
    );
}

/// The same command, with the active remote source's cursor on `..` -
/// `remote_parent` resolves it to the actual parent folder, mirroring
/// `Command::GoUp`'s own remote branch.
#[test]
fn f41_15_sync_panel_path_resolves_a_remote_sources_parent_row() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.open_typed_path(Side::Left, "docs").expect("ok");
    await_next(&mut rig);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob/docs"),
        "sanity"
    );
    rig.state.active = Side::Left;
    focus_row(&mut rig.state.left, "..");

    rig.state.dispatch(Command::SyncPanelPath(Side::Right));
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
}

/// With the active remote source's cursor on a file, there is no subfolder
/// to resolve, so the destination gets the source's own current folder
/// unchanged - the same fallback the local F35 branch already uses.
#[test]
fn f41_15_sync_panel_path_falls_back_to_the_current_folder_on_a_remote_file_cursor() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.active = Side::Left;
    focus_row(&mut rig.state.left, "notes.txt");

    rig.state.dispatch(Command::SyncPanelPath(Side::Right));
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
}

/// When the remote source panel is not the active one, its cursor is never
/// consulted at all (Q243's "the source pane is also the active one, so its
/// cursor is meaningful" exception does not apply) - the destination always
/// gets the source's own current folder, even though the cursor sits on a
/// subfolder that *would* otherwise be used.
#[test]
fn f41_15_sync_panel_path_ignores_the_cursor_when_the_remote_source_is_not_active() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");
    rig.state.active = Side::Right;

    rig.state.dispatch(Command::SyncPanelPath(Side::Right));
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "source not active: cursor must be ignored, current folder used"
    );
}

/// F41.17 "Insert": the bookmark popup's Insert on a remote panel adds the
/// panel's shown URL, with no password (the URL only ever carries a user,
/// never a password - F41.3/`RemoteLoc::shown`).
#[test]
fn f41_17_insert_in_a_remote_panel_adds_the_shown_url_without_a_password() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.active = Side::Left;

    rig.state.dispatch(Command::BookmarkMenu);
    rig.state.dispatch(Command::BookmarkAdd);

    assert_eq!(
        rig.state.settings.bookmarks.paths,
        vec!["sftp://bob@srv/home/bob".to_string()]
    );
}

/// F41.17 "Insert"'s own duplicate rule: inserting the same remote folder
/// twice adds nothing a second time - `BookmarkSettings::add`'s
/// `same_url_folder` comparison (T202) recognises it as the same bookmark.
#[test]
fn f41_17_insert_in_a_remote_panel_twice_adds_only_one_bookmark() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.active = Side::Left;

    rig.state.dispatch(Command::BookmarkMenu);
    rig.state.dispatch(Command::BookmarkAdd);
    rig.state.dispatch(Command::BookmarkAdd);

    assert_eq!(
        rig.state.settings.bookmarks.paths,
        vec!["sftp://bob@srv/home/bob".to_string()]
    );
}

// ---- T202 independent tester pass: new scenarios beyond the programmer's -
// ---- and the two code-review rounds' own tests ----------------------------

/// F43.2 step 2/F41.15: marked mode's remote refusal reads only the ACTIVE
/// panel (Q243) - the INACTIVE panel being remote must never trigger
/// `COMPARE_REMOTE_ERROR`. This is the mirror image of
/// `f41_15_compare_marked_mode_refuses_a_remote_active_panel` above (which
/// pins the active-remote case): here the right panel is remote and
/// inactive, the left panel is local and active with 2 marked files, and the
/// compare must proceed normally, right through to a real `Compare` window.
#[test]
fn f41_15_compare_marked_mode_with_an_inactive_remote_panel_does_not_refuse() {
    let mut rig = rig();
    connected(&mut rig, Side::Right);
    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("a.txt"), b"same bytes").expect("write a.txt");
    std::fs::write(left_dir.path().join("b.txt"), b"same bytes").expect("write b.txt");
    rig.state.left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    mark_row(&mut rig.state.left, "a.txt");
    mark_row(&mut rig.state.left, "b.txt");
    rig.state.active = Side::Left;

    rig.state.dispatch(Command::Compare);

    assert_eq!(
        rig.state.dialog, None,
        "the inactive (right) panel's remote-ness must never refuse a \
         marked-mode compare whose active panel is local"
    );
    assert_eq!(
        rig.state.compares.len(),
        1,
        "the compare must actually open, not just avoid the error"
    );
}

/// The same point from the opposite side: the active panel is remote and the
/// INACTIVE one is local - marked mode must still refuse, because it is the
/// active panel's own remoteness that matters, not "is either panel remote"
/// (cursor mode's own rule, which `f41_15_compare_refuses_a_remote_cursor_
/// file_on_the_left/right` above already covers). This nails down the
/// asymmetry the task calls out: marked mode checks ONLY the active side.
#[test]
fn f41_15_compare_marked_mode_with_an_inactive_local_panel_still_refuses_a_remote_active_one() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    mark_row(&mut rig.state.left, "notes.txt");
    mark_row(&mut rig.state.left, "photo.jpg");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("c.txt"), b"x").expect("write c.txt");
    rig.state.right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    rig.state.active = Side::Left;

    rig.state.dispatch(Command::Compare);

    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, COMPARE_REMOTE_ERROR),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
    assert!(rig.state.compares.is_empty());
}

/// F41.15 "F35"/Q243: with the remote source panel NOT active, the fallback
/// to `loc.shown()` must be a pure text read - it must never itself open a
/// background connection check or reconnect. `remote_sync_text` only reads
/// `self.active`/`loc.shown()` when the source isn't active, so the already-
/// open session for `bob@srv` must be reused with zero extra `connect`
/// calls, both for the first dispatch and for a second, repeated one (the
/// fallback text must also be stable/idempotent, not drift on repeat calls).
#[test]
fn f41_15_sync_panel_path_inactive_source_fallback_never_reconnects_and_is_idempotent() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    assert_eq!(rig.connector.connects().len(), 1, "sanity");
    // A cursor on a subfolder, which an ACTIVE source would resolve into -
    // since left is not active here, this must be ignored.
    focus_row(&mut rig.state.left, "docs");
    rig.state.active = Side::Right;

    rig.state.dispatch(Command::SyncPanelPath(Side::Right));
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the source's own current folder, not its cursor's subfolder"
    );
    assert_eq!(
        rig.connector.connects().len(),
        1,
        "the fallback's `loc.shown()` text must never open a fresh \
         connection - the already-open session is reused"
    );

    // Repeating the exact same command must give the exact same, stable
    // text, and still no extra connect.
    rig.state.dispatch(Command::SyncPanelPath(Side::Right));
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert_eq!(
        rig.connector.connects().len(),
        1,
        "a second, repeated SyncPanelPath must not reconnect either"
    );
}

/// F41.17 "Insert"'s duplicate rule exercised through the real Insert flow
/// twice, with the SECOND comparison hitting a trailing-slash difference
/// specifically (the task's own scenario 4): the first Insert stores the
/// canonical, slash-less shown URL; the bookmark entry is then rewritten (as
/// if it had been saved with a trailing slash, e.g. by an older format or a
/// manual edit of the settings file) to carry one, and a second Insert for
/// the exact same folder must still be recognised as the same bookmark -
/// `BookmarkSettings::add`'s `same_url_folder` comparison folds the trailing
/// slash away (F41.1's own grammar), so no second entry is created and the
/// stored (slashed) spelling is left untouched (F24.5/Q101's "the list keeps
/// only the first entry's own spelling").
#[test]
fn f41_17_insert_recognises_a_trailing_slash_variant_as_the_same_bookmark() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.active = Side::Left;

    rig.state.dispatch(Command::BookmarkMenu);
    rig.state.dispatch(Command::BookmarkAdd);
    assert_eq!(
        rig.state.settings.bookmarks.paths,
        vec!["sftp://bob@srv/home/bob".to_string()],
        "sanity: the first Insert stores the canonical, slash-less URL"
    );

    // Simulate the stored entry having a trailing slash - never produced by
    // Insert itself for a non-root folder, but a legitimate same-folder
    // spelling per F41.1's grammar.
    rig.state.settings.bookmarks.paths[0] = "sftp://bob@srv/home/bob/".to_string();

    rig.state.dispatch(Command::BookmarkAdd);

    assert_eq!(
        rig.state.settings.bookmarks.paths,
        vec!["sftp://bob@srv/home/bob/".to_string()],
        "the second Insert must be recognised as the same folder (trailing \
         slash ignored) and must not add a second entry or rewrite the \
         stored spelling"
    );
}

/// F41.15 "F21 command line", the symmetric case: the RIGHT panel is remote
/// and active (the programmer's own test, `f41_15_terminal_folder_is_the_
/// windows_folder_for_a_remote_panel`, only ever exercises the left side) -
/// `windows_folder()` must be used for the right side too, with the exact
/// same cwd value, not something derived from which side is remote.
#[test]
fn f41_15_terminal_folder_is_the_windows_folder_for_a_remote_panel_on_the_right() {
    let mut rig = rig();
    connected(&mut rig, Side::Right);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    rig.state.command_line = "dir".to_string();
    rig.state.run_command_line(Side::Right);

    let expected_cwd = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir".to_string()),
            cwd: expected_cwd,
        }]
    );
}

/// F41.15 "F21 command line", with BOTH panels remote: the left panel's own
/// remoteness must decide the left command's cwd, regardless of the right
/// panel also being remote - `run_command_line`'s `windows_folder()` branch
/// is keyed on `self.panel(side).remote`, never on "any panel is remote".
#[test]
fn f41_15_terminal_folder_is_the_windows_folder_with_both_panels_remote() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    connected(&mut rig, Side::Right);
    let requests = Rc::new(RefCell::new(Vec::new()));
    rig.state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
        result: Ok(()),
    });

    rig.state.command_line = "dir".to_string();
    rig.state.run_command_line(Side::Left);

    let expected_cwd = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    assert_eq!(
        *requests.borrow(),
        vec![LaunchRequest::Program {
            program: comspec(),
            args: LaunchArgs::Raw("/K dir".to_string()),
            cwd: expected_cwd,
        }]
    );
}

/// The task's own regression scenario (review MAJOR 2, T202 round 1)
/// combined with a trailing-slash-sensitive consumer: `CopyCurrentPath` on
/// `[..]` at the remote root copies `sftp://bob@srv/` WITH its trailing `/`
/// (already pinned by `f41_15_copy_current_path_on_dotdot_at_the_remote_
/// root_keeps_the_trailing_slash` above); this test feeds that exact copied
/// text back into `open_typed_path` as if pasted into the other panel's path
/// field, and checks it round-trips to the real root - no `[..]` row, and
/// not a double-slash or home-relative misparse a careless consumer could
/// produce from a trailing slash.
#[test]
fn f41_15_copy_current_path_root_text_round_trips_through_open_typed_path() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    rig.state.dispatch(Command::GoUp);
    await_next(&mut rig);
    focus_row(&mut rig.state.left, "..");

    rig.state.dispatch(Command::CopyCurrentPath);
    let copied = rig
        .state
        .pending_clipboard_text
        .clone()
        .expect("CopyCurrentPath must set the clipboard text");
    assert_eq!(copied, "sftp://bob@srv/");

    rig.state
        .open_typed_path(Side::Right, &copied)
        .expect("the copied root URL must still parse as a valid target");
    await_next(&mut rig);

    assert_eq!(rig.state.right.path, PathBuf::from("sftp://bob@srv/"));
    assert_eq!(
        names_of(&rig.state, Side::Right),
        vec!["etc", "home"],
        "the real root listing, with no `[..]` row"
    );
}

/// The same round-trip, for a plain (non-root) directory row's copied URL -
/// `CopyCurrentPath` on `docs` copies `sftp://bob@srv/home/bob/docs` (no
/// trailing slash), and pasting that back in must land on the exact same
/// folder, not its parent or some re-resolved relative path.
#[test]
fn f41_15_copy_current_path_directory_text_round_trips_through_open_typed_path() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    focus_row(&mut rig.state.left, "docs");

    rig.state.dispatch(Command::CopyCurrentPath);
    let copied = rig
        .state
        .pending_clipboard_text
        .clone()
        .expect("CopyCurrentPath must set the clipboard text");
    assert_eq!(copied, "sftp://bob@srv/home/bob/docs");

    rig.state
        .open_typed_path(Side::Right, &copied)
        .expect("the copied URL must still parse as a valid target");
    await_next(&mut rig);

    assert_eq!(
        rig.state.right.path,
        PathBuf::from("sftp://bob@srv/home/bob/docs")
    );
    assert_eq!(names_of(&rig.state, Side::Right), vec!["..", "a.txt"]);
}

// ---- T206 (5.21 "Exit"): disconnect_all also closes remote sessions ------

/// T206: `disconnect_all` closes every open remote session once
/// (`Sessions::close_all` plus `RemoteFs::close` on each, on the same
/// helper thread as the SMB disconnects) and shuts the connector down.
/// `rig()`'s own `srv_fs`/`connector`, reached through the ordinary
/// `connected` helper, are reused here - nothing in this test needs to
/// control exactly how many calls happen before the close, unlike the
/// blocking test below.
#[test]
fn disconnect_all_closes_every_open_remote_session_once_and_shuts_the_connector_down() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    assert_eq!(
        rig.srv_fs
            .calls()
            .iter()
            .filter(|c| **c == Call::Close)
            .count(),
        0,
        "nothing has closed the session yet"
    );

    rig.state.disconnect_all(Duration::from_secs(2));

    assert_eq!(
        rig.srv_fs
            .calls()
            .iter()
            .filter(|c| **c == Call::Close)
            .count(),
        1,
        "disconnect_all must close the session exactly once"
    );
    assert_eq!(
        rig.connector.shutdowns().len(),
        1,
        "disconnect_all must shut the connector down exactly once"
    );

    // The session is really gone, not merely `close`d while still cached:
    // the very next open reconnects instead of reusing it.
    let connects_before = rig.connector.connects().len();
    rig.state
        .open_typed_path(Side::Right, "sftp://bob:pw@srv")
        .expect("ok");
    await_next(&mut rig);
    assert_eq!(
        rig.connector.connects().len(),
        connects_before + 1,
        "a session disconnect_all closed must be reconnected, not reused"
    );
}

/// T206: "returns within the budget plus 200 ms" even when a remote
/// session's own `close` blocks - mirrors `tests/app.rs`'s identical rule
/// for `net_backend.disconnect` (F23.10/T72,
/// `disconnect_all_returns_within_the_budget_even_when_disconnect_blocks`).
/// A bespoke, gated server (not `rig()`'s) is used so this test can be sure
/// of exactly how many calls happen before the close it then lets block
/// forever: a plain `Home` open makes exactly three
/// (`remote::worker::open`/`resolve_listing`: `fs.home`, `fs.stat`,
/// `fs.list`), so exactly three gate tokens are sent up front; `tx` is then
/// kept alive (never sent to again, never dropped, until the test function
/// itself returns) so the next gated call - `close`, from `disconnect_all`
/// below - blocks on its own `recv` for as long as this test keeps running
/// (`LocalDirFs::with_gate`'s own "shared gate" idiom, also used by
/// `ui/mod.rs`'s `FakeNet` and `fs/volume.rs`'s own fakes).
#[test]
fn disconnect_all_returns_within_the_budget_even_when_a_remote_sessions_close_blocks() {
    let root = tempfile::tempdir().expect("tempdir");
    let (tx, rx) = mpsc::channel::<()>();
    tx.send(()).expect("send");
    tx.send(()).expect("send");
    tx.send(()).expect("send");
    let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()).with_gate(rx));

    let connector = Arc::new(FakeConnector::new());
    let key = Endpoint {
        scheme: Scheme::Sftp,
        host: "blocky".to_string(),
        port: 22,
    };
    connector.add_server(key, fs.clone(), RemotePath::root());

    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    state.remote_connector = connector.clone();
    state.known_hosts = KnownHosts::default();

    state
        .open_typed_path(Side::Left, "sftp://blocky")
        .expect("ok");
    let deadline = Instant::now() + Duration::from_secs(10);
    while repaints.load(Ordering::SeqCst) < 1 {
        assert!(
            Instant::now() < deadline,
            "the worker did not send a result"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    state.poll_net(Instant::now());
    assert_eq!(
        state.dialog, None,
        "the open should have succeeded with no dialog"
    );
    // The three pre-loaded tokens must be exactly spent by the open above -
    // otherwise a spare one would let `close` through below without
    // actually proving anything (reviewer finding 1).
    assert_eq!(
        fs.calls().len(),
        3,
        "the open must have consumed exactly the three pre-loaded gate tokens"
    );

    let budget = Duration::from_millis(200);
    let start = Instant::now();
    state.disconnect_all(budget);
    let elapsed = start.elapsed();

    assert!(
        elapsed < budget + Duration::from_millis(200),
        "disconnect_all must return within the budget plus 200ms even when a \
         remote session's close blocks, took {elapsed:?}"
    );
    // `close` must have actually been reached and then genuinely stuck
    // behind the now-empty gate - never recorded - rather than this test
    // passing merely because nothing tried to close the session at all
    // (reviewer finding 1).
    assert!(
        !fs.calls().contains(&Call::Close),
        "close must still be blocked on the gate, not have completed"
    );
    // `remote_connector.shutdown` must still run, with whatever budget is
    // left after the (timed-out) wait above - here, almost none, since the
    // helper thread never signalled completion (reviewer finding 2).
    let shutdowns = connector.shutdowns();
    assert_eq!(
        shutdowns.len(),
        1,
        "disconnect_all must shut the connector down exactly once, even when \
         the session-closing thread it waited for never finished"
    );
    assert!(
        shutdowns[0] <= budget,
        "the connector's shutdown budget must never exceed the original budget, \
         got {:?}",
        shutdowns[0]
    );
    drop(tx);
}

/// T206: `AppState::new`/`new_with_repaint` default `remote_connector` to
/// `NoRemoteConnector` - only `main.rs` installs the real
/// `SystemRemoteConnector` - so an app with no override at all refuses
/// every server, and that refusal's exact text reaches the ordinary F41.8
/// Error dialog (`connect_error_message`'s `other` arm,
/// `AppState::apply_remote_result`).
#[test]
fn new_with_repaint_defaults_to_no_remote_connector_whose_error_text_is_shown() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );

    state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("a URL always succeeds synchronously (it only ever starts a job)");
    let deadline = Instant::now() + Duration::from_secs(10);
    while repaints.load(Ordering::SeqCst) < 1 {
        assert!(
            Instant::now() < deadline,
            "the worker did not send a result"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    state.poll_net(Instant::now());

    let server = ServerKey {
        scheme: Scheme::Sftp,
        user: String::new(),
        host: "srv".to_string(),
        host_shown: "srv".to_string(),
        port: 22,
    };
    let expected = connect_error_message(
        &ConnectError::Other(
            "Remote servers are disabled in this build (no remote connector configured)."
                .to_string(),
        ),
        &server,
    );
    assert_eq!(state.dialog, Some(Dialog::Error { message: expected }));
}

// ---- F41.17/F41.18 (Q229/Q230, task T208): saved passwords in the bookmark
// popup, with `MemorySecretStore` - never the real Windows Credential
// Manager (that is T209's own, manual, explicit-permission-only scope). ----

/// Connects `rig`'s left panel to `srv` and signs in as `bob`/`password`
/// end to end - the new host key is trusted, then F41.5's credentials
/// dialog is answered - leaving `remote_credentials` populated for `bob`
/// exactly the way a real interactive sign-in would, which every F41.17
/// Ctrl+P test below needs before it can save that session's own password.
/// Three worker results land in total: the host-key check, then the
/// credentials dialog's own successful retry.
fn sign_in_as_bob(rig: &mut Rig, password: &str) {
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("a URL always succeeds synchronously");
    await_result(rig, 1);
    assert!(
        matches!(
            rig.state.dialog,
            Some(Dialog::HostKey {
                kind: HostKeyPrompt::New(_),
                ..
            })
        ),
        "expected the Unknown server dialog, got {:?}",
        rig.state.dialog
    );
    rig.state.confirm_dialog();
    await_result(rig, 2);
    match &mut rig.state.dialog {
        Some(Dialog::RemoteCredentials {
            user, password: pw, ..
        }) => {
            *user = "bob".to_string();
            *pw = password.to_string();
        }
        other => panic!("expected the credentials dialog, got {other:?}"),
    }
    rig.state.confirm_dialog();
    await_result(rig, 3);
    assert_eq!(
        rig.state.dialog, None,
        "signing in as bob/{password} should have succeeded"
    );
}

/// Opens the bookmark popup on the left panel and presses Insert, bookmarking
/// whatever folder the panel is currently showing (F24.5) - the common setup
/// every F41.17 Ctrl+P test below needs before it has a highlighted
/// bookmark to press Ctrl+P on.
fn add_current_bookmark(rig: &mut Rig) {
    rig.state.dispatch(Command::BookmarkMenu);
    rig.state.dispatch(Command::BookmarkAdd);
}

/// The open bookmark popup's own error line, or `None` either when there is
/// none or when no popup is open at all.
fn bookmark_error(rig: &Rig) -> Option<String> {
    rig.state
        .bookmark_menu
        .as_ref()
        .and_then(|m| m.error.clone())
}

/// A `SecretStore` that reports `supported() == true` but fails every write
/// with a fixed reason - never installed except by the one test below that
/// needs F41.17's exact "store failure" wording.
#[derive(Debug, Default)]
struct FailingSecretStore;

impl SecretStore for FailingSecretStore {
    fn supported(&self) -> bool {
        true
    }
    fn list(&self) -> Result<Vec<ServerKey>, String> {
        Ok(Vec::new())
    }
    fn get(&self, _key: &ServerKey) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn put(&self, _key: &ServerKey, _password: &str) -> Result<(), String> {
        Err("disk full".to_string())
    }
    fn remove(&self, _key: &ServerKey) -> Result<(), String> {
        Err("disk full".to_string())
    }
}

/// F41.17's first Ctrl+P case: no password saved yet, but session
/// credentials exist for that server and user - the password is saved, the
/// popup's error line stays `None`, and `saved_password_keys` (the
/// " · password saved" marker's own cache) gains the key. Pressing Ctrl+P
/// again (F41.17's second case) removes it.
#[test]
fn ctrl_p_saves_then_removes_the_password_for_an_authenticated_bookmark() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, "pw");
    add_current_bookmark(&mut rig);
    let key = server_key("bob");

    assert!(!rig.state.saved_password_keys().contains(&key));
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert!(rig.state.saved_password_keys().contains(&key));
    assert_eq!(rig.state.secrets.get(&key), Ok(Some("pw".to_string())));

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert!(!rig.state.saved_password_keys().contains(&key));
    assert_eq!(rig.state.secrets.get(&key), Ok(None));
}

/// F41.17's third case: no session credentials for that bookmark's server
/// and user - the exact "connect first" wording, and nothing saved.
#[test]
fn ctrl_p_with_no_session_credentials_shows_the_connect_first_message_and_saves_nothing() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://bob@srv/home/bob".to_string());
    rig.state.dispatch(Command::BookmarkMenu);

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some(
            "Connect to sftp://bob@srv once in this session first, then press Ctrl+P to save \
             its password."
                .to_string()
        )
    );
    assert!(rig.state.saved_password_keys().is_empty());
}

/// Review round 3, MINOR 2: a bookmark with no user at all in its own text
/// (never written by Insert itself - only reachable via a hand-edited
/// bookmarks list) must behave consistently across all three places that
/// care about its password: Ctrl+P never saves anything for it, even with
/// an authenticated session already open to that same server under a
/// different, real user - the round 2 fix that let Ctrl+P fall back to
/// that remembered user broke exactly this consistency (the save would
/// have succeeded under the resolved user, while the " · password saved"
/// marker and Delete's own cleanup both still looked for the never-
/// resolved, empty-user key), so round 3 removed that fallback again.
/// Delete's own cleanup afterwards must still be a clean no-op.
#[test]
fn ctrl_p_on_a_userless_bookmark_never_saves_even_with_an_authenticated_session_to_that_server() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, "pw");
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://srv/home/bob".to_string());
    rig.state.dispatch(Command::BookmarkMenu);

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some(
            "Connect to sftp://srv once in this session first, then press Ctrl+P to save its \
             password."
                .to_string()
        ),
        "no user in the bookmark's own text must never match bob's own \
         remembered session, even though it is open to the same server"
    );
    assert!(rig.state.saved_password_keys().is_empty());

    rig.state.dispatch(Command::BookmarkRemove);
    assert!(rig.state.settings.bookmarks.paths.is_empty());
    assert!(rig.state.saved_password_keys().is_empty());
}

/// Independent acceptance test (task T208, reviewer item 2): a userless
/// bookmark's Ctrl+P refusal must stay independent of a DIFFERENT bookmark
/// to the exact same server that DOES have a user, and that bookmark's own
/// saved password - `bookmark_password_key`'s identity (scheme, user, host,
/// port) keeps the two entirely separate even though both name the same
/// host and port, and even though they are two rows in the very same
/// popup. Neither direction may leak into the other: saving bob's own
/// password must not make the userless bookmark look saved, and the
/// userless bookmark's repeated refusal must not disturb bob's own saved
/// password.
#[test]
fn ctrl_p_on_a_userless_bookmark_does_not_interfere_with_a_different_bookmarks_own_saved_password()
{
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, "pw");
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://srv/home/bob".to_string()); // index 0: no user
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://bob@srv/home/bob".to_string()); // index 1: bob
    rig.state.dispatch(Command::BookmarkMenu);
    // `toggle_bookmark_menu` highlights the active panel's own current
    // path when it matches a bookmark - which it does here (bob's own
    // sign-in left the panel at bookmark 1's exact path) - so force the
    // start back to bookmark 0 explicitly rather than assume it.
    rig.state.dispatch(Command::BookmarkHome);
    assert_eq!(
        highlighted(&rig),
        0,
        "sanity: the userless bookmark is highlighted"
    );

    let connect_first_for_userless = "Connect to sftp://srv once in this session first, then \
                                       press Ctrl+P to save its password."
        .to_string();

    // Ctrl+P on the userless bookmark (index 0) refuses, even with bob's
    // own session already authenticated to this exact server.
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some(connect_first_for_userless.clone())
    );
    assert!(rig.state.saved_password_keys().is_empty());

    // Move to the bookmark that DOES have a user, and save its password.
    rig.state.dispatch(Command::BookmarkDown);
    assert_eq!(highlighted(&rig), 1);
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    let bob_key = server_key("bob");
    assert!(rig.state.saved_password_keys().contains(&bob_key));

    let userless_key = ServerKey {
        scheme: Scheme::Sftp,
        user: String::new(),
        host: "srv".to_string(),
        host_shown: "srv".to_string(),
        port: 22,
    };
    assert!(
        !rig.state.saved_password_keys().contains(&userless_key),
        "saving bob's own password must never also mark the userless bookmark as saved"
    );
    assert_eq!(rig.state.secrets.get(&userless_key), Ok(None));

    // Back to the userless bookmark: it must still refuse exactly as
    // before, unaffected by bob's own password now being saved right next
    // to it in the very same popup.
    rig.state.dispatch(Command::BookmarkUp);
    assert_eq!(highlighted(&rig), 0);
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some(connect_first_for_userless),
        "the userless bookmark must keep refusing even once a different \
         bookmark's password is saved"
    );
    assert!(
        rig.state.saved_password_keys().contains(&bob_key),
        "the repeated refusal on the userless bookmark must not have \
         disturbed bob's own saved password"
    );
    assert_eq!(
        rig.state.secrets.get(&bob_key),
        Ok(Some("pw".to_string())),
        "bob's own saved password must still be exactly what was saved"
    );
}

/// The open bookmark popup's own highlighted index, or panics if no popup
/// is open - a thin accessor `BookmarkDown`/`BookmarkUp` round trips below
/// need, mirroring `bookmark_error`'s own shape.
fn highlighted(rig: &Rig) -> usize {
    rig.state
        .bookmark_menu
        .as_ref()
        .expect("the bookmark popup should be open")
        .highlighted
}

/// Independent acceptance test (task T208, reviewer item 3): Q230's "two
/// bookmarks on the same server share it" cuts both ways - pressing Ctrl+P
/// on EITHER of two bookmarks that share the same scheme/user/host/port
/// toggles the one shared password, never a second, independent one. Here
/// the save happens via bookmark 0, and the very next Ctrl+P - on bookmark
/// 1, which was never itself used to save anything - immediately finds the
/// password already saved (per [`bookmark_password_key`]'s shared identity)
/// and removes it, exactly as pressing Ctrl+P twice on the SAME bookmark
/// would (the first case in `ctrl_p_saves_then_removes_the_password_for_an_
/// authenticated_bookmark` above) - proving the toggle state lives on the
/// key, not on which row happened to be highlighted.
#[test]
fn ctrl_p_on_either_of_two_bookmarks_sharing_a_server_and_user_toggles_the_same_password() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, "pw");
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://bob@srv/home/bob".to_string()); // index 0
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://bob@srv/etc".to_string()); // index 1: same server/user
    rig.state.dispatch(Command::BookmarkMenu);
    assert_eq!(highlighted(&rig), 0);
    let key = server_key("bob");

    // Save via bookmark 0.
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert!(rig.state.saved_password_keys().contains(&key));

    // Move to bookmark 1 - never itself pressed Ctrl+P before now - and
    // press Ctrl+P there. Because the key is shared, this must REMOVE the
    // password bookmark 0 just saved, not attempt a fresh, independent
    // save (which would need session credentials it still has, so a save
    // attempt would not error either - only the resulting state, "removed"
    // rather than "saved twice", distinguishes the two).
    rig.state.dispatch(Command::BookmarkDown);
    assert_eq!(highlighted(&rig), 1);
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert!(
        !rig.state.saved_password_keys().contains(&key),
        "Ctrl+P on the second bookmark must have found the password \
         already saved (sharing bookmark 0's own key) and removed it"
    );
    assert_eq!(rig.state.secrets.get(&key), Ok(None));
}

/// F41.17's fourth case: a local bookmark - the exact scheme-restriction
/// wording, and nothing saved.
#[test]
fn ctrl_p_on_a_local_bookmark_shows_the_scheme_restriction_message() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    rig.state
        .settings
        .bookmarks
        .paths
        .push(r"D:\Projects".to_string());
    rig.state.dispatch(Command::BookmarkMenu);

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some("Passwords can only be saved for sftp://, scp:// and ftps:// bookmarks.".to_string())
    );
    assert!(rig.state.saved_password_keys().is_empty());
}

/// F41.22: with no store installed at all (`AppState::new`'s default,
/// `NoSecretStore`, left untouched here), F41.17's Ctrl+P shows the exact
/// "not supported" wording, even for an otherwise-eligible, authenticated
/// remote bookmark - checked before the store is ever actually reached.
#[test]
fn ctrl_p_with_no_secret_store_installed_shows_the_unsupported_message() {
    let mut rig = rig();
    sign_in_as_bob(&mut rig, "pw");
    add_current_bookmark(&mut rig);

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), Some(UNSUPPORTED_MESSAGE.to_string()));
    assert!(rig.state.saved_password_keys().is_empty());
}

/// F41.17's store-failure wording, exact for both a save and a remove.
#[test]
fn ctrl_p_store_failures_show_the_exact_save_and_remove_error_texts() {
    let mut rig = rig();
    sign_in_as_bob(&mut rig, "pw");
    add_current_bookmark(&mut rig);
    let key = server_key("bob");

    rig.state.secrets = Arc::new(FailingSecretStore);
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some("The password could not be saved: disk full".to_string())
    );
    assert!(!rig.state.saved_password_keys().contains(&key));

    // A real save with a working store, so the cache actually has the key -
    // then swap in the failing store again to exercise the "removed"
    // wording. A failed removal must leave the cache untouched.
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert!(rig.state.saved_password_keys().contains(&key));

    rig.state.secrets = Arc::new(FailingSecretStore);
    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(
        bookmark_error(&rig),
        Some("The password could not be removed: disk full".to_string())
    );
    assert!(rig.state.saved_password_keys().contains(&key));
}

/// F41.17: Insert (F24.5) never saves a password, even for an authenticated
/// remote bookmark.
#[test]
fn insert_never_saves_a_password() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, "pw");
    add_current_bookmark(&mut rig);

    assert!(rig.state.saved_password_keys().is_empty());
    assert_eq!(rig.state.secrets.list(), Ok(Vec::new()));
}

/// F24.6/F41.17: Delete removes a bookmark's saved password too, but only
/// once no other bookmark still names the same scheme/user/host/port.
#[test]
fn delete_removes_the_saved_password_only_when_no_other_bookmark_shares_it() {
    let mut rig = rig();
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, "pw");
    add_current_bookmark(&mut rig); // bookmark 0: sftp://bob@srv/home/bob
                                    // A second bookmark for the exact same server/user/port, only the path
                                    // differs - `bookmark_password_key` ignores the path entirely.
    rig.state
        .settings
        .bookmarks
        .paths
        .push("sftp://bob@srv/etc".to_string());
    let key = server_key("bob");

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert!(rig.state.saved_password_keys().contains(&key));

    // Delete bookmark 0 - bookmark 1 still names the same server, so the
    // password must survive.
    rig.state.dispatch(Command::BookmarkRemove);
    assert_eq!(
        rig.state.settings.bookmarks.paths,
        vec!["sftp://bob@srv/etc".to_string()]
    );
    assert!(
        rig.state.saved_password_keys().contains(&key),
        "the password must survive while another bookmark still names the same server"
    );
    assert_eq!(rig.state.secrets.get(&key), Ok(Some("pw".to_string())));

    // Delete the last bookmark naming that server - now the password goes
    // too.
    rig.state.dispatch(Command::BookmarkRemove);
    assert!(rig.state.settings.bookmarks.paths.is_empty());
    assert!(!rig.state.saved_password_keys().contains(&key));
    assert_eq!(rig.state.secrets.get(&key), Ok(None));
}

/// F41.5 step 3/F41.17: a saved password is used for a fresh connection to
/// that scheme/user/host/port, with no credentials dialog at all - only the
/// F41.4 host-key dialog, exactly as a brand-new server's first connection
/// always has one, regardless of any saved password.
#[test]
fn a_saved_password_signs_in_without_ever_opening_the_credentials_dialog() {
    let mut rig = rig();
    let secrets = Arc::new(MemorySecretStore::new());
    secrets
        .put(&server_key("bob"), "pw")
        .expect("pre-seed the saved password");
    rig.state.secrets = secrets;

    rig.state
        .open_typed_path(Side::Left, "sftp://bob@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert!(matches!(
        rig.state.dialog,
        Some(Dialog::HostKey {
            kind: HostKeyPrompt::New(_),
            ..
        })
    ));
    rig.state.confirm_dialog();
    await_result(&mut rig, 2);
    assert_eq!(
        rig.state.dialog, None,
        "a saved password must sign in without ever opening the credentials dialog, got {:?}",
        rig.state.dialog
    );
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
}

/// Independent acceptance test (task T208, reviewer item 5): the test above
/// proves a saved password signs in with no dialog, but the rig's own
/// fixed `bob_pw()` ("pw") is also the server's hard-coded default, so a
/// bug that quietly used some other hard-coded value instead of the real
/// saved one could still pass it by coincidence. Here the server is
/// reconfigured to require a long, distinctive password (never a value any
/// default or fallback in this codebase would guess), that exact value is
/// the ONLY thing pre-seeded into the store, and - with no credentials
/// typed in the URL and no session credentials either - the connection
/// succeeds with no dialog beyond F41.4's host-key one, and goes on to
/// list the real remote home folder, proving a genuine, working session
/// rather than merely "no dialog happened to appear".
#[test]
fn a_saved_password_is_used_exactly_as_saved_for_a_fresh_connection() {
    let mut rig = rig();
    let distinctive_password = "Zx9!-distinctive-not-the-rigs-default-pw";
    rig.connector.require_credentials(
        &srv(),
        Credentials {
            user: "bob".to_string(),
            password: distinctive_password.to_string(),
        },
    );
    let secrets = Arc::new(MemorySecretStore::new());
    secrets
        .put(&server_key("bob"), distinctive_password)
        .expect("pre-seed the exact saved password");
    rig.state.secrets = secrets;

    rig.state
        .open_typed_path(Side::Left, "sftp://bob@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    assert!(
        matches!(
            rig.state.dialog,
            Some(Dialog::HostKey {
                kind: HostKeyPrompt::New(_),
                ..
            })
        ),
        "expected only the host-key dialog, got {:?}",
        rig.state.dialog
    );
    rig.state.confirm_dialog();
    await_result(&mut rig, 2);
    assert_eq!(
        rig.state.dialog, None,
        "the exact saved password must sign in with no credentials dialog, got {:?}",
        rig.state.dialog
    );
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the connection must have actually landed in the real remote home folder"
    );
    assert_eq!(
        names_of(&rig.state, Side::Left),
        vec!["..", "docs", "notes.txt", "photo.jpg"],
        "the session must be a genuine, working connection that can list \
         the real remote folder, not merely one where no dialog happened \
         to appear"
    );
}

/// F41.17's last rule: if the server refuses a saved password, the
/// credentials dialog opens exactly as it would for any other
/// `AuthFailed` (F41.5), and the refused password is not auto-saved again -
/// nothing in this flow ever presses Ctrl+P.
#[test]
fn a_refused_saved_password_opens_the_credentials_dialog() {
    let mut rig = rig();
    let secrets = Arc::new(MemorySecretStore::new());
    let key = server_key("bob");
    secrets
        .put(&key, "wrong-password")
        .expect("pre-seed a saved password the server will refuse");
    rig.state.secrets = secrets;

    rig.state
        .open_typed_path(Side::Left, "sftp://bob@srv")
        .expect("ok");
    await_result(&mut rig, 1);
    rig.state.confirm_dialog();
    await_result(&mut rig, 2);
    match &rig.state.dialog {
        Some(Dialog::RemoteCredentials {
            user,
            password,
            error,
            ..
        }) => {
            assert_eq!(user, "bob");
            assert_eq!(password, "");
            assert_eq!(
                error.as_deref(),
                Some(connect_error_message(&ConnectError::AuthFailed, &key).as_str())
            );
        }
        other => panic!("expected Dialog::RemoteCredentials with an error, got {other:?}"),
    }
    assert!(
        rig.state.saved_password_keys().is_empty(),
        "a refused saved password must not be auto-saved"
    );

    // Review round 2, MINOR 4: the earlier assertion above proves nothing
    // by itself - `saved_password_keys()` was never seeded from the store
    // in the first place (`rig()` never calls `refresh_saved_password_keys`),
    // so it would read empty regardless of what the code does. Actually
    // typing the correct password and succeeding, then checking the STORE
    // itself (not the cache) still holds the ORIGINAL refused password,
    // is what actually proves "not auto-saved again": the only
    // `secrets.put` call site is `toggle_saved_password` (Ctrl+P), which
    // this flow never reaches.
    if let Some(Dialog::RemoteCredentials { password, .. }) = &mut rig.state.dialog {
        *password = "pw".to_string();
    }
    rig.state.confirm_dialog();
    await_result(&mut rig, 3);
    assert_eq!(
        rig.state.dialog, None,
        "the correct password, typed into the dialog, should have signed in"
    );
    assert_eq!(
        rig.state.secrets.get(&key),
        Ok(Some("wrong-password".to_string())),
        "the store's own saved password must stay exactly what was pre-seeded - \
         accepting a typed password in the dialog must never auto-save over it"
    );
}

/// F41.18: a saved password never reaches `settings.toml` - it goes through
/// `SecretStore` alone, never `Settings`/`BookmarkSettings`. A structural
/// check on the serialized TOML text itself, with a password distinct
/// enough (`sign_in_as_bob`'s usual fixed `"pw"` is too short to rule out a
/// coincidental match) that finding it anywhere in the text would be
/// unambiguous.
#[test]
fn settings_toml_never_contains_a_saved_password() {
    let mut rig = rig();
    let secret_password = "S3cr3t-Unique-Token-9f8e";
    rig.connector.require_credentials(
        &srv(),
        Credentials {
            user: "bob".to_string(),
            password: secret_password.to_string(),
        },
    );
    rig.state.secrets = Arc::new(MemorySecretStore::new());
    sign_in_as_bob(&mut rig, secret_password);
    add_current_bookmark(&mut rig);

    rig.state.dispatch(Command::BookmarkTogglePassword);
    assert_eq!(bookmark_error(&rig), None);
    assert_eq!(
        rig.state.secrets.get(&server_key("bob")),
        Ok(Some(secret_password.to_string()))
    );

    let toml = commander::settings::to_toml_string(&rig.state.settings);
    assert!(
        !toml.contains(secret_password),
        "settings.toml text must never contain a saved password, got:\n{toml}"
    );
    assert!(
        toml.contains("sftp://bob@srv/home/bob"),
        "the bookmark's own URL text (without a password) must still be saved, got:\n{toml}"
    );
}

// ---- T241 (F46): AppState::context_click on a remote panel ---------------

/// F46.10: a remote panel (F41) gets F46.2 (activate + cursor move) like any
/// other right-click, but no request is made - a remote file has no Windows
/// path the shell can parse. This is the real `rig()`/`connected()` seam
/// (T235's review required it, rather than only a local-panel stand-in), so
/// `AppState::context_click`'s `panel.remote.is_some()` check is proven
/// against a panel whose `remote` field a real F41 connection actually set.
#[test]
fn context_click_on_a_remote_panel_does_f46_2_but_makes_no_request() {
    let mut rig = rig();
    connected(&mut rig, Side::Left);
    assert!(
        rig.state.left.remote.is_some(),
        "sanity: a real F41 session"
    );
    let row = rig
        .state
        .left
        .entries
        .iter()
        .position(|e| e.name == "notes.txt")
        .expect("notes.txt listed");
    let cursor_before = rig.state.left.cursor;
    assert_ne!(
        cursor_before, row,
        "sanity: the cursor must actually move for the assertion below to prove F46.2 ran"
    );

    rig.state
        .context_click(Side::Left, ContextTarget::Row(row), false, (0.0, 0.0));

    assert_eq!(rig.state.left.cursor, row, "F46.2 still happens");
    assert_eq!(rig.state.active, Side::Left);
    assert!(rig.state.pending_context_menu.is_none());
}
