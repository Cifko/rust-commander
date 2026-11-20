//! Real-protocol tests for `SystemRemoteConnector`/`SftpFs` (task T203,
//! DESIGN.md 5.21 "Test seam"): an in-process `russh` server, with
//! `russh-sftp`'s server side, listening on `127.0.0.1:0` inside each test
//! and serving a tempdir. No external process, no real server and no
//! window is involved - a loopback socket is allowed by CLAUDE.md's
//! headless rule, which is about visible windows and OS input only.
//!
//! The server runs on its own background thread, with its own
//! `tokio::runtime::Runtime` - entirely separate from `SystemRemoteConnector`'s
//! own lazily-built runtime (Q219), exactly as the real client and a real
//! server would be two unrelated processes. `SystemRemoteConnector::connect`
//! itself is called directly, synchronously, from each test's main thread,
//! the same way a worker thread calls it in the real app.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use russh::keys::PrivateKey;
use russh::server::{
    Auth, ChannelOpenHandle, Config as ServerConfig, Msg, Response, RunningServerHandle,
    Server as ServerTrait, Session,
};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File as SftpFile, FileAttributes, Handle as SftpHandle, Name, OpenFlags, Status,
    StatusCode,
};

use commander::net::Credentials;
use commander::remote::ssh::SystemRemoteConnector;
use commander::remote::{
    AuthInput, ConnectError, HostKeyInfo, KnownHosts, RemoteConnector, RemoteError, RemoteFs,
    RemoteKind, RemotePath, Scheme, ServerKey,
};

// ---- Fixed test host keys (generated once with `ssh-keygen`, not secrets of
// any real account - only ever used to talk to this test's own loopback
// server) -----------------------------------------------------------------

const HOST_KEY_1_PEM: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\n\
QyNTUxOQAAACBWMMGvDszKH4A2AAYWchhDJmuMszRZEDY9COSfE39orAAAAIjsDXna7A15\n\
2gAAAAtzc2gtZWQyNTUxOQAAACBWMMGvDszKH4A2AAYWchhDJmuMszRZEDY9COSfE39orA\n\
AAAEAgkUX1Sx1rDqvSWDCMeteNvvTQHLh0mj5++KPxQu1IGVYwwa8OzMofgDYABhZyGEMm\n\
a4yzNFkQNj0I5J8Tf2isAAAAAAECAwQF\n\
-----END OPENSSH PRIVATE KEY-----\n";
const HOST_KEY_1_BASE64: &str =
    "AAAAC3NzaC1lZDI1NTE5AAAAIFYwwa8OzMofgDYABhZyGEMma4yzNFkQNj0I5J8Tf2is";

// Key 2's own private half is never needed: no test ever runs a server with
// this key, only `host_key_info(HOST_KEY_2_BASE64)` as a previously-trusted
// value for the "changed" test.
const HOST_KEY_2_BASE64: &str =
    "AAAAC3NzaC1lZDI1NTE5AAAAIM3CVDDeBoeak+WaOeNXlMkgLG7m/Bg4MqfBOjpi8S/W";

// Key 3: a second key this file CAN actually run a server with (unlike key
// 2), used by `trust_on_first_use_lifecycle_then_detects_a_host_key_swap`
// below to simulate a MITM/reinstalled host that offers a genuinely
// different key on the very same host and port.
const HOST_KEY_3_PEM: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\n\
QyNTUxOQAAACDq8FsyEAuXqe9po1bqAe9GjU3XNB3anU0o5OPDq9LlLwAAAJg2FIOlNhSD\n\
pQAAAAtzc2gtZWQyNTUxOQAAACDq8FsyEAuXqe9po1bqAe9GjU3XNB3anU0o5OPDq9LlLw\n\
AAAEBuOFEkfp94lM0a3x5Odt+ErAEGmssnfKaqOmMOUfBEQurwWzIQC5ep72mjVuoB70aN\n\
Tdc0HdqdTSjk48Or0uUvAAAADnRlc3Qtb25seS1rZXkzAQIDBAUGBw==\n\
-----END OPENSSH PRIVATE KEY-----\n";
const HOST_KEY_3_BASE64: &str =
    "AAAAC3NzaC1lZDI1NTE5AAAAIOrwWzIQC5ep72mjVuoB70aNTdc0HdqdTSjk48Or0uUv";

// A real RSA host key (MAJOR 1, review round 1): the existing suite above is
// Ed25519-only, so a server whose ONLY host key is RSA exercises a path that
// has never been run against the real fix - `default-features = false` also
// drops russh's own default `rsa` feature, which the fix re-added
// deliberately alongside `ring` (see ssh.rs's own module doc comment).
const RSA_HOST_KEY_PEM: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAABFwAAAAdzc2gtcn\n\
NhAAAAAwEAAQAAAQEAzAgbbkkqRpgCJlyTGkPA2m0k6wGTwa1sY/l65onVUOx4rlKnGNVP\n\
jspXB3m++LehAfhHiaUPQYnZrE/ccY9Bsb/5Efz5srV3+tIia2ZOhnAanUDW+uKiD316sp\n\
PyYcJifKZii7w3tuDLWl7xqiSG9ZO+4kir/24IlCcW/49XYK3A+4mqUfT1U/YHJFD26W+i\n\
8BU/Cv+VbLW7mRwtM5tneJ+wqjZS4hNqZzkiFzWzg9ACtymdp4OjiWJTc9fO1h6aDexsEB\n\
wHWLOXHFoPa6cv/gkghGXSQoLewWYbHV6YcNLaLigmzQvgLUxQFiA1BYN5I2eBsKB8dkLE\n\
yOtph9QfZwAAA8DjlKt845SrfAAAAAdzc2gtcnNhAAABAQDMCBtuSSpGmAImXJMaQ8DabS\n\
TrAZPBrWxj+XrmidVQ7HiuUqcY1U+OylcHeb74t6EB+EeJpQ9BidmsT9xxj0Gxv/kR/Pmy\n\
tXf60iJrZk6GcBqdQNb64qIPfXqyk/JhwmJ8pmKLvDe24MtaXvGqJIb1k77iSKv/bgiUJx\n\
b/j1dgrcD7iapR9PVT9gckUPbpb6LwFT8K/5VstbuZHC0zm2d4n7CqNlLiE2pnOSIXNbOD\n\
0AK3KZ2ng6OJYlNz187WHpoN7GwQHAdYs5ccWg9rpy/+CSCEZdJCgt7BZhsdXphw0touKC\n\
bNC+AtTFAWIDUFg3kjZ4GwoHx2QsTI62mH1B9nAAAAAwEAAQAAAQBiQhc/xhGLfMIwSk33\n\
jKCQMJbibFiFoei8vtVut/tYpQE7ZoedYIEXcZ929K1BJ2HtSm3dPnX56JLBNpahw81t9l\n\
dTT+LKqzUUQGWeFl+Dw/I1QBgoK8PDNPlFjhVg+hWnFRQJWoP0WQ7lvyqf90ZddyEq5beb\n\
ZBjSjH65ZYU9g6PAk9MC3JBoDZ6mSKIMRKdo7Tbywh4VxB3U9YwnswhwhIaUA9+TDnUVTv\n\
qKmwT+GKguMgx3nobC4aYA8ofqXdNtgF05FqsM87+UYvZ/8gZ1jsbenRCnJv0HRUSsRNUy\n\
IS9ndN9rl/ihcpqLx/r1ptquemcFjKFRjDezkpAGEOKRAAAAgQDV9EOG0tKUznNYMfVxdX\n\
xnmKCnRDqT42WuU2O4ND0pe3gPqy5K4CNMiyWs+MaYkcXnQ8HiDAifhNjAkzVDrhef0hFW\n\
wACbujN5jJBmdhEMpzDp2ajUQO/TLDYf3dkURH8qvi3g0XrVpMlPDWD4BMJkI8oOk5QQev\n\
5T681OGyjVDAAAAIEA7tSHuOBSzUyKXn2k8m0pIVuKkAaquZmLvlKtNrYk3c8KbtHHdmps\n\
y6MfLaVouScJOqZ7y9wCvtQ5nwZp4sELxyt4P318g+jAdNoee6nDjEDpAZ+Gd3C1eFpXiY\n\
ub0WCrpm45DQ+6KTZsuKjqEdrpJAkm0TFNoRo9MIynrmjYtJEAAACBANqzI6PjO8Z4oKvu\n\
zEwVVtlD4SEVjxw0OGsVTyuXfoauYY1Ke/ryEnkVYfiNWYbztinf56BYDbMoSx4Fi6q5OI\n\
75s7kfg75ojt0RzPuLWHktzLCj3LZhZqWCXmlCvv1us6JdR6euS08jZMKo8ypswT0o6KrR\n\
5/UCcBvdFhKP7TB3AAAACXRlc3Qtb25seQE=\n\
-----END OPENSSH PRIVATE KEY-----\n";
const RSA_HOST_KEY_BASE64: &str = "AAAAB3NzaC1yc2EAAAADAQABAAABAQDMCBtuSSpGmAImXJMaQ8DabSTrAZPBrWxj+XrmidVQ7HiuUqcY1U+OylcHeb74t6EB+EeJpQ9BidmsT9xxj0Gxv/kR/PmytXf60iJrZk6GcBqdQNb64qIPfXqyk/JhwmJ8pmKLvDe24MtaXvGqJIb1k77iSKv/bgiUJxb/j1dgrcD7iapR9PVT9gckUPbpb6LwFT8K/5VstbuZHC0zm2d4n7CqNlLiE2pnOSIXNbOD0AK3KZ2ng6OJYlNz187WHpoN7GwQHAdYs5ccWg9rpy/+CSCEZdJCgt7BZhsdXphw0touKCbNC+AtTFAWIDUFg3kjZ4GwoHx2QsTI62mH1B9n";
const SSH_RSA: &str = "ssh-rsa";

const SSH_ED25519: &str = "ssh-ed25519";

fn load_host_key(pem: &str) -> PrivateKey {
    PrivateKey::from_openssh(pem).expect("parse fixed test host key")
}

/// The `SHA256:<base64>` fingerprint, computed the same way
/// `remote::known_hosts`'s own (private) `fingerprint_of` does - duplicated
/// here since this is a different crate and that helper is not `pub`.
fn fingerprint_of(key_base64: &str) -> String {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let raw = STANDARD.decode(key_base64).expect("valid base64 test key");
    let hash = Sha256::digest(&raw);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(hash))
}

fn host_key_info(key_base64: &str) -> HostKeyInfo {
    host_key_info_typed(SSH_ED25519, key_base64)
}

fn host_key_info_typed(key_type: &str, key_base64: &str) -> HostKeyInfo {
    HostKeyInfo {
        key_type: key_type.to_string(),
        key_base64: key_base64.to_string(),
        fingerprint: fingerprint_of(key_base64),
    }
}

// ---- The server-side SFTP handler, backed by a real tempdir --------------

struct FsHandler {
    root: PathBuf,
    dirs: HashMap<String, (Vec<SftpFile>, bool)>,
    files: HashMap<String, std::fs::File>,
    next: u64,
    /// A single sftp-absolute path (e.g. `"/secret.txt"`) this handler's
    /// `open` always refuses with `PermissionDenied`, regardless of the
    /// file's own real on-disk permissions - a scripted stand-in for a real
    /// permission error (the real-protocol `PermissionDenied` mapping test
    /// below), since this is the test's OWN server, never the proprietary
    /// reference binary.
    deny: Option<String>,
}

impl FsHandler {
    fn new(root: PathBuf, deny: Option<String>) -> Self {
        FsHandler {
            root,
            dirs: HashMap::new(),
            files: HashMap::new(),
            next: 0,
            deny,
        }
    }

    fn local_path(&self, sftp_path: &str) -> PathBuf {
        let trimmed = sftp_path.trim_start_matches('/');
        if trimmed.is_empty() {
            self.root.clone()
        } else {
            self.root.join(trimmed)
        }
    }

    fn next_handle(&mut self) -> String {
        self.next += 1;
        format!("h{}", self.next)
    }
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en".to_string(),
    }
}

impl russh_sftp::server::Handler for FsHandler {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let resolved = if path == "." || path.is_empty() {
            "/".to_string()
        } else {
            path
        };
        Ok(Name {
            id,
            files: vec![SftpFile::dummy(resolved)],
        })
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<SftpHandle, Self::Error> {
        let local = self.local_path(&path);
        let read = std::fs::read_dir(&local).map_err(|_| StatusCode::NoSuchFile)?;
        let mut files = Vec::new();
        for entry in read {
            let entry = entry.map_err(|_| StatusCode::Failure)?;
            let meta = entry.metadata().map_err(|_| StatusCode::Failure)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            files.push(SftpFile::new(name, FileAttributes::from(&meta)));
        }
        let handle = self.next_handle();
        self.dirs.insert(handle.clone(), (files, false));
        Ok(SftpHandle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        let Some((files, served)) = self.dirs.get_mut(&handle) else {
            return Err(StatusCode::Failure);
        };
        if *served {
            return Err(StatusCode::Eof);
        }
        *served = true;
        Ok(Name {
            id,
            files: std::mem::take(files),
        })
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        self.dirs.remove(&handle);
        self.files.remove(&handle);
        Ok(ok_status(id))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<SftpHandle, Self::Error> {
        if self.deny.as_deref() == Some(filename.as_str()) {
            return Err(StatusCode::PermissionDenied);
        }
        let local = self.local_path(&filename);
        let opts: std::fs::OpenOptions = pflags.into();
        let file = opts.open(&local).map_err(|_| StatusCode::NoSuchFile)?;
        let handle = self.next_handle();
        self.files.insert(handle.clone(), file);
        Ok(SftpHandle { id, handle })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let file = self.files.get_mut(&handle).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| StatusCode::Failure)?;
        let mut buf = vec![0u8; len as usize];
        let n = file.read(&mut buf).map_err(|_| StatusCode::Failure)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let file = self.files.get_mut(&handle).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| StatusCode::Failure)?;
        file.write_all(&data).map_err(|_| StatusCode::Failure)?;
        Ok(ok_status(id))
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let local = self.local_path(&path);
        let meta = std::fs::metadata(&local).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.stat(id, path).await
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let local = self.local_path(&path);
        if let Some(mtime) = attrs.mtime {
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(mtime as u64);
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&local)
                .map_err(|_| StatusCode::Failure)?;
            file.set_modified(time).map_err(|_| StatusCode::Failure)?;
        }
        Ok(ok_status(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        let local = self.local_path(&filename);
        std::fs::remove_file(&local).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(ok_status(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        let old = self.local_path(&oldpath);
        let new = self.local_path(&newpath);
        std::fs::rename(&old, &new).map_err(|_| StatusCode::Failure)?;
        Ok(ok_status(id))
    }
}

// ---- The server-side SSH handler: auth + the "sftp" subsystem ------------

#[derive(Clone)]
struct TestSshServer {
    root: PathBuf,
    accept_user: String,
    accept_password: String,
    reject_password: bool,
    kbdint_rounds_required: u32,
    deny_path: Option<String>,
    shell_flavor: ShellFlavor,
    open_channels: Arc<AtomicUsize>,
}

impl ServerTrait for TestSshServer {
    type Handler = SshSession;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Self::Handler {
        SshSession {
            channels: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            root: self.root.clone(),
            accept_user: self.accept_user.clone(),
            accept_password: self.accept_password.clone(),
            reject_password: self.reject_password,
            kbdint_rounds_required: self.kbdint_rounds_required,
            kbdint_round: 0,
            deny_path: self.deny_path.clone(),
            exec_states: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            shell_flavor: self.shell_flavor,
            open_channels: self.open_channels.clone(),
        }
    }
}

struct SshSession {
    channels: Arc<tokio::sync::Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    root: PathBuf,
    accept_user: String,
    accept_password: String,
    /// See `FsHandler::deny`'s own doc comment - threaded through from
    /// `ServerScript::deny_path`.
    deny_path: Option<String>,
    /// When true, `auth_password` always refuses, regardless of the
    /// credentials given - used to exercise the F41.5 fallback to
    /// keyboard-interactive on a server that still advertises `password`
    /// (review round 1, MINOR 6b), unlike `ServerMethods::OnlyKeyboardInteractive`
    /// which omits `password` from the advertised methods entirely instead.
    reject_password: bool,
    /// How many correctly-answered keyboard-interactive rounds this server
    /// demands before it accepts (review round 1, MAJOR 2's own regression
    /// test: a server that keeps prompting for more than one round, to
    /// prove the LAST round's reply is actually read).
    kbdint_rounds_required: u32,
    /// How many rounds have already been answered correctly so far - reset
    /// per connection (`new_client`), mutated by `auth_keyboard_interactive`.
    kbdint_round: u32,
    /// T204's own minimal test exec handler (5.21 "Test seam" extended for
    /// SCP): one state machine per exec'd `scp -t -p` upload, keyed by the
    /// channel it runs on. `scp -f` downloads and `LC_ALL=C pwd` need no
    /// state at all - they are answered in full, synchronously, from
    /// `exec_request` itself.
    exec_states: Arc<tokio::sync::Mutex<HashMap<ChannelId, ScpSinkState>>>,
    /// T204 tester pass: which shell-quoting grammar `shell_tokenize` uses
    /// when parsing an `mkdir`/`rm`/`rmdir`/`mv`/`scp` command line this
    /// handler receives - see `ShellFlavor`'s own doc comment.
    shell_flavor: ShellFlavor,
    /// T204 tester pass (review MAJOR M4's own regression, taken further):
    /// how many `scp -t -p` upload exec channels are currently open on this
    /// connection - incremented right when an upload's state is inserted,
    /// decremented in `channel_eof` once that state is removed (which only
    /// happens once the real exec channel is about to close). A test
    /// driving several uploads through the SAME session asserts this is
    /// back to 0 between each one, proving no channel is left open past
    /// the point production code's own `finish()` call returns.
    open_channels: Arc<AtomicUsize>,
}

/// Where a single scripted `scp -t -p` upload, or `scp -f` download
/// (T204's own loopback test) is up to, matching the REAL (review round
/// 1's BLOCKER B3 fix) `scp` acking discipline: an ack after every `T`/`C`
/// record, not just once at the end.
enum ScpSinkPhase {
    // `scp -t -p` (sink/upload):
    AwaitingT,
    AwaitingC,
    ReceivingData {
        remaining: u64,
    },
    // `scp -f` (source/download):
    SourceAwaitingInitial,
    /// T204 tester pass (item 2): real `scp -f` commonly sends a `T`
    /// record (the preserved mtime) before its `C` record - this test
    /// server now always does the same, from the file's own real mtime, so
    /// every scripted download here is at least a two-record exchange
    /// (`T` then `C`), not just the single-`C`-record shape the loopback
    /// test previously only ever exercised.
    SourceAwaitingTAck,
    SourceAwaitingCAck,
    // Shared: wait for the client's own trailing `\0` before the next
    // step, which differs by direction - see `ScpSinkState::is_upload`'s
    // own doc comment.
    AwaitingFinalAck,
    // Sink (upload) flow only, after sending the ack for
    // `AwaitingFinalAck`: real `sink()` loops back to read another
    // control byte and only exits once ITS OWN stdin reaches EOF
    // (review round 1's MAJOR M4) - this phase just waits for that EOF
    // (handled by `channel_eof`, not `data`); any stray byte arriving
    // here is ignored.
    AwaitingClientEof,
}

struct ScpSinkState {
    phase: ScpSinkPhase,
    buf: Vec<u8>,
    /// Sink (upload) flow only: bytes received so far.
    collected: Vec<u8>,
    /// Sink (upload) flow only: where to write `collected` once complete.
    dest: PathBuf,
    /// Source (download) flow only: the `T` line to send once the
    /// client's initial `\0` arrives (T204 tester pass, item 2) - always
    /// populated now, from the file's own real mtime.
    t_line: Vec<u8>,
    /// Source (download) flow only: the `C` line to send once the
    /// client's `T`-record ack arrives.
    c_line: Vec<u8>,
    /// Source (download) flow only: the file's bytes plus the trailing
    /// status byte, sent once the client acks the `C` line.
    data_and_status: Vec<u8>,
    /// `true` for `scp -t -p` (upload), `false` for `scp -f` (download) -
    /// the two directions close the channel differently once the final
    /// ack is exchanged (review round 1's MAJOR M4): the upload side
    /// (acting as `sink()`) must wait for the CLIENT's own EOF before the
    /// (virtual) remote `scp -t` process can exit, while the download
    /// side (acting as `source()`) exits on its own right after reading
    /// that one ack byte.
    is_upload: bool,
}

/// T204 independent acceptance pass (item 1): which shell-quoting grammar
/// [`shell_tokenize`] uses. Both treat a single-quoted region as ending at
/// the next `'` and an UNQUOTED `\` as escaping (and consuming) the very
/// next character - the one place they differ is a `\` encountered WHILE
/// already inside a single-quoted region: [`ShellFlavor::Posix`] (every
/// POSIX `sh`/`bash`/`dash`) takes it completely literally, exactly like
/// every other character there, while [`ShellFlavor::FishLike`] mirrors
/// `fish`'s own documented single-quote rule (review round 1's BLOCKER
/// B1): only `\\` and `\'` are recognised as escapes even inside a quoted
/// region (and are consumed as `\`/`'` without ending the quote), any
/// other `\` stays a literal backslash. `posix_quote`'s own fix (escaping
/// `\` exactly like `'`) means a quoted result this test sends to the
/// server never contains a raw `\` inside any quoted region at all, so
/// both flavours must always tokenize the SAME wire command identically -
/// which is exactly what makes a login shell's exact choice of grammar
/// irrelevant to this module's safety.
#[derive(Clone, Copy)]
enum ShellFlavor {
    Posix,
    FishLike,
}

/// A real, from-scratch shell-word tokenizer (deliberately NOT calling or
/// inverting `posix_quote` itself) for one full command line: splits on
/// unquoted whitespace, honours single-quoted regions per `flavor`
/// ([`ShellFlavor`]'s own doc comment), and treats an unquoted `\` as
/// escaping the very next character. Used by `exec_request`'s own
/// `mkdir`/`rm -f`/`rm -rf`/`rmdir`/`mv`/`scp -t -p`/`scp -f` handlers
/// (T204 tester pass, item 1) to parse the REAL command string a real exec
/// channel carried, the same way a real login shell's own word-splitting
/// and quote removal would - replacing the old `unquote_simple` helper's
/// naive "just trim the first and last character" approach, which could
/// never have caught a quoting bug (an adversarial name is never just one
/// already-isolated quoted token in a vacuum; a real shell's word
/// splitting is the exact mechanism a broken quote lets an attacker
/// escape).
fn shell_tokenize(cmd: &str, flavor: ShellFlavor) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut have_token = false;
    let mut in_quotes = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            have_token = true;
            match c {
                '\'' => in_quotes = false,
                '\\' if matches!(flavor, ShellFlavor::FishLike) => match chars.peek() {
                    Some('\\') | Some('\'') => current.push(chars.next().unwrap()),
                    _ => current.push('\\'),
                },
                other => current.push(other),
            }
        } else if c == '\'' {
            in_quotes = true;
            have_token = true;
        } else if c.is_whitespace() {
            if have_token {
                tokens.push(std::mem::take(&mut current));
                have_token = false;
            }
        } else if c == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
                have_token = true;
            }
        } else {
            current.push(c);
            have_token = true;
        }
    }
    if have_token {
        tokens.push(current);
    }
    tokens
}

/// T204 independent acceptance pass (item 1): a POSIX remote filesystem
/// (what `ScpFs`/`posix_quote` are designed for) treats `\`, `:`, `*`,
/// `?`, `"`, `<`, `>` and `|` as perfectly ordinary name bytes with no
/// special meaning at all - but THIS test's own backing store is a real
/// directory on whatever OS is actually running `cargo test`, and on
/// Windows specifically every one of those is either a path separator or
/// outright rejected within a single path component. Escaping exactly
/// those bytes as `%XX` (never seen by the production code, the wire
/// protocol, or `shell_tokenize` itself - this only decides how to name
/// the REAL backing file on disk) lets this test still store a distinct,
/// round-trippable file for an adversarial name containing one of them,
/// on every OS this suite runs on. Applied consistently by every
/// `exec_request` command handler below AND by every test's own on-disk
/// assertions (`windows_safe_component`-wrapped the same way).
fn windows_safe_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            let mut buf = [0u8; 4];
            for byte in ch.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// One already-`shell_tokenize`d path token (always sftp-absolute, e.g.
/// `"/a b"`) to the real local path under `root` - mirrors `FsHandler::
/// local_path`'s own reason: joining a `PathBuf` with a leading `/` would
/// replace the base entirely instead of appending to it. Every segment is
/// passed through `windows_safe_component` (item 1's own doc comment).
fn local_path_from_token(root: &Path, token: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for segment in token.split('/').filter(|s| !s.is_empty()) {
        path = path.join(windows_safe_component(segment));
    }
    path
}

/// T204 independent acceptance pass (items 5/6): a from-scratch, test-only
/// stand-in for `ls -lanL --full-time`'s own row shape, read from a REAL
/// directory - including GNU `ls -lanL`'s own documented behaviour for a
/// dangling symlink it could not dereference under `-L` (review round 1's
/// MAJOR M2/M3): a `l?????????` placeholder row, plus exit status 1
/// instead of 0, while every other, readable entry still gets its own
/// normal row. Returns `(stdout, exit_status)`.
fn fake_ls_lanl(dir: &Path) -> (Vec<u8>, i32) {
    let read_dir = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return (Vec::new(), 2),
    };
    let mut entries: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());

    let mut out = String::new();
    let mut status = 0;
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let is_symlink = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        if is_symlink {
            match std::fs::metadata(&path) {
                Ok(meta) => out.push_str(&format_row(&meta, &name)),
                Err(_) => {
                    status = 1;
                    out.push_str(&format!("l????????? ? ? ? ? ? {name}\n"));
                }
            }
        } else if let Ok(meta) = entry.metadata() {
            out.push_str(&format_row(&meta, &name));
        }
    }
    (out.into_bytes(), status)
}

/// One GNU `ls -lanL --full-time` row for a real, readable `std::fs`
/// entry: `perm links uid gid size YYYY-MM-DD HH:MM:SS.NNNNNNNNN +0000
/// name` - permission bits and uid/gid are fixed placeholders (irrelevant
/// to `parse_ls`, which only reads the type character, size, date and
/// name), matching `full_time_regex`'s own expected shape in `scp.rs`.
fn format_row(meta: &std::fs::Metadata, name: &str) -> String {
    let perm = if meta.is_dir() {
        "drwxr-xr-x"
    } else {
        "-rw-r--r--"
    };
    let size = if meta.is_dir() { 0 } else { meta.len() };
    let modified: DateTime<Utc> = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH).into();
    format!(
        "{perm} 1 0 0 {size} {} {}.000000000 +0000 {name}\n",
        modified.format("%Y-%m-%d"),
        modified.format("%H:%M:%S")
    )
}

/// Parses a `C<mode> <size> <name>` control line's `size` field.
fn parse_c_size(line: &str) -> Option<u64> {
    let rest = line.strip_prefix('C')?;
    let mut parts = rest.splitn(3, ' ');
    let _mode = parts.next()?;
    parts.next()?.parse().ok()
}

/// Emulates how a POSIX shell parses ONE already-whitespace-delimited
/// command-line token (T204's own quoting-probe test handler, BLOCKER B1):
/// toggles in/out of single-quoting on every `'`, and treats a `\` outside
/// quotes as escaping the next character - exactly `posix_quote`'s own
/// inverse, used here only to prove the production code's own quoting
/// survives a real(istic) shell's parsing.
fn posix_sh_unquote(token: &str) -> String {
    let mut out = String::new();
    let mut in_quotes = false;
    let mut chars = token.chars();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '\'' {
                in_quotes = false;
            } else {
                out.push(c);
            }
        } else if c == '\'' {
            in_quotes = true;
        } else if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

impl SshSession {
    /// Shared tail for the real `mkdir`/`rm -f`/`rm -rf`/`rmdir`/`mv`
    /// command handlers (T204 tester pass, items 1 and 4): success/failure
    /// is reported the same way `LC_ALL=C pwd`'s own handler already does
    /// (review round 1's BLOCKER B2 order: `Eof` before the `exit-status`
    /// request, then `Close`).
    fn finish_simple_exec(
        &self,
        channel: ChannelId,
        session: &mut Session,
        status: i32,
    ) -> Result<(), anyhow::Error> {
        session.channel_success(channel)?;
        session.eof(channel)?;
        session.exit_status_request(channel, status as u32)?;
        session.close(channel)?;
        Ok(())
    }
}

impl russh::server::Handler for SshSession {
    type Error = anyhow::Error;

    // Note: whether a scripted server offers `password` at all is decided
    // once, at startup, via `ServerConfig::methods` (`start_test_server`) -
    // never per attempt here. Returning `Auth::UnsupportedMethod` from
    // either of these two handlers (rather than omitting the method from
    // `ServerConfig::methods` up front) turned out, in an earlier version of
    // this test file, to make `russh`'s own server session treat it as a
    // hard protocol error and drop the whole connection outright, rather
    // than as an ordinary rejection the client could recover from by trying
    // its next method - so both handlers below only ever accept or reject,
    // plainly, regardless of which methods the server was configured to
    // advertise. `reject_password` is the one deliberate exception: it
    // still answers normally (a plain `Auth::reject()`, never
    // `UnsupportedMethod`), it just always does.
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if !self.reject_password && user == self.accept_user && password == self.accept_password {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let prompt = || Auth::Partial {
            name: "".into(),
            instructions: "".into(),
            prompts: vec![("Password: ".into(), false)].into(),
        };
        match response {
            None => Ok(prompt()),
            Some(mut responses) => {
                let answer = responses
                    .next()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                if user != self.accept_user || answer != self.accept_password {
                    return Ok(Auth::reject());
                }
                self.kbdint_round += 1;
                if self.kbdint_round < self.kbdint_rounds_required {
                    // MAJOR 2's own regression test: keep prompting for
                    // more rounds, so the real `russh` wire reply to the
                    // FINAL round is a genuine `Success`, not just the
                    // test's own bookkeeping.
                    Ok(prompt())
                } else {
                    Ok(Auth::Accept)
                }
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // MAJOR M4: an upload's own exec state is still present (in
        // `AwaitingClientEof`) right up until the client sends EOF on its
        // own exec channel - that is the signal the (virtual) remote
        // `scp -t` process exits on, so the exit-status request belongs
        // HERE, not any earlier. A channel with no exec state at all (the
        // sftp subsystem's own channel, or a `scp -f`/`pwd`/`printf`
        // exec that already closed itself) just closes as before.
        if self.exec_states.lock().await.remove(&channel).is_some() {
            // T204 tester pass, item 3: this removal is reached only for an
            // upload's own `AwaitingClientEof` state (every download state
            // is already removed earlier, from `data`'s own "finished"
            // branch) - decrementing here, exactly where the (virtual)
            // remote `scp -t` process is now considered gone, is what lets
            // a test prove the channel is fully closed by the time
            // production code's own blocking `finish()` call returns.
            self.open_channels.fetch_sub(1, Ordering::SeqCst);
            session.eof(channel)?;
            session.exit_status_request(channel, 0)?;
        }
        session.close(channel)?;
        Ok(())
    }

    /// T204's own minimal test exec handler (5.21 "Test seam" extended for
    /// SCP, per that task's own instructions): just enough to drive
    /// `ScpFs`'s `home` (`LC_ALL=C pwd`) and quoting probe (`printf '%s'`,
    /// both used by `connect_scp`'s own shell-compatibility checks) and
    /// one `scp -t -p` upload / `scp -f` download, matching `ScpFs`'s own
    /// (review round 1, BLOCKER B3's revised) acking discipline. Everything
    /// else is refused outright - this loopback server exists only to
    /// prove the wire protocol round-trips, not to be a general SCP
    /// server.
    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        if command == "LC_ALL=C pwd" {
            session.channel_success(channel)?;
            session.data(channel, b"/\n".to_vec())?;
            // Review round 1's BLOCKER B2: `Eof` before the `exit-status`
            // request, then `Close` - the exact order a real server
            // commonly uses, so this stays caught by the test going
            // forward rather than the client's own bug going unexercised.
            session.eof(channel)?;
            session.exit_status_request(channel, 0)?;
            session.close(channel)?;
            return Ok(());
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C printf '%s' ") {
            let unquoted = posix_sh_unquote(rest);
            session.channel_success(channel)?;
            session.data(channel, unquoted.into_bytes())?;
            session.eof(channel)?;
            session.exit_status_request(channel, 0)?;
            session.close(channel)?;
            return Ok(());
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C scp -t -p -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            if tokens.len() != 1 {
                // T204 tester pass, item 1: a real shell would have split
                // this into more (or fewer) words than the ONE path
                // `posix_quote` was meant to produce - a quoting bug, not a
                // well-formed single-path command. Fail loudly rather than
                // silently guessing which token was "the" path.
                session.channel_failure(channel)?;
                return Ok(());
            }
            let dest = local_path_from_token(&self.root, &tokens[0]);
            session.channel_success(channel)?;
            self.exec_states.lock().await.insert(
                channel,
                ScpSinkState {
                    phase: ScpSinkPhase::AwaitingT,
                    buf: Vec::new(),
                    collected: Vec::new(),
                    dest,
                    t_line: Vec::new(),
                    c_line: Vec::new(),
                    data_and_status: Vec::new(),
                    is_upload: true,
                },
            );
            // T204 tester pass, item 3: tracks how many `scp -t -p` exec
            // channels this connection currently has open - see
            // `open_channels`'s own doc comment.
            self.open_channels.fetch_add(1, Ordering::SeqCst);
            session.data(channel, vec![0u8])?;
            return Ok(());
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C scp -f -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            if tokens.len() != 1 {
                session.channel_failure(channel)?;
                return Ok(());
            }
            let local = local_path_from_token(&self.root, &tokens[0]);
            let name = local
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let bytes = std::fs::read(&local).unwrap_or_default();
            // T204 tester pass, item 2: real `scp -f` commonly sends a `T`
            // record (the file's own preserved mtime) before its `C`
            // record - always doing the same here, from the file's real
            // mtime, makes every download through this test server at
            // least a two-record (`T` then `C`) exchange, not the
            // single-`C`-record shape the loopback test previously only
            // ever exercised.
            let mtime = std::fs::metadata(&local)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let t_line = format!("T{mtime} 0 {mtime} 0\n").into_bytes();
            let c_line = format!("C0644 {} {name}\n", bytes.len()).into_bytes();
            let mut data_and_status = bytes;
            data_and_status.push(0);
            session.channel_success(channel)?;
            // Review round 1's BLOCKER B3: real `scp -f`/`source()` waits
            // for the client's initial `\0`, THEN waits for an ack after
            // every `T`/`C` record it sends, before ever sending file data
            // - nothing is sent here yet; `data` (below) drives the rest
            // once those acks actually arrive.
            self.exec_states.lock().await.insert(
                channel,
                ScpSinkState {
                    phase: ScpSinkPhase::SourceAwaitingInitial,
                    buf: Vec::new(),
                    collected: Vec::new(),
                    dest: PathBuf::new(),
                    t_line,
                    c_line,
                    data_and_status,
                    is_upload: false,
                },
            );
            return Ok(());
        }
        // T204 tester pass (items 1 and 4): real `mkdir`/`rm -f`/`rm -rf`/
        // `rmdir`/`mv` commands, parsed with the same real shell-word
        // grammar as `scp -t -p`/`scp -f` above, and executed as real
        // `std::fs` operations against this server's own tempdir - rather
        // than the earlier version of this file, which never exercised
        // these commands through the real loopback server at all.
        if let Some(rest) = command.strip_prefix("LC_ALL=C mkdir -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            let status = if tokens.len() == 1 {
                let local = local_path_from_token(&self.root, &tokens[0]);
                i32::from(std::fs::create_dir(&local).is_err())
            } else {
                1
            };
            return self.finish_simple_exec(channel, session, status);
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C rm -f -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            if tokens.len() == 1 {
                let local = local_path_from_token(&self.root, &tokens[0]);
                let _ = std::fs::remove_file(&local); // `rm -f`: ignore "missing".
            }
            return self.finish_simple_exec(channel, session, 0);
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C rm -rf -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            let status = if tokens.len() == 1 {
                let local = local_path_from_token(&self.root, &tokens[0]);
                if !local.exists() {
                    0
                } else if local.is_dir() {
                    i32::from(std::fs::remove_dir_all(&local).is_err())
                } else {
                    i32::from(std::fs::remove_file(&local).is_err())
                }
            } else {
                1
            };
            return self.finish_simple_exec(channel, session, status);
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C rmdir -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            let status = if tokens.len() == 1 {
                let local = local_path_from_token(&self.root, &tokens[0]);
                // T204 tester pass, item 4: a genuinely non-recursive
                // `std::fs::remove_dir` - it fails on its own (both on
                // Unix's `ENOTEMPTY` and Windows's `ERROR_DIR_NOT_EMPTY`)
                // when `local` is not already empty, giving the exact
                // "already empty" contract `ScpFs::remove_dir`/`rmdir`
                // relies on, with no risk of ever behaving like `rm -rf`.
                i32::from(std::fs::remove_dir(&local).is_err())
            } else {
                1
            };
            return self.finish_simple_exec(channel, session, status);
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C mv -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            let status = if tokens.len() == 2 {
                let from = local_path_from_token(&self.root, &tokens[0]);
                let to = local_path_from_token(&self.root, &tokens[1]);
                i32::from(std::fs::rename(&from, &to).is_err())
            } else {
                1
            };
            return self.finish_simple_exec(channel, session, status);
        }
        if let Some(rest) = command.strip_prefix("LC_ALL=C ls -lanL --full-time -- ") {
            let tokens = shell_tokenize(rest, self.shell_flavor);
            if tokens.len() == 1 {
                let local = local_path_from_token(&self.root, &tokens[0]);
                let (stdout, status) = fake_ls_lanl(&local);
                session.channel_success(channel)?;
                if !stdout.is_empty() {
                    session.data(channel, stdout)?;
                }
                session.eof(channel)?;
                session.exit_status_request(channel, status as u32)?;
                session.close(channel)?;
                return Ok(());
            }
        }
        session.channel_failure(channel)?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let mut finished = false;
        {
            let mut states = self.exec_states.lock().await;
            if let Some(state) = states.get_mut(&channel) {
                state.buf.extend_from_slice(data);
                loop {
                    match state.phase {
                        ScpSinkPhase::AwaitingT => {
                            let Some(pos) = state.buf.iter().position(|&b| b == b'\n') else {
                                break;
                            };
                            state.buf.drain(..=pos);
                            session.data(channel, vec![0u8])?;
                            state.phase = ScpSinkPhase::AwaitingC;
                        }
                        ScpSinkPhase::AwaitingC => {
                            let Some(pos) = state.buf.iter().position(|&b| b == b'\n') else {
                                break;
                            };
                            let line: Vec<u8> = state.buf.drain(..=pos).collect();
                            let text =
                                String::from_utf8_lossy(&line[..line.len().saturating_sub(1)])
                                    .into_owned();
                            let size = parse_c_size(&text).unwrap_or(0);
                            session.data(channel, vec![0u8])?;
                            state.phase = ScpSinkPhase::ReceivingData { remaining: size };
                        }
                        ScpSinkPhase::ReceivingData { remaining } => {
                            let take = (remaining as usize).min(state.buf.len());
                            state.collected.extend(state.buf.drain(..take));
                            let left = remaining - take as u64;
                            if left > 0 {
                                state.phase = ScpSinkPhase::ReceivingData { remaining: left };
                                break;
                            }
                            let _ = std::fs::write(&state.dest, &state.collected);
                            // Review round 2: real `sink()` does NOT ack
                            // here - it only acks once it has read the
                            // file's own trailing status byte (sent by
                            // `source()` separately, right after the raw
                            // data). An ack sent at this point, before
                            // that byte has even been read, would make
                            // the round-trip test pass even if the client
                            // never sent its trailing `\0` at all. No
                            // `session.data` call here: just advance to
                            // `AwaitingFinalAck`, which still has
                            // `state.buf`'s own leftover bytes (if the
                            // trailing status arrived in the same `data`
                            // call as the last of the file) to check on
                            // the next loop iteration - this match arm
                            // falls through without a `break`.
                            state.phase = ScpSinkPhase::AwaitingFinalAck;
                        }
                        ScpSinkPhase::SourceAwaitingInitial => {
                            if state.buf.is_empty() {
                                break;
                            }
                            state.buf.clear();
                            // T204 tester pass, item 2: send the `T` record
                            // first (not the `C` record directly) - the
                            // client's ack for it is handled by the new
                            // `SourceAwaitingTAck` phase below, making this
                            // a genuine two-record exchange before any file
                            // data flows, exercising BLOCKER B3's
                            // per-record acking beyond the single `C`
                            // record this loopback test previously only
                            // ever sent.
                            let t_line = std::mem::take(&mut state.t_line);
                            session.data(channel, t_line)?;
                            state.phase = ScpSinkPhase::SourceAwaitingTAck;
                        }
                        ScpSinkPhase::SourceAwaitingTAck => {
                            if state.buf.is_empty() {
                                break;
                            }
                            state.buf.clear();
                            let c_line = std::mem::take(&mut state.c_line);
                            session.data(channel, c_line)?;
                            state.phase = ScpSinkPhase::SourceAwaitingCAck;
                        }
                        ScpSinkPhase::SourceAwaitingCAck => {
                            if state.buf.is_empty() {
                                break;
                            }
                            state.buf.clear();
                            let payload = std::mem::take(&mut state.data_and_status);
                            session.data(channel, payload)?;
                            state.phase = ScpSinkPhase::AwaitingFinalAck;
                        }
                        ScpSinkPhase::AwaitingFinalAck => {
                            if state.buf.is_empty() {
                                break;
                            }
                            state.buf.clear();
                            if state.is_upload {
                                // MAJOR M4: send the ack for the completed
                                // file, then wait for the CLIENT's own EOF
                                // (`channel_eof`, below) before exiting -
                                // mirrors real `sink()` looping back to
                                // read another control byte and only
                                // returning once ITS stdin reaches EOF.
                                session.data(channel, vec![0u8])?;
                                state.phase = ScpSinkPhase::AwaitingClientEof;
                            } else {
                                // Download: real `source()` exits on its
                                // own right after reading this one ack
                                // byte - no need to wait for anything else
                                // from the client.
                                finished = true;
                            }
                            break;
                        }
                        ScpSinkPhase::AwaitingClientEof => break,
                    }
                }
            }
        }
        if finished {
            self.exec_states.lock().await.remove(&channel);
            // Review round 1's BLOCKER B2: `Eof` before the `exit-status`
            // request, then `Close` - the order a real server commonly
            // uses.
            session.eof(channel)?;
            session.exit_status_request(channel, 0)?;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp" {
            let channel = self.channels.lock().await.remove(&channel_id);
            if let Some(channel) = channel {
                let handler = FsHandler::new(self.root.clone(), self.deny_path.clone());
                session.channel_success(channel_id)?;
                russh_sftp::server::run(channel.into_stream(), handler).await;
            } else {
                session.channel_failure(channel_id)?;
            }
        } else {
            session.channel_failure(channel_id)?;
        }
        Ok(())
    }
}

// ---- Spinning the loopback server up on its own thread/runtime -----------

struct TestServer {
    port: u16,
    handle: RunningServerHandle,
    thread: Option<std::thread::JoinHandle<()>>,
    /// T204 tester pass, item 3: how many `scp -t -p` upload exec channels
    /// are currently open on this server - see `SshSession::open_channels`'
    /// own doc comment.
    open_channels: Arc<AtomicUsize>,
}

impl TestServer {
    fn server_key(&self, user: &str) -> ServerKey {
        ServerKey {
            scheme: Scheme::Sftp,
            user: user.to_string(),
            host: "127.0.0.1".to_string(),
            host_shown: "127.0.0.1".to_string(),
            port: self.port,
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.shutdown(String::new());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Which authentication methods a scripted server advertises via
/// `ServerConfig::methods` (decided once, at startup - never per attempt,
/// see `SshSession`'s own doc comment).
enum ServerMethods {
    /// Every method `russh` servers support by default (`none`, `password`,
    /// `publickey`, `hostbased`, `keyboard-interactive`).
    Default,
    /// Only `none` and `keyboard-interactive` - `password` is never even
    /// offered, so the client's own `authenticate_none` skips straight to
    /// keyboard-interactive (F41.5's order) rather than the server
    /// accepting a password attempt and then refusing it, which would just
    /// test the refusal path again.
    OnlyKeyboardInteractive,
    /// Only `none` and `publickey` - neither `password` nor
    /// `keyboard-interactive` is offered at all (review round 1, MINOR 6c:
    /// `ConnectError::NoPasswordMethods`'s own test).
    OnlyPublicKey,
}

/// Every knob `start_test_server_with_script` needs, bundled so adding one
/// (review round 1's MAJOR 2/MINOR 6 fixes) does not keep growing a long
/// positional parameter list - `start_test_server` (used by most tests)
/// is a thin wrapper over this with everything but `methods` at its
/// ordinary default.
struct ServerScript {
    accept_user: String,
    accept_password: String,
    methods: ServerMethods,
    reject_password: bool,
    kbdint_rounds_required: u32,
    /// Bind this exact port instead of letting the OS pick one
    /// (`127.0.0.1:0`): only the host-key-swap test below needs this, since
    /// its second ("MITM"/reinstalled) server must listen on the exact same
    /// address and port the first one used, so `ServerKey` (host + port) is
    /// identical across both connection attempts.
    fixed_port: Option<u16>,
    /// See `FsHandler::deny`'s own doc comment.
    deny_path: Option<String>,
    /// T204 tester pass, item 1: which shell-quoting grammar the server's
    /// own `mkdir`/`rm`/`rmdir`/`mv`/`scp` command parsing uses - see
    /// `ShellFlavor`'s own doc comment.
    shell_flavor: ShellFlavor,
}

impl ServerScript {
    fn new(accept_user: &str, accept_password: &str) -> Self {
        ServerScript {
            accept_user: accept_user.to_string(),
            accept_password: accept_password.to_string(),
            methods: ServerMethods::Default,
            reject_password: false,
            kbdint_rounds_required: 1,
            fixed_port: None,
            deny_path: None,
            shell_flavor: ShellFlavor::Posix,
        }
    }
}

/// Binds `127.0.0.1:0`, reads back the OS-assigned port, then immediately
/// drops the listener - used only by the host-key-swap test below, to pick
/// a port number its SECOND server can then bind to as a `fixed_port`,
/// after the first server (which used the same number via the OS's normal
/// ephemeral-port assignment) has already shut down and released it.
fn reserve_port() -> u16 {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").expect("reserve 127.0.0.1:0 for a moment");
    listener.local_addr().expect("local_addr").port()
}

/// `only_keyboard_interactive`: see `ServerMethods::OnlyKeyboardInteractive`.
fn start_test_server(
    root: PathBuf,
    accept_user: &str,
    accept_password: &str,
    host_key_pem: &str,
    only_keyboard_interactive: bool,
) -> TestServer {
    let mut script = ServerScript::new(accept_user, accept_password);
    if only_keyboard_interactive {
        script.methods = ServerMethods::OnlyKeyboardInteractive;
    }
    start_test_server_with_script(root, host_key_pem, script)
}

fn start_test_server_with_script(
    root: PathBuf,
    host_key_pem: &str,
    script: ServerScript,
) -> TestServer {
    let (ready_tx, ready_rx) = mpsc::channel();
    let host_key = load_host_key(host_key_pem);
    let open_channels = Arc::new(AtomicUsize::new(0));
    let open_channels_for_server = open_channels.clone();

    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build the test server's own runtime");
        runtime.block_on(async move {
            let addr = match script.fixed_port {
                Some(port) => format!("127.0.0.1:{port}"),
                None => "127.0.0.1:0".to_string(),
            };
            // A `fixed_port` rebind (the host-key-swap test) races the
            // previous server's own socket teardown on some platforms -
            // retried for a couple of seconds rather than failing outright
            // on the first `AddrInUse`.
            let mut attempts = 0;
            let listener = loop {
                match tokio::net::TcpListener::bind(&addr).await {
                    Ok(listener) => break listener,
                    Err(e) if attempts < 40 => {
                        attempts += 1;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let _ = e;
                    }
                    Err(e) => panic!("bind {addr}: {e}"),
                }
            };
            let port = listener.local_addr().expect("local_addr").port();
            let methods = match script.methods {
                ServerMethods::Default => russh::MethodSet::server_supported(),
                ServerMethods::OnlyKeyboardInteractive => {
                    let mut set = russh::MethodSet::empty();
                    set.push(russh::MethodKind::None);
                    set.push(russh::MethodKind::KeyboardInteractive);
                    set
                }
                ServerMethods::OnlyPublicKey => {
                    let mut set = russh::MethodSet::empty();
                    set.push(russh::MethodKind::None);
                    set.push(russh::MethodKind::PublicKey);
                    set
                }
            };
            let config = Arc::new(ServerConfig {
                keys: vec![host_key],
                methods,
                ..Default::default()
            });
            let mut server = TestSshServer {
                root,
                accept_user: script.accept_user,
                accept_password: script.accept_password,
                reject_password: script.reject_password,
                kbdint_rounds_required: script.kbdint_rounds_required,
                deny_path: script.deny_path,
                shell_flavor: script.shell_flavor,
                open_channels: open_channels_for_server,
            };
            let running = server.run_on_socket(config, &listener);
            let handle = running.handle();
            let _ = ready_tx.send((port, handle));
            let _ = running.await;
        });
    });

    let (port, handle) = ready_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("test server starts within 5s");
    TestServer {
        port,
        handle,
        thread: Some(thread),
        open_channels,
    }
}

// ---- Small test-only helpers over the production API ---------------------

fn no_password_auth() -> AuthInput {
    AuthInput::None
}

fn password_auth(user: &str, password: &str) -> AuthInput {
    AuthInput::Password(Credentials {
        user: user.to_string(),
        password: password.to_string(),
    })
}

/// `Result::expect_err` needs `Arc<dyn RemoteFs>: Debug`, which it isn't
/// (`RemoteFs` has no `Debug` supertrait) - mirrors `localdir.rs`'s own
/// `connect_err` test helper.
fn connect_err(result: Result<Arc<dyn RemoteFs>, ConnectError>) -> ConnectError {
    match result {
        Ok(_) => panic!("expected a ConnectError, got Ok"),
        Err(e) => e,
    }
}

/// Polls `f` until it returns `true` or `deadline` elapses, sleeping briefly
/// between attempts - used only for the "dropped connection" test, where the
/// exact moment the loopback TCP connection actually tears down on the
/// client side is not deterministic.
fn wait_until(deadline: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if f() {
            return true;
        }
        if start.elapsed() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- Tests -----------------------------------------------------------------

#[test]
fn unknown_host_key_is_reported_before_any_credentials_are_asked_for() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = KnownHosts::default();

    // No user at all (Q221/F41.24's own `cd sftp://srv` example): the
    // host-key check must still run - and be reported - before anything
    // about credentials (T203's own empty-user ordering note).
    let server_key = ServerKey {
        user: String::new(),
        ..server.server_key("bob")
    };
    let err = connect_err(connector.connect(&server_key, &no_password_auth(), &trust));
    match err {
        ConnectError::HostKeyUnknown(info) => {
            assert_eq!(info.key_type, SSH_ED25519);
            assert_eq!(info.key_base64, HOST_KEY_1_BASE64);
            assert_eq!(info.fingerprint, fingerprint_of(HOST_KEY_1_BASE64));
        }
        other => panic!("expected HostKeyUnknown, got {other:?}"),
    }

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn known_host_key_connects_straight_through() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let mut trust = KnownHosts::default();
    trust
        .trust("127.0.0.1", server.port, &host_key_info(HOST_KEY_1_BASE64))
        .expect("trust (in memory)");

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect with a known host key");
    assert_eq!(fs.home().expect("home"), RemotePath::root());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn changed_host_key_is_reported_as_changed_not_unknown() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();

    // A DIFFERENT key (key 2) is already trusted for this host and port;
    // the server actually offers key 1.
    let mut trust = KnownHosts::default();
    trust
        .trust("127.0.0.1", server.port, &host_key_info(HOST_KEY_2_BASE64))
        .expect("trust key 2 (in memory)");

    let err =
        connect_err(connector.connect(&server.server_key("bob"), &no_password_auth(), &trust));
    match err {
        ConnectError::HostKeyChanged { trusted, offered } => {
            assert_eq!(trusted.key_base64, HOST_KEY_2_BASE64);
            assert_eq!(offered.key_base64, HOST_KEY_1_BASE64);
        }
        other => panic!("expected HostKeyChanged, got {other:?}"),
    }

    connector.shutdown(Duration::from_secs(1));
}

fn trusted_known_hosts(server: &TestServer) -> KnownHosts {
    let mut trust = KnownHosts::default();
    trust
        .trust("127.0.0.1", server.port, &host_key_info(HOST_KEY_1_BASE64))
        .expect("trust (in memory)");
    trust
}

#[test]
fn password_sign_in_succeeds() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("password sign-in");
    assert_eq!(fs.home().expect("home"), RemotePath::root());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn keyboard_interactive_sign_in_succeeds_when_password_auth_is_unsupported() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(root.path().to_path_buf(), "bob", "pw", HOST_KEY_1_PEM, true);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("keyboard-interactive sign-in");
    assert_eq!(fs.home().expect("home"), RemotePath::root());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn refused_credentials_give_auth_failed() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let err = connect_err(connector.connect(
        &server.server_key("bob"),
        &password_auth("bob", "wrong"),
        &trust,
    ));
    assert!(matches!(err, ConnectError::AuthFailed), "got {err:?}");

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn empty_user_with_a_known_host_key_gives_needs_credentials() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let server_key = ServerKey {
        user: String::new(),
        ..server.server_key("bob")
    };
    let err = connect_err(connector.connect(&server_key, &no_password_auth(), &trust));
    assert!(matches!(err, ConnectError::NeedsCredentials));

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn listing_reports_the_tempdir_s_entries() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(root.path().join("docs")).expect("mkdir docs");
    std::fs::write(root.path().join("notes.txt"), b"hello").expect("write notes.txt");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");
    let listing = fs.list(&RemotePath::root()).expect("list");
    let mut names: Vec<(String, RemoteKind)> = listing
        .entries
        .iter()
        .map(|e| (e.name.clone(), e.meta.kind))
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        names,
        vec![
            ("docs".to_string(), RemoteKind::Dir),
            ("notes.txt".to_string(), RemoteKind::File),
        ]
    );

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn a_3_mib_file_round_trips_exactly() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let size = 3 * 1024 * 1024;
    let mut data = vec![0u8; size];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }

    let path = RemotePath::root().child("big.bin");
    let mut writer = fs.create(&path, size as u64, None).expect("create big.bin");
    writer.write_all(&data).expect("write all");
    writer.finish().expect("finish");

    let mut reader = fs.open_read(&path).expect("open_read big.bin");
    let mut read_back = Vec::new();
    reader.read_to_end(&mut read_back).expect("read_to_end");
    assert_eq!(read_back.len(), data.len());
    assert_eq!(read_back, data);

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn modification_time_round_trips_to_whole_second_precision() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    // SFTPv3's mtime has only whole-second precision - start from a
    // whole-second value so the round trip is exact, not just "close".
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let path = RemotePath::root().child("stamped.txt");
    let mut writer = fs
        .create(&path, 5, Some(modified))
        .expect("create stamped.txt");
    writer.write_all(b"hello").expect("write");
    writer.finish().expect("finish");

    let meta = fs.stat(&path).expect("stat").expect("stamped.txt exists");
    assert_eq!(meta.modified, Some(modified));

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn rename_moves_the_file() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("old.txt"), b"hi").expect("write old.txt");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let from = RemotePath::root().child("old.txt");
    let to = RemotePath::root().child("new.txt");
    fs.rename(&from, &to).expect("rename");

    assert_eq!(fs.stat(&from).expect("stat old"), None);
    assert!(fs.stat(&to).expect("stat new").is_some());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn remove_file_deletes_it() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("gone.txt"), b"bye").expect("write gone.txt");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let path = RemotePath::root().child("gone.txt");
    assert!(fs.stat(&path).expect("stat before").is_some());
    fs.remove_file(&path).expect("remove_file");
    assert_eq!(fs.stat(&path).expect("stat after"), None);

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn a_dropped_connection_fails_later_calls_instead_of_hanging() {
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");
    fs.list(&RemotePath::root()).expect("list before the drop");

    // Simulate the server dropping the connection (F41.16: "a session that
    // fails, closes or times out is dropped"): shut the whole server down,
    // which disconnects every already-open session too (`russh`'s own
    // `run_on_socket` broadcasts its shutdown to every spawned connection).
    server.handle.shutdown("dropped for the test".to_string());

    let mut last_err = None;
    let saw_error = wait_until(Duration::from_secs(5), || {
        match fs.list(&RemotePath::root()) {
            Ok(_) => false,
            Err(e) => {
                last_err = Some(e);
                true
            }
        }
    });
    assert!(saw_error, "a call after the drop must eventually fail");
    // MINOR 6a (review round 1): `remote/worker.rs` only drops the cached
    // session (so the *next* request reconnects, F41.16) on exactly
    // `RemoteError::ConnectionLost` - any other variant here would leave a
    // dead session cached forever.
    assert!(
        matches!(last_err, Some(RemoteError::ConnectionLost(_))),
        "expected ConnectionLost, got {last_err:?}"
    );

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn keyboard_interactive_requires_three_rounds_before_accepting() {
    // MAJOR 2's own regression test (review round 1): a server that keeps
    // issuing new prompts for two more rounds after the first correct
    // answer - the bug this covers made the connector ignore the reply to
    // the LAST round entirely and report a refusal even though the server
    // had just accepted.
    let root = tempfile::tempdir().expect("tempdir");
    let mut script = ServerScript::new("bob", "pw");
    script.kbdint_rounds_required = 3;
    let server = start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("three-round keyboard-interactive sign-in");
    assert_eq!(fs.home().expect("home"), RemotePath::root());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn password_auth_falls_back_to_keyboard_interactive_when_password_is_always_rejected() {
    // MINOR 6b (review round 1): both methods are advertised, but
    // `auth_password` always refuses - covers the fallback branch (ssh.rs)
    // where a password attempt fails and the connector moves on to try
    // keyboard-interactive next, as opposed to
    // `keyboard_interactive_sign_in_succeeds_when_password_auth_is_unsupported`
    // above, which never offers `password` at all.
    let root = tempfile::tempdir().expect("tempdir");
    let mut script = ServerScript::new("bob", "pw");
    script.reject_password = true;
    let server = start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("falls back to keyboard-interactive");
    assert_eq!(fs.home().expect("home"), RemotePath::root());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn neither_password_nor_keyboard_interactive_gives_no_password_methods() {
    // MINOR 6c (review round 1): the server advertises only `none` and
    // `publickey` - `ConnectError::NoPasswordMethods` must name exactly
    // that remaining method.
    let root = tempfile::tempdir().expect("tempdir");
    let mut script = ServerScript::new("bob", "pw");
    script.methods = ServerMethods::OnlyPublicKey;
    let server = start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let err = connect_err(connector.connect(
        &server.server_key("bob"),
        &password_auth("bob", "pw"),
        &trust,
    ));
    match err {
        ConnectError::NoPasswordMethods(methods) => {
            assert_eq!(methods, vec!["publickey".to_string()]);
        }
        other => panic!("expected NoPasswordMethods, got {other:?}"),
    }

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn calls_after_shutdown_fail_cleanly_instead_of_panicking() {
    // MINOR 4 (review round 1): `shutdown` tears the connector's own
    // runtime down - any `SftpFs`/`RemoteConnector` call reaching the dead
    // runtime afterwards used to panic the calling thread ("A Tokio 1.x
    // context was found, but it is being shutdown") rather than return an
    // error.
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    connector.shutdown(Duration::from_secs(1));

    let err = fs
        .list(&RemotePath::root())
        .expect_err("a call on the dead runtime must fail, not panic");
    assert!(matches!(err, RemoteError::ConnectionLost(_)), "got {err:?}");

    // A later `connect` through the same (now shut-down) connector must
    // also fail cleanly, rather than trying to rebuild or reuse the dead
    // runtime.
    let err2 = connect_err(connector.connect(
        &server.server_key("bob"),
        &password_auth("bob", "pw"),
        &trust,
    ));
    assert!(matches!(err2, ConnectError::Other(_)), "got {err2:?}");
}

// ---- T203 independent acceptance pass: additional real-protocol scenarios
// (not already covered by the 17 tests above) ------------------------------

#[test]
fn trust_on_first_use_lifecycle_then_detects_a_host_key_swap() {
    // F41.4's full lifecycle through the REAL connector (not FakeConnector):
    // an unknown key is reported, trusting it via the real `KnownHosts` flow
    // (exactly what the "Unknown server" dialog's own Trust action does)
    // lets a reconnect succeed silently, and a LATER swap of the server's
    // host key on the very same address and port (a MITM, or the host being
    // reinstalled) must be reported as `HostKeyChanged` against the key
    // that was actually trusted, never against the newly offered one.
    let root = tempfile::tempdir().expect("tempdir");
    let port = reserve_port();
    let connector = SystemRemoteConnector::new();
    let mut trust = KnownHosts::default();

    let mut script_a = ServerScript::new("bob", "pw");
    script_a.fixed_port = Some(port);
    let server_a =
        start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script_a);

    // 1. Unknown key.
    let captured = match connect_err(connector.connect(
        &server_a.server_key("bob"),
        &no_password_auth(),
        &trust,
    )) {
        ConnectError::HostKeyUnknown(info) => *info,
        other => panic!("expected HostKeyUnknown, got {other:?}"),
    };
    assert_eq!(captured.key_type, SSH_ED25519);
    assert_eq!(captured.key_base64, HOST_KEY_1_BASE64);

    // 2. Trust it (the real `KnownHosts::trust` call, not a hardcoded
    // fixture) and reconnect: it must now succeed silently.
    trust
        .trust("127.0.0.1", port, &captured)
        .expect("trust (in memory)");
    let fs = connector
        .connect(
            &server_a.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("reconnect with the newly trusted key");
    assert_eq!(fs.home().expect("home"), RemotePath::root());
    fs.close();
    drop(fs);
    drop(server_a); // Shuts the first server down and frees the port.

    // 3. The server at the SAME host and port now offers a DIFFERENT key
    // (key 3) - simulating a MITM or a reinstalled host.
    let mut script_b = ServerScript::new("bob", "pw");
    script_b.fixed_port = Some(port);
    let server_b =
        start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_3_PEM, script_b);
    assert_eq!(
        server_b.port, port,
        "the swapped-in server must reuse the exact same port"
    );

    let err =
        connect_err(connector.connect(&server_b.server_key("bob"), &no_password_auth(), &trust));
    match err {
        ConnectError::HostKeyChanged { trusted, offered } => {
            assert_eq!(
                trusted.key_base64, HOST_KEY_1_BASE64,
                "must report the key that was actually trusted, not the new one"
            );
            assert_eq!(offered.key_base64, HOST_KEY_3_BASE64);
        }
        other => panic!("expected HostKeyChanged, got {other:?}"),
    }

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn an_rsa_only_host_key_server_connects_successfully() {
    // MAJOR 1's own exact scenario (review round 1): `russh` with
    // `default-features = false` also drops its own default `rsa` feature,
    // which used to make a connection to a real RSA-host-key server fail
    // with a misleading `Handshake("Wrong server signature")` instead of
    // ever reaching a host-key dialog. Every other test in this file uses
    // an Ed25519 host key, so this exact path was never exercised against
    // the fix until now.
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("rsa_ok.txt"), b"rsa interop").expect("seed rsa_ok.txt");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        RSA_HOST_KEY_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let mut trust = KnownHosts::default();

    let captured = match connect_err(connector.connect(
        &server.server_key("bob"),
        &no_password_auth(),
        &trust,
    )) {
        ConnectError::HostKeyUnknown(info) => *info,
        other => panic!("expected HostKeyUnknown for the RSA host key, got {other:?}"),
    };
    assert_eq!(captured.key_type, SSH_RSA);
    assert_eq!(captured.key_base64, RSA_HOST_KEY_BASE64);
    trust
        .trust("127.0.0.1", server.port, &captured)
        .expect("trust (in memory)");

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect to a real RSA-only host key server");
    assert_eq!(fs.home().expect("home"), RemotePath::root());
    let listing = fs
        .list(&RemotePath::root())
        .expect("list over an RSA-keyed connection");
    assert!(listing.entries.iter().any(|e| e.name == "rsa_ok.txt"));

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn calls_after_shutdown_fail_cleanly_for_stat_list_read_and_write() {
    // MINOR 4 (review round 1), broader than the existing
    // `calls_after_shutdown_fail_cleanly_instead_of_panicking` test (which
    // only covers `list`): every `SftpFs`/adapter method must check the
    // shared shutdown flag, including a reader/writer that was already
    // open BEFORE `shutdown` ran ("in-flight" handles), not only a fresh
    // call made afterward.
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("existing.txt"), b"before shutdown")
        .expect("seed existing.txt");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let existing = RemotePath::root().child("existing.txt");
    let mut reader = fs.open_read(&existing).expect("open_read before shutdown");
    let new_path = RemotePath::root().child("after_shutdown.txt");
    let mut writer = fs
        .create(&new_path, 5, None)
        .expect("create before shutdown");

    connector.shutdown(Duration::from_secs(1));

    // Fresh calls made AFTER shutdown.
    let stat_err = fs
        .stat(&existing)
        .expect_err("stat after shutdown must fail, not panic");
    assert!(
        matches!(stat_err, RemoteError::ConnectionLost(_)),
        "got {stat_err:?}"
    );

    let list_err = fs
        .list(&RemotePath::root())
        .expect_err("list after shutdown must fail, not panic");
    assert!(
        matches!(list_err, RemoteError::ConnectionLost(_)),
        "got {list_err:?}"
    );

    // Handles that were ALREADY open before shutdown, used afterward.
    let mut buf = [0u8; 8];
    let read_err = reader
        .read(&mut buf)
        .expect_err("read on an in-flight reader after shutdown must fail, not panic");
    assert!(read_err.to_string().contains("exiting"), "got {read_err}");

    let write_err = writer
        .write(b"xyz")
        .expect_err("write on an in-flight writer after shutdown must fail, not panic");
    assert!(write_err.to_string().contains("exiting"), "got {write_err}");

    let finish_err = writer
        .finish()
        .expect_err("finish after shutdown must fail, not panic");
    assert!(
        matches!(finish_err, RemoteError::ConnectionLost(_)),
        "got {finish_err:?}"
    );
}

#[test]
fn out_of_range_modification_times_are_skipped_not_corrupted() {
    // MINOR 5 (review round 1): a pre-1970 or post-2106 modification time
    // must be left alone (the server keeps its own time for the file)
    // rather than silently clamped to the epoch or wrapped via `as u32` -
    // through the REAL SFTP connector, not just `mtime_seconds`'s own unit
    // tests in `ssh.rs`.
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let before = SystemTime::now();

    // Pre-1970: the old bug clamped this to the epoch itself (`unwrap_or(0)`).
    let pre_1970 = SystemTime::UNIX_EPOCH - Duration::from_secs(100);
    let pre_path = RemotePath::root().child("pre1970.txt");
    let mut w1 = fs.create(&pre_path, 3, Some(pre_1970)).expect("create");
    w1.write_all(b"old").expect("write");
    w1.finish()
        .expect("finish must still succeed when the mtime is skipped");
    let meta1 = fs.stat(&pre_path).expect("stat").expect("exists");
    let actual1 = meta1.modified.expect("the server reports some mtime");
    assert_ne!(
        actual1,
        SystemTime::UNIX_EPOCH,
        "must not be clamped to the epoch"
    );
    assert_ne!(
        actual1, pre_1970,
        "the out-of-range time was never actually sent to the server"
    );

    // Post-2106: the old bug wrapped `(u32::MAX as u64 + 1000) as u32` to
    // 999 seconds past the epoch.
    let past_u32_range = u32::MAX as u64 + 1000;
    let post_2106 = SystemTime::UNIX_EPOCH + Duration::from_secs(past_u32_range);
    let wrapped_equivalent =
        SystemTime::UNIX_EPOCH + Duration::from_secs(past_u32_range % (1u64 << 32));
    let post_path = RemotePath::root().child("post2106.txt");
    let mut w2 = fs.create(&post_path, 3, Some(post_2106)).expect("create");
    w2.write_all(b"new").expect("write");
    w2.finish()
        .expect("finish must still succeed when the mtime is skipped");
    let meta2 = fs.stat(&post_path).expect("stat").expect("exists");
    let actual2 = meta2.modified.expect("the server reports some mtime");
    assert_ne!(
        actual2, wrapped_equivalent,
        "must not silently wrap via `as u32`"
    );
    assert_ne!(
        actual2, post_2106,
        "the out-of-range time was never actually sent to the server"
    );

    // Both files instead kept the server's own (real, roughly "now") time -
    // a sensible result, not a corrupted one.
    let after = SystemTime::now();
    let slack = Duration::from_secs(10);
    for (name, actual) in [("pre1970.txt", actual1), ("post2106.txt", actual2)] {
        assert!(
            actual + slack >= before && actual <= after + slack,
            "{name}: expected roughly now, got {actual:?} (before {before:?}, after {after:?})"
        );
    }

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn keyboard_interactive_three_round_session_is_usable_for_a_real_file_operation() {
    // MAJOR 2's own regression scenario, taken one step further than
    // `keyboard_interactive_requires_three_rounds_before_accepting` above
    // (which only calls `home()`): after a real 3-round
    // keyboard-interactive accept, the session must be usable for a real
    // listing AND a real file read, not just report sign-in success in
    // isolation.
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("greeting.txt"), b"hello after kbdint")
        .expect("seed greeting.txt");
    let mut script = ServerScript::new("bob", "pw");
    script.kbdint_rounds_required = 3;
    let server = start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("three-round keyboard-interactive sign-in");

    let listing = fs
        .list(&RemotePath::root())
        .expect("list after a 3-round kbdint accept");
    assert!(listing.entries.iter().any(|e| e.name == "greeting.txt"));

    let mut reader = fs
        .open_read(&RemotePath::root().child("greeting.txt"))
        .expect("open_read after a 3-round kbdint accept");
    let mut contents = Vec::new();
    reader.read_to_end(&mut contents).expect("read_to_end");
    assert_eq!(contents, b"hello after kbdint");

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn a_missing_file_gives_not_found_through_the_real_connection() {
    // F41.8's SFTP status mapping (`NoSuchFile` -> `RemoteError::NotFound`)
    // exercised through the real `SftpSession`, not just `map_sftp_error`'s
    // own unit tests. `stat`/`lstat` deliberately fold a missing file into
    // `Ok(None)` (`RemoteFs`'s own contract - existence checks must not be
    // errors), so `NotFound` itself only ever surfaces from an operation
    // that actually needs the file to exist.
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let missing = RemotePath::root().child("nope.txt");
    assert_eq!(
        fs.stat(&missing)
            .expect("stat of a missing file is Ok(None), not an error"),
        None
    );

    // `Box<dyn Read + Send>` is not `Debug`, so `expect_err` cannot be used
    // here (mirrors `connect_err`'s own doc comment above).
    let open_err = match fs.open_read(&missing) {
        Ok(_) => panic!("expected open_read of a missing file to fail"),
        Err(e) => e,
    };
    assert_eq!(open_err, RemoteError::NotFound, "got {open_err:?}");

    let remove_err = fs
        .remove_file(&missing)
        .expect_err("remove_file of a missing file must fail");
    assert_eq!(remove_err, RemoteError::NotFound, "got {remove_err:?}");

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn a_scripted_permission_refusal_gives_permission_denied_through_the_real_connection() {
    // F41.8's SFTP status mapping (`PermissionDenied` -> the SAME variant)
    // exercised through the real `SftpSession`: this test's OWN server is
    // scripted to refuse one specific path, standing in for a real
    // permission error (CLAUDE.md's clean-room rule means the proprietary
    // reference binary itself is never touched) - the same technique the
    // `FsHandler` already uses for `NoSuchFile`/`Failure` elsewhere in this
    // file.
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("secret.txt"), b"top secret").expect("seed secret.txt");
    std::fs::write(root.path().join("elsewhere.txt"), b"fine").expect("seed elsewhere.txt");
    let mut script = ServerScript::new("bob", "pw");
    script.deny_path = Some("/secret.txt".to_string());
    let server = start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &server.server_key("bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect");

    let secret = RemotePath::root().child("secret.txt");
    let err = match fs.open_read(&secret) {
        Ok(_) => panic!("expected open_read of the scripted-refused path to fail"),
        Err(e) => e,
    };
    assert!(
        matches!(err, RemoteError::PermissionDenied(_)),
        "got {err:?}"
    );

    // An unrelated file on the same server is unaffected.
    let other = RemotePath::root().child("elsewhere.txt");
    assert!(fs.stat(&other).expect("stat elsewhere.txt").is_some());
    let mut reader = fs.open_read(&other).expect("open_read elsewhere.txt");
    let mut contents = Vec::new();
    reader.read_to_end(&mut contents).expect("read_to_end");
    assert_eq!(contents, b"fine");

    connector.shutdown(Duration::from_secs(1));
}

// ---- T204: one end-to-end scp:// upload and download ---------------------

#[test]
fn scp_upload_and_download_round_trip_through_the_loopback_server() {
    // T204's own instructions: if this loopback server can drive an exec
    // channel at all (confirmed above - `exec_request`/`data`/
    // `Session::data` are all real, documented `russh::server` APIs), add
    // one end-to-end upload and download through a test exec handler that
    // speaks `ScpFs`'s own (simplified - see `scp.rs`'s own doc comment)
    // sink/source protocol. This is that one test: it also exercises
    // `connect_scp`'s own `LC_ALL=C pwd` shell probe (F41.19's
    // `ShellMissing` check), since `SystemRemoteConnector::connect` is
    // called exactly the way the real app would call it.
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("download.txt"), b"hello from the server")
        .expect("seed download.txt");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);

    let server_key = ServerKey {
        scheme: Scheme::Scp,
        ..server.server_key("bob")
    };
    let fs = connector
        .connect(&server_key, &password_auth("bob", "pw"), &trust)
        .expect("connect over scp://");

    // Upload: `ScpFs::create` ("scp -t -p").
    let upload_path = RemotePath::root().child("uploaded.txt");
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let upload_bytes: &[u8] = b"hello from the client";
    let mut writer = fs
        .create(&upload_path, upload_bytes.len() as u64, Some(modified))
        .expect("create uploaded.txt");
    writer.write_all(upload_bytes).expect("write_all");
    writer.finish().expect("finish");
    assert_eq!(
        std::fs::read(root.path().join("uploaded.txt")).expect("read back uploaded.txt"),
        upload_bytes
    );

    // Download: `ScpFs::open_read` ("scp -f") of the file seeded above.
    let download_path = RemotePath::root().child("download.txt");
    let mut reader = fs
        .open_read(&download_path)
        .expect("open_read download.txt");
    let mut contents = Vec::new();
    reader.read_to_end(&mut contents).expect("read_to_end");
    assert_eq!(contents, b"hello from the server");

    connector.shutdown(Duration::from_secs(1));
}

// ---- T204 independent tester pass: 6 additional real-protocol scenarios --

fn scp_server_key(server: &TestServer, user: &str) -> ServerKey {
    ServerKey {
        scheme: Scheme::Scp,
        ..server.server_key(user)
    }
}

/// Every name in [`adversarial_filenames_round_trip_exactly_through_the_real_connector`]
/// (item 1): a leading `-` combined with `\`, `'`, a backtick and a `$(...)`
/// sequence all at once; the two bare option-lookalikes `-rf` and `--`
/// `posix_quote`'s own leading `--` guard exists for; and a name starting
/// with `~` (a shell home-directory expansion character the quoting itself
/// must also neutralise, not just option parsing).
fn adversarial_names() -> Vec<&'static str> {
    vec!["-a'b\\c`d$(echo x)e", "-rf", "--", "~exploit", "~"]
}

#[test]
fn adversarial_filenames_round_trip_exactly_through_the_real_connector() {
    // T204 independent acceptance pass, item 1: every one of these names
    // round-trips through a REAL `mkdir`/upload/download/rename/delete over
    // the loopback server, parsed by `exec_request`'s own `shell_tokenize`
    // (a from-scratch shell-word grammar, never `posix_quote`'s own
    // inverse) - proving the end-to-end operation always targets the exact
    // right file, never a shell-reinterpreted one, and that no quoting bug
    // ever lets a name "escape" into a second shell word.
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &scp_server_key(&server, "bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect over scp://");

    for name in adversarial_names() {
        let local_name = root.path().join(windows_safe_component(name));

        // mkdir, then rmdir - both via the real connector.
        let dir_path = RemotePath::root().child(name);
        fs.mkdir(&dir_path)
            .unwrap_or_else(|e| panic!("mkdir({name:?}) failed: {e:?}"));
        assert!(
            local_name.is_dir(),
            "mkdir({name:?}) did not create a directory at the exact expected path"
        );
        fs.remove_dir(&dir_path)
            .unwrap_or_else(|e| panic!("remove_dir({name:?}) failed: {e:?}"));
        assert!(
            !local_name.exists(),
            "remove_dir({name:?}) left something behind"
        );

        // Upload, then download, a file with the SAME adversarial name.
        // `Some(modified)` (not `None`): `ScpFs::create` only sends a `T`
        // record when a modification time is given, and this test
        // server's own `AwaitingT` phase (shared with every other test in
        // this file) always expects one first.
        let file_path = RemotePath::root().child(name);
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let bytes = format!("payload for {name}").into_bytes();
        let mut writer = fs
            .create(&file_path, bytes.len() as u64, Some(modified))
            .unwrap_or_else(|e| panic!("create({name:?}) failed: {e:?}"));
        writer.write_all(&bytes).expect("write_all");
        writer.finish().expect("finish");
        assert_eq!(
            std::fs::read(&local_name).unwrap_or_else(|e| panic!(
                "{name:?} was not written to the exact expected path: {e}"
            )),
            bytes,
            "upload({name:?}) wrote the wrong file"
        );
        let mut reader = fs
            .open_read(&file_path)
            .unwrap_or_else(|e| panic!("open_read({name:?}) failed: {e:?}"));
        let mut read_back = Vec::new();
        reader.read_to_end(&mut read_back).expect("read_to_end");
        assert_eq!(
            read_back, bytes,
            "download({name:?}) read back the wrong bytes"
        );

        // Rename it to a plain, unambiguous name, then delete it.
        let renamed_path = RemotePath::root().child("renamed_target.tmp");
        fs.rename(&file_path, &renamed_path)
            .unwrap_or_else(|e| panic!("rename({name:?} -> renamed_target.tmp) failed: {e:?}"));
        assert!(
            !local_name.exists(),
            "rename({name:?}) left the original behind"
        );
        assert!(root.path().join("renamed_target.tmp").is_file());
        fs.remove_file(&renamed_path).expect("remove_file");

        // No injection side effect (e.g. a real shell running `echo x` from
        // the `$(...)` in the first name) ever left a stray entry behind -
        // the tempdir must be exactly empty again after each name.
        let leftover: Vec<_> = std::fs::read_dir(root.path())
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
        assert!(
            leftover.is_empty(),
            "stray entries left behind after {name:?}: {leftover:?}"
        );
    }

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn adversarial_filenames_round_trip_exactly_under_a_fish_like_login_shell() {
    // T204 independent acceptance pass, item 1 (direct BLOCKER B1
    // regression): the SAME adversarial-name lifecycle as the test above,
    // but with the test server's own command parsing set to
    // `ShellFlavor::FishLike` - fish's own documented single-quote rule
    // (only `\\`/`\'` are recognised as escapes, even inside a quoted
    // region). `posix_quote`'s fix (escaping a raw `\` exactly like `'`)
    // means a quoted result never contains a raw `\` inside any quoted
    // region, so this must succeed identically to the plain-POSIX test
    // above; before that fix, the name containing a `\` immediately before
    // an escaped `'` would have let the quoted word close early under this
    // exact grammar.
    let root = tempfile::tempdir().expect("tempdir");
    let mut script = ServerScript::new("bob", "pw");
    script.shell_flavor = ShellFlavor::FishLike;
    let server = start_test_server_with_script(root.path().to_path_buf(), HOST_KEY_1_PEM, script);
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &scp_server_key(&server, "bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect over scp:// to a fish-like login shell");

    // The exact shape BLOCKER B1 was about: a raw `\` immediately before a
    // `'`.
    let name = "a\\'b";
    let local_name = root.path().join(windows_safe_component(name));
    let path = RemotePath::root().child(name);
    fs.mkdir(&path)
        .unwrap_or_else(|e| panic!("mkdir({name:?}) under a fish-like shell failed: {e:?}"));
    assert!(local_name.is_dir());
    fs.remove_dir(&path).expect("remove_dir");
    assert!(!local_name.exists());

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn scp_download_of_a_multi_megabyte_file_completes_with_a_time_and_create_ack() {
    // T204 independent acceptance pass, item 2: a real multi-megabyte
    // `scp -f` download, through the real connector, now that EVERY
    // download this test server answers sends a `T` record before its `C`
    // record (see `exec_request`'s own doc comment) - this is therefore a
    // genuine multi-record (`T` then `C`) exchange, not the single-record
    // shape the loopback test previously only ever exercised, and it is
    // large enough (4 MiB, well past any single `Data` frame/window size)
    // to also prove the per-record acking fix does not stall partway
    // through a long real transfer.
    let root = tempfile::tempdir().expect("tempdir");
    let size = 4 * 1024 * 1024;
    let mut data = vec![0u8; size];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i % 253) as u8;
    }
    std::fs::write(root.path().join("big.bin"), &data).expect("seed big.bin");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &scp_server_key(&server, "bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect over scp://");

    let mut reader = fs
        .open_read(&RemotePath::root().child("big.bin"))
        .expect("open_read big.bin");
    let mut read_back = Vec::new();
    reader.read_to_end(&mut read_back).expect("read_to_end");
    assert_eq!(read_back.len(), data.len());
    assert_eq!(read_back, data);

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn sequential_uploads_through_the_same_session_never_leave_an_exec_channel_open() {
    // T204 independent acceptance pass, item 3 (MAJOR M4's own exact
    // scenario): 4 sequential real uploads through the SAME
    // `SystemRemoteConnector`/session - after each one's `finish()` call
    // returns, the server-side exec channel it opened must already be
    // fully closed (this server's own `open_channels` counter back at 0),
    // proving `ScpWriteAdapter::finish`'s EOF-then-wait-for-exit fix
    // actually runs to completion before the NEXT upload starts, rather
    // than leaking the remote `scp -t` process/exec channel for the rest
    // of the session.
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &scp_server_key(&server, "bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect over scp://");

    for i in 0..4 {
        let name = format!("upload_{i}.txt");
        let bytes = format!("contents of upload {i}").into_bytes();
        // `Some(modified)`, not `None`: this test server's own `AwaitingT`
        // phase always expects a `T` record first (`ScpFs::create` only
        // sends one when a modification time is given) - every other
        // upload test in this file already supplies one; omitting it here
        // made the server misread the raw file bytes as a `T` line,
        // stalling forever waiting for a `\n` that a binary-ish payload
        // need never contain.
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i as u64);
        let mut writer = fs
            .create(
                &RemotePath::root().child(&name),
                bytes.len() as u64,
                Some(modified),
            )
            .unwrap_or_else(|e| panic!("create upload {i} failed: {e:?}"));
        writer.write_all(&bytes).expect("write_all");
        writer.finish().expect("finish");

        assert_eq!(
            server.open_channels.load(Ordering::SeqCst),
            0,
            "upload {i}'s own exec channel was still open right after `finish()` returned"
        );
        assert_eq!(
            std::fs::read(root.path().join(&name)).expect("read back"),
            bytes,
            "upload {i} did not actually complete"
        );
    }

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn remove_dir_succeeds_when_empty_and_fails_without_deleting_contents_when_not() {
    // T204 independent acceptance pass, item 4 (MAJOR M1's own exact
    // scenario): `ScpFs::remove_dir` issues `rmdir`, never `rm -rf` -
    // confirmed here through the REAL connector, both ways: a genuinely
    // empty folder is removed, and a non-empty one fails cleanly, with its
    // contents left completely untouched (never silently deleted).
    let root = tempfile::tempdir().expect("tempdir");
    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &scp_server_key(&server, "bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect over scp://");

    // An empty folder: `remove_dir` succeeds.
    let empty_dir = RemotePath::root().child("empty_dir");
    fs.mkdir(&empty_dir).expect("mkdir empty_dir");
    fs.remove_dir(&empty_dir)
        .expect("remove_dir of a genuinely empty folder must succeed");
    assert!(!root.path().join("empty_dir").exists());

    // A non-empty folder: `remove_dir` must fail, and leave the folder (and
    // its contents) exactly as they were.
    let full_dir = RemotePath::root().child("full_dir");
    fs.mkdir(&full_dir).expect("mkdir full_dir");
    std::fs::write(root.path().join("full_dir").join("inside.txt"), b"keep me")
        .expect("seed inside.txt");
    let err = fs
        .remove_dir(&full_dir)
        .expect_err("remove_dir of a non-empty folder must fail, not silently succeed");
    let _ = err; // The exact RemoteError variant is not F41.19's own contract here - only that it fails.
    assert!(
        root.path().join("full_dir").is_dir(),
        "the non-empty folder itself must still exist"
    );
    assert_eq!(
        std::fs::read(root.path().join("full_dir").join("inside.txt")).expect("still readable"),
        b"keep me",
        "remove_dir on a non-empty folder must never delete its contents"
    );

    connector.shutdown(Duration::from_secs(1));
}

#[test]
fn list_succeeds_with_a_real_dangling_symlink_alongside_valid_files() {
    // T204 independent acceptance pass, items 5 and 6 (MAJOR M2/M3's own
    // exact scenario): a REAL dangling symlink (not a scripted `ls` row)
    // sitting next to two ordinary files - `ScpFs::list` must still
    // succeed (GNU `ls -lanL` exits 1 for the dangling symlink, which
    // `run_ls` must tolerate when stdout is non-empty), show the broken
    // link as its own broken-link entry, and keep listing the other, valid
    // files alongside it rather than dropping them.
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(root.path().join("a.txt"), b"a").expect("seed a.txt");
    std::fs::write(root.path().join("b.txt"), b"b").expect("seed b.txt");
    let link_path = root.path().join("broken_link");
    let target = root.path().join("definitely_missing_target_xyz");
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&target, &link_path).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(&target, &link_path).is_ok();
    #[cfg(not(any(unix, windows)))]
    let created = false;
    if !created {
        eprintln!(
            "skipping list_succeeds_with_a_real_dangling_symlink_alongside_valid_files: \
             this test environment could not create a dangling symlink (likely missing the \
             privilege Windows requires without Developer Mode/elevation) - ask the user to \
             capture this scenario against a real server for reference/ instead"
        );
        return;
    }

    let server = start_test_server(
        root.path().to_path_buf(),
        "bob",
        "pw",
        HOST_KEY_1_PEM,
        false,
    );
    let connector = SystemRemoteConnector::new();
    let trust = trusted_known_hosts(&server);
    let fs = connector
        .connect(
            &scp_server_key(&server, "bob"),
            &password_auth("bob", "pw"),
            &trust,
        )
        .expect("connect over scp://");

    let listing = fs
        .list(&RemotePath::root())
        .expect("list must succeed despite the dangling symlink");
    let mut names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["a.txt", "b.txt", "broken_link"]);

    let broken = listing
        .entries
        .iter()
        .find(|e| e.name == "broken_link")
        .expect("broken_link must be listed");
    assert_eq!(broken.meta.kind, RemoteKind::File);
    assert_eq!(broken.meta.size, 0);
    assert!(broken.meta.is_link);

    for good in ["a.txt", "b.txt"] {
        let entry = listing
            .entries
            .iter()
            .find(|e| e.name == good)
            .unwrap_or_else(|| panic!("{good} must still be listed alongside the broken link"));
        assert_eq!(entry.meta.kind, RemoteKind::File);
        assert!(!entry.meta.is_link);
    }

    connector.shutdown(Duration::from_secs(1));
}
