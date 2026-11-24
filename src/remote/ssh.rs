//! The real SSH connector and SFTP backend (task T203, DESIGN.md 5.21 "The
//! real connector"): [`SystemRemoteConnector`] (F41.2/F41.4/F41.5, Q219's
//! lazily built runtime) and [`SftpFs`] (F41.6-F41.13, `russh-sftp`).
//!
//! `scp://` (T204) and `ftps://` (T205, `super::ftps::connect_ftps`) are
//! dispatched from [`connect_inner`] below, sharing this module's lazily
//! built runtime and `shut_down` flag; `ftps://` has no host keys of its own,
//! so it never touches `trust`. Nothing here is wired into `main.rs` yet
//! (T206) - `AppState::new`/`new_with_repaint` keep installing
//! [`super::NoRemoteConnector`], so no existing test can open a real network
//! connection (5.21 "Test seam").
//!
//! **The host-key capture (F41.4).** `russh::client::connect` only ever
//! reports whether the whole handshake succeeded, never which host key it
//! rejected - [`ClientHandler::check_server_key`] is the one place that ever
//! sees the offered key AND the `trust: &KnownHosts` snapshot at the same
//! time, so it decides [`Trust`] right there and copies both the key and
//! that verdict into a shared slot before returning `Ok(false)` to abort the
//! handshake. [`ssh_connect`] reads the slot back out once `connect` returns
//! `Err`, so it can never disagree with what `check_server_key` actually
//! saw.
//!
//! **Sign-in order (F41.5, Q222).** After the host key is accepted,
//! [`ssh_connect`] calls `authenticate_none` first (to learn the server's
//! allowed methods for [`ConnectError::NoPasswordMethods`]), then
//! `authenticate_password`, then keyboard-interactive, answering every
//! prompt with the password, for at most 3 rounds.
//!
//! **The empty-user ordering (T203's own note, DESIGN.md near "T203's
//! empty-user ordering").** `ServerKey::user` can be empty (Q221: a URL with
//! no user is let through to a real connect attempt, per F41.24's own
//! `cd sftp://srv` example). [`ssh_connect`] still runs the TCP connect, the
//! SSH handshake and the host-key check FIRST, exactly as it would for a URL
//! that does have a user - only once that succeeds does it look at
//! `server.user`/`auth` at all, and only then returns
//! [`ConnectError::NeedsCredentials`] for an empty user or a missing
//! password. A naive "no user -> skip straight to the credentials dialog"
//! shortcut would never show the `Unknown server` dialog for a first
//! connection with no user in the URL, which F41.24 requires.
//!
//! **The runtime (Q219).** [`SystemRemoteConnector`] owns one
//! `tokio::runtime::Runtime`, built lazily on the first `connect`. Every
//! caller after that only ever touches a cheaply-cloneable
//! `tokio::runtime::Handle` (kept in a lock-free `OnceLock`), so concurrent
//! requests on different sessions never contend on a connector-wide lock;
//! the owned `Runtime` itself sits in a `Mutex` touched only once at build
//! time, and once more whenever it is torn down. Tearing it down is bounded
//! on every path, not only at exit: the normal exit path
//! ([`SystemRemoteConnector::shutdown`]) takes the `Runtime` back by value so
//! `Runtime::shutdown_timeout` can bound its own teardown by the caller's
//! `budget`, and `impl Drop for SystemRemoteConnector` (F51.9, the T263
//! follow-up fix) does the same with `drop_budget` on every other path -
//! including a panic unwind - so a stalled DNS lookup left on tokio's
//! blocking pool can never hang teardown indefinitely (T265).
//!
//! **F51.3's log lines and cancellable connect (task T268, DESIGN.md 5.28).**
//! [`RemoteConnector::connect_logged`] is overridden here (`connect` just
//! forwards to it with a [`ConnectReporter::silent`]): it keeps the
//! `shut_down` check, then races [`connect_inner`] against [`wait_cancelled`]
//! under the existing `NET_TIMEOUT`, so Cancel (F51.4/F51.5) stops a real
//! connect at its next await point rather than only being checked before/
//! after it. The reporter is threaded through [`connect_inner`],
//! [`ssh_connect`], `connect_sftp`, `connect_scp` and (`ftps.rs`)
//! `connect_ftps`; [`ClientHandler`] keeps a clone for the host-key line.
//! Name lookup is [`resolve`] (Q318): skipped for an IP literal, otherwise a
//! real `tokio::net::lookup_host` with its own `Looking up ...`/
//! `<host> is ...` lines, feeding `&[SocketAddr]` to `russh::client::connect`
//! in place of `(host, port)` - confirmed from `russh` 0.65.2's own source
//! (`client::connect<A: tokio::net::ToSocketAddrs>`) that this works, no
//! fallback needed. `ftps.rs`'s `open_session` (shared by `connect_ftps`,
//! `fork` and the transfer pool) takes a `&ConnectReporter` too, reusing this
//! module's [`resolve`]/[`describe_addresses`]; every caller other than the
//! one user-visible connect passes `ConnectReporter::silent()`.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, Disconnect};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File as SftpFile;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, StatusCode};

use super::scp::{ExecOutput, ExecStream, ExecTransport, ScpFs};
use super::{
    lock, AuthInput, ConnectError, HostKeyInfo, KnownHosts, RemoteConnector, RemoteEntry,
    RemoteError, RemoteFs, RemoteKind, RemoteListing, RemoteMeta, RemotePath, RemoteWriter, Scheme,
    ServerKey, SkipKind, Trust,
};
use crate::connecting::{ConnectReporter, CANCELLED_TEXT};
use crate::net::NET_TIMEOUT;
use crate::teardown;

/// Best-effort text for an application-initiated disconnect (F41.4/F41.5's
/// own "the connection is closed"/sign-in failure paths): never shown to the
/// user, only sent on the wire.
const DISCONNECT_MESSAGE: &str = "";
const DISCONNECT_LANGUAGE: &str = "en";

async fn polite_disconnect(handle: &client::Handle<ClientHandler>) {
    let _ = handle
        .disconnect(
            Disconnect::ByApplication,
            DISCONNECT_MESSAGE,
            DISCONNECT_LANGUAGE,
        )
        .await;
}

/// `SystemRemoteConnector { runtime: OnceLock<tokio::runtime::Runtime> }`
/// (Q219, DESIGN.md 5.21). Handles `sftp://` for now; `scp://`/`ftps://` are
/// T204/T205.
pub struct SystemRemoteConnector {
    /// Lock-free after the first successful build: every `connect` call only
    /// ever reads this, never locks anything (see this module's own doc
    /// comment for why that matters for concurrent sessions). `Err` once the
    /// underlying `Runtime` failed to build - every later call sees the same
    /// failure rather than retrying the build (Q219: "a build failure gives
    /// `ConnectError::Other(<text>)`").
    handle: OnceLock<Result<tokio::runtime::Handle, String>>,
    /// The owned `Runtime`, stashed here only so [`Self::shutdown`] can take
    /// it back by value (`Runtime::block_on`/`Handle::block_on` only ever
    /// need a borrow, never ownership - every other caller goes through
    /// `handle` above instead). Locked exactly twice in the connector's
    /// whole lifetime: once when [`Self::ensure_handle`] builds it, once at
    /// [`Self::shutdown`].
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    /// Set by [`Self::shutdown`] (MINOR 4, review round 1), before the
    /// `Runtime` is actually torn down: `Handle::block_on`/`Runtime::
    /// block_on` on an already-shut-down runtime panics the calling thread
    /// ("A Tokio 1.x context was found, but it is being shutdown") rather
    /// than returning an error - every timer poll inside a `russh`/
    /// `russh-sftp` request hits exactly that, including `connect`'s own
    /// `tokio::time::timeout`. A clone of this flag is handed to every
    /// [`SftpFs`] (and its read/write adapters) this connector ever builds,
    /// so each one can check it and fail cleanly instead of ever reaching
    /// the dead runtime.
    shut_down: Arc<AtomicBool>,
    /// How long `impl Drop` waits for the runtime to shut down before
    /// giving up on it (F51.9; Q321) - see that impl's own doc comment.
    /// `teardown::TEARDOWN_BUDGET` outside tests; lowered by
    /// [`Self::set_drop_budget_for_test`] so a test blocking the runtime on
    /// purpose doesn't also have to wait out the real 2 s budget.
    drop_budget: Duration,
}

impl Default for SystemRemoteConnector {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemRemoteConnector {
    pub fn new() -> Self {
        SystemRemoteConnector {
            handle: OnceLock::new(),
            runtime: Mutex::new(None),
            shut_down: Arc::new(AtomicBool::new(false)),
            drop_budget: teardown::TEARDOWN_BUDGET,
        }
    }

    /// Lowers `drop_budget` below `TEARDOWN_BUDGET`; tests only.
    #[cfg(test)]
    fn set_drop_budget_for_test(&mut self, budget: Duration) {
        self.drop_budget = budget;
    }

    fn ensure_handle(&self) -> Result<tokio::runtime::Handle, ConnectError> {
        let result = self.handle.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .map(|runtime| {
                    let handle = runtime.handle().clone();
                    *lock(&self.runtime) = Some(runtime);
                    handle
                })
                .map_err(|e| e.to_string())
        });
        result.clone().map_err(ConnectError::Other)
    }
}

impl RemoteConnector for SystemRemoteConnector {
    fn connect(
        &self,
        server: &ServerKey,
        auth: &AuthInput,
        trust: &KnownHosts,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        self.connect_logged(server, auth, trust, &ConnectReporter::silent())
    }

    /// T268 (DESIGN.md 5.28, Q319's layer 3): the call `net::worker`/
    /// `remote::worker` actually use. Keeps the `shut_down` check `connect`
    /// used to make up front (MINOR 4, review round 1 - see this module's
    /// own doc comment), then races the real connect against the cancel
    /// flag, under the same `NET_TIMEOUT` as before.
    fn connect_logged(
        &self,
        server: &ServerKey,
        auth: &AuthInput,
        trust: &KnownHosts,
        reporter: &ConnectReporter,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(ConnectError::Other(
                "the app is exiting; no new connection can be made".to_string(),
            ));
        }
        let runtime_handle = self.ensure_handle()?;
        let server = server.clone();
        let auth = auth.clone();
        let trust = trust.clone();
        let fs_handle = runtime_handle.clone();
        let shut_down = self.shut_down.clone();
        let reporter = reporter.clone();
        runtime_handle.block_on(async move {
            let raced = tokio::time::timeout(NET_TIMEOUT, async {
                tokio::select! {
                    biased;
                    () = wait_cancelled(&reporter) => {
                        Err(ConnectError::Other(CANCELLED_TEXT.to_string()))
                    }
                    result = connect_inner(&server, &auth, &trust, &fs_handle, &shut_down, &reporter) => {
                        result
                    }
                }
            })
            .await;
            match raced {
                Ok(result) => result,
                Err(_) => Err(ConnectError::Timeout),
            }
        })
    }

    fn shutdown(&self, budget: Duration) {
        // Set BEFORE the runtime is actually torn down (MINOR 4): any
        // `SftpFs`/adapter call that is already past this check and into
        // `block_on` by the time `shutdown_timeout` runs is a pre-existing,
        // unrelated race the budget below is meant to bound anyway; the
        // flag's job is only to stop every call that checks it *after*
        // this point from ever reaching the dead runtime.
        self.shut_down.store(true, Ordering::SeqCst);
        if let Some(runtime) = lock(&self.runtime).take() {
            runtime.shutdown_timeout(budget);
        }
    }
}

impl Drop for SystemRemoteConnector {
    /// Bounded teardown on every path other than the normal exit's own
    /// explicit [`Self::shutdown`] call (F51.9, the T263 follow-up fix;
    /// Q321): a `SystemRemoteConnector` dropped any other way - including
    /// during a panic unwind - used to hand its `Runtime` to ordinary drop
    /// glue, which Tokio documents as waiting *indefinitely* for every task
    /// to finish, including blocking-pool tasks such as a stalled DNS
    /// lookup (`tokio::net::lookup_host`). This bounds that wait by
    /// `drop_budget` instead, the same way [`Self::shutdown`] already
    /// bounds it by its own caller-supplied `budget`.
    ///
    /// This is a no-op if [`Self::shutdown`] already ran: `shut_down` is
    /// already `true` and `runtime` is already `None`, so `take()` finds
    /// nothing to tear down here.
    ///
    /// `Runtime::shutdown_timeout` (the blocking, non-zero-timeout form)
    /// panics if called from inside a running async context ("Cannot drop
    /// a runtime in a context where blocking is not allowed"), and a panic
    /// inside `Drop` during an unwind would abort the process - so when
    /// `tokio::runtime::Handle::try_current()` says we're already inside
    /// one (e.g. this connector is being dropped from within some other
    /// runtime's `block_on`), this uses `shutdown_background` instead,
    /// which returns immediately without waiting for the runtime's threads
    /// to finish, which is exactly why it's safe to call from inside
    /// another async context.
    fn drop(&mut self) {
        self.shut_down.store(true, Ordering::SeqCst);
        if let Some(runtime) = lock(&self.runtime).take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                runtime.shutdown_background();
            } else {
                runtime.shutdown_timeout(self.drop_budget);
            }
        }
    }
}

async fn connect_inner(
    server: &ServerKey,
    auth: &AuthInput,
    trust: &KnownHosts,
    runtime_handle: &tokio::runtime::Handle,
    shut_down: &Arc<AtomicBool>,
    reporter: &ConnectReporter,
) -> Result<Arc<dyn RemoteFs>, ConnectError> {
    match server.scheme {
        Scheme::Sftp => {
            connect_sftp(server, auth, trust, runtime_handle, shut_down, reporter).await
        }
        Scheme::Scp => connect_scp(server, auth, trust, runtime_handle, shut_down, reporter).await,
        Scheme::Ftps => {
            super::ftps::connect_ftps(server, auth, trust, runtime_handle, shut_down, reporter)
                .await
        }
    }
}

/// Q319's layer 3: polls `reporter.is_cancelled()` every
/// [`CANCEL_POLL_INTERVAL`], forever. For [`ConnectReporter::silent`],
/// `is_cancelled` is always `false`, so this never resolves - the same
/// observable behaviour 5.28 describes as `std::future::pending()` for that
/// case.
async fn wait_cancelled(reporter: &ConnectReporter) {
    loop {
        if reporter.is_cancelled() {
            return;
        }
        tokio::time::sleep(CANCEL_POLL_INTERVAL).await;
    }
}

/// How often [`wait_cancelled`] polls the cancel flag (Q319: "polled every
/// 50 ms").
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Q318: resolves `host` ourselves (rather than letting `russh`/`suppaftp`
/// resolve it internally) so `Looking up ...` is a real, separately visible
/// step - skipped entirely, with no lines at all, for an IP literal. `port`
/// is folded into every returned address so the caller can hand the slice
/// straight to `russh::client::connect`/`suppaftp`'s connect functions in
/// place of `(host, port)`: both accept `tokio::net::ToSocketAddrs`, which is
/// implemented for `&[SocketAddr]` (confirmed by reading each crate's own
/// source, not guessed - this module's own doc comment).
pub(crate) async fn resolve(
    host: &str,
    port: u16,
    reporter: &ConnectReporter,
) -> Result<Vec<SocketAddr>, ConnectError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    reporter.line(format!("Looking up {host}..."));
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| ConnectError::Unreachable(e.to_string()))?
        .collect();
    if addrs.is_empty() {
        return Err(ConnectError::Unreachable(
            "the name resolved to no addresses".to_string(),
        ));
    }
    reporter.line(describe_addresses(host, &addrs));
    Ok(addrs)
}

/// F51.3's `<host> is <ip>[ (and N more address(es))]` line - a plain,
/// unit-tested function. Never panics on an empty slice (should not happen -
/// [`resolve`] never calls it with one - but this stays total rather than
/// indexing `addrs[0]` directly).
pub(crate) fn describe_addresses(host: &str, addrs: &[SocketAddr]) -> String {
    let Some((first, rest)) = addrs.split_first() else {
        return format!("{host} has no addresses");
    };
    let first = first.ip();
    match rest.len() {
        0 => format!("{host} is {first}"),
        extra => {
            let word = if extra == 1 { "address" } else { "addresses" };
            format!("{host} is {first} (and {extra} more {word})")
        }
    }
}

/// What [`ClientHandler::check_server_key`] captured for the one host key
/// the server offered: the key itself, plus [`KnownHosts::check`]'s verdict
/// on it, decided right there - see this module's own doc comment.
#[derive(Clone)]
struct CapturedKey {
    info: HostKeyInfo,
    trust: Trust,
}

struct ClientHandler {
    captured: Arc<Mutex<Option<CapturedKey>>>,
    trust: KnownHosts,
    host: String,
    port: u16,
    /// A clone for F51.3's `The server's host key is ...` line (task T268):
    /// this is the one place that ever sees the offered key, so it is also
    /// the one place that can log it - for every path, known, unknown or
    /// changed alike, since this line only ever reports what was offered,
    /// never whether the attempt as a whole succeeds (F51.3's "no failure
    /// line" rule is about the result, not about this line).
    reporter: ConnectReporter,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        let Ok(raw) = key.to_bytes() else {
            // MINOR 1 (review round 1): an encoding failure must never be
            // silently turned into a matchable (but wrong) empty key - with
            // nothing written to `captured`, `ssh_connect` falls back to an
            // ordinary handshake-failure text instead of risking an
            // "Unknown server" dialog offering to trust a key that was
            // never actually read (and that could later spuriously "match"
            // another key that also fails to encode the same way).
            return Ok(false);
        };
        let key_type = key.algorithm().to_string();
        let key_base64 = STANDARD.encode(raw);
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        self.reporter.line(format!(
            "The server's host key is {key_type} {fingerprint}."
        ));
        let info = HostKeyInfo {
            key_type: key_type.clone(),
            key_base64: key_base64.clone(),
            fingerprint,
        };
        let trust = self
            .trust
            .check(&self.host, self.port, &key_type, &key_base64);
        let known = trust == Trust::Known;
        *lock(&self.captured) = Some(CapturedKey { info, trust });
        Ok(known)
    }
}

/// Every `russh::Error` reaching here is the one the whole connect attempt
/// (TCP, handshake, or sign-in I/O) actually failed with: an `IO` error
/// means the server could not be reached (F41.8's "the connection is
/// refused, reset or unreachable" family), a `ConnectionTimeout` is
/// `russh`'s own internal timeout, and everything else is a handshake-level
/// protocol failure.
fn map_connect_error(e: russh::Error) -> ConnectError {
    match e {
        russh::Error::IO(io_err) => ConnectError::Unreachable(io_err.to_string()),
        russh::Error::ConnectionTimeout => ConnectError::Timeout,
        other => ConnectError::Handshake(other.to_string()),
    }
}

/// `authenticate_none`'s returned method list, as plain strings for
/// [`ConnectError::NoPasswordMethods`] (F41.5's exact "it allows: publickey"
/// text is built from this by `connect_error_message`).
fn method_names(result: &AuthResult) -> Vec<String> {
    match result {
        AuthResult::Success => Vec::new(),
        AuthResult::Failure {
            remaining_methods, ..
        } => remaining_methods
            .iter()
            .map(|kind| <&str>::from(kind).to_string())
            .collect(),
    }
}

/// F41.5/Q222: keyboard-interactive sign-in, answering every prompt with
/// `password`, for at most 3 rounds. `Ok(true)` on success, `Ok(false)` on a
/// refusal or once the round limit is reached.
async fn keyboard_interactive_sign_in(
    handle: &mut client::Handle<ClientHandler>,
    user: &str,
    password: &str,
) -> Result<bool, russh::Error> {
    let mut response = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await?;
    for _ in 0..3 {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = vec![password.to_string(); prompts.len()];
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    // MAJOR 2 (review round 1): every loop iteration above only ever
    // re-enters for an `InfoRequest` (every other arm returns directly), so
    // the reply to the LAST round's own `respond` call - which may well be
    // `Success` - was never looked at before this fix, and a server whose
    // 3rd prompt was answered correctly was still reported as a refusal.
    // This is not a 4th round of answering - it only ever reads whatever
    // `response` the loop's final `respond` call already produced.
    Ok(matches!(response, KeyboardInteractiveAuthResponse::Success))
}

/// F51.3's `Signing in as <user>...` line (T268) - built from `user` alone.
/// Deliberately takes no `AuthInput`/password at all, so it is structurally
/// impossible for this to echo one (see `sign_in_line_helpers_...` below).
fn signing_in_as_line(user: &str) -> String {
    format!("Signing in as {user}...")
}

/// F51.3's per-method sign-in lines and success line (T268): plain
/// constants, so - like [`signing_in_as_line`] - there is no password
/// anywhere nearby for one of these to accidentally pick up.
const TRYING_PASSWORD_LINE: &str = "Trying a password...";
const TRYING_KEYBOARD_INTERACTIVE_LINE: &str = "Trying keyboard-interactive sign-in...";
const SIGNED_IN_LINE: &str = "Signed in.";

/// The SSH connect shared by `sftp://` and (later, T204) `scp://`: name
/// lookup, TCP, handshake with the host-key capture, then F41.5's sign-in.
/// Returns the open, authenticated `Handle` for the caller to open whatever
/// channel its own subsystem/exec needs. `reporter` gets F51.3's lines
/// (T268): `resolve`'s own lookup lines, `Opening a connection on port
/// ...`, the host-key line (from [`ClientHandler::check_server_key`]),
/// `Signing in as ...`, one line per sign-in method actually tried, and
/// `Signed in.` on success. No line is ever built from `password` - see
/// [`signing_in_as_line`]/[`TRYING_PASSWORD_LINE`]/
/// [`TRYING_KEYBOARD_INTERACTIVE_LINE`]/[`SIGNED_IN_LINE`], none of which
/// take it as an argument at all.
async fn ssh_connect(
    server: &ServerKey,
    auth: &AuthInput,
    trust: &KnownHosts,
    reporter: &ConnectReporter,
) -> Result<client::Handle<ClientHandler>, ConnectError> {
    let addrs = resolve(&server.host, server.port, reporter).await?;

    let captured: Arc<Mutex<Option<CapturedKey>>> = Arc::new(Mutex::new(None));
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        inactivity_timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    });
    let handler = ClientHandler {
        captured: captured.clone(),
        trust: trust.clone(),
        host: server.host.clone(),
        port: server.port,
        reporter: reporter.clone(),
    };

    reporter.line(format!("Opening a connection on port {}...", server.port));
    let connect_result = client::connect(config, addrs.as_slice(), handler).await;

    let mut handle = match connect_result {
        Ok(handle) => handle,
        Err(e) => {
            return Err(match lock(&captured).take() {
                Some(CapturedKey {
                    info,
                    trust: Trust::Unknown,
                }) => ConnectError::HostKeyUnknown(Box::new(info)),
                Some(CapturedKey {
                    info,
                    trust: Trust::Changed { trusted },
                }) => ConnectError::HostKeyChanged {
                    trusted: Box::new(trusted),
                    offered: Box::new(info),
                },
                // `Trust::Known` here would mean the handshake failed for
                // some OTHER reason right after `check_server_key` accepted
                // the key, or no key was ever captured at all (a TCP-level
                // failure) - either way this is an ordinary transport/
                // handshake failure, not a host-key problem.
                _ => map_connect_error(e),
            });
        }
    };

    // F41.4: the host key is accepted from here on - every failure below is
    // F41.5's sign-in, never the host key again. T203's own empty-user
    // ordering note (this module's doc comment): this check runs only now,
    // after the host-key step above, exactly as it would for a URL that did
    // have a user.
    if server.user.is_empty() {
        polite_disconnect(&handle).await;
        return Err(ConnectError::NeedsCredentials);
    }
    let Some(password) = (match auth {
        AuthInput::Password(creds) => Some(creds.password.clone()),
        AuthInput::None => None,
    }) else {
        polite_disconnect(&handle).await;
        return Err(ConnectError::NeedsCredentials);
    };
    let user = server.user.as_str();

    reporter.line(signing_in_as_line(user));

    let none_result = match handle.authenticate_none(user).await {
        Ok(result) => result,
        Err(e) => {
            polite_disconnect(&handle).await;
            return Err(map_connect_error(e));
        }
    };
    if none_result.success() {
        reporter.line(SIGNED_IN_LINE);
        return Ok(handle);
    }

    let allowed = method_names(&none_result);
    if allowed.is_empty() {
        // MINOR 2 (review round 1): `russh`'s own `wait_recv_reply` reports
        // a mid-flight dropped channel the same way as a real
        // `AuthFailure` with an empty method list (`Reply` channel closed
        // -> `AuthResult::Failure { remaining_methods: MethodSet::empty(),
        // .. }`) - indistinguishable, from here, from a server that
        // genuinely advertises no methods at all. Reading an empty list as
        // `NoPasswordMethods` would print the nonsensical "...sign-in (it
        // allows: )" text; a dropped connection is by far the more likely
        // cause, so this is reported as a handshake failure instead.
        polite_disconnect(&handle).await;
        return Err(ConnectError::Handshake(
            "the server closed the connection during sign-in".to_string(),
        ));
    }
    let allows_password = allowed.iter().any(|m| m == "password");
    let allows_keyboard_interactive = allowed.iter().any(|m| m == "keyboard-interactive");
    if !allows_password && !allows_keyboard_interactive {
        polite_disconnect(&handle).await;
        return Err(ConnectError::NoPasswordMethods(allowed));
    }

    if allows_password {
        reporter.line(TRYING_PASSWORD_LINE);
        match handle.authenticate_password(user, password.as_str()).await {
            Ok(result) if result.success() => {
                reporter.line(SIGNED_IN_LINE);
                return Ok(handle);
            }
            Ok(_) => {}
            Err(e) => {
                polite_disconnect(&handle).await;
                return Err(map_connect_error(e));
            }
        }
    }

    if allows_keyboard_interactive {
        reporter.line(TRYING_KEYBOARD_INTERACTIVE_LINE);
        match keyboard_interactive_sign_in(&mut handle, user, &password).await {
            Ok(true) => {
                reporter.line(SIGNED_IN_LINE);
                return Ok(handle);
            }
            Ok(false) => {}
            Err(e) => {
                polite_disconnect(&handle).await;
                return Err(map_connect_error(e));
            }
        }
    }

    polite_disconnect(&handle).await;
    Err(ConnectError::AuthFailed)
}

/// Opens the `sftp` subsystem over `ssh_handle`'s own session channel
/// (F41.8: "open a session channel, `request_subsystem(\"sftp\")`") and
/// builds the [`SftpFs`] over it.
async fn connect_sftp(
    server: &ServerKey,
    auth: &AuthInput,
    trust: &KnownHosts,
    runtime_handle: &tokio::runtime::Handle,
    shut_down: &Arc<AtomicBool>,
    reporter: &ConnectReporter,
) -> Result<Arc<dyn RemoteFs>, ConnectError> {
    let ssh_handle = ssh_connect(server, auth, trust, reporter).await?;
    reporter.line("Starting SFTP...");

    let mut channel = match ssh_handle.channel_open_session().await {
        Ok(channel) => channel,
        Err(e) => {
            polite_disconnect(&ssh_handle).await;
            return Err(map_connect_error(e));
        }
    };
    if let Err(e) = channel.request_subsystem(true, "sftp").await {
        polite_disconnect(&ssh_handle).await;
        return Err(map_connect_error(e));
    }
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => break,
            Some(ChannelMsg::Failure) => {
                polite_disconnect(&ssh_handle).await;
                return Err(ConnectError::NoSftp(
                    "the server rejected the sftp subsystem request".to_string(),
                ));
            }
            Some(_) => continue,
            None => {
                return Err(ConnectError::NoSftp(
                    "the connection closed before the server replied".to_string(),
                ));
            }
        }
    }

    let sftp = match SftpSession::new(channel.into_stream()).await {
        Ok(sftp) => sftp,
        Err(e) => {
            polite_disconnect(&ssh_handle).await;
            return Err(ConnectError::NoSftp(e.to_string()));
        }
    };

    Ok(Arc::new(SftpFs {
        sftp: Arc::new(sftp),
        rt: runtime_handle.clone(),
        ssh_handle: std::sync::Mutex::new(Some(ssh_handle)),
        shut_down: shut_down.clone(),
    }))
}

/// Every `russh::Error` reaching here is one exec-channel call (opening the
/// channel, the exec request itself, or a mid-protocol read/write)
/// failing: an `IO` error means the connection itself is gone
/// ([`RemoteError::ConnectionLost`]); everything else has no closer match
/// than [`RemoteError::Io`].
fn map_exec_channel_error(e: russh::Error) -> RemoteError {
    match e {
        russh::Error::IO(io_err) => RemoteError::ConnectionLost(io_err.to_string()),
        other => RemoteError::Io(other.to_string()),
    }
}

/// Opens one exec-channel session (`SshExec`'s own window onto the
/// server's shell): [`Channel::exec`], then waits for the server's
/// `Success`/`Failure` reply to the exec REQUEST itself (never the
/// command's own eventual exit status, which arrives later as a
/// [`ChannelMsg::ExitStatus`] - see [`SshExecStream`]/[`exec_run`]).
async fn exec_open(
    handle: &client::Handle<ClientHandler>,
    command: &str,
) -> Result<Channel<client::Msg>, RemoteError> {
    let mut channel = handle
        .channel_open_session()
        .await
        .map_err(map_exec_channel_error)?;
    channel
        .exec(true, command.as_bytes())
        .await
        .map_err(map_exec_channel_error)?;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(channel),
            Some(ChannelMsg::Failure) => {
                return Err(RemoteError::Io(
                    "the server rejected the exec request".to_string(),
                ))
            }
            Some(_) => continue,
            None => {
                return Err(RemoteError::ConnectionLost(
                    "the connection closed before the server replied".to_string(),
                ))
            }
        }
    }
}

/// [`ExecTransport::run`]'s real implementation: opens an exec channel,
/// then collects every `Data`/`ExtendedData`/`ExitStatus` message until the
/// channel actually closes.
///
/// Review round 1's BLOCKER B2: a real server commonly sends
/// `CHANNEL_EOF` BEFORE the `exit-status` request, then `CHANNEL_CLOSE` -
/// stopping at the first `Eof` (as an earlier version of this function
/// did) loses the exit status outright, silently treating every command
/// as if it had exited 0 (a failed `rm`/`mv`/`mkdir` reports success, a
/// missing path's `ls` returns an empty listing instead of `NotFound`, and
/// the 127-is-`ShellMissing` mapping becomes unreachable). This keeps
/// reading past `Eof` until `Close` (`russh`'s own exec example does the
/// same), and - since a `Close` with no `ExitStatus` ever having arrived
/// would otherwise silently default to "exited 0" - reports that case as
/// an error instead of guessing a status.
async fn exec_run(
    handle: &client::Handle<ClientHandler>,
    command: &str,
) -> Result<ExecOutput, RemoteError> {
    let mut channel = exec_open(handle, command).await?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut status: Option<i32> = None;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Data { data }) => stdout.extend_from_slice(&data),
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => stderr.extend_from_slice(&data),
            Some(ChannelMsg::ExtendedData { .. }) => {}
            Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status as i32),
            // Keep reading - a real server often sends `Eof` before the
            // `exit-status` request, so stopping here would lose it.
            Some(ChannelMsg::Eof) => continue,
            Some(ChannelMsg::Close) => break,
            Some(_) => continue,
            None => break,
        }
    }
    let status = status.ok_or_else(|| {
        RemoteError::Io(
            "the server closed the connection without reporting an exit status".to_string(),
        )
    })?;
    Ok(ExecOutput {
        stdout,
        stderr,
        status,
    })
}

/// The real [`ExecTransport`] over one SSH connection (T204): `ScpFs`'s own
/// window onto the server's shell, opening one exec channel per call
/// ([`ExecTransport::run`]) or one long-lived channel per streamed
/// transfer ([`ExecTransport::stream`]) - mirrors `SftpFs`'s own
/// `check_alive`/`shut_down` handling (MINOR 4, T203's review).
pub(crate) struct SshExec {
    handle: Arc<client::Handle<ClientHandler>>,
    rt: tokio::runtime::Handle,
    shut_down: Arc<AtomicBool>,
}

impl SshExec {
    fn check_alive(&self) -> Result<(), RemoteError> {
        if self.shut_down.load(Ordering::SeqCst) {
            Err(RemoteError::ConnectionLost(SHUT_DOWN_TEXT.to_string()))
        } else {
            Ok(())
        }
    }
}

impl ExecTransport for SshExec {
    fn run(&self, command: &str) -> Result<ExecOutput, RemoteError> {
        self.check_alive()?;
        self.rt.block_on(exec_run(&self.handle, command))
    }

    fn stream(&self, command: &str) -> Result<Box<dyn ExecStream>, RemoteError> {
        self.check_alive()?;
        let channel = self.rt.block_on(exec_open(&self.handle, command))?;
        Ok(Box::new(SshExecStream {
            channel: Some(channel),
            rt: self.rt.clone(),
            read_buf: VecDeque::new(),
            stderr: Vec::new(),
            exit_status: None,
            eof_seen: false,
        }))
    }

    fn close(&self) {
        if !self.shut_down.load(Ordering::SeqCst) {
            self.rt.block_on(polite_disconnect(&self.handle));
        }
    }
}

/// The live [`ExecStream`] behind `scp -f`/`scp -t -p`: a thin blocking
/// adapter over one exec [`Channel`], buffering `Data` bytes for `Read`,
/// sending via [`Channel::data_bytes`] for `Write`, and accumulating
/// `ExtendedData` (stderr) throughout so [`ExecStream::finish`] can report
/// it even when the error that triggered it was observed by `Read`/`Write`
/// (T204's own `map_stream_io_error`, scp.rs).
struct SshExecStream {
    channel: Option<Channel<client::Msg>>,
    rt: tokio::runtime::Handle,
    read_buf: VecDeque<u8>,
    stderr: Vec<u8>,
    exit_status: Option<i32>,
    eof_seen: bool,
}

impl SshExecStream {
    fn channel_mut(&mut self) -> std::io::Result<&mut Channel<client::Msg>> {
        self.channel
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the exec channel has already finished"))
    }
}

impl Read for SshExecStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if !self.read_buf.is_empty() {
                let n = buf.len().min(self.read_buf.len());
                for slot in buf.iter_mut().take(n) {
                    *slot = self.read_buf.pop_front().expect("checked len above");
                }
                return Ok(n);
            }
            if self.eof_seen {
                return Ok(0);
            }
            let rt = self.rt.clone();
            let channel = self.channel_mut()?;
            match rt.block_on(channel.wait()) {
                Some(ChannelMsg::Data { data }) => self.read_buf.extend(data),
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                    self.stderr.extend_from_slice(&data)
                }
                Some(ChannelMsg::ExtendedData { .. }) => {}
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.exit_status = Some(exit_status as i32)
                }
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) => self.eof_seen = true,
                Some(_) => {}
                None => self.eof_seen = true,
            }
        }
    }
}

impl Write for SshExecStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let rt = self.rt.clone();
        let channel = self.channel_mut()?;
        rt.block_on(channel.data_bytes(buf.to_vec()))
            .map_err(std::io::Error::other)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ExecStream for SshExecStream {
    /// Review round 1's MAJOR M4: this is also what `ScpFs::create`'s own
    /// `finish` now calls (`scp.rs`) once its own ack exchange is done -
    /// sending EOF on the exec channel's stdin and waiting for the
    /// channel to actually close mirrors real `sink()`'s own "loop back
    /// and read stdin until EOF" exit condition. BLOCKER B2's same fix
    /// applies here too: keep reading past `Eof` until `Close`, and never
    /// default a missing exit status to 0.
    fn finish(&mut self) -> Result<(i32, Vec<u8>), RemoteError> {
        let rt = self.rt.clone();
        if let Some(channel) = self.channel.as_ref() {
            let _ = rt.block_on(channel.eof());
        }
        let mut closed = false;
        while !closed {
            let Some(channel) = self.channel.as_mut() else {
                break;
            };
            match rt.block_on(channel.wait()) {
                Some(ChannelMsg::Data { .. }) => {}
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                    self.stderr.extend_from_slice(&data)
                }
                Some(ChannelMsg::ExtendedData { .. }) => {}
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.exit_status = Some(exit_status as i32)
                }
                // Keep reading past `Eof`, same reasoning as `exec_run`'s
                // own BLOCKER B2 fix - only a real `Close` ends this loop.
                Some(ChannelMsg::Eof) => {}
                Some(ChannelMsg::Close) => closed = true,
                Some(_) => {}
                None => closed = true,
            }
        }
        self.eof_seen = true;
        self.channel = None;
        let status = self.exit_status.ok_or_else(|| {
            RemoteError::ConnectionLost(
                "the server closed the connection without reporting an exit status".to_string(),
            )
        })?;
        Ok((status, std::mem::take(&mut self.stderr)))
    }
}

impl Drop for SshExecStream {
    /// Review round 1's MAJOR M4: every exec channel this type opens must
    /// eventually be closed, including when a transfer is cancelled or
    /// fails before `finish` is ever called (dropping `Box<dyn
    /// RemoteWriter>`/`Box<dyn Read>` without committing, F3.9) - `Channel`
    /// itself has no closing `Drop` of its own. `rt.spawn` (not
    /// `block_on`) so dropping this on a UI/job thread never blocks it
    /// waiting for the server, and is safe even if the connector's
    /// runtime has already started shutting down (unlike `block_on`,
    /// which panics in that case - see `SHUT_DOWN_TEXT`'s own callers);
    /// the spawned task is simply never polled to completion if the
    /// runtime disappears first, which is fine for a best-effort close.
    fn drop(&mut self) {
        if let Some(channel) = self.channel.take() {
            self.rt.spawn(async move {
                let _ = channel.eof().await;
                let _ = channel.close().await;
            });
        }
    }
}

/// DESIGN.md's own quoting-probe sample (F41.19, review round 1's BLOCKER
/// B1): contains `'`, `\`, `$`, a backtick and a space, so any of them
/// being mis-handled by the login shell's own quoting rules (most
/// notably `fish`, which treats `\` specially even inside single quotes)
/// shows up as a mismatch between this and what the probe echoes back.
const QUOTING_PROBE_SAMPLE: &str = "a'b\\c$d`e f";

/// `exec_run`/the quoting probe both fail the same two ways: either the
/// command genuinely could not be made to run (or ran and failed), which
/// is `ShellMissing`, or the exec channel/connection itself is the
/// problem, which is not a shell-compatibility question at all (review
/// round 1's MINOR 3: an earlier version of this function reported EVERY
/// probe `Err` as `ShellMissing`, even a plain dropped connection).
fn probe_transport_err(e: RemoteError) -> ConnectError {
    ConnectError::Other(e.reason())
}

/// The `<reason>` text for a probe that ran but reported failure -
/// review round 1's MINOR 3: stderr is often empty for a non-POSIX shell
/// (e.g. `cmd.exe`, which writes its complaint to stdout or just exits
/// non-zero), which used to leave F41.19's dialog text reading `"...needs
/// (...): . Try sftp://"` with nothing after the colon.
fn probe_failure_reason(out: &ExecOutput) -> String {
    let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if text.is_empty() {
        format!("exit status {}", out.status)
    } else {
        text
    }
}

/// Opens the exec-channel transport `scp.rs` needs (F41.19/T204): plain
/// SSH, no subsystem - just the authenticated `Handle`, wrapped in
/// [`SshExec`]. Two probes run right after connecting, mirroring
/// [`connect_sftp`]'s own subsystem-open check:
/// - `LC_ALL=C pwd`: a shell that cannot run it at all (for example
///   Windows OpenSSH's default `cmd.exe`) is reported as
///   [`ConnectError::ShellMissing`] here, rather than only surfacing later
///   as a per-call `RemoteError::ShellMissing` the first time a panel
///   tries to list the server;
/// - the quoting probe (review round 1's BLOCKER B1): `LC_ALL=C printf
///   '%s' <posix_quote(QUOTING_PROBE_SAMPLE)>`, with the echoed output
///   required to equal [`QUOTING_PROBE_SAMPLE`] exactly - this catches a
///   non-POSIX login shell (`fish`, in particular) that `pwd` alone would
///   never catch, since `pwd` needs no quoting at all to run.
///
/// A POSIX shell that runs both probes fine but is missing one of
/// `ls`/`rm`/`mv`/`mkdir`/`scp` specifically is not caught here - F41.19's
/// own text names no single probe command that would catch that case up
/// front, so it instead surfaces later, the same way, as a
/// `RemoteError::ShellMissing` from whichever call hits it first.
async fn connect_scp(
    server: &ServerKey,
    auth: &AuthInput,
    trust: &KnownHosts,
    runtime_handle: &tokio::runtime::Handle,
    shut_down: &Arc<AtomicBool>,
    reporter: &ConnectReporter,
) -> Result<Arc<dyn RemoteFs>, ConnectError> {
    let ssh_handle = ssh_connect(server, auth, trust, reporter).await?;
    reporter.line("Checking the server's shell...");
    let handle = Arc::new(ssh_handle);

    match exec_run(&handle, "LC_ALL=C pwd").await {
        Ok(out) if out.status == 0 => {}
        Ok(out) => {
            polite_disconnect(&handle).await;
            return Err(ConnectError::ShellMissing(probe_failure_reason(&out)));
        }
        Err(e) => {
            polite_disconnect(&handle).await;
            return Err(probe_transport_err(e));
        }
    }

    let quoted_sample = super::scp::posix_quote(QUOTING_PROBE_SAMPLE)
        .expect("QUOTING_PROBE_SAMPLE has no NUL byte or line break");
    let probe_cmd = format!("LC_ALL=C printf '%s' {quoted_sample}");
    match exec_run(&handle, &probe_cmd).await {
        Ok(out) if out.status == 0 && out.stdout == QUOTING_PROBE_SAMPLE.as_bytes() => {}
        Ok(out) if out.status == 0 => {
            polite_disconnect(&handle).await;
            return Err(ConnectError::ShellMissing(
                "the login shell does not quote command arguments the way a POSIX shell does"
                    .to_string(),
            ));
        }
        Ok(out) => {
            polite_disconnect(&handle).await;
            return Err(ConnectError::ShellMissing(probe_failure_reason(&out)));
        }
        Err(e) => {
            polite_disconnect(&handle).await;
            return Err(probe_transport_err(e));
        }
    }

    let exec = SshExec {
        handle,
        rt: runtime_handle.clone(),
        shut_down: shut_down.clone(),
    };
    Ok(Arc::new(ScpFs::new(Arc::new(exec))))
}

/// F41.8's SFTP status-code mapping: `NoSuchFile` to `NotFound`,
/// `PermissionDenied` to `PermissionDenied`, `OpUnsupported` to
/// `Unsupported`, and a closed channel (`IO`, `Timeout`, an unexpected
/// packet or unexpected behaviour) to `ConnectionLost`. `NoConnection`/
/// `ConnectionLost` status codes map to `ConnectionLost` too; the remaining
/// status codes (`Ok`, `Eof`, `Failure`, `BadMessage`) have no closer match,
/// so they become `Io` with the server's own message. `Limited` (review
/// round 1, MINOR 3) is the client's own packet-size-limit check, not a
/// transport failure - mapping it to `ConnectionLost` would make
/// `remote/worker.rs` drop the session and deterministically retry (and
/// fail the same way) on every reconnect, so it becomes `Io` instead, the
/// same as the other "the request itself cannot be completed" cases.
fn map_sftp_error(err: SftpError) -> RemoteError {
    match err {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => RemoteError::NotFound,
            StatusCode::PermissionDenied => RemoteError::PermissionDenied(status.error_message),
            StatusCode::OpUnsupported => RemoteError::Unsupported(status.error_message),
            StatusCode::NoConnection | StatusCode::ConnectionLost => {
                RemoteError::ConnectionLost(status.error_message)
            }
            StatusCode::Ok | StatusCode::Eof | StatusCode::Failure | StatusCode::BadMessage => {
                RemoteError::Io(status.error_message)
            }
        },
        SftpError::Limited(reason) => RemoteError::Io(reason),
        other => RemoteError::ConnectionLost(other.to_string()),
    }
}

fn is_no_such_file(err: &SftpError) -> bool {
    matches!(err, SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile)
}

/// F41.6's remote-metadata conversion, shared by every call site that
/// already has a [`FileAttributes`] in hand (`stat`, and the already-
/// resolved target of a followed symlink).
fn remote_meta_from_attrs(attrs: &FileAttributes, is_link: bool) -> RemoteMeta {
    let kind = if attrs.file_type().is_dir() {
        RemoteKind::Dir
    } else {
        RemoteKind::File
    };
    let size = if kind == RemoteKind::Dir {
        0
    } else {
        attrs.len()
    };
    RemoteMeta {
        kind,
        size,
        modified: attrs.modified().ok(),
        is_link,
    }
}

/// F41.6's symlink rule, shared by [`SftpFs::list`] (per entry) and
/// [`SftpFs::lstat`]: `link_attrs` is what the server already reported for
/// `path` WITHOUT following it (`lstat`/`readdir`). When that is not a
/// symlink, its own attributes already describe the real file. When it is,
/// `path` is `stat`-ed again to read the TARGET's kind/size/date; a target
/// that cannot be read this way (broken, or itself unreadable) instead gets
/// `kind: File, size: 0` and the LINK's own date - [`RemoteMeta`]'s own
/// documented rule for a broken link.
async fn classify_possible_link(
    sftp: &SftpSession,
    path: &str,
    link_attrs: FileAttributes,
) -> RemoteMeta {
    if !link_attrs.file_type().is_symlink() {
        return remote_meta_from_attrs(&link_attrs, false);
    }
    match sftp.metadata(path).await {
        Ok(target_attrs) => remote_meta_from_attrs(&target_attrs, true),
        Err(_) => RemoteMeta {
            kind: RemoteKind::File,
            size: 0,
            modified: link_attrs.modified().ok(),
            is_link: true,
        },
    }
}

/// Folds an already-absolute, already-canonical POSIX path text (as
/// `canonicalize` reports it) into a [`RemotePath`].
fn path_from_absolute(text: &str) -> RemotePath {
    let parts: Vec<String> = text
        .split('/')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    RemotePath::from_parts(&parts)
}

/// F41.6-F41.13's `RemoteFs` over `russh-sftp` (task T203). Every method
/// blocks its own calling thread via `rt.block_on` (Q219) - never `async`
/// outside this module.
pub struct SftpFs {
    sftp: Arc<SftpSession>,
    rt: tokio::runtime::Handle,
    /// The underlying SSH connection, kept alive for as long as this session
    /// is open - dropping it would close the socket. Wrapped in a
    /// `std::sync::Mutex` (rather than relying on `client::Handle` being
    /// `Sync` on its own) so [`RemoteFs::close`] can take it out once,
    /// best effort, without requiring `&mut self` anywhere in this trait.
    ssh_handle: std::sync::Mutex<Option<client::Handle<ClientHandler>>>,
    /// Set once [`SystemRemoteConnector::shutdown`] has torn the runtime
    /// down (MINOR 4, review round 1): checked before every `block_on`
    /// below, since calling into an already-shut-down runtime panics the
    /// calling thread rather than returning an error.
    shut_down: Arc<AtomicBool>,
}

/// The text every `SftpFs`/adapter method below refuses a call with once
/// [`SystemRemoteConnector::shutdown`] has set the shared flag.
const SHUT_DOWN_TEXT: &str = "the app is exiting; the connection was closed";

impl SftpFs {
    /// `Err` once the connector's runtime has been shut down - the one
    /// check every method that would otherwise call `self.rt.block_on`
    /// must make first (MINOR 4).
    fn check_alive(&self) -> Result<(), RemoteError> {
        if self.shut_down.load(Ordering::SeqCst) {
            Err(RemoteError::ConnectionLost(SHUT_DOWN_TEXT.to_string()))
        } else {
            Ok(())
        }
    }
}

impl RemoteFs for SftpFs {
    fn home(&self) -> Result<RemotePath, RemoteError> {
        self.check_alive()?;
        self.rt.block_on(async {
            let text = self.sftp.canonicalize(".").await.map_err(map_sftp_error)?;
            Ok(path_from_absolute(&text))
        })
    }

    fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        self.check_alive()?;
        self.rt.block_on(async {
            match self.sftp.metadata(p.as_str()).await {
                Ok(attrs) => Ok(Some(remote_meta_from_attrs(&attrs, false))),
                Err(e) if is_no_such_file(&e) => Ok(None),
                Err(e) => Err(map_sftp_error(e)),
            }
        })
    }

    fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        self.check_alive()?;
        self.rt.block_on(async {
            match self.sftp.symlink_metadata(p.as_str()).await {
                Ok(attrs) => Ok(Some(
                    classify_possible_link(&self.sftp, p.as_str(), attrs).await,
                )),
                Err(e) if is_no_such_file(&e) => Ok(None),
                Err(e) => Err(map_sftp_error(e)),
            }
        })
    }

    fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
        self.check_alive()?;
        self.rt.block_on(async {
            let read_dir = self
                .sftp
                .read_dir(dir.as_str())
                .await
                .map_err(map_sftp_error)?;
            let mut entries = Vec::new();
            for entry in read_dir {
                let name = entry.file_name();
                let attrs = entry.metadata();
                let child_path = dir.child(&name);
                let meta = classify_possible_link(&self.sftp, child_path.as_str(), attrs).await;
                entries.push(RemoteEntry { name, meta });
            }
            Ok(RemoteListing {
                entries,
                skipped: 0,
                skipped_kind: SkipKind::None,
            })
        })
    }

    fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
        self.check_alive()?;
        let file = self
            .rt
            .block_on(async { self.sftp.open(p.as_str()).await })
            .map_err(map_sftp_error)?;
        Ok(Box::new(SftpReadAdapter {
            file,
            rt: self.rt.clone(),
            shut_down: self.shut_down.clone(),
        }))
    }

    fn create(
        &self,
        p: &RemotePath,
        _size: u64,
        modified: Option<SystemTime>,
    ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
        self.check_alive()?;
        let file = self
            .rt
            .block_on(async { self.sftp.create(p.as_str()).await })
            .map_err(map_sftp_error)?;
        Ok(Box::new(SftpWriter {
            file: Some(file),
            rt: self.rt.clone(),
            sftp: self.sftp.clone(),
            path: p.as_str().to_string(),
            modified,
            shut_down: self.shut_down.clone(),
        }))
    }

    fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        self.rt
            .block_on(async { self.sftp.create_dir(p.as_str()).await })
            .map_err(map_sftp_error)
    }

    fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        self.rt
            .block_on(async { self.sftp.remove_file(p.as_str()).await })
            .map_err(map_sftp_error)
    }

    fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        self.rt
            .block_on(async { self.sftp.remove_dir(p.as_str()).await })
            .map_err(map_sftp_error)
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        self.rt
            .block_on(async { self.sftp.rename(from.as_str(), to.as_str()).await })
            .map_err(map_sftp_error)
    }

    fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
        Ok(self)
    }

    fn close(&self) {
        if self.shut_down.load(Ordering::SeqCst) {
            return;
        }
        if let Some(handle) = lock(&self.ssh_handle).take() {
            self.rt.block_on(polite_disconnect(&handle));
        }
    }
}

/// A blocking [`Read`] over an open SFTP file (F41.8: "a blocking `Read`
/// adapter whose every `read` is one `block_on`").
struct SftpReadAdapter {
    file: SftpFile,
    rt: tokio::runtime::Handle,
    shut_down: Arc<AtomicBool>,
}

impl Read for SftpReadAdapter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(SHUT_DOWN_TEXT));
        }
        use tokio::io::AsyncReadExt;
        self.rt.block_on(self.file.read(buf))
    }
}

/// F41.9's remote write side: streams bytes to an open SFTP file, and
/// `finish` closes the handle then sets `modified` (F41.9: "the modification
/// time is kept where the protocol allows it: SFTP always"). Dropped without
/// `finish` (cancel/error, F3.9): the file's own `Drop` sends a best-effort,
/// unawaited close - left uncommitted for the caller to remove.
struct SftpWriter {
    file: Option<SftpFile>,
    rt: tokio::runtime::Handle,
    sftp: Arc<SftpSession>,
    path: String,
    modified: Option<SystemTime>,
    shut_down: Arc<AtomicBool>,
}

impl Write for SftpWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(SHUT_DOWN_TEXT));
        }
        use tokio::io::AsyncWriteExt;
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the writer has already finished"))?;
        self.rt.block_on(file.write(buf))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(SHUT_DOWN_TEXT));
        }
        use tokio::io::AsyncWriteExt;
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the writer has already finished"))?;
        self.rt.block_on(file.flush())
    }
}

/// `time` as SFTPv3's 32-bit `mtime`/`atime` seconds-since-epoch, or `None`
/// when it cannot be represented that way at all (before 1970, or past
/// year 2106) - see [`SftpWriter::finish`]'s own call site for why that
/// case must be skipped, not clamped or wrapped.
fn mtime_seconds(time: SystemTime) -> Option<u32> {
    let secs = time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    u32::try_from(secs).ok()
}

impl RemoteWriter for SftpWriter {
    fn finish(mut self: Box<Self>) -> Result<(), RemoteError> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(RemoteError::ConnectionLost(SHUT_DOWN_TEXT.to_string()));
        }
        use tokio::io::AsyncWriteExt;
        let Some(mut file) = self.file.take() else {
            return Ok(());
        };
        let modified = self.modified;
        let sftp = self.sftp.clone();
        let path = self.path.clone();
        self.rt.block_on(async move {
            file.flush()
                .await
                .map_err(|e| RemoteError::Io(e.to_string()))?;
            file.close()
                .await
                .map_err(|e| RemoteError::Io(e.to_string()))?;
            // MINOR 5 (review round 1): a time outside SFTPv3's 32-bit
            // `mtime` range (before 1970, or past year 2106) is left alone
            // rather than silently corrupted - a pre-1970 time used to
            // become `0` (`unwrap_or(0)`), and a post-2106 one wrapped
            // around via `as u32`. The server's own time stays in that
            // case, the same fallback F41.9 already documents for a
            // protocol that cannot keep a modification time at all.
            if let Some(secs) = modified.and_then(mtime_seconds) {
                let attrs = FileAttributes {
                    atime: Some(secs),
                    mtime: Some(secs),
                    ..Default::default()
                };
                sftp.set_metadata(path, attrs)
                    .await
                    .map_err(map_sftp_error)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::Status;

    fn status(code: StatusCode, message: &str) -> SftpError {
        SftpError::Status(Status {
            id: 1,
            status_code: code,
            error_message: message.to_string(),
            language_tag: "en".to_string(),
        })
    }

    // ---- map_sftp_error: F41.8's exact status-code mapping ---------------

    #[test]
    fn map_sftp_error_no_such_file_is_not_found() {
        assert_eq!(
            map_sftp_error(status(StatusCode::NoSuchFile, "no such file")),
            RemoteError::NotFound
        );
    }

    #[test]
    fn map_sftp_error_permission_denied_keeps_the_server_message() {
        assert_eq!(
            map_sftp_error(status(StatusCode::PermissionDenied, "denied")),
            RemoteError::PermissionDenied("denied".to_string())
        );
    }

    #[test]
    fn map_sftp_error_op_unsupported_becomes_unsupported() {
        assert_eq!(
            map_sftp_error(status(StatusCode::OpUnsupported, "nope")),
            RemoteError::Unsupported("nope".to_string())
        );
    }

    #[test]
    fn map_sftp_error_connection_lost_and_no_connection_both_map_to_connection_lost() {
        assert_eq!(
            map_sftp_error(status(StatusCode::ConnectionLost, "gone")),
            RemoteError::ConnectionLost("gone".to_string())
        );
        assert_eq!(
            map_sftp_error(status(StatusCode::NoConnection, "none")),
            RemoteError::ConnectionLost("none".to_string())
        );
    }

    #[test]
    fn map_sftp_error_other_status_codes_become_io() {
        assert_eq!(
            map_sftp_error(status(StatusCode::Ok, "ok")),
            RemoteError::Io("ok".to_string())
        );
        assert_eq!(
            map_sftp_error(status(StatusCode::Eof, "eof")),
            RemoteError::Io("eof".to_string())
        );
        assert_eq!(
            map_sftp_error(status(StatusCode::Failure, "fail")),
            RemoteError::Io("fail".to_string())
        );
        assert_eq!(
            map_sftp_error(status(StatusCode::BadMessage, "bad")),
            RemoteError::Io("bad".to_string())
        );
    }

    #[test]
    fn map_sftp_error_a_closed_channel_is_connection_lost() {
        assert!(matches!(
            map_sftp_error(SftpError::IO("broken pipe".to_string())),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            map_sftp_error(SftpError::Timeout),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            map_sftp_error(SftpError::UnexpectedPacket),
            RemoteError::ConnectionLost(_)
        ));
    }

    #[test]
    fn is_no_such_file_only_matches_that_one_status() {
        assert!(is_no_such_file(&status(StatusCode::NoSuchFile, "x")));
        assert!(!is_no_such_file(&status(StatusCode::PermissionDenied, "x")));
        assert!(!is_no_such_file(&SftpError::Timeout));
    }

    /// MINOR 3 (review round 1): `Limited` is the client's own packet-size
    /// check, not a transport failure - mapping it to `ConnectionLost`
    /// would make `remote/worker.rs` drop the session and deterministically
    /// retry (and fail the same way) on every reconnect.
    #[test]
    fn map_sftp_error_limited_becomes_io_not_connection_lost() {
        assert_eq!(
            map_sftp_error(SftpError::Limited("packet too large".to_string())),
            RemoteError::Io("packet too large".to_string())
        );
    }

    // ---- mtime_seconds: MINOR 5's 32-bit range check -----------------------

    #[test]
    fn mtime_seconds_in_range_round_trips() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(mtime_seconds(time), Some(1_700_000_000));
    }

    #[test]
    fn mtime_seconds_epoch_itself_is_zero() {
        assert_eq!(mtime_seconds(SystemTime::UNIX_EPOCH), Some(0));
    }

    #[test]
    fn mtime_seconds_before_1970_is_none_not_clamped_to_zero() {
        let before_epoch = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(mtime_seconds(before_epoch), None);
    }

    #[test]
    fn mtime_seconds_past_2106_is_none_not_wrapped() {
        let past_u32_range = SystemTime::UNIX_EPOCH + Duration::from_secs(u32::MAX as u64 + 1);
        assert_eq!(mtime_seconds(past_u32_range), None);
    }

    #[test]
    fn mtime_seconds_at_the_u32_boundary_is_some() {
        let boundary = SystemTime::UNIX_EPOCH + Duration::from_secs(u32::MAX as u64);
        assert_eq!(mtime_seconds(boundary), Some(u32::MAX));
    }

    // ---- path_from_absolute -----------------------------------------------

    #[test]
    fn path_from_absolute_folds_the_root_and_a_real_path() {
        assert_eq!(path_from_absolute("/"), RemotePath::root());
        assert_eq!(
            path_from_absolute("/home/bob"),
            RemotePath::root().child("home").child("bob")
        );
        // A trailing slash, or a doubled one, still folds the same way.
        assert_eq!(
            path_from_absolute("/home//bob/"),
            RemotePath::root().child("home").child("bob")
        );
    }

    // ---- method_names ------------------------------------------------------

    #[test]
    fn method_names_lists_the_server_s_remaining_methods() {
        let result = AuthResult::Failure {
            remaining_methods: (&[russh::MethodKind::PublicKey][..]).into(),
            partial_success: false,
        };
        assert_eq!(method_names(&result), vec!["publickey".to_string()]);
    }

    #[test]
    fn method_names_success_is_empty() {
        assert_eq!(method_names(&AuthResult::Success), Vec::<String>::new());
    }

    // ---- impl Drop for SystemRemoteConnector: bounded teardown (F51.9,
    // the T263 follow-up fix; T265) ------------------------------------------

    #[test]
    fn drop_does_not_hang_on_a_stuck_blocking_task() {
        use std::sync::mpsc::channel;
        use std::thread;
        use std::time::Instant;

        let mut connector = SystemRemoteConnector::new();
        connector.set_drop_budget_for_test(Duration::from_millis(300));
        let handle = connector
            .ensure_handle()
            .expect("the runtime must build in a test environment");

        let (gate_tx, gate_rx) = channel::<()>();
        handle.spawn_blocking(move || {
            let _ = gate_rx.recv();
        });

        let (done_tx, done_rx) = channel::<()>();
        let start = Instant::now();
        thread::spawn(move || {
            drop(connector);
            let _ = done_tx.send(());
        });

        done_rx
            .recv_timeout(Duration::from_secs(4))
            .expect("drop hung instead of giving up after its drop_budget");
        assert!(
            start.elapsed() < Duration::from_millis(1300),
            "drop took {:?}, far longer than its 300 ms drop_budget",
            start.elapsed()
        );

        // Let the now-detached blocking task actually end, so it doesn't
        // outlive the test process as a dangling resource.
        let _ = gate_tx.send(());
    }

    #[test]
    fn drop_is_instant_when_the_runtime_was_never_built() {
        use std::time::Instant;

        let connector = SystemRemoteConnector::new();

        let start = Instant::now();
        drop(connector);
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_millis(100),
            "dropping a connector with no runtime took {elapsed:?}"
        );
    }

    #[test]
    fn drop_after_shutdown_is_instant_and_does_not_panic() {
        use std::time::Instant;

        let connector = SystemRemoteConnector::new();
        connector.ensure_handle().expect("runtime builds");
        connector.shutdown(Duration::from_millis(100));

        let start = Instant::now();
        drop(connector);
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_millis(100),
            "dropping an already-shut-down connector took {elapsed:?}"
        );
    }

    #[test]
    fn drop_inside_an_async_context_does_not_panic() {
        let connector = SystemRemoteConnector::new();
        connector.ensure_handle().expect("runtime builds");

        // A separate, test-local current-thread runtime: `try_current`
        // inside its `block_on` reports *some* runtime context is active,
        // which is exactly the case this `Drop` impl must detect and use
        // `shutdown_background` for, instead of the panicking
        // `shutdown_timeout`.
        let local = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("the local runtime must build in a test environment");
        local.block_on(async move {
            drop(connector);
        });
    }

    // ---- T268: F51.3's log lines and cancellable connect -------------------

    fn test_addr(ip: &str, port: u16) -> SocketAddr {
        SocketAddr::new(
            ip.parse::<IpAddr>().expect("valid ip literal in test"),
            port,
        )
    }

    /// A reporter wired to its own channel, for a test to both drive
    /// `is_cancelled` and inspect every line sent.
    fn test_reporter() -> (
        ConnectReporter,
        std::sync::mpsc::Receiver<crate::connecting::ConnectLogEvent>,
        Arc<AtomicBool>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let reporter = ConnectReporter::new(
            1,
            crate::app::Side::Left,
            cancel.clone(),
            tx,
            Arc::new(|| {}),
        );
        (reporter, rx, cancel)
    }

    fn local_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("the local runtime must build in a test environment")
    }

    // -- describe_addresses: F51.3's 1/2/4-address examples ------------------

    #[test]
    fn describe_addresses_one_address() {
        assert_eq!(
            describe_addresses("srv", &[test_addr("192.0.2.10", 22)]),
            "srv is 192.0.2.10"
        );
    }

    #[test]
    fn describe_addresses_two_addresses() {
        assert_eq!(
            describe_addresses(
                "srv",
                &[test_addr("192.0.2.10", 22), test_addr("192.0.2.11", 22)]
            ),
            "srv is 192.0.2.10 (and 1 more address)"
        );
    }

    #[test]
    fn describe_addresses_four_addresses() {
        assert_eq!(
            describe_addresses(
                "srv",
                &[
                    test_addr("192.0.2.10", 22),
                    test_addr("192.0.2.11", 22),
                    test_addr("192.0.2.12", 22),
                    test_addr("192.0.2.13", 22),
                ]
            ),
            "srv is 192.0.2.10 (and 3 more addresses)"
        );
    }

    // -- resolve: an IP literal never looks anything up ----------------------

    #[test]
    fn resolve_on_an_ipv4_literal_returns_at_once_with_no_lines() {
        let (reporter, rx, _cancel) = test_reporter();
        let local = local_runtime();

        let addrs = local
            .block_on(resolve("192.0.2.10", 22, &reporter))
            .expect("an IP literal must resolve without any real lookup");

        assert_eq!(addrs, vec![test_addr("192.0.2.10", 22)]);
        assert!(
            rx.try_recv().is_err(),
            "an IP literal must log no lines at all"
        );
    }

    #[test]
    fn resolve_on_an_ipv6_literal_returns_at_once_with_no_lines() {
        let (reporter, rx, _cancel) = test_reporter();
        let local = local_runtime();

        let addrs = local
            .block_on(resolve("::1", 22, &reporter))
            .expect("an IP literal must resolve without any real lookup");

        assert_eq!(addrs, vec![test_addr("::1", 22)]);
        assert!(
            rx.try_recv().is_err(),
            "an IP literal must log no lines at all"
        );
    }

    // -- wait_cancelled -------------------------------------------------------

    #[test]
    fn wait_cancelled_resolves_within_200ms_of_the_flag_being_set_elsewhere() {
        let (reporter, _rx, cancel) = test_reporter();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            cancel.store(true, Ordering::SeqCst);
        });

        let local = local_runtime();
        let start = std::time::Instant::now();
        local.block_on(wait_cancelled(&reporter));
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "wait_cancelled took {:?} after the flag was set",
            start.elapsed()
        );
    }

    #[test]
    fn wait_cancelled_never_resolves_for_a_silent_reporter() {
        let reporter = ConnectReporter::silent();
        let local = local_runtime();

        let cancelled_first = local.block_on(async {
            tokio::select! {
                () = wait_cancelled(&reporter) => true,
                () = tokio::time::sleep(Duration::from_millis(300)) => false,
            }
        });

        assert!(
            !cancelled_first,
            "wait_cancelled must never resolve for a silent reporter"
        );
    }

    // -- the select race itself (5.28's layer 3) ------------------------------

    #[test]
    fn the_select_race_prefers_cancellation_over_a_connect_that_never_resolves() {
        let (reporter, _rx, cancel) = test_reporter();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            cancel.store(true, Ordering::SeqCst);
        });

        let local = local_runtime();
        let start = std::time::Instant::now();
        let result: Result<Arc<dyn RemoteFs>, ConnectError> = local.block_on(async {
            tokio::select! {
                result = std::future::pending::<Result<Arc<dyn RemoteFs>, ConnectError>>() => result,
                () = wait_cancelled(&reporter) => Err(ConnectError::Other(CANCELLED_TEXT.to_string())),
            }
        });

        assert!(
            start.elapsed() < Duration::from_millis(300),
            "the race took {:?}, far longer than the 50 ms cancel delay",
            start.elapsed()
        );
        let Err(ConnectError::Other(text)) = result else {
            panic!("expected Err(Other(CANCELLED_TEXT))");
        };
        assert_eq!(text, CANCELLED_TEXT);
    }

    // -- connect_logged after shutdown ---------------------------------------

    #[test]
    fn connect_logged_after_shutdown_still_refuses_with_no_lines_emitted() {
        let connector = SystemRemoteConnector::new();
        connector.ensure_handle().expect("runtime builds in test");
        connector.shutdown(Duration::from_millis(100));

        let (reporter, rx, _cancel) = test_reporter();
        let server = ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "192.0.2.10".to_string(),
            host_shown: "192.0.2.10".to_string(),
            port: 22,
        };

        let result =
            connector.connect_logged(&server, &AuthInput::None, &KnownHosts::default(), &reporter);

        let Err(ConnectError::Other(text)) = result else {
            panic!("expected the exiting error");
        };
        assert_eq!(text, "the app is exiting; no new connection can be made");
        assert!(
            rx.try_recv().is_err(),
            "shutdown must be checked before any line is ever emitted"
        );
    }

    // -- no line-building function ever receives the password ----------------

    #[test]
    fn sign_in_line_helpers_never_receive_or_contain_the_password() {
        let auth = AuthInput::Password(crate::net::Credentials {
            user: "bob".to_string(),
            password: "s3cr3t-password".to_string(),
        });
        let password = match &auth {
            AuthInput::Password(creds) => creds.password.clone(),
            AuthInput::None => String::new(),
        };

        let lines = [
            signing_in_as_line("bob"),
            TRYING_PASSWORD_LINE.to_string(),
            TRYING_KEYBOARD_INTERACTIVE_LINE.to_string(),
            SIGNED_IN_LINE.to_string(),
        ];
        for line in &lines {
            assert!(
                !line.contains(&password),
                "line {line:?} must never contain the password"
            );
        }
    }
}
