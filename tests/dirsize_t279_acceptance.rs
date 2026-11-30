//! Independent tester pass for T279 (F52: directory size on Space/Insert,
//! walk/cache/state layer only - no UI yet, that's T280).
//!
//! These are deliberately black-box: everything here goes through
//! `PanelState`'s public API (`start_dir_size`, `dir_size`,
//! `is_calculating_dir_sizes`, `poll_dir_sizes`, `listing_generation`,
//! `refresh`/`change_dir`) the way a real caller (T280, not yet written)
//! would, against real temp directories on disk - not by poking
//! `panel.rs`'s private `dir_sizes`/`dir_size_pending` fields. Where the
//! programmer's own unit tests (`src/panel.rs`, `src/dirsize.rs`) already
//! cover a case, these are written independently rather than re-run, though
//! some fixture patterns (the `DenyReadGuard` icacls helper, `mklink /J` for
//! junctions) are deliberately copied from the project's own established
//! convention (`tests/panel.rs`, `src/ops/scan.rs`) rather than reinvented.
//!
//! Acceptance criteria exercised: F52.3 (walk - symlinks/junctions never
//! followed, unreadable entries skipped not fatal), F52.4 (local-only scope:
//! archive/remote/UNC/network-mount all excluded), F52.6 (cache tied to
//! listing_generation, cleared on any listing replacement), F52.7 (errors
//! never show misleadingly, including an access-denied *root* settling to no
//! result, not stuck "Calculating" forever), plus F52.1's "never restarts an
//! already-marked/calculating/done entry" (Q330) and "File/Parent are always
//! a no-op" rules.

#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use commander::archive::{ArchiveFormat, ArchiveIndex};
use commander::panel::{DirSize, PanelState};
use commander::remote::{RemoteLoc, RemotePath, Scheme, ServerKey};

fn mkdir_all(path: &std::path::Path) {
    std::fs::create_dir_all(path).expect("create_dir_all");
}

fn write(path: &std::path::Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        mkdir_all(parent);
    }
    std::fs::write(path, contents).expect("write file");
}

/// Polls `panel.poll_dir_sizes()` (never a blocking wait, matching the design's
/// own "nothing is ever joined/waited on" rule, Q334) until `is_calculating_dir_sizes()`
/// goes back to `false`, or `timeout` elapses. Returns whether it settled.
fn wait_until_not_calculating(panel: &mut PanelState, timeout: Duration) -> bool {
    let start = Instant::now();
    while panel.is_calculating_dir_sizes() {
        if start.elapsed() >= timeout {
            return false;
        }
        panel.poll_dir_sizes();
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

fn remote_loc_fixture() -> RemoteLoc {
    RemoteLoc {
        server: ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "srv".to_string(),
            host_shown: "srv".to_string(),
            port: Scheme::Sftp.default_port(),
        },
        path: RemotePath::root().child("home").child("bob"),
    }
}

// ---- 1. Real nested tree, correct total, excluding a junction's target ----

/// F52.1/F52.3: marking a real directory with a nested subtree sums every
/// regular file recursively, and a nested junction's target is excluded
/// entirely from the total (symlinks/junctions are never followed).
#[cfg(windows)]
#[test]
fn marking_a_nested_tree_settles_on_the_correct_total_excluding_a_junctions_target() {
    let base_dir = tempfile::tempdir().expect("tempdir");
    let base = base_dir.path();

    // The directory the test actually marks (Space on it, in spirit).
    write(&base.join("tree").join("top.txt"), b"12345"); // 5 bytes, counted
    write(
        &base.join("tree").join("sub").join("nested.txt"),
        b"1234567", // 7 bytes, counted
    );

    // A junction nested inside `tree`, whose target must be excluded.
    let target = base.join("junction_target");
    mkdir_all(&target);
    write(
        &target.join("inside.txt"),
        b"this must never be counted at all",
    );
    let link = base.join("tree").join("sub").join("link_to_target");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .status()
        .expect("mklink should run");
    assert!(status.success(), "mklink /J failed for {link:?}");

    let mut panel = PanelState::open(base.to_path_buf()).expect("open base");
    assert!(
        panel.entries.iter().any(|e| e.name == "tree"),
        "sanity: the real listing must contain the tree dir"
    );

    panel.start_dir_size("tree", false);
    assert_eq!(panel.dir_size("tree"), Some(DirSize::Calculating));

    assert!(
        wait_until_not_calculating(&mut panel, Duration::from_secs(10)),
        "calculation never settled"
    );

    assert_eq!(
        panel.dir_size("tree"),
        Some(DirSize::Done(12)),
        "total must be exactly top.txt (5) + nested.txt (7) = 12, excluding \
         the junction target's 34-byte file entirely"
    );
}

// ---- 2. File/Parent marking is a complete no-op ----

/// F52.1: marking a plain file (a real one, from a real directory listing)
/// never creates a cache entry and never starts a background calculation.
#[test]
fn marking_a_real_file_entry_is_a_complete_no_op() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(&dir.path().join("a.txt"), b"hello");
    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    assert!(panel.entries.iter().any(|e| e.name == "a.txt"));

    panel.start_dir_size("a.txt", false);

    assert_eq!(panel.dir_size("a.txt"), None, "no cache entry must appear");
    assert!(!panel.is_calculating_dir_sizes());

    // Give a hypothetical stray background thread a moment to misbehave,
    // then check again - a true no-op never produces a late cache entry.
    std::thread::sleep(Duration::from_millis(200));
    panel.poll_dir_sizes();
    assert_eq!(panel.dir_size("a.txt"), None);
    assert!(!panel.is_calculating_dir_sizes());
}

/// F52.1: marking the real `..` (`Parent`) row is the same complete no-op.
#[test]
fn marking_the_parent_row_is_a_complete_no_op() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("sub");
    mkdir_all(&sub);
    let mut panel = PanelState::open(sub).expect("open sub");
    assert!(panel.entries.iter().any(|e| e.name == ".."));

    panel.start_dir_size("..", false);

    assert_eq!(panel.dir_size(".."), None);
    assert!(!panel.is_calculating_dir_sizes());

    std::thread::sleep(Duration::from_millis(200));
    panel.poll_dir_sizes();
    assert_eq!(panel.dir_size(".."), None);
    assert!(!panel.is_calculating_dir_sizes());
}

// ---- 3. Access-denied ROOT settles to no result, never stuck Calculating ----

/// A genuine Windows access-denied fixture (mirrors `tests/panel.rs`'s own
/// `DenyReadGuard`): denies "list folder / read data" on `path` for the
/// current user account via `icacls`, restoring access when dropped
/// (including on panic).
#[cfg(windows)]
struct DenyReadGuard {
    path: PathBuf,
    username: String,
}

#[cfg(windows)]
impl DenyReadGuard {
    fn new(path: &Path) -> Self {
        let username = std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
        let status = Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg(format!("{username}:(RD)"))
            .status()
            .expect("run icacls /deny");
        assert!(
            status.success(),
            "icacls /deny failed for {}",
            path.display()
        );
        Self {
            path: path.to_path_buf(),
            username,
        }
    }
}

#[cfg(windows)]
impl Drop for DenyReadGuard {
    fn drop(&mut self) {
        // Best-effort: never panic in a Drop impl (this can run during an
        // unwind), but still try hard to restore access so the temp
        // directory behind `self.path` can be cleaned up.
        let _ = Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.username)
            .status();
    }
}

/// F52.7: marking a directory that is itself access-denied (not a nested
/// child - the *root* of the walk) must never settle on a misleading
/// `Done(0)`, and critically `is_calculating_dir_sizes()` must eventually go
/// back to `false` on its own - proving the real "stuck on Calculating
/// forever" bug the reviewer found and the programmer fixed (distinguishing
/// `DirSizePoll::Pending` from `DirSizePoll::Disconnected`) actually holds,
/// independently of the programmer's own regression test for it.
#[cfg(windows)]
#[test]
fn access_denied_root_settles_to_no_result_and_stops_calculating() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let locked = base.join("locked_root");
    mkdir_all(&locked);

    // Guard is declared after `dir`, so it drops (restoring access) before
    // `dir` drops (recursively deleting the tree), even on panic.
    let _guard = DenyReadGuard::new(&locked);

    let mut panel = PanelState::open(base.to_path_buf()).expect("open base");
    assert!(panel.entries.iter().any(|e| e.name == "locked_root"));

    panel.start_dir_size("locked_root", false);
    assert_eq!(panel.dir_size("locked_root"), Some(DirSize::Calculating));
    assert!(panel.is_calculating_dir_sizes());

    let settled = wait_until_not_calculating(&mut panel, Duration::from_secs(10));
    assert!(
        settled,
        "is_calculating_dir_sizes() must eventually return to false - an \
         access-denied root must not hang on Calculating... forever"
    );

    assert_eq!(
        panel.dir_size("locked_root"),
        None,
        "an access-denied root must revert to plain <DIR> (None), never a \
         misleading Done(0)"
    );
}

// ---- 4. Four F52.4 scope exclusions ----

fn single_dir_entry_panel() -> (tempfile::TempDir, PanelState) {
    let dir = tempfile::tempdir().expect("tempdir");
    mkdir_all(&dir.path().join("sub"));
    let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    (dir, panel)
}

#[test]
fn start_dir_size_is_a_no_op_when_archive_is_set() {
    let (_dir, mut panel) = single_dir_entry_panel();
    assert!(panel.entries.iter().any(|e| e.name == "sub"));
    panel.archive = Some(Arc::new(ArchiveIndex::from_members(
        PathBuf::from("archive.zip"),
        ArchiveFormat::Zip,
        Vec::new(),
    )));

    panel.start_dir_size("sub", false);

    assert_eq!(panel.dir_size("sub"), None);
    assert!(!panel.is_calculating_dir_sizes());
}

#[test]
fn start_dir_size_is_a_no_op_when_remote_is_set() {
    let (_dir, mut panel) = single_dir_entry_panel();
    panel.remote = Some(remote_loc_fixture());

    panel.start_dir_size("sub", false);

    assert_eq!(panel.dir_size("sub"), None);
    assert!(!panel.is_calculating_dir_sizes());
}

#[test]
fn start_dir_size_is_a_no_op_for_a_windows_unc_path() {
    let (_dir, mut panel) = single_dir_entry_panel();
    // Overwrite `path` with a UNC-style path; `entries` (real, from the real
    // tempdir) still names a real "sub" directory, so eligibility hinges
    // entirely on the UNC check, not on the entry/kind checks.
    panel.path = PathBuf::from(r"\\srv\share\docs");

    panel.start_dir_size("sub", false);

    assert_eq!(panel.dir_size("sub"), None);
    assert!(!panel.is_calculating_dir_sizes());
}

#[test]
fn start_dir_size_is_a_no_op_when_caller_passes_is_network_true() {
    let (_dir, mut panel) = single_dir_entry_panel();
    // An ordinary local-looking path (no archive, no remote, no UNC) is
    // exactly the Linux-gvfs-SMB-mount case (F52.4, review round 2): only
    // the caller-supplied flag can catch it.
    assert!(panel.archive.is_none());
    assert!(panel.remote.is_none());

    panel.start_dir_size("sub", true);

    assert_eq!(panel.dir_size("sub"), None);
    assert!(!panel.is_calculating_dir_sizes());
}

// ---- 5. Replacing entries while in flight: stale result never leaks in ----

/// F52.6: starting a calculation, then replacing the listing via a *real*
/// `refresh()` call before it completes, must mean the pending calculation's
/// result - whatever it eventually turns out to be - never appears in the
/// cache under the same name afterwards. To make this discriminating rather
/// than vacuous (a bug that silently reapplied a stale value would otherwise
/// be indistinguishable from "it was never calculated again"), the directory
/// backing the name is mutated between the two listings so that a correctly
/// isolated *second* calculation on the same name gives a different, known
/// total than the stale one in flight at the time of the refresh.
#[test]
fn a_stale_result_from_before_a_refresh_never_appears_in_the_new_listings_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let sub = base.join("sub");
    // A reasonably large tree, so the background walk is realistically still
    // running (not already finished) when `refresh()` is called immediately
    // afterwards with no sleep in between.
    for i in 0..300 {
        write(&sub.join(format!("f{i}.txt")), b"x");
    }
    write(&sub.join("extra.txt"), b"1234567"); // 7 bytes, removed before refresh

    let mut panel = PanelState::open(base.to_path_buf()).expect("open");
    let generation_before = panel.listing_generation();

    panel.start_dir_size("sub", false);
    assert_eq!(panel.dir_size("sub"), Some(DirSize::Calculating));

    // Mutate the directory so a stale vs. fresh total would be
    // distinguishable, then replace the listing via a real refresh call -
    // not by poking any private field.
    std::fs::remove_file(sub.join("extra.txt")).expect("remove extra.txt");
    panel.refresh().expect("refresh");
    assert_ne!(
        panel.listing_generation(),
        generation_before,
        "sanity: refresh must bump the generation"
    );

    // No calculation was (re)started for "sub" after the refresh. Poll for
    // well longer than the first calculation could possibly take, to give
    // any leaked stale result every opportunity to wrongly appear.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        panel.poll_dir_sizes();
        assert_eq!(
            panel.dir_size("sub"),
            None,
            "a result for the pre-refresh calculation must never populate \
             the new listing's cache for the same name"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!panel.is_calculating_dir_sizes());

    // Now genuinely start a fresh calculation for the new listing and prove
    // it gets the new, correct total (300 bytes, one per f*.txt, extra.txt
    // gone) - demonstrating the earlier in-flight calculation's eventual
    // result (301 bytes, had it leaked) never got applied, by showing what
    // actually did get applied is the distinct, correct new value.
    panel.start_dir_size("sub", false);
    assert!(
        wait_until_not_calculating(&mut panel, Duration::from_secs(10)),
        "the fresh post-refresh calculation never settled"
    );
    assert_eq!(
        panel.dir_size("sub"),
        Some(DirSize::Done(300)),
        "the fresh calculation must report the directory's current \
         contents, not the stale pre-refresh value"
    );
}

/// The same stale-result guarantee, but via `change_dir` (navigating to a
/// different real directory entirely) rather than `refresh` on the same
/// path - the other common real-world route by which `apply_listing`
/// replaces `entries` (F52.6 says "navigating to a different folder" and
/// "an F5 refresh" are both covered the same way).
#[test]
fn a_stale_result_never_leaks_into_a_different_directory_navigated_to_afterwards() {
    let root = tempfile::tempdir().expect("tempdir");
    let dir_a = root.path().join("a");
    let dir_b = root.path().join("b");
    for i in 0..300 {
        write(&dir_a.join("sub").join(format!("f{i}.txt")), b"x");
    }
    // `dir_b` also happens to contain a same-named "sub" entry, with a
    // different, known total - the case that would actually be visibly
    // wrong if a stale result leaked across a navigation.
    write(&dir_b.join("sub").join("only.txt"), b"ab"); // 2 bytes

    let mut panel = PanelState::open(dir_a.clone()).expect("open a");
    panel.start_dir_size("sub", false);
    assert_eq!(panel.dir_size("sub"), Some(DirSize::Calculating));

    panel.change_dir(dir_b.clone()).expect("change_dir to b");
    assert_eq!(panel.path, dir_b);

    // Nothing started a calculation for "sub" in the new listing yet; the
    // old in-flight one (300+ files in dir_a) must never populate it.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        panel.poll_dir_sizes();
        assert_eq!(panel.dir_size("sub"), None);
        std::thread::sleep(Duration::from_millis(10));
    }

    panel.start_dir_size("sub", false);
    assert!(wait_until_not_calculating(
        &mut panel,
        Duration::from_secs(10)
    ));
    assert_eq!(
        panel.dir_size("sub"),
        Some(DirSize::Done(2)),
        "must report dir_b's own sub/only.txt total, never dir_a's"
    );
}

// ---- 6. Starting twice on an already-marked/calculating/done entry ----

/// Q330: calling `start_dir_size` again while an entry is already cached as
/// `Calculating` must not restart it - observed the strongest black-box way
/// available: a real restart would, per the implementation's own ordering
/// (cache is set to `Calculating` synchronously before the background
/// thread is spawned), be visible immediately as a fresh `Calculating`
/// write; nothing here distinguishes that from the pre-existing value, so
/// this also pins down that the walk still settles to exactly one correct
/// result (not corrupted or doubled) afterwards.
#[test]
fn start_dir_size_twice_while_calculating_does_not_disturb_the_eventual_result() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(&dir.path().join("sub").join("a.txt"), b"12345"); // 5 bytes

    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");

    panel.start_dir_size("sub", false);
    assert_eq!(panel.dir_size("sub"), Some(DirSize::Calculating));

    panel.start_dir_size("sub", false);
    assert_eq!(
        panel.dir_size("sub"),
        Some(DirSize::Calculating),
        "still Calculating, not reset/restarted"
    );

    assert!(wait_until_not_calculating(
        &mut panel,
        Duration::from_secs(10)
    ));
    assert_eq!(panel.dir_size("sub"), Some(DirSize::Done(5)));
}

/// Q330's stronger, fully discriminating case: calling `start_dir_size` again
/// once the entry is already `Done` must leave it `Done` with the exact same
/// value *synchronously*, with no observable transition back through
/// `Calculating` - which is exactly what a real restart would produce, since
/// `start_dir_size` writes `Calculating` into the cache before returning,
/// not after the walk finishes.
#[test]
fn start_dir_size_after_already_done_never_transitions_back_to_calculating() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(&dir.path().join("sub").join("a.txt"), b"12345"); // 5 bytes

    let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
    panel.start_dir_size("sub", false);
    assert!(wait_until_not_calculating(
        &mut panel,
        Duration::from_secs(10)
    ));
    assert_eq!(panel.dir_size("sub"), Some(DirSize::Done(5)));

    panel.start_dir_size("sub", false);

    // No poll in between: if this had restarted, the cache would already
    // read Calculating right here, synchronously.
    assert_eq!(
        panel.dir_size("sub"),
        Some(DirSize::Done(5)),
        "must not restart - still Done with the same value, with no \
         intervening Calculating state"
    );
    assert!(!panel.is_calculating_dir_sizes());
}
