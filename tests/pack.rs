//! Integration tests for `ops::pack` (DESIGN.md T234, F45.6-F45.10): the
//! archive layout/metadata round trip (F45.13's worked example), the
//! level-to-method mapping at the two extremes, F45.7's conflict prompt
//! (Skip/Overwrite/Cancel), F45.8/F45.9's cancel-mid-file and no-half-
//! written-file guarantee, F45.10's per-item-vs-fatal error split, and the
//! F45.6 "the archive never contains itself"/Q12 junction-skip rules - all
//! driven through a real `JobQueue` (T12), with conflicts answered by a
//! scripted responder exactly like `tests/copy.rs`'s own `answer_conflict`
//! pattern.
//!
//! `write_archive`'s own "a writer that fails after N bytes" disk-full test
//! lives as a unit test inside `src/ops/pack.rs` instead, not here: that
//! function is deliberately private (DESIGN.md's own sketch: "private, but
//! named so the tests can reach them through #[cfg(test)]"), so only a test
//! inside the module itself can inject a custom failing writer into it - an
//! external integration test has no way to reach a private function at all.

use std::fs::{self, File};
use std::io::Read;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use commander::archive::{self, extract};
use commander::fs::{Entry, EntryKind};
use commander::jobs::{ConflictChoice, JobEvent, JobId, JobOutcome, JobQueue};
use commander::ops::pack::{default_archive_name, pack_job, resolve_pack_target, PackNameError};
use commander::ops::Destination;
use zip::{CompressionMethod, ZipArchive};

fn mkdir_all(path: &Path) {
    fs::create_dir_all(path).expect("create_dir_all");
}

fn write(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        mkdir_all(parent);
    }
    fs::write(path, contents).expect("write file");
}

fn noop_repaint() -> Box<dyn Fn() + Send> {
    Box::new(|| {})
}

/// Mirrors `tests/copy.rs`'s own helper of the same name.
fn wait_for<F: Fn(&JobEvent) -> bool>(
    queue: &JobQueue,
    pred: F,
    timeout: Duration,
) -> Vec<JobEvent> {
    let start = Instant::now();
    let mut all = Vec::new();
    loop {
        all.extend(queue.poll());
        if all.iter().any(&pred) {
            return all;
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for a matching JobEvent, got {all:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_finished(queue: &JobQueue, id: JobId, timeout: Duration) -> JobOutcome {
    let events = wait_for(
        queue,
        |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
        timeout,
    );
    events
        .into_iter()
        .find_map(|e| match e {
            JobEvent::Finished(fid, outcome) if fid == id => Some(outcome),
            _ => None,
        })
        .expect("wait_for guarantees a matching Finished event is present")
}

/// Runs `sources` -> `target` as a pack job (`level`) on a fresh `JobQueue`,
/// answering every `Conflict` event in order with the next entry of
/// `answers` (F45.7) - mirrors `tests/copy.rs`'s
/// `run_copy_with_scripted_conflicts`.
fn run_pack_with_scripted_conflicts(
    sources: Vec<PathBuf>,
    target: PathBuf,
    level: u8,
    answers: &[ConflictChoice],
) -> JobOutcome {
    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(pack_job(sources, target, level));

    let start = Instant::now();
    let mut next_answer = 0usize;
    let outcome = 'wait: loop {
        for event in queue.poll() {
            match event {
                JobEvent::Conflict(cid, _) if cid == id => {
                    let choice = *answers.get(next_answer).unwrap_or_else(|| {
                        panic!("more conflicts than scripted answers (used {next_answer})")
                    });
                    next_answer += 1;
                    queue.answer_conflict(id, choice);
                }
                JobEvent::Finished(fid, outcome) if fid == id => break 'wait outcome,
                _ => {}
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "job never finished"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(
        next_answer,
        answers.len(),
        "expected exactly {} conflict(s) to be asked, but only {next_answer} were",
        answers.len()
    );
    outcome
}

fn open_zip(path: &Path) -> ZipArchive<File> {
    ZipArchive::new(File::open(path).expect("open zip")).expect("valid zip")
}

fn read_member(zip: &mut ZipArchive<File>, name: &str) -> Vec<u8> {
    let mut file = zip.by_name(name).unwrap_or_else(|e| {
        panic!("member {name:?} not found in archive: {e}");
    });
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).expect("read member");
    buf
}

/// A local wall-clock instant with no sub-second part and an even second -
/// already exactly representable in the Zip DOS format, so the test doesn't
/// need to duplicate `dos_time`'s own rounding/timezone logic to predict
/// what comes back out.
fn exact_local_mtime(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> std::time::SystemTime {
    Local
        .with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()
        .expect("valid local time")
        .into()
}

fn set_mtime(path: &Path, t: std::time::SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .expect("open for write")
        .set_modified(t)
        .expect("set_modified");
}

// ---- F45.13's worked example: layout, metadata, round trip ---------------

#[test]
fn f45_13_worked_example_layout_and_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src_root = base.join("t");
    let docs = src_root.join("docs");
    write(
        &docs.join("x.txt"),
        b"x contents, a bit longer than one byte",
    );
    mkdir_all(&docs.join("img"));
    write(&src_root.join("a.txt"), b"a contents");
    let b_md = src_root.join("b.md");
    write(&b_md, b"b contents");

    let x_mtime = exact_local_mtime(2024, 3, 10, 9, 15, 42);
    set_mtime(&docs.join("x.txt"), x_mtime);
    let b_mtime = exact_local_mtime(2023, 11, 2, 18, 0, 0);
    set_mtime(&b_md, b_mtime);

    let other = base.join("u");
    mkdir_all(&other);
    let target = other.join("t.zip");

    // `[docs]` and `b.md` marked, in panel order (F45.13).
    let sources = vec![docs.clone(), b_md.clone()];
    let outcome = run_pack_with_scripted_conflicts(sources.clone(), target.clone(), 6, &[]);

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed, sources);

    // F40's own index: `docs/`, `docs/x.txt`, `docs/img/`, `b.md`.
    let index = archive::read_index(&target).expect("read_index must succeed");
    let root = index.list(&[]).expect("root listing");
    assert!(root
        .iter()
        .any(|e| e.name == "docs" && e.kind == commander::fs::EntryKind::Dir));
    assert!(root
        .iter()
        .any(|e| e.name == "b.md" && e.kind == commander::fs::EntryKind::File));
    let docs_listing = index.list(&["docs".to_string()]).expect("docs listing");
    assert!(docs_listing
        .iter()
        .any(|e| e.name == "x.txt" && e.kind == commander::fs::EntryKind::File));
    assert!(docs_listing
        .iter()
        .any(|e| e.name == "img" && e.kind == commander::fs::EntryKind::Dir));

    // `zip::ZipArchive` directly: names, method/level class, bytes, mtimes.
    let mut zip = open_zip(&target);
    let docs_dir = zip.by_name("docs/").expect("docs/ entry");
    assert_eq!(docs_dir.compression(), CompressionMethod::Stored);
    drop(docs_dir);

    let img_dir = zip.by_name("docs/img/").expect("docs/img/ entry");
    assert_eq!(img_dir.compression(), CompressionMethod::Stored);
    drop(img_dir);

    {
        let x_entry = zip.by_name("docs/x.txt").expect("docs/x.txt entry");
        assert_eq!(x_entry.compression(), CompressionMethod::Deflated);
        let dt = x_entry.last_modified().expect("has a modified time");
        assert_eq!(
            (
                dt.year(),
                dt.month(),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            ),
            (2024, 3, 10, 9, 15, 42)
        );
    }
    {
        let b_entry = zip.by_name("b.md").expect("b.md entry");
        assert_eq!(b_entry.compression(), CompressionMethod::Deflated);
        let dt = b_entry.last_modified().expect("has a modified time");
        assert_eq!(
            (
                dt.year(),
                dt.month(),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            ),
            (2023, 11, 2, 18, 0, 0)
        );
    }

    assert_eq!(
        read_member(&mut zip, "docs/x.txt"),
        b"x contents, a bit longer than one byte"
    );
    assert_eq!(read_member(&mut zip, "b.md"), b"b contents");
    drop(zip);

    // Review MINOR 7a: T234 explicitly asks that the round trip be checked
    // by actually extracting (F40) and comparing bytes and modification
    // times against the originals, not just inspecting the archive via
    // `zip::ZipArchive` directly.
    let extract_index = Arc::new(archive::read_index(&target).expect("read_index for extraction"));
    let docs_item = extract_index
        .plan(&["docs".to_string()], target.join("docs"))
        .expect("docs must plan for extraction");
    let b_md_item = extract_index
        .plan(&["b.md".to_string()], target.join("b.md"))
        .expect("b.md must plan for extraction");

    let extract_dir = base.join("extracted");
    mkdir_all(&extract_dir);
    let extract_queue = JobQueue::new(noop_repaint());
    let extract_id = extract_queue.submit(extract::extract_job(
        extract_index,
        vec![docs_item, b_md_item],
        Destination::IntoDir(extract_dir.clone()),
    ));
    let extract_outcome = wait_finished(&extract_queue, extract_id, Duration::from_secs(10));
    assert!(!extract_outcome.cancelled);
    assert!(
        extract_outcome.errors.is_empty(),
        "unexpected extraction errors: {:?}",
        extract_outcome.errors
    );

    let extracted_x = extract_dir.join("docs").join("x.txt");
    let extracted_b = extract_dir.join("b.md");
    assert_eq!(
        fs::read(&extracted_x).expect("read extracted x.txt"),
        b"x contents, a bit longer than one byte"
    );
    assert_eq!(
        fs::read(&extracted_b).expect("read extracted b.md"),
        b"b contents"
    );
    assert!(
        extract_dir.join("docs").join("img").is_dir(),
        "the empty docs/img folder must round-trip too"
    );
    assert_eq!(
        fs::metadata(&extracted_x)
            .expect("x.txt metadata")
            .modified()
            .expect("x.txt modified"),
        x_mtime,
        "extracted x.txt's mtime must match the original (already an even second)"
    );
    assert_eq!(
        fs::metadata(&extracted_b)
            .expect("b.md metadata")
            .modified()
            .expect("b.md modified"),
        b_mtime,
        "extracted b.md's mtime must match the original (already an even second)"
    );
}

// ---- Q252: level 0 is Stored, level 9 is Deflated -------------------------

#[test]
fn level_zero_gives_stored_and_level_nine_gives_deflated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let src = base.join("src");
    write(
        &src.join("tree").join("a.txt"),
        b"some contents to compress",
    );
    write(&src.join("solo.txt"), b"more contents here");

    let sources = vec![src.join("tree"), src.join("solo.txt")];

    let target0 = base.join("level0.zip");
    let outcome0 = run_pack_with_scripted_conflicts(sources.clone(), target0.clone(), 0, &[]);
    assert!(!outcome0.cancelled);
    assert!(outcome0.errors.is_empty());
    let mut zip0 = open_zip(&target0);
    for name in ["tree/a.txt", "solo.txt"] {
        let file = zip0.by_name(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(file.compression(), CompressionMethod::Stored, "{name}");
    }

    let target9 = base.join("level9.zip");
    let outcome9 = run_pack_with_scripted_conflicts(sources, target9.clone(), 9, &[]);
    assert!(!outcome9.cancelled);
    assert!(outcome9.errors.is_empty());
    let mut zip9 = open_zip(&target9);
    for name in ["tree/a.txt", "solo.txt"] {
        let file = zip9.by_name(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(file.compression(), CompressionMethod::Deflated, "{name}");
    }
}

// ---- F45.7: conflicts -------------------------------------------------

#[test]
fn f45_7_skip_keeps_the_old_file_and_completed_is_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    write(&a, b"new a");
    let target = base.join("a.zip");
    write(&target, b"old bytes, not even a real zip");

    let outcome =
        run_pack_with_scripted_conflicts(vec![a], target.clone(), 6, &[ConflictChoice::Skip]);

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert!(outcome.completed.is_empty());
    assert_eq!(
        fs::read(&target).expect("read target"),
        b"old bytes, not even a real zip"
    );
    assert!(!base.join("a.zip.part").exists());
}

#[test]
fn f45_7_overwrite_replaces_the_old_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    write(&a, b"new a");
    let target = base.join("a.zip");
    write(&target, b"old bytes, not even a real zip");

    let outcome = run_pack_with_scripted_conflicts(
        vec![a.clone()],
        target.clone(),
        6,
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(outcome.errors.is_empty());
    assert_eq!(outcome.completed, vec![a]);
    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "a.txt"), b"new a");
    assert!(!base.join("a.zip.part").exists());
}

#[test]
fn f45_7_cancel_job_leaves_the_old_file_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    write(&a, b"new a");
    let target = base.join("a.zip");
    write(&target, b"old bytes, not even a real zip");

    let outcome =
        run_pack_with_scripted_conflicts(vec![a], target.clone(), 6, &[ConflictChoice::Cancel]);

    assert!(outcome.cancelled);
    assert!(outcome.completed.is_empty());
    assert_eq!(
        fs::read(&target).expect("read target"),
        b"old bytes, not even a real zip"
    );
    assert!(!base.join("a.zip.part").exists());
}

// ---- F45.8/F45.9: cancel mid-file leaves no target and no .part file -----

#[test]
fn cancel_mid_file_leaves_no_target_and_no_part_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let big = base.join("big.bin");
    write(&big, &vec![3u8; 1024 * 1024 * 50]); // 50 MiB
    let target = base.join("out.zip");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(pack_job(vec![big], target.clone(), 6));

    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Progress(pid, _) if *pid == id),
        Duration::from_secs(5),
    );
    queue.cancel(id);

    let outcome = wait_finished(&queue, id, Duration::from_secs(30));
    assert!(outcome.cancelled);
    assert!(
        !target.exists(),
        "the target must never be created on cancel"
    );
    assert!(
        !base.join("out.zip.part").exists(),
        "the temporary file must be removed on cancel"
    );
}

// ---- F45.10: per-item vs fatal errors --------------------------------

#[test]
#[cfg(windows)]
fn unreadable_source_is_a_per_item_error_and_the_rest_still_publishes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let locked = base.join("locked.txt");
    write(&locked, b"cannot read me");
    let ok = base.join("ok.txt");
    write(&ok, b"perfectly readable");
    let target = base.join("out.zip");

    let _locked_handle = File::options()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .expect("lock the file with no shared access");

    let outcome =
        run_pack_with_scripted_conflicts(vec![locked.clone(), ok.clone()], target.clone(), 6, &[]);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        1,
        "expected exactly one per-item error, got {:?}",
        outcome.errors
    );
    assert_eq!(outcome.errors[0].0, locked);
    assert_eq!(outcome.completed, vec![ok]);

    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "ok.txt"), b"perfectly readable");
    assert!(
        zip.by_name("locked.txt").is_err(),
        "the unreadable source must not have produced an archive entry"
    );
}

#[test]
fn target_folder_deleted_before_the_job_gives_one_fatal_error_and_no_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    write(&a, b"contents");
    let out_dir = base.join("outdir");
    mkdir_all(&out_dir);
    let target = out_dir.join("a.zip");

    // The folder existed when the dialog opened (F45.5's `is_dir` check),
    // but is gone by the time the job actually runs.
    fs::remove_dir_all(&out_dir).expect("remove_dir_all");

    let outcome = run_pack_with_scripted_conflicts(vec![a], target.clone(), 6, &[]);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        1,
        "expected exactly one fatal error, got {:?}",
        outcome.errors
    );
    assert_eq!(outcome.errors[0].0, target);
    assert!(
        outcome.errors[0]
            .1
            .starts_with("The zip file could not be written:"),
        "{:?}",
        outcome.errors[0]
    );
    assert!(!target.exists());
    assert!(outcome.completed.is_empty());
}

#[test]
#[cfg(windows)]
fn locked_old_target_gives_could_not_be_replaced_and_old_bytes_intact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    write(&a, b"new contents");
    let target = base.join("a.zip");
    write(&target, b"old bytes, locked");

    // No `FILE_SHARE_DELETE` (unlike `std::fs::File::open`'s default share
    // mode, which does include it) - this blocks the rename/replace that
    // `std::fs::rename` needs, while still letting this test's own `fs::
    // read` below see the file (matching `tests/move.rs`'s own locked-target
    // pattern for the same rename-failure trick).
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let _locked_handle = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&target)
        .expect("lock the target with no shared access");

    let outcome =
        run_pack_with_scripted_conflicts(vec![a], target.clone(), 6, &[ConflictChoice::Overwrite]);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        1,
        "expected exactly one fatal error, got {:?}",
        outcome.errors
    );
    assert_eq!(outcome.errors[0].0, target);
    assert!(
        outcome.errors[0]
            .1
            .starts_with("The zip file could not be replaced:"),
        "{:?}",
        outcome.errors[0]
    );
    assert!(outcome.completed.is_empty());
    assert_eq!(
        fs::read(&target).expect("read target"),
        b"old bytes, locked"
    );
    assert!(
        !base.join("a.zip.part").exists(),
        "the temporary file must have been removed"
    );
}

// ---- F45.8: the numbered `.part` fallback ------------------------------

#[test]
fn pre_existing_dot_part_file_makes_the_temp_file_numbered_and_is_itself_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let a = base.join("a.txt");
    write(&a, b"contents");
    let target = base.join("a.zip");
    let stray_part = base.join("a.zip.part");
    write(&stray_part, b"stray leftover content, not ours");

    let outcome = run_pack_with_scripted_conflicts(vec![a.clone()], target.clone(), 6, &[]);

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed, vec![a]);

    assert_eq!(
        fs::read(&stray_part).expect("read stray part"),
        b"stray leftover content, not ours",
        "the pre-existing .part file must be untouched"
    );
    assert!(
        !base.join("a.zip.1.part").exists(),
        "the numbered temp file must be gone once renamed onto the target"
    );
    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "a.txt"), b"contents");
}

// ---- F45.6: the archive never contains itself --------------------------

#[test]
fn packing_a_folder_into_a_target_inside_it_never_contains_the_target_or_its_part_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let docs = base.join("docs");
    write(&docs.join("x.txt"), b"x contents");
    let target = docs.join("inner.zip");
    // A stale `inner.zip` from a previous pack, sitting right where the new
    // one will land - it is picked up by the scan like any other file, and
    // must still be excluded from the new archive (and trigger F45.7's
    // conflict prompt, since it already exists as a file).
    write(&target, b"old stale zip content");

    let outcome = run_pack_with_scripted_conflicts(
        vec![docs.clone()],
        target.clone(),
        6,
        &[ConflictChoice::Overwrite],
    );

    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );
    assert_eq!(outcome.completed, vec![docs]);

    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "docs/x.txt"), b"x contents");
    assert!(
        zip.by_name("docs/inner.zip").is_err(),
        "the archive must never contain its own target file"
    );
    assert!(!base.join("docs").join("inner.zip.part").exists());
}

// ---- Q12: a directory junction is skipped, not followed -----------------

/// Mirrors `src/ops/scan.rs`'s own junction tests: `mklink /J` needs no
/// elevated privilege, unlike a real symlink.
#[cfg(windows)]
#[test]
fn directory_junction_is_skipped_with_q12_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let tree = base.join("tree");
    write(&tree.join("top.txt"), b"top contents");

    let junction_target = base.join("junction_target");
    mkdir_all(&junction_target);
    write(&junction_target.join("inside.txt"), b"must not appear");

    let link = tree.join("link");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&junction_target)
        .status()
        .expect("mklink should run");
    assert!(status.success(), "mklink /J failed for {link:?}");

    let other = base.join("other.txt");
    write(&other, b"other contents");

    let target = base.join("out.zip");
    let outcome =
        run_pack_with_scripted_conflicts(vec![tree.clone(), other.clone()], target.clone(), 6, &[]);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        1,
        "expected exactly one skip error, got {:?}",
        outcome.errors
    );
    assert_eq!(outcome.errors[0].0, link);
    assert_eq!(
        outcome.errors[0].1,
        "directory symlinks/junctions are not followed"
    );
    assert_eq!(
        outcome.completed,
        vec![other],
        "the junction's own source must not be marked complete; the sibling source must be"
    );

    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "tree/top.txt"), b"top contents");
    assert_eq!(read_member(&mut zip, "other.txt"), b"other contents");
    assert!(
        zip.by_name("tree/link/inside.txt").is_err(),
        "the junction's contents must never have been packed"
    );
}

// ---- Independent tester pass: a mix of files and folders, some readable, --
// ---- some not, in the same job (F45.10/Q257) -------------------------------

/// Not walked through explicitly in the review discussion: several sources
/// (two plain files, two folders) in one job, with one locked file inside a
/// folder and one locked top-level file. Confirms the final archive is valid
/// and complete for everything readable, that exactly the two unreadable
/// sources get per-item errors, and that `completed` lists only the sources
/// with no error anywhere under them (F45.10's "the archive is still
/// completed and published with everything else").
#[test]
#[cfg(windows)]
fn mixed_files_and_folders_with_some_unreadable_and_some_fine() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();

    let good_dir = base.join("good_dir");
    write(&good_dir.join("g1.txt"), b"good one");
    write(&good_dir.join("g2.txt"), b"good two");

    let bad_dir = base.join("bad_dir");
    let bad_dir_locked = bad_dir.join("locked.txt");
    write(&bad_dir_locked, b"cannot read this one");
    write(
        &bad_dir.join("ok_in_bad.txt"),
        b"fine, next to a locked file",
    );

    let top_locked = base.join("top_locked.txt");
    write(&top_locked, b"top-level, locked");
    let top_ok = base.join("top_ok.txt");
    write(&top_ok, b"top-level, fine");

    let _locked_handle_1 = File::options()
        .read(true)
        .share_mode(0)
        .open(&bad_dir_locked)
        .expect("lock bad_dir/locked.txt");
    let _locked_handle_2 = File::options()
        .read(true)
        .share_mode(0)
        .open(&top_locked)
        .expect("lock top_locked.txt");

    let target = base.join("mixed.zip");
    let sources = vec![
        good_dir.clone(),
        bad_dir.clone(),
        top_locked.clone(),
        top_ok.clone(),
    ];
    let outcome = run_pack_with_scripted_conflicts(sources, target.clone(), 6, &[]);

    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.errors.len(),
        2,
        "expected exactly the two locked files as per-item errors, got {:?}",
        outcome.errors
    );
    let error_paths: Vec<&PathBuf> = outcome.errors.iter().map(|(p, _)| p).collect();
    assert!(error_paths.contains(&&bad_dir_locked));
    assert!(error_paths.contains(&&top_locked));

    assert_eq!(
        outcome.completed,
        vec![good_dir.clone(), top_ok.clone()],
        "only the fully-successful sources (no error anywhere under them) must be completed"
    );

    // The archive must be valid (ZipArchive::new succeeds) and complete for
    // every readable source, while never containing the unreadable ones.
    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "good_dir/g1.txt"), b"good one");
    assert_eq!(read_member(&mut zip, "good_dir/g2.txt"), b"good two");
    assert_eq!(
        read_member(&mut zip, "bad_dir/ok_in_bad.txt"),
        b"fine, next to a locked file"
    );
    assert_eq!(read_member(&mut zip, "top_ok.txt"), b"top-level, fine");
    assert!(
        zip.by_name("bad_dir/").is_ok(),
        "bad_dir's own directory entry must still be present even though one file under it failed"
    );
    assert!(
        zip.by_name("bad_dir/locked.txt").is_err(),
        "the locked file inside bad_dir must not be in the archive"
    );
    assert!(
        zip.by_name("top_locked.txt").is_err(),
        "the locked top-level file must not be in the archive"
    );
}

// ---- Independent tester pass: Stored vs Deflated is a real byte-size ------
// ---- difference, not just a label (Q252) -----------------------------------

#[test]
fn stored_vs_deflated_gives_measurably_different_archive_sizes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    // Highly compressible: one repeated byte, large enough that Deflate's
    // saving is unmistakable and not just header-size noise.
    let content = vec![b'A'; 200_000];
    write(&base.join("compressible.bin"), &content);
    let source = base.join("compressible.bin");

    let target_stored = base.join("stored.zip");
    let outcome_stored =
        run_pack_with_scripted_conflicts(vec![source.clone()], target_stored.clone(), 0, &[]);
    assert!(!outcome_stored.cancelled);
    assert!(outcome_stored.errors.is_empty());

    let target_deflated = base.join("deflated.zip");
    let outcome_deflated =
        run_pack_with_scripted_conflicts(vec![source], target_deflated.clone(), 9, &[]);
    assert!(!outcome_deflated.cancelled);
    assert!(outcome_deflated.errors.is_empty());

    // Sanity: both archives actually hold the full uncompressed content.
    let mut zip_stored = open_zip(&target_stored);
    assert_eq!(read_member(&mut zip_stored, "compressible.bin"), content);
    let mut zip_deflated = open_zip(&target_deflated);
    assert_eq!(read_member(&mut zip_deflated, "compressible.bin"), content);

    let stored_len = fs::metadata(&target_stored).expect("stored metadata").len();
    let deflated_len = fs::metadata(&target_deflated)
        .expect("deflated metadata")
        .len();

    assert!(
        stored_len > deflated_len,
        "Stored archive ({stored_len} bytes) must be larger than Deflated ({deflated_len} bytes)"
    );
    assert!(
        (deflated_len as u64) < (stored_len as u64) / 2,
        "200000 repeated bytes should deflate to well under half the Stored size: \
         stored={stored_len}, deflated={deflated_len}"
    );
    // Stored holds the data as-is, so the archive must be at least as big as
    // the raw content.
    assert!(stored_len >= content.len() as u64);
}

// ---- Independent tester pass: a genuinely large file, both ways ------------

#[test]
fn large_file_several_mb_packs_correctly_byte_for_byte() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    // 8 MiB, spanning several 1 MiB copy chunks, with non-trivial content
    // (a repeating byte ramp) rather than all-zero/all-same bytes.
    let data_len = 8 * 1024 * 1024;
    let mut data = Vec::with_capacity(data_len);
    for i in 0..data_len {
        data.push((i % 251) as u8);
    }
    let src = base.join("large.bin");
    write(&src, &data);
    let target = base.join("large.zip");

    let outcome = run_pack_with_scripted_conflicts(vec![src], target.clone(), 6, &[]);
    assert!(!outcome.cancelled);
    assert!(
        outcome.errors.is_empty(),
        "unexpected errors: {:?}",
        outcome.errors
    );

    let mut zip = open_zip(&target);
    assert_eq!(read_member(&mut zip, "large.bin"), data);
}

#[test]
fn cancel_mid_large_file_leaves_no_target_or_any_numbered_part_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let big = base.join("big2.bin");
    write(&big, &vec![9u8; 1024 * 1024 * 40]); // 40 MiB
    let target = base.join("out2.zip");

    let queue = JobQueue::new(noop_repaint());
    let id = queue.submit(pack_job(vec![big.clone()], target.clone(), 6));

    wait_for(
        &queue,
        |e| matches!(e, JobEvent::Progress(pid, _) if *pid == id),
        Duration::from_secs(5),
    );
    queue.cancel(id);

    let outcome = wait_finished(&queue, id, Duration::from_secs(30));
    assert!(outcome.cancelled);

    // Actually inspect the directory listing rather than trusting a single
    // `.exists()` assertion on one guessed name: the only thing left in
    // `base` must be the original source file - no target, and no
    // `.part`/`.N.part` file under any number.
    let mut names: Vec<String> = fs::read_dir(base)
        .expect("read_dir base")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["big2.bin".to_string()],
        "the temp directory must contain nothing but the original source file after a cancel"
    );
}

// ---- Independent tester pass: resolve_pack_target / default_archive_name --
// ---- spot-checks beyond the existing suite (F45.5/Q250) --------------------

#[test]
fn resolve_pack_target_rejects_a_control_character_not_in_the_explicit_list() {
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path();
    // A tab is `is_control()` but not one of the seven explicitly-listed
    // punctuation characters - exercises the `|| c.is_control()` arm on its
    // own, not just the explicit character class.
    let err = resolve_pack_target(folder, r"C:\u", "a\tb").expect_err("must fail");
    assert_eq!(err, PackNameError::InvalidChar);
    assert_eq!(
        err.to_string(),
        "A file name cannot contain any of these characters: < > : \" | ? *"
    );
}

#[test]
fn default_archive_name_multi_dot_file_uses_the_f1_4_split_not_the_first_dot() {
    // F1.4's split takes the *last* dot (`split_name_ext`'s own
    // `rfind('.')`), so a multi-extension name like `archive.tar.gz` must
    // give the stem `archive.tar`, not `archive`.
    let e = Entry {
        name: "archive.tar.gz".to_string(),
        kind: EntryKind::File,
        size: 0,
        modified: None,
        hidden: false,
    };
    assert_eq!(default_archive_name(Some(&e), r"C:\u"), "archive.tar.zip");
}
