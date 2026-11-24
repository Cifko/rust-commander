//! Tests for the background worker of the `net` module (F23.9, T67).
//!
//! No test contacts a server. The fake backend maps the share `\\srv\share` to
//! a tempdir, so the listing code runs on every OS (Q95).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use commander::app::Side;
use commander::connecting::ConnectReporter;
use commander::fs::EntryKind;
use commander::net::worker::{spawn, NetFailure, NetJob, NetResult};
use commander::net::{parse_unc, Credentials, Mount, NetBackend, NetError, ShareName, UncPath};

/// Maps `\\srv\share` to `root`, and refuses every other share as missing.
struct FakeShare {
    root: PathBuf,
}

impl NetBackend for FakeShare {
    fn connect(&self, share: &ShareName, _creds: Option<&Credentials>) -> Result<Mount, NetError> {
        if *share == share_of("srv", "share") {
            Ok(Mount {
                share: share.clone(),
                local_root: self.root.clone(),
                owned: false,
            })
        } else {
            Err(NetError::NoShare)
        }
    }

    fn disconnect(&self, _mount: &Mount) {}
}

fn share_of(server: &str, name: &str) -> ShareName {
    ShareName {
        server: server.to_string(),
        share: name.to_string(),
    }
}

/// A share tree: `docs\2026\` and `a.txt`.
fn fake_share_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("docs").join("2026")).expect("mkdir -p");
    File::create(dir.path().join("a.txt")).expect("create file");
    dir
}

fn unc(text: &str) -> UncPath {
    parse_unc(text).unwrap_or_else(|e| panic!("{text} should parse: {e}"))
}

/// Runs one job on the worker and waits for its result.
fn run(job: NetJob, root: &Path) -> NetResult {
    let backend: Arc<dyn NetBackend> = Arc::new(FakeShare {
        root: root.to_path_buf(),
    });
    let (tx, rx): (_, Receiver<NetResult>) = mpsc::channel();
    spawn(
        7,
        Side::Right,
        job,
        backend,
        tx,
        Arc::new(|| {}),
        ConnectReporter::silent(),
    );
    rx.recv_timeout(Duration::from_secs(10))
        .expect("the worker sends a result")
}

fn names(
    outcome: &Result<(PathBuf, Vec<commander::fs::Entry>), NetFailure>,
) -> Vec<(String, EntryKind)> {
    let (_, entries) = outcome.as_ref().expect("a listing");
    entries.iter().map(|e| (e.name.clone(), e.kind)).collect()
}

#[test]
fn the_worker_returns_a_listing_for_a_fake_share() {
    let tree = fake_share_tree();
    let result = run(
        NetJob::Open {
            share: share_of("srv", "share"),
            unc: unc(r"\\srv\share\docs"),
            creds: None,
        },
        tree.path(),
    );

    assert_eq!(result.id, 7);
    assert_eq!(result.side, Side::Right);
    let mount = result.mount.as_ref().expect("the connect succeeded");
    assert_eq!(mount.local_root, tree.path());
    let (path, _) = result.outcome.as_ref().expect("a listing");
    assert_eq!(path, &tree.path().join("docs"));
    // Inside the share a `[..]` row comes first, then the folder's contents.
    assert_eq!(
        names(&result.outcome),
        vec![
            ("..".to_string(), EntryKind::Parent),
            ("2026".to_string(), EntryKind::Dir),
        ]
    );
}

/// T173/Finding 61 (reversing Q131): a fresh `Open` connect that lands
/// exactly on the share root now gets a `[..]` row too, same as any other
/// folder - `has_parent` no longer depends on `unc.rest`.
#[test]
fn the_share_root_listing_also_has_a_parent_row() {
    let tree = fake_share_tree();
    let result = run(
        NetJob::Open {
            share: share_of("srv", "share"),
            unc: unc(r"\\srv\share\"),
            creds: None,
        },
        tree.path(),
    );

    assert_eq!(
        names(&result.outcome),
        vec![
            ("..".to_string(), EntryKind::Parent),
            ("docs".to_string(), EntryKind::Dir),
            ("a.txt".to_string(), EntryKind::File),
        ]
    );
}

#[test]
fn a_refused_connect_gives_the_net_error_and_no_mount() {
    let tree = fake_share_tree();
    let result = run(
        NetJob::Open {
            share: share_of("srv", "nosuch"),
            unc: unc(r"\\srv\nosuch"),
            creds: None,
        },
        tree.path(),
    );

    assert!(result.mount.is_none());
    assert_eq!(
        result.outcome.err(),
        Some(NetFailure::Net(NetError::NoShare))
    );
}

#[test]
fn a_list_job_reports_a_missing_folder_as_not_found() {
    let tree = fake_share_tree();
    let result = run(
        NetJob::List {
            path: tree.path().join("nosuch"),
            has_parent: true,
        },
        tree.path(),
    );

    assert!(result.mount.is_none());
    assert_eq!(result.outcome.err(), Some(NetFailure::NotFound));
}

#[test]
fn a_list_job_reports_a_file_as_not_a_directory() {
    let tree = fake_share_tree();
    let result = run(
        NetJob::List {
            path: tree.path().join("a.txt"),
            has_parent: true,
        },
        tree.path(),
    );

    assert_eq!(result.outcome.err(), Some(NetFailure::NotDir));
}

#[test]
fn a_list_job_honours_has_parent() {
    let tree = fake_share_tree();
    let with = run(
        NetJob::List {
            path: tree.path().join("docs"),
            has_parent: true,
        },
        tree.path(),
    );
    let without = run(
        NetJob::List {
            path: tree.path().join("docs"),
            has_parent: false,
        },
        tree.path(),
    );

    assert_eq!(names(&with.outcome)[0].0, "..");
    assert_eq!(
        names(&without.outcome),
        vec![("2026".to_string(), EntryKind::Dir)]
    );
}

#[test]
fn the_repaint_callback_runs_after_the_result_is_sent() {
    let tree = fake_share_tree();
    let backend: Arc<dyn NetBackend> = Arc::new(FakeShare {
        root: tree.path().to_path_buf(),
    });
    let (tx, rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let done_tx = Mutex::new(done_tx);
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = done_tx.lock().map(|tx| tx.send(()));
    });
    spawn(
        1,
        Side::Left,
        NetJob::List {
            path: tree.path().to_path_buf(),
            has_parent: false,
        },
        backend,
        tx,
        repaint,
        ConnectReporter::silent(),
    );

    done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("repaint is called");
    // The result is already in the channel by the time repaint ran.
    let result = rx.try_recv().expect("the result was sent before repaint");
    assert_eq!(result.id, 1);
}
