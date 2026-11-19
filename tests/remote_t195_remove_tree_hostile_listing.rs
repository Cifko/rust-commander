//! Independent acceptance pass (tester role) over T195's default
//! `RemoteFs::remove_tree` safety against a malicious/odd listing
//! (DESIGN.md's own rule, `src/remote/mod.rs`'s `RemoteFs::remove_tree` doc
//! comment: "`.`/`..` rows, and any row whose name contains `/`, are
//! skipped defensively").
//!
//! This uses a FRESH, from-scratch fake `RemoteFs` written only for this
//! test file, not the programmer's own `TreeFs` fixture in
//! `src/remote/mod.rs`'s test module - per the task's request to probe this
//! from as independent an angle as practical. `HostileListingFs` below
//! answers exactly one scripted tree (`/evil`) and panics on any path it
//! was not told to expect, so if the skip logic ever let a hostile name
//! through to `lstat`/`list`/`remove_file`, the test fails loudly (a panic)
//! rather than silently passing.

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use commander::remote::{
    RemoteEntry, RemoteError, RemoteFs, RemoteKind, RemoteListing, RemoteMeta, RemotePath,
    RemoteWriter, SkipKind,
};

fn dir_meta() -> RemoteMeta {
    RemoteMeta {
        kind: RemoteKind::Dir,
        size: 0,
        modified: None,
        is_link: false,
    }
}

fn file_meta() -> RemoteMeta {
    RemoteMeta {
        kind: RemoteKind::File,
        size: 0,
        modified: None,
        is_link: false,
    }
}

fn entry(name: &str, meta: RemoteMeta) -> RemoteEntry {
    RemoteEntry {
        name: name.to_string(),
        meta,
    }
}

fn listing(entries: Vec<RemoteEntry>) -> RemoteListing {
    RemoteListing {
        entries,
        skipped: 0,
        skipped_kind: SkipKind::None,
    }
}

/// A from-scratch fake answering exactly the `/evil` tree below, recording
/// every `remove_file`/`remove_dir` call it receives. Every other method
/// either panics (never expected to be called by the default
/// `remove_tree`) or panics on an unexpected path, so a skip that fails to
/// fire shows up as a hard test failure, not a silently-wrong result.
struct HostileListingFs {
    removed: Mutex<Vec<String>>,
}

impl HostileListingFs {
    fn new() -> Self {
        HostileListingFs {
            removed: Mutex::new(Vec::new()),
        }
    }
}

impl RemoteFs for HostileListingFs {
    fn home(&self) -> Result<RemotePath, RemoteError> {
        panic!("remove_tree's default must never call home()")
    }

    fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        panic!("remove_tree's default must never call stat() (it uses lstat): {p:?}")
    }

    fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
        match p.as_str() {
            "/evil" => Ok(Some(dir_meta())),
            "/evil/normalsub" => Ok(Some(dir_meta())),
            other => panic!(
                "lstat() reached a path a hostile listing row must have been skipped \
                 before ever reaching: {other:?} - the '.'/'..'/'/'-containing-name guard \
                 did not fire"
            ),
        }
    }

    fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
        match dir.as_str() {
            "/evil" => Ok(listing(vec![
                // Every one of these five rows must be skipped before
                // `remove_tree` ever turns them into a `p.child(..)` call.
                entry(".", dir_meta()),
                entry("..", dir_meta()),
                entry("../../secret", file_meta()),
                entry("sub/evil", file_meta()),
                entry(
                    "link/evil",
                    RemoteMeta {
                        is_link: true,
                        ..dir_meta()
                    },
                ),
                // The two legitimate rows: a plain file, and a subfolder
                // that must still be recursed into normally - proving the
                // guard skips only the hostile rows, not everything.
                entry("normal.txt", file_meta()),
                entry("normalsub", dir_meta()),
            ])),
            "/evil/normalsub" => Ok(listing(vec![entry("leaf.txt", file_meta())])),
            other => panic!(
                "list() reached a path a hostile listing row must have been skipped \
                 before ever reaching: {other:?}"
            ),
        }
    }

    fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
        panic!("remove_tree's default must never call open_read(): {p:?}")
    }

    fn create(
        &self,
        p: &RemotePath,
        _size: u64,
        _modified: Option<SystemTime>,
    ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
        panic!("remove_tree's default must never call create(): {p:?}")
    }

    fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        panic!("remove_tree's default must never call mkdir(): {p:?}")
    }

    fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.removed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(p.as_str().to_string());
        Ok(())
    }

    fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
        self.removed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(p.as_str().to_string());
        Ok(())
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        panic!("remove_tree's default must never call rename(): {from:?} -> {to:?}")
    }

    fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
        Ok(self)
    }

    fn close(&self) {}
}

#[test]
fn remove_tree_skips_dot_dot_dot_and_slash_containing_rows_from_a_hostile_listing() {
    let fs = HostileListingFs::new();

    fs.remove_tree(&RemotePath::root().child("evil"))
        .expect("remove_tree over a hostile listing must still succeed");

    let removed = fs.removed.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        removed,
        vec![
            "/evil/normal.txt".to_string(),
            "/evil/normalsub/leaf.txt".to_string(),
            "/evil/normalsub".to_string(),
            "/evil".to_string(),
        ],
        "only the two legitimate rows (and their own real contents) were ever \
         touched - every hostile row from the listing was skipped outright, \
         with no call for '/evil/..', '/', '/evil/../../secret', \
         '/evil/sub/evil' or '/evil/link/evil' anywhere in the recorded calls"
    );
}

#[test]
fn remove_tree_on_a_hostile_listing_whose_only_rows_are_dot_dot_slash_and_link_removes_nothing_but_the_folder_itself(
) {
    // A second, narrower fake: `/evil` holds ONLY hostile rows - no
    // legitimate file or subfolder at all - so the only recorded call must
    // be removing the (now, from this fake's point of view, empty-after-
    // skipping) folder itself.
    struct OnlyHostileFs {
        removed: Mutex<Vec<String>>,
    }
    impl RemoteFs for OnlyHostileFs {
        fn home(&self) -> Result<RemotePath, RemoteError> {
            unreachable!()
        }
        fn stat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            unreachable!()
        }
        fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            match p.as_str() {
                "/evil" => Ok(Some(dir_meta())),
                other => panic!("unexpected lstat path {other:?}"),
            }
        }
        fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
            match dir.as_str() {
                "/evil" => Ok(listing(vec![
                    entry("..", dir_meta()),
                    entry(".", dir_meta()),
                    entry("../escape.txt", file_meta()),
                ])),
                other => panic!("unexpected list path {other:?}"),
            }
        }
        fn open_read(&self, _p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
            unreachable!()
        }
        fn create(
            &self,
            _p: &RemotePath,
            _size: u64,
            _modified: Option<SystemTime>,
        ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
            unreachable!()
        }
        fn mkdir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unreachable!()
        }
        fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
            self.removed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(p.as_str().to_string());
            Ok(())
        }
        fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
            self.removed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(p.as_str().to_string());
            Ok(())
        }
        fn rename(&self, _from: &RemotePath, _to: &RemotePath) -> Result<(), RemoteError> {
            unreachable!()
        }
        fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
            Ok(self)
        }
        fn close(&self) {}
    }

    let fs = OnlyHostileFs {
        removed: Mutex::new(Vec::new()),
    };

    fs.remove_tree(&RemotePath::root().child("evil"))
        .expect("remove_tree over an all-hostile listing must still succeed");

    assert_eq!(
        fs.removed.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        vec!["/evil".to_string()],
        "every row was hostile and skipped; only the folder itself was removed"
    );
}
