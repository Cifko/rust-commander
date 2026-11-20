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
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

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
        session.close(channel)?;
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
