//! App-level F41 flows (task T197, DESIGN.md 5.21): `FakeConnector` over
//! `LocalDirFs` (the "Test seam"), driving `AppState` exactly as the real
//! UI would - `dispatch`, `open_typed_path`/`run_command_line`,
//! `confirm_dialog`/`cancel_dialog` and `poll_net` - with no `egui` and no
//! real network anywhere. These follow F41.24's own worked example as far
//! as T197's own scope goes: opening, listing, navigating, the host-key and
//! credentials dialogs (asserted as `AppState::dialog` values, never
//! rendered), the F23.9 timeout and supersession rules, a lost session's
//! lazy reconnect, and F41.17's command-history redaction. F5-F8/F3/F4 (the
//! transfer/view/edit flows) and F41.16's exit-time session close are later
//! tasks' own scope (T199-T201, and the exit wiring), so they are not here.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use commander::app::{AppState, Dialog, HostKeyPrompt, Side};
use commander::command::Command;
use commander::net::Credentials;
use commander::panel::PanelState;
use commander::remote::localdir::{Call, FakeConnector, LocalDirFs};
use commander::remote::{
    connect_error_message, parse_url, ConnectError, Endpoint, HostKeyInfo, KnownHosts, RemoteError,
    RemotePath, Scheme, ServerKey, Trust,
};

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

/// Waits (with a 10s deadline, never a fixed sleep) until the worker threads
/// have sent `count` results in total, then applies them with `poll_net`.
fn await_result(rig: &mut Rig, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.repaints.load(Ordering::SeqCst) < count {
        assert!(
            Instant::now() < deadline,
            "the worker did not send result {count}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    rig.state.poll_net(Instant::now());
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

/// `RemoteCheck` (F41.9's background stat) is only the job/pending plumbing
/// in this task - wiring it up to `Dialog::Transfer`'s `Checking the
/// target...` step is T199/T200's own job. Until then, `start_remote_check`
/// just runs the job and quietly drops its result: no panel status while
/// pending (unlike `Open`/`List`) and nothing shown once it lands.
#[test]
fn start_remote_check_runs_the_job_and_is_silently_dropped_for_now() {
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
        "T199/T200 will route this into Dialog::Transfer; for now it is dropped"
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

// ---- The two still-open T199/T200 caveats, documented precisely ----------

/// Documents (does not fix - this is explicitly T199/T200's own job per
/// DESIGN.md) the first open caveat: `start_remote_check` shares its
/// issuing side's ordinary pending slot, so starting a check silently
/// cancels whatever navigation was already pending there. Nothing errors,
/// nothing is shown - the superseded navigation's own result, once it
/// arrives, is just dropped as stale, exactly like a second real navigation
/// superseding a first one (`a_new_navigation_supersedes_a_still_pending_
/// one`), except the "navigation" that did the superseding here is a
/// check, which itself leaves no visible trace of having run either.
#[test]
fn remote_check_sharing_the_pending_slot_silently_cancels_a_pending_navigation() {
    let (mut rig, gate_tx) = rig_with_gate();
    let loc = rig.state.left.remote.clone().expect("left panel is remote");

    // A `List` of `/home`, gated on its own first call (`stat`) - genuinely
    // pending.
    rig.state.dispatch(Command::GoUp);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        Some("Reading sftp://bob@srv/home...")
    );

    // Starting a `RemoteCheck` on the same side silently cancels it - no
    // error, no message, the slot is simply replaced.
    rig.state.start_remote_check(Side::Left, loc);
    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "RemoteCheck's own pending is silent (Landing::Keep)"
    );

    // Releasing the gate lets both the superseded `List` and the `Check`
    // finish and send their results - in either order, neither changes
    // anything: the `List`'s result is stale (dropped by id), and
    // `Checked` is still silently dropped for now (T199/T200's own job).
    drop(gate_tx);
    await_result(&mut rig, 3);
    assert_eq!(
        rig.state.dialog, None,
        "the superseded navigation's own late result/error never surfaces"
    );
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the superseded GoUp never applied - the panel is exactly where it started"
    );
    assert_eq!(rig.state.pending_status(Side::Left), None);
}

/// Documents the second open caveat: `poll_net` returns immediately,
/// *before* even looking at `remote_rx`, whenever any dialog is open - so a
/// `RemoteCheck` started while a dialog is already open (as T199/T200's own
/// in-dialog check will be) never gets drained, and - this is the sharper
/// edge, beyond the DESIGN.md note's own wording - never times out either,
/// no matter how long the dialog stays open, because the F23.9 timeout
/// sweep at the bottom of `poll_net` is unreachable from the same early
/// return. The result sits in the channel, already computed, until the
/// dialog closes.
#[test]
fn poll_net_never_drains_or_times_out_a_check_while_a_dialog_is_open() {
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

    rig.state.show_error("blocking error".to_string());
    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: "blocking error".to_string(),
        })
    );

    rig.state.start_remote_check(Side::Left, loc);
    // Wait for the check's own worker to finish and repaint - *without*
    // calling `poll_net` yet, so its result is left sitting in `remote_rx`.
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.repaints.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < deadline, "the check never finished");
        std::thread::sleep(Duration::from_millis(1));
    }

    // Shrink the timeout to something the next `poll_net` call would
    // clearly have exceeded, were its own timeout sweep reachable at all.
    rig.state.net_timeout = Duration::from_millis(1);
    std::thread::sleep(Duration::from_millis(20));
    rig.state.poll_net(Instant::now());

    assert_eq!(
        rig.state.dialog,
        Some(Dialog::Error {
            message: "blocking error".to_string(),
        }),
        "the dialog is untouched - no timeout, no Checked result drained"
    );
    assert_eq!(
        rig.state.pending_status(Side::Left),
        None,
        "RemoteCheck's own pending is silent either way, so this alone \
         cannot tell `drained` apart from `not drained` - the dialog \
         staying exactly as it was is what proves it"
    );

    // Closing the dialog lets the very next `poll_net` call drain (and
    // silently drop) the already-buffered `Checked` result with no
    // timeout error appearing either, even though real time well past
    // `net_timeout` has now elapsed.
    rig.state.cancel_dialog();
    rig.state.poll_net(Instant::now());
    assert_eq!(
        rig.state.dialog, None,
        "once drained, Checked is still silently dropped (T199/T200's own job)"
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
