//! T269 (F51): `AppState`'s own side of the Connecting view - state
//! (`PendingNav`'s three new fields), the log channel, Cancel, late-result
//! disposal and the key guard (DESIGN.md 5.28, F51.1/F51.3-F51.8/F51.10).
//!
//! Driven the same way `tests/remote.rs` (T197) drives F41 flows:
//! `FakeConnector` over `LocalDirFs` (the "Test seam"), `AppState::
//! open_typed_path`/`dispatch`/`navigate`/`run_command_line`, and
//! `poll_net` - with `poll_net` itself driven by explicit `Instant`s built
//! from the moment a request started (F51.10), so no test here waits on a
//! real clock to reach the 300 ms/20 s boundaries. A `FakeConnector` with
//! `hold`/`release`/`set_uncancellable`/`was_unblocked` (T266) stands in
//! for a real SFTP/SCP/FTPS server; a small gated `NetBackend` (the
//! `HangingSmb` pattern from `tests/remote_t206_acceptance.rs`) stands in
//! for a real SMB share for the mount-disposal tests. No test opens a real
//! socket, resolves a real name, or shows a window.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use commander::app::{AppState, Dialog, JobMeta, Side};
use commander::command::Command;
use commander::connecting::{ConnectReporter, CONNECTING_VIEW_DELAY, MAX_LOG_LINES};
use commander::jobs::{JobEvent, JobOutcome, JobRun};
use commander::net::{
    parse_unc, timeout_message, Credentials, Mount, NetBackend, NetError, ShareName,
};
use commander::ops::OpKind;
use commander::panel::{Landing, PanelState};
use commander::remote::localdir::{Call, FakeConnector, LocalDirFs};
use commander::remote::{
    AuthInput, ConnectError, Endpoint, KnownHosts, RemoteConnector, RemoteError, RemoteFs,
    RemotePath, Scheme, ServerKey,
};

/// A small safety margin added on top of `CONNECTING_VIEW_DELAY` wherever a
/// test only needs the view definitely shown, not the exact 299/300 ms
/// boundary itself (`show_delay_at_the_299ms_300ms_boundary` is the one
/// test that checks that boundary precisely). `PendingNav::started` is
/// captured a little *after* the test's own `start = Instant::now()` (the
/// request still has to parse the URL, build a `ServerKey`, etc. first),
/// so comparing `poll_net` against `start + CONNECTING_VIEW_DELAY` alone
/// can land a little under `pending.started + CONNECTING_VIEW_DELAY` and
/// miss the latch by sheer bad luck - this margin comfortably covers that
/// gap without weakening what the boundary test itself checks.
const VIEW_SHOWN_MARGIN: Duration = Duration::from_millis(50);

/// `srv`'s `Endpoint` (SFTP, default port 22) - mirrors `tests/remote.rs`'s
/// own `srv()`.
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

/// A test rig: a `FakeConnector` server at `srv` whose home is `/home/bob`
/// (holding `notes.txt`, so `GoUp` then back has somewhere real to land,
/// `tests/remote.rs`'s own shape), a left panel and a right panel each in
/// their own local temp folder, both with two files (so a plain
/// `CursorDown`, or a real `ToggleMark`/`Delete`/`Copy` on a non-`..` row,
/// has somewhere to act on), a repaint counter, and every temp dir kept
/// alive for the rig's own lifetime.
struct Rig {
    state: AppState,
    repaints: Arc<AtomicUsize>,
    connector: Arc<FakeConnector>,
    srv_fs: Arc<LocalDirFs>,
    _dirs: Vec<tempfile::TempDir>,
}

fn rig() -> Rig {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("home").join("bob")).expect("mkdir -p");
    std::fs::write(
        root.path().join("home").join("bob").join("notes.txt"),
        b"hi",
    )
    .expect("write notes.txt");
    let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));

    let connector = Arc::new(FakeConnector::new());
    connector.add_server(
        srv(),
        fs.clone(),
        RemotePath::root().child("home").child("bob"),
    );

    let left_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("a.txt"), b"left").expect("write a.txt");
    std::fs::write(left_dir.path().join("b.txt"), b"left-b").expect("write b.txt");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(right_dir.path().join("a.txt"), b"right-a").expect("write a.txt");
    std::fs::write(right_dir.path().join("b.txt"), b"right-b").expect("write b.txt");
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
        srv_fs: fs,
        _dirs: vec![root, left_dir, right_dir],
    }
}

/// Waits (10s deadline, never a fixed sleep) until `repaints` reaches at
/// least `target`. Used only where the test cares about a connect *log
/// line* arriving (which calls repaint, F51.3), never about a background
/// result being applied (`await_result` below is for that).
fn wait_for_repaint(repaints: &AtomicUsize, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while repaints.load(Ordering::SeqCst) < target {
        assert!(
            Instant::now() < deadline,
            "the worker did not send a result"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits (10s deadline, never a fixed sleep) until `state` has actually
/// popped and applied `count` background results in total
/// (`AppState::results_applied`), calling `poll_net` on every spin. See
/// `AppState::results_applied`'s own doc comment for why this, and not a
/// plain repaint count, is the right thing to wait on here: F51.3's
/// connect-log lines also call repaint, well before a connecting request's
/// own final result.
fn await_result(state: &mut AppState, count: u64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while state.results_applied() < count {
        assert!(
            Instant::now() < deadline,
            "the worker did not send result {count}"
        );
        state.poll_net(Instant::now());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Polls `pred` (10s deadline, never a fixed sleep) until it is `true`,
/// calling `poll_net` on every spin: for a late, cancelled result's own
/// disposal (F51.5) - a disposed mount's `disconnect`, a disposed
/// session's `close` - the detached thread doing the actual work is
/// triggered *by* `poll_net` popping the result in the first place
/// (`AppState::dispose_cancelled_mount`/`apply_remote_result`), so this
/// must keep calling it, not just watch for the result's own side effect.
fn wait_until(state: &mut AppState, mut pred: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !pred() {
        assert!(Instant::now() < deadline, "{what}");
        state.poll_net(Instant::now());
        std::thread::sleep(Duration::from_millis(1));
    }
}

// ============================================================================
// 1. Show delay: the 299 ms/300 ms boundary (F51.1, F51.10).
// ============================================================================

#[test]
fn show_delay_at_the_299ms_300ms_boundary() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    // `before`/`after` bracket `pending.started` exactly (it is set
    // somewhere inside `open_typed_path`, between the two): every bound
    // below is derived straight from that bracket, with no arbitrary
    // fudge-factor margin added on top.
    let before = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("a URL always succeeds synchronously");
    let after = Instant::now();
    wait_for_repaint(&rig.repaints, 1);

    // `started >= before`, so `started + 300ms >= before + 299ms + 1ms`:
    // this is still strictly before the deadline.
    rig.state.poll_net(before + Duration::from_millis(299));
    assert!(
        rig.state.connecting_view(Side::Left).is_none(),
        "299 ms: the old listing still shows"
    );

    let repaint_after = rig
        .state
        .net_repaint_after(before + Duration::from_millis(100));
    match repaint_after {
        // remaining = started + 300ms - (before + 100ms)
        //           = (started - before) + 200ms <= (after - before) + 200ms.
        Some(d) => assert!(
            d <= Duration::from_millis(200) + (after - before),
            "net_repaint_after should fire within ~200ms, got {d:?}"
        ),
        None => panic!("net_repaint_after should schedule a repaint for the pending view"),
    }

    // `started <= after`, so `after + 300ms >= started + 300ms`: the view
    // is latched by then.
    rig.state.poll_net(after + CONNECTING_VIEW_DELAY);
    let view = rig
        .state
        .connecting_view(Side::Left)
        .expect("300 ms: the view is shown");
    assert_eq!(view.title, "Connecting to sftp://srv...");
    assert_eq!(view.lines[0].text, "Connecting to srv (fake)...");

    hold.release();
}

// ============================================================================
// 2. Cancel restores everything, including a deadline-polled background
//    Close (F51.4, F51.5, F51.9).
// ============================================================================

#[test]
fn cancel_restores_everything_including_a_deadline_polled_background_close() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    let before_path = rig.state.left.path.clone();
    let before_names: Vec<String> = rig
        .state
        .left
        .entries
        .iter()
        .map(|e| e.name.clone())
        .collect();
    let before_cursor = rig.state.left.cursor;
    let before_marks = rig.state.left.marked_files();

    assert!(rig.state.cancel_connect(Side::Left));
    assert!(rig.state.connecting_view(Side::Left).is_none());
    assert!(rig.state.pending_status(Side::Left).is_none());
    assert_eq!(rig.state.left.path, before_path);
    assert_eq!(
        rig.state
            .left
            .entries
            .iter()
            .map(|e| e.name.clone())
            .collect::<Vec<_>>(),
        before_names
    );
    assert_eq!(rig.state.left.cursor, before_cursor);
    assert_eq!(rig.state.left.marked_files(), before_marks);
    assert_eq!(rig.state.dialog, None);

    hold.release();
    let srv_fs = rig.srv_fs.clone();
    wait_until(
        &mut rig.state,
        || srv_fs.calls().contains(&Call::Close),
        "the late session's Close never arrived",
    );

    assert_eq!(rig.state.dialog, None);
    assert_eq!(rig.state.left.path, before_path);
    assert!(!rig.state.session_is_open(&server_key("bob")));
    assert_eq!(
        rig.connector.connects().len(),
        1,
        "nothing reconnected after the cancel"
    );
}

// ============================================================================
// 3. Cancel unblocks a cancellable fake quickly, with no release at all.
// ============================================================================

#[test]
fn cancel_unblocks_a_cancellable_fake_quickly_with_no_release() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    assert!(rig.state.cancel_connect(Side::Left));

    let deadline = Instant::now() + Duration::from_millis(500);
    while !rig.connector.was_unblocked(&srv()) {
        assert!(
            Instant::now() < deadline,
            "the cancellable fake was never unblocked"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(hold);
}

// ============================================================================
// 4. An uncancellable fake ignores Cancel until release, then a scripted
//    AuthFailed after release opens no dialog (F51.5/Q320).
// ============================================================================

#[test]
fn an_uncancellable_fake_ignores_cancel_until_release_then_opens_no_dialog() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    rig.connector.set_uncancellable(&srv(), true);
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    assert!(rig.state.cancel_connect(Side::Left));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !rig.connector.was_unblocked(&srv()),
        "uncancellable: cancel alone must not unblock it"
    );

    rig.connector
        .script_error(&srv(), Some(ConnectError::AuthFailed));
    hold.release();

    await_result(&mut rig.state, 1);
    assert_eq!(
        rig.state.dialog, None,
        "a late AuthFailed after Cancel must never open a dialog"
    );
}

// ============================================================================
// 5/6. SMB mount disposal on Cancel (F51.5).
// ============================================================================

struct GatedSmb {
    root: PathBuf,
    gate: Mutex<mpsc::Receiver<()>>,
    disconnects: Arc<AtomicUsize>,
}

impl NetBackend for GatedSmb {
    fn connect(&self, share: &ShareName, _creds: Option<&Credentials>) -> Result<Mount, NetError> {
        let _ = self.gate.lock().unwrap_or_else(|p| p.into_inner()).recv();
        Ok(Mount {
            share: share.clone(),
            local_root: self.root.clone(),
            owned: true,
        })
    }

    fn disconnect(&self, _mount: &Mount) {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
    }
}

fn smb_share() -> ShareName {
    ShareName {
        server: "srv".to_string(),
        share: "share".to_string(),
    }
}

/// An `AppState` with a `GatedSmb` backend (connect blocks until released),
/// a repaint counter, and a share root temp dir kept alive.
struct SmbRig {
    state: AppState,
    repaints: Arc<AtomicUsize>,
    disconnects: Arc<AtomicUsize>,
    gate_tx: mpsc::Sender<()>,
    _dirs: Vec<tempfile::TempDir>,
}

fn smb_rig() -> SmbRig {
    let root = tempfile::tempdir().expect("tempdir");
    let local_dir = tempfile::tempdir().expect("tempdir");
    let (gate_tx, gate_rx) = mpsc::channel();
    let disconnects = Arc::new(AtomicUsize::new(0));

    let left = PanelState::open(local_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(local_dir.path().to_path_buf()).expect("open right");
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let mut state = AppState::new_with_repaint(
        left,
        right,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    state.net_backend = Arc::new(GatedSmb {
        root: root.path().to_path_buf(),
        gate: Mutex::new(gate_rx),
        disconnects: disconnects.clone(),
    });

    SmbRig {
        state,
        repaints,
        disconnects,
        gate_tx,
        _dirs: vec![root, local_dir],
    }
}

#[test]
fn smb_cancel_disposes_an_app_owned_unrecorded_mount() {
    let mut rig = smb_rig();
    let unc = parse_unc(r"\\srv\share").expect("parses");
    let start = Instant::now();
    rig.state.start_open(Side::Left, unc, None, Landing::Top);
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    assert!(rig.state.cancel_connect(Side::Left));
    rig.gate_tx.send(()).expect("release the gated connect");

    let disconnects = rig.disconnects.clone();
    wait_until(
        &mut rig.state,
        || disconnects.load(Ordering::SeqCst) == 1,
        "the owned, unrecorded mount was never disconnected",
    );
    assert!(rig.state.mounts.by_share(&smb_share()).is_none());
}

#[test]
fn smb_cancel_records_a_mount_the_other_panel_already_has() {
    let mut rig = smb_rig();
    // The other panel already has a (not app-owned, from its own point of
    // view) mount recorded for this share.
    rig.state.mounts.add(Mount {
        share: smb_share(),
        local_root: PathBuf::from("."),
        owned: false,
    });

    let unc = parse_unc(r"\\srv\share").expect("parses");
    let start = Instant::now();
    rig.state.start_open(Side::Left, unc, None, Landing::Top);
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    assert!(rig.state.cancel_connect(Side::Left));
    rig.gate_tx.send(()).expect("release the gated connect");

    await_result(&mut rig.state, 1);
    assert_eq!(
        rig.disconnects.load(Ordering::SeqCst),
        0,
        "an already-recorded mount is never disconnected"
    );
    assert!(rig.state.mounts.by_share(&smb_share()).is_some());
}

/// F51.5 condition 3 ("neither panel has a pending `Open`/`List` on that
/// share") also has to hold when the *new* pending is on the very same side
/// that just got cancelled, not only the other panel (MINOR 4 fix-up):
/// cancel, then retry the same share on the same side right away, before
/// the first (cancelled) connect's own late result arrives.
#[test]
fn smb_cancel_records_a_mount_a_same_side_retry_still_has_pending() {
    let mut rig = smb_rig();
    let unc = parse_unc(r"\\srv\share").expect("parses");
    let start = Instant::now();
    rig.state
        .start_open(Side::Left, unc.clone(), None, Landing::Top);
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    assert!(rig.state.cancel_connect(Side::Left));
    // Retried on the same side, synchronously, before either gated
    // connect is released below - `net_pending[Left]` already holds this
    // new pending by the time the first connect's late result can ever be
    // disposed of.
    rig.state.start_open(Side::Left, unc, None, Landing::Top);

    rig.gate_tx.send(()).expect("release the cancelled connect");
    rig.gate_tx.send(()).expect("release the retry's connect");

    await_result(&mut rig.state, 2);
    assert_eq!(
        rig.disconnects.load(Ordering::SeqCst),
        0,
        "a mount a same-side retry still needs is never disconnected"
    );
    assert!(rig.state.mounts.by_share(&smb_share()).is_some());
}

// ============================================================================
// 7. Success with no Cancel applies the listing exactly as F41.2 expects.
// ============================================================================

#[test]
fn success_with_no_cancel_applies_the_listing_exactly_as_f41_2_expects() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig.state, 1);

    assert_eq!(rig.state.dialog, None);
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob")
    );
    assert!(rig.state.left.remote.is_some());
    assert_eq!(rig.state.left.cursor, 0);
    assert!(rig.state.left.marked_files().is_empty());
    assert!(rig.state.connecting_view(Side::Left).is_none());
}

// ============================================================================
// 8. A reused session never shows a view, even after 5s of simulated time.
// ============================================================================

#[test]
fn a_reused_session_never_shows_a_view_even_after_5s() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig.state, 1);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(rig.connector.connects().len(), 1);

    // A fixed 5s `poll_net` right after the second `open_typed_path`
    // (without waiting for its real result first) would race the worker:
    // if a regression made it emit a connect-log line after all, the test
    // could still pass just because that line had not arrived in real
    // wall-clock time yet (review MAJOR 1 fix-up). Wait for the real
    // result instead, then check the repaint count moved by exactly one
    // (the result's own, `remote::worker::spawn`'s single `repaint()`
    // call) - zero extra repaints from any connect-log line.
    //
    // The first connect's own trailing `repaint()` call can still land
    // after `await_result`'s channel read above, so wait for all three of
    // its repaints (2 fake-connect log-line repaints + 1 result repaint)
    // to have actually landed before reading `base`, or this read could
    // race ahead of them and make the `base + 1` assert below spuriously
    // fail once the next connect's own repaint arrives.
    wait_for_repaint(&rig.repaints, 3);
    let base = rig.repaints.load(Ordering::SeqCst);
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig.state, 2);
    // `await_result` can pop the result off the channel before the
    // worker's own trailing `repaint()` call has actually run
    // (`src/remote/worker.rs`'s `spawn` sends the result, then calls
    // `repaint()` - in that order), so wait for that repaint to land before
    // reading `base`'s own count, or this would occasionally flake on a
    // count that has not caught up yet.
    wait_for_repaint(&rig.repaints, base + 1);
    assert_eq!(
        rig.repaints.load(Ordering::SeqCst),
        base + 1,
        "a reused session must never generate a connect-log line's own repaint"
    );
    assert!(rig.state.connecting_view(Side::Left).is_none());
    assert_eq!(
        rig.connector.connects().len(),
        1,
        "the open session is reused, not reconnected"
    );

    // Kept as well: even well past the 300ms view-show delay, no view
    // appears.
    rig.state.poll_net(start + Duration::from_secs(5));
    assert!(rig.state.connecting_view(Side::Left).is_none());
}

// ============================================================================
// 9. A silent refresh never shows a view, even though its own connect lines
//    are generated and then dropped (F51.1, "Log events travel on their own
//    channel").
// ============================================================================

#[test]
fn a_silent_refresh_never_shows_a_view_even_though_its_lines_are_dropped() {
    let mut rig = rig();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut rig.state, 1);
    assert_eq!(rig.state.dialog, None);
    assert_eq!(rig.connector.connects().len(), 1);

    // Drop the session: the next List call fails with ConnectionLost,
    // which drops it from `Sessions` (F41.16).
    rig.srv_fs.fail(
        Call::List(RemotePath::root().child("home")),
        RemoteError::ConnectionLost("gone".to_string()),
    );
    rig.state.dispatch(Command::GoUp);
    await_result(&mut rig.state, 2);
    assert!(matches!(rig.state.dialog, Some(Dialog::Error { .. })));
    rig.state.cancel_dialog();
    assert_eq!(
        rig.state.left.path,
        PathBuf::from("sftp://bob@srv/home/bob"),
        "the failed GoUp never applied"
    );

    // A silent refresh (`on_job_events`' own "both panels refresh" rule,
    // F3.11) now has to reconnect, since the session is gone - its own
    // connect-log lines must be generated (and dropped) without ever
    // showing the view, even while that connect's own pending is still
    // live (review MAJOR 1 fix-up: holding the fake connector keeps the
    // pending live across the checks below, instead of the view-absence
    // check only ever running after the silent pending has already been
    // consumed by `await_result`, which could not have caught a
    // regression). A real (empty) job is submitted and drained just to
    // reach that rule through the ordinary production path, the same way
    // `tests/app.rs::empty_job` does.
    let hold = rig.connector.hold(&srv());
    let base = rig.repaints.load(Ordering::SeqCst);
    let run: JobRun = Box::new(|_ctx| JobOutcome {
        cancelled: false,
        errors: Vec::new(),
        completed: Vec::new(),
    });
    rig.state.submit_job(
        JobMeta {
            kind: OpKind::Copy,
            sources: Vec::new(),
            destination: None,
        },
        run,
    );
    let job_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = rig.state.jobs.poll();
        let finished = events.iter().any(|e| matches!(e, JobEvent::Finished(..)));
        rig.state.on_job_events(events);
        if finished {
            break;
        }
        assert!(
            Instant::now() < job_deadline,
            "the empty job never finished"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // Wait for the silent reconnect's own "Connecting to srv (fake)..."
    // line, not just `base + 1`: `JobQueue::run_job` already calls the
    // repaint callback twice on its own - once for `JobEvent::Started`,
    // once for `JobEvent::Finished` (`src/jobs.rs`) - before the reconnect
    // worker spawned inside `on_job_events` ever sends its own connect-log
    // line. `base + 1` would therefore be satisfied by the job's own
    // `Started` repaint alone, long before the held connect's line is even
    // sent, so the assertion below would still usually pass even with the
    // bug this test means to catch (a silent line not actually being
    // dropped). `base + 3` is the job's two repaints plus the one held
    // connect-log-line repaint - the right panel's own local refresh does
    // not repaint.
    wait_for_repaint(&rig.repaints, base + 3);
    assert!(
        !rig.connector.was_unblocked(&srv()),
        "still genuinely held, not already finished"
    );

    let start = Instant::now();
    rig.state.poll_net(start + Duration::from_secs(5));
    assert!(
        rig.state.connecting_view(Side::Left).is_none(),
        "a silent refresh never shows a view, even 5s in, while its own connect is still held"
    );
    assert!(
        !rig.connector.was_unblocked(&srv()),
        "the 5s poll above must not itself have released anything"
    );

    hold.release();
    await_result(&mut rig.state, 3);
    assert_eq!(rig.connector.connects().len(), 2, "reconnected silently");
    assert!(rig.state.connecting_view(Side::Left).is_none());
}

// ============================================================================
// 10. The other panel is fully interactive while Left shows the view,
//     including a real navigation applying at once.
// ============================================================================

#[test]
fn the_other_panel_stays_interactive_including_a_real_navigation_applying_at_once() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    rig.state.dispatch(Command::SwitchPanel);
    assert_eq!(rig.state.active, Side::Right);
    let cursor_before = rig.state.right.cursor;
    rig.state.dispatch(Command::CursorDown);
    assert_eq!(rig.state.right.cursor, cursor_before + 1);

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("x.txt"), b"x").expect("write");
    rig.state
        .navigate(Side::Right, temp.path().to_path_buf(), Landing::Top)
        .expect("a local navigation applies at once");
    assert_eq!(rig.state.right.path, temp.path());
    assert!(
        rig.state.connecting_view(Side::Left).is_some(),
        "left still shows the view"
    );

    hold.release();
}

// ============================================================================
// 11. The key guard blocks cursor/mark/job commands on the active, connecting
//     panel, but `cd` through `run_command_line` replaces the request.
// ============================================================================

#[test]
fn the_key_guard_blocks_cursor_mark_and_job_commands_but_cd_replaces_the_request() {
    let mut rig = rig();
    // The cursor must sit on a real row (not `..`) before the connect
    // starts, or `toggle_mark_at`/`targets()` would refuse to act on it
    // regardless of the guard, making ToggleMark/Delete/Copy pass
    // vacuously (review MAJOR 1 fix-up).
    let a_txt = rig
        .state
        .left
        .entries
        .iter()
        .position(|e| e.name == "a.txt")
        .expect("rig()'s left folder has an a.txt row");
    rig.state.left.cursor = a_txt;

    let hold = rig.connector.hold(&srv());
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    let cursor_before = rig.state.left.cursor;
    let marks_before = rig.state.left.marked_files();
    assert_eq!(cursor_before, a_txt, "the cursor is still on a.txt");

    rig.state.dispatch(Command::CursorDown);
    assert_eq!(rig.state.left.cursor, cursor_before, "CursorDown is inert");

    rig.state.dispatch(Command::ToggleMark);
    assert_eq!(
        rig.state.left.marked_files(),
        marks_before,
        "ToggleMark is inert - a.txt is not actually marked"
    );
    assert!(rig.state.jobs.poll().is_empty());

    rig.state.dispatch(Command::Delete);
    assert_eq!(rig.state.dialog, None, "F8/Delete opens no dialog");
    assert!(
        rig.state.jobs.poll().is_empty(),
        "no job is queued while the guard is active"
    );

    rig.state.dispatch(Command::Copy);
    assert_eq!(rig.state.dialog, None, "F5/Copy opens no dialog");
    assert!(
        rig.state.jobs.poll().is_empty(),
        "no job is queued while the guard is active"
    );

    rig.state.dispatch(Command::QuickSearchType('a'));
    assert!(
        rig.state.search.is_none(),
        "quick search never opens either"
    );

    assert!(
        rig.state.connecting_view(Side::Left).is_some(),
        "still showing the view after every inert command above"
    );

    let temp = tempfile::tempdir().expect("tempdir");
    rig.state.command_line = format!("cd {}", temp.path().display());
    rig.state.run_command_line(Side::Left);
    assert!(
        rig.state.connecting_view(Side::Left).is_none(),
        "cd replaces the pending request"
    );
    assert_eq!(rig.state.left.path, temp.path());

    hold.release();
}

// ============================================================================
// 12. `Command::CancelConnect`: a no-op with no view, the same as a direct
//     `cancel_connect` call with one.
// ============================================================================

#[test]
fn command_cancel_connect_is_a_no_op_without_a_view_and_cancels_with_one() {
    let mut rig = rig();
    rig.state.active = Side::Left;
    assert!(rig.state.connecting_view(Side::Left).is_none());
    rig.state.dispatch(Command::CancelConnect);
    assert_eq!(rig.state.dialog, None);
    assert!(rig.state.connecting_view(Side::Left).is_none());

    let hold = rig.connector.hold(&srv());
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    let before_path = rig.state.left.path.clone();
    rig.state.dispatch(Command::CancelConnect);
    assert!(rig.state.connecting_view(Side::Left).is_none());
    assert_eq!(rig.state.left.path, before_path);
    assert_eq!(rig.state.dialog, None);

    hold.release();
}

// ============================================================================
// 13. The 20s timeout still works and clears the view.
// ============================================================================

#[test]
fn the_20s_timeout_still_fires_and_clears_the_view() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    // `before`/`after` bracket `pending.started` exactly, the same
    // non-fudged pattern `show_delay_at_the_299ms_300ms_boundary` uses.
    let before = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://srv")
        .expect("ok");
    let after = Instant::now();
    wait_for_repaint(&rig.repaints, 1);
    // `started <= after`, so `after + 300ms >= started + 300ms`.
    rig.state.poll_net(after + CONNECTING_VIEW_DELAY);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    // `started <= after`, so `before + 20s + (after - before)` (i.e.
    // `after + 20s`) is at or past `started + 20s`.
    rig.state
        .poll_net(before + Duration::from_secs(20) + (after - before));
    assert!(rig.state.connecting_view(Side::Left).is_none());
    match &rig.state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, &timeout_message("srv")),
        other => panic!("expected the F23.9 timeout error, got {other:?}"),
    }

    hold.release();
}

// ============================================================================
// 14. The 100-line log cap, and a stale id's line being dropped.
// ============================================================================

/// A `RemoteConnector` whose `connect_logged` emits `line_count` lines
/// (`sleep`ing `delay` between each, after the first), ignoring the
/// reporter's own cancel flag entirely - standing in for a real connector
/// that has already queued several lines before it next checks for
/// cancellation (5.28's own "Design note": a line or two can still arrive
/// for an id cancelled mid-race). Blocks on `gate` (if any) once done,
/// before failing outright - `shutdown`/`connect` are never exercised here.
struct LoudConnector {
    line_count: usize,
    delay: Duration,
    gate: Option<Mutex<mpsc::Receiver<()>>>,
}

impl RemoteConnector for LoudConnector {
    fn connect(
        &self,
        _server: &ServerKey,
        _auth: &AuthInput,
        _trust: &KnownHosts,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        unreachable!("this test only drives connect_logged")
    }

    fn connect_logged(
        &self,
        _server: &ServerKey,
        _auth: &AuthInput,
        _trust: &KnownHosts,
        reporter: &ConnectReporter,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        for i in 1..=self.line_count {
            if i > 1 {
                std::thread::sleep(self.delay);
            }
            reporter.line(format!("line {i}"));
        }
        if let Some(gate) = &self.gate {
            let _ = gate.lock().unwrap_or_else(|p| p.into_inner()).recv();
        }
        Err(ConnectError::Other("stop".to_string()))
    }

    fn shutdown(&self, _budget: Duration) {}
}

#[test]
fn the_log_cap_keeps_the_last_100_lines_and_drops_a_stale_ids_line() {
    let mut rig = rig();

    // Part 1: 150 lines for the current id -> capped at 100, newest kept.
    let (gate_tx, gate_rx) = mpsc::channel();
    rig.state.remote_connector = Arc::new(LoudConnector {
        line_count: 150,
        delay: Duration::ZERO,
        gate: Some(Mutex::new(gate_rx)),
    });
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 150);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    let view = rig
        .state
        .connecting_view(Side::Left)
        .expect("the view is shown");
    assert_eq!(view.lines.len(), MAX_LOG_LINES);
    assert_eq!(
        view.lines.last().expect("at least one line").text,
        "line 150"
    );

    gate_tx.send(()).expect("release");
    await_result(&mut rig.state, 1);
    assert!(rig.state.connecting_view(Side::Left).is_none());
    rig.state.cancel_dialog();

    // Part 2: a line for a stale id is dropped - a slow connector keeps
    // sending lines for an id that a second, held `open_typed_path` has
    // already superseded; none of them ever resurrect the view or reach
    // the new pending's own log (review MAJOR 1 fix-up: a local
    // `navigate` left the left side with *no* pending at all, so every
    // stale line was dropped by `drain_connect_log`'s unconditional "no
    // pending" branch, never actually reaching the id-mismatch branch
    // this part means to exercise - a second `open_typed_path` instead
    // keeps a genuinely different, live pending id in place the whole
    // time).
    rig.state.remote_connector = Arc::new(LoudConnector {
        line_count: 5,
        delay: Duration::from_millis(80),
        gate: None,
    });
    // Part 1's own result repaint (number 151) can still be in flight here,
    // right after `await_result` popped its result off the channel above;
    // wait for it to actually land before reading `base`, or a stray late
    // arrival could satisfy the `base + 1` wait below on its own, letting
    // the `connecting_view` assert that follows run before part 2's own
    // stale line has actually been processed.
    wait_for_repaint(&rig.repaints, 151);
    let base = rig.repaints.load(Ordering::SeqCst);
    let start2 = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, base + 1);
    rig.state
        .poll_net(start2 + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    assert!(rig.state.connecting_view(Side::Left).is_some());

    // Supersede with a second `open_typed_path`, on the real
    // `FakeConnector` held this time, so the left side keeps a genuinely
    // different, live pending id for the rest of this test instead of
    // having none at all. The stale job's own worker context already
    // cloned the old (`LoudConnector`) connector at spawn time, so
    // swapping `remote_connector` here affects only this new request.
    rig.state.remote_connector = rig.connector.clone();
    let hold = rig.connector.hold(&srv());
    let start3 = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    // Wait for the new pending's own connect-log line to actually land,
    // not just for a raw repaint count target one past whatever the
    // count happened to be here: that alone could be satisfied by the
    // stale `LoudConnector`'s own next "line N" instead (it keeps
    // producing one every 80ms), which would race the `assert!` below if
    // the new pending's own line had not actually arrived yet. Loop
    // `poll_net`, passing a time already past the show-delay so the view
    // latches the moment its own log is non-empty, until
    // `connecting_view(Left)` actually shows a line - bounded by a
    // real-time test deadline, not a fixed sleep.
    let shown_at = start3 + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN;
    let line_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        rig.state.poll_net(shown_at);
        if rig
            .state
            .connecting_view(Side::Left)
            .is_some_and(|v| !v.lines.is_empty())
        {
            break;
        }
        assert!(
            Instant::now() < line_deadline,
            "the new pending's own connect-log line never arrived"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(rig.state.connecting_view(Side::Left).is_some());

    // Wait (by repaint count, never a fixed sleep) until the stale job's
    // remaining lines and its own eventual failure have all arrived, on
    // top of the new pending's own connect-log line already waited for
    // above: from `base`, the stale job alone produces 6 repaints (5
    // lines plus the failed result's own `repaint()` call,
    // `remote::worker::spawn`), and the new pending's own held connect
    // contributes exactly one more on top of that - 7 total, not 6. The
    // two are additive, not overlapping: the point captured right after
    // the stale job's first line (before superseding it) was only ever
    // `base + 1`, well before the new pending's own connect line was even
    // sent. Nothing else arrives until the new pending's connect is
    // released, making this bound exact, not a race.
    wait_for_repaint(&rig.repaints, base + 7);
    rig.state.poll_net(Instant::now());

    let view = rig
        .state
        .connecting_view(Side::Left)
        .expect("the new (superseding) pending's own view is still shown");
    assert!(
        view.lines
            .iter()
            .all(|line| !line.text.starts_with("line ")),
        "a stale id's lines never reach the new pending's own log, got {:?}",
        view.lines
    );
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.lines[0].text, "Connecting to srv (fake)...");
    assert_eq!(rig.state.dialog, None);

    hold.release();
    await_result(&mut rig.state, 3);
    assert!(rig.state.connecting_view(Side::Left).is_none());
    assert_eq!(rig.state.dialog, None);
}

// ============================================================================
// 15. Lines still append while a modal dialog is open; the result itself
//     still waits (F23.9).
// ============================================================================

#[test]
fn lines_still_append_while_a_modal_dialog_is_open_but_the_result_still_waits() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    let start = Instant::now();
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    rig.state
        .poll_net(start + CONNECTING_VIEW_DELAY + VIEW_SHOWN_MARGIN);
    let view = rig
        .state
        .connecting_view(Side::Left)
        .expect("the view is shown");
    assert_eq!(view.lines.len(), 1);

    rig.state.dialog = Some(Dialog::MkDir {
        text: String::new(),
        error: None,
    });

    hold.release();
    // The fresh `Home`-target open logs three more lines once released:
    // "Signed in (fake).", "Finding the home folder...", "Reading
    // /home/bob...".
    wait_for_repaint(&rig.repaints, 4);
    rig.state.poll_net(Instant::now());

    let view = rig.state.connecting_view(Side::Left).expect("still shown");
    assert!(
        view.lines.len() > 1,
        "the log grows even while a dialog is open, got {} lines",
        view.lines.len()
    );
    assert!(
        matches!(rig.state.dialog, Some(Dialog::MkDir { .. })),
        "the dialog itself is untouched"
    );
    assert!(
        rig.state.pending_status(Side::Left).is_some(),
        "the connect's own result still waits, F23.9"
    );
}

// ============================================================================
// 16. Dropping the whole `AppState` while a cancellable held connect is
//     running still unblocks it within 500ms (F51.9).
// ============================================================================

#[test]
fn dropping_the_whole_appstate_unblocks_a_cancellable_held_connect_within_500ms() {
    let mut rig = rig();
    let hold = rig.connector.hold(&srv());
    rig.state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    wait_for_repaint(&rig.repaints, 1);
    assert!(!rig.connector.was_unblocked(&srv()));

    drop(rig.state);

    let deadline = Instant::now() + Duration::from_millis(500);
    while !rig.connector.was_unblocked(&srv()) {
        assert!(
            Instant::now() < deadline,
            "the held connect was never unblocked within 500ms of AppState dropping"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(hold);
}
