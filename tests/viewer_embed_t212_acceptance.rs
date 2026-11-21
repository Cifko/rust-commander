//! Independent acceptance tests for T212 (F42), the app-level embed wiring
//! in `src/app.rs` (`Viewer::embed`/`maybe_start_embed`, `AppState::app_host`,
//! `embed_host_window`, `poll_embeds`, `close_viewer`'s release, and
//! `release_all_embeds`) - built from `src/viewer/embed.rs`'s state machine
//! (T211).
//!
//! These deliberately live in a separate integration-test crate from
//! `src/app.rs`'s own `#[cfg(test)] mod tests` (which already has its own
//! `f42_*` coverage), driven entirely through `AppState`'s public API
//! (`dispatch(Command::View)` on a real panel cursor, `embed_host_window`,
//! `poll_embeds`, `close_viewer`, `release_all_embeds`) - never the private
//! `open_internal_viewer`/`maybe_start_embed` helpers - and with their own,
//! independently written fake `ExternalAppHost`, per this project's tester
//! convention (see `tests/viewer_embed.rs`'s own module doc comment for why).
//!
//! Focus, deliberately not already covered by `src/app.rs`'s own `f42_*`
//! tests:
//! - three viewers open at once in three different embed states
//!   (`Embedded`, `Launching`, `Failed`) - `poll_embeds`/`close_viewer`/
//!   `release_all_embeds` must handle each according to its own state only,
//!   with zero cross-contamination;
//! - the `embed_external_viewers` setting toggled mid-session, in both
//!   directions;
//! - `release_all_embeds` with zero viewers open - a true no-op;
//! - a successful launch whose window is never found, driven through the
//!   real `embed_host_window`-spawned background thread (not a synthetic
//!   `on_launched` call), timing out to `Fallback`.
//!
//! F42.6's key filtering (the other half of T212's own task title) is
//! deliberately *not* tested here: grepping `src/ui/viewer_view.rs` and
//! `src/ui/keys.rs` turns up no reference to `Viewer::embed`/`EmbedSession`
//! at all (confirmed again while writing this file) - the actual filtering
//! of keys while a viewer is embedded is T213's job (DESIGN.md's own T213
//! bullet list: "the filtered keys"), not implemented anywhere yet. T212's
//! own files only build the state (`Viewer::embed: Option<EmbedSession>`)
//! that a future T213 check will have to consult.
//!
//! Sources: docs/DESIGN.md F42.2, F42.6, F42.8, F42.11, F42.12, T211's own
//! "Done" note, T212's own task bullet list.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use commander::app::AppState;
use commander::command::Command;
use commander::panel::PanelState;
use commander::viewer::embed::{
    EmbedHandle, EmbedState, ExternalAppHost, ForeignWindow, HostError, HostWindow, LaunchedApp,
    PhysRect, EMBED_ALIVE_POLL_INTERVAL, EMBED_FIND_TIMEOUT,
};

// ---- A small, independently-written fake host --------------------------
//
// Gating/erroring is keyed by the launched file's own name, decided entirely
// on the main thread *before* any background thread is ever spawned - not
// by "the next call", which would race against real thread scheduling once
// more than one `embed_host_window` call is in flight at once (exactly the
// shape this file's multi-viewer test needs).

struct Fake {
    next_pid: Mutex<u32>,
    gated_files: Mutex<HashMap<String, Receiver<()>>>,
    result_overrides: Mutex<HashMap<String, Result<LaunchedApp, HostError>>>,
    /// Which pids `find_window` should report a window for - a set, not a
    /// "found on poll N" counter, deliberately: a test only ever sets this
    /// *after* already observing `Searching` (so it knows the real pid),
    /// and by then an indeterminate number of "not found" polls may already
    /// have happened as part of `poll_embeds`'s own drain-then-poll pass
    /// (which can resolve `Launching -> Searching` and immediately run one
    /// `Searching` poll in that same call) - a fixed poll-count target would
    /// race against exactly how many of those already happened.
    window_ready: Mutex<std::collections::HashSet<u32>>,
    is_alive: Mutex<bool>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            next_pid: Mutex::new(9000),
            gated_files: Mutex::new(HashMap::new()),
            result_overrides: Mutex::new(HashMap::new()),
            window_ready: Mutex::new(std::collections::HashSet::new()),
            is_alive: Mutex::new(true),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    /// `launch()` for a file named exactly `name` blocks until the returned
    /// `Sender` is sent to (or dropped) - deterministic regardless of which
    /// of several concurrently-spawned background threads actually gets
    /// scheduled first, since the gate is keyed by name, decided here on the
    /// main thread, not by call order.
    fn gate_file(&self, name: &str) -> Sender<()> {
        let (tx, rx) = mpsc::channel();
        self.gated_files
            .lock()
            .unwrap()
            .insert(name.to_string(), rx);
        tx
    }

    /// `launch()` for a file named exactly `name` returns `r` instead of the
    /// default `Ok`. Consumed once.
    fn set_result_for_file(&self, name: &str, r: Result<LaunchedApp, HostError>) {
        self.result_overrides
            .lock()
            .unwrap()
            .insert(name.to_string(), r);
    }

    /// From now on, `find_window` reports a window for `pid` on every call.
    fn set_window_ready(&self, pid: u32) {
        self.window_ready.lock().unwrap().insert(pid);
    }
}

impl ExternalAppHost for Fake {
    fn supported(&self) -> bool {
        true
    }

    fn launch(&self, file: &Path, cwd: &Path) -> Result<LaunchedApp, HostError> {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.calls
            .lock()
            .unwrap()
            .push(format!("launch({name}, cwd={})", cwd.display()));
        // MutexGuard temporaries in an `if let` scrutinee live for the
        // whole `if let` (condition *and* body), not just the condition -
        // binding the removed value to a plain `let` first, before ever
        // blocking on `rx.recv()`, is what actually drops the
        // `gated_files` lock before this thread parks. Getting this wrong
        // deadlocks every *other* viewer's own launch thread the instant it
        // tries to check whether *it* is gated, since the lock would still
        // be held by this blocked thread.
        let gate = self.gated_files.lock().unwrap().remove(&name);
        if let Some(rx) = gate {
            let _ = rx.recv();
        }
        let override_result = self.result_overrides.lock().unwrap().remove(&name);
        if let Some(r) = override_result {
            return r;
        }
        let mut next_pid = self.next_pid.lock().unwrap();
        let pid = *next_pid;
        *next_pid += 1;
        Ok(LaunchedApp::new(Some(pid)))
    }

    fn handler_is_packaged(&self, _file: &Path) -> bool {
        false
    }

    fn own_foreground_window(&self, _title: &str) -> Option<HostWindow> {
        None
    }

    fn own_windows_titled(&self, _title: &str) -> Vec<HostWindow> {
        Vec::new()
    }

    fn find_window(&self, app: &LaunchedApp) -> Option<ForeignWindow> {
        let pid = app.pid.unwrap_or(0);
        let found = self.window_ready.lock().unwrap().contains(&pid);
        self.calls
            .lock()
            .unwrap()
            .push(format!("find_window(pid {pid}) -> {found}"));
        found.then_some(ForeignWindow(pid as isize))
    }

    fn has_exited(&self, _app: &LaunchedApp) -> bool {
        false
    }

    fn embed(&self, child: ForeignWindow, parent: HostWindow) -> Result<EmbedHandle, HostError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("embed({child:?}, {parent:?})"));
        Ok(EmbedHandle::new(child))
    }

    fn place(&self, h: &EmbedHandle, rect: PhysRect) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("place({:?}, {rect:?})", h.window));
    }

    fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
        self.calls.lock().unwrap().push("is_alive".to_string());
        *self.is_alive.lock().unwrap()
    }

    fn release(&self, h: EmbedHandle) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("release({:?})", h.window));
    }
}

// ---- Shared test plumbing ------------------------------------------------

fn two_panel_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(left_dir.path().join("placeholder.txt"), b"x").expect("write placeholder");
    std::fs::write(right_dir.path().join("placeholder.txt"), b"x").expect("write placeholder");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let state = AppState::new(left, right);
    (left_dir, right_dir, state)
}

/// Writes `name` into the left panel's own directory, re-lists the panel so
/// it is actually shown, and puts the cursor on it - the shared setup every
/// `Command::View` dispatch below starts from.
fn put_file_and_set_cursor(dir: &Path, state: &mut AppState, name: &str, contents: &[u8]) {
    std::fs::write(dir.join(name), contents).expect("write file");
    state.left = PanelState::open(dir.to_path_buf()).expect("reopen left");
    let pos = state
        .left
        .entries
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} must be listed"));
    state.left.cursor = pos;
}

fn embed_state(state: &AppState, id: u64) -> &EmbedState {
    &state
        .viewers
        .iter()
        .find(|v| v.id == id)
        .expect("viewer must still be open")
        .embed
        .as_ref()
        .expect("viewer must still be embedding")
        .state
}

/// Spins real wall-clock polling until viewer `id`'s embed session has left
/// `Launching` - i.e. until the real background `host.launch` thread's
/// result has actually landed through `poll_embeds`.
fn wait_until_left_launching(state: &mut AppState, id: u64, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        state.poll_embeds(Instant::now());
        if !matches!(embed_state(state, id), EmbedState::Launching) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for viewer {id}'s background launch thread to finish"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ---- Focus 2: three viewers in three different states, no cross-talk ----

/// Opens three viewers - one that fails outright, one whose launch is
/// blocked (deterministically, by file name) so it stays `Launching`, and
/// one that launches and fully embeds - and checks that `poll_embeds`,
/// `close_viewer` and `release_all_embeds` each only ever touch the one
/// viewer their own state actually calls for.
#[test]
fn three_viewers_in_different_embed_states_do_not_cross_contaminate() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    // Viewer C: the launch itself fails at once -> `Failed`. A genuine
    // launch error (`HostError::Launch`), not `Cancelled` - since the
    // ux-review follow-up to T213 (`src/viewer/embed.rs`), `Cancelled`
    // moves to its own, distinct `EmbedState::Cancelled` (the user's own
    // choice, not a failure), which this test is not about.
    host.set_result_for_file("fail.jpg", Err(HostError::Launch("boom".to_string())));
    put_file_and_set_cursor(left_dir.path(), &mut state, "fail.jpg", b"c");
    state.dispatch(Command::View);
    let id_c = state.viewers.last().expect("viewer C opened").id;
    state.embed_host_window(id_c, Some(HostWindow(30)), Instant::now());
    wait_until_left_launching(&mut state, id_c, Duration::from_secs(5));
    assert!(
        matches!(embed_state(&state, id_c), EmbedState::Failed(_)),
        "viewer C must have failed"
    );

    // Viewer B: the launch blocks (by file name, so this is independent of
    // real thread scheduling order relative to A/C below) -> stays
    // `Launching` until explicitly released at the end of this test.
    let gate = host.gate_file("wait.png");
    put_file_and_set_cursor(left_dir.path(), &mut state, "wait.png", b"b");
    state.dispatch(Command::View);
    let id_b = state.viewers.last().expect("viewer B opened").id;
    state.embed_host_window(id_b, Some(HostWindow(31)), Instant::now());
    // `set_host_window` moves the session to `Launching` synchronously,
    // before the background thread is even spawned - no race here.
    assert!(matches!(embed_state(&state, id_b), EmbedState::Launching));

    // Viewer A: launches normally and fully embeds.
    put_file_and_set_cursor(left_dir.path(), &mut state, "ok.gif", b"a");
    state.dispatch(Command::View);
    let id_a = state.viewers.last().expect("viewer A opened").id;
    state.embed_host_window(id_a, Some(HostWindow(32)), Instant::now());
    wait_until_left_launching(&mut state, id_a, Duration::from_secs(5));
    let pid_a = match embed_state(&state, id_a) {
        EmbedState::Searching { app, .. } => app.pid.expect("pid"),
        other => panic!("expected Searching for viewer A, got {other:?}"),
    };
    host.set_window_ready(pid_a);
    state.poll_embeds(Instant::now());
    assert!(matches!(
        embed_state(&state, id_a),
        EmbedState::Embedded { .. }
    ));

    // B and C must be exactly where they were - A's own polls must not have
    // touched them at all.
    assert!(
        matches!(embed_state(&state, id_b), EmbedState::Launching),
        "viewer B must be untouched by viewer A's own poll_embeds pass"
    );
    assert!(matches!(embed_state(&state, id_c), EmbedState::Failed(_)));

    // Closing the Failed viewer (C) must never call release(), and must not
    // disturb A (Embedded) or B (still Launching).
    host.clear_calls();
    state.close_viewer(id_c);
    assert!(
        host.calls().iter().all(|c| !c.starts_with("release(")),
        "closing a Failed viewer must never call release(): {:?}",
        host.calls()
    );
    assert!(state.viewers.iter().any(|v| v.id == id_a));
    assert!(state.viewers.iter().any(|v| v.id == id_b));
    assert!(matches!(
        embed_state(&state, id_a),
        EmbedState::Embedded { .. }
    ));
    assert!(matches!(embed_state(&state, id_b), EmbedState::Launching));

    // Now let B's launch actually proceed - it must resolve independently
    // of A's own already-Embedded state.
    gate.send(()).expect("open the gate for viewer B");
    wait_until_left_launching(&mut state, id_b, Duration::from_secs(5));
    assert!(
        matches!(embed_state(&state, id_b), EmbedState::Searching { .. }),
        "viewer B has no find_window target configured, so it must stay Searching"
    );
    assert!(
        matches!(embed_state(&state, id_a), EmbedState::Embedded { .. }),
        "viewer A must still be Embedded, unaffected by viewer B's own transition"
    );

    // `release_all_embeds`: only A (truly `Embedded`) must ever call
    // `host.release` - B (`Searching`) has nothing to give back.
    host.clear_calls();
    state.release_all_embeds();
    let releases = host
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("release("))
        .count();
    assert_eq!(
        releases, 1,
        "exactly the one truly-Embedded viewer must be released"
    );
    assert_eq!(
        state.viewers.len(),
        2,
        "release_all_embeds must not close any viewer itself"
    );
    for v in &state.viewers {
        assert!(
            v.embed.is_none(),
            "release_all_embeds must take every embed session it finds, Embedded or not"
        );
    }
}

// ---- Focus 3: the setting toggled mid-session ----------------------------

/// Setting on, a viewer opens and fully embeds, then the setting is turned
/// off. The already-open viewer must keep running exactly as before - the
/// setting is only ever consulted once, at open time.
#[test]
fn toggling_the_setting_off_mid_session_does_not_retroactively_un_embed_a_viewer() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(left_dir.path(), &mut state, "already.jpg", b"x");
    state.dispatch(Command::View);
    let id = state.viewers.last().expect("viewer opened").id;
    assert!(state.viewers.last().unwrap().embed.is_some());

    state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
    wait_until_left_launching(&mut state, id, Duration::from_secs(5));
    let pid = match embed_state(&state, id) {
        EmbedState::Searching { app, .. } => app.pid.expect("pid"),
        other => panic!("expected Searching, got {other:?}"),
    };
    host.set_window_ready(pid);
    state.poll_embeds(Instant::now());
    assert!(matches!(
        embed_state(&state, id),
        EmbedState::Embedded { .. }
    ));

    // Toggle the setting off *after* this viewer already embedded.
    state.settings.programs.embed_external_viewers = false;

    state.poll_embeds(Instant::now() + EMBED_ALIVE_POLL_INTERVAL);
    assert!(
        matches!(embed_state(&state, id), EmbedState::Embedded { .. }),
        "an already-embedded viewer must not be retroactively un-embedded by \
         toggling the setting off"
    );
    assert_eq!(
        state
            .viewers
            .last()
            .unwrap()
            .embed
            .as_ref()
            .unwrap()
            .message(),
        None,
        "still showing only the embedded application, not Text mode"
    );

    host.clear_calls();
    state.close_viewer(id);
    assert!(
        host.calls().iter().any(|c| c.starts_with("release(")),
        "closing it afterwards must still release it normally: {:?}",
        host.calls()
    );
}

/// Setting off, a viewer opens with no embed attempt at all, then the
/// setting is turned on and a *new* file is opened. The new viewer must
/// attempt to embed; the earlier one must stay untouched.
#[test]
fn toggling_the_setting_on_mid_session_only_affects_viewers_opened_afterwards() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    // `embed_external_viewers` starts at its default, `false`.
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(left_dir.path(), &mut state, "before.jpg", b"x");
    state.dispatch(Command::View);
    let id_before = state.viewers.last().expect("viewer opened").id;
    assert!(
        state.viewers.last().unwrap().embed.is_none(),
        "the setting is off: no embed attempt"
    );
    assert!(host.calls().is_empty());

    state.settings.programs.embed_external_viewers = true;
    put_file_and_set_cursor(left_dir.path(), &mut state, "after.jpg", b"y");
    state.dispatch(Command::View);
    let id_after = state.viewers.last().expect("second viewer opened").id;
    assert!(
        state
            .viewers
            .iter()
            .find(|v| v.id == id_after)
            .unwrap()
            .embed
            .is_some(),
        "the setting is now on: the new viewer must attempt to embed"
    );

    assert!(
        state
            .viewers
            .iter()
            .find(|v| v.id == id_before)
            .unwrap()
            .embed
            .is_none(),
        "the earlier viewer must never be retroactively embedded"
    );
}

// ---- Focus 5: release_all_embeds with zero viewers -----------------------

#[test]
fn release_all_embeds_is_a_true_no_op_with_no_viewers_open() {
    let (_left_dir, _right_dir, mut state) = two_panel_state();
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();
    assert!(state.viewers.is_empty());

    let start = Instant::now();
    state.release_all_embeds();
    let elapsed = start.elapsed();

    assert!(state.viewers.is_empty());
    assert!(
        host.calls().is_empty(),
        "no host call must ever happen with no viewers open: {:?}",
        host.calls()
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "release_all_embeds with no viewers must return immediately, not block: {elapsed:?}"
    );

    // Idempotent - a second call is still a no-op.
    state.release_all_embeds();
    assert!(state.viewers.is_empty());
    assert!(host.calls().is_empty());
}

// ---- Focus 6: a successful launch that still times out, through the real
// background thread ---------------------------------------------------------

/// A launch that succeeds (a real pid, through the real `embed_host_window`-
/// spawned background thread) but whose window is never found - the search
/// must still time out to `Fallback` at exactly `EMBED_FIND_TIMEOUT`, and
/// `close_viewer` on the resulting `Fallback` session must never call
/// `release`.
#[test]
fn a_successful_launch_whose_window_is_never_found_times_out_to_fallback() {
    let (left_dir, _right_dir, mut state) = two_panel_state();
    state.settings.programs.embed_external_viewers = true;
    let host = Arc::new(Fake::new());
    state.app_host = host.clone();

    put_file_and_set_cursor(left_dir.path(), &mut state, "movie.webm", b"stream");
    state.dispatch(Command::View);
    let id = state.viewers.last().expect("viewer opened").id;
    {
        let embed = state
            .viewers
            .last()
            .unwrap()
            .embed
            .as_ref()
            .expect("movie.webm is one of F42.3's video types");
        assert!(matches!(embed.state, EmbedState::WaitingForHost { .. }));
        assert_eq!(
            embed.message(),
            Some("Opening movie.webm with its default application...".to_string())
        );
    }

    state.embed_host_window(id, Some(HostWindow(77)), Instant::now());
    wait_until_left_launching(&mut state, id, Duration::from_secs(5));

    let since = match embed_state(&state, id) {
        EmbedState::Searching { since, .. } => *since,
        other => panic!("expected Searching after a successful launch, got {other:?}"),
    };
    assert_eq!(
        state
            .viewers
            .last()
            .unwrap()
            .embed
            .as_ref()
            .unwrap()
            .message(),
        Some("Opening movie.webm with its default application...".to_string()),
        "Searching still shows the Opening... message"
    );
    assert_eq!(
        host.calls()
            .iter()
            .filter(|c| c.starts_with("launch("))
            .count(),
        1,
        "exactly one real launch thread must have run: {:?}",
        host.calls()
    );

    // No `find_window_at_poll` target was ever configured for this pid -
    // every poll must report "not found" right up to (but not past) the
    // timeout boundary.
    state.poll_embeds(since + EMBED_FIND_TIMEOUT - Duration::from_millis(1));
    assert!(
        matches!(embed_state(&state, id), EmbedState::Searching { .. }),
        "1ms under EMBED_FIND_TIMEOUT must not yet fall back"
    );
    state.poll_embeds(since + EMBED_FIND_TIMEOUT);
    assert!(
        matches!(embed_state(&state, id), EmbedState::Fallback),
        "exactly EMBED_FIND_TIMEOUT must fall back"
    );
    assert_eq!(
        state
            .viewers
            .last()
            .unwrap()
            .embed
            .as_ref()
            .unwrap()
            .message(),
        Some(
            "movie.webm could not be shown inside this window, so it opened in its own window."
                .to_string()
        )
    );
    assert!(
        host.calls().iter().all(|c| !c.starts_with("embed(")),
        "a timed-out search must never call embed(): {:?}",
        host.calls()
    );

    // Fallback is final, and closing it afterwards must never call
    // release() - nothing was ever actually embedded.
    host.clear_calls();
    state.close_viewer(id);
    assert!(
        host.calls().is_empty(),
        "closing a Fallback viewer must never touch the host at all: {:?}",
        host.calls()
    );
}
