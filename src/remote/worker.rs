//! The background reads of remote folders (F41.2/F41.7/F41.9, 5.21
//! "Worker"), task T197. Every request runs on its own thread, so the UI
//! thread never waits for the network (F41.21) - the `net/worker.rs`
//! pattern, reused here for SFTP/SCP/FTPS instead of SMB shares.
//!
//! Only the three jobs T197 needs are here: `Open` (F41.2: connect, or
//! reuse an already-open session, then read the target folder), `List`
//! (F41.7: read an already-open session's folder) and `CheckTarget`
//! (F41.9's background stat of a transfer target - the job/pending
//! plumbing only; wiring it into the Transfer dialog is T199/T200's job).
//! `Mkdir`/`Download` (F41.12/F41.13/F41.14) are added by later tasks.

use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::app::Side;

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
    /// F41.9's background stat of a transfer target. Unlike `List`, this
    /// never opens a host-key/credentials dialog on a reconnect (F41.16: "a
    /// job never opens a dialog") - a reconnect that would need one instead
    /// fails with [`RemoteError::NeedsSignIn`], exactly like a transfer job.
    CheckTarget { loc: RemoteLoc, auth: AuthInput },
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
    /// `CheckTarget`'s raw stat result (F41.9).
    Checked(Result<Option<RemoteMeta>, RemoteError>),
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
    ctx.connector
        .connect(server, auth, &ctx.trust)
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
    let resolved = resolve_url_path(fs.as_ref(), &url_path)
        .and_then(|path| resolve_listing(fs.as_ref(), &path).map(|listing| (path, listing)));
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

/// Whether a reconnect failure for a `List`/`CheckTarget` job should surface
/// as a dialog-worthy [`RemoteOutcome::OpenFailed`] (`List`, since it backs
/// a panel navigation, F41.16) or be folded into
/// [`RemoteError::NeedsSignIn`] instead (`CheckTarget`, which backs the
/// Transfer dialog's background check - F41.16's "a job never opens a
/// dialog").
enum ReconnectDialogPolicy {
    MayDialog,
    NeedsSignIn,
}

/// Does one `List` or `CheckTarget` request. Runs on the worker thread.
/// `check_only` picks `fs.stat` (`CheckTarget`) over the full
/// stat-then-list (`List`); `policy` picks what a reconnect failure becomes.
fn list_or_check(
    id: u64,
    side: Side,
    loc: RemoteLoc,
    auth: AuthInput,
    ctx: &WorkerContext,
    policy: ReconnectDialogPolicy,
    check_only: bool,
) -> RemoteResult {
    let (fs, is_new) = match get_or_connect(&loc.server, &auth, ctx) {
        Ok(pair) => pair,
        Err(e) => {
            return match policy {
                ReconnectDialogPolicy::MayDialog => RemoteResult {
                    id,
                    side,
                    session: None,
                    outcome: RemoteOutcome::OpenFailed(e),
                },
                // MINOR m3 (code review round 1): only a sign-in-shaped
                // failure becomes `NeedsSignIn` (F41.14's exact per-file
                // text, "the server needs you to sign in again" - true for
                // a host key or credentials problem, never for the server
                // simply being unreachable). Anything else keeps its own
                // reason, via the same `connect_error_message` text F41.8's
                // plain Error dialog would have shown for a `List`/`Open`
                // pending's identical failure.
                ReconnectDialogPolicy::NeedsSignIn => {
                    let error = match e {
                        ConnectError::HostKeyUnknown(_)
                        | ConnectError::HostKeyChanged { .. }
                        | ConnectError::NeedsCredentials
                        | ConnectError::AuthFailed => RemoteError::NeedsSignIn,
                        other => {
                            RemoteError::ConnectionLost(connect_error_message(&other, &loc.server))
                        }
                    };
                    RemoteResult {
                        id,
                        side,
                        session: None,
                        outcome: RemoteOutcome::Checked(Err(error)),
                    }
                }
            };
        }
    };
    let session = if is_new {
        Some((loc.server.clone(), fs.clone()))
    } else {
        None
    };
    if check_only {
        let outcome = match fs.stat(&loc.path) {
            Ok(meta) => RemoteOutcome::Checked(Ok(meta)),
            Err(e) => {
                if matches!(e, RemoteError::ConnectionLost(_)) {
                    ctx.sessions.drop_session(&loc.server);
                }
                RemoteOutcome::Checked(Err(e))
            }
        };
        return RemoteResult {
            id,
            side,
            session,
            outcome,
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

/// Does one request. Runs on the worker thread.
fn run(id: u64, side: Side, job: RemoteJob, ctx: &WorkerContext) -> RemoteResult {
    match job {
        RemoteJob::Open {
            url_path,
            server,
            auth,
        } => open(id, side, url_path, server, auth, ctx),
        RemoteJob::List { loc, auth } => list_or_check(
            id,
            side,
            loc,
            auth,
            ctx,
            ReconnectDialogPolicy::MayDialog,
            false,
        ),
        RemoteJob::CheckTarget { loc, auth } => list_or_check(
            id,
            side,
            loc,
            auth,
            ctx,
            ReconnectDialogPolicy::NeedsSignIn,
            true,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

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

        let loc = RemoteLoc {
            server: server_key("srv", "bob"),
            path: RemotePath::root().child("docs"),
        };
        let result = run(
            1,
            Side::Left,
            RemoteJob::CheckTarget {
                loc,
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        let RemoteOutcome::Checked(Ok(Some(meta))) = result.outcome else {
            panic!("expected Checked(Ok(Some(_)))");
        };
        assert_eq!(meta.kind, RemoteKind::Dir);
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
        let loc = RemoteLoc {
            server: server_key("srv", "bob"),
            path: RemotePath::root(),
        };
        let result = run(
            1,
            Side::Left,
            RemoteJob::CheckTarget {
                loc,
                auth: AuthInput::None,
            },
            &ctx(&sessions, &connector),
        );

        assert!(matches!(
            result.outcome,
            RemoteOutcome::Checked(Err(RemoteError::NeedsSignIn))
        ));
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
        assert!(repainted.load(std::sync::atomic::Ordering::SeqCst));
    }
}
