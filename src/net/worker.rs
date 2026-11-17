//! The background reads of network folders (F23.9, 5.9 "Worker").
//!
//! Every request runs on its own thread, so the UI thread never waits for the
//! network. A thread that is stuck in the OS is never joined: its result is
//! sent when (if) it arrives, and the app drops it (Q90).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::app::Side;
use crate::fs::{read_dir_with_parent, Entry, ListError};

use super::{share_entries, Credentials, Mount, NetBackend, NetError, ShareName, UncPath};

/// One request for the worker.
#[derive(Debug)]
pub enum NetJob {
    /// Connect to the share (with `creds` when the user gave any), then list
    /// the folder `unc` names inside it.
    Open {
        share: ShareName,
        unc: UncPath,
        creds: Option<Credentials>,
    },
    /// List a folder that is already reachable. `has_parent` says whether a
    /// `[..]` row goes first (F1.3: none at a drive root; a share root has
    /// one too since T173/Finding 61).
    List { path: PathBuf, has_parent: bool },
    /// List `server`'s shares (F23.14), with `creds` when the user gave any.
    Shares {
        server: String,
        creds: Option<Credentials>,
    },
}

/// Why a folder could not be listed, after the share itself was reached (or
/// before, for a connect failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetFailure {
    /// The connect failed (F23.8).
    Net(NetError),
    /// The folder does not exist (F23.8).
    NotFound,
    /// The path is a file (F23.8).
    NotDir,
    /// Any other failure to read the folder. The string is the OS's text.
    Read(String),
}

/// What the worker sends back for one request.
#[derive(Debug)]
pub struct NetResult {
    /// The request's id, so the app can tell a current result from a stale one.
    pub id: u64,
    pub side: Side,
    /// Set whenever the connect succeeded, also when the listing then failed,
    /// so an owned mount is never forgotten (F23.10).
    pub mount: Option<Mount>,
    pub outcome: Result<(PathBuf, Vec<Entry>), NetFailure>,
}

/// Starts `job` on a new thread and sends its result on `tx`, then calls
/// `repaint` so the UI wakes up to pick it up.
pub fn spawn(
    id: u64,
    side: Side,
    job: NetJob,
    backend: Arc<dyn NetBackend>,
    tx: Sender<NetResult>,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        let result = run(id, side, job, backend.as_ref());
        // A send error only means the app has already gone away.
        let _ = tx.send(result);
        repaint();
    });
}

/// Does one request. Runs on the worker thread.
fn run(id: u64, side: Side, job: NetJob, backend: &dyn NetBackend) -> NetResult {
    match job {
        NetJob::Open { share, unc, creds } => match backend.connect(&share, creds.as_ref()) {
            Ok(mount) => {
                let path = mount.local_path(&unc);
                // T173/Finding 61: a share root now gets a `[..]` row too
                // (it used to be `!unc.rest.is_empty()`, `false` at the
                // share root itself), so this never depends on `unc.rest`.
                let has_parent = true;
                let outcome = list(&path, has_parent);
                NetResult {
                    id,
                    side,
                    mount: Some(mount),
                    outcome,
                }
            }
            Err(e) => NetResult {
                id,
                side,
                mount: None,
                outcome: Err(NetFailure::Net(e)),
            },
        },
        NetJob::List { path, has_parent } => NetResult {
            id,
            side,
            mount: None,
            outcome: list(&path, has_parent),
        },
        NetJob::Shares { server, creds } => match backend.list_shares(&server, creds.as_ref()) {
            Ok(list) => NetResult {
                id,
                side,
                mount: list.session,
                outcome: Ok((
                    PathBuf::from(format!(r"\\{server}")),
                    share_entries(&list.names),
                )),
            },
            Err(e) => NetResult {
                id,
                side,
                mount: None,
                outcome: Err(NetFailure::Net(e)),
            },
        },
    }
}

/// Checks that `path` is a folder and lists it (F23.8's folder-level cases).
/// `pub(crate)` (T184, 5.20 "Locating") so `archive::worker` can reuse it
/// unchanged for its own plain-listing fallback - this works for a purely
/// local path too, not just a network one: it only ever calls `fs::metadata`/
/// `read_dir_with_parent`, neither of which cares whether `path` is local or
/// reached through a share.
pub(crate) fn list(path: &Path, has_parent: bool) -> Result<(PathBuf, Vec<Entry>), NetFailure> {
    let metadata = fs::metadata(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => NetFailure::NotFound,
        _ => classify_read_error(&e),
    })?;
    if !metadata.is_dir() {
        return Err(NetFailure::NotDir);
    }
    let entries = read_dir_with_parent(path, has_parent).map_err(|e| match e {
        ListError::Io { source, .. } => NetFailure::Read(super::os_text(&source)),
    })?;
    Ok((path.to_path_buf(), entries))
}

/// Classifies a folder-level read error that is not already `NotFound` (5.9
/// "Worker"): on Windows, `classify_windows_error` gets the first look, so an
/// OS-level access-denied/unreachable/etc. reaches the same `NetFailure::Net`
/// path a connect failure does. Anything it does not recognise, and every
/// error off Windows (where there is no OS code to classify), becomes `Read`
/// with the OS's text.
fn classify_read_error(e: &io::Error) -> NetFailure {
    #[cfg(windows)]
    if let Some(err) = e
        .raw_os_error()
        .and_then(super::windows::classify_windows_error)
    {
        return NetFailure::Net(err);
    }
    NetFailure::Read(super::os_text(e))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::ShareList;
    use super::*;

    /// A backend whose `list_shares` returns one scripted result, for the
    /// `Shares` job tests below (`connect`/`disconnect` are never called). It
    /// also records the `server`/`creds` it was actually called with, so the
    /// tests can confirm `run` passes the job's own fields through unchanged
    /// rather than, say, always passing `None` for the credentials.
    struct FakeBackend {
        result: Mutex<Option<Result<ShareList, NetError>>>,
        seen: Mutex<Option<(String, Option<Credentials>)>>,
    }

    impl FakeBackend {
        fn new(result: Result<ShareList, NetError>) -> Self {
            FakeBackend {
                result: Mutex::new(Some(result)),
                seen: Mutex::new(None),
            }
        }
    }

    impl NetBackend for FakeBackend {
        fn connect(
            &self,
            _share: &ShareName,
            _creds: Option<&Credentials>,
        ) -> Result<Mount, NetError> {
            unreachable!("not exercised by the Shares job tests")
        }

        fn disconnect(&self, _mount: &Mount) {
            unreachable!("not exercised by the Shares job tests")
        }

        fn list_shares(
            &self,
            server: &str,
            creds: Option<&Credentials>,
        ) -> Result<ShareList, NetError> {
            *self.seen.lock().expect("seen") = Some((server.to_string(), creds.cloned()));
            self.result
                .lock()
                .expect("result")
                .take()
                .expect("list_shares called once")
        }
    }

    /// A `Shares` job's successful result has the path `\\srv`, the sorted,
    /// filtered share entries (`share_entries`), and the session mount
    /// `list_shares` returned (5.11 "net/worker.rs").
    #[test]
    fn shares_job_success_has_path_sorted_entries_and_session_mount() {
        let session = Mount {
            share: ShareName {
                server: "srv".to_string(),
                share: "IPC$".to_string(),
            },
            local_root: PathBuf::from(r"\\srv\IPC$\"),
            owned: true,
        };
        let backend = FakeBackend::new(Ok(ShareList {
            names: vec!["private".to_string(), "share".to_string(), "C$".to_string()],
            session: Some(session.clone()),
        }));

        let result = run(
            7,
            Side::Right,
            NetJob::Shares {
                server: "srv".to_string(),
                creds: None,
            },
            &backend,
        );

        assert_eq!(result.id, 7);
        assert_eq!(result.side, Side::Right);
        assert_eq!(result.mount, Some(session));
        let (path, entries) = result.outcome.expect("ok");
        assert_eq!(path, PathBuf::from(r"\\srv"));
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["private", "share"]);
        assert_eq!(
            backend.seen.lock().expect("seen").as_ref(),
            Some(&("srv".to_string(), None))
        );
    }

    /// A `Shares` job carrying credentials passes them through to
    /// `backend.list_shares` unchanged - the mapping is not just "ignore the
    /// job's `creds` field and always list with none".
    #[test]
    fn shares_job_passes_the_servers_name_and_credentials_to_the_backend() {
        let creds = Credentials {
            user: "bob".to_string(),
            password: "pw".to_string(),
        };
        let backend = FakeBackend::new(Ok(ShareList {
            names: vec!["share".to_string()],
            session: None,
        }));

        let result = run(
            1,
            Side::Left,
            NetJob::Shares {
                server: "srv".to_string(),
                creds: Some(creds.clone()),
            },
            &backend,
        );

        assert!(result.outcome.is_ok());
        assert_eq!(
            backend.seen.lock().expect("seen").as_ref(),
            Some(&("srv".to_string(), Some(creds)))
        );
    }

    /// A `Shares` job's failure result has no mount, and wraps the
    /// `NetError` in `NetFailure::Net`.
    #[test]
    fn shares_job_failure_has_no_mount() {
        let backend = FakeBackend::new(Err(NetError::Unreachable("no route".to_string())));

        let result = run(
            1,
            Side::Left,
            NetJob::Shares {
                server: "srv".to_string(),
                creds: None,
            },
            &backend,
        );

        assert_eq!(result.id, 1);
        assert_eq!(result.side, Side::Left);
        assert_eq!(result.mount, None);
        assert_eq!(
            result.outcome.unwrap_err(),
            NetFailure::Net(NetError::Unreachable("no route".to_string()))
        );
    }
}
