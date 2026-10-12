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

use super::{Credentials, Mount, NetBackend, NetError, ShareName, UncPath};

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
    /// `[..]` row goes first (F23.4: none at a share root).
    List { path: PathBuf, has_parent: bool },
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
                let has_parent = !unc.rest.is_empty();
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
    }
}

/// Checks that `path` is a folder and lists it (F23.8's folder-level cases).
fn list(path: &Path, has_parent: bool) -> Result<(PathBuf, Vec<Entry>), NetFailure> {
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
