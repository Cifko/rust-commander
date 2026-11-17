//! The background read that opens an archive on Enter/`cd` (F40.2, F40.15),
//! mirroring `net::worker`'s own pattern (5.9 "Worker"): a pure `run`/
//! `locate` the tests can call directly with no thread involved, and
//! `spawn` wrapping it on a real one, so the UI thread never waits for a
//! disk read that can be as slow as a 20,000-member Zip's own central
//! directory (F40.15).
//!
//! `ArchiveJob::Unpack` and `ArchiveOutcome::Unpacked` are declared here
//! already, with their final shape, but T184 never builds or produces one -
//! that is T186's own job (F40.8, "Unpack").

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::app::Side;
use crate::fs::Entry;
use crate::net::worker::{list, NetFailure};

use super::{
    archive_candidates, read_index, ArchiveError, ArchiveIndex, InnerError, PlannedMember,
};

/// One request for the worker.
#[derive(Debug)]
pub enum ArchiveJob {
    /// Locates the archive in `target` (5.20 "Locating") and reads it, or
    /// lists `target` as a plain folder when it is not inside an archive at
    /// all. `has_parent` is `target`'s own `[..]`-row rule (`net::worker::
    /// list`'s own parameter), used only by the plain-listing fallback - an
    /// archive folder always gets a `[..]` row regardless (F40.3).
    Open { target: PathBuf, has_parent: bool },
    /// T186's own job (F40.8): extracts one member to `dest` for F3/Enter.
    /// Never built or started by this task.
    Unpack {
        index: Arc<ArchiveIndex>,
        member: PlannedMember,
        dest: PathBuf,
        cancel: Arc<AtomicBool>,
    },
}

/// What the worker sends back for one request.
#[derive(Debug)]
pub enum ArchiveOutcome {
    /// `target` resolved into an archive. `inner` is the archive's own
    /// spelling of the parts past the archive file, resolved on this thread
    /// (the index is already in hand) whenever `listing` is `Ok` - unchanged
    /// (whatever `archive_candidates` found in `target`'s own text) when it
    /// is `Err`, since there is then no folder to resolve a spelling from.
    Opened {
        index: Arc<ArchiveIndex>,
        inner: Vec<String>,
        listing: Result<Vec<Entry>, InnerError>,
    },
    /// `target` was not inside any archive after all - exactly a
    /// `NetJob::List` outcome, reused (`net::worker::list`).
    Plain(Result<(PathBuf, Vec<Entry>), NetFailure>),
    /// A candidate that really is a file could not be read as an archive
    /// (F40.12).
    OpenFailed { file: PathBuf, error: ArchiveError },
    /// T186's own outcome. Never produced by this task's `Open` job.
    Unpacked(Result<PathBuf, ArchiveError>),
}

/// What the worker sends back for one request.
#[derive(Debug)]
pub struct ArchiveResult {
    /// The request's id, so the app can tell a current result from a stale
    /// one (F23.9).
    pub id: u64,
    pub side: Side,
    pub outcome: ArchiveOutcome,
}

/// Starts `job` on a new thread and sends its result on `tx`, then calls
/// `repaint` so the UI wakes up to pick it up - `net::worker::spawn`'s own
/// pattern.
pub fn spawn(
    id: u64,
    side: Side,
    job: ArchiveJob,
    tx: Sender<ArchiveResult>,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        let outcome = run(job);
        // A send error only means the app has already gone away.
        let _ = tx.send(ArchiveResult { id, side, outcome });
        repaint();
    });
}

/// Does one request. Runs on the worker thread.
fn run(job: ArchiveJob) -> ArchiveOutcome {
    match job {
        ArchiveJob::Open { target, has_parent } => locate(&target, has_parent),
        ArchiveJob::Unpack { .. } => {
            unreachable!("T186's own job: no `ArchiveJob::Unpack` is ever started yet")
        }
    }
}

/// 5.20 "Locating": `target` is a real directory (stays a plain folder, even
/// when it is named like an archive, e.g. `x.zip`), the archive is one of
/// its lexical candidates (shortest first), or neither - in which case this
/// falls back to a plain listing of `target` itself, carrying whatever
/// F12.8/F23.8 texts `net::worker::list` already gives a real failure.
fn locate(target: &Path, has_parent: bool) -> ArchiveOutcome {
    if fs::metadata(target).is_ok_and(|meta| meta.is_dir()) {
        return ArchiveOutcome::Plain(list(target, has_parent));
    }
    for (candidate, inner) in archive_candidates(target) {
        match fs::metadata(&candidate) {
            Ok(meta) if meta.is_file() => {
                return match read_index(&candidate) {
                    Ok(index) => {
                        let listing = index.list(&inner);
                        // The archive's own spelling, once the listing is
                        // known to resolve at all - cheap, since the index is
                        // already fully in memory on this same thread.
                        let inner = match &listing {
                            Ok(_) => index.resolve(&inner).unwrap_or(inner),
                            Err(_) => inner,
                        };
                        ArchiveOutcome::Opened {
                            index: Arc::new(index),
                            inner,
                            listing,
                        }
                    }
                    Err(error) => ArchiveOutcome::OpenFailed {
                        file: candidate,
                        error,
                    },
                };
            }
            // A real directory of this name: not the archive, keep walking
            // longer candidates (a deeper component might still be one).
            Ok(_) => continue,
            // Missing (or some other stat failure): the walk stops here, and
            // falls through to the plain listing below, whose own NotFound/
            // Read texts already cover it (5.20 "Locating" step 3).
            Err(_) => break,
        }
    }
    ArchiveOutcome::Plain(list(target, has_parent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::ArchiveFormat;
    use std::io::Write;

    /// A minimal, real one-member Zip, built with the `zip` crate's own
    /// writer - never a hand-rolled byte layout (T181's own testing rule).
    fn write_zip(path: &Path, member: &str, contents: &[u8]) {
        let file = std::fs::File::create(path).expect("create");
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file(member, zip::write::SimpleFileOptions::default())
            .expect("start_file");
        zip.write_all(contents).expect("write_all");
        zip.finish().expect("finish");
    }

    #[test]
    fn a_real_directory_named_like_an_archive_stays_a_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = dir.path().join("x.zip");
        std::fs::create_dir(&fake).expect("mkdir");
        std::fs::write(fake.join("inside.txt"), b"hi").expect("write");

        let outcome = locate(&fake, true);
        match outcome {
            ArchiveOutcome::Plain(Ok((path, entries))) => {
                assert_eq!(path, fake);
                assert!(entries.iter().any(|e| e.name == "inside.txt"));
            }
            other => panic!("expected a plain directory listing, got {other:?}"),
        }
    }

    #[test]
    fn a_real_zip_file_is_located_and_opened() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pack.zip");
        write_zip(&path, "readme.txt", b"hello");

        let outcome = locate(&path, true);
        match outcome {
            ArchiveOutcome::Opened {
                index,
                inner,
                listing,
            } => {
                assert_eq!(index.file, path);
                assert_eq!(index.format, ArchiveFormat::Zip);
                assert!(inner.is_empty());
                let entries = listing.expect("root must resolve");
                assert!(entries.iter().any(|e| e.name == "readme.txt"));
            }
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    #[test]
    fn a_folder_inside_the_archive_resolves_with_the_archives_own_spelling() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pack.zip");
        write_zip(&path, "Docs/a.txt", b"hi");
        let target = path.join("docs"); // typed lower-case, F40.4

        let outcome = locate(&target, true);
        match outcome {
            ArchiveOutcome::Opened { inner, listing, .. } => {
                assert_eq!(inner, vec!["Docs".to_string()]);
                listing.expect("docs must resolve case-insensitively");
            }
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_part_inside_an_otherwise_real_archive_gives_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pack.zip");
        write_zip(&path, "readme.txt", b"hi");
        let target = path.join("nope");

        let outcome = locate(&target, true);
        match outcome {
            ArchiveOutcome::Opened { listing, .. } => {
                assert_eq!(listing, Err(InnerError::NotFound));
            }
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    #[test]
    fn a_damaged_archive_file_gives_open_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pack.zip");
        std::fs::write(&path, b"not a zip at all").expect("write");

        let outcome = locate(&path, true);
        match outcome {
            ArchiveOutcome::OpenFailed { file, error } => {
                assert_eq!(file, path);
                assert!(matches!(error, ArchiveError::Invalid(ArchiveFormat::Zip)));
            }
            other => panic!("expected OpenFailed, got {other:?}"),
        }
    }

    #[test]
    fn a_path_naming_no_archive_at_all_falls_back_to_a_plain_listing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("nope");

        let outcome = locate(&target, true);
        match outcome {
            ArchiveOutcome::Plain(Err(NetFailure::NotFound)) => {}
            other => panic!("expected a plain NotFound, got {other:?}"),
        }
    }

    #[test]
    fn a_directory_candidate_is_skipped_in_favor_of_a_longer_one() {
        // "a.zip" is a real directory (not the archive); the archive is the
        // longer candidate "a.zip/b.zip" underneath it.
        let dir = tempfile::tempdir().expect("tempdir");
        let outer = dir.path().join("a.zip");
        std::fs::create_dir(&outer).expect("mkdir");
        let inner_path = outer.join("b.zip");
        write_zip(&inner_path, "readme.txt", b"hi");
        let target = inner_path.join("readme.txt");

        let outcome = locate(&target, true);
        match outcome {
            ArchiveOutcome::Opened { index, inner, .. } => {
                assert_eq!(index.file, inner_path);
                assert_eq!(inner, vec!["readme.txt".to_string()]);
            }
            other => panic!("expected Opened on the inner archive, got {other:?}"),
        }
    }
}
