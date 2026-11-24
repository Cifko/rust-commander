//! T256 (F50) final acceptance spot checks, independent of the programmer's
//! own `tests/app.rs`/`src/findfiles/worker.rs` tests: these cross-check
//! `AppState::find_start`/`poll_find`'s results against a direct,
//! synchronous `findfiles::walk::run` call over a tree the tester chose
//! (not T254/T255's own fixture), confirm a second `dispatch(FindFiles)`
//! never disturbs a search that is genuinely still running, and confirm
//! `AppState::open_path_with_landing`'s routing directly for a local folder
//! and for a UNC path with no recorded mount.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use commander::app::{AppState, Side};
use commander::command::Command;
use commander::findfiles::mask::NameMatcher;
use commander::findfiles::{walk, FindEnd, FindQuery, FindStatus};
use commander::panel::{Landing, PanelState};

fn query(root: &Path, mask: &str) -> FindQuery {
    FindQuery {
        root: root.to_path_buf(),
        root_shown: root.display().to_string(),
        names: NameMatcher::new(mask, false).expect("mask should compile"),
        subfolders: true,
        archives: false,
        content: None,
        ansi: encoding_rs::WINDOWS_1252,
    }
}

// Note on "dropping a FindJob stops its thread promptly, at a different
// tree size than the existing 5,000-file test": `FindJob::handle` is
// `pub(crate)` and `#[cfg(test)]`-gated, so it is reachable only from unit
// tests compiled *inside* the `commander` crate itself (as `src/findfiles/
// worker.rs`'s own tests are), never from an external integration test like
// this file - there is no way to join the thread from here regardless of
// visibility, since `#[cfg(test)]` on a dependency is not enabled when it is
// compiled for an integration test binary. That spot check was instead done
// by adding two more `#[cfg(test)]` unit tests directly to `src/findfiles/
// worker.rs`'s own `tests` module (a 20-file tree and a 50,000-file one
// across nested subfolders), next to the existing 5,000-file one - see that
// file's own test report notes.

/// Spot check 2: `find_start` -> `poll_find` -> `Ended` on a *fresh* tree
/// (not reusing T254/T255's own fixture), with a mask the tester chose
/// (`*.rs; *.md`, across two subfolders, one of which is not entered because
/// of a nested-off root file), compared directly against what
/// `findfiles::walk::run` gives for the exact same `FindQuery` run
/// synchronously, with no worker thread at all. This cross-checks the
/// worker's batching/threading against the walker it is supposed to be a
/// thin wrapper around, rather than against another copy of expected
/// results computed by hand.
#[test]
fn find_start_poll_find_matches_walk_run_directly_on_a_fresh_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    File::create(dir.path().join("readme.md")).expect("create");
    File::create(dir.path().join("lib.rs")).expect("create");
    File::create(dir.path().join("notes.txt")).expect("create");
    std::fs::create_dir(dir.path().join("src")).expect("mkdir");
    File::create(dir.path().join("src").join("main.rs")).expect("create");
    File::create(dir.path().join("src").join("other.RS")).expect("create"); // case-insensitive
    std::fs::create_dir(dir.path().join("src").join("deep")).expect("mkdir");
    File::create(dir.path().join("src").join("deep").join("deep.md")).expect("create");

    // The expected answer: run the walker directly, synchronously, no
    // worker/thread/channel involved at all.
    let direct_q = query(dir.path(), "*.rs; *.md");
    let cancel = AtomicBool::new(false);
    let mut direct_names: Vec<String> = Vec::new();
    let direct_stats = walk::run(&direct_q, &cancel, &mut |event| {
        if let walk::WalkEvent::Found(item) = event {
            direct_names.push(item.name);
        }
    })
    .expect("walk::run should succeed on a plain local tree");

    // The actual answer: through `AppState::find_start`/`poll_find`, as a
    // real user of the Find Files window would get it.
    let left = PanelState::open(dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.dispatch(Command::FindFiles);
    state.find.as_mut().unwrap().form.mask = "*.rs; *.md".to_string();

    state.find_start();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        state.poll_find();
        if matches!(state.find.as_ref().unwrap().status, FindStatus::Ended(_)) {
            break;
        }
        assert!(Instant::now() < deadline, "search never finished");
        std::thread::sleep(Duration::from_millis(5));
    }

    let find = state.find.as_ref().unwrap();
    let app_names: Vec<String> = find.results.iter().map(|i| i.name.clone()).collect();

    assert_eq!(
        app_names, direct_names,
        "AppState's worker path must give exactly the same order/results as a direct walk::run"
    );
    assert_eq!(
        app_names,
        vec!["lib.rs", "readme.md", "main.rs", "other.RS", "deep.md"],
        "F50.8's own order: the root's own matches first, then each subfolder entered in turn"
    );
    match &find.status {
        FindStatus::Ended(FindEnd::Done(stats)) => {
            assert_eq!(*stats, direct_stats);
        }
        other => panic!("expected Ended(Done(..)), got {other:?}"),
    }
}

/// Spot check 3: a second `dispatch(FindFiles)` while a search is genuinely
/// *mid-run* (not finished, not idle) only sets `find_focus_request` - the
/// running job is not touched (still `Some`, still eventually reaches
/// `Done`), and the in-progress results/status are left completely alone.
#[test]
fn second_dispatch_while_mid_run_does_not_disturb_the_running_search() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Enough files, with a deliberately slow-to-list nested structure, that
    // there's a real window where the search is provably "running" (not yet
    // `Ended`) when the second Alt+F7 arrives.
    for sub in 0..20 {
        let subdir = dir.path().join(format!("sub{sub}"));
        std::fs::create_dir(&subdir).expect("mkdir sub");
        for i in 0..200 {
            File::create(subdir.join(format!("f{i}.txt"))).expect("create file");
        }
    }
    let left = PanelState::open(dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.dispatch(Command::FindFiles);
    state.find_start();

    // Poll just once or twice - enough to pick up some progress - without
    // looping to `Ended`, so the job is still genuinely running.
    state.poll_find();
    assert!(
        matches!(
            state.find.as_ref().unwrap().status,
            FindStatus::Running { .. }
        ),
        "sanity: the search must still be running when the second dispatch arrives"
    );
    assert!(state.find.as_ref().unwrap().job.is_some());

    assert!(!state.find_focus_request, "sanity: not set yet");
    state.active = Side::Right;
    state.dispatch(Command::FindFiles);

    assert!(
        state.find_focus_request,
        "the second dispatch must set the focus request"
    );
    // The running job must be the *same* job, not replaced/restarted: poll
    // again and confirm it still progresses to a normal `Done` end, proving
    // the second dispatch never touched `find.job`/`find.status` itself.
    let find = state.find.as_ref().unwrap();
    assert!(
        matches!(find.status, FindStatus::Running { .. }),
        "status must still read Running right after the second dispatch, untouched"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        state.poll_find();
        if matches!(state.find.as_ref().unwrap().status, FindStatus::Ended(_)) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the undisturbed search should still finish normally"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    match &state.find.as_ref().unwrap().status {
        FindStatus::Ended(FindEnd::Done(stats)) => {
            // F50.8: with the default mask `*` and content off, the 20
            // matching subfolders are results too (`found`), on top of the
            // 4,000 files - but folders are never counted in `checked`,
            // which only counts files whose name was tested.
            assert_eq!(stats.found, 4020);
            assert_eq!(stats.checked, 4000);
        }
        other => panic!("expected Ended(Done(..)), got {other:?}"),
    }
}

/// Spot check 5: F50.1/Q306, exactly mirroring `tests/app.rs`'s own
/// `show_key_help_leaves_command_line_text_untouched` for `ShowKeyHelp` -
/// `Command::FindFiles`'s dispatch arm (`open_find`) never reads or writes
/// `command_line`, so dispatching it with the command line focused and text
/// typed into it (as `ui/mod.rs`'s own `map_command_line_key` route would,
/// T256's own task text: "Alt+F7 dispatches correctly from both the panels
/// and the command line, keeping the command line's text") leaves that text
/// untouched, on top of opening the window.
#[test]
fn dispatch_find_files_leaves_command_line_text_untouched() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    state.command_line = "dir".to_string();

    state.dispatch(Command::FindFiles);

    assert_eq!(state.command_line, "dir");
    assert!(state.find.is_some(), "the window must still open");
}

/// Spot check 4a: `open_path_with_landing` on a local file's folder really
/// does land the cursor on the given name through the plain local-path
/// branch (direct call, not through `find_go_to`, to isolate the routing
/// function itself from `find_go_to`'s own preamble/focus-request logic,
/// which `tests/app.rs` already covers).
#[test]
fn open_path_with_landing_routes_a_local_folder_directly() {
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir");
    File::create(left_dir.path().join("sub").join("e.txt")).expect("create");
    File::create(left_dir.path().join("sub").join("a_before.txt")).expect("create");

    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);

    let result = state.open_path_with_landing(
        Side::Left,
        &left_dir.path().join("sub"),
        Landing::Focus("e.txt".to_string()),
    );

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(state.left.path, left_dir.path().join("sub"));
    assert_eq!(state.left.entries[state.left.cursor].name, "e.txt");
}

/// Spot check 4b: independent re-derivation of the unmounted-UNC case the
/// T256 review fix-up's regression test covers (`tests/app.rs`'s
/// `cd_dotdot_from_an_unmounted_unc_path_connects_via_start_open`), but
/// calling `open_path_with_landing` *directly* with a `Landing::Focus`
/// (what `find_go_to` actually passes), rather than going through `cd ..`
/// and `cd_landing`, and checking the exact side-effects 5.27's own rule
/// list promises for "a UNC path with no mount": a background `Reading...`
/// connect job starts (`pending_status`), with no credentials recorded, and
/// the panel's own path/cursor do *not* change synchronously (it is
/// genuinely asynchronous, not already resolved before this call returns).
#[test]
fn open_path_with_landing_routes_an_unmounted_unc_path_through_start_open() {
    // A bare two-panel local `AppState` is enough here: `open_path_with_
    // landing`'s unmounted-UNC branch only needs `self.mounts.is_network`
    // (a plain `\\`-prefix check) to be true and `self.mounts.containing`
    // to find nothing - neither requires a real network backend to be
    // wired up, since `start_open` itself is what would reach the backend,
    // and this check only needs to confirm *that it was asked to*.
    let left_dir = tempfile::tempdir().expect("tempdir");
    let right_dir = tempfile::tempdir().expect("tempdir");
    let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
    let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
    let mut state = AppState::new(left, right);
    let path_before = state.left.path.clone();

    let result = state.open_path_with_landing(
        Side::Left,
        Path::new(r"\\srv\share\docs"),
        Landing::Focus("docs".to_string()),
    );

    assert!(result.is_ok(), "{result:?}");
    // Still unresolved synchronously: the panel's own path must be
    // unchanged until the background connect actually completes - this is
    // the "connects first" half of 5.27's unmounted-UNC rule, proven from
    // the outside rather than just trusted from reading the source.
    assert_eq!(
        state.left.path, path_before,
        "an unmounted UNC path must not navigate synchronously - it should \
         start a background connect instead"
    );
    assert!(
        state.pending_status(Side::Left).is_some(),
        "a background Reading/Connecting status must be pending for the left panel"
    );
}
