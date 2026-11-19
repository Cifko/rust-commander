//! Independent acceptance tests for T211 (F42), the egui-free embed core in
//! `src/viewer/embed.rs`. These deliberately live in a *different* crate
//! (an integration test, per tests/-layout convention) from the module's own
//! `#[cfg(test)]` unit tests, so they:
//! - exercise `EmbedHandle`/`LaunchedApp`'s privacy from genuinely outside
//!   the defining module (see the compile-fail probe recorded in this
//!   task's report - a real literal-construction attempt from this file
//!   does not compile, which is the point; it cannot be checked in as a
//!   permanent test since it must not compile);
//! - re-derive the F42.3/F22.3 security invariant and the 5.22 state-machine
//!   rules independently, with different literals/timings from
//!   `src/viewer/embed.rs`'s own unit tests, per this project's tester
//!   convention of not just trusting the prior round's own tests.
//!
//! Sources: docs/DESIGN.md F42.3/F42.4/F42.5/F42.7/F42.9, Q234-Q239, Q241,
//! and 5.22 "Additions and rules for F42".

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use commander::viewer::embed::{
    is_embeddable_name, EmbedHandle, EmbedSession, EmbedState, ExternalAppHost, ForeignWindow,
    HostError, HostWindow, LaunchedApp, PhysRect, EMBEDDABLE_EXTENSIONS, EMBED_FIND_TIMEOUT,
    HOST_WINDOW_TIMEOUT,
};

// ---- A small, independent fake host (deliberately not reusing the one in
// embed.rs's own #[cfg(test)] module, so a bug shared by both fakes can't
// hide a real bug) -----------------------------------------------------

struct Fake {
    find_at: Mutex<Option<u32>>,
    polls: Mutex<u32>,
    exited: Mutex<bool>,
    is_alive: Mutex<bool>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            find_at: Mutex::new(None),
            polls: Mutex::new(0),
            exited: Mutex::new(false),
            is_alive: Mutex::new(true),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

impl ExternalAppHost for Fake {
    fn supported(&self) -> bool {
        true
    }

    fn launch(&self, _file: &Path, _cwd: &Path) -> Result<LaunchedApp, HostError> {
        Err(HostError::Other("unused".into()))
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

    fn find_window(&self, _app: &LaunchedApp) -> Option<ForeignWindow> {
        let mut polls = self.polls.lock().unwrap();
        *polls += 1;
        let n = *polls;
        drop(polls);
        let hit = *self.find_at.lock().unwrap() == Some(n);
        self.calls.lock().unwrap().push(format!("find({n})"));
        hit.then_some(ForeignWindow(42))
    }

    fn has_exited(&self, _app: &LaunchedApp) -> bool {
        *self.exited.lock().unwrap()
    }

    fn embed(&self, child: ForeignWindow, _parent: HostWindow) -> Result<EmbedHandle, HostError> {
        self.calls.lock().unwrap().push("embed".into());
        Ok(EmbedHandle::new(child))
    }

    fn place(&self, h: &EmbedHandle, rect: PhysRect) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("place({:?},{rect:?})", h.window));
    }

    fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
        self.calls.lock().unwrap().push("is_alive".into());
        *self.is_alive.lock().unwrap()
    }

    fn release(&self, h: EmbedHandle) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("release({:?})", h.window));
    }
}

fn session(now: Instant) -> EmbedSession {
    EmbedSession::new(
        std::path::PathBuf::from(r"D:\x\clip.mkv"),
        "clip.mkv".to_string(),
        now,
    )
}

/// Drives a session all the way to `Embedded`, using `find_at_poll`.
fn embedded(host: &Fake, base: Instant, find_at_poll: u32) -> EmbedSession {
    *host.find_at.lock().unwrap() = Some(find_at_poll);
    let mut s = session(base);
    s.set_host_window(Some(HostWindow(99)), base);
    s.on_launched(Ok(LaunchedApp::new(Some(555))), host, base);
    assert!(matches!(s.state, EmbedState::Searching { .. }));
    for i in 1..=find_at_poll {
        s.poll(host, base + Duration::from_millis(i as u64));
    }
    assert!(
        matches!(s.state, EmbedState::Embedded { .. }),
        "expected Embedded, got {:?}",
        s.state
    );
    s
}

// ---- F42.3 / security invariant (different literals from the unit tests) --

/// F22.3's own program-extension list, hardcoded directly from the design
/// text (docs/DESIGN.md F22.3 / Q79), *not* derived from
/// `launch::is_program_file` - this way a bug in that function itself could
/// never mask a real overlap, which is the whole point of testing the
/// invariant "independently".
const F22_3_PROGRAM_EXTENSIONS: &[&str] = &[
    "com", "exe", "bat", "cmd", "vbs", "vbe", "js", "jse", "wsf", "wsh", "msc", "msi", "scr", "lnk",
];

#[test]
fn embeddable_extensions_exactly_match_f42_3_and_have_the_right_count() {
    // F42.3's four groups, counted directly from docs/DESIGN.md: 14 images +
    // 11 video + 9 audio + 13 documents = 47. A different total from this
    // would mean the constant drifted from the design text in either
    // direction (missing or extra entries).
    assert_eq!(
        EMBEDDABLE_EXTENSIONS.len(),
        47,
        "F42.3's list has 47 entries; got {:?}",
        EMBEDDABLE_EXTENSIONS
    );

    let expected: &[&str] = &[
        "bmp", "gif", "jpg", "jpeg", "jpe", "jfif", "png", "tif", "tiff", "webp", "heic", "heif",
        "avif", "ico", "mp4", "m4v", "mkv", "avi", "mov", "wmv", "webm", "mpg", "mpeg", "flv",
        "3gp", "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "wma", "pdf", "xps",
        "oxps", "epub", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp",
    ];
    let mut got: Vec<&str> = EMBEDDABLE_EXTENSIONS.to_vec();
    let mut want: Vec<&str> = expected.to_vec();
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want, "EMBEDDABLE_EXTENSIONS must match F42.3 exactly");
}

/// Direct, independent set-overlap check against the hardcoded F22.3 list
/// above - the security-relevant invariant (F42.10: "F42 can never run a
/// program") - rather than routing through `launch::is_program_file`, whose
/// own correctness this test does not want to depend on.
#[test]
fn embeddable_extensions_share_nothing_with_f22_3_program_extensions() {
    for program_ext in F22_3_PROGRAM_EXTENSIONS {
        assert!(
            !EMBEDDABLE_EXTENSIONS
                .iter()
                .any(|e| e.eq_ignore_ascii_case(program_ext)),
            "F22.3 program extension {program_ext:?} must not be embeddable"
        );
    }
}

/// `is_embeddable_name` with literals not used by the module's own unit
/// tests, including mixed case and a doubled extension.
#[test]
fn is_embeddable_name_with_independent_literals() {
    assert!(is_embeddable_name("movie.MKV"));
    assert!(is_embeddable_name("report.Docx"));
    assert!(is_embeddable_name("archive.backup.epub"));
    assert!(!is_embeddable_name("installer.msi"));
    assert!(!is_embeddable_name("script.VBS"));
    assert!(!is_embeddable_name(".hidden"));
    assert!(!is_embeddable_name(""));
}

// ---- HostError -> Failed, with different literals ----------------------

#[test]
fn on_launched_hung_and_not_embeddable_and_access_denied_all_go_to_failed_with_sensible_text() {
    let base = Instant::now();
    let host = Fake::new();

    let mut hung = session(base);
    hung.set_host_window(Some(HostWindow(1)), base);
    hung.on_launched(Err(HostError::Hung), &host, base);
    assert!(matches!(hung.state, EmbedState::Failed(_)));
    let m = hung.message().expect("Failed must have a message");
    assert!(
        m.contains("clip.mkv"),
        "message should name the file: {m:?}"
    );

    let mut not_embeddable = session(base);
    not_embeddable.set_host_window(Some(HostWindow(1)), base);
    not_embeddable.on_launched(Err(HostError::NotEmbeddable), &host, base);
    assert!(matches!(not_embeddable.state, EmbedState::Failed(_)));

    let mut denied = session(base);
    denied.set_host_window(Some(HostWindow(1)), base);
    denied.on_launched(Err(HostError::AccessDenied), &host, base);
    assert!(matches!(denied.state, EmbedState::Failed(_)));

    let mut unsupported = session(base);
    unsupported.set_host_window(Some(HostWindow(1)), base);
    unsupported.on_launched(Err(HostError::Unsupported), &host, base);
    assert!(matches!(unsupported.state, EmbedState::Failed(_)));

    // A different OS-reason literal than the module's own unit tests use.
    let mut other = session(base);
    other.set_host_window(Some(HostWindow(1)), base);
    other.on_launched(
        Err(HostError::Other("The parameter is incorrect.".to_string())),
        &host,
        base,
    );
    assert!(matches!(other.state, EmbedState::Failed(_)));
    assert_eq!(
        other.message(),
        Some(
            "Cannot open clip.mkv with its default application: The parameter is incorrect."
                .to_string()
        )
    );

    // None of these must ever be reported as "opened in its own window"
    // (Fallback's own message would be a lie for a launch()-side failure).
    for s in [&hung, &not_embeddable, &denied, &unsupported, &other] {
        let msg = s.message().unwrap_or_default();
        assert!(
            !msg.contains("opened in its own window"),
            "a HostError must never render as Fallback's message: {msg:?}"
        );
    }
}

// ---- Timeout boundaries, with different literals ------------------------

#[test]
fn host_window_wait_expired_boundary_with_independent_literals() {
    let base = Instant::now();
    let s = session(base);
    assert!(!s.host_window_wait_expired(base + Duration::from_millis(1)));
    assert!(!s.host_window_wait_expired(base + Duration::from_millis(1999)));
    assert!(s.host_window_wait_expired(base + HOST_WINDOW_TIMEOUT));
    assert!(s.host_window_wait_expired(base + Duration::from_millis(2001)));
}

#[test]
fn embed_find_timeout_boundary_with_independent_literals_and_never_found_window() {
    let base = Instant::now();
    let host = Fake::new();
    // Never scripts a find hit at all (`find_at` stays `None`), covering a
    // genuinely different case from the module's own "found on poll 3"-style
    // tests: the window is simply never found, for the whole 10s.
    let mut s = session(base);
    s.set_host_window(Some(HostWindow(3)), base);
    s.on_launched(Ok(LaunchedApp::new(Some(77))), &host, base);
    assert!(matches!(s.state, EmbedState::Searching { .. }));

    s.poll(&host, base + Duration::from_millis(9_999));
    assert!(
        matches!(s.state, EmbedState::Searching { .. }),
        "9.999s must not time out"
    );
    s.poll(&host, base + EMBED_FIND_TIMEOUT);
    assert!(
        matches!(s.state, EmbedState::Fallback),
        "exactly EMBED_FIND_TIMEOUT must time out"
    );
    // Even if the fake were to report a window after this, poll is a no-op
    // now (Fallback is final) - confirmed by polling once more with a find
    // scripted and checking nothing changes.
    *host.find_at.lock().unwrap() = Some(1_000_000);
    s.poll(&host, base + Duration::from_secs(20));
    assert!(matches!(s.state, EmbedState::Fallback));
}

// ---- Embedded: is_alive gating, with different offsets ------------------

#[test]
fn poll_embedded_is_alive_gating_with_independent_offsets() {
    let base = Instant::now();
    let host = Fake::new();
    // Enters Embedded via a poll at base + 1ms (find_at_poll = 1).
    let entered_at = base + Duration::from_millis(1);
    let mut s = embedded(&host, base, 1);
    host.clear();

    // 450ms since entry: must not check yet (different offset from the
    // module's own 499ms boundary probe).
    s.poll(&host, entered_at + Duration::from_millis(450));
    assert!(host.calls().iter().all(|c| c != "is_alive"));
    assert!(matches!(s.state, EmbedState::Embedded { .. }));

    // Exactly 500ms since entry: must check, and must stay Embedded (alive).
    s.poll(&host, entered_at + Duration::from_millis(500));
    assert_eq!(host.calls().iter().filter(|c| *c == "is_alive").count(), 1);
    assert!(matches!(s.state, EmbedState::Embedded { .. }));

    // `last_alive_check` must have advanced to ~500ms-since-entry, not
    // stayed pinned at entry: a poll 250ms later (750ms since entry, only
    // 250ms since the real check) must not re-check.
    host.clear();
    s.poll(&host, entered_at + Duration::from_millis(750));
    assert!(
        host.calls().iter().all(|c| c != "is_alive"),
        "last_alive_check must have advanced past the entry time: {:?}",
        host.calls()
    );

    // 500ms after *that* check (1000ms since entry) must check again.
    s.poll(&host, entered_at + Duration::from_millis(1000));
    assert!(host.calls().iter().any(|c| c == "is_alive"));
}

#[test]
fn poll_embedded_not_alive_drops_handle_without_release_independent() {
    let base = Instant::now();
    let host = Fake::new();
    let mut s = embedded(&host, base, 2);
    let entered_at = base + Duration::from_millis(2);

    *host.is_alive.lock().unwrap() = false;
    host.clear();
    s.poll(&host, entered_at + Duration::from_millis(500));
    assert!(matches!(s.state, EmbedState::Closed));
    assert!(
        host.calls().iter().all(|c| !c.starts_with("release")),
        "Closed must be reached without ever calling release(): {:?}",
        host.calls()
    );

    // And `release()` on the now-`Closed` session still must not call it.
    host.clear();
    s.release(&host);
    assert!(host.calls().is_empty());
}

// ---- release(): only from Embedded ---------------------------------------

#[test]
fn release_from_waiting_launching_and_fallback_never_calls_host_release() {
    let base = Instant::now();

    let host1 = Fake::new();
    let waiting = session(base);
    waiting.release(&host1);
    assert!(host1.calls().is_empty());

    let host2 = Fake::new();
    let mut launching = session(base);
    launching.set_host_window(Some(HostWindow(5)), base);
    assert!(matches!(launching.state, EmbedState::Launching));
    launching.release(&host2);
    assert!(host2.calls().is_empty());

    let host3 = Fake::new();
    let mut fallback = session(base);
    fallback.set_host_window(Some(HostWindow(5)), base);
    // pid == None forces Fallback straight from on_launched.
    fallback.on_launched(Ok(LaunchedApp::new(None)), &host3, base);
    assert!(matches!(fallback.state, EmbedState::Fallback));
    fallback.release(&host3);
    assert!(host3.calls().is_empty());
}

#[test]
fn release_from_embedded_calls_host_release_exactly_once() {
    let base = Instant::now();
    let host = Fake::new();
    let s = embedded(&host, base, 4);
    host.clear();
    s.release(&host);
    let releases: Vec<_> = host
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("release"))
        .collect();
    assert_eq!(releases, vec!["release(ForeignWindow(42))".to_string()]);
}

// ---- track(): place() only on change --------------------------------------

#[test]
fn track_only_places_on_an_actual_change_with_a_back_and_forth_sequence() {
    let base = Instant::now();
    let host = Fake::new();
    let mut s = embedded(&host, base, 1);
    host.clear();

    let a = PhysRect {
        x: 10,
        y: 20,
        w: 300,
        h: 400,
    };
    let b = PhysRect {
        x: 10,
        y: 20,
        w: 320,
        h: 400,
    };

    s.track(&host, a); // 1st call: no previous rect -> places.
    s.track(&host, a); // unchanged -> no call.
    s.track(&host, b); // changed -> places.
    s.track(&host, b); // unchanged -> no call.
    s.track(&host, a); // changed back -> places again (not deduped against
                       // the original rect from two calls ago).

    let places: Vec<_> = host
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("place"))
        .collect();
    assert_eq!(
        places.len(),
        3,
        "expected exactly 3 place() calls for A, B, A: {places:?}"
    );
}

#[test]
fn track_before_embedded_and_after_closed_never_calls_place() {
    let base = Instant::now();
    let host = Fake::new();
    let rect = PhysRect {
        x: 0,
        y: 0,
        w: 50,
        h: 50,
    };

    let mut waiting = session(base);
    waiting.track(&host, rect);
    assert!(host.calls().is_empty());

    let mut closed = embedded(&host, base, 1);
    let entered_at = base + Duration::from_millis(1);
    *host.is_alive.lock().unwrap() = false;
    closed.poll(&host, entered_at + Duration::from_millis(500));
    assert!(matches!(closed.state, EmbedState::Closed));
    host.clear();
    closed.track(&host, rect);
    assert!(host.calls().is_empty());
}
