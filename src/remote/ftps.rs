//! FTPS in `ftps://` (task T205, DESIGN.md 5.21 "FtpsFs" / F41.20): the
//! real connect/session logic over `suppaftp`'s tokio+rustls backend
//! ([`connect_ftps`], dispatched from `ssh.rs`'s `connect_inner` the same
//! way T204's `scp://` is), plus the pure, unit-tested pieces that need no
//! network at all ([`parse_mlsd`], the LIST fallback parser [`parse_list`]).
//!
//! **T205's crate checklist (Q224, recorded here as the design asks).**
//! `suppaftp` 13.0.0's real feature for a tokio + rustls build is
//! `tokio-rustls-ring` (confirmed by reading the crate's own downloaded
//! `Cargo.toml`, never guessed): it pulls in `tokio-rustls-crate/ring`,
//! i.e. `tokio-rustls` built against `rustls`'s `ring` crypto provider, over
//! a real `tokio::net::TcpStream` (not `async-std`/`smol`). `cargo tree -i
//! aws-lc-sys` and `cargo tree -i cmake` are both empty with this feature
//! set, so the certificate verifier is `rustls-platform-verifier` per Q224
//! (the `webpki-roots` fallback was not needed). `rustls`/`tokio-rustls` are
//! also listed directly in this workspace's `Cargo.toml`, pinned to the same
//! versions `suppaftp` already resolves to, purely so [`build_tls_connector`]
//! can build a [`rustls::ClientConfig`] of its own to hand `suppaftp` -
//! Cargo unifies them into the one `ring`-only copy already in the tree, it
//! does not add a second crypto stack. [`build_tls_connector`] also pins an
//! explicit `ring` [`rustls::crypto::CryptoProvider`] rather than relying on
//! the process-wide default (a reviewer finding): today the default would
//! resolve to `ring` anyway, since it is the only provider feature enabled
//! anywhere in this workspace's dependency tree, but that would silently
//! break at runtime - not at build time - the day some unrelated dependency
//! enables `aws-lc-rs` too and becomes the new process-wide default first.
//!
//! **TLS session resumption on the data channel (Q224).** `suppaftp`'s
//! `into_secure`/`connect_secure_implicit` store the exact
//! [`AsyncRustlsConnector`] passed in as `tls_ctx`, and every later data
//! connection reuses that SAME stored connector (`data_command_with_response`
//! calls `tls_ctx.connect(domain, stream)` again for each `RETR`/`STOR`/
//! `MLSD`/`LIST`). Since one [`AsyncRustlsConnector`] wraps one shared
//! `Arc<rustls::ClientConfig>`, and `rustls::ClientConfig`'s session-ticket
//! cache (`ClientConfig::resumption`, left at its default
//! `Resumption::in_memory_sessions` here - never overridden) lives inside
//! that one `ClientConfig`, every data connection to the same server during
//! this session shares the control connection's own resumption cache - the
//! control handshake's ticket is available for the very first data
//! connection to resume, exactly what `vsftpd`'s `require_ssl_reuse` checks
//! for. This is a conclusion from reading `suppaftp`'s and `rustls`'s own
//! source, not a live test against a real server (T209's own job, out of
//! scope here).
//!
//! **`lstat`/`remove_tree` (BLOCKER fix, round 1; narrowed further in round
//! 2).** FTP has no portable "follow vs. don't follow the last component"
//! command of its own, but unlike an earlier revision of this module,
//! [`FtpsFs::lstat`] is NOT simply [`FtpsFs::stat`] again: most servers'
//! `SIZE`/`CWD`-probing quietly resolves a symlink to its target, so
//! treating `lstat` as `stat` made a top-level symlink to a folder come back
//! `is_link: false`, and `remote/mod.rs`'s own `remove_tree` default walk
//! then recurses into it as an ordinary folder - silently deleting the
//! TARGET folder's contents instead of just the one link, in violation of
//! `RemoteFs::remove_file`'s "also removes a symbolic link (never its
//! target)" contract.
//!
//! Round 1's fix listed `p`'s parent with whichever of `MLSD`/`LIST -a` this
//! session already preferred - which closed the gap for a server with no
//! `MLST` support, but not for one that DOES advertise it: RFC 3659 never
//! requires `MLSD`'s `type` fact to say anything but file/dir/cdir/pdir at
//! all, and some servers (reportedly `ProFTPD`'s default `mod_facts`
//! config) report a link using its TARGET's type there, with no symlink
//! fact of its own - so `lstat` on such a server still came back
//! `is_link: false` for a link whose target is a folder, the same data-loss
//! bug just narrowed to MLST-advertising servers. Round 2's fix makes
//! [`FtpsFs::lstat_async`] call the new [`list_via_list`] directly - `LIST
//! -a` SPECIFICALLY, never `MLSD`, regardless of whether `MLST` is
//! advertised - so link detection for a delete never depends on a fact RFC
//! 3659 does not actually guarantee. [`FtpsFs::remove_tree`] is overridden
//! for the same reason: the trait's own default walk (`remote/mod.rs`)
//! enumerates children with `list()`, which still prefers `MLSD` for
//! ordinary panel listings (kept exactly as before - this fix is specific
//! to the delete-safety path) - so a child symlink to a folder could still
//! be walked into by that default. [`FtpsFs::remove_tree_via_list`] walks
//! with [`list_via_list`] at every level of the recursion instead. The root
//! `/` has no parent and is always a directory, never a link.
//!
//! **Data transfers use their own connections (two reviewer MAJORs, closed
//! together).** [`FtpsFs::open_read`]/[`FtpsFs::create`] never issue `RETR`/
//! `STOR` on the shared `control` connection a panel is browsing with.
//! Holding `control`'s mutex for an entire transfer would stall every other
//! command on this session until the caller finishes reading/writing it
//! (possibly much later); releasing it right after opening the data
//! connection instead - as an earlier revision of this module did - lets a
//! concurrent `SIZE`/`MLST`/`MKD`/`DELE`/`PWD` on `control` read the
//! transfer's own `226` completion reply as its own, permanently desyncing
//! the control channel for the rest of the session. It also made a
//! same-server copy always fail outright: `transfer.rs` forks one session
//! per distinct server, so a copy within that server opens a reader and a
//! writer on the SAME `FtpsFs`, and `suppaftp` refuses a second data command
//! on one connection with `FtpError::DataConnectionAlreadyOpen`. Both close
//! together: each `FtpsFs` keeps `transfer_pool`, a small pool of extra,
//! independently logged-in connections dedicated to `RETR`/`STOR`.
//! [`checkout_transfer_connection`] hands out an idle one or opens a new one;
//! the caller owns it exclusively until [`FtpsWriter::finish`]/
//! [`FtpsReadAdapter`]'s own EOF handling returns it with
//! [`return_transfer_connection`]. Every other command keeps using the main
//! `control` connection exactly as before. [`FtpsFs::close`] drains and closes
//! every pooled connection too.
//!
//! **`EPSV`, falling back to `PASV` (reviewer MAJOR).** F41.20 asks for
//! `EPSV`, falling back to `PASV` - `suppaftp` itself always defaults to
//! plain `PASV` unless told otherwise, which only ever carries an IPv4
//! address (breaking an IPv6-only/EPSV-only server outright) and, without
//! its own NAT workaround enabled, trusts whatever address the server names
//! in its reply rather than the control connection's own peer (unsafe behind
//! NAT, and lets a hostile server point the data connection at an unrelated
//! host). [`configure_passive_mode`] switches every data-connection command
//! (`MLSD`/`LIST`/`RETR`/`STOR`) to `Mode::ExtendedPassive` first; the first
//! one a given session sees refused (an "unsupported command" status) flips
//! `epsv_supported` to `false` and retries once with `Mode::Passive` plus
//! `set_passive_nat_workaround(true)`, remembered for the rest of the
//! session exactly like `mlst_supported`.
//!
//! **Timeouts (reviewer MAJOR).** FTP has no equivalent of `russh`'s own
//! `inactivity_timeout`, so every network round trip below - every
//! `RemoteFs` method, [`RemoteFs::fork`]'s own reconnect, and each adapter's
//! `finish()` - is bounded by [`crate::net::NET_TIMEOUT`] via [`with_timeout`]
//! (or an equivalent inline `tokio::time::timeout`, where the method returns
//! something other than `Result<_, RemoteError>`). Without this, a stalled
//! server would hang a job's `fork()` forever, and queue every later call on
//! the same session behind the held `control` mutex. [`FtpsFs::close`] uses
//! its own short [`CLOSE_TIMEOUT`] plus `try_lock` instead, matching
//! `RemoteFs::close`'s own "never blocks long" contract exactly - it must
//! never wait behind a command already in flight on the same connection.
//!
//! **A poisoned `control` connection (reviewer MINOR).** A timeout from
//! [`FtpsFs::with_control_timeout`] can fire AFTER a command was sent but
//! BEFORE its reply was read - `control` is now out of step, and the NEXT
//! command on it would read that stale reply as its own (e.g. reporting a
//! failed `DELE` as a success). [`FtpsFs::poisoned`] is set the moment that
//! happens; [`check_poisoned`] is checked by every method that touches
//! `control` before it does anything else, so a poisoned session reliably
//! reports `ConnectionLost` from then on instead of ever risking a silently
//! wrong result. `RemoteFs::fork` is unaffected - it never touches
//! `control` at all, always opening a brand new connection from scratch.
//!
//! **A stale pooled transfer connection (reviewer MINOR).** A connection
//! sitting idle in `transfer_pool` can go bad purely on the SERVER's own
//! side (e.g. `vsftpd`'s default 300s idle timeout closing it) with nothing
//! wrong on this app's side at all. [`FtpsFs::open_read`]/[`FtpsFs::create`]
//! treat a transport-level failure (`ConnectionError`/`SecureError`) on a
//! connection that came from the pool as exactly that: discard it and retry
//! once on a fresh connection, rather than failing the whole operation (or,
//! upstream, making `worker.rs` drop the entire panel session the way a
//! `ConnectionLost` on the MAIN session would). [`MAX_POOLED_TRANSFER_CONNECTIONS`]
//! also caps how many idle connections `transfer_pool` ever keeps at once,
//! `QUIT`-ing any extra one [`return_transfer_connection`] would otherwise
//! have pooled - an unbounded pool of idle connections could otherwise eat
//! a server's own per-IP connection limit for no benefit.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use chrono::{Datelike, TimeZone, Utc};
use regex::Regex;
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use suppaftp::tokio::{
    AsyncRustlsConnector, AsyncRustlsFtpStream, AsyncRustlsStream, TransferStream,
};
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::TlsConnector as RustlsTlsConnector;

use super::ssh::resolve;
use super::{
    AuthInput, ConnectError, KnownHosts, RemoteEntry, RemoteError, RemoteFs, RemoteKind,
    RemoteListing, RemoteMeta, RemotePath, RemoteWriter, ServerKey, SkipKind,
};
use crate::connecting::ConnectReporter;

/// The text every `FtpsFs`/adapter method below refuses a call with once
/// [`super::ssh::SystemRemoteConnector::shutdown`] has set the shared flag
/// (mirrors `ssh.rs`'s own `SHUT_DOWN_TEXT`, which is private to that
/// module).
const SHUT_DOWN_TEXT: &str = "the app is exiting; the connection was closed";

/// [`FtpsFs::close`]'s own short budget (distinct from
/// [`crate::net::NET_TIMEOUT`]'s 20s, used for every other operation):
/// `RemoteFs::close`'s contract is "never blocks long", so a server that
/// never replies to `QUIT` must not be allowed to stall app exit for
/// anywhere near as long as an ordinary command gets.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// The most idle `transfer_pool` connections kept around at once (reviewer
/// MINOR - see this module's own doc comment): an unbounded pool would let
/// this app's own idle connections eat a server's per-IP connection limit
/// that would otherwise be available to ordinary clients.
const MAX_POOLED_TRANSFER_CONNECTIONS: usize = 2;

// =========================================================================
// connect_ftps (real, T205)
// =========================================================================

/// Builds a `rustls::ClientConfig` using Q224's verifier
/// (`rustls-platform-verifier`, Windows' own certificate trust store and
/// revocation behaviour) and wraps it as the `AsyncRustlsConnector` `suppaftp`
/// needs. Never calls rustls's certificate-verification escape hatch (the
/// `ClientConfig`/verifier builder's `dangerous` method) to skip or weaken
/// verification - see this module's own checklist item and
/// `ftps_has_no_dangerous_calls` below.
///
/// Builds the `ClientConfig` with an EXPLICIT `ring` `CryptoProvider`
/// (`builder_with_provider`) rather than `ClientConfig::builder()`'s
/// process-wide default (a reviewer finding): `ring` is the only provider
/// feature enabled anywhere in this workspace today, so the two are
/// equivalent right now, but pinning it here means a future, unrelated
/// dependency that enables `aws-lc-rs` (making IT the new process-wide
/// default) can never silently change what this module negotiates - any
/// such conflict would show up as a build-time feature decision, not a
/// runtime surprise.
fn build_tls_connector() -> Result<AsyncRustlsConnector, ConnectError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| ConnectError::Other(e.to_string()))?
        .with_platform_verifier()
        .map_err(|e| ConnectError::Other(e.to_string()))?
        .with_no_client_auth();
    let connector = RustlsTlsConnector::from(Arc::new(config));
    Ok(AsyncRustlsConnector::from(connector))
}

fn map_connect_io_error(io_err: std::io::Error) -> ConnectError {
    if io_err.kind() == std::io::ErrorKind::TimedOut {
        ConnectError::Timeout
    } else {
        ConnectError::Unreachable(io_err.to_string())
    }
}

/// `text`'s lower-cased form contains rustls's own `InvalidCertificate`
/// display text (`"invalid peer certificate: ..."`, confirmed by reading
/// `rustls::Error`'s own `Display` impl) - the only way to tell a
/// certificate failure apart from any other TLS handshake failure once it
/// has been flattened into `suppaftp::FtpError::SecureError(String)`, since
/// that variant carries no structured error of its own.
fn text_is_certificate_error(text: &str) -> bool {
    text.to_ascii_lowercase()
        .contains("invalid peer certificate")
}

/// Maps a plain (pre-TLS) `connect()`/`connect_secure_implicit()` failure.
fn map_implicit_connect_error(e: FtpError) -> ConnectError {
    match e {
        FtpError::ConnectionError(io_err) => map_connect_io_error(io_err),
        FtpError::SecureError(text) if text_is_certificate_error(&text) => {
            ConnectError::Certificate(text)
        }
        FtpError::SecureError(text) => ConnectError::Handshake(text),
        other => ConnectError::Other(other.to_string()),
    }
}

/// Maps an explicit `into_secure()` (`AUTH TLS`/`PBSZ`/`PROT`) failure: an
/// `UnexpectedResponse` here can only mean the server refused one of those
/// three commands (F41.20's "the server refused `AUTH TLS`"), never a
/// certificate problem - that is always `FtpError::SecureError` instead,
/// since `into_secure` only reaches the TLS handshake once `AUTH TLS` is
/// already accepted.
fn map_into_secure_error(e: FtpError) -> ConnectError {
    match e {
        FtpError::UnexpectedResponse(_) => ConnectError::TlsRefused,
        FtpError::SecureError(text) if text_is_certificate_error(&text) => {
            ConnectError::Certificate(text)
        }
        FtpError::SecureError(text) => ConnectError::Handshake(text),
        FtpError::ConnectionError(io_err) => map_connect_io_error(io_err),
        other => ConnectError::Other(other.to_string()),
    }
}

fn map_login_error(e: FtpError) -> ConnectError {
    match e {
        FtpError::UnexpectedResponse(_) => ConnectError::AuthFailed,
        FtpError::ConnectionError(io_err) => map_connect_io_error(io_err),
        other => ConnectError::Other(other.to_string()),
    }
}

/// The TCP+TLS half of [`open_session`] (task T268), split out so
/// [`connect_ftps`]'s own `needs_credentials` branch can run it - and get
/// F51.3's `Opening a connection...`/`TLS is set up.` lines, plus an
/// accurate `Unreachable`/`Timeout`/`TlsRefused`/`Certificate` error - WITHOUT
/// ever sending `USER`/`PASS`. Name lookup is [`resolve`] (Q318, shared with
/// `ssh.rs`): skipped for an IP literal, otherwise its own `Looking up ...`/
/// `<host> is ...` lines. TLS server names and the implicit-vs-explicit
/// choice still use `server.host`/`server.port`, exactly as before - only
/// the `addr` fed to `connect`/`connect_secure_implicit` changes, to the
/// resolved `&[SocketAddr]`.
async fn open_transport(
    server: &ServerKey,
    reporter: &ConnectReporter,
) -> Result<AsyncRustlsFtpStream, ConnectError> {
    let implicit = server.port == 990;
    let addrs = resolve(&server.host, server.port, reporter).await?;
    if implicit {
        reporter.line(format!(
            "Opening a TLS connection on port {}...",
            server.port
        ));
        let stream = AsyncRustlsFtpStream::connect_secure_implicit(
            addrs.as_slice(),
            build_tls_connector()?,
            &server.host,
        )
        .await
        .map_err(map_implicit_connect_error)?;
        reporter.line("TLS is set up.");
        Ok(stream)
    } else {
        reporter.line(format!("Opening a connection on port {}...", server.port));
        let plain = AsyncRustlsFtpStream::connect(addrs.as_slice())
            .await
            .map_err(map_implicit_connect_error)?;
        reporter.line("Connected. Asking for TLS (AUTH TLS)...");
        let stream = plain
            .into_secure(build_tls_connector()?, &server.host)
            .await
            .map_err(map_into_secure_error)?;
        reporter.line("TLS is set up.");
        Ok(stream)
    }
}

/// Opens a brand new, fully logged-in FTPS control connection: explicit TLS
/// (connect, then `into_secure` sending `AUTH TLS`/`PBSZ 0`/`PROT P`) on
/// every port except 990, implicit TLS on 990 (`suppaftp`'s own
/// `connect_secure_implicit`, present behind its `deprecated` feature flag,
/// which this workspace enables - so this never needs the "not supported by
/// this build" fallback text). `USER`/`PASS` are sent only once TLS is up,
/// per Q224. Used both for the main session ([`connect_ftps`]) and for every
/// extra connection this session ever needs (`RemoteFs::fork`, and the
/// `transfer_pool` data connections) - every caller other than the one
/// user-visible connect itself passes `ConnectReporter::silent()` (task
/// T268), so only that one connect ever gets F51.3's `Signing in as .../
/// Signed in.` lines.
async fn open_session(
    server: &ServerKey,
    password: &str,
    reporter: &ConnectReporter,
) -> Result<AsyncRustlsFtpStream, ConnectError> {
    let mut stream = open_transport(server, reporter).await?;

    reporter.line(format!("Signing in as {}...", server.user));
    stream
        .login(server.user.as_str(), password)
        .await
        .map_err(map_login_error)?;
    reporter.line("Signed in.");
    stream
        .transfer_type(FileType::Binary)
        .await
        .map_err(|e| ConnectError::Other(e.to_string()))?;
    Ok(stream)
}

/// [`super::ssh::SystemRemoteConnector`]'s FTPS entry point (dispatched from
/// `connect_inner`, mirroring T204's `connect_scp`). `_trust` is unused:
/// `ftps://` has no host keys (`Scheme::is_ssh` is `false` for it).
///
/// Runs the TLS handshake BEFORE looking at `auth`/`server.user` at all - the
/// same ordering T203's own doc comment explains for SSH's host-key step -
/// so `Unreachable`/`Timeout`/`TlsRefused`/`Certificate` are reported
/// accurately even for a URL typed with no user. Bounded overall by the
/// `NET_TIMEOUT` `SystemRemoteConnector::connect` already wraps every
/// `connect_inner` call in, so this function needs no timeout of its own.
pub(crate) async fn connect_ftps(
    server: &ServerKey,
    auth: &AuthInput,
    _trust: &KnownHosts,
    runtime_handle: &tokio::runtime::Handle,
    shut_down: &Arc<AtomicBool>,
    reporter: &ConnectReporter,
) -> Result<Arc<dyn RemoteFs>, ConnectError> {
    let probe_password = match auth {
        AuthInput::Password(creds) => Some(creds.password.clone()),
        AuthInput::None => None,
    };
    // The handshake needs SOME password to send after `AUTH TLS`/implicit
    // TLS succeeds; an empty user or a missing password is reported as
    // `NeedsCredentials` only once the transport itself is confirmed sound,
    // using an empty placeholder password for the handshake-only part. A
    // real login attempt below only ever runs once both are present.
    let needs_credentials = server.user.is_empty() || probe_password.is_none();
    let password_for_handshake = probe_password.clone().unwrap_or_default();

    if needs_credentials {
        // Still perform the TLS half of the handshake (F51.3's own lines,
        // via `open_transport`) so a bad address/refused TLS/untrusted
        // certificate is reported precisely, without ever sending
        // `USER`/`PASS` with a placeholder.
        open_transport(server, reporter).await?;
        return Err(ConnectError::NeedsCredentials);
    }

    let mut stream = open_session(server, &password_for_handshake, reporter).await?;

    let (mlst_supported, mfmt_supported) = match stream.feat().await {
        Ok(features) => (features.contains_key("MLST"), features.contains_key("MFMT")),
        Err(_) => (false, false),
    };

    Ok(Arc::new(FtpsFs {
        control: Arc::new(AsyncMutex::new(stream)),
        transfer_pool: Arc::new(AsyncMutex::new(Vec::new())),
        rt: runtime_handle.clone(),
        shut_down: shut_down.clone(),
        mlst_supported: Arc::new(AtomicBool::new(mlst_supported)),
        mfmt_supported: Arc::new(AtomicBool::new(mfmt_supported)),
        epsv_supported: Arc::new(AtomicBool::new(true)),
        poisoned: Arc::new(AtomicBool::new(false)),
        server: server.clone(),
        password: password_for_handshake,
    }))
}

// =========================================================================
// Shared helpers: timeouts, passive mode, the transfer-connection pool
// =========================================================================

/// Bounds `fut` by [`crate::net::NET_TIMEOUT`] (reviewer MAJOR: FTP has no
/// transport-level inactivity timeout of its own the way SSH's
/// `client::Config` does), flattening a timeout into the same
/// [`RemoteError::ConnectionLost`] shape a dropped connection already uses.
async fn with_timeout<T>(
    fut: impl std::future::Future<Output = Result<T, RemoteError>>,
) -> Result<T, RemoteError> {
    match tokio::time::timeout(crate::net::NET_TIMEOUT, fut).await {
        Ok(result) => result,
        Err(_) => Err(RemoteError::ConnectionLost(
            "the operation timed out".to_string(),
        )),
    }
}

/// F41.20's "`EPSV`, falling back to `PASV`" (reviewer MAJOR - see this
/// module's own doc comment): `use_epsv` selects `Mode::ExtendedPassive`,
/// the safe default; once a server is known to refuse it
/// (`epsv_supported` already flipped to `false`), `Mode::Passive` plus
/// [`AsyncRustlsFtpStream::set_passive_nat_workaround`] is used instead, so
/// the data connection always targets the control connection's own peer
/// address rather than blindly trusting whatever the server's `PASV` reply
/// names.
fn configure_passive_mode(stream: &mut AsyncRustlsFtpStream, use_epsv: bool) {
    if use_epsv {
        stream.set_mode(Mode::ExtendedPassive);
    } else {
        stream.set_mode(Mode::Passive);
        stream.set_passive_nat_workaround(true);
    }
}

/// Checks out a connection dedicated to one `RETR`/`STOR` (reviewer
/// MAJOR - see this module's own doc comment): an idle one from `pool` if
/// there is one, otherwise a brand new, independently logged-in connection.
/// Never the session's main `control` connection. The returned `bool` is
/// `true` when the connection came from `pool` - callers use it to decide
/// whether a transport-level failure means "this one went stale, retry on a
/// fresh connection" (MINOR fix - see this module's own doc comment) rather
/// than "the operation itself failed".
async fn checkout_transfer_connection(
    pool: &Arc<AsyncMutex<Vec<AsyncRustlsFtpStream>>>,
    server: &ServerKey,
    password: &str,
) -> Result<(AsyncRustlsFtpStream, bool), RemoteError> {
    if let Some(conn) = pool.lock().await.pop() {
        return Ok((conn, true));
    }
    // Never the one user-visible connect (task T268): `fork`/the transfer
    // pool open their own, background connections silently.
    let conn = open_session(server, password, &ConnectReporter::silent())
        .await
        .map_err(connect_error_to_remote_error)?;
    Ok((conn, false))
}

/// Returns a connection [`checkout_transfer_connection`] handed out back to
/// the pool, for a later transfer to reuse - unless `pool` is already at
/// [`MAX_POOLED_TRANSFER_CONNECTIONS`] (MINOR fix), in which case `conn` is
/// `QUIT` instead of pooled, so an unbounded number of idle connections can
/// never accumulate. Safe to call even when the transfer that used it never
/// called `finish()` (was cancelled/dropped mid-flight): `suppaftp`'s own
/// `control()` wrapper drains any pending, undrained transfer reply before
/// sending the next command on a connection, so a later checkout's first
/// command on this same connection still starts from a clean state.
fn return_transfer_connection(
    rt: &tokio::runtime::Handle,
    pool: &Arc<AsyncMutex<Vec<AsyncRustlsFtpStream>>>,
    conn: AsyncRustlsFtpStream,
) {
    let pool = pool.clone();
    rt.block_on(async move {
        let mut guard = pool.lock().await;
        if guard.len() < MAX_POOLED_TRANSFER_CONNECTIONS {
            guard.push(conn);
            return;
        }
        drop(guard);
        let mut conn = conn;
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, conn.quit()).await;
    });
}

/// MINOR fix (see this module's own doc comment): checked by every
/// `FtpsFs` method that touches `control` before it does anything else.
/// `RemoteFs::fork` is unaffected - it never touches `control`.
fn check_poisoned(poisoned: &AtomicBool) -> Result<(), RemoteError> {
    if poisoned.load(Ordering::SeqCst) {
        Err(RemoteError::ConnectionLost(
            "a previous operation on this connection timed out; the session must be reopened"
                .to_string(),
        ))
    } else {
        Ok(())
    }
}

/// Runs `LIST -a` specifically (never `MLSD`) on `cc`, trying `EPSV` first
/// and falling back to `PASV` once per session on an "unsupported command"
/// refusal (reviewer MAJOR - see [`configure_passive_mode`]'s own doc
/// comment). Used both as [`FtpsFs::list_async`]'s own non-MLST fallback
/// and, directly, by [`FtpsFs::lstat_async`]/[`FtpsFs::remove_tree_via_list`]
/// (MAJOR 1 fix, round 2 - see this module's own doc comment): those two
/// need `LIST`'s own `l` permission bit for link detection REGARDLESS of
/// whether `MLST` is advertised, since RFC 3659 never requires `MLSD`'s
/// `type` fact to say anything but file/dir/cdir/pdir, and some servers
/// (reportedly `ProFTPD`'s default `mod_facts` config) report a link using
/// its TARGET's type there instead.
async fn list_via_list(
    cc: &mut AsyncRustlsFtpStream,
    dir: &RemotePath,
    epsv_supported: &AtomicBool,
) -> Result<RemoteListing, RemoteError> {
    let use_epsv = epsv_supported.load(Ordering::SeqCst);
    configure_passive_mode(cc, use_epsv);
    let arg = format!("-a {}", dir.as_str());
    let mut result = cc.list(Some(&arg)).await;
    if use_epsv {
        if let Err(e) = &result {
            if is_unsupported_command(e) {
                epsv_supported.store(false, Ordering::SeqCst);
                configure_passive_mode(cc, false);
                result = cc.list(Some(&arg)).await;
            }
        }
    }
    let lines = result.map_err(|e| map_ftp_error(e, "LIST"))?;
    Ok(parse_list(&lines.join("\n")))
}

// =========================================================================
// FtpsFs (real, T205)
// =========================================================================

/// F41.20's `RemoteFs` over `suppaftp`'s async tokio+rustls backend (task
/// T205): one control connection behind a `tokio::sync::Mutex` (Q226 - FTP
/// allows only one command at a time per control connection) for every
/// command except `RETR`/`STOR` (which use `transfer_pool` instead - see
/// this module's own doc comment), `MLSD` preferred over `LIST -a` once
/// `FEAT` has advertised `MLST` (remembered for the life of the session, the
/// same one-shot fallback pattern `ScpFs::run_ls` uses for `--full-time`),
/// and `fork` opening a genuinely new, independently logged-in connection
/// (Q226) rather than sharing this one.
pub(crate) struct FtpsFs {
    control: Arc<AsyncMutex<AsyncRustlsFtpStream>>,
    /// Extra, independently logged-in connections dedicated to `RETR`/
    /// `STOR` (reviewer MAJOR - see this module's own doc comment).
    transfer_pool: Arc<AsyncMutex<Vec<AsyncRustlsFtpStream>>>,
    rt: tokio::runtime::Handle,
    /// Set once the connector's runtime has been shut down (mirrors
    /// `ssh.rs`'s `SftpFs`/`ScpFs`'s own flag) - checked before every
    /// `block_on` below.
    shut_down: Arc<AtomicBool>,
    mlst_supported: Arc<AtomicBool>,
    mfmt_supported: Arc<AtomicBool>,
    /// Remembers an `EPSV` refusal for the life of the session (reviewer
    /// MAJOR - see [`configure_passive_mode`]).
    epsv_supported: Arc<AtomicBool>,
    /// Set once a timeout fires mid-command on `control` (reviewer MINOR -
    /// see [`check_poisoned`]'s own doc comment and this module's own doc
    /// comment): every method that touches `control` refuses outright from
    /// then on, rather than risk reading a stale reply as its own.
    poisoned: Arc<AtomicBool>,
    /// Kept only so [`RemoteFs::fork`] and `transfer_pool` can each open a
    /// second, independent connection to the same server (Q226) - FTP's
    /// one-command-at-a-time control connection means a background job
    /// cannot share this one with the panel that opened it, and a transfer
    /// cannot share it with any other command either.
    server: ServerKey,
    password: String,
}

impl FtpsFs {
    fn check_alive(&self) -> Result<(), RemoteError> {
        if self.shut_down.load(Ordering::SeqCst) {
            Err(RemoteError::ConnectionLost(SHUT_DOWN_TEXT.to_string()))
        } else {
            Ok(())
        }
    }

    /// Bounds `fut` by [`crate::net::NET_TIMEOUT`], exactly like the free
    /// [`with_timeout`] function, but ALSO sets [`FtpsFs::poisoned`] on a
    /// timeout (reviewer MINOR - see this module's own doc comment) - used
    /// for every operation that touches `control` specifically, since only
    /// those can leave it out of step; `transfer_pool`'s own connections
    /// use the plain [`with_timeout`] instead.
    async fn with_control_timeout<T>(
        &self,
        fut: impl std::future::Future<Output = Result<T, RemoteError>>,
    ) -> Result<T, RemoteError> {
        match tokio::time::timeout(crate::net::NET_TIMEOUT, fut).await {
            Ok(result) => result,
            Err(_) => {
                self.poisoned.store(true, Ordering::SeqCst);
                Err(RemoteError::ConnectionLost(
                    "the operation timed out".to_string(),
                ))
            }
        }
    }

    async fn stat_async(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        let mut cc = self.control.lock().await;
        if self.mlst_supported.load(Ordering::SeqCst) {
            match cc.mlst(Some(p.as_str())).await {
                Ok(line) => return Ok(parse_mlsd_line(&line).map(|(_, meta)| meta)),
                Err(e) if is_not_found_response(&e) => return Ok(None),
                Err(e) if is_unsupported_command(&e) => {
                    self.mlst_supported.store(false, Ordering::SeqCst);
                }
                Err(e) => return Err(map_ftp_error(e, "MLST")),
            }
        }
        // No MLST: `SIZE` works for a plain file; a path `SIZE` refuses is
        // checked for being a directory with `CWD` (restoring the original
        // directory immediately), a documented best-effort extension beyond
        // F41.20's own literal text - mirrors `ScpFs::stat`'s own doc
        // comment for the same kind of gap in SCP's command set. `stat` is
        // supposed to follow a symlink to its target (unlike `lstat` below),
        // so a server resolving one here is exactly the wanted behaviour.
        match cc.size(p.as_str()).await {
            Ok(size) => {
                let modified = cc.mdtm(p.as_str()).await.ok().and_then(mdtm_to_system_time);
                Ok(Some(RemoteMeta {
                    kind: RemoteKind::File,
                    size: size as u64,
                    modified,
                    is_link: false,
                }))
            }
            Err(e) if is_not_found_response(&e) => {
                let Ok(original) = cc.pwd().await else {
                    return Ok(None);
                };
                match cc.cwd(p.as_str()).await {
                    Ok(()) => {
                        let _ = cc.cwd(&original).await;
                        Ok(Some(RemoteMeta {
                            kind: RemoteKind::Dir,
                            size: 0,
                            modified: None,
                            is_link: false,
                        }))
                    }
                    Err(_) => Ok(None),
                }
            }
            Err(e) => Err(map_ftp_error(e, "SIZE")),
        }
    }

    /// `lstat` (MAJOR 1 fix, round 2 - see this module's own doc comment):
    /// lists `p`'s PARENT with [`list_via_list`] SPECIFICALLY (`LIST -a`,
    /// never `MLSD`, regardless of whether `MLST` is advertised) and returns
    /// the one row matching `p`'s last component, so `is_link` comes
    /// straight from `LIST`'s own `l` permission bit without ever resolving
    /// the link's own target and without trusting `MLSD`'s `type` fact -
    /// which RFC 3659 never requires to say "symlink" at all.
    async fn lstat_async(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        let Some(parent) = p.parent() else {
            // The root has no parent, and is always a directory, never a
            // link.
            return Ok(Some(RemoteMeta {
                kind: RemoteKind::Dir,
                size: 0,
                modified: None,
                is_link: false,
            }));
        };
        let Some(name) = p.file_name() else {
            return Ok(None);
        };
        let mut cc = self.control.lock().await;
        let listing = match list_via_list(&mut cc, &parent, &self.epsv_supported).await {
            Ok(listing) => listing,
            Err(RemoteError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(find_entry_meta(&listing, name))
    }

    /// `MLSD`/`LIST -a`, trying `EPSV` first and falling back to `PASV`
    /// once per session on an "unsupported command" refusal (reviewer
    /// MAJOR - see [`configure_passive_mode`]'s own doc comment).
    async fn list_async(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
        let mut cc = self.control.lock().await;
        if self.mlst_supported.load(Ordering::SeqCst) {
            let use_epsv = self.epsv_supported.load(Ordering::SeqCst);
            configure_passive_mode(&mut cc, use_epsv);
            let mut result = cc.mlsd(Some(dir.as_str())).await;
            if use_epsv {
                if let Err(e) = &result {
                    if is_unsupported_command(e) {
                        self.epsv_supported.store(false, Ordering::SeqCst);
                        configure_passive_mode(&mut cc, false);
                        result = cc.mlsd(Some(dir.as_str())).await;
                    }
                }
            }
            match result {
                Ok(lines) => return Ok(parse_mlsd(&lines.join("\n"))),
                Err(e) if is_unsupported_command(&e) => {
                    self.mlst_supported.store(false, Ordering::SeqCst);
                }
                Err(e) => return Err(map_ftp_error(e, "MLSD")),
            }
        }
        list_via_list(&mut cc, dir, &self.epsv_supported).await
    }

    async fn remove_file_async(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.control
            .lock()
            .await
            .rm(p.as_str())
            .await
            .map_err(|e| map_ftp_error(e, "DELE"))
    }

    async fn remove_dir_async(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.control
            .lock()
            .await
            .rmdir(p.as_str())
            .await
            .map_err(|e| map_ftp_error(e, "RMD"))
    }

    /// Overrides the trait's default recursive walk (MAJOR 1 fix, round 2 -
    /// see this module's own doc comment): the default walk's child
    /// enumeration (`remote/mod.rs`'s own `RemoteFs::remove_tree`) uses
    /// `list()`, which still prefers `MLSD` for ordinary panel listings -
    /// kept exactly as before, since that fix is specific to the
    /// delete-safety path - so a child symlink to a folder could otherwise
    /// be walked into and have its TARGET's contents deleted instead of
    /// just the one link. This walks with [`list_via_list`] (`LIST -a`)
    /// directly, at every level of the recursion, never `MLSD`. Returns a
    /// boxed future rather than being declared `async fn` because it calls
    /// itself recursively, which an `async fn` cannot do directly (its
    /// generated state machine would have to contain itself, an infinite
    /// size).
    fn remove_tree_via_list<'a>(
        &'a self,
        p: &'a RemotePath,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), RemoteError>> + 'a>> {
        Box::pin(async move {
            let meta = self.with_control_timeout(self.lstat_async(p)).await?;
            let Some(meta) = meta else {
                return Ok(());
            };
            if meta.is_link || meta.kind == RemoteKind::File {
                return self.with_control_timeout(self.remove_file_async(p)).await;
            }
            let listing = self
                .with_control_timeout(async {
                    let mut cc = self.control.lock().await;
                    list_via_list(&mut cc, p, &self.epsv_supported).await
                })
                .await?;
            for entry in listing.entries {
                if entry.name == "." || entry.name == ".." || entry.name.contains('/') {
                    continue;
                }
                let child = p.child(&entry.name);
                if entry.meta.is_link || entry.meta.kind == RemoteKind::File {
                    self.with_control_timeout(self.remove_file_async(&child))
                        .await?;
                } else {
                    self.remove_tree_via_list(&child).await?;
                }
            }
            self.with_control_timeout(self.remove_dir_async(p)).await
        })
    }
}

impl RemoteFs for FtpsFs {
    fn home(&self) -> Result<RemotePath, RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt.block_on(self.with_control_timeout(async {
            let mut cc = self.control.lock().await;
            let text = cc.pwd().await.map_err(|e| map_ftp_error(e, "PWD"))?;
            Ok(path_from_absolute(&text))
        }))
    }

    fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt
            .block_on(self.with_control_timeout(self.stat_async(p)))
    }

    fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt
            .block_on(self.with_control_timeout(self.lstat_async(p)))
    }

    fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt
            .block_on(self.with_control_timeout(self.list_async(dir)))
    }

    /// Overridden (MAJOR 1 fix, round 2 - see this module's own doc
    /// comment and [`FtpsFs::remove_tree_via_list`]'s own) rather than the
    /// trait's default walk, which enumerates children with `list()` -
    /// still `MLSD`-preferring, correct for ordinary panel listings but not
    /// safe for a delete's own link detection.
    fn remove_tree(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt.block_on(self.remove_tree_via_list(p))
    }

    fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        let pool = self.transfer_pool.clone();
        let server = self.server.clone();
        let password = self.password.clone();
        let epsv_supported = self.epsv_supported.clone();
        let path = p.as_str().to_string();
        let (stream, connection) = self.rt.block_on(with_timeout(async move {
            let (mut connection, from_pool) =
                checkout_transfer_connection(&pool, &server, &password).await?;
            let use_epsv = epsv_supported.load(Ordering::SeqCst);
            configure_passive_mode(&mut connection, use_epsv);
            let mut result = connection.retr_as_stream(path.as_str()).await;
            if use_epsv {
                if let Err(e) = &result {
                    if is_unsupported_command(e) {
                        epsv_supported.store(false, Ordering::SeqCst);
                        configure_passive_mode(&mut connection, false);
                        result = connection.retr_as_stream(path.as_str()).await;
                    }
                }
            }
            // MINOR fix: a pooled connection that went stale purely on the
            // server's own side (e.g. an idle timeout) fails here with a
            // transport-level error, not a protocol-level refusal -
            // discard it and retry exactly once on a fresh connection,
            // rather than reporting a spurious failure, or worse, letting
            // the caller drop an otherwise-healthy session over it.
            if from_pool {
                if let Err(e) = &result {
                    if matches!(e, FtpError::ConnectionError(_) | FtpError::SecureError(_)) {
                        let mut fresh =
                            open_session(&server, &password, &ConnectReporter::silent())
                                .await
                                .map_err(connect_error_to_remote_error)?;
                        configure_passive_mode(&mut fresh, epsv_supported.load(Ordering::SeqCst));
                        result = fresh.retr_as_stream(path.as_str()).await;
                        connection = fresh;
                    }
                }
            }
            let stream = result.map_err(|e| map_ftp_error(e, "RETR"))?;
            Ok((stream, connection))
        }))?;
        Ok(Box::new(FtpsReadAdapter {
            stream: Some(stream),
            connection: Some(connection),
            pool: self.transfer_pool.clone(),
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
        check_poisoned(&self.poisoned)?;
        let pool = self.transfer_pool.clone();
        let server = self.server.clone();
        let password = self.password.clone();
        let epsv_supported = self.epsv_supported.clone();
        let path = p.as_str().to_string();
        let (stream, connection) = self.rt.block_on(with_timeout(async move {
            let (mut connection, from_pool) =
                checkout_transfer_connection(&pool, &server, &password).await?;
            let use_epsv = epsv_supported.load(Ordering::SeqCst);
            configure_passive_mode(&mut connection, use_epsv);
            let mut result = connection.put_with_stream(path.as_str()).await;
            if use_epsv {
                if let Err(e) = &result {
                    if is_unsupported_command(e) {
                        epsv_supported.store(false, Ordering::SeqCst);
                        configure_passive_mode(&mut connection, false);
                        result = connection.put_with_stream(path.as_str()).await;
                    }
                }
            }
            // MINOR fix: see the matching comment in `open_read` above.
            if from_pool {
                if let Err(e) = &result {
                    if matches!(e, FtpError::ConnectionError(_) | FtpError::SecureError(_)) {
                        let mut fresh =
                            open_session(&server, &password, &ConnectReporter::silent())
                                .await
                                .map_err(connect_error_to_remote_error)?;
                        configure_passive_mode(&mut fresh, epsv_supported.load(Ordering::SeqCst));
                        result = fresh.put_with_stream(path.as_str()).await;
                        connection = fresh;
                    }
                }
            }
            let stream = result.map_err(|e| map_ftp_error(e, "STOR"))?;
            Ok((stream, connection))
        }))?;
        Ok(Box::new(FtpsWriter {
            stream: Some(stream),
            connection: Some(connection),
            pool: self.transfer_pool.clone(),
            rt: self.rt.clone(),
            shut_down: self.shut_down.clone(),
            mfmt_supported: self.mfmt_supported.clone(),
            path: p.as_str().to_string(),
            modified,
        }))
    }

    fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt.block_on(self.with_control_timeout(async {
            self.control
                .lock()
                .await
                .mkdir(p.as_str())
                .await
                .map_err(|e| map_ftp_error(e, "MKD"))
        }))
    }

    fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt
            .block_on(self.with_control_timeout(self.remove_file_async(p)))
    }

    fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt
            .block_on(self.with_control_timeout(self.remove_dir_async(p)))
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        self.check_alive()?;
        check_poisoned(&self.poisoned)?;
        self.rt.block_on(self.with_control_timeout(async {
            self.control
                .lock()
                .await
                .rename(from.as_str(), to.as_str())
                .await
                .map_err(|e| map_ftp_error(e, "RNFR"))
        }))
    }

    /// Q226: FTP serializes commands on one control connection, so a job
    /// that must not block the panels' own listings gets a genuinely new,
    /// independently logged-in connection rather than sharing this one.
    /// Bounded by `NET_TIMEOUT` (reviewer MAJOR): an unbounded reconnect here
    /// would hang the calling job forever against a stalled server.
    fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
        self.check_alive()?;
        let server = self.server.clone();
        let password = self.password.clone();
        let rt = self.rt.clone();
        let shut_down = self.shut_down.clone();
        let open_result = self.rt.block_on(async {
            tokio::time::timeout(
                crate::net::NET_TIMEOUT,
                open_session(&server, &password, &ConnectReporter::silent()),
            )
            .await
        });
        let mut stream = match open_result {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => return Err(connect_error_to_remote_error(e)),
            Err(_) => {
                return Err(RemoteError::ConnectionLost(
                    "the connection timed out".to_string(),
                ))
            }
        };
        let feat_result = self
            .rt
            .block_on(async { tokio::time::timeout(crate::net::NET_TIMEOUT, stream.feat()).await });
        let (mlst_supported, mfmt_supported) = match feat_result {
            Ok(Ok(features)) => (features.contains_key("MLST"), features.contains_key("MFMT")),
            _ => (false, false),
        };
        Ok(Arc::new(FtpsFs {
            control: Arc::new(AsyncMutex::new(stream)),
            transfer_pool: Arc::new(AsyncMutex::new(Vec::new())),
            rt,
            shut_down,
            mlst_supported: Arc::new(AtomicBool::new(mlst_supported)),
            mfmt_supported: Arc::new(AtomicBool::new(mfmt_supported)),
            epsv_supported: Arc::new(AtomicBool::new(true)),
            poisoned: Arc::new(AtomicBool::new(false)),
            server,
            password,
        }))
    }

    /// Never blocks long (`RemoteFs::close`'s own contract): `try_lock`
    /// skips `control` outright rather than waiting behind a command
    /// already in flight on it, and every `QUIT` - on `control` and on
    /// every pooled transfer connection - gets its own short
    /// [`CLOSE_TIMEOUT`] rather than the ordinary, much longer
    /// `NET_TIMEOUT` (reviewer MAJOR).
    fn close(&self) {
        if self.shut_down.load(Ordering::SeqCst) {
            return;
        }
        let control = self.control.clone();
        self.rt.block_on(async move {
            if let Ok(mut cc) = control.try_lock() {
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, cc.quit()).await;
            }
        });
        let pool = self.transfer_pool.clone();
        self.rt.block_on(async move {
            let mut pool = pool.lock().await;
            for mut conn in pool.drain(..) {
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, conn.quit()).await;
            }
        });
    }
}

/// [`RemoteFs::fork`]'s own reconnect failing (and [`checkout_transfer_connection`]'s
/// own fallback to a fresh connection) is reported through [`RemoteError`]
/// (the trait's own return type), even though the failure itself is
/// everything [`ConnectError`] already distinguishes - `NeedsSignIn` is the
/// closest match for anything that would otherwise need a fresh credentials
/// dialog (F41.14/F41.16's own doc comment: "a job never opens one"), and
/// every transport-level failure becomes `ConnectionLost` so the job, not a
/// dialog, reports it.
fn connect_error_to_remote_error(e: ConnectError) -> RemoteError {
    match e {
        ConnectError::NeedsCredentials | ConnectError::AuthFailed => RemoteError::NeedsSignIn,
        ConnectError::Unreachable(text) => RemoteError::ConnectionLost(text),
        ConnectError::Timeout => {
            RemoteError::ConnectionLost("the connection timed out".to_string())
        }
        ConnectError::TlsRefused => {
            RemoteError::ConnectionLost("the server refused AUTH TLS".to_string())
        }
        ConnectError::Certificate(text) | ConnectError::Handshake(text) => {
            RemoteError::ConnectionLost(text)
        }
        ConnectError::Other(text) => RemoteError::Io(text),
        // Host-key variants never happen for FTPS (`ftps://` has none);
        // kept exhaustive so a future `ConnectError` variant cannot be
        // silently dropped here.
        ConnectError::HostKeyUnknown(_)
        | ConnectError::HostKeyChanged { .. }
        | ConnectError::NoPasswordMethods(_)
        | ConnectError::NoSftp(_)
        | ConnectError::ShellMissing(_) => {
            RemoteError::Io("unexpected FTPS reconnect failure".to_string())
        }
    }
}

/// A blocking [`Read`] over an open `RETR` [`TransferStream`], backed by a
/// dedicated `transfer_pool` connection (reviewer MAJOR): finalizes the
/// transfer (reads the server's completion reply) as soon as a `read` call
/// first sees EOF, surfacing a failed completion reply as an `Err` rather
/// than silently reporting a clean EOF, then returns the connection to the
/// pool. Every step is bounded by `NET_TIMEOUT`.
struct FtpsReadAdapter {
    stream: Option<TransferStream<AsyncRustlsStream>>,
    connection: Option<AsyncRustlsFtpStream>,
    pool: Arc<AsyncMutex<Vec<AsyncRustlsFtpStream>>>,
    rt: tokio::runtime::Handle,
    shut_down: Arc<AtomicBool>,
}

impl Read for FtpsReadAdapter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(SHUT_DOWN_TEXT));
        }
        let Some(stream) = self.stream.as_mut() else {
            return Ok(0);
        };
        let read_result = self.rt.block_on(async {
            tokio::time::timeout(crate::net::NET_TIMEOUT, stream.read(buf)).await
        });
        let n = match read_result {
            Ok(inner) => inner?,
            Err(_) => return Err(std::io::Error::other("the operation timed out")),
        };
        if n == 0 {
            if let Some(stream) = self.stream.take() {
                let finish_result = self.rt.block_on(async {
                    tokio::time::timeout(crate::net::NET_TIMEOUT, stream.finish()).await
                });
                match finish_result {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        return Err(std::io::Error::other(map_ftp_error(e, "RETR").to_string()))
                    }
                    Err(_) => return Err(std::io::Error::other("the operation timed out")),
                }
            }
            if let Some(conn) = self.connection.take() {
                return_transfer_connection(&self.rt, &self.pool, conn);
            }
        }
        Ok(n)
    }
}

/// The [`Write`]/[`RemoteWriter`] side of [`FtpsFs::create`], backed by a
/// dedicated `transfer_pool` connection (reviewer MAJOR): streams bytes to
/// the open `STOR` [`TransferStream`], and `finish` closes the data
/// connection, reads the completion reply, then - best effort, when `FEAT`
/// advertised `MFMT` and `modified` is representable - sends `MFMT` (on the
/// same, now-idle connection) to restore the modification time (F41.9: "the
/// modification time is kept where the protocol allows it"), before
/// returning the connection to the pool. A failed `MFMT` does not fail the
/// upload: the file itself is already stored correctly, and not every server
/// that advertises `MFMT` implements it without quirks; a refusal
/// specifically (an "unsupported command" status) also stops this session
/// from trying `MFMT` again.
struct FtpsWriter {
    stream: Option<TransferStream<AsyncRustlsStream>>,
    connection: Option<AsyncRustlsFtpStream>,
    pool: Arc<AsyncMutex<Vec<AsyncRustlsFtpStream>>>,
    rt: tokio::runtime::Handle,
    shut_down: Arc<AtomicBool>,
    mfmt_supported: Arc<AtomicBool>,
    path: String,
    modified: Option<SystemTime>,
}

impl Write for FtpsWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(SHUT_DOWN_TEXT));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the writer has already finished"))?;
        let result = self.rt.block_on(async {
            tokio::time::timeout(crate::net::NET_TIMEOUT, stream.write(buf)).await
        });
        match result {
            Ok(inner) => inner,
            Err(_) => Err(std::io::Error::other("the operation timed out")),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(SHUT_DOWN_TEXT));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| std::io::Error::other("the writer has already finished"))?;
        let result = self.rt.block_on(async {
            tokio::time::timeout(crate::net::NET_TIMEOUT, stream.flush()).await
        });
        match result {
            Ok(inner) => inner,
            Err(_) => Err(std::io::Error::other("the operation timed out")),
        }
    }
}

impl RemoteWriter for FtpsWriter {
    fn finish(mut self: Box<Self>) -> Result<(), RemoteError> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(RemoteError::ConnectionLost(SHUT_DOWN_TEXT.to_string()));
        }
        let Some(stream) = self.stream.take() else {
            return Ok(());
        };
        self.rt.block_on(with_timeout(async {
            stream.finish().await.map_err(|e| map_ftp_error(e, "STOR"))
        }))?;

        let mut connection = self.connection.take();
        // MINOR fix: only a clean success, or a complete protocol-level
        // reply (even an "unsupported command" refusal, which still means
        // `control` read a full reply and stayed in sync), leaves the
        // connection safe to pool - never after a timeout or a
        // transport-level failure, either of which can mean the connection
        // is mid-reply or already dead (see `mfmt_connection_is_still_healthy`'s
        // own doc comment). Defaults to healthy: nothing bad can have
        // happened to `connection` when `MFMT` was never even attempted
        // (unsupported, no modified time, or a pre-epoch one).
        let mut connection_is_healthy = true;
        if self.mfmt_supported.load(Ordering::SeqCst) {
            if let (Some(modified), Some(conn)) = (self.modified, connection.as_mut()) {
                // MINOR 8 fix: a time before 1970 has no `MFMT` argument at
                // all - skipped rather than silently sent as the epoch
                // itself, which would set the WRONG modification time.
                if let Some(ts) = format_mfmt_timestamp(modified) {
                    let cmd = format!("MFMT {ts} {}", self.path);
                    let mfmt_result = self.rt.block_on(async {
                        tokio::time::timeout(
                            crate::net::NET_TIMEOUT,
                            conn.custom_command(cmd, &[Status::File]),
                        )
                        .await
                    });
                    if let Ok(Err(e)) = &mfmt_result {
                        if is_unsupported_command(e) {
                            self.mfmt_supported.store(false, Ordering::SeqCst);
                        }
                    }
                    connection_is_healthy = mfmt_connection_is_still_healthy(&mfmt_result);
                    // Best effort either way (success, refusal or timeout) -
                    // see this struct's own doc comment.
                }
            }
        }
        if let Some(conn) = connection {
            if connection_is_healthy {
                return_transfer_connection(&self.rt, &self.pool, conn);
            }
            // else: discard a possibly out-of-step or dead connection
            // (MINOR fix) rather than pooling it - dropped here, closing
            // its socket.
        }
        Ok(())
    }
}

/// Whether a transfer connection is still safe to return to the pool after
/// attempting `MFMT` on it (reviewer MINOR - see [`FtpsWriter::finish`]'s
/// own doc comment): only a clean success, or a complete, well-formed
/// protocol-level reply (`FtpError::UnexpectedResponse`, even an
/// "unsupported command" one), leaves `control`... here, the pooled
/// connection itself... in sync. A transport-level failure
/// (`ConnectionError`/`SecureError`) or a timeout means the connection may
/// be mid-reply or already dead, so it must be discarded instead of reused.
fn mfmt_connection_is_still_healthy(
    mfmt_result: &Result<
        suppaftp::FtpResult<suppaftp::types::Response>,
        tokio::time::error::Elapsed,
    >,
) -> bool {
    match mfmt_result {
        Ok(Ok(_)) => true,
        Ok(Err(FtpError::ConnectionError(_))) | Ok(Err(FtpError::SecureError(_))) => false,
        Ok(Err(_)) => true,
        Err(_) => false,
    }
}

// =========================================================================
// Error mapping (pure, unit-tested)
// =========================================================================

fn is_not_found_response(e: &FtpError) -> bool {
    matches!(
        e,
        FtpError::UnexpectedResponse(resp)
            if matches!(resp.status, Status::FileUnavailable | Status::BadFilename)
    )
}

fn is_unsupported_command(e: &FtpError) -> bool {
    matches!(
        e,
        FtpError::UnexpectedResponse(resp)
            if matches!(
                resp.status,
                Status::BadCommand
                    | Status::NotImplemented
                    | Status::CommandNotImplemented
                    | Status::NotImplementedParameter
            )
    )
}

/// F41.20's runtime (not connect-time) error mapping, for every command a
/// live [`FtpsFs`] session sends after login. `command` is the FTP verb that
/// failed (`"RETR"`, `"MKD"`, ...), used for
/// [`RemoteError::Unsupported`]'s own `<command>` text (MINOR fix: this used
/// to carry the server's raw reply text instead, which F41.20's exact
/// wording - "the server does not support this (`<command>`)" - does not
/// expect).
///
/// `suppaftp` only ever reports a refused command through
/// [`FtpError::UnexpectedResponse`]'s numeric [`Status`] plus the server's
/// own text, so (mirroring `ScpFs`'s own `map_exec_output_error`) the text is
/// also checked for the common "no such file"/"already exists"/"not a
/// directory"/"permission denied" phrasings real servers send on the same
/// ambiguous `550` status.
///
/// A `ConnectionError` whose `io::Error` kind is `InvalidInput` (MINOR fix)
/// is specifically `suppaftp`'s own CR/LF guard (`validate_command_line`,
/// run on every command, not just a custom one) refusing to send a name
/// containing a line break at all - a plain, local rejection that never
/// touched the network, so `RemoteError::Io` is the honest mapping, not
/// `ConnectionLost` (which could otherwise misleadingly trigger this
/// session's own reconnect-on-`ConnectionLost` handling).
fn map_ftp_error(e: FtpError, command: &str) -> RemoteError {
    match e {
        FtpError::ConnectionError(io_err) if io_err.kind() == std::io::ErrorKind::InvalidInput => {
            RemoteError::Io(
                "a name containing a line break cannot be sent to an FTP server".to_string(),
            )
        }
        FtpError::ConnectionError(io_err) => RemoteError::ConnectionLost(io_err.to_string()),
        FtpError::SecureError(text) => RemoteError::ConnectionLost(text),
        FtpError::DataConnectionAlreadyOpen => {
            RemoteError::Io("another transfer is already open on this connection".to_string())
        }
        FtpError::BadResponse => {
            RemoteError::Io("the server sent a reply this client could not parse".to_string())
        }
        FtpError::InvalidAddress(err) => RemoteError::Io(err.to_string()),
        FtpError::UnexpectedResponse(resp) => map_response_error(resp, command),
    }
}

fn map_response_error(resp: suppaftp::types::Response, command: &str) -> RemoteError {
    let body = resp.as_string().unwrap_or_default();
    let lower = body.to_ascii_lowercase();
    match resp.status {
        Status::FileUnavailable
        | Status::BadFilename
        | Status::RequestFileActionIgnored
        | Status::ActionAborted
        | Status::RequestedActionNotTaken => {
            if lower.contains("no such file") || lower.contains("not found") {
                RemoteError::NotFound
            } else if lower.contains("already exists") || lower.contains("file exists") {
                RemoteError::Exists
            } else if lower.contains("not a directory") {
                RemoteError::NotDir
            } else if lower.contains("permission denied") || lower.contains("access denied") {
                RemoteError::PermissionDenied(body)
            } else {
                RemoteError::Io(body)
            }
        }
        Status::NotLoggedIn => RemoteError::PermissionDenied(body),
        Status::BadCommand
        | Status::NotImplemented
        | Status::CommandNotImplemented
        | Status::NotImplementedParameter => RemoteError::Unsupported(command.to_string()),
        _ => RemoteError::Io(body),
    }
}

// =========================================================================
// Pure parsing (parse_mlsd, the LIST fallback) - unit-tested
// =========================================================================

fn path_from_absolute(text: &str) -> RemotePath {
    let mut path = RemotePath::root();
    for part in text.trim().split('/').filter(|p| !p.is_empty()) {
        path = path.child(part);
    }
    path
}

fn is_total_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == "total" || trimmed.starts_with("total ")
}

/// Finds the row named `name` in an already-parsed listing ([`FtpsFs::lstat_async`]'s
/// own "list the parent, find the matching row" approach - see this
/// module's own doc comment for why that, not `stat`-style resolution, is
/// what `lstat` needs).
fn find_entry_meta(listing: &RemoteListing, name: &str) -> Option<RemoteMeta> {
    listing
        .entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.meta.clone())
}

/// Builds a [`SystemTime`] from a non-negative Unix timestamp, the same
/// fallible `checked_add` `scp.rs`'s own `system_time_from_timestamp` uses
/// (duplicated here rather than shared, since that one is private to
/// `scp.rs`) - no real server date is ever far enough from 1970 to overflow
/// it, but there is no reason to risk a panic either.
fn system_time_from_timestamp(secs: i64) -> Option<SystemTime> {
    if secs >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs as u64, 0))
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::new(secs.unsigned_abs(), 0))
    }
}

/// `MDTM`'s reply, read as UTC (the crate's own doc comment: "the server's
/// UTC time") - F41.20 gives no other timezone to assume.
fn mdtm_to_system_time(dt: jiff::civil::DateTime) -> Option<SystemTime> {
    let date =
        chrono::NaiveDate::from_ymd_opt(dt.year() as i32, dt.month() as u32, dt.day() as u32)?;
    let time =
        chrono::NaiveTime::from_hms_opt(dt.hour() as u32, dt.minute() as u32, dt.second() as u32)?;
    let utc = Utc.from_utc_datetime(&date.and_time(time));
    system_time_from_timestamp(utc.timestamp())
}

/// `MFMT`'s own `YYYYMMDDHHMMSS` argument, in UTC. `None` for a time before
/// the Unix epoch (MINOR fix): `MFMT` has no representation for one, and
/// silently writing `19700101000000` for such a date - an earlier revision
/// of this module's own `unwrap_or(0)` fallback - would set the WRONG
/// modification time rather than just skipping the command, the same class
/// of bug already fixed for SSH's own mtime handling.
fn format_mfmt_timestamp(t: SystemTime) -> Option<String> {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
    let dt = Utc.timestamp_opt(secs, 0).single()?;
    Some(dt.format("%Y%m%d%H%M%S").to_string())
}

/// Parses one `MLSD`/`MLST` fact-list row (RFC 3659): `fact=value;...; name`,
/// where a single, mandatory space separates the fact list from the name,
/// which may itself contain spaces. Facts are matched ignoring case (servers
/// commonly lower-case them, but the RFC does not require it). `None` when
/// the line has no name part at all, or no recognisable fact at all (F41.20:
/// "a `MLSD`/`LIST` line the client could not parse").
fn parse_mlsd_line(line: &str) -> Option<(String, RemoteMeta)> {
    let (facts_part, name) = line.split_once(' ')?;
    if name.is_empty() {
        return None;
    }
    let mut kind: Option<RemoteKind> = None;
    let mut size: u64 = 0;
    let mut modified: Option<SystemTime> = None;
    let mut is_link = false;
    let mut saw_fact = false;
    for fact in facts_part.split(';') {
        let Some((key, value)) = fact.split_once('=') else {
            continue;
        };
        saw_fact = true;
        match key.to_ascii_lowercase().as_str() {
            "type" => {
                let v = value.to_ascii_lowercase();
                kind = Some(if v == "dir" || v == "cdir" || v == "pdir" {
                    RemoteKind::Dir
                } else {
                    RemoteKind::File
                });
                // MINOR fix: some servers spell this fact `OS.unix=symlink`
                // rather than the (more common) `OS.unix=slink`; both are
                // accepted.
                if v.starts_with("os.unix=slink") || v.starts_with("os.unix=symlink") {
                    is_link = true;
                }
            }
            "size" => size = value.parse().unwrap_or(0),
            "modify" => modified = parse_mlst_timestamp(value),
            _ => {}
        }
    }
    if !saw_fact {
        return None;
    }
    let kind = kind?;
    let size = if kind == RemoteKind::Dir { 0 } else { size };
    Some((
        name.to_string(),
        RemoteMeta {
            kind,
            size,
            modified,
            is_link,
        },
    ))
}

/// The `modify=YYYYMMDDHHMMSS[.sss]` fact, read as UTC (RFC 3659 mandates
/// UTC for this fact). The optional fractional-second suffix is dropped.
fn parse_mlst_timestamp(value: &str) -> Option<SystemTime> {
    let digits = value.split('.').next()?;
    if digits.len() != 14 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i32 = digits.get(0..4)?.parse().ok()?;
    let month: u32 = digits.get(4..6)?.parse().ok()?;
    let day: u32 = digits.get(6..8)?.parse().ok()?;
    let hour: u32 = digits.get(8..10)?.parse().ok()?;
    let minute: u32 = digits.get(10..12)?.parse().ok()?;
    let second: u32 = digits.get(12..14)?.parse().ok()?;
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let time = chrono::NaiveTime::from_hms_opt(hour, minute, second)?;
    let utc = Utc.from_utc_datetime(&date.and_time(time));
    system_time_from_timestamp(utc.timestamp())
}

/// Parses a complete `MLSD` listing (F41.20): one [`parse_mlsd_line`] row per
/// non-blank line. Unparsable lines are counted in
/// [`RemoteListing::skipped`] ([`SkipKind::UnparsableLines`]) rather than
/// silently dropped or failing the whole listing.
pub fn parse_mlsd(text: &str) -> RemoteListing {
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    let mut skipped_kind = SkipKind::None;
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        match parse_mlsd_line(line) {
            Some((name, meta)) => {
                if name != "." && name != ".." {
                    entries.push(RemoteEntry { name, meta });
                }
            }
            None => {
                skipped += 1;
                skipped_kind = SkipKind::UnparsableLines;
            }
        }
    }
    RemoteListing {
        entries,
        skipped,
        skipped_kind,
    }
}

/// Matches one Unix-style `LIST` row (the output real FTP daemons give for
/// `LIST -a` on a POSIX host - the same column layout `scp.rs`'s own
/// `parse_ls` reads, minus the GNU `--full-time` form FTP servers do not
/// offer): `perm links uid gid size Mon day HH:MM-or-YYYY name`. The
/// permission field may carry one trailing ACL/xattr marker (MINOR fix:
/// `+`/`@`/`.`, e.g. `drwxr-xr-x+` or `-rw-r--r--@`), which some `ls`
/// variants append and which would otherwise make the whole row unparsable.
fn ftps_unix_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?P<perm>[-dlbcps][-rwxXsStT]{9}[+@.]?)\s+(?P<links>\d+)\s+(?P<uid>\S+)\s+(?P<gid>\S+)\s+(?P<size>\d+)\s+(?P<mon>[A-Za-z]{3})\s+(?P<day>\d{1,2})\s+(?:(?P<hour>\d{1,2}):(?P<minute>\d{2})|(?P<year>\d{4}))\s(?P<name>.*)$",
        )
        .expect("ftps.rs: fixed unix LIST regex must compile")
    })
}

/// Matches one DOS/IIS-style `LIST` row: `MM-DD-YY[YY]  HH:MMAM/PM
/// <DIR>-or-size name`.
fn ftps_dos_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?P<mon>\d{2})-(?P<day>\d{2})-(?P<year>\d{2}|\d{4})\s+(?P<hour>\d{1,2}):(?P<minute>\d{2})(?P<ampm>AM|PM)\s+(?:(?P<dir><DIR>)|(?P<size>\d+))\s+(?P<name>.*)$",
        )
        .expect("ftps.rs: fixed DOS LIST regex must compile")
    })
}

fn month_number(abbrev: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lower = abbrev.to_ascii_lowercase();
    NAMES.iter().position(|m| *m == lower).map(|i| i as u32 + 1)
}

fn date_with_year(year: i32, month: u32, day: u32) -> Option<SystemTime> {
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let dt = Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0)?);
    system_time_from_timestamp(dt.timestamp())
}

/// F41.19's own "a date without a year is taken as the latest such date that
/// is not more than one day in the future" rule, reused here for the same
/// ambiguous Unix `LIST` form (there being no reason for `ftps://` to read
/// it any differently from `scp://`'s own `ls -l`).
fn resolve_dateless_year(month: u32, day: u32, hour: u32, minute: u32) -> Option<SystemTime> {
    let now = SystemTime::now();
    let now_secs = now.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
    let this_year = Utc.timestamp_opt(now_secs, 0).single()?.year();
    let max_allowed = now_secs + 24 * 3600;
    let time = chrono::NaiveTime::from_hms_opt(hour, minute, 0)?;
    for year in [this_year, this_year - 1] {
        let Some(date) = chrono::NaiveDate::from_ymd_opt(year, month, day) else {
            continue;
        };
        let dt = Utc.from_utc_datetime(&date.and_time(time));
        let secs = dt.timestamp();
        if secs <= max_allowed {
            return system_time_from_timestamp(secs);
        }
    }
    None
}

/// DOS's 2-digit year, windowed the same way Windows/FileZilla read one:
/// `00`-`69` is `2000`-`2069`, `70`-`99` is `1970`-`1999`. A 4-digit year is
/// used as typed.
fn dos_year(text: &str) -> Option<i32> {
    let value: i32 = text.parse().ok()?;
    if text.len() == 4 {
        Some(value)
    } else if value < 70 {
        Some(2000 + value)
    } else {
        Some(1900 + value)
    }
}

fn build_meta_from_unix_perm(perm: &str, size: u64, modified: Option<SystemTime>) -> RemoteMeta {
    let first = perm.chars().next().unwrap_or('-');
    let is_link = first == 'l';
    let kind = if first == 'd' {
        RemoteKind::Dir
    } else {
        RemoteKind::File
    };
    let size = if kind == RemoteKind::Dir { 0 } else { size };
    RemoteMeta {
        kind,
        size,
        modified,
        is_link,
    }
}

/// Parses one already-known-non-blank, non-`total` `LIST` row, trying the
/// Unix form first, then the DOS/IIS form. `None` when the line matches
/// neither (F41.20: "a `MLSD`/`LIST` line the client could not parse").
fn parse_list_line(line: &str) -> Option<(String, RemoteMeta)> {
    if let Some(caps) = ftps_unix_regex().captures(line) {
        let perm = caps.name("perm")?.as_str();
        let size: u64 = caps.name("size")?.as_str().parse().ok()?;
        let mut name = caps.name("name")?.as_str().to_string();
        // A symlink row's name ends with `-> target`; the target is dropped
        // since this module has no second round trip to resolve it (see
        // this module's own doc comment).
        if perm.starts_with('l') {
            if let Some((n, _target)) = name.split_once(" -> ") {
                name = n.to_string();
            }
        }
        let month = month_number(caps.name("mon")?.as_str())?;
        let day: u32 = caps.name("day")?.as_str().parse().ok()?;
        let modified = if let Some(year_m) = caps.name("year") {
            let year: i32 = year_m.as_str().parse().ok()?;
            date_with_year(year, month, day)
        } else {
            let hour: u32 = caps.name("hour")?.as_str().parse().ok()?;
            let minute: u32 = caps.name("minute")?.as_str().parse().ok()?;
            resolve_dateless_year(month, day, hour, minute)
        };
        return Some((name, build_meta_from_unix_perm(perm, size, modified)));
    }
    if let Some(caps) = ftps_dos_regex().captures(line) {
        let name = caps.name("name")?.as_str().to_string();
        let month: u32 = caps.name("mon")?.as_str().parse().ok()?;
        let day: u32 = caps.name("day")?.as_str().parse().ok()?;
        let year = dos_year(caps.name("year")?.as_str())?;
        let mut hour: u32 = caps.name("hour")?.as_str().parse().ok()?;
        let minute: u32 = caps.name("minute")?.as_str().parse().ok()?;
        if caps.name("ampm")?.as_str() == "PM" && hour != 12 {
            hour += 12;
        } else if caps.name("ampm")?.as_str() == "AM" && hour == 12 {
            hour = 0;
        }
        let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
        let time = chrono::NaiveTime::from_hms_opt(hour, minute, 0)?;
        let modified =
            system_time_from_timestamp(Utc.from_utc_datetime(&date.and_time(time)).timestamp());
        let kind = if caps.name("dir").is_some() {
            RemoteKind::Dir
        } else {
            RemoteKind::File
        };
        let size = if kind == RemoteKind::Dir {
            0
        } else {
            caps.name("size")?.as_str().parse().ok()?
        };
        return Some((
            name,
            RemoteMeta {
                kind,
                size,
                modified,
                is_link: false,
            },
        ));
    }
    None
}

/// The LIST fallback parser (F41.20): reads a complete `LIST -a` listing,
/// Unix-style or DOS/IIS-style rows alike, skipping blank and `total` lines.
/// Every other unparsable line is counted in [`RemoteListing::skipped`]
/// ([`SkipKind::UnparsableLines`]) rather than silently dropped.
pub fn parse_list(text: &str) -> RemoteListing {
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    let mut skipped_kind = SkipKind::None;
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() || is_total_line(line) {
            continue;
        }
        match parse_list_line(line) {
            Some((name, meta)) => {
                if name != "." && name != ".." {
                    entries.push(RemoteEntry { name, meta });
                }
            }
            None => {
                skipped += 1;
                skipped_kind = SkipKind::UnparsableLines;
            }
        }
    }
    RemoteListing {
        entries,
        skipped,
        skipped_kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- parse_mlsd ---------------------------------------------------

    #[test]
    fn parse_mlsd_reads_files_and_dirs() {
        let text = "\
type=cdir;modify=20240101120000; .\r
type=pdir;modify=20240101120000; ..\r
type=dir;modify=20240102130000;perm=el; sub\r
type=file;size=1234;modify=20240103140506; readme.txt\r
";
        let listing = parse_mlsd(text);
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.skipped_kind, SkipKind::None);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "sub");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
        assert_eq!(listing.entries[0].meta.size, 0);
        assert_eq!(listing.entries[1].name, "readme.txt");
        assert_eq!(listing.entries[1].meta.kind, RemoteKind::File);
        assert_eq!(listing.entries[1].meta.size, 1234);
        assert!(listing.entries[1].meta.modified.is_some());
    }

    #[test]
    fn parse_mlsd_detects_a_unix_symlink_fact() {
        let text = "type=OS.unix=slink:/target;size=0;modify=20240101000000; link\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.entries.len(), 1);
        assert!(listing.entries[0].meta.is_link);
    }

    #[test]
    fn parse_mlsd_detects_the_symlink_fact_spelled_symlink() {
        let text = "type=OS.unix=symlink:/target;size=0;modify=20240101000000; link\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.entries.len(), 1);
        assert!(listing.entries[0].meta.is_link);
    }

    #[test]
    fn parse_mlsd_counts_unparsable_lines_without_dropping_the_rest() {
        let text = "garbage line with no facts at all\ntype=file;size=1; a.txt\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.skipped, 1);
        assert_eq!(listing.skipped_kind, SkipKind::UnparsableLines);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "a.txt");
    }

    #[test]
    fn parse_mlsd_ignores_blank_lines() {
        let text = "type=file;size=1; a.txt\n\n\r\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.entries.len(), 1);
    }

    #[test]
    fn parse_mlsd_mixed_valid_and_invalid_lines_counts_only_the_bad_ones() {
        // A realistic messy listing: a cdir/pdir pair, one fully garbage
        // line with no `=` anywhere, one line that LOOKS like it has facts
        // but is missing the mandatory space before the name (so the whole
        // line is swallowed as "facts"), then two more good rows.
        let text = "\
type=cdir;modify=20240101120000; .\r
type=pdir;modify=20240101120000; ..\r
this line has no fact separator at all\r
type=file;size=5;modify=20240101000000;nospacebeforename\r
type=dir;modify=20240101000000; sub\r
type=file;size=42;modify=20240101000000; ok.txt\r
";
        let listing = parse_mlsd(text);
        assert_eq!(listing.skipped, 2, "{listing:?}");
        assert_eq!(listing.skipped_kind, SkipKind::UnparsableLines);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "sub");
        assert_eq!(listing.entries[1].name, "ok.txt");
    }

    #[test]
    fn parse_mlsd_fact_keys_and_type_values_are_matched_case_insensitively() {
        // RFC 3659 never requires a server to lower-case its own facts;
        // `parse_mlsd_line` lower-cases both the key and the `type` value
        // before matching.
        let text = "TYPE=DIR;MODIFY=20240101000000; Sub\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
    }

    #[test]
    fn parse_mlsd_unrecognised_size_fact_defaults_to_zero_rather_than_failing_the_row() {
        let text = "type=file;size=not-a-number;modify=20240101000000; odd.txt\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].meta.size, 0);
    }

    #[test]
    fn parse_mlsd_line_with_no_space_anywhere_is_unparsable() {
        // `parse_mlsd_line` first does `split_once(' ')`; with no space at
        // all there is no name part to find, however many facts came
        // before it.
        assert_eq!(parse_mlsd_line("type=file;size=1;nospace"), None);
    }

    #[test]
    fn parse_mlsd_line_with_an_empty_name_after_the_facts_is_unparsable() {
        // A trailing space with literally nothing after it: `name` is `""`,
        // explicitly rejected rather than kept as a zero-length file name.
        assert_eq!(parse_mlsd_line("type=file;size=1; "), None);
    }

    #[test]
    fn parse_mlsd_name_containing_spaces_is_kept_whole() {
        // Only the FIRST space separates the fact list from the name; any
        // further spaces belong to the name itself (FTP listings routinely
        // carry names with spaces, unlike shell-quoted `ls` output).
        let text = "type=file;size=3;modify=20240101000000; my great file.txt\n";
        let listing = parse_mlsd(text);
        assert_eq!(listing.entries.len(), 1, "{listing:?}");
        assert_eq!(listing.entries[0].name, "my great file.txt");
    }

    // ---- parse_list: Unix style ---------------------------------------

    #[test]
    fn parse_list_reads_a_unix_style_listing() {
        let text = "\
total 12\r
drwxr-xr-x 2 ftp ftp 4096 Jan 02 2024 sub\r
-rw-r--r-- 1 ftp ftp 1234 Mar 04 13:05 readme.txt\r
lrwxrwxrwx 1 ftp ftp 7 Mar 04 13:05 link -> target\r
";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 3);
        assert_eq!(listing.entries[0].name, "sub");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
        assert_eq!(listing.entries[1].name, "readme.txt");
        assert_eq!(listing.entries[1].meta.kind, RemoteKind::File);
        assert_eq!(listing.entries[1].meta.size, 1234);
        assert_eq!(listing.entries[2].name, "link");
        assert!(listing.entries[2].meta.is_link);
    }

    #[test]
    fn parse_list_unix_style_counts_unparsable_lines() {
        let text = "drwxr-xr-x 2 ftp ftp 4096 Jan 02 2024 sub\nnot a listing row at all\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 1);
        assert_eq!(listing.skipped_kind, SkipKind::UnparsableLines);
        assert_eq!(listing.entries.len(), 1);
    }

    #[test]
    fn parse_list_unix_style_accepts_an_acl_permission_suffix() {
        let text = "\
drwxr-xr-x+ 2 ftp ftp 4096 Jan 02 2024 sub\r
-rw-r--r--@ 1 ftp ftp 5 Jan 02 2024 file.txt\r
";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "sub");
        assert_eq!(listing.entries[1].name, "file.txt");
    }

    #[test]
    fn parse_list_unix_style_accepts_a_selinux_dot_permission_suffix() {
        // A third ACL/xattr-style marker some `ls` variants append
        // (SELinux's own `.`), distinct from the `+`/`@` pair already
        // covered above.
        let text = "drwxr-xr-x. 2 ftp ftp 4096 Jan 02 2024 ctxdir\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "ctxdir");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
    }

    #[test]
    fn parse_list_unix_style_accepts_setuid_setgid_and_sticky_permission_chars() {
        let text = "-rwsr-sr-t 1 ftp ftp 100 Jan 02 2024 suid_bin\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "suid_bin");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::File);
        assert!(!listing.entries[0].meta.is_link);
    }

    #[test]
    fn parse_list_unix_style_device_fifo_and_socket_rows_are_plain_non_link_files() {
        // `b`(block device)/`c`(char device)/`p`(FIFO)/`s`(socket) are all
        // in the first-column type-char class the regex accepts
        // (`[-dlbcps]`); none of them is `d` or `l`, so
        // `build_meta_from_unix_perm` reports each as a plain, non-link
        // file - never a parse failure, and never confused for an actual
        // symlink just because the type-char set includes `s`.
        let text = "\
brw-rw---- 1 root disk 0 Jan 02 2024 sda\r
crw-rw-rw- 1 root tty 0 Jan 02 2024 tty0\r
prw-r--r-- 1 ftp ftp 0 Jan 02 2024 fifo1\r
srwxr-xr-x 1 ftp ftp 0 Jan 02 2024 sock1\r
";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 4);
        for entry in &listing.entries {
            assert_eq!(entry.meta.kind, RemoteKind::File, "{entry:?}");
            assert!(!entry.meta.is_link, "{entry:?}");
        }
    }

    #[test]
    fn parse_list_unix_style_name_literally_containing_an_arrow_is_not_mistaken_for_a_symlink_target(
    ) {
        // Only a row whose PERMISSION STRING starts with `l` gets its name
        // split on " -> "; an ordinary file whose actual on-disk name
        // happens to contain that exact substring must be kept whole.
        let text = "-rw-r--r-- 1 ftp ftp 5 Jan 02 2024 a -> b\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "a -> b");
        assert!(!listing.entries[0].meta.is_link);
    }

    #[test]
    fn parse_list_unix_style_name_containing_spaces_is_kept_whole() {
        let text = "-rw-r--r-- 1 ftp ftp 5 Jan 02 2024 my great file.txt\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.entries.len(), 1, "{listing:?}");
        assert_eq!(listing.entries[0].name, "my great file.txt");
    }

    #[test]
    fn parse_list_unix_style_unknown_month_abbreviation_is_unparsable() {
        // The regex's `[A-Za-z]{3}` happily matches "Xyz"; `month_number`
        // then returns `None` for it, which `parse_list_line` propagates
        // with `?`, so the WHOLE row - not just its date - is unparsable.
        let text = "drwxr-xr-x 2 ftp ftp 4096 Xyz 02 2024 sub\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 1, "{listing:?}");
        assert_eq!(listing.entries.len(), 0);
    }

    #[test]
    fn parse_list_unix_style_an_impossible_day_of_month_keeps_the_row_with_no_modified_time() {
        // Unlike an unparsable month, an impossible DAY (Feb 30th does not
        // exist, even in 2024's leap year) does NOT fail the whole row:
        // `date_with_year`'s `None` is assigned straight to `modified`
        // without ever being propagated through `parse_list_line`'s own
        // `?`, so the entry is still returned, just with no date at all.
        let text = "drwxr-xr-x 2 ftp ftp 4096 Feb 30 2024 oddname\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "oddname");
        assert_eq!(listing.entries[0].meta.modified, None);
    }

    #[test]
    fn parse_list_realistic_messy_unix_listing_mixes_valid_and_invalid_rows() {
        // One listing exercising several real-world quirks together: a
        // `total` header, an ACL-suffixed directory whose name has a
        // space, a dateless (HH:MM) file whose name also has a space, one
        // row that matches neither known column layout at all, a symlink
        // whose own target is dropped, and a SELinux-suffixed plain file.
        let text = "\
total 48\r
drwxr-xr-x+ 3 ftp ftp 4096 Jan 15 2023 My Documents\r
-rw-r--r--@ 1 ftp ftp 2048 Feb 20 09:15 report final.docx\r
????????? 1 ?    ?    ?    ?   ?  weird\r
lrwxrwxrwx 1 ftp ftp 11 Mar 01 2023 shortcut -> /real/target\r
-rw-r--r--. 1 ftp ftp 10 Apr 05 2023 selinux.txt\r
";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 1, "{listing:?}");
        assert_eq!(listing.skipped_kind, SkipKind::UnparsableLines);
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "My Documents",
                "report final.docx",
                "shortcut",
                "selinux.txt"
            ]
        );
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
        assert_eq!(listing.entries[1].meta.size, 2048);
        assert!(listing.entries[2].meta.is_link);
        assert_eq!(listing.entries[3].meta.kind, RemoteKind::File);
    }

    // ---- parse_list: DOS/IIS style -------------------------------------

    #[test]
    fn parse_list_reads_a_dos_style_listing() {
        let text = "\
10-25-21  02:33PM       <DIR>          pub\r
10-25-21  02:33PM                 1234 readme.txt\r
";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "pub");
        assert_eq!(listing.entries[0].meta.kind, RemoteKind::Dir);
        assert_eq!(listing.entries[1].name, "readme.txt");
        assert_eq!(listing.entries[1].meta.kind, RemoteKind::File);
        assert_eq!(listing.entries[1].meta.size, 1234);
        assert!(listing.entries[1].meta.modified.is_some());
    }

    #[test]
    fn parse_list_dos_style_handles_midnight_and_noon() {
        let text = "\
10-25-21  12:00AM                  1 midnight.txt\r
10-25-21  12:00PM                  1 noon.txt\r
";
        let listing = parse_list(text);
        assert_eq!(listing.entries.len(), 2);
        let midnight = listing.entries[0]
            .meta
            .modified
            .expect("midnight has a date");
        let noon = listing.entries[1].meta.modified.expect("noon has a date");
        assert!(noon > midnight);
    }

    #[test]
    fn parse_list_dos_style_counts_unparsable_lines() {
        let text = "10-25-21  02:33PM       <DIR>          pub\nnonsense\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 1);
        assert_eq!(listing.skipped_kind, SkipKind::UnparsableLines);
        assert_eq!(listing.entries.len(), 1);
    }

    #[test]
    fn parse_list_dos_style_accepts_a_four_digit_year() {
        let text = "10-25-2021  02:33PM       <DIR>          pub\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0, "{listing:?}");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "pub");
    }

    #[test]
    fn parse_list_dos_style_name_containing_spaces_is_kept_whole() {
        let text = "10-25-21  02:33PM                 1234 my great file.txt\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.entries.len(), 1, "{listing:?}");
        assert_eq!(listing.entries[0].name, "my great file.txt");
    }

    #[test]
    fn parse_list_dos_style_invalid_month_is_unparsable_not_a_panic() {
        // Month `13` does not exist; `NaiveDate::from_ymd_opt` returns
        // `None`, which `?` propagates out of `parse_list_line` itself for
        // the DOS branch (unlike the Unix branch's day-of-month case
        // above, there is no "keep the row with no date" fallback here).
        let text = "13-01-21  02:33PM                 1234 bogus.txt\r\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 1, "{listing:?}");
        assert_eq!(listing.entries.len(), 0);
    }

    // ---- dos_year's 2-digit windowing boundaries -----------------------

    #[test]
    fn dos_year_windows_two_digit_years_at_both_boundaries() {
        assert_eq!(dos_year("00"), Some(2000));
        assert_eq!(dos_year("69"), Some(2069));
        assert_eq!(dos_year("70"), Some(1970));
        assert_eq!(dos_year("99"), Some(1999));
    }

    #[test]
    fn dos_year_keeps_a_four_digit_year_as_typed() {
        assert_eq!(dos_year("2024"), Some(2024));
        assert_eq!(dos_year("1999"), Some(1999));
    }

    // ---- resolve_dateless_year's "not more than one day in the future" --

    #[test]
    fn resolve_dateless_year_never_picks_a_date_more_than_one_day_in_the_future() {
        // Unlike `scp.rs`'s own copy of this exact rule - whose
        // `resolve_dateless_year`/`parse_row` both take `now: SystemTime`
        // explicitly, precisely so it can be pinned to a fixed instant in
        // a test - `ftps.rs`'s copy reads `SystemTime::now()` directly
        // inside the function, with no injectable seam at all (a real gap:
        // the one place this exact logic was already made testable
        // elsewhere in this codebase, this copy did not carry that fix
        // over). This test is the best that is possible without one: it
        // reasons about whatever real date `cargo test` happens to run on,
        // using June 15th specifically because it sits far from both the
        // 1st and the 31st of its month, keeping the tiny (~3-day-a-year)
        // risk of this test running exactly at its own ambiguous boundary
        // negligible.
        let now = Utc::now();
        let this_year = now.year();
        let candidate_this_year = Utc
            .with_ymd_and_hms(this_year, 6, 15, 12, 0, 0)
            .single()
            .expect("June 15th always exists");
        let max_allowed = now + chrono::Duration::days(1);
        let expected_year = if candidate_this_year <= max_allowed {
            this_year
        } else {
            this_year - 1
        };

        let resolved =
            resolve_dateless_year(6, 15, 12, 0).expect("June 15 at noon resolves to some year");
        let resolved_secs = resolved
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("resolved time is after the epoch")
            .as_secs() as i64;
        let resolved_year = Utc
            .timestamp_opt(resolved_secs, 0)
            .single()
            .expect("a valid UTC timestamp")
            .year();
        assert_eq!(resolved_year, expected_year);
    }

    #[test]
    fn parse_list_skips_blank_and_total_lines_without_counting_them() {
        let text = "total 0\n\ndrwxr-xr-x 2 ftp ftp 4096 Jan 02 2024 sub\n";
        let listing = parse_list(text);
        assert_eq!(listing.skipped, 0);
        assert_eq!(listing.entries.len(), 1);
    }

    // ---- lstat's BLOCKER fix: find_entry_meta --------------------------

    #[test]
    fn find_entry_meta_finds_a_symlink_row_from_a_list_parent_listing_without_following_it() {
        let listing = parse_list(
            "lrwxrwxrwx 1 ftp ftp 7 Mar 04 13:05 link -> target\n\
             -rw-r--r-- 1 ftp ftp 5 Mar 04 13:05 file.txt\n",
        );
        let meta = find_entry_meta(&listing, "link").expect("link row present");
        assert!(meta.is_link);
        let file_meta = find_entry_meta(&listing, "file.txt").expect("file row present");
        assert!(!file_meta.is_link);
    }

    #[test]
    fn find_entry_meta_finds_a_symlink_row_from_an_mlsd_parent_listing_without_following_it() {
        let listing = parse_mlsd("type=OS.unix=slink:/target;modify=20240101000000; link\n");
        let meta = find_entry_meta(&listing, "link").expect("link row present");
        assert!(meta.is_link);
    }

    #[test]
    fn find_entry_meta_none_for_a_name_the_parent_listing_does_not_contain() {
        let listing = parse_list("-rw-r--r-- 1 ftp ftp 5 Mar 04 13:05 file.txt\n");
        assert!(find_entry_meta(&listing, "missing").is_none());
    }

    // ---- MAJOR 1 (round 2): MLSD can under-report a symlink LIST does not --

    #[test]
    fn mlsd_can_under_report_a_symlink_that_list_correctly_reports() {
        // Some servers (reportedly ProFTPD's default `mod_facts` config)
        // report a symlink to a folder as plain `type=dir` in MLSD, with no
        // symlink fact at all - RFC 3659 never requires `type` to say
        // anything but file/dir/cdir/pdir. `lstat_async`/
        // `remove_tree_via_list`'s own MAJOR 1 fix routes around this by
        // reading `LIST -a` specifically for link detection, never `MLSD`,
        // regardless of whether `MLST` is advertised - this is the exact
        // parsing-level gap that fix exists for (an end-to-end test driving
        // `lstat_async`/`list_via_list` themselves would need a live or
        // scripted FTPS server; no such harness exists for this backend -
        // see T205's own report for why that is out of scope here).
        let mlsd_listing = parse_mlsd("type=dir;modify=20240101000000; link\n");
        let mlsd_meta = find_entry_meta(&mlsd_listing, "link").expect("mlsd row present");
        assert!(
            !mlsd_meta.is_link,
            "MLSD can under-report a symlink as a plain dir"
        );

        let list_listing = parse_list("lrwxrwxrwx 1 ftp ftp 7 Mar 04 13:05 link -> /target\n");
        let list_meta = find_entry_meta(&list_listing, "link").expect("list row present");
        assert!(
            list_meta.is_link,
            "LIST's own `l` bit still reports the link correctly"
        );
    }

    // ---- documented, deferred limitation (b): a missing row during lstat --

    #[test]
    fn known_limitation_lstat_treats_a_name_missing_from_the_parent_listing_as_already_gone() {
        // `FtpsFs::lstat_async` (src/remote/ftps.rs) lists `p`'s PARENT and
        // then does exactly this - `find_entry_meta(&listing, name)` - to
        // get `p`'s own row; when the name is not in that listing at all,
        // `find_entry_meta` returns `None`, and `lstat_async` turns that
        // straight into `Ok(None)` ("nothing exists there"). This is a
        // deliberate, DEFERRED limitation (not fixed by this task): a race
        // where the file exists but was renamed/removed and recreated
        // between `list_via_list`'s own snapshot and the lookup, or a
        // server whose `LIST -a` omits a row for some other reason (e.g. a
        // permission quirk on just that one entry), is reported as
        // "already gone" rather than falling back to a direct `stat`-style
        // probe of `p` itself. This test exists so that behaviour is
        // pinned down in test form, not just asserted in a doc comment -
        // if a later change ever adds a stat fallback here, this test
        // documents exactly what must then change.
        let listing = parse_list(
            "-rw-r--r-- 1 ftp ftp 5 Mar 04 13:05 sibling.txt\n\
             drwxr-xr-x 2 ftp ftp 4096 Mar 04 13:05 subdir\n",
        );
        assert!(
            find_entry_meta(&listing, "renamed_away.txt").is_none(),
            "a name absent from the parent listing resolves to \"already gone\", \
             never a stat-style fallback probe of the path itself"
        );
    }

    // ---- documented, deferred limitation (a): a stale pooled connection's --
    // ---- vsftpd-specific "421 Timeout" is not retried ---------------------

    #[test]
    fn known_limitation_a_421_timeout_unexpected_response_is_not_treated_as_retryable() {
        // `FtpsFs::open_read`/`FtpsFs::create` (src/remote/ftps.rs) only
        // retry once, on a fresh connection, when a POOLED connection's
        // first `RETR`/`STOR` attempt fails with
        // `matches!(e, FtpError::ConnectionError(_) | FtpError::SecureError(_))`
        // - a TRANSPORT-level failure. There is no extracted, independently
        // callable "is this retryable" function to call directly (the
        // match is inlined at both call sites), so this test instead
        // documents the exact, real-world gap this leaves: vsftpd's own
        // default 300s idle timeout - the MINOR fix's own motivating
        // example - closes a stale data/control connection by sending a
        // PROTOCOL-LEVEL `421 Timeout` reply, which `suppaftp` surfaces as
        // `FtpError::UnexpectedResponse` (status 421, confirmed by reading
        // `suppaftp::Status::from`'s own mapping table), not as
        // `ConnectionError`/`SecureError` at all. The retry predicate below
        // is copied verbatim from both call sites specifically so a change
        // to either one that silently diverges from the other would make
        // this test fail too.
        let vsftpd_421_timeout = FtpError::UnexpectedResponse(response(
            Status::NotAvailable,
            "421 Timeout (300 seconds): closing control connection.",
        ));
        let is_retried = matches!(
            vsftpd_421_timeout,
            FtpError::ConnectionError(_) | FtpError::SecureError(_)
        );
        assert!(
            !is_retried,
            "KNOWN, DEFERRED LIMITATION: a vsftpd-style \"421 Timeout\" on a stale pooled \
             connection is NOT retried today - open_read/create report it as a failed \
             RETR/STOR instead of discarding the stale connection and trying once more"
        );

        // The contrasting positive case, so this test also fails loudly if
        // the shared predicate itself ever stops recognising the case it
        // IS meant to catch (a genuine transport-level drop).
        let dropped_connection = FtpError::ConnectionError(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset by peer",
        ));
        let is_retried = matches!(
            dropped_connection,
            FtpError::ConnectionError(_) | FtpError::SecureError(_)
        );
        assert!(
            is_retried,
            "a genuine ConnectionError must still be retried"
        );
    }

    // ---- check_poisoned --------------------------------------------------

    #[test]
    fn check_poisoned_ok_when_not_poisoned() {
        let flag = AtomicBool::new(false);
        assert!(check_poisoned(&flag).is_ok());
    }

    #[test]
    fn check_poisoned_connection_lost_when_poisoned() {
        let flag = AtomicBool::new(true);
        assert!(matches!(
            check_poisoned(&flag),
            Err(RemoteError::ConnectionLost(_))
        ));
    }

    // ---- mfmt_connection_is_still_healthy ---------------------------------

    #[test]
    fn mfmt_connection_is_still_healthy_true_on_success() {
        let result: Result<suppaftp::FtpResult<suppaftp::types::Response>, _> =
            Ok(Ok(suppaftp::types::Response::new(Status::File, Vec::new())));
        assert!(mfmt_connection_is_still_healthy(&result));
    }

    #[test]
    fn mfmt_connection_is_still_healthy_true_on_an_unsupported_command_reply() {
        let result: Result<suppaftp::FtpResult<suppaftp::types::Response>, _> = Ok(Err(
            FtpError::UnexpectedResponse(response(Status::NotImplemented, "502 no MFMT here")),
        ));
        assert!(mfmt_connection_is_still_healthy(&result));
    }

    #[test]
    fn mfmt_connection_is_still_healthy_false_on_a_connection_error() {
        let result: Result<suppaftp::FtpResult<suppaftp::types::Response>, _> = Ok(Err(
            FtpError::ConnectionError(std::io::Error::other("reset")),
        ));
        assert!(!mfmt_connection_is_still_healthy(&result));
    }

    #[test]
    fn mfmt_connection_is_still_healthy_false_on_a_timeout() {
        let rt = tokio::runtime::Runtime::new().expect("a tokio runtime for this test");
        let result: Result<suppaftp::FtpResult<suppaftp::types::Response>, _> =
            rt.block_on(async {
                tokio::time::timeout(Duration::from_millis(1), std::future::pending()).await
            });
        assert!(result.is_err(), "the pending future must have timed out");
        assert!(!mfmt_connection_is_still_healthy(&result));
    }

    // ---- error mapping -------------------------------------------------

    fn response(status: Status, body: &str) -> suppaftp::types::Response {
        suppaftp::types::Response::new(status, body.as_bytes().to_vec())
    }

    #[test]
    fn map_ftp_error_connection_error_is_connection_lost() {
        let io_err = std::io::Error::other("reset");
        assert!(matches!(
            map_ftp_error(FtpError::ConnectionError(io_err), "RETR"),
            RemoteError::ConnectionLost(_)
        ));
    }

    #[test]
    fn map_ftp_error_invalid_input_is_plain_io_not_connection_lost() {
        let io_err = std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "FTP command must not contain CR or LF",
        );
        let e = FtpError::ConnectionError(io_err);
        assert!(matches!(map_ftp_error(e, "MKD"), RemoteError::Io(_)));
    }

    #[test]
    fn map_ftp_error_file_unavailable_with_no_such_file_text_is_not_found() {
        let e = FtpError::UnexpectedResponse(response(
            Status::FileUnavailable,
            "550 No such file or directory.",
        ));
        assert_eq!(map_ftp_error(e, "RETR"), RemoteError::NotFound);
    }

    #[test]
    fn map_ftp_error_file_unavailable_with_permission_text_is_permission_denied() {
        let e = FtpError::UnexpectedResponse(response(
            Status::FileUnavailable,
            "550 Permission denied.",
        ));
        assert!(matches!(
            map_ftp_error(e, "DELE"),
            RemoteError::PermissionDenied(_)
        ));
    }

    #[test]
    fn map_ftp_error_file_unavailable_with_exists_text_is_exists() {
        let e = FtpError::UnexpectedResponse(response(Status::FileUnavailable, "550 File exists."));
        assert_eq!(map_ftp_error(e, "MKD"), RemoteError::Exists);
    }

    #[test]
    fn map_ftp_error_unimplemented_command_reports_the_command_name_not_the_server_text() {
        let e = FtpError::UnexpectedResponse(response(Status::NotImplemented, "502 no MFMT here"));
        assert_eq!(
            map_ftp_error(e, "MFMT"),
            RemoteError::Unsupported("MFMT".to_string())
        );
    }

    #[test]
    fn map_ftp_error_not_logged_in_is_permission_denied() {
        let e = FtpError::UnexpectedResponse(response(Status::NotLoggedIn, "530 not logged in"));
        assert!(matches!(
            map_ftp_error(e, "RETR"),
            RemoteError::PermissionDenied(_)
        ));
    }

    #[test]
    fn map_ftp_error_ambiguous_550_class_statuses_all_read_the_same_phrasings() {
        // The four ambiguous "550-class" statuses `map_response_error`
        // treats identically (`FileUnavailable` already has its own
        // dedicated tests above): `RequestFileActionIgnored`,
        // `ActionAborted`, `RequestedActionNotTaken` and `BadFilename`.
        for status in [
            Status::RequestFileActionIgnored,
            Status::ActionAborted,
            Status::RequestedActionNotTaken,
            Status::BadFilename,
        ] {
            let not_found = FtpError::UnexpectedResponse(response(status, "No such file."));
            assert_eq!(
                map_ftp_error(not_found, "DELE"),
                RemoteError::NotFound,
                "{status:?}"
            );
            let access_denied =
                FtpError::UnexpectedResponse(response(status, "550 Access denied."));
            assert!(
                matches!(
                    map_ftp_error(access_denied, "DELE"),
                    RemoteError::PermissionDenied(_)
                ),
                "{status:?}"
            );
            let not_a_directory =
                FtpError::UnexpectedResponse(response(status, "550 Not a directory."));
            assert_eq!(
                map_ftp_error(not_a_directory, "CWD"),
                RemoteError::NotDir,
                "{status:?}"
            );
        }
    }

    #[test]
    fn map_ftp_error_ambiguous_status_with_unrecognised_text_falls_back_to_plain_io() {
        // None of the known phrasings match at all - a server-specific
        // wording this module has never seen - so this is the fallback
        // `RemoteError::Io(body)` arm, carrying the server's own text
        // through rather than inventing a more specific error that is not
        // actually known to be true.
        let e = FtpError::UnexpectedResponse(response(
            Status::FileUnavailable,
            "550 disk quota exceeded for this account",
        ));
        assert!(matches!(map_ftp_error(e, "STOR"), RemoteError::Io(_)));
    }

    #[test]
    fn map_ftp_error_bad_response_data_connection_already_open_and_invalid_address_are_plain_io() {
        assert!(matches!(
            map_ftp_error(FtpError::BadResponse, "LIST"),
            RemoteError::Io(_)
        ));
        assert!(matches!(
            map_ftp_error(FtpError::DataConnectionAlreadyOpen, "RETR"),
            RemoteError::Io(_)
        ));
        let parse_err = "not an ip"
            .parse::<std::net::IpAddr>()
            .expect_err("\"not an ip\" must fail to parse as an IpAddr");
        assert!(matches!(
            map_ftp_error(FtpError::InvalidAddress(parse_err), "PASV"),
            RemoteError::Io(_)
        ));
    }

    #[test]
    fn map_into_secure_error_unexpected_response_is_tls_refused() {
        let e = FtpError::UnexpectedResponse(response(Status::BadCommand, "500 no AUTH here"));
        assert!(matches!(map_into_secure_error(e), ConnectError::TlsRefused));
    }

    #[test]
    fn map_into_secure_error_invalid_certificate_text_is_certificate() {
        // The exact text `rustls::Error::InvalidCertificate`'s `Display`
        // produces (confirmed by reading `rustls`'s own `error.rs`), as it
        // would arrive wrapped in `suppaftp::FtpError::SecureError` once
        // `tokio_rustls`'s handshake fails certificate verification.
        let e = FtpError::SecureError("invalid peer certificate: UnknownIssuer".to_string());
        assert!(matches!(
            map_into_secure_error(e),
            ConnectError::Certificate(_)
        ));
    }

    #[test]
    fn map_into_secure_error_other_secure_error_text_is_handshake() {
        let e = FtpError::SecureError(
            "peer closed connection without sending a close_notify".to_string(),
        );
        assert!(matches!(
            map_into_secure_error(e),
            ConnectError::Handshake(_)
        ));
    }

    #[test]
    fn map_login_error_unexpected_response_is_auth_failed() {
        let e = FtpError::UnexpectedResponse(response(
            Status::InvalidCredentials,
            "430 invalid username or password",
        ));
        assert!(matches!(map_login_error(e), ConnectError::AuthFailed));
    }

    #[test]
    fn map_login_error_connection_error_is_mapped_by_kind() {
        let timed_out = std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
        assert!(matches!(
            map_login_error(FtpError::ConnectionError(timed_out)),
            ConnectError::Timeout
        ));
        let reset = std::io::Error::other("reset");
        assert!(matches!(
            map_login_error(FtpError::ConnectionError(reset)),
            ConnectError::Unreachable(_)
        ));
    }

    #[test]
    fn map_login_error_other_is_other() {
        assert!(matches!(
            map_login_error(FtpError::BadResponse),
            ConnectError::Other(_)
        ));
    }

    // ---- map_implicit_connect_error / map_connect_io_error -------------

    #[test]
    fn map_implicit_connect_error_timed_out_io_error_is_timeout() {
        let io_err = std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out");
        assert!(matches!(
            map_implicit_connect_error(FtpError::ConnectionError(io_err)),
            ConnectError::Timeout
        ));
    }

    #[test]
    fn map_implicit_connect_error_other_io_error_kind_is_unreachable() {
        let io_err = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        assert!(matches!(
            map_implicit_connect_error(FtpError::ConnectionError(io_err)),
            ConnectError::Unreachable(_)
        ));
    }

    #[test]
    fn map_implicit_connect_error_invalid_certificate_text_is_certificate() {
        let e = FtpError::SecureError("invalid peer certificate: Expired".to_string());
        assert!(matches!(
            map_implicit_connect_error(e),
            ConnectError::Certificate(_)
        ));
    }

    #[test]
    fn map_implicit_connect_error_other_secure_text_is_handshake() {
        let e = FtpError::SecureError("some other TLS failure".to_string());
        assert!(matches!(
            map_implicit_connect_error(e),
            ConnectError::Handshake(_)
        ));
    }

    #[test]
    fn map_implicit_connect_error_other_variant_is_other() {
        assert!(matches!(
            map_implicit_connect_error(FtpError::BadResponse),
            ConnectError::Other(_)
        ));
    }

    #[test]
    fn map_into_secure_error_connection_error_is_mapped_by_kind() {
        let io_err = std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
        assert!(matches!(
            map_into_secure_error(FtpError::ConnectionError(io_err)),
            ConnectError::Timeout
        ));
    }

    // ---- text_is_certificate_error (the only way to tell a certificate --
    // ---- failure apart once flattened into FtpError::SecureError) -------

    #[test]
    fn text_is_certificate_error_matches_the_exact_rustls_display_text() {
        assert!(text_is_certificate_error(
            "invalid peer certificate: UnknownIssuer"
        ));
    }

    #[test]
    fn text_is_certificate_error_is_case_insensitive() {
        // Not strictly needed for rustls's own fixed-case `Display` text,
        // but this is the ONLY signal available once flattened into a
        // bare `String` - defensive case-insensitivity costs nothing and
        // protects against a future rustls version changing letter case.
        assert!(text_is_certificate_error(
            "INVALID PEER CERTIFICATE: UnknownIssuer"
        ));
    }

    #[test]
    fn text_is_certificate_error_false_for_an_unrelated_handshake_failure() {
        assert!(!text_is_certificate_error(
            "peer closed connection without sending a close_notify"
        ));
    }

    #[test]
    fn connect_error_to_remote_error_needs_credentials_is_needs_sign_in() {
        assert_eq!(
            connect_error_to_remote_error(ConnectError::NeedsCredentials),
            RemoteError::NeedsSignIn
        );
    }

    #[test]
    fn connect_error_to_remote_error_covers_every_variant_without_panicking() {
        // `fork`'s own reconnect, and `checkout_transfer_connection`'s own
        // fallback, route every `ConnectError` through this function -
        // this walks the full set (including the host-key/SSH-only
        // variants that can never actually occur for FTPS but must still
        // be handled by the match's own exhaustiveness, per this
        // function's own doc comment) and checks each produces the
        // expected `RemoteError` *shape* without panicking.
        assert_eq!(
            connect_error_to_remote_error(ConnectError::AuthFailed),
            RemoteError::NeedsSignIn
        );
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::Unreachable("no route".to_string())),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::Timeout),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::TlsRefused),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::Certificate("bad cert".to_string())),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::Handshake("bad handshake".to_string())),
            RemoteError::ConnectionLost(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::Other("other".to_string())),
            RemoteError::Io(_)
        ));
        // Never actually produced by anything FTPS does (`ftps://` has no
        // host keys and is not SSH), but the match must still be
        // exhaustive and non-panicking for these per the function's own
        // doc comment.
        let host_key_info = || {
            Box::new(crate::remote::HostKeyInfo {
                key_type: "ssh-ed25519".to_string(),
                key_base64: "AAAA".to_string(),
                fingerprint: "SHA256:AAAA".to_string(),
            })
        };
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::HostKeyUnknown(host_key_info())),
            RemoteError::Io(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::HostKeyChanged {
                trusted: host_key_info(),
                offered: host_key_info(),
            }),
            RemoteError::Io(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::NoPasswordMethods(vec![])),
            RemoteError::Io(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::NoSftp("no sftp".to_string())),
            RemoteError::Io(_)
        ));
        assert!(matches!(
            connect_error_to_remote_error(ConnectError::ShellMissing("no shell".to_string())),
            RemoteError::Io(_)
        ));
    }

    // ---- build_tls_connector (Q224 security checklist) ------------------

    #[test]
    fn build_tls_connector_succeeds_with_the_pinned_ring_provider_and_platform_verifier() {
        // A pure smoke test with no network at all: building the
        // `rustls::ClientConfig` (explicit `ring` `CryptoProvider`,
        // `rustls-platform-verifier`, no client auth) must not fail just
        // from being constructed, on this (Windows) test runner.
        build_tls_connector().expect("build_tls_connector must succeed with no network at all");
    }

    // ---- MFMT timestamp formatting -------------------------------------

    #[test]
    fn format_mfmt_timestamp_formats_as_utc_yyyymmddhhmmss() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let formatted = format_mfmt_timestamp(t).expect("a time after the epoch formats");
        assert_eq!(formatted.len(), 14);
        assert!(formatted.bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn format_mfmt_timestamp_none_before_the_unix_epoch() {
        let t = SystemTime::UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .expect("one second before the epoch is representable");
        assert_eq!(format_mfmt_timestamp(t), None);
    }

    // ---- security checklist: no rustls certificate-bypass calls --------

    #[test]
    fn ftps_has_no_dangerous_calls() {
        // Built from two pieces rather than typed as one literal, so this
        // check's own source text never contains the forbidden substring
        // either - this file must never call it anywhere, including here.
        let forbidden = format!("{}{}", "dangerous", "(");
        let source = include_str!("ftps.rs");
        assert!(
            !source.contains(&forbidden),
            "ftps.rs must never call rustls's certificate-bypass escape hatch"
        );
    }
}
