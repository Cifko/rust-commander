//! F42's embedded external viewers: the egui-free core (T211). This module
//! has no dependency on `egui` or any OS API - it is pure state-machine and
//! string logic, built so [`EmbedSession`]'s every transition can be driven
//! and checked with a fake [`ExternalAppHost`] and hand-built [`Instant`]s,
//! with zero real process or window involved.
//!
//! What is *not* here, because it belongs to later tasks:
//! - T212 (`app.rs`) wires `Viewer::embed`, spawns the background
//!   `host.launch` thread, and drives [`EmbedSession::poll`]/[`EmbedSession::
//!   track`]/[`EmbedSession::release`] from `AppState`.
//! - T213 (`ui/viewer_view.rs`) finds the viewer's own native window (Q236)
//!   and feeds it to [`EmbedSession::set_host_window`], renders
//!   [`EmbedSession::message`], and calls [`EmbedSession::track`] with the
//!   content rect each frame.
//! - T214 (`viewer/embed_windows.rs`) is the real, Windows-only
//!   [`ExternalAppHost`] (`Win32AppHost`), built from module-private
//!   `extern "system"` blocks (Q240). This module still has no `extern
//!   "system"` block of its own - the only Windows-specific thing here is
//!   [`LaunchedApp`]'s own `Drop` closing its real process handle, via a
//!   `#[cfg(windows)]` call into `embed_windows.rs`'s own safe wrapper
//!   around its `CloseHandle` block.
//!
//! Sources: SPEC item 40, F42, 5.22.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Q237: how long [`EmbedSession::poll`] keeps looking for the launched
/// application's own top-level window before giving up (F42.5).
pub const EMBED_FIND_TIMEOUT: Duration = Duration::from_secs(10);

/// Q236: how long the UI waits for a focus-event-driven report of the
/// viewer's own native window before falling back to [`ExternalAppHost::
/// own_windows_titled`]. Consumed by [`EmbedSession::host_window_wait_
/// expired`].
pub const HOST_WINDOW_TIMEOUT: Duration = Duration::from_secs(2);

/// 5.22: "poll while Embedded: at most every 500 ms" - the minimum gap
/// between two `host.is_alive` calls while [`EmbedState::Embedded`], so a
/// frame that merely resizes or moves the mouse (and so repaints, possibly
/// every frame) does not also re-check aliveness every single time.
pub const EMBED_ALIVE_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// F42.3's fixed file-type list, lowercase. Deliberately contains no
/// program extension (checked by a test against [`crate::launch::
/// is_program_file`]) - F42 can never run a program (F42.10).
pub const EMBEDDABLE_EXTENSIONS: &[&str] = &[
    // images
    "bmp", "gif", "jpg", "jpeg", "jpe", "jfif", "png", "tif", "tiff", "webp", "heic", "heif",
    "avif", "ico", // video
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "webm", "mpg", "mpeg", "flv", "3gp", // audio
    "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "wma", // documents
    "pdf", "xps", "oxps", "epub", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp",
];

/// F42.3: whether `name`'s extension, compared ignoring ASCII case, is one
/// of [`EMBEDDABLE_EXTENSIONS`]. A name with no extension (or an empty one,
/// such as a trailing dot) is never embeddable - mirrors `launch::
/// is_program_file`'s own rule.
pub fn is_embeddable_name(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    EMBEDDABLE_EXTENSIONS
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(ext))
}

/// Our own viewer window's native handle (an `HWND`, Q236), opaque outside
/// `embed_windows.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostWindow(pub isize);

/// The launched external application's own top-level window (Q237), opaque
/// outside `embed_windows.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForeignWindow(pub isize);

/// A rect in physical pixels (F42.4: "fills the content area exactly ...
/// in physical pixels for the window's own scale").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// T214: the real Win32 process handle a [`LaunchedApp`] owns (the
/// `SHELLEXECUTEINFOW::hProcess` value `Win32AppHost::launch` gets back when
/// there is one, Q235), closed exactly once when the owning `LaunchedApp` is
/// dropped (5.22 `LaunchedApp`: "closed on drop"). `None` for every
/// `LaunchedApp` built through the public [`LaunchedApp::new`] (every test,
/// `NoAppHost`, and `Win32AppHost::launch`'s own DDE/Store/existing-instance
/// case, where `hProcess` is null) - the actual `CloseHandle` call lives
/// entirely in `embed_windows.rs`, the only module with Win32 API access
/// (Q240); this type only ever carries the raw handle value across the
/// module boundary as a plain `isize`, never calling into Win32 itself.
#[derive(Debug, PartialEq, Eq)]
struct OsHandle(Option<isize>);

impl Drop for OsHandle {
    fn drop(&mut self) {
        if let Some(raw) = self.0.take() {
            // SAFETY (Windows only): `raw` is this `OsHandle`'s own live
            // `SHELLEXECUTEINFOW::hProcess` value from `Win32AppHost::launch`
            // (T214), owned by this `OsHandle` and not yet closed - the
            // `Option::take` above guarantees `Drop::drop` can only ever
            // reach this call once per value (a second `drop` call sees
            // `None` and skips it entirely), satisfying `close_process_
            // handle`'s own `# Safety` contract (`embed_windows.rs`): a live,
            // not-yet-closed handle owned by this call, closed exactly once.
            #[cfg(windows)]
            unsafe {
                crate::viewer::embed_windows::close_process_handle(raw);
            }
            #[cfg(not(windows))]
            let _ = raw;
        }
    }
}

/// What [`ExternalAppHost::launch`] produces on success (Q235).
///
/// Deliberately not `#[non_exhaustive]`: that attribute only blocks literal
/// construction from *other crates* (e.g. `tests/*.rs`, each its own
/// crate), but still allows it from any module inside this crate - which
/// would leave a later sibling module (T214's `embed_windows.rs`) free to
/// build one by literal and silently skip whatever private field it adds.
/// The private `os` field below blocks literal construction from every
/// module but this one, sibling or not - `Win32AppHost::launch` (T214) goes
/// through [`LaunchedApp::with_handle`] instead.
#[derive(Debug, PartialEq, Eq)]
pub struct LaunchedApp {
    /// `None` means "nothing to track" (Q235: a DDE hand-off, a Store app,
    /// or an existing instance taking the file over) - F42.5's fallback.
    pub pid: Option<u32>,
    /// The real Win32 process handle (T214), or `None` on every platform/test
    /// path that never had one. Private so this struct cannot be built via a
    /// public literal (see the struct's own doc comment) - use
    /// [`LaunchedApp::new`] or [`LaunchedApp::with_handle`].
    os: OsHandle,
}

impl LaunchedApp {
    /// The only way to build one outside this module from a platform/test
    /// seam with no real process handle - every test, `NoAppHost`, and
    /// `Win32AppHost::launch`'s own no-`hProcess` case (Q235).
    pub fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            os: OsHandle(None),
        }
    }

    /// T214: `Win32AppHost::launch`'s own counterpart to [`LaunchedApp::new`],
    /// used whenever `SHELLEXECUTEINFOW::hProcess` comes back non-null
    /// (Q235) - `handle` is that raw value, closed on drop (`OsHandle`'s own
    /// doc comment). `pub(crate)`, not `pub`: nothing outside this crate's
    /// own Windows backend ever needs to build one of these.
    ///
    /// # Safety
    ///
    /// `handle` must be a still-open Win32 process handle that the caller
    /// exclusively owns and is transferring to the returned `LaunchedApp` -
    /// its `Drop` (via `OsHandle`) will close it exactly once. Review round 2
    /// (MINOR 7): `unsafe fn`, not a safe wrapper, since nothing about this
    /// function's own signature (a bare `isize`) can enforce that contract
    /// itself - the one real call site (`Win32AppHost::launch`) is where it
    /// is actually satisfied, by `SEE_MASK_NOCLOSEPROCESS` guaranteeing
    /// `launch` itself owns `hProcess`.
    #[cfg(windows)]
    pub(crate) unsafe fn with_handle(pid: Option<u32>, handle: isize) -> Self {
        Self {
            pid,
            os: OsHandle(Some(handle)),
        }
    }

    /// T214: the raw handle, for `Win32AppHost::has_exited`'s own
    /// `WaitForSingleObject` call. `None` for every `LaunchedApp` built via
    /// [`LaunchedApp::new`] (every test, and Q235's own no-handle cases).
    #[cfg(windows)]
    pub(crate) fn raw_handle(&self) -> Option<isize> {
        self.os.0
    }
}

/// T214: the real Win32 state `Win32AppHost::embed` saves, so
/// `Win32AppHost::release` can restore/reposition the child correctly - see
/// that method's own doc comment for exactly which field it uses and why.
/// `embed`'s *own* rollback (step 6, on a step-4/5 failure) needs none of
/// this: it still has every value as its own local variables at that point
/// (nothing here is built until reparenting has fully succeeded, via
/// [`EmbedHandle::with_saved`]). `host` and `last_rect` are *not* part of
/// 5.22's own original `EmbedHandle` sketch (which only names "saved styles,
/// parent and rect"): `release`'s own detailed spec (5.22 "The real host",
/// not T211's earlier forward-looking guess) moves the child to "the screen
/// rect the viewer's content area had" via `MapWindowPoints(host, 0, ..)` -
/// the *live* content-area rect, which only `place` ever learns (from
/// `EmbedSession::track`). Since `place` takes `&EmbedHandle`, the only place
/// that live rect can be remembered for `release` to read back later is
/// here, in a `Cell` (`EmbedHandle::remember_rect`/`last_rect`).
#[derive(Debug, PartialEq, Eq)]
struct SavedWindowState {
    /// The host window `embed` reparented into - needed again by `release`'s
    /// own `MapWindowPoints(host, 0, ..)` call.
    host: HostWindow,
    /// `GetWindowLongPtrW(GWL_STYLE)`, before `strip_frame_styles`.
    style: isize,
    /// `GetWindowLongPtrW(GWL_EXSTYLE)`, before `strip_frame_ex_styles`.
    ex_style: isize,
    /// `GetParent`'s result - `0` means "none" (the window was already
    /// top-level), which doubles as the correct `SetParent` argument to
    /// restore that (Win32 treats a null new-parent as "reparent to the
    /// desktop", i.e. top-level again).
    parent: isize,
    /// `GetWindowRect`, captured by `embed`'s own step 2 before anything else
    /// changed - `(left, top, width, height)`, already in screen coordinates.
    /// `release`'s own *fallback* position, used only when `last_rect` below
    /// is still `None` (review round 2, MINOR 2: a `release` that runs before
    /// `place`/`track` ever ran would otherwise leave the detached window at
    /// its raw, now-misinterpreted host-client-relative coordinates instead
    /// of a sane screen position) - never the primary source once a live
    /// rect exists.
    pre_embed_rect: (i32, i32, i32, i32),
    /// The last content-area rect (host-client physical pixels)
    /// [`EmbedHandle::remember_rect`] was given - `None` until `place` is
    /// first called.
    last_rect: std::cell::Cell<Option<PhysRect>>,
}

/// A window currently embedded in our content area (F42.4), returned by
/// [`ExternalAppHost::embed`] and consumed by [`ExternalAppHost::release`].
///
/// Deliberately neither `Copy` nor `Clone`: `release(h: EmbedHandle)` consumes
/// its handle exactly once, and a copyable/cloneable handle would let a
/// caller call `release` twice on what is conceptually the same reparented
/// window - a genuine double-restore/double-`WM_CLOSE` hazard now that
/// [`SavedWindowState`] holds the real saved styles/parent/rect (T214). See
/// [`LaunchedApp`]'s own doc comment for why `os` is a private field rather
/// than `#[non_exhaustive]` - the same reasoning applies here.
#[derive(Debug, PartialEq, Eq)]
#[allow(
    clippy::manual_non_exhaustive,
    reason = "the private field is deliberately private rather than #[non_exhaustive], \
              to also block literal construction from sibling modules in this crate - see \
              LaunchedApp's own doc comment"
)]
pub struct EmbedHandle {
    pub window: ForeignWindow,
    /// `None` for every `EmbedHandle` built through the public
    /// [`EmbedHandle::new`] (every test, and `NoAppHost`) - `Some` only for
    /// one `Win32AppHost::embed` built via [`EmbedHandle::with_saved`].
    os: Option<SavedWindowState>,
}

impl EmbedHandle {
    /// The only way to build one outside this module from a platform/test
    /// seam with no real Win32 state to restore.
    pub fn new(window: ForeignWindow) -> Self {
        Self { window, os: None }
    }

    /// T214: `Win32AppHost::embed`'s own counterpart to [`EmbedHandle::new`],
    /// built once reparenting has fully succeeded, with everything
    /// [`SavedWindowState`] needs. `pub(crate)`, not `pub`: nothing outside
    /// this crate's own Windows backend ever needs to build one of these.
    #[cfg(windows)]
    pub(crate) fn with_saved(
        window: ForeignWindow,
        host: HostWindow,
        style: isize,
        ex_style: isize,
        parent: isize,
        pre_embed_rect: (i32, i32, i32, i32),
    ) -> Self {
        Self {
            window,
            os: Some(SavedWindowState {
                host,
                style,
                ex_style,
                parent,
                pre_embed_rect,
                last_rect: std::cell::Cell::new(None),
            }),
        }
    }

    /// T214: records the content-area rect `ExternalAppHost::place` was just
    /// given, for `release`'s own later use (`last_rect`, above) - a no-op on
    /// a handle built via [`EmbedHandle::new`] (nothing to restore to begin
    /// with). Takes `&self`, not `&mut self`, matching `ExternalAppHost::
    /// place`'s own `&EmbedHandle` signature - `last_rect`'s `Cell` is what
    /// makes that possible.
    #[cfg(windows)]
    pub(crate) fn remember_rect(&self, rect: PhysRect) {
        if let Some(saved) = &self.os {
            saved.last_rect.set(Some(rect));
        }
    }

    /// T214: the host window `embed` reparented into, for `release`'s own
    /// `MapWindowPoints` call. `None` on a handle built via
    /// [`EmbedHandle::new`].
    #[cfg(windows)]
    pub(crate) fn saved_host(&self) -> Option<HostWindow> {
        self.os.as_ref().map(|s| s.host)
    }

    /// T214: the saved `GWL_STYLE`/`GWL_EXSTYLE`/parent values, for
    /// `release`'s own restore step. `None` on a handle built via
    /// [`EmbedHandle::new`].
    #[cfg(windows)]
    pub(crate) fn saved_state(&self) -> Option<(isize, isize, isize)> {
        self.os.as_ref().map(|s| (s.style, s.ex_style, s.parent))
    }

    /// T214 (review round 2, MINOR 2): the pre-embed `GetWindowRect`,
    /// already in screen coordinates - `release`'s own *fallback* position
    /// when [`EmbedHandle::last_rect`] is still `None` (see
    /// [`SavedWindowState::pre_embed_rect`]'s own doc comment for why).
    /// `None` on a handle built via [`EmbedHandle::new`].
    #[cfg(windows)]
    pub(crate) fn pre_embed_rect(&self) -> Option<(i32, i32, i32, i32)> {
        self.os.as_ref().map(|s| s.pre_embed_rect)
    }

    /// T214: the last rect [`EmbedHandle::remember_rect`] recorded - `None`
    /// either on a handle built via [`EmbedHandle::new`], or before `place`
    /// has ever been called.
    #[cfg(windows)]
    pub(crate) fn last_rect(&self) -> Option<PhysRect> {
        self.os.as_ref().and_then(|s| s.last_rect.get())
    }
}

/// Why a host-level step failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// `ExternalAppHost::supported()` is `false` (F42.11). `EmbedSession`
    /// never actually sees this - F42.2 gates opening an embedded viewer on
    /// `supported()` in the first place - but it is still part of the type
    /// so a host can report it honestly.
    Unsupported,
    /// Q235: the user closed the "How do you want to open this file?"
    /// prompt (`ERROR_CANCELLED`).
    Cancelled,
    /// Q235: any other launch failure. The string is the OS reason.
    Launch(String),
    /// `SetParent` failed because UIPI blocks it (F42.5).
    AccessDenied,
    /// The found window is a Store/UWP frame, `ApplicationFrameWindow`,
    /// which is never reparented (F42.5).
    NotEmbeddable,
    /// `IsHungAppWindow` (F42.9): reparenting/detaching is refused.
    Hung,
    /// Any other `embed`/`release`-side failure. The string is the OS
    /// reason.
    Other(String),
}

/// The seam (CLAUDE.md: headless tests). Every method is non-blocking
/// except `launch`, which the app only ever calls on a background thread
/// (5.22 "Launching").
pub trait ExternalAppHost: Send + Sync + 'static {
    /// F42.2/F42.11: `true` only on Windows.
    fn supported(&self) -> bool;
    /// Q235: opens `file` with its default application, as F22.2 does,
    /// in `cwd`.
    fn launch(&self, file: &Path, cwd: &Path) -> Result<LaunchedApp, HostError>;
    /// Q235: whether `file`'s association is a packaged (Store) app -
    /// skips the 10-second search at once (F42.5).
    fn handler_is_packaged(&self, file: &Path) -> bool;
    /// Q236: the foreground window, accepted only when it is this
    /// process's own window titled `title`.
    fn own_foreground_window(&self, title: &str) -> Option<HostWindow>;
    /// Q236: every top-level window of this process titled `title`.
    fn own_windows_titled(&self, title: &str) -> Vec<HostWindow>;
    /// Q237: one non-blocking pass looking for `app`'s own top-level
    /// window.
    fn find_window(&self, app: &LaunchedApp) -> Option<ForeignWindow>;
    /// A zero-timeout wait: whether `app`'s process has already exited.
    fn has_exited(&self, app: &LaunchedApp) -> bool;
    /// Reparents `child` into `parent`'s content area (F42.4).
    fn embed(&self, child: ForeignWindow, parent: HostWindow) -> Result<EmbedHandle, HostError>;
    /// Moves the embedded window to `rect` (physical pixels),
    /// asynchronously (`SWP_ASYNCWINDOWPOS`, F42.9) so a hung application
    /// never blocks the viewer's own resize.
    fn place(&self, h: &EmbedHandle, rect: PhysRect);
    /// A zero-timeout check: whether the embedded window is both still a
    /// window and its process has not exited.
    fn is_alive(&self, h: &EmbedHandle, app: &LaunchedApp) -> bool;
    /// F42.8: detaches `h`, restores its styles/parent/position, and asks
    /// it to close (`WM_CLOSE`) - never kills the process.
    fn release(&self, h: EmbedHandle);
}

/// F42.11: installed everywhere but Windows (and in every test that does
/// not install a fake host). `supported()` is `false`; every other method
/// is safe to call - each simply has nothing to do, and returns the most
/// conservative answer - but `EmbedSession` never actually calls any of
/// them, since F42.2 gates opening an embedded viewer on `supported()`
/// first.
pub struct NoAppHost;

impl ExternalAppHost for NoAppHost {
    fn supported(&self) -> bool {
        false
    }

    fn launch(&self, _file: &Path, _cwd: &Path) -> Result<LaunchedApp, HostError> {
        Err(HostError::Unsupported)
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
        None
    }

    fn has_exited(&self, _app: &LaunchedApp) -> bool {
        false
    }

    fn embed(&self, _child: ForeignWindow, _parent: HostWindow) -> Result<EmbedHandle, HostError> {
        Err(HostError::Unsupported)
    }

    fn place(&self, _h: &EmbedHandle, _rect: PhysRect) {}

    fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
        false
    }

    fn release(&self, _h: EmbedHandle) {}
}

/// [`EmbedSession`]'s state (5.22). `Fallback`, `Closed`, `Cancelled` and
/// `Failed` are final - nothing moves out of them.
#[derive(Debug)]
pub enum EmbedState {
    /// Before the launch starts: waiting for the UI to report (or give up
    /// finding) our own viewer window (Q236).
    WaitingForHost { since: Instant },
    /// The background thread is running `host.launch`.
    Launching,
    /// `host.launch` succeeded with a process to track; looking for its
    /// window (Q237).
    Searching { app: LaunchedApp, since: Instant },
    /// The application's window is embedded in the viewer's content area.
    Embedded {
        app: LaunchedApp,
        handle: EmbedHandle,
        /// The last physical rect `track` placed the window at - `None`
        /// until the first `track` call, so that first call always places
        /// it (F42.12: "A frame with no size change makes no `place`
        /// call" - the complement, a first/changed frame, always does).
        last_rect: Option<PhysRect>,
        /// When `is_alive` was last actually called - set on entry to
        /// `Embedded` and on every `poll` that re-checks it. 5.22: "poll
        /// while Embedded: at most every 500 ms" ([`EMBED_ALIVE_POLL_
        /// INTERVAL`]), so a frame that merely resizes or moves the mouse
        /// (and so repaints) does not also re-check aliveness.
        last_alive_check: Instant,
    },
    /// F42.5: the application opened (or stays) as its own separate
    /// window.
    Fallback,
    /// F42.7: the embedded application's process exited, or its window was
    /// destroyed.
    Closed,
    /// Q235 (`ERROR_CANCELLED`): the user closed the "How do you want to
    /// open this file?" prompt themselves - their own choice, not a
    /// failure. Kept distinct from [`EmbedState::Failed`] (ux review
    /// follow-up to T213) purely so `ui/viewer_view.rs::show_embedded_body`
    /// can tell the two apart without string-matching the message: this one
    /// shows in `palette.muted_text`, like every other non-error
    /// transitional state, while `Failed`'s genuine launch error alone
    /// shows in `palette.error_text`.
    Cancelled(String),
    /// Q235: the launch itself failed for a real reason (not a user
    /// cancellation, [`EmbedState::Cancelled`]). The full F42.4-style
    /// message [`EmbedSession::message`] shows, in `palette.error_text`.
    Failed(String),
}

/// One embedded-viewer attempt (5.22), owned by `Viewer::embed`. `file` is
/// the real path the application is launched on; `name` is the shown name
/// (F42.2: an archive member or a remote file is judged, and named in every
/// message, by its own name - not the temporary copy's path).
#[derive(Debug)]
pub struct EmbedSession {
    pub file: PathBuf,
    pub name: String,
    pub state: EmbedState,
    pub host_window: Option<HostWindow>,
}

impl EmbedSession {
    /// Starts in [`EmbedState::WaitingForHost`] (Q236 runs before the
    /// launch, so the external application can never take the foreground
    /// first).
    pub fn new(file: PathBuf, name: String, now: Instant) -> Self {
        Self {
            file,
            name,
            state: EmbedState::WaitingForHost { since: now },
            host_window: None,
        }
    }

    /// Q236's own boundary: whether, while still [`EmbedState::
    /// WaitingForHost`], the session has already been waiting at least
    /// [`HOST_WINDOW_TIMEOUT`] for a focus-event report of the viewer's own
    /// window. `false` once the session has moved past `WaitingForHost` -
    /// there is nothing left to time out. The `>=` convention mirrors
    /// `poll`'s own `Searching`/[`EMBED_FIND_TIMEOUT`] check: exactly
    /// `HOST_WINDOW_TIMEOUT` elapsed already counts as timed out, not "one
    /// tick later".
    ///
    /// Not named in 5.22's own sketch of this type - added so the constant
    /// is actually consumable (and testable here, with no UI involved):
    /// `ui/viewer_view.rs` (T213) calls this each frame to decide when to
    /// stop waiting for a focus event and ask `own_windows_titled`
    /// instead, exactly as 5.22's "The UI" rules describe. The decision of
    /// *what* to do once this turns `true` stays entirely in T213; this
    /// method only answers "has it been long enough".
    pub fn host_window_wait_expired(&self, now: Instant) -> bool {
        match self.state {
            EmbedState::WaitingForHost { since } => {
                now.saturating_duration_since(since) >= HOST_WINDOW_TIMEOUT
            }
            _ => false,
        }
    }

    /// The UI reports the host window it found (or that it has none -
    /// `class == EmbeddedWindow`, or gave up after
    /// [`HOST_WINDOW_TIMEOUT`]). A no-op (returns `false`) once the session
    /// has left [`EmbedState::WaitingForHost`] - a late or duplicate report
    /// is simply ignored. Returns `true` exactly when the caller must now
    /// spawn the background `host.launch` thread (5.22 "Launching").
    ///
    /// `None` is treated exactly like `Some` for starting the launch - the
    /// application is opened anyway, as F22.2 would, and
    /// [`EmbedSession::on_launched`] resolves straight to [`EmbedState::
    /// Fallback`] once it arrives, since there is no host window left to
    /// embed into.
    pub fn set_host_window(&mut self, w: Option<HostWindow>, _now: Instant) -> bool {
        if !matches!(self.state, EmbedState::WaitingForHost { .. }) {
            return false;
        }
        self.host_window = w;
        self.state = EmbedState::Launching;
        true
    }

    /// The background launch thread's result arrives. A no-op outside
    /// [`EmbedState::Launching`] - a stale result for a session that has
    /// already moved on for some other reason is simply dropped.
    pub fn on_launched(
        &mut self,
        r: Result<LaunchedApp, HostError>,
        host: &dyn ExternalAppHost,
        now: Instant,
    ) {
        if !matches!(self.state, EmbedState::Launching) {
            return;
        }
        self.state = match r {
            Err(HostError::Cancelled) => EmbedState::Cancelled(cancelled_message(&self.name)),
            Err(HostError::Launch(reason)) => {
                EmbedState::Failed(launch_error_message(&self.name, &reason))
            }
            Err(HostError::Other(reason)) => {
                EmbedState::Failed(launch_error_message(&self.name, &reason))
            }
            // These four variants are more naturally associated with
            // `embed`'s/`release`'s own return type (F42.2 already gates
            // opening an embedded viewer on `supported()`, and only
            // `embed`/`release` deal with an already-found window), but
            // nothing in `ExternalAppHost::launch`'s signature forbids a
            // host from returning one of them from `launch` itself - and
            // this `Result` comes from an external seam (a real host
            // implementation, e.g. T214's future `Win32AppHost`, running on
            // another thread) that this module cannot control. Panicking
            // here would let any such host implementation crash the whole
            // app from the UI thread, so every remaining variant gets its
            // own `Failed` message instead - never `Fallback`, since that
            // state's own message claims the file opened in its own
            // window, which would be false for a `launch()` failure.
            Err(HostError::Unsupported) => EmbedState::Failed(launch_error_message(
                &self.name,
                "embedding is not supported",
            )),
            Err(HostError::AccessDenied) => {
                EmbedState::Failed(launch_error_message(&self.name, "access was denied"))
            }
            Err(HostError::NotEmbeddable) => EmbedState::Failed(launch_error_message(
                &self.name,
                "the window cannot be embedded",
            )),
            Err(HostError::Hung) => EmbedState::Failed(launch_error_message(
                &self.name,
                "the application is not responding",
            )),
            Ok(app) => {
                // F42.5's fallback cases that are already known right when
                // the launch itself returns, before ever looking for a
                // window: no host window to embed into at all (the
                // `EmbeddedWindow`/no-native-window and HOST_WINDOW_TIMEOUT
                // cases, 5.22 "WaitingForHost"), no process to track (Q235:
                // DDE/Store/an existing instance), or a known-packaged
                // handler (Q235: skips the search outright). The last check
                // is short-circuited behind the first two, so a fake host
                // in a test never has to script an answer it would not
                // actually be asked for.
                if self.host_window.is_none()
                    || app.pid.is_none()
                    || host.handler_is_packaged(&self.file)
                {
                    EmbedState::Fallback
                } else {
                    EmbedState::Searching { app, since: now }
                }
            }
        };
    }

    /// One non-blocking pass per frame: `Searching`'s window search/embed
    /// attempt, or `Embedded`'s aliveness check. A no-op in every other
    /// state.
    pub fn poll(&mut self, host: &dyn ExternalAppHost, now: Instant) {
        match &self.state {
            EmbedState::Searching { .. } => self.poll_searching(host, now),
            EmbedState::Embedded { .. } => self.poll_embedded(host, now),
            _ => {}
        }
    }

    /// `Searching`'s own rules (5.22), in order: an exited process with no
    /// window ever found gives up at once; a found window is embedded
    /// (success moves to `Embedded`, failure falls back); otherwise
    /// [`EMBED_FIND_TIMEOUT`] bounds how long the search can run.
    fn poll_searching(&mut self, host: &dyn ExternalAppHost, now: Instant) {
        let EmbedState::Searching { app, since } =
            std::mem::replace(&mut self.state, EmbedState::Closed)
        else {
            unreachable!("poll_searching is only ever called while Searching")
        };
        if host.has_exited(&app) {
            self.state = EmbedState::Fallback;
            return;
        }
        if let Some(fw) = host.find_window(&app) {
            self.state = match self.host_window.and_then(|hw| host.embed(fw, hw).ok()) {
                Some(handle) => EmbedState::Embedded {
                    app,
                    handle,
                    last_rect: None,
                    last_alive_check: now,
                },
                None => EmbedState::Fallback,
            };
            return;
        }
        if now.saturating_duration_since(since) >= EMBED_FIND_TIMEOUT {
            self.state = EmbedState::Fallback;
            return;
        }
        self.state = EmbedState::Searching { app, since };
    }

    /// `Embedded`'s own rule (5.22): `!is_alive` moves to `Closed`, with
    /// the handle (and the tracked `LaunchedApp`) dropped here without
    /// calling `host.release` - the window itself is already gone. The
    /// `is_alive` call itself only actually happens at most once per
    /// [`EMBED_ALIVE_POLL_INTERVAL`] (5.22: "poll while Embedded: at most
    /// every 500 ms") - every other call simply stays `Embedded` without
    /// touching the host at all.
    fn poll_embedded(&mut self, host: &dyn ExternalAppHost, now: Instant) {
        let EmbedState::Embedded {
            app,
            handle,
            last_rect,
            last_alive_check,
        } = std::mem::replace(&mut self.state, EmbedState::Closed)
        else {
            unreachable!("poll_embedded is only ever called while Embedded")
        };
        if now.saturating_duration_since(last_alive_check) < EMBED_ALIVE_POLL_INTERVAL {
            self.state = EmbedState::Embedded {
                app,
                handle,
                last_rect,
                last_alive_check,
            };
            return;
        }
        if host.is_alive(&handle, &app) {
            self.state = EmbedState::Embedded {
                app,
                handle,
                last_rect,
                last_alive_check: now,
            };
        }
        // else: `state` stays `Closed`, set by the `mem::replace` above;
        // `handle`/`app` are simply dropped at the end of this scope.
    }

    /// The UI reports the content rect (physical client pixels, F42.4).
    /// Calls `host.place` only when it actually changed from the last
    /// call, a no-op in every state but `Embedded` (F42.12: "A frame with
    /// no size change makes no `place` call").
    pub fn track(&mut self, host: &dyn ExternalAppHost, rect: PhysRect) {
        if let EmbedState::Embedded {
            handle, last_rect, ..
        } = &mut self.state
        {
            if *last_rect != Some(rect) {
                host.place(handle, rect);
                *last_rect = Some(rect);
            }
        }
    }

    /// F42.8: closes the session. Only `Embedded` has anything to give
    /// back to the host - every other state (including `Closed`, whose
    /// handle was already dropped by `poll_embedded` without a `release`
    /// call) simply drops whatever it is holding.
    pub fn release(self, host: &dyn ExternalAppHost) {
        if let EmbedState::Embedded { handle, .. } = self.state {
            host.release(handle);
        }
    }

    /// The text the content area shows centred (F42.4, F42.5, F42.7, Q235) -
    /// or `None` while `Embedded`, when the content area shows only the
    /// application and no message at all. The UI (`ui/viewer_view.rs::
    /// show_embedded_body`) paints this in `palette.muted_text` for every
    /// state but `Failed` (a genuine launch error, `palette.error_text`) -
    /// `Cancelled`'s own text is the user's own choice, not a failure, so it
    /// stays `muted_text` too.
    pub fn message(&self) -> Option<String> {
        match &self.state {
            EmbedState::WaitingForHost { .. }
            | EmbedState::Launching
            | EmbedState::Searching { .. } => Some(format!(
                "Opening {} with its default application...",
                self.name
            )),
            EmbedState::Embedded { .. } => None,
            EmbedState::Fallback => Some(format!(
                "{} could not be shown inside this window, so it opened in its own window.",
                self.name
            )),
            EmbedState::Closed => {
                Some(format!("The application showing {} was closed.", self.name))
            }
            EmbedState::Cancelled(message) | EmbedState::Failed(message) => Some(message.clone()),
        }
    }

    /// How soon the UI should force a repaint with no input, so searching
    /// and the aliveness check keep running on their own (5.22): 100 ms
    /// while `WaitingForHost`/`Launching`/`Searching`, 500 ms while
    /// `Embedded`, and `None` once the session has reached a final state.
    pub fn needs_repaint_after(&self) -> Option<Duration> {
        match &self.state {
            EmbedState::WaitingForHost { .. }
            | EmbedState::Launching
            | EmbedState::Searching { .. } => Some(Duration::from_millis(100)),
            EmbedState::Embedded { .. } => Some(Duration::from_millis(500)),
            EmbedState::Fallback
            | EmbedState::Closed
            | EmbedState::Cancelled(_)
            | EmbedState::Failed(_) => None,
        }
    }
}

/// Q235: `ERROR_CANCELLED`'s message.
fn cancelled_message(name: &str) -> String {
    format!("No application was chosen to open {name}.")
}

/// Q235: any other launch failure's message.
fn launch_error_message(name: &str, reason: &str) -> String {
    format!("Cannot open {name} with its default application: {reason}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn sample_session(now: Instant) -> EmbedSession {
        EmbedSession::new(
            PathBuf::from(r"D:\x\photo.jpg"),
            "photo.jpg".to_string(),
            now,
        )
    }

    /// The test seam (5.22 "Test seam"): records every call as a short
    /// string, and lets a test script `find_window` (by poll count),
    /// `has_exited`, `embed` and `is_alive` - no real process or window is
    /// ever touched. Interior mutability through `Mutex` (not `RefCell`),
    /// because `ExternalAppHost: Send + Sync + 'static`.
    struct FakeAppHost {
        find_window_at_poll: Mutex<Option<u32>>,
        poll_calls: Mutex<u32>,
        exited: Mutex<bool>,
        /// `Some` scripts `embed()` to fail with this error; `None` (the
        /// default) scripts it to succeed with a fresh [`EmbedHandle`]
        /// built from the child window `embed()` is actually called with.
        /// Only the error case needs to be stored at all - unlike
        /// `EmbedHandle`, `HostError` stays `Clone`, and this avoids ever
        /// cloning a pre-built `EmbedHandle` (see that type's own doc
        /// comment for why it is deliberately neither `Copy` nor `Clone`).
        embed_err: Mutex<Option<HostError>>,
        is_alive_result: Mutex<bool>,
        handler_is_packaged: Mutex<bool>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeAppHost {
        fn new() -> Self {
            Self {
                find_window_at_poll: Mutex::new(None),
                poll_calls: Mutex::new(0),
                exited: Mutex::new(false),
                embed_err: Mutex::new(None),
                is_alive_result: Mutex::new(true),
                handler_is_packaged: Mutex::new(false),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn log(&self, s: impl Into<String>) {
            self.calls.lock().unwrap().push(s.into());
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn clear_calls(&self) {
            self.calls.lock().unwrap().clear();
        }

        fn set_find_window_at_poll(&self, poll: u32) {
            *self.find_window_at_poll.lock().unwrap() = Some(poll);
        }

        fn set_exited(&self, v: bool) {
            *self.exited.lock().unwrap() = v;
        }

        fn set_embed_err(&self, e: HostError) {
            *self.embed_err.lock().unwrap() = Some(e);
        }

        fn set_is_alive(&self, v: bool) {
            *self.is_alive_result.lock().unwrap() = v;
        }

        fn set_handler_is_packaged(&self, v: bool) {
            *self.handler_is_packaged.lock().unwrap() = v;
        }
    }

    impl ExternalAppHost for FakeAppHost {
        fn supported(&self) -> bool {
            true
        }

        fn launch(&self, file: &Path, _cwd: &Path) -> Result<LaunchedApp, HostError> {
            // Not exercised by these tests: `EmbedSession` never calls
            // `launch` itself (5.22 - only the background thread T212
            // spawns does), so every test drives `on_launched` directly
            // with an already-resolved `Result`.
            self.log(format!("launch({})", file.display()));
            Err(HostError::Other(
                "FakeAppHost::launch is not used by these tests".to_string(),
            ))
        }

        fn handler_is_packaged(&self, _file: &Path) -> bool {
            let v = *self.handler_is_packaged.lock().unwrap();
            self.log(format!("handler_is_packaged -> {v}"));
            v
        }

        fn own_foreground_window(&self, _title: &str) -> Option<HostWindow> {
            None
        }

        fn own_windows_titled(&self, _title: &str) -> Vec<HostWindow> {
            Vec::new()
        }

        fn find_window(&self, _app: &LaunchedApp) -> Option<ForeignWindow> {
            let mut calls = self.poll_calls.lock().unwrap();
            *calls += 1;
            let n = *calls;
            drop(calls);
            let target = *self.find_window_at_poll.lock().unwrap();
            let found = target == Some(n);
            self.log(format!("find_window(poll {n}) -> {found}"));
            found.then_some(ForeignWindow(1))
        }

        fn has_exited(&self, _app: &LaunchedApp) -> bool {
            *self.exited.lock().unwrap()
        }

        fn embed(
            &self,
            child: ForeignWindow,
            parent: HostWindow,
        ) -> Result<EmbedHandle, HostError> {
            let result = match self.embed_err.lock().unwrap().clone() {
                Some(e) => Err(e),
                None => Ok(EmbedHandle::new(child)),
            };
            self.log(format!("embed({child:?}, {parent:?}) -> {result:?}"));
            result
        }

        fn place(&self, h: &EmbedHandle, rect: PhysRect) {
            self.log(format!("place({:?}, {rect:?})", h.window));
        }

        fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
            self.log("is_alive");
            *self.is_alive_result.lock().unwrap()
        }

        fn release(&self, h: EmbedHandle) {
            self.log(format!("release({:?})", h.window));
        }
    }

    // ---- is_embeddable_name / EMBEDDABLE_EXTENSIONS --------------------

    #[test]
    fn is_embeddable_name_matches_f42_3_case_insensitively() {
        assert!(is_embeddable_name("photo.jpg"));
        assert!(is_embeddable_name("PHOTO.JPG"));
        assert!(is_embeddable_name("clip.mp4"));
        assert!(is_embeddable_name("paper.pdf"));
        assert!(is_embeddable_name("sheet.XLSX"));
        assert!(!is_embeddable_name("notes.txt"));
        assert!(!is_embeddable_name("setup.exe"));
        assert!(!is_embeddable_name("noextension"));
        assert!(!is_embeddable_name("trailing."));
    }

    #[test]
    fn no_embeddable_extension_is_an_f22_3_program_extension() {
        for ext in EMBEDDABLE_EXTENSIONS {
            let name = format!("x.{ext}");
            assert!(
                !crate::launch::is_program_file(&name, None),
                "{ext} must not also be an F22.3 program extension"
            );
        }
    }

    // ---- set_host_window / host_window_wait_expired --------------------

    #[test]
    fn new_session_starts_waiting_for_host() {
        let base = Instant::now();
        let session = sample_session(base);
        assert!(matches!(
            session.state,
            EmbedState::WaitingForHost { since } if since == base
        ));
        assert_eq!(session.host_window, None);
    }

    #[test]
    fn set_host_window_some_moves_to_launching_and_returns_true() {
        let base = Instant::now();
        let mut session = sample_session(base);
        let launch_now = session.set_host_window(Some(HostWindow(7)), base);
        assert!(launch_now);
        assert!(matches!(session.state, EmbedState::Launching));
        assert_eq!(session.host_window, Some(HostWindow(7)));
    }

    #[test]
    fn set_host_window_none_also_moves_to_launching_embedded_window_case() {
        let base = Instant::now();
        let mut session = sample_session(base);
        let launch_now = session.set_host_window(None, base);
        assert!(launch_now);
        assert!(matches!(session.state, EmbedState::Launching));
        assert_eq!(session.host_window, None);
    }

    #[test]
    fn set_host_window_outside_waiting_for_host_is_ignored() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let second = session.set_host_window(Some(HostWindow(9)), base);
        assert!(!second);
        assert_eq!(session.host_window, Some(HostWindow(7)));
    }

    #[test]
    fn host_window_wait_expired_boundary_is_inclusive_at_exactly_2s() {
        let base = Instant::now();
        let session = sample_session(base);
        assert!(!session.host_window_wait_expired(base + Duration::from_millis(1990)));
        assert!(session.host_window_wait_expired(base + Duration::from_secs(2)));
    }

    #[test]
    fn host_window_wait_expired_is_false_once_past_waiting_for_host() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        assert!(!session.host_window_wait_expired(base + Duration::from_secs(100)));
    }

    // ---- on_launched -----------------------------------------------------

    /// *Changed (ux review follow-up to T213):* moves to the dedicated
    /// [`EmbedState::Cancelled`], not [`EmbedState::Failed`] - the user
    /// closing the "How do you want to open this file?" prompt is their own
    /// choice, not a failure, so the UI must not paint this in
    /// `palette.error_text` the way a genuine `Failed` launch error is.
    #[test]
    fn on_launched_cancelled_moves_to_cancelled_with_the_cancelled_message() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Err(HostError::Cancelled), &host, base);
        assert!(matches!(session.state, EmbedState::Cancelled(_)));
        assert_eq!(
            session.message(),
            Some("No application was chosen to open photo.jpg.".to_string())
        );
    }

    #[test]
    fn on_launched_launch_error_moves_to_failed_with_that_message() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(
            Err(HostError::Launch("Access is denied.".to_string())),
            &host,
            base,
        );
        assert_eq!(
            session.message(),
            Some(
                "Cannot open photo.jpg with its default application: Access is denied.".to_string()
            )
        );
    }

    /// MAJOR 1: `launch()` is an external seam (a real `ExternalAppHost`
    /// implementation on another thread, e.g. T214's future
    /// `Win32AppHost`); nothing in the trait forbids it from returning a
    /// `HostError` variant that is more naturally associated with
    /// `embed`/`release`. `on_launched` must turn every one of those into
    /// `Failed` rather than panic (`unreachable!`) or silently claim
    /// `Fallback` succeeded.
    #[test]
    fn on_launched_other_error_moves_to_failed_with_that_message() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Err(HostError::Other("x".to_string())), &host, base);
        assert!(matches!(session.state, EmbedState::Failed(_)));
        assert_eq!(
            session.message(),
            Some("Cannot open photo.jpg with its default application: x".to_string())
        );
    }

    #[test]
    fn on_launched_access_denied_moves_to_failed_not_fallback() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Err(HostError::AccessDenied), &host, base);
        assert!(
            matches!(session.state, EmbedState::Failed(_)),
            "a launch()-side AccessDenied must not be reported as Fallback, which would \
             falsely claim the file opened in its own window"
        );
    }

    #[test]
    fn on_launched_not_embeddable_moves_to_failed() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Err(HostError::NotEmbeddable), &host, base);
        assert!(matches!(session.state, EmbedState::Failed(_)));
    }

    #[test]
    fn on_launched_hung_moves_to_failed() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Err(HostError::Hung), &host, base);
        assert!(matches!(session.state, EmbedState::Failed(_)));
    }

    #[test]
    fn on_launched_unsupported_moves_to_failed() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Err(HostError::Unsupported), &host, base);
        assert!(matches!(session.state, EmbedState::Failed(_)));
    }

    #[test]
    fn on_launched_pid_none_moves_to_fallback() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Ok(LaunchedApp::new(None)), &host, base);
        assert!(matches!(session.state, EmbedState::Fallback));
        assert_eq!(
            session.message(),
            Some(
                "photo.jpg could not be shown inside this window, so it opened in its own window."
                    .to_string()
            )
        );
    }

    #[test]
    fn on_launched_packaged_handler_moves_to_fallback() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        host.set_handler_is_packaged(true);
        session.on_launched(Ok(LaunchedApp::new(Some(123))), &host, base);
        assert!(matches!(session.state, EmbedState::Fallback));
    }

    #[test]
    fn on_launched_with_no_host_window_eventually_falls_back() {
        let base = Instant::now();
        let mut session = sample_session(base);
        // The `EmbeddedWindow`/no-host-window case: the UI reports `None`.
        session.set_host_window(None, base);
        let host = FakeAppHost::new();
        session.on_launched(Ok(LaunchedApp::new(Some(123))), &host, base);
        assert!(matches!(session.state, EmbedState::Fallback));
        // `handler_is_packaged` is short-circuited away: no host window is
        // already decisive on its own.
        assert!(host
            .calls()
            .iter()
            .all(|c| !c.starts_with("handler_is_packaged")));
    }

    #[test]
    fn on_launched_ok_moves_to_searching() {
        let base = Instant::now();
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        let host = FakeAppHost::new();
        session.on_launched(Ok(LaunchedApp::new(Some(123))), &host, base);
        assert!(matches!(session.state, EmbedState::Searching { .. }));
        assert_eq!(
            session.message(),
            Some("Opening photo.jpg with its default application...".to_string())
        );
    }

    #[test]
    fn on_launched_outside_launching_is_ignored() {
        let base = Instant::now();
        let mut session = sample_session(base);
        let host = FakeAppHost::new();
        // Still `WaitingForHost` - a stale/duplicate result is dropped.
        session.on_launched(Ok(LaunchedApp::new(Some(123))), &host, base);
        assert!(matches!(session.state, EmbedState::WaitingForHost { .. }));
    }

    // ---- poll: Searching ---------------------------------------------

    fn searching_session(host: &FakeAppHost, base: Instant) -> EmbedSession {
        let mut session = sample_session(base);
        session.set_host_window(Some(HostWindow(7)), base);
        session.on_launched(Ok(LaunchedApp::new(Some(123))), host, base);
        assert!(matches!(session.state, EmbedState::Searching { .. }));
        session
    }

    #[test]
    fn poll_searching_finds_window_on_third_poll_and_embeds() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        host.set_find_window_at_poll(3);
        let mut session = searching_session(&host, base);

        session.poll(&host, base + Duration::from_millis(100));
        assert!(matches!(session.state, EmbedState::Searching { .. }));
        session.poll(&host, base + Duration::from_millis(200));
        assert!(matches!(session.state, EmbedState::Searching { .. }));
        session.poll(&host, base + Duration::from_millis(300));
        assert!(matches!(session.state, EmbedState::Embedded { .. }));
        assert!(host
            .calls()
            .iter()
            .any(|c| c.starts_with("embed(ForeignWindow(1), HostWindow(7))")));
    }

    #[test]
    fn poll_searching_process_exited_with_no_window_moves_to_fallback() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        let mut session = searching_session(&host, base);
        host.set_exited(true);
        session.poll(&host, base + Duration::from_millis(50));
        assert!(matches!(session.state, EmbedState::Fallback));
        assert!(host.calls().iter().all(|c| !c.starts_with("embed(")));
    }

    #[test]
    fn poll_searching_embed_err_moves_to_fallback() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        host.set_find_window_at_poll(1);
        host.set_embed_err(HostError::AccessDenied);
        let mut session = searching_session(&host, base);
        session.poll(&host, base + Duration::from_millis(10));
        assert!(matches!(session.state, EmbedState::Fallback));
    }

    #[test]
    fn poll_searching_times_out_at_exactly_10s_not_at_9_99s() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        let mut session = searching_session(&host, base);
        // `since` for `Searching` is `on_launched`'s own `now`, which is
        // `base` here.
        session.poll(&host, base + Duration::from_millis(9990));
        assert!(
            matches!(session.state, EmbedState::Searching { .. }),
            "9.99s must not yet time out"
        );
        session.poll(&host, base + Duration::from_secs(10));
        assert!(
            matches!(session.state, EmbedState::Fallback),
            "10s must time out"
        );
    }

    // ---- poll: Embedded -----------------------------------------------

    fn embedded_session(host: &FakeAppHost, base: Instant) -> EmbedSession {
        host.set_find_window_at_poll(1);
        let mut session = searching_session(host, base);
        session.poll(host, base + Duration::from_millis(10));
        assert!(matches!(session.state, EmbedState::Embedded { .. }));
        session
    }

    #[test]
    fn poll_embedded_not_alive_moves_to_closed_without_release() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        let mut session = embedded_session(&host, base);

        host.set_is_alive(false);
        session.poll(&host, base + Duration::from_millis(600));
        assert!(matches!(session.state, EmbedState::Closed));
        assert_eq!(
            session.message(),
            Some("The application showing photo.jpg was closed.".to_string())
        );
        assert!(host.calls().iter().all(|c| !c.starts_with("release(")));
    }

    #[test]
    fn poll_embedded_alive_stays_embedded() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        let mut session = embedded_session(&host, base);
        session.poll(&host, base + Duration::from_millis(600));
        assert!(matches!(session.state, EmbedState::Embedded { .. }));
    }

    /// MINOR: `poll_embedded` must call `host.is_alive` at most once per
    /// [`EMBED_ALIVE_POLL_INTERVAL`] (500 ms), not on every single poll -
    /// mirrors [`EMBED_FIND_TIMEOUT`]/[`HOST_WINDOW_TIMEOUT`]'s own
    /// boundary-test style: 499ms since the last check does not call
    /// `is_alive` at all; exactly 500ms does. Also pins that
    /// `last_alive_check` is actually updated to the time of that 500ms
    /// check (not left at the original entry time): a poll at 999ms since
    /// entry (499ms since the 500ms check) must still not call `is_alive`,
    /// and a poll at 1000ms since entry (500ms since that check) must.
    #[test]
    fn poll_embedded_checks_is_alive_at_most_every_500ms() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        // `embedded_session` enters `Embedded` via a `poll` at
        // `base + 10ms`, which sets `last_alive_check` to that time without
        // itself calling `is_alive` (that poll takes the `find_window`/
        // `embed` branch of `poll_searching`, not `poll_embedded`).
        let entered_embedded_at = base + Duration::from_millis(10);
        let mut session = embedded_session(&host, base);
        host.clear_calls();

        session.poll(&host, entered_embedded_at + Duration::from_millis(499));
        assert!(
            host.calls().iter().all(|c| c != "is_alive"),
            "499ms since the last check must not call is_alive: {:?}",
            host.calls()
        );
        assert!(matches!(session.state, EmbedState::Embedded { .. }));

        session.poll(&host, entered_embedded_at + Duration::from_millis(500));
        assert!(
            host.calls().iter().any(|c| c == "is_alive"),
            "500ms since the last check must call is_alive: {:?}",
            host.calls()
        );

        // Pin that the check just above actually advanced
        // `last_alive_check` to ~500ms (not left it at `entered_embedded_
        // at`): if it had been left unchanged, 999ms since entry would
        // wrongly look >= 500ms since `entered_embedded_at` and re-check
        // on every single poll from here on, defeating the whole interval
        // gate. A poll 499ms after the *second* check (999ms after entry)
        // must still not call `is_alive` again.
        host.clear_calls();
        session.poll(&host, entered_embedded_at + Duration::from_millis(999));
        assert!(
            host.calls().iter().all(|c| c != "is_alive"),
            "999ms since entry (499ms since the last check) must not call is_alive again - \
             last_alive_check was not advanced by the previous check: {:?}",
            host.calls()
        );
        assert!(matches!(session.state, EmbedState::Embedded { .. }));

        // And a poll 1000ms after entry (500ms since the second check)
        // must call `is_alive` again.
        session.poll(&host, entered_embedded_at + Duration::from_millis(1000));
        assert!(
            host.calls().iter().any(|c| c == "is_alive"),
            "1000ms since entry (500ms since the last check) must call is_alive again: {:?}",
            host.calls()
        );
    }

    // ---- track -----------------------------------------------------------

    #[test]
    fn track_calls_place_only_when_the_rect_changes() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        let mut session = embedded_session(&host, base);

        let rect = PhysRect {
            x: 0,
            y: 30,
            w: 1350,
            h: 900,
        };
        session.track(&host, rect);
        session.track(&host, rect);
        assert_eq!(
            host.calls()
                .iter()
                .filter(|c| c.starts_with("place("))
                .count(),
            1,
            "an unchanged rect must not call place() a second time"
        );

        let resized = PhysRect {
            x: 0,
            y: 30,
            w: 1400,
            h: 900,
        };
        session.track(&host, resized);
        assert_eq!(
            host.calls()
                .iter()
                .filter(|c| c.starts_with("place("))
                .count(),
            2
        );
    }

    #[test]
    fn track_outside_embedded_never_calls_place() {
        let base = Instant::now();
        let host = FakeAppHost::new();
        let mut session = sample_session(base);
        session.track(
            &host,
            PhysRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
        );
        assert!(host.calls().is_empty());
    }

    // ---- release -----------------------------------------------------

    #[test]
    fn release_calls_host_release_only_from_embedded() {
        let base = Instant::now();

        let host = FakeAppHost::new();
        let embedded = embedded_session(&host, base);
        host.clear_calls();
        embedded.release(&host);
        assert_eq!(
            host.calls()
                .iter()
                .filter(|c| c.starts_with("release("))
                .count(),
            1
        );

        let host2 = FakeAppHost::new();
        let mut fallback = sample_session(base);
        fallback.set_host_window(Some(HostWindow(7)), base);
        fallback.on_launched(Ok(LaunchedApp::new(None)), &host2, base);
        assert!(matches!(fallback.state, EmbedState::Fallback));
        fallback.release(&host2);
        assert!(host2.calls().is_empty());

        let host3 = FakeAppHost::new();
        let mut closed = embedded_session(&host3, base);
        host3.set_is_alive(false);
        closed.poll(&host3, base + Duration::from_millis(600));
        assert!(matches!(closed.state, EmbedState::Closed));
        host3.clear_calls();
        closed.release(&host3);
        assert!(
            host3.calls().is_empty(),
            "Closed must not call release() - the handle is already gone"
        );
    }

    // ---- message / needs_repaint_after ---------------------------------

    #[test]
    fn message_and_repaint_for_every_state() {
        let base = Instant::now();
        let opening = "Opening photo.jpg with its default application...".to_string();

        let waiting = sample_session(base);
        assert_eq!(waiting.message(), Some(opening.clone()));
        assert_eq!(
            waiting.needs_repaint_after(),
            Some(Duration::from_millis(100))
        );

        let mut launching = sample_session(base);
        launching.set_host_window(Some(HostWindow(7)), base);
        assert_eq!(launching.message(), Some(opening.clone()));
        assert_eq!(
            launching.needs_repaint_after(),
            Some(Duration::from_millis(100))
        );

        let host = FakeAppHost::new();
        let searching = searching_session(&host, base);
        assert_eq!(searching.message(), Some(opening));
        assert_eq!(
            searching.needs_repaint_after(),
            Some(Duration::from_millis(100))
        );

        let host2 = FakeAppHost::new();
        let embedded = embedded_session(&host2, base);
        assert_eq!(embedded.message(), None);
        assert_eq!(
            embedded.needs_repaint_after(),
            Some(Duration::from_millis(500))
        );

        let host3 = FakeAppHost::new();
        let mut fallback = sample_session(base);
        fallback.set_host_window(Some(HostWindow(7)), base);
        fallback.on_launched(Ok(LaunchedApp::new(None)), &host3, base);
        assert_eq!(
            fallback.message(),
            Some(
                "photo.jpg could not be shown inside this window, so it opened in its own window."
                    .to_string()
            )
        );
        assert_eq!(fallback.needs_repaint_after(), None);

        let host4 = FakeAppHost::new();
        let mut closed = embedded_session(&host4, base);
        host4.set_is_alive(false);
        closed.poll(&host4, base + Duration::from_millis(600));
        assert_eq!(
            closed.message(),
            Some("The application showing photo.jpg was closed.".to_string())
        );
        assert_eq!(closed.needs_repaint_after(), None);

        let host5 = FakeAppHost::new();
        let mut cancelled = sample_session(base);
        cancelled.set_host_window(Some(HostWindow(7)), base);
        cancelled.on_launched(Err(HostError::Cancelled), &host5, base);
        assert!(matches!(cancelled.state, EmbedState::Cancelled(_)));
        assert_eq!(
            cancelled.message(),
            Some("No application was chosen to open photo.jpg.".to_string())
        );
        assert_eq!(cancelled.needs_repaint_after(), None);

        let host6 = FakeAppHost::new();
        let mut failed = sample_session(base);
        failed.set_host_window(Some(HostWindow(7)), base);
        failed.on_launched(
            Err(HostError::Launch("Access is denied.".to_string())),
            &host6,
            base,
        );
        assert!(matches!(failed.state, EmbedState::Failed(_)));
        assert_eq!(
            failed.message(),
            Some(
                "Cannot open photo.jpg with its default application: Access is denied.".to_string()
            )
        );
        assert_eq!(failed.needs_repaint_after(), None);
    }

    // ---- NoAppHost -----------------------------------------------------

    #[test]
    fn no_app_host_is_unsupported_and_every_call_is_safe() {
        let host = NoAppHost;
        assert!(!host.supported());
        assert_eq!(
            host.launch(Path::new("x"), Path::new(".")),
            Err(HostError::Unsupported)
        );
        assert!(!host.handler_is_packaged(Path::new("x")));
        assert_eq!(host.own_foreground_window("t"), None);
        assert!(host.own_windows_titled("t").is_empty());
        let app = LaunchedApp::new(Some(1));
        assert_eq!(host.find_window(&app), None);
        assert!(!host.has_exited(&app));
        assert_eq!(
            host.embed(ForeignWindow(1), HostWindow(1)),
            Err(HostError::Unsupported)
        );
        let handle = EmbedHandle::new(ForeignWindow(1));
        host.place(
            &handle,
            PhysRect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
        );
        assert!(!host.is_alive(&handle, &app));
        host.release(handle);
    }
}
