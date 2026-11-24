//! The background reads of remote folders (F41.2/F41.7/F41.9/F41.12, 5.21
//! "Worker"), tasks T197/T200. Every request runs on its own thread, so the
//! UI thread never waits for the network (F41.21) - the `net/worker.rs`
//! pattern, reused here for SFTP/SCP/FTPS instead of SMB shares.
//!
//! `Open` (F41.2: connect, or reuse an already-open session, then read the
//! target folder, T197), `List` (F41.7: read an already-open session's
//! folder, T197), `CheckTarget` (F41.9's background stat of a transfer
//! target, T197/T200 - see `AppState::begin_transfer_check`'s own doc
//! comment for why its result travels on a separate channel from the other
//! three), `Mkdir` (F41.12, T200) and `Download` (F41.13/F41.14, T201) are
//! here.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::app::Side;
use crate::connecting::{ConnectReporter, CANCELLED_TEXT};

use super::{
    connect_error_message, AuthInput, ConnectError, KnownHosts, RemoteConnector, RemoteError,
    RemoteFs, RemoteKind, RemoteListing, RemoteLoc, RemoteMeta, RemotePath, ServerKey, Sessions,
    UrlPath,
};

/// One request for the worker.
pub enum RemoteJob {
    /// F41.2: connect to `server` (or reuse its already-open session, F41.16)
    /// then read `url_path`'s target folder. `auth` is what `open_url`/
    /// `open_typed_path` already resolved per F41.5's order; it is only
    /// used when a fresh connect is actually needed.
    Open {
        url_path: UrlPath,
        server: ServerKey,
        auth: AuthInput,
    },
    /// F41.7: read an already-open (or lazily reconnected, F41.16) session's
    /// folder. `auth` is the session credentials remembered for this
    /// server, if any (`AppState::remote_auth_for`), used only if a
    /// reconnect is actually needed.
    List { loc: RemoteLoc, auth: AuthInput },
    /// F41.9's background stat of a transfer target. `url_path` is resolved
    /// against the (open, or lazily reconnected) session's own home folder
    /// here, on the worker thread (review MAJOR M1) - never synchronously
    /// on the UI thread, since a `Home`/`HomeRelative` target needs a real
    /// `RemoteFs::home()` round trip (that trait's own doc comment: every
    /// call "must never" run on the UI thread). Unlike `List`, a reconnect
    /// never opens a host-key/credentials dialog (F41.16: "a job never
    /// opens a dialog") - one that would need one instead fails with
    /// [`RemoteError::NeedsSignIn`], exactly like a transfer job.
    CheckTarget {
        server: ServerKey,
        url_path: UrlPath,
        auth: AuthInput,
    },
    /// F41.12: creates `name` (split on `/`/`\`, with missing intermediate
    /// folders) inside `loc`'s folder, then re-lists `loc` itself - F2.7's
    /// "the panel is read again" is just the ordinary `Listed` outcome,
    /// with `AppState` having already set the pending's own landing to
    /// `Focus(<name's first part>)` (F2.2) before this job ever started.
    /// `auth` is the session credentials remembered for this server, if
    /// any, used only if a reconnect is actually needed - like `List`
    /// (not `CheckTarget`), a reconnect that needs a dialog opens one
    /// (F41.16 only exempts a job that runs on `JobQueue`'s own worker
    /// thread, which this - a `net_pending`-tracked panel request, not a
    /// `JobRun` - is not).
    Mkdir {
        loc: RemoteLoc,
        name: String,
        auth: AuthInput,
    },
    /// F41.13/F41.14 (T201): downloads `loc`'s file to a fresh temporary
    /// `dest` (F40.8's own `TempFiles` mechanism), for F3's `View`,
    /// Enter/F38's `Open` or F4's `Edit`. `cancel` is set the moment the
    /// owning `PendingNav` is dropped (a new navigation, or another F3/F4/
    /// Enter on the same panel - the `UnpackCancelGuard` pattern). `auth` is
    /// the session credentials remembered for this server, if any
    /// (`AppState::remote_auth_for`), used only if a reconnect is actually
    /// needed - like `List`/`Mkdir` (not `CheckTarget`): a job never opens
    /// a dialog (F41.16), so a reconnect that would need one instead fails
    /// with `RemoteError::NeedsSignIn`.
    Download {
        loc: RemoteLoc,
        dest: PathBuf,
        cancel: Arc<AtomicBool>,
        auth: AuthInput,
    },
}

/// What a request finished with.
pub enum RemoteOutcome {
    /// `loc.path` is the resolved absolute path - the server's home folder,
    /// once learned, for an `Open` whose `url_path` was `Home`/`HomeRelative`.
    Listed {
        loc: RemoteLoc,
        listing: RemoteListing,
    },
    /// The connect (or reconnect) itself failed, before any folder was ever
    /// read - `AppState::apply_remote_result` turns this into F41.4/F41.5's
    /// dialogs, or F41.8's plain Error dialog, for a non-silent request.
    OpenFailed(ConnectError),
    /// A session was open (or just opened), but the folder-level operation
    /// failed (F41.8).
    Failed(RemoteError),
    /// `CheckTarget`'s result (F41.9, review MAJOR M1/MINOR round 2):
    /// `server` is always given back so the caller can still build a
    /// reasonable error message even when `url_path` resolution itself
    /// failed. `path` is `url_path` resolved to a concrete, absolute path
    /// (the server's home folder, once learned, for `Home`/`HomeRelative`) -
    /// `Some` whenever that resolution succeeded, independently of whether
    /// the `stat` that follows it did, so a failed `stat` on a *known*
    /// path still reports that path in its own error message
    /// (`AppState::apply_transfer_check`, review MINOR round 2) rather than
    /// just the bare server address; `None` only when resolving `url_path`
    /// itself failed (a `Home`/`HomeRelative` whose `fs.home()` call
    /// errored), in which case there is no path to show at all. `result`
    /// is the raw `stat` result once a path was resolved, or that same
    /// resolution's own error when it wasn't.
    Checked {
        server: ServerKey,
        path: Option<RemotePath>,
        result: Result<Option<RemoteMeta>, RemoteError>,
    },
    /// `Download`'s result (F41.13/F41.14, T201): the temporary file's own
    /// path on success. A stale result (the issuing panel moved on, or
    /// another F3/F4/Enter replaced it) is always dropped before this is
    /// even looked at (`AppState::apply_remote_result`'s usual id check), so
    /// a cancelled download's own `Err` here is never actually shown.
    Downloaded(Result<PathBuf, RemoteError>),
}

/// What the worker sends back for one request.
pub struct RemoteResult {
    /// The request's id, so the app can tell a current result from a stale
    /// one.
    pub id: u64,
    pub side: Side,
    /// A session this request connected (or reconnected), for the caller to
    /// store in `Sessions` - `None` when an already-open session was reused
    /// unchanged, or the request never got that far at all.
    pub session: Option<(ServerKey, Arc<dyn RemoteFs>)>,
    pub outcome: RemoteOutcome,
}

/// Bundles what every request needs beyond its own job: the session map
/// (shared across panels and jobs, F41.16), the connector seam (5.21 "Test
/// seam") and a snapshot of the trusted-host-key store, taken at the moment
/// the request starts, so a host-key dialog answered while a request is
/// still in flight can never race with it. Passed by value into `spawn`'s
/// thread and by reference to every helper below, rather than each one
/// repeating the same three parameters (`clippy::too_many_arguments`).
pub struct WorkerContext {
    pub sessions: Arc<Sessions>,
    pub connector: Arc<dyn RemoteConnector>,
    pub trust: KnownHosts,
    /// F51.3/F51.5's log sink/cancel flag for this request -
    /// `ConnectReporter::silent()` for every caller that is not a
    /// user-visible panel navigation (T269 wires up the real ones).
    pub reporter: ConnectReporter,
}

/// Starts `job` on a new thread and sends its result on `tx`, then calls
/// `repaint` so the UI wakes up to pick it up.
pub fn spawn(
    id: u64,
    side: Side,
    job: RemoteJob,
    ctx: WorkerContext,
    tx: Sender<RemoteResult>,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        let result = run(id, side, job, &ctx);
        // A send error only means the app has already gone away.
        let _ = tx.send(result);
        repaint();
    });
}

/// Gets `server`'s already-open session (F41.16), or connects a new one.
/// `Ok((fs, is_new))`: `is_new` is `true` exactly when `connector.connect`
/// was actually called - the caller uses this to decide whether the
/// session is worth reporting back for `Sessions::insert` (a reused session
/// is already there) and, on a later `ConnectionLost`, whether there was a
/// cached entry worth dropping at all.
fn get_or_connect(
    server: &ServerKey,
    auth: &AuthInput,
    ctx: &WorkerContext,
) -> Result<(Arc<dyn RemoteFs>, bool), ConnectError> {
    if let Some(fs) = ctx.sessions.get(server) {
        return Ok((fs, false));
    }
    // F51.5: an already-cancelled request never even starts a connect -
    // mirrors `RemoteConnector::connect_logged`'s own default-body check
    // (5.28), but checked here too so this holds for every connector,
    // including a test fake whose own `connect_logged` override only checks
    // cancellation while actually held (`FakeConnector`, T266).
    if ctx.reporter.is_cancelled() {
        return Err(ConnectError::Other(CANCELLED_TEXT.to_string()));
    }
    ctx.connector
        .connect_logged(server, auth, &ctx.trust, &ctx.reporter)
        .map(|fs| (fs, true))
}

/// F41.7/Q220: what `url_path` means against `fs`'s own home folder - a
/// network round trip only for `Home`/`HomeRelative`, never for `Absolute`
/// (already a concrete [`RemotePath`]).
fn resolve_url_path(fs: &dyn RemoteFs, url_path: &UrlPath) -> Result<RemotePath, RemoteError> {
    match url_path {
        UrlPath::Absolute(path) => Ok(path.clone()),
        UrlPath::Home => fs.home(),
        UrlPath::HomeRelative(parts) => {
            let mut path = fs.home()?;
            for part in parts {
                path = path.child(part);
            }
            Ok(path)
        }
    }
}

/// F41.8: "`List`'s `stat` turns into `NotFound` or `NotDir` before `list`
/// is called" - also `Open`'s own rule, "then `stat` and `list` the
/// target".
fn resolve_listing(fs: &dyn RemoteFs, path: &RemotePath) -> Result<RemoteListing, RemoteError> {
    match fs.stat(path)? {
        None => Err(RemoteError::NotFound),
        Some(meta) if meta.kind == RemoteKind::File => Err(RemoteError::NotDir),
        Some(_) => fs.list(path),
    }
}

/// Does one `Open` request. Runs on the worker thread.
fn open(
    id: u64,
    side: Side,
    url_path: UrlPath,
    server: ServerKey,
    auth: AuthInput,
    ctx: &WorkerContext,
) -> RemoteResult {
    let (fs, is_new) = match get_or_connect(&server, &auth, ctx) {
        Ok(pair) => pair,
        Err(e) => {
            return RemoteResult {
                id,
                side,
                session: None,
                outcome: RemoteOutcome::OpenFailed(e),
            }
        }
    };
    // F51.5: a fresh connect can still have been cancelled after it
    // succeeded (a held, "uncancellable" connect released only once already
    // cancelled, T266) - this returns at once, keeping the fresh session for
    // F51.5's own disposal rule, and never resolves or reads the folder.
    if is_new && ctx.reporter.is_cancelled() {
        return RemoteResult {
            id,
            side,
            session: Some((server.clone(), fs)),
            outcome: RemoteOutcome::OpenFailed(ConnectError::Other(CANCELLED_TEXT.to_string())),
        };
    }
    // F51.3: only a freshly made connect logs these - a reused session
    // reports nothing.
    if is_new && matches!(url_path, UrlPath::Home | UrlPath::HomeRelative(_)) {
        ctx.reporter.line("Finding the home folder...");
    }
    let resolved = resolve_url_path(fs.as_ref(), &url_path).and_then(|path| {
        if is_new {
            ctx.reporter.line(format!("Reading {}...", path.as_str()));
        }
        resolve_listing(fs.as_ref(), &path).map(|listing| (path, listing))
    });
    match resolved {
        Ok((path, listing)) => RemoteResult {
            id,
            side,
            // MINOR m4 (code review round 1): only a *freshly* connected
            // session is reported back for `Sessions::insert` - a reused
            // one is already there, and reporting it again regardless of
            // `is_new` risked a slow, stale success re-inserting an older
            // session over a newer one a *later* request had already
            // reconnected and stored in the meantime.
            session: is_new.then(|| (server.clone(), fs)),
            outcome: RemoteOutcome::Listed {
                loc: RemoteLoc { server, path },
                listing,
            },
        },
        Err(e) => {
            // F41.16: a session that turns out to have been dropped by the
            // server reconnects on the *next* request - never dropped here
            // if it was freshly connected moments ago (nothing cached to
            // drop), only when a *reused* one just proved dead.
            if !is_new && matches!(e, RemoteError::ConnectionLost(_)) {
                ctx.sessions.drop_session(&server);
            }
            RemoteResult {
                id,
                side,
                session: if is_new {
                    Some((server.clone(), fs))
                } else {
                    None
                },
                outcome: RemoteOutcome::Failed(e),
            }
        }
    }
}

/// Does one `List` request. Runs on the worker thread. A reconnect failure
/// is always dialog-worthy (`OpenFailed`) - `List` backs a panel
/// navigation (F41.16).
fn list_or_check(
    id: u64,
    side: Side,
    loc: RemoteLoc,
    auth: AuthInput,
    ctx: &WorkerContext,
) -> RemoteResult {
    let (fs, is_new) = match get_or_connect(&loc.server, &auth, ctx) {
        Ok(pair) => pair,
        Err(e) => {
            return RemoteResult {
                id,
                side,
                session: None,
                outcome: RemoteOutcome::OpenFailed(e),
            };
        }
    };
    // F51.5 (see `open`'s identical check for why this can still trigger
    // even after a successful connect).
    if is_new && ctx.reporter.is_cancelled() {
        return RemoteResult {
            id,
            side,
            session: Some((loc.server.clone(), fs)),
            outcome: RemoteOutcome::OpenFailed(ConnectError::Other(CANCELLED_TEXT.to_string())),
        };
    }
    let session = if is_new {
        Some((loc.server.clone(), fs.clone()))
    } else {
        None
    };
    if is_new {
        ctx.reporter
            .line(format!("Reading {}...", loc.path.as_str()));
    }
    let outcome = match resolve_listing(fs.as_ref(), &loc.path) {
        Ok(listing) => RemoteOutcome::Listed { loc, listing },
        Err(e) => {
            if matches!(e, RemoteError::ConnectionLost(_)) {
                ctx.sessions.drop_session(&loc.server);
            }
            RemoteOutcome::Failed(e)
        }
    };
    RemoteResult {
        id,
        side,
        session,
        outcome,
    }
}

/// Does one `CheckTarget` request (F41.9, review MAJOR M1). Runs on the
/// worker thread: resolves `url_path` against the open (or lazily
/// reconnected) session first - a real `fs.home()` round trip for
/// `Home`/`HomeRelative`, never run on the UI thread - then `stat`s the
/// resolved path. A reconnect failure never opens a dialog (F41.16: "a job
/// never opens a dialog"): only a sign-in-shaped one becomes
/// [`RemoteError::NeedsSignIn`] (F41.14's exact per-file text); anything
/// else keeps its own reason via [`connect_error_message`], the same text
/// F41.8's plain Error dialog would show for a `List`/`Open` pending's
/// identical failure.
fn check_target(
    id: u64,
    side: Side,
    server: ServerKey,
    url_path: UrlPath,
    auth: AuthInput,
    ctx: &WorkerContext,
) -> RemoteResult {
    let (fs, is_new) = match get_or_connect(&server, &auth, ctx) {
        Ok(pair) => pair,
        Err(e) => {
            let error = match e {
                ConnectError::HostKeyUnknown(_)
                | ConnectError::HostKeyChanged { .. }
                | ConnectError::NeedsCredentials
                | ConnectError::AuthFailed => RemoteError::NeedsSignIn,
                other => RemoteError::ConnectionLost(connect_error_message(&other, &server)),
            };
            return RemoteResult {
                id,
                side,
                session: None,
                outcome: RemoteOutcome::Checked {
                    server,
                    path: None,
                    result: Err(error),
                },
            };
        }
    };
    // F51.5 (see `open`'s identical check for why this can still trigger
    // even after a successful connect).
    if is_new && ctx.reporter.is_cancelled() {
        return RemoteResult {
            id,
            side,
            session: Some((server.clone(), fs)),
            outcome: RemoteOutcome::OpenFailed(ConnectError::Other(CANCELLED_TEXT.to_string())),
        };
    }
    let session = if is_new {
        Some((server.clone(), fs.clone()))
    } else {
        None
    };
    // Review MINOR (round 2): `path` is reported back whenever resolving
    // `url_path` itself succeeded, even if the `stat` that follows it then
    // fails - so the caller's own error message can still name the exact
    // path that was being checked, not just the bare server address.
    let (path, result) = match resolve_url_path(fs.as_ref(), &url_path) {
        Ok(path) => {
            let result = fs.stat(&path);
            (Some(path), result)
        }
        Err(e) => (None, Err(e)),
    };
    if let Err(e) = &result {
        if matches!(e, RemoteError::ConnectionLost(_)) {
            ctx.sessions.drop_session(&server);
        }
    }
    RemoteResult {
        id,
        side,
        session,
        outcome: RemoteOutcome::Checked {
            server,
            path,
            result,
        },
    }
}

/// Does one `Mkdir` request (F41.12). Runs on the worker thread: creates
/// `name`'s parts (split on `/`/`\`) one by one under `loc.path`, tolerating
/// `RemoteError::Exists` for every part except the last (an already-there
/// intermediate folder is fine; an already-there *last* part is the F2.6
/// "already exists" failure), then re-lists `loc` itself so the caller's own
/// `Listed` handling (`AppState::apply_remote_result`) refreshes the panel
/// exactly as any other successful `List` would (F2.2/F2.7).
fn mkdir(
    id: u64,
    side: Side,
    loc: RemoteLoc,
    name: String,
    auth: AuthInput,
    ctx: &WorkerContext,
) -> RemoteResult {
    let (fs, is_new) = match get_or_connect(&loc.server, &auth, ctx) {
        Ok(pair) => pair,
        Err(e) => {
            return RemoteResult {
                id,
                side,
                session: None,
                outcome: RemoteOutcome::OpenFailed(e),
            }
        }
    };
    // F51.5 (see `open`'s identical check for why this can still trigger
    // even after a successful connect).
    if is_new && ctx.reporter.is_cancelled() {
        return RemoteResult {
            id,
            side,
            session: Some((loc.server.clone(), fs)),
            outcome: RemoteOutcome::OpenFailed(ConnectError::Other(CANCELLED_TEXT.to_string())),
        };
    }
    let session = if is_new {
        Some((loc.server.clone(), fs.clone()))
    } else {
        None
    };
    if is_new {
        ctx.reporter
            .line(format!("Reading {}...", loc.path.as_str()));
    }

    let normalized = name.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty()).collect();
    let mut path = loc.path.clone();
    let mut failed: Option<RemoteError> = None;
    for (index, part) in parts.iter().enumerate() {
        path = path.child(part);
        let is_last = index + 1 == parts.len();
        match fs.mkdir(&path) {
            Ok(()) => {}
            Err(RemoteError::Exists) if !is_last => {}
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    if let Some(e) = failed {
        if matches!(e, RemoteError::ConnectionLost(_)) {
            ctx.sessions.drop_session(&loc.server);
        }
        return RemoteResult {
            id,
            side,
            session,
            outcome: RemoteOutcome::Failed(e),
        };
    }

    let outcome = match resolve_listing(fs.as_ref(), &loc.path) {
        Ok(listing) => RemoteOutcome::Listed { loc, listing },
        Err(e) => {
            if matches!(e, RemoteError::ConnectionLost(_)) {
                ctx.sessions.drop_session(&loc.server);
            }
            RemoteOutcome::Failed(e)
        }
    };
    RemoteResult {
        id,
        side,
        session,
        outcome,
    }
}

/// F41.13's own chunk size ("writes through a 1 MiB buffer"), the same
/// constant `archive::extract`'s `write_chunked` uses for the identical rule.
const CHUNK_SIZE: usize = 1024 * 1024;

/// The real work behind one `Download` request (F41.13/F41.14, T201):
/// `path`'s bytes, from `fs.open_read`, written to a brand new local file at
/// `dest` in [`CHUNK_SIZE`] chunks, checking `cancel` between chunks -
/// mirrors `archive::extract::write_chunked`/`unpack_member`'s own shape,
/// adapted for a remote source into a local destination rather than an
/// archive member. On cancel or any I/O error the partial file is removed,
/// best effort, and the triggering error (or, for a cancellation, an
/// internal `RemoteError::Io` marker that is never actually shown - see
/// [`RemoteOutcome::Downloaded`]'s own doc comment) is returned. On success,
/// `dest`'s modification time is set from the remote file's own (F41.13:
/// "it sets the local modification time from the remote one").
fn download_to_file(
    fs: &dyn RemoteFs,
    path: &RemotePath,
    dest: &Path,
    cancel: &AtomicBool,
) -> Result<(), RemoteError> {
    let meta = fs.stat(path)?.ok_or(RemoteError::NotFound)?;
    if meta.kind == RemoteKind::Dir {
        return Err(RemoteError::NotDir);
    }
    let mut reader = fs.open_read(path)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| RemoteError::Io(e.to_string()))?;
    }
    let mut file = File::create(dest).map_err(|e| RemoteError::Io(e.to_string()))?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let result: Result<(), RemoteError> = loop {
        if cancel.load(Ordering::SeqCst) {
            break Err(RemoteError::Io("cancelled".to_string()));
        }
        let read = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(e) => break Err(RemoteError::Io(e.to_string())),
        };
        if read == 0 {
            break Ok(());
        }
        if let Err(e) = file.write_all(&buf[..read]) {
            break Err(RemoteError::Io(e.to_string()));
        }
    };
    drop(file);
    match result {
        Ok(()) => {
            if let Some(modified) = meta.modified {
                if let Ok(f) = fs::OpenOptions::new().write(true).open(dest) {
                    let _ = f.set_modified(modified);
                }
            }
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(dest);
            Err(e)
        }
    }
}

/// Does one `Download` request (F41.13/F41.14, T201). Runs on the worker
/// thread: reuses an already-open session (`sessions.get`), or reconnects
/// with `auth` exactly like `List`/`Mkdir` do (review MAJOR 1, round 2 -
/// the session dropping between a panel's own `List` and a later F3/F4/
/// Enter on it is a real, reachable case, not merely hypothetical: an idle
/// SSH session timing out is exactly what F41.16's own "a session that
/// fails, closes or times out is dropped" already describes). A reconnect
/// that would need a dialog (host key or credentials) never opens one here
/// (F41.16: "a job never opens a dialog") - it fails at once with
/// `RemoteError::NeedsSignIn` instead; anything else keeps its own reason
/// via `connect_error_message`, wrapped as `ConnectionLost` so the error
/// text still names what actually went wrong, the same mapping
/// `check_target` already uses for its own never-dialog reconnect.
fn download(
    id: u64,
    side: Side,
    loc: RemoteLoc,
    dest: PathBuf,
    cancel: Arc<AtomicBool>,
    auth: AuthInput,
    ctx: &WorkerContext,
) -> RemoteResult {
    let (fs, is_new) = match get_or_connect(&loc.server, &auth, ctx) {
        Ok(pair) => pair,
        Err(e) => {
            let error = match e {
                ConnectError::HostKeyUnknown(_)
                | ConnectError::HostKeyChanged { .. }
                | ConnectError::NeedsCredentials
                | ConnectError::AuthFailed => RemoteError::NeedsSignIn,
                other => RemoteError::ConnectionLost(connect_error_message(&other, &loc.server)),
            };
            return RemoteResult {
                id,
                side,
                session: None,
                outcome: RemoteOutcome::Downloaded(Err(error)),
            };
        }
    };
    // F51.5: a fresh connect can still have been cancelled after it
    // succeeded (see `open`'s identical check); `Download` reports this as
    // a `ConnectionLost` rather than `OpenFailed` (it has no such variant).
    if is_new && ctx.reporter.is_cancelled() {
        return RemoteResult {
            id,
            side,
            session: Some((loc.server.clone(), fs)),
            outcome: RemoteOutcome::Downloaded(Err(RemoteError::ConnectionLost(
                CANCELLED_TEXT.to_string(),
            ))),
        };
    }
    // MINOR m4's reasoning (also used by `open`/`list_or_check`): only a
    // *freshly* connected session is worth reporting back for
    // `Sessions::insert` - a reused one is already there.
    let session = if is_new {
        Some((loc.server.clone(), fs.clone()))
    } else {
        None
    };
    let result = download_to_file(fs.as_ref(), &loc.path, &dest, &cancel);
    // F41.16: a session that turns out to have been dropped by the server
    // reconnects on the *next* request - never dropped here if it was
    // freshly connected moments ago (nothing cached to drop yet; that only
    // happens once `apply_remote_result` stores `session` above), only when
    // a *reused* one just proved dead.
    if !is_new && matches!(result, Err(RemoteError::ConnectionLost(_))) {
        ctx.sessions.drop_session(&loc.server);
    }
    RemoteResult {
        id,
        side,
        session,
        outcome: RemoteOutcome::Downloaded(result.map(|()| dest)),
    }
}

/// Does one request. Runs on the worker thread.
fn run(id: u64, side: Side, job: RemoteJob, ctx: &WorkerContext) -> RemoteResult {
    match job {
        RemoteJob::Open {
            url_path,
            server,
            auth,
        } => open(id, side, url_path, server, auth, ctx),
        RemoteJob::List { loc, auth } => list_or_check(id, side, loc, auth, ctx),
        RemoteJob::CheckTarget {
            server,
            url_path,
            auth,
        } => check_target(id, side, server, url_path, auth, ctx),
        RemoteJob::Mkdir { loc, name, auth } => mkdir(id, side, loc, name, auth, ctx),
        RemoteJob::Download {
            loc,
            dest,
            cancel,
            auth,
        } => download(id, side, loc, dest, cancel, auth, ctx),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::net::Credentials;
    use crate::remote::localdir::{Call, FakeConnector, LocalDirFs};
    use crate::remote::{Endpoint, HostKeyInfo, Scheme};

    fn server_key(host: &str, user: &str) -> ServerKey {
        ServerKey {
            scheme: Scheme::Sftp,
            user: user.to_string(),
            host: host.to_string(),
            host_shown: host.to_string(),
            port: 22,
        }
    }

    fn endpoint(host: &str) -> Endpoint {
        Endpoint {
            scheme: Scheme::Sftp,
            host: host.to_string(),
            port: 22,
        }
    }

    fn setup() -> (tempfile::TempDir, Arc<LocalDirFs>, Arc<FakeConnector>) {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(root.path().join("docs")).expect("mkdir docs");
        std::fs::write(root.path().join("notes.txt"), b"hello").expect("write notes.txt");
        let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let connector = Arc::new(FakeConnector::new());
        connector.add_server(endpoint("srv"), local_fs.clone(), RemotePath::root());
        (root, local_fs, connector)
    }

    fn ctx(sessions: &Arc<Sessions>, connector: &Arc<FakeConnector>) -> WorkerContext {
        WorkerContext {
            sessions: sessions.clone(),
            connector: connector.clone(),
            trust: KnownHosts::default(),
            reporter: ConnectReporter::silent(),
        }
    }

    #[test]
    fn open_home_connects_lists_and_reports_the_session() {
        let (_root, _local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Listed { loc, listing } = result.outcome else {
            panic!("expected Listed");
        };
        assert_eq!(loc.path, RemotePath::root());
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"docs"));
        assert!(result.session.is_some());
    }

    #[test]
    fn open_reuses_an_already_open_session_without_reconnecting() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(server_key("srv", "bob"), local_fs as Arc<dyn RemoteFs>);

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(result.outcome, RemoteOutcome::Listed { .. }));
        assert_eq!(connector.connects().len(), 0, "must not reconnect");
    }

    #[test]
    fn open_absolute_not_found_fails_but_still_keeps_the_fresh_session() {
        let (_root, _local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Absolute(RemotePath::root().child("nope")),
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(
            result.outcome,
            RemoteOutcome::Failed(RemoteError::NotFound)
        ));
        assert!(result.session.is_some(), "a fresh connect is kept open");
    }

    #[test]
    fn list_not_a_directory_gives_not_dir() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(server_key("srv", "bob"), local_fs as Arc<dyn RemoteFs>);

        let loc = RemoteLoc {
            server: server_key("srv", "bob"),
            path: RemotePath::root().child("notes.txt"),
        };
        let result = run(
            1,
            Side::Left,
            RemoteJob::List {
                loc,
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(
            result.outcome,
            RemoteOutcome::Failed(RemoteError::NotDir)
        ));
    }

    #[test]
    fn list_connection_lost_drops_the_session_so_the_next_request_reconnects() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(
            server_key("srv", "bob"),
            local_fs.clone() as Arc<dyn RemoteFs>,
        );
        local_fs.fail(
            Call::List(RemotePath::root()),
            RemoteError::ConnectionLost("gone".to_string()),
        );

        let loc = RemoteLoc {
            server: server_key("srv", "bob"),
            path: RemotePath::root(),
        };
        let result = run(
            1,
            Side::Left,
            RemoteJob::List {
                loc: loc.clone(),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );
        assert!(matches!(
            result.outcome,
            RemoteOutcome::Failed(RemoteError::ConnectionLost(_))
        ));
        assert!(
            !sessions.is_open(&loc.server),
            "the dead session is dropped"
        );

        // The next request reconnects (F41.16): `connects()` grows, proving
        // `connector.connect` ran again rather than reusing the (already
        // dropped) session.
        let _ = run(
            2,
            Side::Left,
            RemoteJob::List {
                loc,
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );
        assert_eq!(connector.connects().len(), 1, "reconnected once");
    }

    #[test]
    fn check_target_reports_the_raw_stat_result() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(server_key("srv", "bob"), local_fs as Arc<dyn RemoteFs>);

        let result = run(
            1,
            Side::Left,
            RemoteJob::CheckTarget {
                server: server_key("srv", "bob"),
                url_path: UrlPath::Absolute(RemotePath::root().child("docs")),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Checked { path, result, .. } = result.outcome else {
            panic!("expected Checked");
        };
        assert_eq!(path, Some(RemotePath::root().child("docs")));
        let meta = result.expect("Ok");
        assert_eq!(meta.expect("Some").kind, RemoteKind::Dir);
    }

    /// Review MINOR (round 2): a `stat` failure on an already-resolved
    /// path still reports that path back - `AppState::apply_transfer_check`
    /// uses it to name the exact path in its own error message, rather
    /// than falling back to the bare server address.
    #[test]
    fn check_target_reports_the_resolved_path_even_when_stat_itself_fails() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(
            server_key("srv", "bob"),
            local_fs.clone() as Arc<dyn RemoteFs>,
        );
        local_fs.fail(
            Call::Stat(RemotePath::root().child("docs")),
            RemoteError::PermissionDenied("denied".to_string()),
        );

        let result = run(
            1,
            Side::Left,
            RemoteJob::CheckTarget {
                server: server_key("srv", "bob"),
                url_path: UrlPath::Absolute(RemotePath::root().child("docs")),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Checked { path, result, .. } = result.outcome else {
            panic!("expected Checked");
        };
        assert_eq!(path, Some(RemotePath::root().child("docs")));
        assert!(matches!(result, Err(RemoteError::PermissionDenied(_))));
    }

    /// Review MAJOR M1: a `Home`/`HomeRelative` target is resolved against
    /// the open session's own `fs.home()` right here, on the worker thread -
    /// never synchronously by the caller.
    #[test]
    fn check_target_resolves_a_home_relative_url_path_against_the_session() {
        let (_root, local_fs, connector) = setup();
        local_fs.set_home(RemotePath::root());
        let sessions = Arc::new(Sessions::new());
        sessions.insert(server_key("srv", "bob"), local_fs as Arc<dyn RemoteFs>);

        let result = run(
            1,
            Side::Left,
            RemoteJob::CheckTarget {
                server: server_key("srv", "bob"),
                url_path: UrlPath::HomeRelative(vec!["docs".to_string()]),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Checked { path, result, .. } = result.outcome else {
            panic!("expected Checked");
        };
        assert_eq!(path, Some(RemotePath::root().child("docs")));
        let meta = result.expect("Ok");
        assert_eq!(meta.expect("Some").kind, RemoteKind::Dir);
    }

    #[test]
    fn check_target_never_opens_a_dialog_on_a_reconnect_that_needs_credentials() {
        let (_root, _local_fs, connector) = setup();
        connector.require_credentials(
            &endpoint("srv"),
            Credentials {
                user: "bob".to_string(),
                password: "pw".to_string(),
            },
        );
        let sessions = Arc::new(Sessions::new());
        // No open session, and no auth given - a `List`/`Open` job would
        // get `ConnectError::NeedsCredentials` and surface a dialog;
        // `CheckTarget` must not.
        let result = run(
            1,
            Side::Left,
            RemoteJob::CheckTarget {
                server: server_key("srv", "bob"),
                url_path: UrlPath::Absolute(RemotePath::root()),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Checked { result, .. } = result.outcome else {
            panic!("expected Checked");
        };
        assert!(matches!(result, Err(RemoteError::NeedsSignIn)));
    }

    // ---- Download (F41.13/F41.14, T201) --------------------------------

    #[test]
    fn download_reuses_an_already_open_session_and_writes_the_bytes() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(
            server_key("srv", "bob"),
            local_fs.clone() as Arc<dyn RemoteFs>,
        );
        let dest_dir = tempfile::tempdir().expect("tempdir");
        let dest = dest_dir.path().join("sub").join("notes.txt");

        let result = run(
            1,
            Side::Left,
            RemoteJob::Download {
                loc: RemoteLoc {
                    server: server_key("srv", "bob"),
                    path: RemotePath::root().child("notes.txt"),
                },
                dest: dest.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Downloaded(outcome) = result.outcome else {
            panic!("expected Downloaded");
        };
        let file = outcome.expect("Ok");
        assert_eq!(file, dest);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"hello");
        assert!(
            result.session.is_none(),
            "a reused session is already stored, so nothing new is reported"
        );
        assert_eq!(
            connector.connects().len(),
            0,
            "must not reconnect an already-open session"
        );
    }

    #[test]
    fn download_already_cancelled_leaves_no_partial_file() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(server_key("srv", "bob"), local_fs as Arc<dyn RemoteFs>);
        let dest_dir = tempfile::tempdir().expect("tempdir");
        let dest = dest_dir.path().join("notes.txt");

        let result = run(
            1,
            Side::Left,
            RemoteJob::Download {
                loc: RemoteLoc {
                    server: server_key("srv", "bob"),
                    path: RemotePath::root().child("notes.txt"),
                },
                dest: dest.clone(),
                // Already cancelled before the worker even starts - the same
                // state a genuinely cancelled download reaches once its
                // first post-cancel chunk check runs.
                cancel: Arc::new(AtomicBool::new(true)),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(result.outcome, RemoteOutcome::Downloaded(Err(_))));
        assert!(!dest.exists(), "no partial file is left behind");
    }

    #[test]
    fn download_connection_lost_mid_copy_drops_the_session() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(
            server_key("srv", "bob"),
            local_fs.clone() as Arc<dyn RemoteFs>,
        );
        local_fs.fail(
            Call::OpenRead(RemotePath::root().child("notes.txt")),
            RemoteError::ConnectionLost("gone".to_string()),
        );
        let dest_dir = tempfile::tempdir().expect("tempdir");
        let dest = dest_dir.path().join("notes.txt");

        let result = run(
            1,
            Side::Left,
            RemoteJob::Download {
                loc: RemoteLoc {
                    server: server_key("srv", "bob"),
                    path: RemotePath::root().child("notes.txt"),
                },
                dest: dest.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(
            result.outcome,
            RemoteOutcome::Downloaded(Err(RemoteError::ConnectionLost(_)))
        ));
        assert!(
            !sessions.is_open(&server_key("srv", "bob")),
            "the dead session is dropped"
        );
        assert!(!dest.exists());
    }

    /// Review MAJOR 1 (round 2): a session dropped since the panel's own
    /// `List` (an idle SSH session timing out, F41.16) must not strand F3/
    /// F4/Enter behind a `NeedsSignIn` error when the session credentials
    /// would actually let it reconnect - `Download` follows exactly
    /// `List`/`Mkdir`'s own "no open session -> reconnect with `auth`"
    /// rule, never a dialog, and reports the freshly connected session back
    /// so `Sessions` picks it up again.
    #[test]
    fn download_reconnects_when_no_session_is_open_and_reports_the_fresh_session() {
        let (_root, _local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        let dest_dir = tempfile::tempdir().expect("tempdir");
        let dest = dest_dir.path().join("notes.txt");

        let result = run(
            1,
            Side::Left,
            RemoteJob::Download {
                loc: RemoteLoc {
                    server: server_key("srv", "bob"),
                    path: RemotePath::root().child("notes.txt"),
                },
                dest: dest.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Downloaded(outcome) = result.outcome else {
            panic!("expected Downloaded");
        };
        assert_eq!(outcome.expect("Ok"), dest);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"hello");
        assert_eq!(connector.connects().len(), 1, "reconnected once");
        assert!(
            result.session.is_some(),
            "the freshly connected session is reported back"
        );
    }

    /// Review MAJOR 1 (round 2): a reconnect that would need a dialog (here,
    /// credentials) never opens one from a job (F41.16) - it fails at once
    /// with the exact per-file `NeedsSignIn` text instead, the same mapping
    /// `check_target` already uses.
    #[test]
    fn download_reconnect_needing_credentials_fails_with_needs_sign_in() {
        let (_root, _local_fs, connector) = setup();
        connector.require_credentials(
            &endpoint("srv"),
            Credentials {
                user: "bob".to_string(),
                password: "pw".to_string(),
            },
        );
        let sessions = Arc::new(Sessions::new());
        let dest_dir = tempfile::tempdir().expect("tempdir");
        let dest = dest_dir.path().join("notes.txt");

        let result = run(
            1,
            Side::Left,
            RemoteJob::Download {
                loc: RemoteLoc {
                    server: server_key("srv", "bob"),
                    path: RemotePath::root().child("notes.txt"),
                },
                dest,
                cancel: Arc::new(AtomicBool::new(false)),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(
            result.outcome,
            RemoteOutcome::Downloaded(Err(RemoteError::NeedsSignIn))
        ));
        assert!(result.session.is_none());
        assert!(!sessions.is_open(&server_key("srv", "bob")));
    }

    /// Review MAJOR 1 (round 2): a reconnect failure that is not
    /// dialog-shaped keeps its own reason, wrapped as `ConnectionLost`
    /// (never a silent generic text) - the same mapping `check_target`
    /// already uses for an identical case.
    #[test]
    fn download_reconnect_other_error_becomes_connection_lost() {
        let (_root, _local_fs, connector) = setup();
        connector.script_error(&endpoint("srv"), Some(ConnectError::Timeout));
        let sessions = Arc::new(Sessions::new());
        let dest_dir = tempfile::tempdir().expect("tempdir");
        let dest = dest_dir.path().join("notes.txt");

        let result = run(
            1,
            Side::Left,
            RemoteJob::Download {
                loc: RemoteLoc {
                    server: server_key("srv", "bob"),
                    path: RemotePath::root().child("notes.txt"),
                },
                dest,
                cancel: Arc::new(AtomicBool::new(false)),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Downloaded(Err(RemoteError::ConnectionLost(reason))) = result.outcome
        else {
            panic!("expected Downloaded(Err(ConnectionLost(_)))");
        };
        assert_eq!(
            reason,
            connect_error_message(&ConnectError::Timeout, &server_key("srv", "bob"))
        );
    }

    #[test]
    fn open_host_key_unknown_surfaces_as_open_failed() {
        let (_root, _local_fs, connector) = setup();
        connector.set_host_key(
            &endpoint("srv"),
            Some(HostKeyInfo {
                key_type: "ED25519".to_string(),
                key_base64: "KEY1".to_string(),
                fingerprint: "SHA256:AAAA1111".to_string(),
            }),
        );
        let sessions = Arc::new(Sessions::new());

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(
            result.outcome,
            RemoteOutcome::OpenFailed(ConnectError::HostKeyUnknown(_))
        ));
        assert!(result.session.is_none());
    }

    #[test]
    fn spawn_sends_the_result_and_calls_repaint() {
        let (_root, _local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        let (tx, rx) = mpsc::channel();
        let repainted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let repainted_clone = repainted.clone();

        spawn(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            ctx(&sessions, &connector),
            tx,
            Arc::new(move || repainted_clone.store(true, std::sync::atomic::Ordering::SeqCst)),
        );

        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("result within 5s");
        assert_eq!(result.id, 1);
        assert!(matches!(result.outcome, RemoteOutcome::Listed { .. }));

        // Review round 3 (pre-existing test-only race, T197): `spawn`
        // sends the result *before* calling `repaint` (correct production
        // order - the UI must never pick up a result before it is fully
        // in the channel), so `recv_timeout` returning is no guarantee
        // `repaint` has run yet under load. Poll briefly instead of
        // asserting immediately.
        let deadline = Instant::now() + Duration::from_secs(1);
        while !repainted.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "repaint was never called");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // ---- F51.3/F51.5's log lines and cancellation (T267) -------------------

    /// A reporter with its own cancel flag and a receiver for its lines.
    fn test_reporter() -> (
        ConnectReporter,
        Arc<AtomicBool>,
        mpsc::Receiver<crate::connecting::ConnectLogEvent>,
    ) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let reporter = ConnectReporter::new(1, Side::Left, cancel.clone(), tx, Arc::new(|| {}));
        (reporter, cancel, rx)
    }

    /// Every line queued on `rx` so far, in order, as plain text.
    fn drain_lines(rx: &mpsc::Receiver<crate::connecting::ConnectLogEvent>) -> Vec<String> {
        let mut lines = Vec::new();
        while let Ok(event) = rx.try_recv() {
            lines.push(event.line.text);
        }
        lines
    }

    #[test]
    fn remote_open_with_no_session_logs_the_fake_lines_then_reading_root() {
        let (_root, _local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        let (reporter, _cancel, rx) = test_reporter();
        let ctx = WorkerContext {
            sessions: sessions.clone(),
            connector: connector.clone(),
            trust: KnownHosts::default(),
            reporter,
        };

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx,
        );

        assert!(matches!(result.outcome, RemoteOutcome::Listed { .. }));
        assert_eq!(
            drain_lines(&rx),
            vec![
                "Connecting to srv (fake)...".to_string(),
                "Signed in (fake).".to_string(),
                "Finding the home folder...".to_string(),
                "Reading /...".to_string(),
            ]
        );
    }

    #[test]
    fn remote_open_reusing_a_session_logs_nothing_and_does_not_reconnect() {
        let (_root, local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        sessions.insert(server_key("srv", "bob"), local_fs as Arc<dyn RemoteFs>);
        let (reporter, _cancel, rx) = test_reporter();
        let ctx = WorkerContext {
            sessions: sessions.clone(),
            connector: connector.clone(),
            trust: KnownHosts::default(),
            reporter,
        };

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx,
        );

        assert!(matches!(result.outcome, RemoteOutcome::Listed { .. }));
        assert_eq!(drain_lines(&rx), Vec::<String>::new());
        assert_eq!(connector.connects().len(), 0, "must not reconnect");
    }

    #[test]
    fn remote_open_with_a_pre_cancelled_reporter_fails_at_once_with_no_session() {
        let (_root, _local_fs, connector) = setup();
        let sessions = Arc::new(Sessions::new());
        let (tx, _rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(true));
        let reporter = ConnectReporter::new(1, Side::Left, cancel, tx, Arc::new(|| {}));
        let ctx = WorkerContext {
            sessions: sessions.clone(),
            connector: connector.clone(),
            trust: KnownHosts::default(),
            reporter,
        };

        let result = run(
            1,
            Side::Left,
            RemoteJob::Open {
                url_path: UrlPath::Home,
                server: server_key("srv", "bob"),
                auth: AuthInput::None,
            },
            &ctx,
        );

        assert!(result.session.is_none());
        match result.outcome {
            RemoteOutcome::OpenFailed(ConnectError::Other(text)) => {
                assert_eq!(text, CANCELLED_TEXT)
            }
            _ => panic!("expected OpenFailed(Other(CANCELLED_TEXT))"),
        }
    }

    /// F51.5: a held connect that ignores cancel while held (set
    /// uncancellable, mirroring `localdir`'s own identical test for
    /// `FakeConnector::connect_logged` itself) can still end up cancelled by
    /// the time it finally succeeds - the worker must notice that on its own,
    /// right after the connect returns, and still keep the fresh session.
    #[test]
    fn remote_open_cancelled_after_a_fresh_connect_still_keeps_the_session() {
        let (_root, _local_fs, connector) = setup();
        let srv = endpoint("srv");
        let hold = connector.hold(&srv);
        connector.set_uncancellable(&srv, true);
        let sessions = Arc::new(Sessions::new());
        let (tx, _rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let reporter = ConnectReporter::new(1, Side::Left, cancel.clone(), tx, Arc::new(|| {}));
        let ctx = WorkerContext {
            sessions: sessions.clone(),
            connector: connector.clone(),
            trust: KnownHosts::default(),
            reporter,
        };

        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = run(
                1,
                Side::Left,
                RemoteJob::Open {
                    url_path: UrlPath::Home,
                    server: server_key("srv", "bob"),
                    auth: AuthInput::None,
                },
                &ctx,
            );
            let _ = done_tx.send(result);
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "must still be blocked on the hold"
        );
        cancel.store(true, Ordering::SeqCst);
        assert!(
            done_rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "an uncancellable hold must ignore the cancel flag"
        );
        hold.release();
        let result = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("finished within 1s of release");

        assert!(result.session.is_some(), "the fresh session is kept");
        match result.outcome {
            RemoteOutcome::OpenFailed(ConnectError::Other(text)) => {
                assert_eq!(text, CANCELLED_TEXT)
            }
            _ => panic!("expected OpenFailed(Other(CANCELLED_TEXT))"),
        }
    }

    /// F51.5: the same "cancelled right after a fresh connect" check as
    /// `remote_open_cancelled_after_a_fresh_connect_still_keeps_the_session`,
    /// but for `CheckTarget` - review MINOR (round 3): `check_target` had no
    /// such check at all, so a cancelled `CheckTarget` job used to run
    /// `resolve_url_path`/`stat` after a fresh connect instead of returning
    /// at once like every other job kind.
    #[test]
    fn remote_check_target_cancelled_after_a_fresh_connect_still_keeps_the_session() {
        let (_root, _local_fs, connector) = setup();
        let srv = endpoint("srv");
        let hold = connector.hold(&srv);
        connector.set_uncancellable(&srv, true);
        let sessions = Arc::new(Sessions::new());
        let (tx, _rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let reporter = ConnectReporter::new(1, Side::Left, cancel.clone(), tx, Arc::new(|| {}));
        let ctx = WorkerContext {
            sessions: sessions.clone(),
            connector: connector.clone(),
            trust: KnownHosts::default(),
            reporter,
        };

        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = run(
                1,
                Side::Left,
                RemoteJob::CheckTarget {
                    server: server_key("srv", "bob"),
                    url_path: UrlPath::Absolute(RemotePath::root().child("docs")),
                    auth: AuthInput::None,
                },
                &ctx,
            );
            let _ = done_tx.send(result);
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "must still be blocked on the hold"
        );
        cancel.store(true, Ordering::SeqCst);
        assert!(
            done_rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "an uncancellable hold must ignore the cancel flag"
        );
        hold.release();
        let result = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("finished within 1s of release");

        assert!(result.session.is_some(), "the fresh session is kept");
        match result.outcome {
            RemoteOutcome::OpenFailed(ConnectError::Other(text)) => {
                assert_eq!(text, CANCELLED_TEXT)
            }
            _ => panic!("expected OpenFailed(Other(CANCELLED_TEXT))"),
        }
    }
}
