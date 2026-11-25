//! Independent acceptance pass (tester role) over T206 ("Install the real
//! pieces and close sessions at exit"), on top of the programmer's own tests
//! in `tests/remote.rs` and `src/remote/known_hosts.rs`. Five angles the
//! task specifically asked for, none of which just re-run what is already
//! covered there:
//!
//! 1. F6.6's single combined startup Error dialog: a REAL unreadable
//!    `known_hosts` (a directory where a file is expected, the same trick
//!    `known_hosts.rs`'s own `load_unreadable_file_gives_an_empty_store_...`
//!    test uses) alongside a REAL invalid `settings.toml` (an unparseable
//!    `quick_search.mode` value), both produced through the real
//!    `settings::load_from`/`KnownHosts::load` functions - not hand-typed
//!    message strings - combined through `combine_startup_errors` exactly as
//!    `main.rs` does, then wired into `Dialog::Error` exactly as `main.rs`
//!    does.
//! 2. A realistic concurrent-exit scenario: two open remote sessions (one
//!    per panel, two different fake servers), a running edit watch, and an
//!    owned SMB mount, all at once - `disconnect_all` must unwind every one
//!    of them within budget, with every session's `close()` genuinely
//!    called (not merely "returned without hanging"), the SMB mount really
//!    disconnected and dropped from `mounts`, the edit watch really stopped
//!    (a save made to its temp file *after* `disconnect_all` never uploads),
//!    and `remote_credentials` really cleared (a later connect with no
//!    password asks again instead of reusing it silently).
//! 3. The specific "acceptable" scenario the code review flagged: an SMB
//!    disconnect that never returns runs on the *same* helper thread as the
//!    remote session close, sequentially - so when it hangs, the remote
//!    session's own `close()` is never even reached, and
//!    `remote_connector.shutdown` still runs anyway, but with essentially
//!    none of the original budget left.
//! 4. A genuinely corrupt (not merely missing) `known_hosts` file - bytes
//!    that are valid UTF-8 up to a point and then break mid multi-byte
//!    sequence, a different corruption shape than `known_hosts.rs`'s own
//!    whole-file-non-UTF-8 test - confirming `KnownHosts::load`'s `path:
//!    None` fallback really means a later `trust()` call never overwrites a
//!    single byte of the unread file on disk.
//! 5. Re-entrancy: `disconnect_all` called twice in a row (as exit cleanup
//!    running twice would) must not panic, must not close an
//!    already-closed session a second time, and must still call
//!    `remote_connector.shutdown` the second time too (T206: "called
//!    unconditionally, even when there was nothing to close").

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use commander::app::settings_load_error_message;
use commander::app::{
    combine_startup_errors, known_hosts_load_error_message, AppState, Dialog, Side,
};
use commander::archive::temp::TempFiles;
use commander::command::Command;
use commander::launch::{LaunchArgs, LaunchRequest, Launcher};
use commander::net::{Mount, NetBackend, NetError, ShareName};
use commander::panel::PanelState;
use commander::remote::localdir::{Call, FakeConnector, LocalDirFs};
use commander::remote::{Endpoint, HostKeyInfo, KnownHosts, RemotePath, Scheme};
use commander::settings::{load_from, LoadOutcome};

fn endpoint(host: &str) -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: host.to_string(),
        port: 22,
    }
}

#[allow(dead_code)]
fn host_key(fingerprint: &str) -> HostKeyInfo {
    HostKeyInfo {
        key_type: "ED25519".to_string(),
        key_base64: format!("KEY-{fingerprint}"),
        fingerprint: fingerprint.to_string(),
    }
}

fn open_panels() -> (PanelState, PanelState, tempfile::TempDir, tempfile::TempDir) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    (left, right, left_dir, right_dir)
}

/// Waits (10s deadline, never a fixed sleep) until `state` has actually
/// popped and applied `count` background results in total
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

/// Sets `name`'s row as `panel`'s cursor (`tests/remote.rs`'s own
/// `focus_row`, repeated here since integration test binaries don't share
/// code). Panics if `name` isn't listed.
fn focus_row(panel: &mut PanelState, name: &str) {
    let idx = panel
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} not listed"));
    panel.cursor = idx;
}

/// Records every `LaunchRequest` it is given, always succeeding -
/// `tests/remote.rs`'s own `RecordingLauncher`, repeated here since
/// integration test binaries don't share code.
struct RecordingLauncher {
    requests: Rc<RefCell<Vec<LaunchRequest>>>,
}

impl Launcher for RecordingLauncher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        self.requests.borrow_mut().push(request.clone());
        Ok(())
    }
}

// ============================================================================
// 1. F6.6: a real known_hosts read error combined with a real settings read
//    error in ONE Error dialog.
// ============================================================================

/// Both errors come from real files, through the real `settings::load_from`/
/// `KnownHosts::load` functions - not hand-built strings - and are combined
/// exactly the way `main.rs` combines every F6.6 startup error, then wired
/// into `Dialog::Error` exactly as `main.rs` wires it. Neither error must be
/// dropped, and neither must be shown alone.
#[test]
fn startup_combines_a_known_hosts_read_error_with_a_settings_read_error_in_one_dialog() {
    let app_dir = tempfile::tempdir().expect("tempdir");

    // A genuinely invalid settings.toml: `mode` is not one of the three real
    // values, so `from_toml_str` really fails to parse it (not a crafted
    // "Invalid" string) - F6.6's "holding an invalid value" case.
    let settings_path = app_dir.path().join("settings.toml");
    fs::write(
        &settings_path,
        b"[quick_search]\nmode = \"not-a-real-mode\"\n",
    )
    .expect("write settings.toml");

    // A real unreadable known_hosts: a directory where a file is expected -
    // `fs::read_to_string` fails with a real OS error, never `NotFound`.
    let known_hosts_path = app_dir.path().join("known_hosts");
    fs::create_dir(&known_hosts_path).expect("mkdir where a file is expected");

    // Mirrors main.rs's own sequence: settings first, then known_hosts,
    // collecting every message into one Vec.
    let mut startup_errors: Vec<String> = Vec::new();
    match load_from(&settings_path) {
        LoadOutcome::Invalid { reason } => {
            startup_errors.push(settings_load_error_message(&settings_path, &reason));
        }
        other => panic!("expected LoadOutcome::Invalid, got {other:?}"),
    }
    let (known_hosts, known_hosts_error) = KnownHosts::load(Some(known_hosts_path.clone()));
    let reason = known_hosts_error.expect("a directory cannot be read as known_hosts text");
    startup_errors.push(known_hosts_load_error_message(&known_hosts_path, &reason));

    let combined =
        combine_startup_errors(&startup_errors).expect("two errors must combine into one dialog");

    // Both full, exact F6.6 paragraphs are present - neither error silently
    // dropped the other, and neither replaced by only the first one found.
    assert!(
        combined.contains(&format!(
            "Settings file \"{}\" could not be read",
            settings_path.display()
        )),
        "the settings error paragraph is missing from the combined dialog: {combined}"
    );
    assert!(
        combined.contains(&format!(
            "Trusted server keys \"{}\" could not be read",
            known_hosts_path.display()
        )),
        "the known_hosts error paragraph is missing from the combined dialog: {combined}"
    );
    assert_eq!(
        combined.matches("could not be read").count(),
        2,
        "both paragraphs must be present, not just one: {combined}"
    );
    // F6.6: "a single Error dialog shows all the messages, one paragraph
    // each" - exactly one blank-line-separated join, not two dialogs' worth
    // concatenated some other way.
    assert_eq!(combined.matches("\n\n").count(), 1);

    // Wired into the app exactly as main.rs wires it: one Dialog::Error.
    let (left, right, _left_dir, _right_dir) = open_panels();
    let mut state = AppState::new_with_repaint(left, right, Arc::new(|| {}));
    state.known_hosts = known_hosts;
    state.dialog = Some(Dialog::Error {
        message: combined.clone(),
    });
    match &state.dialog {
        Some(Dialog::Error { message }) => assert_eq!(message, &combined),
        other => panic!("expected Dialog::Error, got {other:?}"),
    }
}

/// The reverse order (known_hosts error happens to be pushed first) must
/// combine identically - the dialog is never order-sensitive about which
/// startup check ran first.
#[test]
fn startup_combines_in_either_order_without_dropping_either_message() {
    let app_dir = tempfile::tempdir().expect("tempdir");
    let settings_path = app_dir.path().join("settings.toml");
    fs::write(&settings_path, b"[quick_search]\nmode = \"bogus\"\n").expect("write settings.toml");
    let known_hosts_path = app_dir.path().join("known_hosts");
    fs::create_dir(&known_hosts_path).expect("mkdir where a file is expected");

    let (_known_hosts, known_hosts_error) = KnownHosts::load(Some(known_hosts_path.clone()));
    let reason = known_hosts_error.expect("unreadable");
    let known_hosts_message = known_hosts_load_error_message(&known_hosts_path, &reason);

    let LoadOutcome::Invalid {
        reason: settings_reason,
    } = load_from(&settings_path)
    else {
        panic!("expected Invalid");
    };
    let settings_message = settings_load_error_message(&settings_path, &settings_reason);

    let combined = combine_startup_errors(&[known_hosts_message.clone(), settings_message.clone()])
        .expect("combines");
    assert!(combined.contains(&known_hosts_message));
    assert!(combined.contains(&settings_message));
}

// ============================================================================
// 2. Concurrent exit load: two remote sessions, an edit watch and an owned
//    SMB mount, all unwound by one `disconnect_all` call within budget.
// ============================================================================

/// Records every share name `disconnect` is called with, never blocking.
struct RecordingSmb {
    disconnects: Arc<Mutex<Vec<String>>>,
}

impl NetBackend for RecordingSmb {
    fn connect(
        &self,
        _share: &ShareName,
        _creds: Option<&commander::net::Credentials>,
    ) -> Result<Mount, NetError> {
        Err(NetError::NoShare)
    }

    fn disconnect(&self, mount: &Mount) {
        self.disconnects
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(mount.share.share.clone());
    }
}

#[test]
fn disconnect_all_unwinds_two_remote_sessions_an_edit_watch_and_an_owned_smb_mount_within_budget() {
    let root1 = tempfile::tempdir().expect("tempdir");
    fs::write(root1.path().join("notes.txt"), vec![0u8; 50]).expect("write notes.txt");
    let root2 = tempfile::tempdir().expect("tempdir");
    fs::write(root2.path().join("other.txt"), b"hi").expect("write other.txt");
    let fs1 = Arc::new(LocalDirFs::new(root1.path().to_path_buf()));
    let fs2 = Arc::new(LocalDirFs::new(root2.path().to_path_buf()));

    let connector = Arc::new(FakeConnector::new());
    connector.add_server(endpoint("srv1"), fs1.clone(), RemotePath::root());
    connector.add_server(endpoint("srv2"), fs2.clone(), RemotePath::root());

    let (left, right, _left_dir, _right_dir) = open_panels();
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
    let temp_root = tempfile::tempdir().expect("tempdir");
    state.temp_files = TempFiles::new(temp_root.path().to_path_buf());
    let disconnects = Arc::new(Mutex::new(Vec::new()));
    state.net_backend = Arc::new(RecordingSmb {
        disconnects: disconnects.clone(),
    });

    // Two open remote sessions, one per panel, two different servers.
    state
        .open_typed_path(Side::Left, "sftp://bob:pw@srv1")
        .expect("ok");
    await_result(&mut state, 1);
    assert_eq!(state.dialog, None, "left open must have succeeded");

    state
        .open_typed_path(Side::Right, "sftp://bob:pw@srv2")
        .expect("ok");
    await_result(&mut state, 2);
    assert_eq!(state.dialog, None, "right open must have succeeded");

    // A running edit watch on srv1's file.
    state.settings.programs.editor = "notepad.exe".to_string();
    let requests = Rc::new(RefCell::new(Vec::new()));
    state.launcher = Box::new(RecordingLauncher {
        requests: Rc::clone(&requests),
    });
    focus_row(&mut state.left, "notes.txt");
    state.dispatch(Command::Edit);
    await_result(&mut state, 3);
    assert_eq!(
        requests.borrow().len(),
        1,
        "the editor must have been launched"
    );
    let temp_file = match &requests.borrow()[0] {
        LaunchRequest::Program {
            args: LaunchArgs::File(file),
            ..
        } => file.clone(),
        other => panic!("expected Program/File, got {other:?}"),
    };

    // An owned SMB mount, as if the app itself had connected it.
    let share_dir = tempfile::tempdir().expect("tempdir");
    let share = ShareName {
        server: "fsrv".to_string(),
        share: "data".to_string(),
    };
    state.mounts.add(Mount {
        share: share.clone(),
        local_root: share_dir.path().to_path_buf(),
        owned: true,
    });

    // Nothing has closed or disconnected anything yet.
    assert_eq!(fs1.calls().iter().filter(|c| **c == Call::Close).count(), 0);
    assert_eq!(fs2.calls().iter().filter(|c| **c == Call::Close).count(), 0);
    assert!(disconnects.lock().unwrap().is_empty());

    let budget = Duration::from_secs(2);
    let start = Instant::now();
    state.disconnect_all(budget);
    let elapsed = start.elapsed();

    // Nothing here blocks, so this must return promptly - well short of the
    // full budget, not merely "within" it.
    assert!(
        elapsed < Duration::from_secs(1),
        "disconnect_all took {elapsed:?} with nothing actually blocking"
    );

    assert_eq!(
        fs1.calls().iter().filter(|c| **c == Call::Close).count(),
        1,
        "srv1's session must be closed exactly once"
    );
    assert_eq!(
        fs2.calls().iter().filter(|c| **c == Call::Close).count(),
        1,
        "srv2's session must be closed exactly once"
    );
    assert_eq!(
        connector.shutdowns().len(),
        1,
        "the connector must be shut down exactly once"
    );
    assert_eq!(
        *disconnects.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["data".to_string()],
        "the owned SMB mount must be disconnected"
    );
    assert!(
        state.mounts.by_share(&share).is_none(),
        "the owned SMB mount must be gone from mounts after disconnect_all"
    );

    // The edit watch is really stopped, not merely forgotten: a save made
    // to its temp file AFTER disconnect_all must never upload - proving the
    // watch's own background thread actually stopped, not just that
    // `edit_watches` the Vec was cleared.
    let creates_before = fs1
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Create(_)))
        .count();
    fs::write(&temp_file, b"edited after the app considered itself exited")
        .expect("write to the temp file after disconnect_all");
    std::thread::sleep(Duration::from_millis(150));
    let events = state.jobs.poll();
    state.on_job_events(events);
    state.poll_net(Instant::now());
    assert_eq!(
        fs1.calls()
            .iter()
            .filter(|c| matches!(c, Call::Create(_)))
            .count(),
        creates_before,
        "a save after disconnect_all must never be uploaded - the watch must be truly stopped"
    );

    // remote_credentials is really cleared: reconnecting with no password
    // asks again instead of silently reusing the old credentials.
    state
        .open_typed_path(Side::Left, "sftp://bob@srv1")
        .expect("a URL always succeeds synchronously");
    match &state.dialog {
        Some(Dialog::RemoteCredentials { .. }) => {}
        other => panic!(
            "expected a RemoteCredentials dialog since remote_credentials was cleared, got {other:?}"
        ),
    }
}

// ============================================================================
// 3. The flagged "acceptable" scenario: a hung SMB disconnect blocks the
//    whole helper thread, so the remote session's own close() is never
//    reached, yet remote_connector.shutdown still runs with ~no budget left.
// ============================================================================

struct HangingSmb {
    gate: Mutex<mpsc::Receiver<()>>,
}

impl NetBackend for HangingSmb {
    fn connect(
        &self,
        _share: &ShareName,
        _creds: Option<&commander::net::Credentials>,
    ) -> Result<Mount, NetError> {
        Err(NetError::NoShare)
    }

    fn disconnect(&self, _mount: &Mount) {
        // Never sent to and never dropped by the test until after its own
        // assertions - this blocks for as long as the test needs it to.
        let _ = self.gate.lock().unwrap_or_else(|p| p.into_inner()).recv();
    }
}

#[test]
fn an_smb_disconnect_that_hangs_forever_blocks_the_session_close_behind_it_but_shutdown_still_runs_with_almost_no_budget_left(
) {
    let root = tempfile::tempdir().expect("tempdir");
    let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
    let connector = Arc::new(FakeConnector::new());
    connector.add_server(endpoint("srv"), fs.clone(), RemotePath::root());

    let (left, right, _left_dir, _right_dir) = open_panels();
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
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut state, 1);
    assert_eq!(state.dialog, None, "the open must have succeeded");

    let (tx, rx) = mpsc::channel::<()>();
    state.net_backend = Arc::new(HangingSmb {
        gate: Mutex::new(rx),
    });
    state.mounts.add(Mount {
        share: ShareName {
            server: "fsrv".to_string(),
            share: "stuck".to_string(),
        },
        local_root: PathBuf::from("."),
        owned: true,
    });

    let budget = Duration::from_millis(300);
    let start = Instant::now();
    state.disconnect_all(budget);
    let elapsed = start.elapsed();

    assert!(
        elapsed < budget + Duration::from_millis(200),
        "disconnect_all must still return within budget plus 200ms even though the \
         SMB disconnect never returns, took {elapsed:?}"
    );

    // The helper thread's loop closes SMB mounts first and remote sessions
    // second, sequentially, on the SAME thread (5.21 "Exit") - stuck forever
    // on the mount's own `disconnect`, it never even reaches the remote
    // session's `close()` call below it.
    assert!(
        !fs.calls().contains(&Call::Close),
        "the remote session's close() must never be reached while the SMB disconnect \
         ahead of it in the same helper thread is still hung"
    );

    // `remote_connector.shutdown` still runs unconditionally, but with
    // essentially nothing left of the original budget - the exact scenario
    // the code review called "acceptable".
    let shutdowns = connector.shutdowns();
    assert_eq!(
        shutdowns.len(),
        1,
        "the connector must still be shut down even though the helper thread never finished"
    );
    assert!(
        shutdowns[0] < Duration::from_millis(100),
        "expected close to zero budget left after the (timed-out) wait, got {:?}",
        shutdowns[0]
    );

    // Let the permanently-hung background thread unblock now that the test
    // is done with it, rather than leaving it stuck for the rest of the
    // process's life.
    drop(tx);
}

// ============================================================================
// 4. A genuinely corrupt (not merely missing) known_hosts file: trust() must
//    never touch a single byte of the real file on disk.
// ============================================================================

/// A different corruption shape than `known_hosts.rs`'s own
/// `load_non_utf8_file_keeps_path_none_so_trust_never_overwrites_the_original_bytes`
/// test (a whole-file non-UTF-8 encoding): here the file starts as perfectly
/// valid text and only breaks mid multi-byte UTF-8 sequence near the end -
/// the kind of corruption a disk error or an interrupted write partway
/// through a line could plausibly leave behind.
#[test]
fn a_file_that_is_valid_text_up_to_a_point_and_then_breaks_mid_utf8_sequence_is_never_overwritten_by_trust(
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("known_hosts");

    let mut corrupt_bytes = b"srv ED25519 AAAA\nother ED25519 BBBB\n".to_vec();
    // An incomplete 3-byte UTF-8 sequence (the lead byte plus one
    // continuation byte, with the sequence cut short) - this makes the
    // whole file fail `String::from_utf8`/`read_to_string`, even though
    // everything before it reads as ordinary known_hosts text.
    corrupt_bytes.extend_from_slice(&[0xE4, 0xB8]);
    fs::write(&path, &corrupt_bytes).expect("seed the corrupt file");

    let (mut known, err) = KnownHosts::load(Some(path.clone()));
    let reason = err.expect("a file broken mid UTF-8 sequence must be a read error, not Missing");
    assert!(!reason.is_empty());

    // The F6.6-style dialog text a real startup would show for this exact
    // file and reason.
    let message = known_hosts_load_error_message(&path, &reason);
    assert!(message.starts_with(&format!(
        "Trusted server keys \"{}\" could not be read (",
        path.display()
    )));
    assert!(message.ends_with("No server is trusted until you accept it again."));

    // The file could not be read, so `path: None` must hold - trusting a
    // new key must succeed in memory (for this session) but never touch the
    // file on disk at all.
    known
        .trust(
            "newsrv",
            22,
            &HostKeyInfo {
                key_type: "ED25519".to_string(),
                key_base64: "NEWKEY".to_string(),
                fingerprint: "SHA256:unused".to_string(),
            },
        )
        .expect("the in-memory trust itself must still succeed");

    let bytes_after = fs::read(&path).expect("read back");
    assert_eq!(
        bytes_after, corrupt_bytes,
        "the original corrupt file on disk must be byte-for-byte untouched after trust()"
    );

    // And the ".tmp" sibling a real save would have used must never have
    // been created either - `trust` never even attempted to save.
    let mut tmp_path = path.as_os_str().to_os_string();
    tmp_path.push(".tmp");
    assert!(
        !PathBuf::from(tmp_path).exists(),
        "trust() with path: None must never create a .tmp file either"
    );
}

// ============================================================================
// 5. Re-entrancy: disconnect_all called twice in a row must not panic or
//    double-close anything.
// ============================================================================

#[test]
fn disconnect_all_called_twice_in_a_row_does_not_panic_and_never_double_closes_a_session() {
    let root = tempfile::tempdir().expect("tempdir");
    let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
    let connector = Arc::new(FakeConnector::new());
    connector.add_server(endpoint("srv"), fs.clone(), RemotePath::root());

    let (left, right, _left_dir, _right_dir) = open_panels();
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
        .open_typed_path(Side::Left, "sftp://bob:pw@srv")
        .expect("ok");
    await_result(&mut state, 1);
    assert_eq!(state.dialog, None, "the open must have succeeded");

    // First call: the real close.
    state.disconnect_all(Duration::from_secs(2));
    assert_eq!(fs.calls().iter().filter(|c| **c == Call::Close).count(), 1);
    assert_eq!(connector.shutdowns().len(), 1);

    // Second call, immediately after, with nothing left open - must not
    // panic, must not call `close` on the session again (there is nothing
    // left in `Sessions` to hand back a second time, since `close_all`
    // drains it), and `shutdown` must still run unconditionally (T206:
    // "called unconditionally, even when there was nothing to close").
    state.disconnect_all(Duration::from_secs(2));
    assert_eq!(
        fs.calls().iter().filter(|c| **c == Call::Close).count(),
        1,
        "a second disconnect_all must never close the same session twice"
    );
    assert_eq!(
        connector.shutdowns().len(),
        2,
        "shutdown must still run the second time too, even with nothing to close"
    );

    // A third call for good measure - still no panic, still no new close.
    state.disconnect_all(Duration::from_millis(50));
    assert_eq!(fs.calls().iter().filter(|c| **c == Call::Close).count(), 1);
    assert_eq!(connector.shutdowns().len(), 3);
}
