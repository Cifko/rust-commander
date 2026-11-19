//! `LocalDirFs`: a [`RemoteFs`] over a real local folder, and `FakeConnector`:
//! a [`RemoteConnector`] that hands one out per scripted server (5.21 "Test
//! seam", task T195). Neither is ever installed by `main.rs` -
//! `AppState::new`/`new_with_repaint` install [`NoRemoteConnector`] instead
//! (`remote::mod`), so no test can open a real network connection.
//! `tests/remote.rs`'s app-level F41.24 flows, and this module's own unit
//! tests, are the only callers.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use super::{
    lock, AuthInput, ConnectError, Endpoint, HostKeyInfo, KnownHosts, RemoteConnector, RemoteEntry,
    RemoteError, RemoteFs, RemoteKind, RemoteListing, RemoteMeta, RemotePath, RemoteWriter,
    ServerKey, SkipKind,
};
use crate::net::{os_text, Credentials};

/// One call [`LocalDirFs`] recorded, for a test to assert against (the
/// "records every call" part of 5.21's Test seam description). Also the key
/// a test schedules a scripted failure against ([`LocalDirFs::fail`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Call {
    Home,
    Stat(RemotePath),
    Lstat(RemotePath),
    List(RemotePath),
    OpenRead(RemotePath),
    Create(RemotePath),
    Mkdir(RemotePath),
    RemoveFile(RemotePath),
    RemoveDir(RemotePath),
    Rename(RemotePath, RemotePath),
    Fork,
    Close,
}

/// A [`RemoteFs`] over a real local folder (`#[doc(hidden)] pub`: used by
/// `tests/remote.rs` and this module's own tests, never by `main.rs`).
///
/// `/` maps to `root`. Every path is resolved by [`LocalDirFs::local_path`],
/// which folds `.`/`..` components itself and appends the rest onto
/// `root`'s own `OsString` one path separator and one component at a time -
/// never via `Path::join`/`PathBuf::push`, whose own component parsing can
/// reinterpret a part that merely *looks* like an absolute Windows path
/// (`C:\x`) or a UNC root as a fresh root and silently drop everything
/// before it (`archive::mod::join_rel` documents the identical pitfall this
/// avoids the same way: build the string by hand, never by re-parsing a
/// path-like piece). See [`LocalDirFs::local_path`]'s own doc comment for
/// the rest of what it guards against (a component containing a literal
/// `\`, and Win32's own trailing-dot/space normalization) - every real
/// caller already hands this a folded, `..`-free `RemotePath`, so all of
/// this is defence in depth against a `RemotePath` built by hand (bypassing
/// the normal parsers' own folding), not something this module's own
/// callers are expected to need.
#[doc(hidden)]
pub struct LocalDirFs {
    root: PathBuf,
    home: Mutex<RemotePath>,
    calls: Mutex<Vec<Call>>,
    fail: Mutex<HashMap<Call, RemoteError>>,
    /// When set, every call blocks on this receiver first - the single
    /// shared "gate" idiom `ui/mod.rs`'s `FakeNet` and `fs/volume.rs`'s own
    /// fakes already use for F23.9-style pending/timeout tests: a test
    /// holds the paired sender to keep a call pending, then sends on it (or
    /// drops it) to let the call through.
    gate: Option<Mutex<Receiver<()>>>,
    /// What `fork` hands back once scripted; `None` means "give back this
    /// same session" (every real backend but FTPS, Q226).
    fork_as: Mutex<Option<Arc<dyn RemoteFs>>>,
}

impl LocalDirFs {
    pub fn new(root: PathBuf) -> Self {
        LocalDirFs {
            root,
            home: Mutex::new(RemotePath::root()),
            calls: Mutex::new(Vec::new()),
            fail: Mutex::new(HashMap::new()),
            gate: None,
            fork_as: Mutex::new(None),
        }
    }

    /// Every call blocks on `gate` until it is sent to (or dropped) - a
    /// pending/timeout test's own "hold the request open" technique.
    pub fn with_gate(mut self, gate: Receiver<()>) -> Self {
        self.gate = Some(Mutex::new(gate));
        self
    }

    /// Sets the folder `home()` reports, independently of `root` -
    /// `FakeConnector` calls this once it looks a server up, since F41.16's
    /// home folder is scripted per server, not always `root`.
    pub fn set_home(&self, home: RemotePath) {
        *lock(&self.home) = home;
    }

    /// Scripts `call` to fail with `err` every time it is made, instead of
    /// touching the real folder, until cleared by scripting it again.
    pub fn fail(&self, call: Call, err: RemoteError) {
        lock(&self.fail).insert(call, err);
    }

    /// Scripts `fork` to hand back `fs` instead of `self` (FTPS's "a new
    /// connection" rule, Q226).
    pub fn fork_as(&self, fs: Arc<dyn RemoteFs>) {
        *lock(&self.fork_as) = Some(fs);
    }

    /// Every call made so far, in the order they were made.
    pub fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    /// Blocks on the gate (if any), records `call`, then returns any
    /// scripted failure for it. Every `RemoteFs` method below calls this
    /// first and bails out on `Err` before touching the real folder.
    fn record(&self, call: Call) -> Result<(), RemoteError> {
        if let Some(gate) = &self.gate {
            let _ = lock(gate).recv();
        }
        let failure = lock(&self.fail).get(&call).cloned();
        lock(&self.calls).push(call);
        match failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Resolves `p` onto a real path under `root`, defensively (see this
    /// struct's own doc comment for why a real caller is never expected to
    /// need any of this - every `RemotePath` it hands over is already
    /// folded and `/`-separated):
    ///
    /// - splits on a literal `\` too, not just `/`, once the result is
    ///   going to be handed to a Windows path API: `RemotePath::child`
    ///   does not reject a `\` in a name, so a single component such as
    ///   `r"..\..\etc"` would otherwise be pasted into the result
    ///   VERBATIM as one (harmless-looking) folder name - except Win32
    ///   itself still reads the `\` inside it as two more real path
    ///   separators once this is handed to `CreateFileW`/etc., so the
    ///   result would resolve OUTSIDE `root` despite every component this
    ///   function itself saw looking like an ordinary name. Splitting on
    ///   `\` here first, before folding, closes that;
    /// - folds each resulting part with [`fold_win32_component`], which
    ///   also catches a part Win32 itself would still read as `.`/`..`
    ///   despite not being spelled that way literally (a trailing space,
    ///   e.g. `".. "` - Win32 strips trailing dots/spaces from every path
    ///   component before resolving it).
    ///
    /// The clamped result is then built by appending onto `root`'s own
    /// `OsString` one separator and one (already-folded, ordinary) part at
    /// a time - never via `Path::join`/`PathBuf::push` - so a part that
    /// merely *looks* like a drive/UNC prefix can never be reinterpreted as
    /// a fresh root either.
    fn local_path(&self, p: &RemotePath) -> PathBuf {
        let mut stack: Vec<&str> = Vec::new();
        for part in p.as_str().split(['/', '\\']).filter(|s| !s.is_empty()) {
            fold_win32_component(&mut stack, part);
        }
        let mut buf = self.root.as_os_str().to_os_string();
        for part in stack {
            buf.push(std::path::MAIN_SEPARATOR_STR);
            buf.push(part);
        }
        PathBuf::from(buf)
    }
}

/// Folds one already-split path component onto `stack`, the way Win32
/// itself would resolve it rather than the way it is literally spelled:
/// Win32 strips every trailing `.`/` ` from a component before resolving
/// it (a legacy DOS-compatibility rule - `"notes.txt "` and `"notes.txt"`
/// name the same file, and `".. "`/`"..."` alone both still mean "go up",
/// not a literal three- or four-character name). This mirrors that
/// stripping first, then treats ANY resulting run of one or more `.`
/// characters (not just exactly `".."`) as navigation - a single `.` as a
/// no-op, and anything longer as "go up" - rather than as a literal name.
/// Treating a longer run (`"..."`, `"...."`, ...) as "go up" rather than as
/// an ordinary name is the conservative choice when the real answer is
/// ambiguous: `stack.pop()` on an already-empty stack is already a no-op,
/// so folding one extra level here can only ever land at or above
/// `root` - never below it, and never outside it - whereas trusting it as
/// an ordinary pushed name is exactly the kind of literal-spelling trust
/// that let a component smuggle a parent reference past this function in
/// the first place. A component that is entirely spaces (nothing left
/// after stripping trailing ones, and no dot to begin with) is treated the
/// same as an empty one - a no-op - rather than as a literal name, for the
/// same reason.
fn fold_win32_component<'a>(stack: &mut Vec<&'a str>, part: &'a str) {
    let trimmed = part.trim_end_matches(' ');
    if trimmed.is_empty() {
        return;
    }
    if trimmed.bytes().all(|b| b == b'.') {
        if trimmed.len() > 1 {
            stack.pop();
        }
        return;
    }
    stack.push(part);
}

fn io_error(e: io::Error) -> RemoteError {
    match e.kind() {
        io::ErrorKind::NotFound => RemoteError::NotFound,
        io::ErrorKind::PermissionDenied => RemoteError::PermissionDenied(os_text(&e)),
        io::ErrorKind::AlreadyExists => RemoteError::Exists,
        _ => RemoteError::Io(os_text(&e)),
    }
}

fn meta_from(meta: &fs::Metadata, is_link: bool) -> RemoteMeta {
    let kind = if meta.is_dir() {
        RemoteKind::Dir
    } else {
        RemoteKind::File
    };
    let size = if kind == RemoteKind::Dir {
        0
    } else {
        meta.len()
    };
    RemoteMeta {
        kind,
        size,
        modified: meta.modified().ok(),
        is_link,
    }
}

/// `link_meta` is `symlink_metadata`'s own result for `local`, already
/// confirmed by the caller to be a symbolic link. Follows it once to get
/// the target's kind/size/date (F41.6); a broken or unreadable target
/// instead gets `kind: File, size: 0` and the LINK's own `modified`.
fn classify_link(local: &Path, link_meta: &fs::Metadata) -> RemoteMeta {
    match fs::metadata(local) {
        Ok(target) => meta_from(&target, true),
        Err(_) => RemoteMeta {
            kind: RemoteKind::File,
            size: 0,
            modified: link_meta.modified().ok(),
            is_link: true,
        },
    }
}

struct LocalWriter {
    file: fs::File,
    modified: Option<SystemTime>,
}

impl Write for LocalWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl RemoteWriter for LocalWriter {
    fn finish(self: Box<Self>) -> Result<(), RemoteError> {
        if let Some(modified) = self.modified {
            self.file.set_modified(modified).map_err(io_error)?;
        }
        Ok(())
    }
}

impl RemoteFs for LocalDirFs {
    fn home(&self) -> Result<RemotePath, RemoteError> {
        self.record(Call::Home)?;
        Ok(lock(&self.home).clone())
    }

    fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        self.record(Call::Stat(p.clone()))?;
        match fs::metadata(self.local_path(p)) {
            Ok(meta) => Ok(Some(meta_from(&meta, false))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(e)),
        }
    }

    fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        self.record(Call::Lstat(p.clone()))?;
        let local = self.local_path(p);
        match fs::symlink_metadata(&local) {
            Ok(meta) if meta.file_type().is_symlink() => Ok(Some(classify_link(&local, &meta))),
            Ok(meta) => Ok(Some(meta_from(&meta, false))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(e)),
        }
    }

    fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
        self.record(Call::List(dir.clone()))?;
        let local = self.local_path(dir);
        let read = fs::read_dir(&local).map_err(io_error)?;
        let mut entries = Vec::new();
        for item in read {
            let item = item.map_err(io_error)?;
            let name = item.file_name().to_string_lossy().into_owned();
            // F41.6: never listed, whatever the server (here, the real
            // local filesystem) actually sends.
            if name == "." || name == ".." {
                continue;
            }
            let link_meta = item.metadata().map_err(io_error)?;
            let meta = if link_meta.file_type().is_symlink() {
                classify_link(&item.path(), &link_meta)
            } else {
                meta_from(&link_meta, false)
            };
            entries.push(RemoteEntry { name, meta });
        }
        Ok(RemoteListing {
            entries,
            skipped: 0,
            skipped_kind: SkipKind::None,
        })
    }

    fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
        self.record(Call::OpenRead(p.clone()))?;
        let file = fs::File::open(self.local_path(p)).map_err(io_error)?;
        Ok(Box::new(file))
    }

    fn create(
        &self,
        p: &RemotePath,
        _size: u64,
        modified: Option<SystemTime>,
    ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
        self.record(Call::Create(p.clone()))?;
        let file = fs::File::create(self.local_path(p)).map_err(io_error)?;
        Ok(Box::new(LocalWriter { file, modified }))
    }

    fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.record(Call::Mkdir(p.clone()))?;
        fs::create_dir(self.local_path(p)).map_err(io_error)
    }

    fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.record(Call::RemoveFile(p.clone()))?;
        let local = self.local_path(p);
        // A directory symlink/junction must be removed with `remove_dir`
        // on Windows (`remove_file` fails outright on one) - the identical
        // check `ops::delete::remove_for_good` uses, for the identical
        // reason: this removes the link itself, never recurses into or
        // touches its target either way.
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTypeExt;
            if let Ok(meta) = fs::symlink_metadata(&local) {
                if meta.file_type().is_symlink_dir() {
                    return fs::remove_dir(&local).map_err(io_error);
                }
            }
        }
        fs::remove_file(&local).map_err(io_error)
    }

    fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.record(Call::RemoveDir(p.clone()))?;
        fs::remove_dir(self.local_path(p)).map_err(io_error)
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        self.record(Call::Rename(from.clone(), to.clone()))?;
        fs::rename(self.local_path(from), self.local_path(to)).map_err(io_error)
    }

    fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
        self.record(Call::Fork)?;
        let scripted = lock(&self.fork_as).clone();
        match scripted {
            Some(other) => Ok(other),
            None => Ok(self),
        }
    }

    fn close(&self) {
        let _ = self.record(Call::Close);
    }
}

/// One `FakeConnector::connect` call, recorded with the credentials it was
/// given - kept only in test memory, never written anywhere real.
#[derive(Debug, Clone)]
pub struct ConnectCall {
    pub server: ServerKey,
    pub auth: AuthInput,
}

struct FakeServer {
    fs: Arc<LocalDirFs>,
    home: RemotePath,
    /// `None`: any credentials (including none) are accepted. `Some(c)`:
    /// `connect` only succeeds when given exactly `c` (F41.5's
    /// `AuthInput::Password`).
    accepted: Option<Credentials>,
    /// The host key the (fake) server currently offers, as F41.4's real
    /// handshake would report it. `None` means no host-key step at all
    /// (FTPS has none; an SSH test that hasn't scripted one yet also
    /// starts here).
    offered_host_key: Option<HostKeyInfo>,
    /// The host key currently considered trusted for this server, as if it
    /// came from a real `KnownHosts` - `None` until
    /// [`FakeConnector::trust_host_key`] is called. `connect` compares this
    /// against `offered_host_key` to decide Known/Unknown/Changed, exactly
    /// the shape the real check (T196/T203) will use once it exists - see
    /// [`FakeConnector`]'s own doc comment.
    trusted_host_key: Option<HostKeyInfo>,
    /// Checked first, before the host-key/credential steps: any
    /// `ConnectError` a test wants `connect` to fail with outright (F41.8's
    /// `Timeout`/`Handshake`, F41.19/F41.20's `ShellMissing`/`TlsRefused`/
    /// `Certificate`, and so on).
    scripted_error: Option<ConnectError>,
}

#[derive(Default)]
struct FakeState {
    servers: HashMap<Endpoint, FakeServer>,
    connects: Vec<ConnectCall>,
    shutdowns: Vec<Duration>,
}

/// A [`RemoteConnector`] over scripted [`LocalDirFs`] servers (5.21 "Test
/// seam", task T195): maps a [`ServerKey`] to a server, ignoring its
/// `user` - the same server is reached whichever user name a test connects
/// with, since a real server has one identity regardless of who signs in.
///
/// Credentials and any outright [`ConnectError`] are scripted directly by
/// the test that sets them up. The host key is scripted one level more
/// indirectly, to keep the F41.4 reconnect flow (fail `HostKeyUnknown`/
/// `HostKeyChanged` -> the app calls something equivalent to
/// `KnownHosts::trust` -> reconnect -> now succeeds) genuinely exercisable
/// end to end: a test sets what key the (fake) server currently *offers*
/// ([`FakeConnector::set_host_key`]), `connect` compares that against this
/// connector's own small record of what is currently *trusted* for that
/// server to decide Known/Unknown/Changed, and
/// [`FakeConnector::trust_host_key`] (the stand-in for the app's own
/// `known_hosts.trust(..)` call once a dialog is accepted) moves the
/// offered key into that trusted record.
///
/// This connector's own trusted-key record is NOT [`KnownHosts`] - that
/// type is still only T195's field-less placeholder (see its own doc
/// comment), with no `check`/`trust` of its own yet to call. The `trust`
/// argument `connect` is given is accepted (so the signature matches
/// [`RemoteConnector`]) but otherwise unused. Once T196 gives `KnownHosts`
/// a real `check`, `connect` below should be changed to call it against
/// that real argument instead of this connector's own parallel record, so
/// app-level tests exercise the real trust-store logic too - this is a
/// known, deliberate gap for right now, not a design the rest of F41
/// should keep copying.
#[doc(hidden)]
#[derive(Default)]
pub struct FakeConnector {
    state: Mutex<FakeState>,
}

impl FakeConnector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `key` (its user is ignored) as reachable through `fs`,
    /// whose home folder is `home`. No host key is offered (so the
    /// host-key step is skipped, as for FTPS) and any credentials are
    /// accepted, until scripted otherwise.
    pub fn add_server(&self, key: Endpoint, fs: Arc<LocalDirFs>, home: RemotePath) {
        lock(&self.state).servers.insert(
            key,
            FakeServer {
                fs,
                home,
                accepted: None,
                offered_host_key: None,
                trusted_host_key: None,
                scripted_error: None,
            },
        );
    }

    /// From then on, `connect` for `key` only succeeds when given exactly
    /// `creds` (F41.5): `AuthInput::None` fails `NeedsCredentials`, and a
    /// mismatched password fails `AuthFailed`.
    pub fn require_credentials(&self, key: &Endpoint, creds: Credentials) {
        if let Some(server) = lock(&self.state).servers.get_mut(key) {
            server.accepted = Some(creds);
        }
    }

    /// Sets the host key `key`'s (fake) server currently offers (F41.4):
    /// `None` means no host-key step (FTPS, or "go back to not having
    /// one"). `connect` compares this against whatever is currently
    /// trusted (see [`FakeConnector::trust_host_key`]) to decide
    /// Known/Unknown/Changed - see this type's own doc comment for why
    /// that comparison, not a direct "script the outcome" call, is what
    /// this takes.
    pub fn set_host_key(&self, key: &Endpoint, offered: Option<HostKeyInfo>) {
        if let Some(server) = lock(&self.state).servers.get_mut(key) {
            server.offered_host_key = offered;
        }
    }

    /// F41.4's "Trust"/"Replace" outcome: trusts whatever key is currently
    /// offered for `key` (via [`FakeConnector::set_host_key`]), so the next
    /// `connect` for it finds a match and proceeds. The stand-in for the
    /// app calling `known_hosts.trust(..)` once a dialog is accepted.
    pub fn trust_host_key(&self, key: &Endpoint) {
        if let Some(server) = lock(&self.state).servers.get_mut(key) {
            server.trusted_host_key = server.offered_host_key.clone();
        }
    }

    /// From then on, `connect` for `key` fails outright with a clone of
    /// `err`, before even the host-key/credential steps - F41.8's
    /// `Timeout`/`Handshake`, F41.19's `ShellMissing`, F41.20's
    /// `TlsRefused`/`Certificate`, and so on. `None` clears it.
    pub fn script_error(&self, key: &Endpoint, err: Option<ConnectError>) {
        if let Some(server) = lock(&self.state).servers.get_mut(key) {
            server.scripted_error = err;
        }
    }

    /// Every recorded `connect` call, in order, with its credentials.
    pub fn connects(&self) -> Vec<ConnectCall> {
        lock(&self.state).connects.clone()
    }

    /// Every `shutdown` budget recorded, in order.
    pub fn shutdowns(&self) -> Vec<Duration> {
        lock(&self.state).shutdowns.clone()
    }
}

impl RemoteConnector for FakeConnector {
    fn connect(
        &self,
        server: &ServerKey,
        auth: &AuthInput,
        _trust: &KnownHosts,
    ) -> Result<Arc<dyn RemoteFs>, ConnectError> {
        let endpoint = Endpoint {
            scheme: server.scheme,
            host: server.host.clone(),
            port: server.port,
        };
        let mut state = lock(&self.state);
        state.connects.push(ConnectCall {
            server: server.clone(),
            auth: auth.clone(),
        });
        let Some(found) = state.servers.get(&endpoint) else {
            return Err(ConnectError::Unreachable("no such fake server".to_string()));
        };
        if let Some(err) = &found.scripted_error {
            return Err(err.clone());
        }
        if let Some(offered) = &found.offered_host_key {
            match &found.trusted_host_key {
                None => return Err(ConnectError::HostKeyUnknown(Box::new(offered.clone()))),
                Some(trusted) if trusted != offered => {
                    return Err(ConnectError::HostKeyChanged {
                        trusted: Box::new(trusted.clone()),
                        offered: Box::new(offered.clone()),
                    });
                }
                Some(_) => {}
            }
        }
        match (&found.accepted, auth) {
            (None, _) => {}
            (Some(_), AuthInput::None) => return Err(ConnectError::NeedsCredentials),
            (Some(expected), AuthInput::Password(given)) if given == expected => {}
            (Some(_), AuthInput::Password(_)) => return Err(ConnectError::AuthFailed),
        }
        found.fs.set_home(found.home.clone());
        Ok(found.fs.clone())
    }

    fn shutdown(&self, budget: Duration) {
        lock(&self.state).shutdowns.push(budget);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Scheme;

    fn endpoint(host: &str) -> Endpoint {
        Endpoint {
            scheme: Scheme::Sftp,
            host: host.to_string(),
            port: 22,
        }
    }

    fn server_key(host: &str, user: &str) -> ServerKey {
        ServerKey {
            scheme: Scheme::Sftp,
            user: user.to_string(),
            host: host.to_string(),
            host_shown: host.to_string(),
            port: 22,
        }
    }

    /// `Result::expect_err` needs `Arc<dyn RemoteFs>: Debug`, which it
    /// isn't (`RemoteFs` has no `Debug` supertrait) - this does the same
    /// job without that bound.
    fn connect_err(result: Result<Arc<dyn RemoteFs>, ConnectError>) -> ConnectError {
        match result {
            Ok(_) => panic!("expected a ConnectError, got Ok"),
            Err(e) => e,
        }
    }

    // ---- LocalDirFs: cannot escape its root -------------------------------

    /// Asserts `path` both stays under `root` AND has no `..` component
    /// left in it at all - the `starts_with` check alone is a purely
    /// lexical/textual comparison, so (before this was fixed) it could
    /// still pass for a path Win32 would go on to resolve somewhere else
    /// entirely once handed to a real file API, if the escaping `..` was
    /// hiding inside a single unsplit component rather than at the front.
    fn assert_resolves_under_root_with_no_parent_component(path: &std::path::Path, root: &Path) {
        assert!(
            path.starts_with(root),
            "{} does not start with {}",
            path.display(),
            root.display()
        );
        assert!(
            !path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
            "{} still has a '..' component",
            path.display()
        );
    }

    #[test]
    fn local_path_clamps_dot_dot_and_never_treats_a_component_as_a_fresh_root() {
        // A pure, deterministic test of the mapping helper itself - no real
        // filesystem call, no OS-specific path-parsing quirk to depend on
        // (see `LocalDirFs`'s own doc comment for why `PathBuf::push`/
        // `.join()` would have gotten this wrong).
        let root = PathBuf::from(r"C:\fake\root");
        let fs = LocalDirFs::new(root.clone());

        let escaping = RemotePath::root()
            .child("docs")
            .child("..")
            .child("..")
            .child("..")
            .child("..")
            .child("etc")
            .child("passwd");
        assert_resolves_under_root_with_no_parent_component(&fs.local_path(&escaping), &root);

        let drive_like = RemotePath::root().child("C:").child("Windows");
        assert_resolves_under_root_with_no_parent_component(&fs.local_path(&drive_like), &root);

        let unc_like = RemotePath::root().child(r"\\other-server\share\secret");
        assert_resolves_under_root_with_no_parent_component(&fs.local_path(&unc_like), &root);

        // MAJOR 1 (reviewer, round 1): a single `RemotePath` component
        // containing a literal `\` - which `RemotePath::child` does not
        // reject - must be split on it too, not pasted in verbatim: Win32
        // still reads the `\` inside it as real separators once this is
        // handed to a real file API, whatever this function itself thought
        // the component was.
        let backslash_escape = RemotePath::root().child(r"..\..\..\..\etc\passwd");
        assert_resolves_under_root_with_no_parent_component(
            &fs.local_path(&backslash_escape),
            &root,
        );

        // A trailing space after the two dots is still "go up" once Win32
        // resolves it (it strips trailing dots/spaces from every
        // component first) - not a literal, harmless three-character name.
        let trailing_space_dot_dot = RemotePath::root().child("docs").child(".. ");
        assert_resolves_under_root_with_no_parent_component(
            &fs.local_path(&trailing_space_dot_dot),
            &root,
        );

        // Three dots alone, not exactly "..", gets the same conservative
        // "go up" treatment (see `fold_win32_component`'s own doc comment
        // for why that is the safe direction here).
        let three_dots = RemotePath::root().child("docs").child("...");
        assert_resolves_under_root_with_no_parent_component(&fs.local_path(&three_dots), &root);
    }

    #[test]
    fn local_dir_fs_stat_stays_inside_root_for_a_dot_dot_laden_path() {
        let root = tempfile::tempdir().expect("tempdir");
        let fs = LocalDirFs::new(root.path().to_path_buf());

        // `RemotePath`'s own invariant already forbids a literal `..`
        // (every real caller hands this a folded path) - built here via
        // `child` anyway, to prove `LocalDirFs` does not simply trust that
        // invariant either.
        let escaping = RemotePath::root()
            .child("docs")
            .child("..")
            .child("..")
            .child("..")
            .child("etc")
            .child("passwd");
        assert_eq!(
            fs.stat(&escaping).expect("stat"),
            None,
            "clamped to root/etc/passwd, which does not exist"
        );

        // The real root is still reachable and usable.
        let file = RemotePath::root().child("a.txt");
        fs.create(&file, 0, None)
            .expect("create")
            .finish()
            .expect("finish");
        assert!(fs.stat(&file).expect("stat").is_some());
    }

    #[test]
    fn local_dir_fs_cannot_escape_root_via_a_backslash_component_or_a_trailing_space_dot_dot() {
        // A real round trip against the OS, not just the pure
        // `local_path` helper: `root`'s PARENT holds a real secret file,
        // and every escape attempt below must fail to reach it.
        let base = tempfile::tempdir().expect("tempdir");
        fs::write(base.path().join("secret.txt"), b"top secret").expect("write secret");
        let root = base.path().join("root");
        fs::create_dir(&root).expect("mkdir root");
        let fs = LocalDirFs::new(root.clone());

        // One `RemotePath` component containing literal backslashes -
        // `RemotePath::child` does not forbid this - must not be read as
        // several Windows path separators once it reaches a real path.
        let backslash_escape = RemotePath::root().child(r"..\secret.txt");
        assert_eq!(
            fs.stat(&backslash_escape).expect("stat"),
            None,
            "must not resolve to {}",
            base.path().join("secret.txt").display()
        );

        // A ".." with a trailing space Win32 strips away is still a
        // parent reference once resolved, even though it is not,
        // literally, two characters.
        let trailing_space_escape = RemotePath::root().child(".. ").child("secret.txt");
        assert_eq!(
            fs.stat(&trailing_space_escape).expect("stat"),
            None,
            "must not resolve to {}",
            base.path().join("secret.txt").display()
        );

        // The real root is still reachable and usable throughout.
        let file = RemotePath::root().child("a.txt");
        fs.create(&file, 0, None)
            .expect("create")
            .finish()
            .expect("finish");
        assert!(fs.stat(&file).expect("stat").is_some());
    }

    // ---- LocalDirFs: remove_tree and a real symlink -----------------------

    #[cfg(windows)]
    fn try_symlink_dir(target: &Path, link: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        // A real symlink needs Developer Mode or an elevated/admin
        // account, which this test's CI/dev machine may not have. A
        // directory JUNCTION needs no privilege at all, and
        // `fs::symlink_metadata(..).file_type().is_symlink()` still
        // reports `true` for one (both are NTFS reparse points, and Rust's
        // std does not distinguish them for this check) - F41's own Delete
        // (`ops::delete::is_dir_symlink`) and `LocalDirFs::remove_file`
        // already rely on exactly that to tell a directory symlink/junction
        // from a real directory, so this exercises the identical code path
        // `remove_tree`/`remove_file` take for a real symlink.
        match std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
        {
            Ok(output) if output.status.success() => true,
            Ok(output) => {
                eprintln!(
                    "skipping: cannot create a directory symlink or junction here: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                false
            }
            Err(e) => {
                eprintln!("skipping: cannot run mklink to create a junction here: {e}");
                false
            }
        }
    }

    #[cfg(not(windows))]
    fn try_symlink_dir(target: &Path, link: &Path) -> bool {
        match std::os::unix::fs::symlink(target, link) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("skipping: cannot create a symlink here: {e}");
                false
            }
        }
    }

    #[test]
    fn remove_tree_deletes_a_folder_holding_a_symlink_without_touching_its_target() {
        let root = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        fs::create_dir(root.path().join("folder")).expect("mkdir folder");
        fs::write(outside.path().join("keep.txt"), b"keep me").expect("write keep.txt");

        let link_path = root.path().join("folder").join("link_to_outside");
        if !try_symlink_dir(outside.path(), &link_path) {
            return;
        }

        let local_fs = LocalDirFs::new(root.path().to_path_buf());
        local_fs
            .remove_tree(&RemotePath::root().child("folder"))
            .expect("remove_tree");

        assert!(!root.path().join("folder").exists());
        assert!(
            outside.path().join("keep.txt").exists(),
            "the symlink's target must survive"
        );
    }

    // ---- LocalDirFs: scripted failures, gate and call recording -----------

    #[test]
    fn fail_scripts_a_call_to_return_the_given_error_instead_of_touching_the_folder() {
        let root = tempfile::tempdir().expect("tempdir");
        let fs = LocalDirFs::new(root.path().to_path_buf());
        let target = RemotePath::root().child("x");
        fs.fail(
            Call::Stat(target.clone()),
            RemoteError::PermissionDenied("nope".to_string()),
        );

        let err = fs.stat(&target).expect_err("scripted failure");
        assert_eq!(err, RemoteError::PermissionDenied("nope".to_string()));
        assert_eq!(fs.calls(), vec![Call::Stat(target)]);
    }

    #[test]
    fn gate_blocks_a_call_until_sent_to() {
        let root = tempfile::tempdir().expect("tempdir");
        let (tx, rx) = std::sync::mpsc::channel();
        let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()).with_gate(rx));

        let worker_fs = fs.clone();
        let handle = std::thread::spawn(move || worker_fs.home());
        // No deterministic way to observe "still blocked" without a race,
        // so this just proves the call completes once unblocked - the
        // call itself (`fs::home`) is cheap enough that, if the gate did
        // nothing, this test would pass too; what matters for CI is that
        // it never hangs.
        tx.send(()).expect("send");
        handle.join().expect("worker thread").expect("home");
    }

    #[test]
    fn fork_without_scripting_returns_the_same_session() {
        let root = tempfile::tempdir().expect("tempdir");
        let fs: Arc<dyn RemoteFs> = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let forked = fs.clone().fork().expect("fork");
        assert!(Arc::ptr_eq(&fs, &forked));
    }

    #[test]
    fn fork_as_scripts_a_different_handed_back_session() {
        let root = tempfile::tempdir().expect("tempdir");
        let other_root = tempfile::tempdir().expect("other tempdir");
        let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let other: Arc<dyn RemoteFs> = Arc::new(LocalDirFs::new(other_root.path().to_path_buf()));
        fs.fork_as(other.clone());

        let forked = fs.clone().fork().expect("fork");
        assert!(Arc::ptr_eq(&other, &forked));
    }

    // ---- FakeConnector ------------------------------------------------------

    fn bob_pw() -> Credentials {
        Credentials {
            user: "bob".to_string(),
            password: "pw".to_string(),
        }
    }

    /// MINOR 5 (reviewer, round 1): `KnownHosts` is a unit struct only
    /// because T195 has nothing real to put in it yet - T196 gives it real
    /// fields, at which point the bare literal `KnownHosts` these tests
    /// used to write would stop compiling. `KnownHosts::default()` keeps
    /// working either way, so every test below goes through this helper
    /// rather than writing the literal directly. `default_constructed_unit_structs`
    /// fires because, TODAY, `KnownHosts` has nothing to default-construct -
    /// that is exactly the temporary state this is deliberately written to
    /// survive past.
    #[allow(clippy::default_constructed_unit_structs)]
    fn known_hosts() -> KnownHosts {
        KnownHosts::default()
    }

    #[test]
    fn fake_connector_connects_to_a_registered_server_and_reports_its_home() {
        let root = tempfile::tempdir().expect("tempdir");
        fs::create_dir(root.path().join("docs")).expect("mkdir docs");
        let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let home = RemotePath::root().child("docs");

        let connector = FakeConnector::new();
        connector.add_server(endpoint("srv"), local_fs, home.clone());

        let fs = connector
            .connect(&server_key("srv", "bob"), &AuthInput::None, &known_hosts())
            .expect("connect");
        assert_eq!(fs.home().expect("home"), home);

        let connects = connector.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].server, server_key("srv", "bob"));
    }

    #[test]
    fn fake_connector_unregistered_server_is_unreachable() {
        let connector = FakeConnector::new();
        let err = connect_err(connector.connect(
            &server_key("nosrv", "bob"),
            &AuthInput::None,
            &known_hosts(),
        ));
        assert!(matches!(err, ConnectError::Unreachable(_)));
    }

    #[test]
    fn fake_connector_required_credentials_accepted_rejected_and_missing() {
        let root = tempfile::tempdir().expect("tempdir");
        let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let connector = FakeConnector::new();
        connector.add_server(endpoint("srv"), local_fs, RemotePath::root());
        connector.require_credentials(&endpoint("srv"), bob_pw());

        assert!(matches!(
            connect_err(connector.connect(
                &server_key("srv", "bob"),
                &AuthInput::None,
                &known_hosts()
            )),
            ConnectError::NeedsCredentials
        ));

        let wrong = Credentials {
            user: "bob".to_string(),
            password: "wrong".to_string(),
        };
        assert!(matches!(
            connect_err(connector.connect(
                &server_key("srv", "bob"),
                &AuthInput::Password(wrong),
                &known_hosts()
            )),
            ConnectError::AuthFailed
        ));

        assert!(connector
            .connect(
                &server_key("srv", "bob"),
                &AuthInput::Password(bob_pw()),
                &known_hosts()
            )
            .is_ok());
    }

    fn host_key(fingerprint: &str) -> HostKeyInfo {
        HostKeyInfo {
            key_type: "ED25519".to_string(),
            key_base64: "AAAA".to_string(),
            fingerprint: fingerprint.to_string(),
        }
    }

    #[test]
    fn fake_connector_offered_host_key_with_nothing_trusted_yet_is_unknown_then_trust_resolves_it()
    {
        let root = tempfile::tempdir().expect("tempdir");
        let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let connector = FakeConnector::new();
        connector.add_server(endpoint("srv"), local_fs, RemotePath::root());
        let k1 = host_key("SHA256:AAAA1111");
        connector.set_host_key(&endpoint("srv"), Some(k1.clone()));

        let err = connect_err(connector.connect(
            &server_key("srv", "bob"),
            &AuthInput::None,
            &known_hosts(),
        ));
        assert!(matches!(err, ConnectError::HostKeyUnknown(k) if *k == k1));

        connector.trust_host_key(&endpoint("srv"));
        assert!(connector
            .connect(&server_key("srv", "bob"), &AuthInput::None, &known_hosts())
            .is_ok());
    }

    #[test]
    fn fake_connector_offered_host_key_differing_from_trusted_is_changed() {
        // MAJOR 3 (reviewer, round 1): the outcome must be DERIVED from
        // comparing what is offered against what is trusted, not scripted
        // directly - this is the one case that distinguishes the two: a
        // key that was trusted once, then a DIFFERENT key offered later
        // (F41.4's "Warning: server key changed").
        let root = tempfile::tempdir().expect("tempdir");
        let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let connector = FakeConnector::new();
        connector.add_server(endpoint("srv"), local_fs, RemotePath::root());
        let k1 = host_key("SHA256:AAAA1111");
        let k2 = host_key("SHA256:BBBB2222");
        connector.set_host_key(&endpoint("srv"), Some(k1.clone()));
        connector.trust_host_key(&endpoint("srv"));

        // The server now offers a different key than the one trusted.
        connector.set_host_key(&endpoint("srv"), Some(k2.clone()));
        let err = connect_err(connector.connect(
            &server_key("srv", "bob"),
            &AuthInput::None,
            &known_hosts(),
        ));
        assert!(matches!(
            err,
            ConnectError::HostKeyChanged { trusted, offered }
                if *trusted == k1 && *offered == k2
        ));

        // Replacing (trusting the newly-offered key) resolves it, exactly
        // as trusting the first one did.
        connector.trust_host_key(&endpoint("srv"));
        assert!(connector
            .connect(&server_key("srv", "bob"), &AuthInput::None, &known_hosts())
            .is_ok());
    }

    #[test]
    fn fake_connector_script_error_is_checked_before_host_key_or_credentials() {
        // MAJOR 4 (reviewer, round 1): 5.21's Test seam description says
        // `FakeConnector` "scripts host keys, accepted credentials, and
        // ANY ConnectError" - F41.24 needs this for texts `connect` itself
        // never produces on its own (a certificate failure, a timeout, a
        // missing SFTP subsystem, SCP's missing shell, ...).
        let root = tempfile::tempdir().expect("tempdir");
        let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let connector = FakeConnector::new();
        connector.add_server(endpoint("srv"), local_fs, RemotePath::root());
        connector.set_host_key(&endpoint("srv"), Some(host_key("SHA256:AAAA1111")));
        connector.require_credentials(&endpoint("srv"), bob_pw());
        connector.script_error(&endpoint("srv"), Some(ConnectError::Timeout));

        let err = connect_err(connector.connect(
            &server_key("srv", "bob"),
            &AuthInput::Password(bob_pw()),
            &known_hosts(),
        ));
        assert!(matches!(err, ConnectError::Timeout));

        connector.script_error(&endpoint("srv"), None);
        let err = connect_err(connector.connect(
            &server_key("srv", "bob"),
            &AuthInput::Password(bob_pw()),
            &known_hosts(),
        ));
        assert!(matches!(err, ConnectError::HostKeyUnknown(_)));
    }

    #[test]
    fn fake_connector_records_shutdown_budgets() {
        let connector = FakeConnector::new();
        connector.shutdown(Duration::from_secs(2));
        connector.shutdown(Duration::from_millis(500));
        assert_eq!(
            connector.shutdowns(),
            vec![Duration::from_secs(2), Duration::from_millis(500)]
        );
    }
}
